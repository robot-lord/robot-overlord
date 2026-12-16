//! Client-side daemon lifecycle, tmux-style: the first client that finds no
//! daemon starts one in the background, and a daemon running an older build
//! than the client is restarted on the new binary — so upgrading (or
//! rebuilding) is just swapping the binary. If a service manager owns the
//! daemon (the launchd agent from scripts/install-launchd.sh on macOS, the
//! systemd user unit from scripts/install-systemd.sh on Linux), starts and
//! restarts go through it so it stays the owner.

use std::fs::File;
use std::io::IsTerminal;
use std::os::unix::io::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use rlord_core::paths;

use crate::{build_id, client_call, client_call_within, exe_id, methods};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// After our spawned daemon bows out (lost the lock) to a holder that
/// can't be confirmed as an rlord daemon still starting (`lock_holder`),
/// how long to wait for something to answer anyway.
const LOCK_HOLDER_GRACE: Duration = Duration::from_secs(3);
/// How long a ping while waiting for a new daemon may take.
const PING_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a wait for a lock holder still starting goes unsaid.
const SAY_WAITING: Duration = Duration::from_secs(1);

/// The daemon holding the instance lock is a live `rlord daemon` for
/// this data dir (`lock_holder`), but hasn't answered on the socket
/// within `START_TIMEOUT`: stuck. `rlord reset` stops it and starts again
/// (`reset_daemon`).
#[derive(Debug)]
pub struct HolderStuck {
    pub pid: i32,
    socket: PathBuf,
}

impl std::fmt::Display for HolderStuck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the rlord daemon holding the lock (pid {}) started but hasn't answered on {} \
             within {START_TIMEOUT:?}: it looks stuck (`rlord reset` stops it and starts \
             a new one; see {})",
            self.pid,
            self.socket.display(),
            log_path().display()
        )
    }
}

impl std::error::Error for HolderStuck {}

/// Where the daemon logs (shared with the service units and `cargo xtask
/// dev-daemon`, which mirrors this). macOS: `~/Library/Logs/rlordd.log`. Elsewhere:
/// `$XDG_STATE_HOME/robot-overlord/rlordd.log` (default `~/.local/state`).
/// With `XDG_DATA_HOME` set, beside that data instead (`log_place_in`).
/// With a launchd or systemd unit serving this client, the file that unit
/// logs to (its plist's `StandardErrorPath`, its unit's `StandardError`).
pub fn log_path() -> PathBuf {
    if service::installed() {
        if let Some(p) = service::log() {
            return p;
        }
    }
    log_place().0
}

/// A launchd plist's `StandardErrorPath`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn plist_log(plist: &str) -> Option<PathBuf> {
    let (_, rest) = plist.split_once("<key>StandardErrorPath</key>")?;
    let (_, rest) = rest.split_once("<string>")?;
    let (path, _) = rest.split_once("</string>")?;
    Some(PathBuf::from(path.trim()))
}

/// A systemd unit's `StandardError=` (or `StandardOutput=`) file:
/// `append:`, `file:` or `truncate:` and its path.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn unit_log(unit: &str) -> Option<PathBuf> {
    let file = |key: &str| {
        unit.lines().find_map(|l| {
            let v = l.trim().strip_prefix(key)?;
            ["append:", "file:", "truncate:"]
                .iter()
                .find_map(|p| v.strip_prefix(p))
                .map(|p| expand_specifiers(p.trim()))
        })
    };
    file("StandardError=").or_else(|| file("StandardOutput="))
}

/// A systemd unit path with its `%h` (home) and `%%` specifiers expanded.
fn expand_specifiers(p: &str) -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(
        p.replace("%%", "\0")
            .replace("%h", &home)
            .replace('\0', "%"),
    )
}

/// `log_path`, and whether its folder is rlord's own (Linux:
/// `…/robot-overlord`, made private) rather than a shared one (macOS's
/// `~/Library/Logs`, the temp dir), where only the file is rlord's.
fn log_place() -> (PathBuf, bool) {
    let env = |v: &str| {
        std::env::var_os(v)
            .filter(|x| !x.is_empty())
            .map(PathBuf::from)
    };
    log_place_in(&env, cfg!(target_os = "macos"))
}

/// `log_place`, given the environment. A data dir other than the default
/// (`XDG_DATA_HOME` away from `~/.local/share`: a scratch or test rlord, a
/// sandbox) takes its log with it, into its state dir if that is set too,
/// else the data dir: never into the user's own log. `XDG_DATA_HOME` set
/// to the default itself changes nothing.
fn log_place_in(env: &dyn Fn(&str) -> Option<PathBuf>, macos: bool) -> (PathBuf, bool) {
    let own = |d: PathBuf| (d.join("robot-overlord/rlordd.log"), true);
    let default_data = env("HOME").map(|h| h.join(".local/share"));
    if let Some(data) = env("XDG_DATA_HOME").filter(|d| Some(d) != default_data.as_ref()) {
        return own(env("XDG_STATE_HOME").unwrap_or(data));
    }
    let place = if macos {
        env("HOME").map(|h| (h.join("Library/Logs/rlordd.log"), false))
    } else {
        env("XDG_STATE_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/state")))
            .map(own)
    };
    place.unwrap_or_else(|| (std::env::temp_dir().join("rlordd.log"), false))
}

