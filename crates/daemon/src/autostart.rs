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
pub fn log_path() -> PathBuf {
    log_place().0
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
        service::kick(true)?;
        return wait_for_new(socket, old, None);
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
    stop_holder(pid)?;
    start_daemon(socket, Some(pid))
}

/// Stop the stuck lock holder `pid`: SIGTERM, then SIGKILL if it hasn't
/// exited after `STOP_TIMEOUT`. Each signal only while `lock_holder`
/// still names it (a pid is never signalled once it may be another
/// process's).
fn stop_holder(pid: i32) -> Result<()> {
    for (sig, name) in [(libc::SIGTERM, "SIGTERM"), (libc::SIGKILL, "SIGKILL")] {
        if lock_holder() != Some(pid) {
            return Ok(()); // gone, or no longer the holder
        }
        eprintln!("rlord: {name} to pid {pid}");
        // SAFETY: plain syscall; `pid` was just confirmed as the holder.
        unsafe { libc::kill(pid, sig) };
        if wait_exit(pid, STOP_TIMEOUT) {
            return Ok(());
        }
    }
    bail!("the stuck daemon (pid {pid}) did not exit after SIGKILL")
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
    if service::installed() {
        service::kick(false)?;
        wait_for_new(socket, old, None)
    } else {
        wait_for_new(socket, old, Some(spawn_detached()?))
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
/// spawned) exits first, it lost the instance lock: another daemon holds
/// it. One confirmed as a live `rlord daemon` that took this data dir's
/// lock (`lock_holder`) is still starting: it gets `START_TIMEOUT` from
/// then, and past that it is stuck (`HolderStuck`). A holder that can't be
/// confirmed gets only `LOCK_HOLDER_GRACE`. A confirmed holder that exits
/// meanwhile frees the lock: ours is spawned again (twice at most). With
/// no child (the service manager starts the daemon), the holder is looked
/// for each second: one still starting at the deadline is stuck too.
fn wait_for_new(socket: &Path, old: Option<i32>, mut child: Option<Child>) -> Result<()> {
    let mut deadline = Instant::now() + START_TIMEOUT;
    // Once ours bowed out: the lock's holder, if confirmed.
    let mut bowed_out: Option<Option<i32>> = None;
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
        if bowed_out.is_none()
            && child
                .as_mut()
                .is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))))
        {
            let holder = lock_holder();
            match holder {
                Some(_) => {
                    deadline = Instant::now() + START_TIMEOUT;
                    say_at = Some(Instant::now() + SAY_WAITING);
                }
                None => deadline = deadline.min(Instant::now() + LOCK_HOLDER_GRACE),
            }
            bowed_out = Some(holder);
        }
        // Started by the service manager: say so once its daemon holds the
        // lock (`lock_holder` runs `ps`: looked for each second only).
        let waiting_on = match bowed_out {
            Some(h) => h,
            None if child.is_none() && !said => {
                if looked.is_none_or(|t| t.elapsed() >= SAY_WAITING) {
                    looked = Some(Instant::now());
                    let h = lock_holder().filter(|&h| Some(h) != old);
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
        if let Some(Some(pid)) = bowed_out {
            if !alive(pid) && respawns < 2 {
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
    match verdict(bowed_out, lock_holder(), old) {
        Verdict::Stuck(pid) => Err(HolderStuck {
            pid,
            socket: socket.to_path_buf(),
        }
        .into()),
        Verdict::Foreign => bail!(
            "another process holds rlord's daemon lock ({}) but nothing answers on {}, and it \
             isn't an rlord daemon that is starting; see {}",
            lock_path().display(),
            socket.display(),
            log_path().display()
        ),
        Verdict::NotStarted => bail!(
            "daemon did not start within {START_TIMEOUT:?}; see {}",
            log_path().display()
        ),
    }
}

/// Why `wait_for_new` gave up.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// A confirmed rlord daemon holds the lock and doesn't answer.
    Stuck(i32),
    /// Something holds the lock that isn't one.
    Foreign,
    /// No new daemon took the lock.
    NotStarted,
}

/// `wait_for_new`'s verdict at its deadline: `bowed_out` (ours lost the
/// lock, to this holder if confirmed), `holder` (`lock_holder` now),
/// `old` (the daemon being replaced: never the one that is stuck). With
/// no child of ours (the service manager's daemon, or ours still running
/// and not answering), a confirmed holder other than `old` is stuck.
fn verdict(bowed_out: Option<Option<i32>>, holder: Option<i32>, old: Option<i32>) -> Verdict {
    match bowed_out {
        Some(Some(pid)) if holder == Some(pid) => Verdict::Stuck(pid),
        Some(_) => Verdict::Foreign,
        None => match holder {
            Some(pid) if Some(pid) != old => Verdict::Stuck(pid),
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

/// The daemon holding the instance lock, when it can be confirmed: the
/// pid it wrote into `daemon.lock` on taking it (`acquire_instance_lock`),
/// a live `rlord daemon`, started before that was written (not a later
/// process that got the same pid). The lock file lives in the data dir,
/// so that daemon is this data dir's. None when any of it doesn't hold.
pub fn lock_holder() -> Option<i32> {
    let path = lock_path();
    let written = std::fs::metadata(&path).ok()?.modified().ok()?;
    let pid: i32 = std::fs::read_to_string(&path).ok()?.trim().parse().ok()?;
    if pid <= 0 || !alive(pid) || !is_rlord_daemon(pid) {
        return None;
    }
    // (A second's slack: start times are read to the second.)
    let started = process_started(pid)?;
    (started <= written + Duration::from_secs(2)).then_some(pid)
}

/// When process `pid` started: `ps`'s elapsed time, taken from now.
fn process_started(pid: i32) -> Option<std::time::SystemTime> {
    let o = Command::new("ps")
        .args(["-o", "etime=", "-p", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let secs = parse_etime(String::from_utf8_lossy(&o.stdout).trim())?;
    std::time::SystemTime::now().checked_sub(Duration::from_secs(secs))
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
/// Once taken, the lock file holds the daemon's pid, written before any
/// of its start's work (`lock_holder`: a client whose own daemon lost the
/// race tells a holder still starting from a stuck one).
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
    f.set_len(0)
        .and_then(|_| f.write_all(std::process::id().to_string().as_bytes()))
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

    /// Who is stuck when the wait gives up: the holder ours lost to, or,
    /// with no child of ours (a launchd or systemd unit starts the
    /// daemon), the confirmed holder unless it is the daemon replaced.
    #[test]
    fn a_wait_that_gives_up_names_the_stuck_holder() {
        use Verdict::*;
        // Ours bowed out.
        assert_eq!(verdict(Some(Some(7)), Some(7), None), Stuck(7));
        assert_eq!(verdict(Some(Some(7)), None, None), Foreign);
        assert_eq!(verdict(Some(None), Some(9), None), Foreign);
        // The service manager's daemon (no child): it holds the lock and
        // never answers.
        assert_eq!(verdict(None, Some(9), Some(3)), Stuck(9));
        assert_eq!(verdict(None, Some(9), None), Stuck(9));
        // Only the old daemon, or nobody: nothing new started.
        assert_eq!(verdict(None, Some(3), Some(3)), NotStarted);
        assert_eq!(verdict(None, None, Some(3)), NotStarted);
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