/// Make sure a daemon is answering on `socket`: start one if none is
/// running, and restart it if it runs an older build of this same binary
/// (an upgrade or rebuild). A daemon running a *different* binary is left
/// alone: restarting it would just hand the flip-flop to the next client.
pub fn ensure_daemon(socket: &Path) -> Result<()> {
    let Ok(pong) = client_call(socket, "ping", Value::Null) else {
        return start_daemon(socket, None);
    };
    if pong["build"].as_u64() == Some(build_id()) {
        return Ok(());
    }
    match pong["exe"].as_str() {
        // Same binary, different build: upgraded or rebuilt in place.
        // (No "exe" at all: a daemon from before this check; replace it.)
        Some(theirs) if theirs == exe_id() => {}
        None => {}
        Some(theirs) => {
            if std::io::stderr().is_terminal() {
                eprintln!("rlord: note: the daemon runs {theirs}, not this binary");
            }
            return Ok(());
        }
    }
    eprintln!("rlord: daemon is from an older build; restarting it");
    restart_daemon(socket)
}

/// Stop the running daemon (if any) and start a fresh one on this binary.
pub fn restart_daemon(socket: &Path) -> Result<()> {
    restart(socket, false)
}

/// `restart_daemon`; `force`: an old daemon still running `STOP_TIMEOUT`
/// after SIGTERM gets SIGKILL (while it is still `rlord daemon`).
fn restart(socket: &Path, force: bool) -> Result<()> {
    // A pidfile left by a crashed daemon may name a pid the OS has since
    // reused: only ever signal a process that is actually `rlord daemon`.
    let old = read_pid().filter(|&pid| is_rlord_daemon(pid));
    let managed = service::pid();
    if managed.is_some() && managed == old {
        // The service manager owns the daemon serving our socket: let it do
        // the restart.
        let began = std::time::SystemTime::now();
        service::kick(true)?;
        return wait_for_new(socket, old, None, began);
    }
    if let Some(pid) = old {
        // Wait for the process itself to exit, not just its socket: it holds
        // the instance lock until then, and a successor would bow out.
        // SAFETY: plain syscalls, no memory involved.
        unsafe { libc::kill(pid, libc::SIGTERM) };
        if !wait_exit(pid, STOP_TIMEOUT) {
            if !force || !is_rlord_daemon(pid) {
                bail!("old daemon (pid {pid}) did not exit within {STOP_TIMEOUT:?}");
            }
            eprintln!("rlord: the old daemon (pid {pid}) didn't exit on SIGTERM; SIGKILL");
            // SAFETY: as above; still `rlord daemon`.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            if !wait_exit(pid, STOP_TIMEOUT) {
                bail!("old daemon (pid {pid}) did not exit after SIGKILL");
            }
        }
    }
    start_daemon(socket, old)
}

/// `rlord reset`'s restart: `restart_daemon`, killing an old daemon that
/// ignores SIGTERM, and when the daemon that holds the lock is stuck
/// (`HolderStuck`), stopping it (SIGTERM, then SIGKILL after
/// `STOP_TIMEOUT`) and starting again. It is signalled only while it is
/// still that `rlord daemon` (`lock_holder`).
pub fn reset_daemon(socket: &Path) -> Result<()> {
    let e = match restart(socket, true) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    let Some(stuck) = e.downcast_ref::<HolderStuck>() else {
        return Err(e);
    };
    let pid = stuck.pid;
    eprintln!("rlord: the daemon holding the lock (pid {pid}) is stuck; stopping it");
    stop_holder(pid, socket)?;
    start_daemon(socket, Some(pid))
}

/// Stop the stuck lock holder `pid`: SIGTERM, then SIGKILL if it hasn't
/// exited after `STOP_TIMEOUT`. Each signal only while it is still stuck
/// (`still_stuck`): never a daemon that answers, one serving another
/// socket, or a pid that may be another process's by now.
fn stop_holder(pid: i32, socket: &Path) -> Result<()> {
    for (sig, name) in [(libc::SIGTERM, "SIGTERM"), (libc::SIGKILL, "SIGKILL")] {
        let answers = client_call_within(socket, "ping", Value::Null, Some(PING_TIMEOUT)).is_ok();
        if !still_stuck(lock_holder().as_ref(), pid, socket, answers) {
            return Ok(()); // gone, answering now, or not ours to stop
        }
        eprintln!("rlord: {name} to pid {pid}");
        // SAFETY: plain syscall; `pid` was just confirmed as the stuck holder.
        unsafe { libc::kill(pid, sig) };
        if wait_exit(pid, STOP_TIMEOUT) {
            return Ok(());
        }
    }
    bail!("the stuck daemon (pid {pid}) did not exit after SIGKILL")
}

/// Whether `pid` may be signalled as stuck: it is the confirmed lock
/// holder (`holder`), it serves our `socket`, and nothing `answers` there.
fn still_stuck(holder: Option<&Holder>, pid: i32, socket: &Path, answers: bool) -> bool {
    holder.is_some_and(|h| h.pid == pid && h.serves(socket)) && !answers
}

/// Wait up to `limit` for `pid` to exit; true once it has.
fn wait_exit(pid: i32, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    // SAFETY: signal 0 only checks the pid exists.
    while unsafe { libc::kill(pid, 0) } == 0 && !is_zombie(pid) {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Start a daemon — via the service manager if its unit is installed, else
/// detached — and wait until one other than `old` answers.
fn start_daemon(socket: &Path, old: Option<i32>) -> Result<()> {
    // Before the daemon is started: it must never count as older than
    // this call (`wait_for_new`'s `predates`).
    let began = std::time::SystemTime::now();
    if service::installed() {
        service::kick(false)?;
        wait_for_new(socket, old, None, began)
    } else {
        wait_for_new(socket, old, Some(spawn_detached()?), began)
    }
}

/// Spawn `rlord daemon` in its own session (survives the terminal, never
/// gets its Ctrl-C), stdio to the log, through the stable binary path so the
/// paths it writes into hooks and tmux bindings survive upgrades.
fn spawn_detached() -> Result<Child> {
    let (log, own_dir) = log_place();
    // Its own folder (private, as rlord's folders are), or a shared one
    // where only the file is rlord's.
    if let Some(dir) = log.parent() {
        if own_dir {
            rlord_core::private::dir(dir)?;
        } else {
            std::fs::create_dir_all(dir)?;
        }
    }
    let out =
        rlord_core::private::append(&log).with_context(|| format!("opening {}", log.display()))?;
    let mut cmd = Command::new(methods::rlord_bin());
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out);
    // A client running inside an agent pane must not leak that pane's
    // identity into the daemon (and from there into every pane it opens).
    rlord_core::agents::scrub_pane_env(&mut cmd)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE");
    // SAFETY: setsid is async-signal-safe; nothing else runs between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Only polled, never waited on: the daemon outlives us, and dropping the
    // Child doesn't kill it.
    cmd.spawn().context("spawning `rlord daemon`")
}

/// Wait until the pidfile names a daemon other than `old` and it answers
/// (the old one may still answer while it exits). If `child` (the daemon we
/// spawned) exits first, either it took the lock and died while starting
/// (said as such, with the log), or it lost the lock to another daemon. A
/// holder confirmed as a live `rlord daemon` serving our socket
/// (`lock_holder`) is still starting: it gets `START_TIMEOUT` from then,
/// and past that it is stuck (`HolderStuck`). One serving another socket
/// (another `XDG_RUNTIME_DIR`) is reported, never waited on or stopped. A
/// holder that can't be confirmed gets only `LOCK_HOLDER_GRACE`. A
/// confirmed holder that exits meanwhile frees the lock: ours is spawned
/// again (twice at most). With no child (the service manager starts the
/// daemon), the holder is looked for each second: one serving our socket
/// and still starting at the deadline is stuck too.
fn wait_for_new(
    socket: &Path,
    old: Option<i32>,
    mut child: Option<Child>,
    began: std::time::SystemTime,
) -> Result<()> {
    let mut deadline = Instant::now() + START_TIMEOUT;
    let mut bowed_out: Option<BowOut> = None;
    let mut respawns = 0;
    // When to say we are waiting for a holder still starting.
    let mut say_at: Option<Instant> = None;
    let mut said = false;
    // (The service's daemon: when the holder was last looked for.)
    let mut looked: Option<Instant> = None;
    loop {
        let pid = read_pid();
        // (Bounded: a daemon that accepts but never answers mustn't hang
        // this wait.)
        let ping = || client_call_within(socket, "ping", Value::Null, Some(PING_TIMEOUT));
        if pid.is_some() && pid != old && ping().is_ok() {
            return Ok(());
        }
        let exited = bowed_out.is_none()
            && child
                .as_mut()
                .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))));
        if exited {
            let ours = child.as_ref().map(|c| c.id() as i32);
            let b =
                if let Some(pid) = ours.filter(|&p| lock_record().map(|(h, _)| h.pid) == Some(p)) {
                    BowOut::OursFailed(pid)
                } else {
                    BowOut::LostTo(lock_holder())
                };
            match &b {
                // Nothing to wait for: it is gone, or not on our socket.
                BowOut::OursFailed(_) => deadline = Instant::now(),
                BowOut::LostTo(Some(h)) if h.serves(socket) => {
                    // A holder already running far longer than a start takes
                    // isn't starting: only the short grace.
                    let long_up = process_started(h.pid)
                        .and_then(|t| began.duration_since(t).ok())
                        .is_some_and(|age| age > START_TIMEOUT);
                    if long_up {
                        deadline = Instant::now() + LOCK_HOLDER_GRACE;
                    } else {
                        deadline = Instant::now() + START_TIMEOUT;
                        say_at = Some(Instant::now() + SAY_WAITING);
                    }
                }
                BowOut::LostTo(Some(h)) if h.socket.is_some() => deadline = Instant::now(),
                BowOut::LostTo(_) => deadline = deadline.min(Instant::now() + LOCK_HOLDER_GRACE),
            }
            bowed_out = Some(b);
        }
        // Started by the service manager: say so once its daemon holds the
        // lock (`lock_holder` runs `ps`: looked for each second only).
        let waiting_on = match &bowed_out {
            Some(BowOut::LostTo(Some(h))) if h.serves(socket) => Some(h.pid),
            Some(_) => None,
            None if child.is_none() && !said => {
                if looked.is_none_or(|t| t.elapsed() >= SAY_WAITING) {
                    looked = Some(Instant::now());
                    let h = lock_holder()
                        .filter(|h| Some(h.pid) != old && h.serves(socket))
                        .map(|h| h.pid);
                    if h.is_some() && say_at.is_none() {
                        say_at = Some(Instant::now() + SAY_WAITING);
                    }
                    h
                } else {
                    None
                }
            }
            None => None,
        };
        // Said only once the wait shows (two clients starting a daemon at
        // once is common, and over in moments).
        if let (Some(pid), Some(at)) = (waiting_on, say_at) {
            if Instant::now() >= at {
                eprintln!(
                    "rlord: another rlord daemon (pid {pid}) holds the lock and is still \
                     starting; waiting for it"
                );
                say_at = None;
                said = true;
            }
        }
        if let Some(BowOut::LostTo(Some(h))) = &bowed_out {
            if h.serves(socket) && !alive(h.pid) {
                // Respawns used up: it failed, said at once.
                if respawns >= 2 {
                    break;
                }
                respawns += 1;
                child = Some(spawn_detached()?);
                bowed_out = None;
                deadline = Instant::now() + START_TIMEOUT;
                continue;
            }
        }
        if Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = log_path();
    let holder = lock_holder();
    // Only a holder older than this wait can be stuck: never the daemon
    // this call started (it may be replaying the hook spool).
    let mine = child.as_ref().map(|c| c.id() as i32);
    // (Start times can be whole seconds (`ps -o etime`): a margin, so a
    // daemon started just after `began` never reads as older.)
    let predates = holder.as_ref().is_some_and(|h| {
        Some(h.pid) != mine
            && process_started(h.pid).is_some_and(|t| t + Duration::from_secs(2) < began)
    });
    match verdict(bowed_out.as_ref(), holder.as_ref(), old, socket, predates) {
        Verdict::Stuck(pid) => Err(HolderStuck {
            pid,
            socket: socket.to_path_buf(),
        }
        .into()),
        Verdict::Elsewhere(h) => {
            let theirs = h.socket.clone().unwrap_or_default();
            let answers =
                client_call_within(&theirs, "ping", Value::Null, Some(PING_TIMEOUT)).is_ok();
            bail!("{}", elsewhere_text(&h, &theirs, socket, answers, &log))
        }
        Verdict::Starting(pid) => bail!(
            "the daemon (pid {pid}) is still starting after {START_TIMEOUT:?}; see {}",
            log.display()
        ),
        Verdict::Failed(pid) => bail!(
            "the rlord daemon (pid {pid}) took the lock and exited while starting, before \
             answering on {}; see {}",
            socket.display(),
            log.display()
        ),
        Verdict::Foreign => bail!(
            "another process holds rlord's daemon lock ({}) but nothing answers on {}, and it \
             isn't an rlord daemon that is starting; see {}",
            lock_path().display(),
            socket.display(),
            log.display()
        ),
        Verdict::NotStarted => bail!(
            "daemon did not start within {START_TIMEOUT:?}; see {}",
            log.display()
        ),
    }
}

/// What a daemon holding the lock for another socket gets said about it
/// (`answers`: whether it answers on its own socket). Never stopped.
fn elsewhere_text(h: &Holder, theirs: &Path, ours: &Path, answers: bool, log: &Path) -> String {
    if answers {
        format!(
            "rlord's daemon (pid {}) is running on {}, not {}: your XDG_RUNTIME_DIR differs",
            h.pid,
            theirs.display(),
            ours.display()
        )
    } else {
        format!(
            "rlord's daemon (pid {}) holds the lock for {}, not {} (your XDG_RUNTIME_DIR \
             differs), and doesn't answer there either; it is left running; see {}",
            h.pid,
            theirs.display(),
            ours.display(),
            log.display()
        )
    }
}

/// How our spawned daemon came to exit while we waited.
#[derive(Debug, PartialEq, Eq)]
enum BowOut {
    /// It took the lock (its pid, in `daemon.lock`) and died starting.
    OursFailed(i32),
    /// It lost the lock to this holder (None: not confirmed).
    LostTo(Option<Holder>),
}

/// Why `wait_for_new` gave up.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// A confirmed rlord daemon holds the lock for our socket and doesn't
    /// answer there.
    Stuck(i32),
    /// A confirmed rlord daemon holds it for another socket.
    Elsewhere(Holder),
    /// A confirmed rlord daemon on our socket, started since this wait
    /// began (ours among them), hasn't answered yet: never stopped.
    Starting(i32),
    /// The rlord daemon that took the lock (ours, or the one ours lost to)
    /// exited while starting.
    Failed(i32),
    /// Something holds the lock that isn't one.
    Foreign,
    /// No new daemon took the lock.
    NotStarted,
}

/// `wait_for_new`'s verdict at its deadline: `bowed_out` (how ours
/// exited, if it did), `holder` (`lock_holder` now), `old` (the daemon
/// being replaced), `ours` (our socket), `predates` (the holder started
/// before this wait began, and isn't the daemon this call started). Stuck
/// only ever means a confirmed holder serving our socket that predates
/// this call: one started since (ours, the service's for this restart, a
/// racing client's) is still starting, never stuck.
fn verdict(
    bowed_out: Option<&BowOut>,
    holder: Option<&Holder>,
    old: Option<i32>,
    ours: &Path,
    predates: bool,
) -> Verdict {
    let judge = |h: &Holder, otherwise: Verdict| {
        if h.serves(ours) {
            if predates {
                Verdict::Stuck(h.pid)
            } else {
                Verdict::Starting(h.pid)
            }
        } else if h.socket.is_some() {
            Verdict::Elsewhere(h.clone())
        } else {
            otherwise
        }
    };
    match bowed_out {
        Some(BowOut::OursFailed(pid)) => Verdict::Failed(*pid),
        // (The one ours lost to, or another confirmed daemon since.)
        Some(BowOut::LostTo(lost)) => match holder {
            Some(n) => judge(n, Verdict::Foreign),
            // (It exited, and the respawns are used up.)
            None => match lost {
                Some(h) if h.serves(ours) => Verdict::Failed(h.pid),
                _ => Verdict::Foreign,
            },
        },
        None => match holder {
            Some(h) if Some(h.pid) != old => judge(h, Verdict::NotStarted),
            _ => Verdict::NotStarted,
        },
    }
}

/// Whether `pid` is running (an exited process its parent hasn't reaped
/// is not).
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks the pid exists.
    let exists = unsafe { libc::kill(pid, 0) == 0 };
    exists && !is_zombie(pid)
}

/// The daemon holding the instance lock, as it recorded itself in
/// `daemon.lock` on taking it (`acquire_instance_lock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub pid: i32,
    /// The socket it serves (None: no record of it).
    pub socket: Option<PathBuf>,
}

impl Holder {
    /// Whether it serves `socket` (ours).
    fn serves(&self, socket: &Path) -> bool {
        self.socket.as_deref() == Some(socket)
    }
}

/// `daemon.lock`'s text: the holder's pid, then the socket it serves.
fn lock_text(pid: u32, socket: &Path) -> String {
    format!("{pid}\n{}\n", socket.display())
}

/// `lock_text` read back.
fn parse_lock(text: &str) -> Option<Holder> {
    let mut lines = text.lines();
    let pid: i32 = lines.next()?.trim().parse().ok().filter(|&p| p > 0)?;
    let socket = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    Some(Holder { pid, socket })
}

/// What `daemon.lock` says, and when it was written; nothing checked.
fn lock_record() -> Option<(Holder, std::time::SystemTime)> {
    let path = lock_path();
    let written = std::fs::metadata(&path).ok()?.modified().ok()?;
    let h = parse_lock(&std::fs::read_to_string(&path).ok()?)?;
    Some((h, written))
}

/// The daemon holding the instance lock, when it can be confirmed: the
/// record it wrote into `daemon.lock` on taking it, a live `rlord daemon`,
/// started before that was written (not a later process that got the
/// same pid). The lock file lives in the data dir, so that daemon is this
/// data dir's; which socket it serves is in the record (`Holder::serves`).
/// None when any of it doesn't hold.
pub fn lock_holder() -> Option<Holder> {
    let (h, written) = lock_record()?;
    if !alive(h.pid) || !is_rlord_daemon(h.pid) {
        return None;
    }
    // (A second's slack: start times are read to the second.)
    let started = process_started(h.pid)?;
    (started <= written + Duration::from_secs(2)).then_some(h)
}

/// When process `pid` started: from `/proc/<pid>/stat` where there is
/// one (Linux), else `ps`'s elapsed time taken from now.
fn process_started(pid: i32) -> Option<std::time::SystemTime> {
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        let btime = parse_btime(&std::fs::read_to_string("/proc/stat").ok()?)?;
        // SAFETY: sysconf only reads a system value.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let secs = proc_start_secs(&stat, btime, u64::try_from(ticks).ok()?)?;
        return std::time::UNIX_EPOCH.checked_add(Duration::from_secs_f64(secs));
    }
    let o = Command::new("ps")
        .args(["-o", "etime=", "-p", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let secs = parse_etime(String::from_utf8_lossy(&o.stdout).trim())?;
    std::time::SystemTime::now().checked_sub(Duration::from_secs(secs))
}

/// `/proc/stat`'s boot time (`btime`, seconds since the epoch).
fn parse_btime(stat: &str) -> Option<u64> {
    stat.lines()
        .find_map(|l| l.strip_prefix("btime "))
        .and_then(|v| v.trim().parse().ok())
}

/// A process's start, in seconds since the epoch, from its
/// `/proc/<pid>/stat` (field 22, `starttime`, in clock ticks since boot;
/// counted after the parenthesised command name, which may hold spaces).
fn proc_start_secs(stat: &str, btime: u64, ticks: u64) -> Option<f64> {
    let (_, rest) = stat.rsplit_once(')')?;
    let start: u64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    (ticks > 0).then(|| btime as f64 + start as f64 / ticks as f64)
}

/// `ps -o etime`'s `[[dd-]hh:]mm:ss` in seconds.
fn parse_etime(s: &str) -> Option<u64> {
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let parts: Vec<u64> = rest
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let (h, m, sec) = match parts[..] {
        [m, s] => (0, m, s),
        [h, m, s] => (h, m, s),
        _ => return None,
    };
    Some(((days * 24 + h) * 60 + m) * 60 + sec)
}

/// Whether `pid` is a live `rlord daemon` process (by its argv).
fn is_rlord_daemon(pid: i32) -> bool {
    // /proc first: minimal Linux systems (Debian's container image, among
    // others) have no `ps`, and without it an upgrade would never replace
    // the old daemon.
    let cmd = match std::fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(raw) => String::from_utf8_lossy(&raw).replace('\0', " "),
        Err(_) => {
            let Ok(o) = Command::new("ps")
                .args(["-o", "command=", "-p", &pid.to_string()])
                .stderr(Stdio::null())
                .output()
            else {
                return false;
            };
            String::from_utf8_lossy(&o.stdout).into_owned()
        }
    };
    let mut argv = cmd.split_whitespace();
    let exe_is_rlord = argv
        .next()
        .is_some_and(|e| Path::new(e).file_name().is_some_and(|n| n == "rlord"));
    exe_is_rlord && argv.next() == Some("daemon")
}

/// The process has exited but its parent hasn't reaped it. The detached
/// daemon's parent is PID 1, and in a container that is often something
/// that never reaps (`sleep infinity` in a devcontainer): signal 0 still
/// finds the zombie, so without this a restart waits for it forever.
fn is_zombie(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| stat_is_zombie(&s))
}

/// `/proc/<pid>/stat`'s state field (after the parenthesised command name,
/// which may itself hold spaces and parentheses) is `Z`.
fn stat_is_zombie(stat: &str) -> bool {
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        == Some("Z")
}

fn read_pid() -> Option<i32> {
    std::fs::read_to_string(paths::pid_path())
        .ok()
        .and_then(|s| s.trim().parse().ok())
}

/// A client pointed at a non-default data dir (tests, sandboxes) must not
/// route through the service manager: its daemon serves the default socket,
/// and we would wait on one it never serves.
fn data_overridden() -> bool {
    std::env::var_os("XDG_DATA_HOME").is_some_and(|x| !x.is_empty())
}

/// The launchd user agent (scripts/install-launchd.sh).
#[cfg(target_os = "macos")]
mod service {
    use std::process::{Command, Stdio};

    use anyhow::{bail, Result};

    const LABEL: &str = "robot-overlord.daemon";

    fn target() -> String {
        // SAFETY: getuid never fails.
        format!("gui/{}/{LABEL}", unsafe { libc::getuid() })
    }

    /// `launchctl print` output for our agent, if it is loaded.
    fn print() -> Option<String> {
        let o = Command::new("launchctl")
            .args(["print", &target()])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        o.status
            .success()
            .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    }

    /// Whether the agent is loaded and serves the socket this client uses.
    /// The agent's daemon runs without XDG overrides, so it serves the
    /// default socket.
    pub fn installed() -> bool {
        let overridden = super::data_overridden()
            || std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|x| !x.is_empty());
        !overridden && print().is_some()
    }

    /// Pid of the daemon launchd is running, if any.
    pub fn pid() -> Option<i32> {
        print()?
            .lines()
            .find_map(|l| l.trim().strip_prefix("pid = ")?.parse().ok())
    }

    /// The file the agent logs to: its plist's `StandardErrorPath`
    /// (read only; the job is never touched).
    pub fn log() -> Option<std::path::PathBuf> {
        let home = std::env::var_os("HOME")?;
        let plist = std::path::Path::new(&home)
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"));
        super::plist_log(&std::fs::read_to_string(plist).ok()?)
    }

    /// Start the daemon (`restart`: kill the running one first).
    pub fn kick(restart: bool) -> Result<()> {
        let target = target();
        let mut args = vec!["kickstart"];
        if restart {
            args.push("-k");
        }
        args.push(&target);
        let st = Command::new("launchctl").args(&args).status()?;
        if !st.success() {
            bail!("launchctl {} failed", args.join(" "));
        }
        Ok(())
    }
}

/// The systemd user unit `rlord.service` (scripts/install-systemd.sh), when
/// there is one; otherwise clients spawn the daemon on demand.
#[cfg(not(target_os = "macos"))]
mod service {
    use std::process::{Command, Stdio};

    use anyhow::{bail, Result};

    const UNIT: &str = "rlord.service";

    /// `systemctl --user show` properties of the unit (empty if systemd
    /// isn't there).
    fn show(props: &str) -> Vec<(String, String)> {
        let Ok(o) = Command::new("systemctl")
            .args(["--user", "show", UNIT, "-p", props])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return Vec::new();
        };
        if !o.status.success() {
            return Vec::new();
        }
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(|l| {
                let (k, v) = l.split_once('=')?;
                Some((k.to_string(), v.to_string()))
            })
            .collect()
    }

    fn prop(props: &[(String, String)], name: &str) -> Option<String> {
        props
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    }

    /// Whether the unit is installed and serves the socket this client
    /// uses. The unit's daemon gets the user manager's environment, where
    /// XDG_RUNTIME_DIR is `/run/user/<uid>`; a client with another one, none
    /// (its socket is then under the data dir), or another data dir talks
    /// to a different daemon.
    pub fn installed() -> bool {
        if super::data_overridden() {
            return false;
        }
        // SAFETY: getuid never fails.
        let default_run = format!("/run/user/{}", unsafe { libc::getuid() });
        let run_ok =
            std::env::var("XDG_RUNTIME_DIR").is_ok_and(|v| v.trim_end_matches('/') == default_run);
        if !run_ok {
            return false;
        }
        let p = show("LoadState");
        prop(&p, "LoadState").as_deref() == Some("loaded")
    }

    /// Pid of the daemon systemd is running, if any.
    pub fn pid() -> Option<i32> {
        if !installed() {
            return None;
        }
        let p = show("MainPID");
        prop(&p, "MainPID")?.parse().ok().filter(|&n: &i32| n > 0)
    }

    /// The file the unit logs to (its `StandardError=`, read from the
    /// unit file systemd loaded).
    pub fn log() -> Option<std::path::PathBuf> {
        let p = show("FragmentPath");
        let unit = prop(&p, "FragmentPath")?;
        super::unit_log(&std::fs::read_to_string(unit).ok()?)
    }

    /// Start the daemon (`restart`: restart the running one).
    pub fn kick(restart: bool) -> Result<()> {
        let verb = if restart { "restart" } else { "start" };
        let st = Command::new("systemctl")
            .args(["--user", verb, UNIT])
            .stdin(Stdio::null())
            .status()?;
        if !st.success() {
            bail!("systemctl --user {verb} {UNIT} failed");
        }
        Ok(())
    }
}

/// Exclusive daemon lock, held for the daemon's lifetime. Returns `None` if
/// another daemon holds it, so concurrent starts end with exactly one daemon.
/// It lives in the data dir, next to what it protects (the DB and hook
/// spool), not the runtime dir: two daemons with different runtime dirs
/// would otherwise both get "their" lock and share one state.db.
/// Once taken, the lock file holds the daemon's pid and the socket it
/// serves, written before any of its start's work (`lock_holder`: a
/// client whose own daemon lost the race tells a holder still starting
/// from a stuck one, and one on another socket from both).
pub fn acquire_instance_lock() -> Result<Option<File>> {
    use std::io::Write;
    rlord_core::private::dir(&paths::data_dir())?;
    let path = lock_path();
    // Not truncated on open: a daemon that loses the race must not wipe
    // the holder's pid.
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    // SAFETY: plain syscall on a valid fd we own.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::EWOULDBLOCK) {
            return Ok(None);
        }
        return Err(e).with_context(|| format!("locking {}", path.display()));
    }
    // Who holds it and the socket it serves (`lock_holder`).
    let text = lock_text(std::process::id(), &paths::socket_path());
    f.set_len(0)
        .and_then(|_| f.write_all(text.as_bytes()))
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(Some(f))
}

/// The daemon's instance lock: in the data dir, next to what it protects.
fn lock_path() -> PathBuf {
    paths::data_dir().join("daemon.lock")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch data dir keeps its log (in its state dir when that is set
    /// too); otherwise the platform's place.
    #[test]
    fn the_log_follows_a_data_dir_set_elsewhere() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| PathBuf::from(v))
            }
        };
        let home = env(&[("HOME", "/h")]);
        assert_eq!(
            log_place_in(&home, true),
            (PathBuf::from("/h/Library/Logs/rlordd.log"), false)
        );
        assert_eq!(
            log_place_in(&home, false),
            (
                PathBuf::from("/h/.local/state/robot-overlord/rlordd.log"),
                true
            )
        );
        let data = env(&[("HOME", "/h"), ("XDG_DATA_HOME", "/s/data")]);
        for macos in [true, false] {
            assert_eq!(
                log_place_in(&data, macos),
                (PathBuf::from("/s/data/robot-overlord/rlordd.log"), true)
            );
        }
        let both = env(&[
            ("HOME", "/h"),
            ("XDG_DATA_HOME", "/s/data"),
            ("XDG_STATE_HOME", "/s/state"),
        ]);
        assert_eq!(
            log_place_in(&both, true).0,
            PathBuf::from("/s/state/robot-overlord/rlordd.log")
        );
        // The default data dir spelled out (a trailing slash too): the
        // documented place.
        for d in ["/h/.local/share", "/h/.local/share/"] {
            let same = |k: &str| match k {
                "HOME" => Some(PathBuf::from("/h")),
                "XDG_DATA_HOME" => Some(PathBuf::from(d)),
                _ => None,
            };
            assert_eq!(
                log_place_in(&same, true).0,
                PathBuf::from("/h/Library/Logs/rlordd.log")
            );
            assert_eq!(
                log_place_in(&same, false).0,
                PathBuf::from("/h/.local/state/robot-overlord/rlordd.log")
            );
        }
        // A state dir alone on macOS: the user's own log stays put.
        let state = env(&[("HOME", "/h"), ("XDG_STATE_HOME", "/s/state")]);
        assert_eq!(
            log_place_in(&state, true).0,
            PathBuf::from("/h/Library/Logs/rlordd.log")
        );
    }

    /// Who is stuck when the wait gives up: only ever a confirmed holder
    /// serving our socket that predates this call. One started since (our
    /// own child, the service's for this restart) is still starting; one
    /// on another socket is reported; a daemon that took the lock and
    /// died is a failed start.
    #[test]
    fn a_wait_that_gives_up_names_only_an_older_holder_on_our_socket() {
        use Verdict::*;
        let ours = Path::new("/run/a/daemon.sock");
        let on = |pid: i32, s: &str| Holder {
            pid,
            socket: Some(PathBuf::from(s)),
        };
        let here = |pid| on(pid, "/run/a/daemon.sock");
        let there = |pid| on(pid, "/run/b/daemon.sock");
        let lost = |h: Holder| Some(BowOut::LostTo(Some(h)));
        let v = |b: Option<BowOut>, h: Option<Holder>, old, predates| {
            verdict(b.as_ref(), h.as_ref(), old, ours, predates)
        };
        // Ours lost the lock: to an older holder (stuck), or to one
        // started since (starting).
        assert_eq!(v(lost(here(7)), Some(here(7)), None, true), Stuck(7));
        assert_eq!(v(lost(here(7)), Some(here(7)), None, false), Starting(7));
        // ...which since gave way to another confirmed daemon: starting.
        assert_eq!(v(lost(here(7)), Some(here(8)), None, false), Starting(8));
        assert_eq!(
            v(Some(BowOut::LostTo(None)), Some(here(8)), None, false),
            Starting(8)
        );
        assert_eq!(
            v(lost(there(7)), Some(there(7)), None, true),
            Elsewhere(there(7))
        );
        // (The holder exited: it failed to start, respawns used up.)
        assert_eq!(v(lost(here(7)), None, None, false), Failed(7));
        assert_eq!(v(lost(there(7)), None, None, false), Foreign);
        assert_eq!(v(Some(BowOut::LostTo(None)), None, None, false), Foreign);
        // A record without its socket (not ours to judge): never stuck.
        let unknown = Holder {
            pid: 7,
            socket: None,
        };
        assert_eq!(
            v(lost(unknown.clone()), Some(unknown.clone()), None, true),
            Foreign
        );
        assert_eq!(v(None, Some(unknown), None, true), NotStarted);
        // Ours took the lock and died.
        assert_eq!(v(Some(BowOut::OursFailed(5)), None, None, false), Failed(5));
        // No bow-out: our own child, or the service's daemon for this
        // restart, still starting (never stuck); an older one is.
        assert_eq!(v(None, Some(here(9)), Some(3), false), Starting(9));
        assert_eq!(v(None, Some(here(9)), Some(3), true), Stuck(9));
        assert_eq!(v(None, Some(there(9)), Some(3), true), Elsewhere(there(9)));
        assert_eq!(v(None, Some(here(3)), Some(3), true), NotStarted);
        assert_eq!(v(None, None, Some(3), false), NotStarted);
    }

    /// Signalled only as the confirmed holder, on our socket, silent.
    #[test]
    fn only_a_silent_holder_on_our_socket_is_stopped() {
        let ours = Path::new("/run/a/daemon.sock");
        let h = |pid: i32, s: Option<&str>| Holder {
            pid,
            socket: s.map(PathBuf::from),
        };
        assert!(still_stuck(
            Some(&h(7, Some("/run/a/daemon.sock"))),
            7,
            ours,
            false
        ));
        // Answering now, another socket, no socket on record, another
        // pid, or no confirmed holder: left alone.
        assert!(!still_stuck(
            Some(&h(7, Some("/run/a/daemon.sock"))),
            7,
            ours,
            true
        ));
        assert!(!still_stuck(
            Some(&h(7, Some("/run/b/daemon.sock"))),
            7,
            ours,
            false
        ));
        assert!(!still_stuck(Some(&h(7, None)), 7, ours, false));
        assert!(!still_stuck(
            Some(&h(8, Some("/run/a/daemon.sock"))),
            7,
            ours,
            false
        ));
        assert!(!still_stuck(None, 7, ours, false));
    }

    /// The lock's record, written and read back; what is said of a daemon
    /// on another socket.
    #[test]
    fn the_lock_records_its_holder_and_socket() {
        let s = Path::new("/run/a/daemon.sock");
        assert_eq!(
            parse_lock(&lock_text(42, s)),
            Some(Holder {
                pid: 42,
                socket: Some(s.to_path_buf())
            })
        );
        assert_eq!(
            parse_lock("42"),
            Some(Holder {
                pid: 42,
                socket: None
            })
        );
        assert_eq!(parse_lock("0\n/x"), None);
        assert_eq!(parse_lock(""), None);
        let h = Holder {
            pid: 42,
            socket: Some(PathBuf::from("/run/b/daemon.sock")),
        };
        let theirs = Path::new("/run/b/daemon.sock");
        let log = Path::new("/l/rlordd.log");
        assert_eq!(
            elsewhere_text(&h, theirs, s, true, log),
            "rlord's daemon (pid 42) is running on /run/b/daemon.sock, not \
             /run/a/daemon.sock: your XDG_RUNTIME_DIR differs"
        );
        assert!(elsewhere_text(&h, theirs, s, false, log).contains("left running"));
    }

    /// Linux's start time: field 22 of `/proc/<pid>/stat` after the
    /// command name (spaces and parentheses in it too), from boot.
    #[test]
    fn reads_a_start_time_from_proc() {
        let stat = "1234 (r (l) x) S 1 1234 1234 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 3 0 5000 99";
        assert_eq!(proc_start_secs(stat, 1_000, 100), Some(1_050.0));
        assert_eq!(proc_start_secs(stat, 1_000, 0), None);
        assert_eq!(proc_start_secs("1234 (r) S 1", 1_000, 100), None);
        assert_eq!(
            parse_btime("cpu 1 2\nbtime 1700000000\nprocesses 9\n"),
            Some(1_700_000_000)
        );
        assert_eq!(parse_btime("cpu 1"), None);
    }

    /// With a service unit, the log is the one it names.
    #[test]
    fn reads_the_log_a_service_unit_names() {
        let plist = "<dict>\n  <key>StandardOutPath</key>\n  <string>/o</string>\n  \
                     <key>StandardErrorPath</key>\n  <string>/Users/u/Library/Logs/rlordd.log</string>\n</dict>";
        assert_eq!(
            plist_log(plist),
            Some(PathBuf::from("/Users/u/Library/Logs/rlordd.log"))
        );
        assert_eq!(plist_log("<dict></dict>"), None);
        let unit = "[Service]\nExecStart=/bin/rlord daemon\nStandardOutput=append:/o.log\n\
                    StandardError=append:/home/u/.local/state/robot-overlord/rlordd.log\n";
        assert_eq!(
            unit_log(unit),
            Some(PathBuf::from(
                "/home/u/.local/state/robot-overlord/rlordd.log"
            ))
        );
        assert_eq!(
            unit_log("StandardOutput=file:/x\n"),
            Some(PathBuf::from("/x"))
        );
        assert_eq!(unit_log("StandardError=journal\n"), None);
        let home = std::env::var("HOME").unwrap_or_default();
        assert_eq!(
            unit_log("StandardError=append:%h/.local/state/a%%b/rlordd.log\n"),
            Some(std::path::PathBuf::from(format!(
                "{home}/.local/state/a%b/rlordd.log"
            )))
        );
    }

    #[test]
    fn reads_ps_elapsed_times() {
        assert_eq!(parse_etime("00:07"), Some(7));
        assert_eq!(parse_etime("12:34"), Some(754));
        assert_eq!(parse_etime("01:02:03"), Some(3723));
        assert_eq!(parse_etime("2-01:02:03"), Some(2 * 86400 + 3723));
        assert_eq!(parse_etime(""), None);
        assert_eq!(parse_etime("x:01"), None);
        // This process started a moment ago.
        let started = process_started(std::process::id() as i32).unwrap();
        assert!(started <= std::time::SystemTime::now());
    }

    #[test]
    fn reads_the_zombie_state_from_proc_stat() {
        assert!(stat_is_zombie("2147 (rlord) Z 1 2147 2147 0 -1 4228"));
        assert!(!stat_is_zombie("2147 (rlord) S 1 2147 2147 0 -1 4228"));
        // The command name may hold spaces and parentheses.
        assert!(stat_is_zombie("9 (a) Z (b)) Z 1 9"));
        assert!(!stat_is_zombie("9 (a) Z (b)) R 1 9"));
        assert!(!stat_is_zombie(""));
        // This process is running.
        assert!(!is_zombie(std::process::id() as i32));
    }
}
