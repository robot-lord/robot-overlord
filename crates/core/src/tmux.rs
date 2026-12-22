//! tmux supervision. rlord runs its **own tmux server** (`tmux -L rlord`)
//! with a generated config (no status bar, no prefix, only rlord's keys): the
//! user's personal tmux is never touched, and tmux is an implementation
//! detail they don't see. One tmux session per rlord session; its agent runs
//! in one pane, pinned by id (`@rlord_pane`) — with the user's tmux profile
//! on (tmux_profile.rs) the user may add splits and windows around it. Session names are Docker-style `rlord-<adjective>-<noun>`
//! (names.rs), minted once and stored; never derived from the display name. `remain-on-exit` is set so an exited agent leaves a dead
//! pane (restartable in place via `respawn-pane -k`) instead of tearing the
//! tmux session down.
//!
//! Targeting rule: windows and panes are addressed by their unique tmux ids
//! (`@n`/`%n`, resolved via `list-panes`), NEVER by index — the user's tmux
//! config may set base-index/pane-base-index and shift all numbering (this
//! bit us on first contact with a real config).

use std::process::Command;

use anyhow::{bail, Context, Result};

/// tmux target for exact session-name match (`=` disables prefix matching).
fn exact(name: &str) -> String {
    format!("={name}")
}

/// Socket name of rlord's private tmux server (`tmux -L <name>`):
/// `RLORD_TMUX_SOCKET`, else `rlord`. Inside a test binary
/// (`in_test_binary`) never `rlord`, the user's real server: a scratch
/// `rlord-test-<pid>` unless the variable names another scratch socket.
/// Every tmux rlord runs goes through here (`tmux_cmd`), so no test can
/// reach the user's sessions, whatever it forgets to set.
pub fn socket_name() -> String {
    let env = std::env::var("RLORD_TMUX_SOCKET").ok();
    let name = resolve_socket(env.as_deref(), in_test_binary(), std::process::id());
    if env.as_deref() != Some(name.as_str()) && name != REAL_SOCKET {
        scratch_fallback(&name);
    }
    name
}

/// Which rlord tmux server is running: its socket file's device and
/// inode, new with every server (tmux makes the socket when it starts).
/// The socket's path is asked of tmux (`#{socket_path}`) once and kept;
/// after that, no process is spawned. None: unknown (no server answered
/// yet, asked again at most once a minute) or no server now.
pub fn server_identity() -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(socket_file()?).ok()?;
    Some((m.dev(), m.ino()))
}

type KnownSocket = (Option<std::path::PathBuf>, Option<std::time::Instant>);
static KNOWN_SOCKET: std::sync::Mutex<KnownSocket> = std::sync::Mutex::new((None, None));

/// Whether tmux has told rlord where its socket is (`server_identity`):
/// then no identity means no server.
pub fn socket_known() -> bool {
    KNOWN_SOCKET
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .0
        .is_some()
}

/// rlord's tmux server's socket file, as tmux reports it (`socket_path`).
fn socket_file() -> Option<std::path::PathBuf> {
    let mut k = KNOWN_SOCKET.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = &k.0 {
        return Some(p.clone());
    }
    if k.1
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60))
    {
        return None;
    }
    k.1 = Some(std::time::Instant::now());
    let p = run(&["display-message", "-p", "#{socket_path}"]).ok()?;
    let p = p.trim();
    if p.is_empty() {
        return None;
    }
    k.0 = Some(std::path::PathBuf::from(p));
    k.0.clone()
}

/// A test binary fell back to its scratch socket (`socket_name`): once,
/// put it in the process's environment, so what the test spawns (an
/// `rlord` it runs, a tmux job) uses it too, and kill that server when
/// the test process exits.
fn scratch_fallback(name: &str) {
    static SET: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    extern "C" fn kill_scratch_server() {
        if let Some(name) = SET.get() {
            let _ = Command::new("tmux")
                .args(["-L", name, "kill-server"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    SET.get_or_init(|| {
        // (Test processes only: `resolve_socket` falls back nowhere else.)
        std::env::set_var("RLORD_TMUX_SOCKET", name);
        // SAFETY: registers a plain `extern "C"` function, run at exit.
        unsafe { libc::atexit(kill_scratch_server) };
        name.to_string()
    });
}

/// `socket_name`, given `RLORD_TMUX_SOCKET`, whether this is a test
/// binary, and the process id.
fn resolve_socket(env: Option<&str>, test: bool, pid: u32) -> String {
    let name = env.filter(|s| !s.is_empty()).unwrap_or(REAL_SOCKET);
    if test && name == REAL_SOCKET {
        return format!("rlord-test-{pid}");
    }
    name.to_string()
}

/// The user's real server.
const REAL_SOCKET: &str = "rlord";

/// Whether this process is a cargo test binary: this crate's own unit
/// tests, or any other crate's (`target/<profile>/deps/<crate>-<hash>`,
/// which no installed or `cargo run` rlord is). Asked once.
pub fn in_test_binary() -> bool {
    static TEST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TEST.get_or_init(|| {
        cfg!(test)
            || std::env::current_exe()
                .ok()
                .is_some_and(|p| is_test_exe_path(&p))
    })
}

/// A cargo test binary's path: named `<crate>-<16 hex digits>`, in a
/// `deps` folder (`target/debug/deps/`), or in cargo's newer build-dir
/// layout `…/<hash>/out/` under the same hash.
fn is_test_exe_path(p: &std::path::Path) -> bool {
    fn name(p: Option<&std::path::Path>) -> Option<&str> {
        p.and_then(|d| d.file_name()).and_then(|n| n.to_str())
    }
    let Some(hash) = name(Some(p))
        .and_then(|n| n.rsplit_once('-'))
        .filter(|(krate, hash)| {
            !krate.is_empty() && hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(|(_, hash)| hash)
    else {
        return false;
    };
    let dir = p.parent();
    match name(dir) {
        Some("deps") => true,
        Some("out") => name(dir.and_then(|d| d.parent())) == Some(hash),
        _ => false,
    }
}

/// Config the private server starts with (written next to the database).
pub fn conf_path() -> std::path::PathBuf {
    crate::paths::data_dir().join("tmux.conf")
}

const CONF: &str = r#"# Generated by rlord — the config of rlord's private tmux server.
# Regenerated on every start; put your own tweaks in tmux.local.conf beside it.
set -g status off
set -g prefix None
set -g prefix2 None
unbind-key -a -T prefix
set -g escape-time 10
set -g history-limit 50000
set -g focus-events on
set -g extended-keys on
set -g default-terminal "tmux-256color"
set -as terminal-features ",*:RGB"
set -as terminal-features ",xterm*:extkeys"
set -g set-titles on
set -g set-titles-string '#S'
set -g detach-on-destroy on
# An agent's own copy (OSC 52) reaches the screens showing it: the user's
# terminal, and a browser page that holds the pane (which writes its
# clipboard, never reads it). No pane may read the clipboard or another
# pane's copy back (`-q`: tmux before 3.5 has no get-clipboard).
set -s set-clipboard on
set -sq get-clipboard off
"#;

/// Write the server config (cheap; idempotent).
pub fn write_conf() -> Result<()> {
    let p = conf_path();
    if let Some(d) = p.parent() {
        crate::private::dir(d)?;
    }
    let local = p.with_file_name("tmux.local.conf");
    let mut conf = CONF.to_string();
    // `[tmux] mouse` (on unless turned off; unreadable config: on).
    let cfg = crate::config::Config::load().ok();
    let mouse = cfg.as_ref().is_none_or(|c| c.tmux.mouse);
    conf.push_str(if mouse {
        "set -g mouse on\n"
    } else {
        "set -g mouse off\n"
    });
    // The user's imported tmux profile: its bindings live in tables only
    // sessions with the profile on can reach (see tmux_profile.rs).
    let profile = crate::tmux_profile::keys_path();
    if profile.exists() {
        conf.push_str(&format!(
            "source-file -q {}\n",
            shell_quote(&profile.to_string_lossy())
        ));
    }
    // Its light/dark theme hooks: server-wide, so only with the full
    // profile (`RLORD_TMUX_PROFILE` as `profile_env` has it, else the
    // config). The daemon switches them while the server runs
    // (`set_profile_theme`).
    let theme = crate::tmux_profile::theme_path();
    let env = profile_env();
    let setting = cfg.map_or(ProfileMode::Full, |c| c.tmux.profile);
    if theme.exists()
        && crate::tmux_profile::effective(setting, env.as_deref()).0 == ProfileMode::Full
    {
        conf.push_str(&format!(
            "source-file -q {}\nset -g {PROFILE_THEME} 1\n",
            shell_quote(&theme.to_string_lossy())
        ));
    }
    conf.push_str(&format!(
        "source-file {}\n",
        shell_quote(&write_hooks()?.to_string_lossy())
    ));
    if local.exists() {
        conf.push_str(&format!(
            "source-file {}\n",
            shell_quote(&local.to_string_lossy())
        ));
    }
    if std::fs::read_to_string(&p).ok().as_deref() != Some(conf.as_str()) {
        std::fs::write(&p, conf)?;
    }
    Ok(())
}

/// rlord's own theme hooks (`theme_hooks`), in a file of their own beside
/// the config: the config sources it, and so does loading the user's
/// theme hooks at run time (`set_profile_theme`). Written when it differs.
fn write_hooks() -> Result<std::path::PathBuf> {
    let p = conf_path().with_file_name("tmux.hooks.conf");
    if let Some(d) = p.parent() {
        crate::private::dir(d)?;
    }
    let want = theme_hooks();
    if std::fs::read_to_string(&p).ok().as_deref() != Some(want.as_str()) {
        std::fs::write(&p, want)?;
    }
    Ok(p)
}

/// `RLORD_TMUX_PROFILE` as the daemon has it (`tmux.profile_mode`, which
/// the `rlord` opening the list reports), set with `use_profile_env`;
/// until then (the CLI, a daemon just started), this process's own.
static PROFILE_ENV: std::sync::RwLock<Option<Option<String>>> = std::sync::RwLock::new(None);

/// The daemon's `RLORD_TMUX_PROFILE` (None: unset), for the server
/// config it writes (`write_conf`).
pub fn use_profile_env(env: Option<&str>) {
    *PROFILE_ENV.write().unwrap_or_else(|e| e.into_inner()) = Some(env.map(str::to_string));
}

fn profile_env() -> Option<String> {
    match PROFILE_ENV
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        Some(set) => set.clone(),
        None => crate::tmux_profile::env_value(std::env::var("RLORD_TMUX_PROFILE").ok().as_deref()),
    }
}

/// Kill rlord's whole tmux server (every session in it).
pub fn kill_server() -> Result<()> {
    let _ = run(&["kill-server"]); // "no server running" is fine
    Ok(())
}

/// Re-apply the generated config to a running server.
pub fn source_conf() -> Result<()> {
    write_conf()?;
    let p = conf_path();
    run(&["source-file", &p.to_string_lossy()])?;
    Ok(())
}

/// Restart the program in a session's pane (`respawn-pane -k`).
pub fn respawn_plain(session: &str, cmd: &str) -> Result<()> {
    let (_, pane) = window_pane_ids(session)?;
    run(&["respawn-pane", "-k", "-t", &pane, cmd])?;
    Ok(())
}

/// Whether a session on the user's default server is one an older rlord
/// made: `rlord_overlord`, `rlord_<session id>` (26-char lowercase ULID), or
/// the home session `rlord` while it is actually running rlord. A personal
/// session that merely has a similar name is left alone.
fn is_legacy_rlord_session(name: &str, pane_commands: impl FnOnce() -> String) -> bool {
    if name == "rlord" {
        return pane_commands().lines().any(|c| c.trim() == "rlord");
    }
    match name.strip_prefix("rlord_") {
        Some("overlord") => true,
        Some(id) => {
            id.len() == 26
                && id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        }
        None => false,
    }
}

/// Remove what older rlord versions left on the user's **default** tmux
/// server: the sessions it made (see `is_legacy_rlord_session`) and rlord's
/// root-table key bindings. Returns the session names killed.
pub fn cleanup_default_server() -> Vec<String> {
    // Only the real install has legacy state there; a test/alternate
    // server must never reach into the user's default tmux.
    if socket_name() != "rlord" {
        return vec![];
    }
    let tmux = |args: &[&str]| {
        Command::new("tmux")
            .env_remove("TMUX")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
    };
    let mut killed = Vec::new();
    for name in tmux(&["list-sessions", "-F", "#{session_name}"])
        .unwrap_or_default()
        .lines()
    {
        let panes = || {
            tmux(&[
                "list-panes",
                "-s",
                "-t",
                &exact(name),
                "-F",
                "#{pane_current_command}",
            ])
            .unwrap_or_default()
        };
        if is_legacy_rlord_session(name, panes)
            && tmux(&["kill-session", "-t", &exact(name)]).is_some()
        {
            killed.push(name.to_string());
        }
    }
    for line in tmux(&["list-keys", "-T", "root"])
        .unwrap_or_default()
        .lines()
    {
        if is_rlord_nav(line) {
            if let Some(key) = line.split_whitespace().nth(3) {
                tmux(&["unbind-key", "-n", key]);
            }
        }
    }
    killed
}

/// A `tmux` command aimed at rlord's server (used for exec'ing attach).
pub fn command() -> Command {
    tmux_cmd()
}

/// Whether this process runs inside rlord's tmux server (as opposed to
/// outside tmux, or inside the user's own tmux).
pub fn inside_rlord() -> bool {
    let Some(t) = std::env::var_os("TMUX") else {
        return false;
    };
    let t = t.to_string_lossy();
    let sock = t.split(',').next().unwrap_or("");
    std::path::Path::new(sock)
        .file_name()
        .is_some_and(|n| n.to_string_lossy() == socket_name())
}

fn tmux_cmd() -> Command {
    static CONF_WRITTEN: std::sync::Once = std::sync::Once::new();
    CONF_WRITTEN.call_once(|| {
        if let Err(e) = write_conf() {
            tracing::warn!(error = %e, "writing rlord tmux.conf");
        }
    });
    let mut c = Command::new("tmux");
    // A server started from here never keeps a pane's rlord identity.
    crate::agents::scrub_pane_env(&mut c);
    // Inside rlord's server, TMUX tells tmux which client/pane "current"
    // means; anywhere else it would point at the user's own tmux.
    if !inside_rlord() {
        c.env_remove("TMUX");
        // A pane id from another server: never let it reach rlord's server
        // (a server started from here would keep it in its environment).
        c.env_remove("TMUX_PANE");
    }
    c.args(["-L", &socket_name(), "-f"]);
    c.arg(conf_path());
    // Without a UTF-8 locale (e.g. the daemon under launchd, which starts
    // with no LANG) tmux rewrites tabs and non-ASCII in its output to `_`:
    // parsing breaks and captured screens are mangled.
    let utf8 = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .is_some_and(|v| v.to_ascii_uppercase().replace('-', "").contains("UTF8"));
    if !utf8 {
        // C.UTF-8 is the one UTF-8 locale every glibc/musl Linux has; macOS
        // has no C.UTF-8 but always en_US.UTF-8.
        let locale = if cfg!(target_os = "macos") {
            "en_US.UTF-8"
        } else {
            "C.UTF-8"
        };
        c.env("LC_CTYPE", locale);
    }
    c
}

fn run(args: &[&str]) -> Result<String> {
    let out = tmux_cmd()
        .args(args)
        .output()
        .context("running tmux (is tmux installed?)")?;
    if !out.status.success() {
        bail!(
            "tmux {} failed: {}",
            args.first().unwrap_or(&"?"),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The id (`@n`) of the window a session is showing.
pub fn current_window_id(session: &str) -> Result<String> {
    run(&[
        "display-message",
        "-p",
        "-t",
        &format!("{}:", exact(session)),
        "#{window_id}",
    ])
}

/// Rename a tmux session in place (attached clients stay attached).
pub fn rename_session(old: &str, new: &str) -> Result<()> {
    run(&["rename-session", "-t", &exact(old), new])?;
    Ok(())
}

/// The names of every session on rlord's server (one tmux call; none
/// without a server).
pub fn session_names() -> std::collections::HashSet<String> {
    run(&["list-sessions", "-F", "#{session_name}"])
        .map(|o| o.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn has_session(name: &str) -> bool {
    tmux_cmd()
        .args(["has-session", "-t", &exact(name)])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// One tmux session's agent pane, as `agent_panes` saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPane {
    /// The pane's id (`%3`; `respawn-pane -k` keeps it).
    pub pane: String,
    /// Its program exited (rlord keeps a dead agent pane on screen).
    pub dead: bool,
}

/// Each tmux session's agent pane, by tmux session name, only where it is
/// certain: the pinned pane (`@rlord_pane`) when it is in the session; with
/// no pin at all, the session's only pane. A pin whose pane isn't in the
/// session (moved by `join-pane`, or gone), or no pin and several panes:
/// left out (no verdict on it). One `list-panes -a` for every session.
/// Any failure, "no server running" included, is an error: nothing is
/// concluded from it.
pub fn agent_panes() -> Result<std::collections::HashMap<String, AgentPane>> {
    let out = run(&[
        "list-panes",
        "-a",
        "-F",
        &format!("#{{pane_id}}\t#{{pane_dead}}\t#{{{AGENT_PANE}}}\t#{{session_name}}"),
    ])?;
    Ok(parse_agent_panes(&out))
}

/// `agent_panes`' lines: pane id, dead (`1`), the session's pinned pane,
/// session name.
fn parse_agent_panes(out: &str) -> std::collections::HashMap<String, AgentPane> {
    // Per session: its pin, and its panes in order.
    let mut seen: std::collections::HashMap<String, (String, Vec<AgentPane>)> = Default::default();
    for l in out.lines() {
        let mut f = l.splitn(4, '\t');
        let (Some(pane), Some(dead), Some(pin), Some(session)) =
            (f.next(), f.next(), f.next(), f.next())
        else {
            continue;
        };
        let e = seen
            .entry(session.to_string())
            .or_insert_with(|| (pin.to_string(), Vec::new()));
        e.1.push(AgentPane {
            pane: pane.to_string(),
            dead: dead == "1",
        });
    }
    seen.into_iter()
        .filter_map(|(session, (pin, panes))| {
            let agent = if pin.is_empty() {
                // No pin: only a lone pane is surely the agent's.
                match panes.as_slice() {
                    [only] => only.clone(),
                    _ => return None,
                }
            } else {
                panes.into_iter().find(|p| p.pane == pin)?
            };
            Some((session, agent))
        })
        .collect()
}

/// Session option naming the agent's pane. With the user's tmux profile a
/// session can have splits and windows, and the agent's pane isn't
/// necessarily listed first (`split-window -b` puts the new one ahead).
const AGENT_PANE: &str = "@rlord_pane";

/// Resolve the session's agent window and pane to their unique tmux ids:
/// the pinned pane if it is still there, else the first one.
fn window_pane_ids(name: &str) -> Result<(String, String)> {
    let out = run(&[
        "list-panes",
        "-s",
        "-t",
        &exact(name),
        "-F",
        &format!("#{{window_id}} #{{pane_id}} #{{{AGENT_PANE}}}"),
    ])?;
    let panes: Vec<(&str, &str, &str)> = out
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, ' ');
            Some((f.next()?, f.next()?, f.next().unwrap_or("")))
        })
        .collect();
    let (w, p, _) = panes
        .iter()
        .find(|(_, p, pinned)| p == pinned)
        .or_else(|| panes.first())
        .context("session has no panes")?;
    Ok((w.to_string(), p.to_string()))
}

/// Record the session's current agent pane (first pane, if none recorded).
fn pin_agent_pane(name: &str) -> Result<()> {
    let (_, pane) = window_pane_ids(name)?;
    run(&[
        "set-option",
        "-t",
        &format!("{}:", exact(name)),
        AGENT_PANE,
        &pane,
    ])?;
    Ok(())
}

/// POSIX single-quote escaping.
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

/// Build the pane command: `exec env K=V... argv...`, fully quoted. Env is
/// embedded in the command (rather than tmux session env) so respawns are
/// deterministic and the vars reach hook subprocesses.
pub fn pane_command(env: &[(String, String)], argv: &[String]) -> String {
    pane_command_unsetting(&[], env, argv)
}

/// `pane_command`, with `unset` left out of the environment the pane
/// inherits (from tmux's own).
pub fn pane_command_unsetting(unset: &[&str], env: &[(String, String)], argv: &[String]) -> String {
    let mut parts = vec!["exec".to_string(), "env".to_string()];
    for u in unset {
        parts.push("-u".to_string());
        parts.push(shell_quote(u));
    }
    for (k, v) in env {
        parts.push(shell_quote(&format!("{k}={v}")));
    }
    parts.extend(argv.iter().map(|a| shell_quote(a)));
    parts.join(" ")
}

pub fn new_session(name: &str, cwd: &str, pane_cmd: &str) -> Result<()> {
    run(&["new-session", "-d", "-s", name, "-c", cwd, pane_cmd])?;
    // Dead pane instead of dead session when the agent exits. If this
    // follow-up fails, tear the half-made session down rather than leaking it.
    let configure = || -> Result<()> {
        pin_agent_pane(name)?;
        keep_agent_pane_on_exit(name)?;
        Ok(())
    };
    if let Err(e) = configure() {
        let _ = kill_session(name);
        return Err(e);
    }
    Ok(())
}

/// The agent's pane stays (dead) when the agent exits, so rlord can show it
/// stopped and restart it: `remain-on-exit` on that pane only. Panes the
/// user splits off close normally when their program exits. (Older rlord set
/// it on the whole window: that is undone here.) Idempotent.
pub fn keep_agent_pane_on_exit(session: &str) -> Result<()> {
    let (window_id, pane_id) = window_pane_ids(session)?;
    run(&["set-option", "-p", "-t", &pane_id, "remain-on-exit", "on"])?;
    run(&["set-option", "-wu", "-t", &window_id, "remain-on-exit"])?;
    Ok(())
}

/// A detached session with no rlord pane conventions (used for the TUI's
/// home session).
pub fn new_plain_session(name: &str, cwd: &str, cmd: &str) -> Result<()> {
    run(&["new-session", "-d", "-s", name, "-c", cwd, cmd])?;
    Ok(())
}

pub fn respawn_pane(name: &str, cwd: &str, pane_cmd: &str) -> Result<()> {
    let (_, pane_id) = window_pane_ids(name)?;
    run(&["respawn-pane", "-k", "-c", cwd, "-t", &pane_id, pane_cmd])?;
    // The agent runs in this pane now: pinned to it (when the pinned pane
    // was gone, `window_pane_ids` fell back to the first one), and kept on
    // screen when it exits. Best effort: the respawn itself went through.
    let pin = run(&[
        "set-option",
        "-t",
        &format!("{}:", exact(name)),
        AGENT_PANE,
        &pane_id,
    ])
    .and_then(|_| keep_agent_pane_on_exit(name));
    if let Err(e) = pin {
        tracing::debug!(session = name, error = %e, "re-pinning the agent pane");
    }
    Ok(())
}

/// Visible contents of the session's pane (for previews), plain text.
pub fn capture_pane(name: &str) -> Result<String> {
    let (_, pane_id) = window_pane_ids(name)?;
    run(&["capture-pane", "-p", "-t", &pane_id])
}

/// A pane's visible text, plain, by pane id (`%3`): the exact pane,
/// whatever is active.
pub fn capture_pane_id(pane_id: &str) -> Result<String> {
    run(&["capture-pane", "-p", "-t", pane_id])
}

/// A pane's text with colour/attribute escapes, by pane id (`%3`): the
/// exact pane, whatever is active.
pub fn capture_pane_id_ansi(pane_id: &str) -> Result<String> {
    run(&["capture-pane", "-p", "-e", "-t", pane_id])
}

/// Same, with ANSI colour/attribute escapes preserved (`-e`).
pub fn capture_pane_ansi(name: &str) -> Result<String> {
    let (_, pane_id) = window_pane_ids(name)?;
    run(&["capture-pane", "-p", "-e", "-t", &pane_id])
}

/// What a dead agent pane left: its program's exit status (when tmux knows
/// it) and its last lines (`clip_report`). None when the session or its
/// pane is gone, or the pane is still running.
pub fn dead_pane_report(session: &str) -> Option<(Option<i32>, String)> {
    let (_, pane) = window_pane_ids(session).ok()?;
    let state = run(&[
        "display-message",
        "-p",
        "-t",
        &pane,
        "#{pane_dead}\t#{pane_dead_status}",
    ])
    .ok()?;
    let (dead, status) = state.split_once('\t').unwrap_or((state.as_str(), ""));
    if dead != "1" {
        return None;
    }
    let text = run(&["capture-pane", "-p", "-t", &pane]).unwrap_or_default();
    Some((status.trim().parse().ok(), clip_report(&text)))
}

/// Most a failed start's report keeps of the pane's text.
const REPORT_MAX: usize = 400;

/// A dead pane's last lines: blank lines and trailing spaces dropped, then
/// the last `REPORT_MAX` characters (the error is at the end).
pub fn clip_report(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    let joined = lines.join("\n");
    let n = joined.chars().count();
    joined.chars().skip(n.saturating_sub(REPORT_MAX)).collect()
}

/// Kill a session, and the web view sessions grouped with it: a window
/// lives while any session links it, so the agent would otherwise keep
/// running under a browser's view.
pub fn kill_session(name: &str) -> Result<()> {
    if has_session(name) {
        for view in views_of(name) {
            let _ = run(&["kill-session", "-t", &exact(&view)]);
        }
        run(&["kill-session", "-t", &exact(name)])?;
    }
    Ok(())
}

// ---- clients (the overlord moves the user's terminal around) ----

/// A terminal attached to the tmux server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub name: String,
    pub session: String,
    /// Last input/output activity, epoch seconds.
    pub activity: i64,
    /// Its terminal window has focus. rlord's server has `focus-events on`
    /// (tmux 3.2+, rlord's minimum, reports it); a terminal that never
    /// reports focus reads as focused (tmux starts a client focused), so
    /// this is false only after it said it lost it.
    pub focused: bool,
}

/// The terminals attached to the server, people only: no control-mode
/// clients and no web views (`view_clients` has those), so a browser is
/// never taken for the user's terminal and moved around.
pub fn list_clients() -> Vec<Client> {
    people(all_clients())
}

/// Clients that aren't web views.
fn people(all: Vec<(Client, String)>) -> Vec<Client> {
    all.into_iter()
        .filter(|(c, _)| !is_view(&c.session))
        .map(|(c, _)| c)
        .collect()
}

/// Every non-control-mode client, with its session's group ("" if none).
fn all_clients() -> Vec<(Client, String)> {
    let Ok(out) = run(&[
        "list-clients",
        "-F",
        // Tab-separated: the session name (which may have spaces) last.
        "#{client_activity}\t#{client_control_mode}\t#{client_name}\t#{client_flags}\t#{session_group}\t#{session_name}",
    ]) else {
        return vec![]; // no server
    };
    parse_clients(&out)
}

/// `list-clients` lines as `all_clients` asks for them (tab-separated):
/// activity, control mode, name, flags (`attached,focused,UTF-8`), group,
/// session.
fn parse_clients(out: &str) -> Vec<(Client, String)> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.splitn(6, '\t');
            let activity = f.next()?.parse().ok()?;
            if f.next()? == "1" {
                return None; // control-mode client (a program, not a person)
            }
            let name = f.next()?.to_string();
            let flags = f.next()?;
            let group = f.next()?.to_string();
            let session = f.next()?.to_string();
            Some((
                Client {
                    activity,
                    name,
                    // tmux 3.2+ (rlord's minimum) lists `focused` among the
                    // flags ("Include focused in client flags", 3.2's
                    // CHANGES): a list without it says unfocused. No flags
                    // at all: no focus info, counted as focused.
                    focused: flags.is_empty() || flags.split(',').any(|x| x == "focused"),
                    session,
                },
                group,
            ))
        })
        .collect()
}

/// The user's terminal: the most recently active client that is showing
/// rlord (its home session or an rlord session), else the most recently
/// active client at all.
pub fn user_client<'a>(clients: &'a [Client], home: Option<&str>) -> Option<&'a Client> {
    let ours = |c: &&Client| {
        Some(c.session.as_str()) == home
            || c.session.ends_with("-rlord")
            || c.session.starts_with("rlord")
    };
    clients
        .iter()
        .filter(ours)
        .max_by_key(|c| c.activity)
        .or_else(|| clients.iter().max_by_key(|c| c.activity))
}

// ---- web views (a browser's pane, `docs/working/web-ui-remote.md`) ----
//
// A browser pane is a tmux client on a PTY attached to a throwaway "view
// session" grouped with the target: it shares the target's windows, but has
// its own status row (off) and key table (`rlord-web`: only mouse), and goes
// when its client does. The target never changes.

/// Name prefix of web view sessions (`webview-<n>`).
pub const VIEW_PREFIX: &str = "webview-";

/// The key table web views use: no keyboard bindings (keys go to the pane;
/// rlord's navigation, the user's profile and any prefix are unreachable),
/// and copies of root's pane mouse bindings (`bind_web_table`).
pub const WEB_TABLE: &str = "rlord-web";

/// Whether a tmux session is a web view session.
pub fn is_view(session: &str) -> bool {
    session.starts_with(VIEW_PREFIX)
}

/// Whether a root key is a pane mouse key the web table copies.
fn is_pane_mouse_key(key: &str) -> bool {
    key.ends_with("Pane")
        && ["Wheel", "Mouse", "DoubleClick", "TripleClick"]
            .iter()
            .any(|p| key.starts_with(p))
}

/// (Re)make the web key table from root's current pane mouse bindings
/// (`MouseDown1Pane`, `WheelUpPane`, …: selecting, copy mode on the wheel,
/// passthrough to mouse apps). Call before attaching a view: the root table
/// changes with config reloads and is gone with the server. Idempotent.
pub fn bind_web_table() -> Result<()> {
    let mut conf = String::new();
    for (key, cmd) in bindings("root") {
        if is_pane_mouse_key(&key) {
            conf.push_str(&format!("bind-key -T {WEB_TABLE} {key} {cmd}\n"));
        }
    }
    // (Errors when the table doesn't exist yet: fine.)
    let _ = run(&["unbind-key", "-a", "-T", WEB_TABLE]);
    if conf.is_empty() {
        return Ok(());
    }
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("rlord-web-keys-{}-{n}.conf", std::process::id()));
    std::fs::write(&tmp, conf)?;
    let r = run(&["source-file", &tmp.to_string_lossy()]);
    let _ = std::fs::remove_file(&tmp);
    r.map(|_| ())
}

/// The tmux client a web view runs in its PTY: one invocation that makes
/// view session `view` grouped with `target`, attaches, and sets the view's
/// options (status row off, the web key table, gone when unattached).
/// Checks `target` exists first: `new-session -t` on a missing name makes a
/// fresh shell instead of failing. After attaching, confirm with
/// `view_shows` (the target can go in between).
///
/// The client is `ignore-size`: no browser or phone ever sizes the window
/// by itself; only the daemon does, for the screen that holds the pane
/// (`resize_window`). `read_only`: a view-only device's client, which tmux
/// gives no keys at all.
pub fn view_command(target: &str, view: &str, read_only: bool) -> Result<Command> {
    view_command_for(target, view, read_only, false)
}

/// `view_command`, and with `page_scrolls` a view whose page keeps its own
/// history (the desktop page, which prefills it with `capture_history`):
/// the view session has `mouse off`, so tmux asks the page for the mouse
/// only when the agent does and passes the agent's events straight on.
/// The wheel then scrolls the page's buffer (or reaches an agent that
/// asked for the mouse), never tmux's copy mode, and a plain drag selects
/// in the page.
pub fn view_command_for(
    target: &str,
    view: &str,
    read_only: bool,
    page_scrolls: bool,
) -> Result<Command> {
    if !is_view(view) {
        bail!("{view:?} isn't a web view session name");
    }
    if !has_session(target) {
        bail!("tmux session {target} is not running");
    }
    let v = format!("{}:", exact(view));
    let mut c = tmux_cmd();
    c.env_remove("TMUX")
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .args([
            "new-session",
            "-f",
            if read_only {
                "ignore-size,read-only"
            } else {
                "ignore-size"
            },
            "-t",
            &exact(target),
            "-s",
            view,
        ]);
    for (opt, val) in [
        ("status", "off"),
        ("key-table", WEB_TABLE),
        ("destroy-unattached", "on"),
    ] {
        c.args([";", "set-option", "-t", &v, opt, val]);
    }
    if page_scrolls {
        c.args([";", "set-option", "-t", &v, "mouse", "off"]);
    }
    Ok(c)
}

/// At most this many bytes of a pane's history are handed to a page.
pub const HISTORY_MAX_BYTES: usize = 1 << 20;

/// The inline history of session `name`'s agent pane: the lines above its
/// screen, oldest first, at most `max` of them and `HISTORY_MAX_BYTES`
/// (the newest kept), with colour escapes and wrapped lines joined
/// (`capture-pane -e -J`). Empty when there is none, or while the pane is
/// on its alternate screen (a full-screen agent keeps its own history).
pub fn capture_history(name: &str, max: usize) -> Result<String> {
    let (_, pane) = window_pane_ids(name)?;
    let info = run(&[
        "display-message",
        "-p",
        "-t",
        &pane,
        "#{history_size} #{alternate_on}",
    ])?;
    let (size, alt) = info.split_once(' ').unwrap_or((&info, "0"));
    let size: usize = size.trim().parse().unwrap_or(0);
    let n = size.min(max);
    if n == 0 || alt.trim() == "1" {
        return Ok(String::new());
    }
    let out = tmux_cmd()
        .args(["capture-pane", "-p", "-e", "-J", "-t", &pane])
        .args(["-S", &format!("-{n}"), "-E", "-1"])
        .output()
        .context("running tmux (is tmux installed?)")?;
    if !out.status.success() {
        bail!(
            "tmux capture-pane failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(clip_history(&String::from_utf8_lossy(&out.stdout)))
}

/// The newest whole lines of `text` that fit in `HISTORY_MAX_BYTES`.
fn clip_history(text: &str) -> String {
    if text.len() <= HISTORY_MAX_BYTES {
        return text.to_string();
    }
    let cut = text.len() - HISTORY_MAX_BYTES;
    // (By bytes: `cut` may fall inside a character; a newline never does.)
    let from = text.as_bytes()[cut..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(text.len(), |i| cut + i + 1);
    text[from..].to_string()
}

/// Whether view session `view` shows `target`'s window (made by
/// `view_command`, not a stray shell).
pub fn view_shows(view: &str, target: &str) -> bool {
    match (current_window_id(view), current_window_id(target)) {
        (Ok(a), Ok(b)) => !a.is_empty() && a == b,
        _ => false,
    }
}

/// A session's group ("" when it isn't grouped).
fn session_group(session: &str) -> String {
    run(&[
        "display-message",
        "-p",
        "-t",
        &format!("{}:", exact(session)),
        "#{session_group}",
    ])
    .unwrap_or_default()
}

/// The web view sessions grouped with `target`. (By group, not name: a
/// group keeps the name it was made with when the target is renamed.)
fn views_of(target: &str) -> Vec<String> {
    let group = session_group(target);
    if group.is_empty() {
        return vec![];
    }
    run(&["list-sessions", "-F", "#{session_group}\t#{session_name}"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(g, name)| *g == group && is_view(name))
        .map(|(_, name)| name.to_string())
        .collect()
}

/// The web views showing `target`, as clients of `target` itself (their
/// `activity` is the browser's last input), so "is someone typing in it"
/// counts a browser too.
pub fn view_clients(target: &str) -> Vec<Client> {
    let all = all_clients();
    if !all.iter().any(|(c, _)| is_view(&c.session)) {
        return vec![]; // no web views: skip asking for the group
    }
    let group = session_group(target);
    views_in_group(all, &group, target)
}

fn views_in_group(all: Vec<(Client, String)>, group: &str, target: &str) -> Vec<Client> {
    all.into_iter()
        .filter(|(c, g)| !group.is_empty() && g == group && is_view(&c.session))
        .map(|(c, _)| Client {
            session: target.to_string(),
            ..c
        })
        .collect()
}

/// Kill web view sessions no client is attached to (left by a bridge that
/// died between making one and attaching). Returns their names.
pub fn sweep_views() -> Vec<String> {
    let out = run(&[
        "list-sessions",
        "-F",
        "#{session_attached}\t#{session_name}",
    ]);
    out.unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(n, name)| *n == "0" && is_view(name))
        .filter(|(_, name)| run(&["kill-session", "-t", &exact(name)]).is_ok())
        .map(|(_, name)| name.to_string())
        .collect()
}

// ---- control: a session another screen holds (`daemon/src/control.rs`) ----
//
// While a page or a phone holds a session's pane, the terminal's keys must
// not reach it. tmux can't make a client read-only and back, so the
// session's `key-table` is pointed at rlord's `rlord-held` table: rlord's
// navigation keys, the take-over key, and `Any` bound to a message. View
// sessions have their own key table, so only real terminals are affected.
// Keys typed faster than `assume-paste-time` apart count as a paste and
// skip key tables, so it is 0 while held. (A bracketed paste from the
// terminal still reaches the pane on tmux 3.4 and later: accepted.)

/// The key table of a session another screen holds.
pub const HELD_TABLE: &str = "rlord-held";
/// The held session's line: who holds it and the take key. Shown by
/// `Any` and on the hint bar.
const HELD_LINE: &str = "@rlord-held";
/// What the held session had before (`-`: nothing of its own), restored
/// when it is let go.
const HELD_TABLE_SAVED: &str = "@rlord_held_table";
const HELD_PASTE_SAVED: &str = "@rlord_held_paste";

/// (Re)make `rlord-held`: each `(key, command)` in `keys` (rlord's
/// navigation keys and the take key, as `run-shell -b` commands), root's
/// status click (the hints), and `Any` saying who holds the session.
/// Idempotent; call before holding a session (the table is gone with the
/// server).
pub fn bind_held_table(keys: &[(String, String)]) -> Result<()> {
    // (Errors when the table doesn't exist yet: fine.)
    let _ = run(&["unbind-key", "-a", "-T", HELD_TABLE]);
    for (key, cmd) in keys {
        run(&["bind-key", "-T", HELD_TABLE, key, "run-shell", "-b", cmd])?;
    }
    if let Some((_, cmd)) = bindings("root")
        .into_iter()
        .find(|(k, _)| k == STATUS_CLICK)
    {
        let conf = format!("bind-key -T {HELD_TABLE} {STATUS_CLICK} {cmd}\n");
        source_conf_text(&conf)?;
    }
    // Not `-N`: a message held that way swallows the take key too.
    run(&[
        "bind-key",
        "-T",
        HELD_TABLE,
        "Any",
        "display-message",
        &format!("#{{{HELD_LINE}}}"),
    ])?;
    Ok(())
}

/// Source `conf` (tmux commands, one per line) on rlord's server.
fn source_conf_text(conf: &str) -> Result<()> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("rlord-keys-{}-{n}.conf", std::process::id()));
    std::fs::write(&tmp, conf)?;
    let r = run(&["source-file", &tmp.to_string_lossy()]);
    let _ = std::fs::remove_file(&tmp);
    r.map(|_| ())
}

/// Hold `session`'s keys for another screen: its key table becomes
/// `rlord-held` and `assume-paste-time` 0, what it had is saved (once:
/// holding again only changes `line`, or picks up a key table set since,
/// such as the user's profile turned on), and `line` is what a key press
/// and the hint bar say.
pub fn hold_keys(session: &str, line: &str) -> Result<()> {
    let t = format!("{}:", exact(session));
    let local =
        |opt: &str| run(&["show-options", "-qv", "-t", &t, opt]).map(|v| v.trim().to_string());
    let saved = local(HELD_TABLE_SAVED)?;
    let table = local("key-table")?;
    let mut cmds: Vec<Vec<String>> = Vec::new();
    let set = |opt: &str, val: &str| -> Vec<String> {
        ["set-option", "-t", &t, opt, val]
            .iter()
            .map(|s| s.to_string())
            .collect()
    };
    if saved.is_empty() {
        let paste = local("assume-paste-time")?;
        let or_none = |v: String| if v.is_empty() { "-".to_string() } else { v };
        let table = if table == HELD_TABLE {
            String::new()
        } else {
            table
        };
        cmds.push(set(HELD_TABLE_SAVED, &or_none(table)));
        cmds.push(set(HELD_PASTE_SAVED, &or_none(paste)));
    } else if !table.is_empty() && table != HELD_TABLE {
        cmds.push(set(HELD_TABLE_SAVED, &table));
    }
    cmds.push(set("key-table", HELD_TABLE));
    cmds.push(set("assume-paste-time", "0"));
    cmds.push(set(HELD_LINE, line));
    let mut args: Vec<&str> = Vec::new();
    for c in &cmds {
        if !args.is_empty() {
            args.push(";");
        }
        args.extend(c.iter().map(String::as_str));
    }
    run(&args)?;
    Ok(())
}

/// Give `session` its keys back (what `hold_keys` saved). Not held:
/// nothing changes.
pub fn release_keys(session: &str) -> Result<()> {
    let t = format!("{}:", exact(session));
    let saved_table = run(&["show-options", "-qv", "-t", &t, HELD_TABLE_SAVED])?;
    let saved_table = saved_table.trim();
    if saved_table.is_empty() {
        // Not held by rlord (or already let go); a line left alone goes.
        let _ = run(&["set-option", "-u", "-t", &t, HELD_LINE]);
        return Ok(());
    }
    let saved_paste = run(&["show-options", "-qv", "-t", &t, HELD_PASTE_SAVED])?;
    let mut args: Vec<String> = Vec::new();
    let mut push = |cmd: &[&str]| {
        if !args.is_empty() {
            args.push(";".into());
        }
        args.extend(cmd.iter().map(|s| s.to_string()));
    };
    for (opt, val) in [
        ("key-table", saved_table),
        ("assume-paste-time", saved_paste.trim()),
    ] {
        if val.is_empty() || val == "-" {
            push(&["set-option", "-u", "-t", &t, opt]);
        } else {
            push(&["set-option", "-t", &t, opt, val]);
        }
    }
    for opt in [HELD_LINE, HELD_TABLE_SAVED, HELD_PASTE_SAVED] {
        push(&["set-option", "-u", "-t", &t, opt]);
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run(&refs)?;
    Ok(())
}

/// The sessions whose keys rlord holds now (`hold_keys`): after a daemon
/// restart, which forgets who held what, they are let go.
pub fn held_sessions() -> Vec<String> {
    run(&[
        "list-sessions",
        "-F",
        &format!("#{{{HELD_TABLE_SAVED}}}\t#{{session_name}}"),
    ])
    .unwrap_or_default()
    .lines()
    .filter_map(|l| l.split_once('\t'))
    .filter(|(saved, _)| !saved.is_empty())
    .map(|(_, name)| name.to_string())
    .collect()
}

/// The size of `session`'s current window (columns, rows).
pub fn window_size(session: &str) -> Option<(u16, u16)> {
    let out = run(&[
        "display-message",
        "-p",
        "-t",
        &format!("{}:", exact(session)),
        "#{window_width} #{window_height}",
    ])
    .ok()?;
    let (w, h) = out.trim().split_once(' ')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// The client events that change who is looking at what: each runs
/// `rlord attention poke` (in the background), so the attention queue
/// looks at presence again. Checked on a scratch tmux 3.8 socket: all five
/// fire (focus in and out with `focus-events on`).
const PRESENCE_HOOKS: [&str; 5] = [
    "client-focus-in",
    "client-focus-out",
    "client-session-changed",
    "client-attached",
    "client-detached",
];

/// Set the presence hooks on rlord's server, at their own index (90) so
/// the user's own hooks of the same name stay.
pub fn set_presence_hooks(rlord_bin: &str) -> Result<()> {
    let cmd = format!(
        "run-shell -b {}",
        tmux_dq(&format!("{} attention poke", shell_quote(rlord_bin)))
    );
    // One call; a hook this tmux lacks doesn't stop the others
    // (`run_batch` then sets them one by one).
    let cmds: Vec<Vec<String>> = PRESENCE_HOOKS
        .iter()
        .map(|h| {
            vec![
                "set-hook".into(),
                "-g".into(),
                format!("{h}[90]"),
                cmd.clone(),
            ]
        })
        .collect();
    run_batch(&cmds).context("presence hooks not set")
}

/// Point a specific client at a session.
pub fn switch_client_of(client: &str, session: &str) -> Result<()> {
    run(&["switch-client", "-c", client, "-t", &exact(session)])?;
    Ok(())
}

/// The overlord's bar (`overlord::style`) on `session`, as commands for
/// `run_batch`.
pub fn style_session_cmds(
    session: &str,
    status_style: &str,
    status_left: &str,
) -> Vec<Vec<String>> {
    // (`set-option -t =name` doesn't resolve on tmux 3.8; `=name:` does.)
    session_option_cmds(
        session,
        &[
            ("status", "on".into()),
            ("status-style", status_style.into()),
            // Just the label: no window list, no clock/host on the right;
            // only the update notice, in the bar's own colours.
            ("status-right", crate::tmux_bar::update_piece(None)),
            ("status-right-length", "60".into()),
            ("window-status-format", String::new()),
            ("window-status-current-format", String::new()),
            ("status-left", status_left.into()),
            ("status-left-length", "40".into()),
        ],
        &[],
    )
}

/// Name of the client this process runs under (valid inside tmux / run-shell).
pub fn current_client() -> Option<String> {
    if !inside_rlord() {
        return None;
    }
    run(&["display-message", "-p", "#{client_name}"])
        .ok()
        .filter(|s| !s.is_empty())
}

/// The client this process runs under and the session it shows, in one
/// tmux call (a nav key's job: where the key was pressed). Not
/// `current_session`'s own-pane rule: a key binding's job has no pane of
/// its own.
pub fn current_client_session() -> (Option<String>, Option<String>) {
    if !inside_rlord() {
        return (None, None);
    }
    let out =
        run(&["display-message", "-p", "#{client_name}\t#{session_name}"]).unwrap_or_default();
    let mut f = out.splitn(2, '\t').map(|s| s.trim().to_string());
    let some = |s: Option<String>| s.filter(|s| !s.is_empty());
    (some(f.next()), some(f.next()))
}

/// Open a popup on `client` running `cmd`, without waiting for it to close
/// (`display-popup` blocks until then). Closes any popup already open there.
/// `border` is a tmux style for the popup's border (`fg=#cba6f7`), `style`
/// the popup's own (`plain_popup_style`).
#[allow(clippy::too_many_arguments)]
pub fn open_popup(
    client: &str,
    width: &str,
    height: &str,
    title: &str,
    border: &str,
    style: &str,
    cmd: &str,
) -> Result<()> {
    // (The close and the open in one tmux call: `-C` with no popup up
    // succeeds.)
    let mut child = tmux_cmd()
        .args([
            "display-popup",
            "-C",
            "-c",
            client,
            ";",
            "display-popup",
            "-c",
            client,
            "-E",
            "-w",
            width,
            "-h",
            height,
            "-b",
            "rounded",
            "-S",
            border,
            "-s",
            style,
            "-T",
            title,
            cmd,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("running tmux")?;
    // Reap it whenever the popup closes.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// `client`'s terminal size, width and height (None: no such client, or
/// no server).
pub fn client_size(client: &str) -> Option<(u16, u16)> {
    let out = run(&[
        "display-message",
        "-p",
        "-c",
        client,
        "#{client_width}x#{client_height}",
    ])
    .ok()?;
    parse_size(&out).filter(|&(w, h)| w > 0 && h > 0)
}

/// `WxH` (as `client_size` reads it and `rlord overlay --size` takes it).
pub fn parse_size(s: &str) -> Option<(u16, u16)> {
    let (w, h) = s.trim().split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Close the popup on `client`, if any.
pub fn close_popup(client: &str) -> Result<()> {
    run(&["display-popup", "-C", "-c", client])?;
    Ok(())
}

// ---- embedding: another program draws a session's pane and types into it ----

/// The session's pane id (`%n`).
pub fn pane_id(session: &str) -> Result<String> {
    Ok(window_pane_ids(session)?.1)
}

/// What the overlord's overlay needs of the session it shows, in one tmux
/// call: its agent window and pane (`window_pane_ids`), and its `prefix`,
/// `mode-keys` and `key-table` (`session_option`'s values).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub window: String,
    pub pane: String,
    pub prefix: String,
    pub mode_keys: String,
    pub key_table: String,
}

pub fn shown(session: &str) -> Result<Shown> {
    let out = run(&[
        "list-panes",
        "-s",
        "-t",
        &exact(session),
        "-F",
        &format!(
            "#{{window_id}}\t#{{pane_id}}\t#{{{AGENT_PANE}}}\t#{{prefix}}\t#{{mode-keys}}\t#{{key-table}}"
        ),
    ])?;
    parse_shown(&out).context("session has no panes")
}

/// `shown`'s lines, one per pane: the pinned pane's, else the first.
fn parse_shown(out: &str) -> Option<Shown> {
    let rows: Vec<Vec<&str>> = out
        .lines()
        .map(|l| l.splitn(6, '\t').collect::<Vec<_>>())
        .filter(|f| f.len() == 6)
        .collect();
    let row = rows
        .iter()
        .find(|f| f[1] == f[2])
        .or_else(|| rows.first())?;
    Some(Shown {
        window: row[0].to_string(),
        pane: row[1].to_string(),
        prefix: row[3].to_string(),
        mode_keys: row[4].to_string(),
        key_table: row[5].to_string(),
    })
}

/// Size the session's window to exactly `cols`×`rows` (the embedding view),
/// so the agent lays itself out for the space it is shown in.
pub fn resize_window(session: &str, cols: u16, rows: u16) -> Result<()> {
    resize_window_id(&window_pane_ids(session)?.0, cols, rows)
}

/// `resize_window` by the window's id (`@3`): one tmux call.
pub fn resize_window_id(window_id: &str, cols: u16, rows: u16) -> Result<()> {
    run(&[
        "resize-window",
        "-t",
        window_id,
        "-x",
        &cols.to_string(),
        "-y",
        &rows.to_string(),
    ])?;
    Ok(())
}

/// Hand the window's size back to tmux. `resize-window` pins a window to
/// `window-size manual`; unsetting that lets it follow whichever terminal
/// views it (the server default, `latest`).
pub fn auto_size_window(session: &str) -> Result<()> {
    let (window_id, _) = window_pane_ids(session)?;
    // (`resize-window -A` would pin it to manual again — just unset.)
    run(&["set-option", "-w", "-u", "-t", &window_id, "window-size"])?;
    Ok(())
}

/// One frame of a pane: its visible rows with ANSI attributes (trailing
/// blank rows kept, so row indices match the cursor), plus the cursor.
pub struct PaneFrame {
    pub ansi: String,
    pub cursor_x: u16,
    pub cursor_y: u16,
    pub cursor_visible: bool,
    /// The pane is in a mode (copy mode): the screen and cursor are the
    /// mode's.
    pub in_mode: bool,
    /// Copy mode's selection, in its history-line coordinates
    /// `[start_x, start_y, end_x, end_y]` (tmux doesn't draw it into a
    /// capture): see `screen_selection`.
    pub selection: Option<[i64; 4]>,
    /// Copy mode's scroll position, the pane's live history size and its
    /// height.
    pub scroll: i64,
    pub history: i64,
    pub height: i64,
    /// The size of the terminal (client) asked about, width and height:
    /// the overlay's, which tmux sized its popup from once, when it
    /// opened. None when no client was asked about.
    pub client_size: Option<(u16, u16)>,
}

/// The pane's history size now (copy mode works on a snapshot of it taken
/// when the mode begins: record it then, see `screen_selection`).
pub fn history_size(pane: &str) -> Option<i64> {
    run(&["display-message", "-p", "-t", pane, "#{history_size}"])
        .ok()
        .and_then(|v| v.parse().ok())
}

/// The selection on screen, ends inclusive and in reading order:
/// ((col, row), (col, row)). Copy mode numbers lines in the snapshot it took
/// on entry, whose history size was `history_at_entry`: screen row 0 shows
/// line `history_at_entry - scroll`. (The live history size moves while the
/// agent prints; the snapshot doesn't.)
pub fn screen_selection(
    sel: [i64; 4],
    history_at_entry: i64,
    scroll: i64,
    h: i64,
) -> Option<((u16, u16), (u16, u16))> {
    let [sx, sy, ex, ey] = sel;
    let top = history_at_entry - scroll; // history line shown on screen row 0
    let a = (sy - top, sx);
    let b = (ey - top, ex);
    let ((r0, c0), (r1, c1)) = if a <= b { (a, b) } else { (b, a) };
    if r1 < 0 || r0 >= h {
        return None;
    }
    // Clipped to the screen: a part above starts at the top-left.
    let (r0, c0) = if r0 < 0 { (0, 0) } else { (r0, c0) };
    let (r1, c1) = if r1 >= h {
        (h - 1, i64::from(u16::MAX))
    } else {
        (r1, c1)
    };
    let u = |v: i64| v.clamp(0, i64::from(u16::MAX)) as u16;
    Some(((u(c0), u(r0)), (u(c1), u(r1))))
}

/// `pane`'s screen and cursor, and (`client`: the overlay's terminal) that
/// client's size, all in one tmux call: the overlay runs it every frame.
pub fn capture_frame(pane: &str, client: Option<&str>) -> Result<PaneFrame> {
    // In copy mode: its cursor, and (-M) its screen with the selection.
    let mut head = "#{?pane_in_mode,#{copy_cursor_x},#{cursor_x}} \
                    #{?pane_in_mode,#{copy_cursor_y},#{cursor_y}} \
                    #{?pane_in_mode,1,#{cursor_flag}} #{pane_in_mode} \
                    #{?selection_present,#{selection_start_x}#,#{selection_start_y}#,\
                    #{selection_end_x}#,#{selection_end_y},-} \
                    #{?pane_in_mode,#{scroll_position},0} #{history_size} #{pane_height}"
        .to_string();
    let mut args = vec!["display-message", "-p"];
    if let Some(c) = client {
        head.push_str(" #{client_width} #{client_height}");
        args.extend(["-c", c]);
    }
    args.extend(["-t", pane, &head]);
    // One tmux invocation for both: the cursor line, then the screen.
    args.extend([";", "capture-pane", "-p", "-e", "-M", "-t", pane]);
    let out = tmux_cmd().args(&args).output().context("running tmux")?;
    if !out.status.success() {
        bail!(
            "tmux capture failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (head, ansi) = text.split_once('\n').unwrap_or((&text, ""));
    let fields: Vec<&str> = head.split_whitespace().collect();
    let num = |i: usize| -> i64 { fields.get(i).and_then(|v| v.parse().ok()).unwrap_or(0) };
    let mut f = fields.iter().map(|v| v.parse::<u16>().unwrap_or(0));
    Ok(PaneFrame {
        cursor_x: f.next().unwrap_or(0),
        cursor_y: f.next().unwrap_or(0),
        cursor_visible: f.next().unwrap_or(0) == 1,
        in_mode: f.next().unwrap_or(0) == 1,
        selection: fields.get(4).and_then(|f| {
            let n: Vec<i64> = f
                .split(',')
                .map(|v| v.parse().ok())
                .collect::<Option<_>>()?;
            n.try_into().ok()
        }),
        scroll: num(5),
        history: num(6),
        height: num(7),
        client_size: client.and_then(|_| {
            let n = |i: usize| fields.get(i)?.parse::<u16>().ok();
            Some((n(8)?, n(9)?))
        }),
        ansi: ansi.to_string(),
    })
}

/// Leave copy mode (or any mode) if the pane is in one.
pub fn cancel_mode(pane: &str) -> Result<()> {
    let cmd = format!("send-keys -t {pane} -X cancel");
    run(&["if-shell", "-F", "-t", pane, "#{pane_in_mode}", &cmd])?;
    Ok(())
}

/// Run a copy-mode command on a pane (`search-backward`, `jump-forward`, …),
/// `count` times.
pub fn copy_command(pane: &str, cmd: &str, arg: &str, count: Option<u32>) -> Result<()> {
    let n = count.map(|n| n.to_string());
    let mut args = vec!["send-keys", "-t", pane];
    if let Some(n) = n.as_deref() {
        args.extend(["-N", n]);
    }
    args.extend(["-X", cmd, "--", arg]);
    run(&args)?;
    Ok(())
}

/// The newest paste buffer's name, if any (rlord's own `rlord_…` buffers,
/// used for pasting into panes, aren't the user's).
pub fn newest_buffer() -> Option<String> {
    run(&["list-buffers", "-F", "#{buffer_name}"])
        .ok()
        .and_then(|o| {
            o.lines()
                .find(|n| !n.starts_with("rlord_"))
                .map(str::to_string)
        })
}

/// A paste buffer's contents, exactly (whitespace kept).
pub fn buffer_text(name: &str) -> Result<String> {
    let out = tmux_cmd()
        .args(["show-buffer", "-b", name])
        .output()
        .context("running tmux")?;
    if !out.status.success() {
        bail!("tmux show-buffer failed");
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Load `text` into paste buffer `name` and send it to the attached
/// client's clipboard with OSC 52 (`load-buffer -w`, tmux 3.2+; the
/// terminal must allow clipboard writes).
pub fn buffer_to_clipboard(name: &str, text: &str) -> Result<()> {
    use std::io::Write;
    let mut c = tmux_cmd()
        .args(["load-buffer", "-w", "-b", name, "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("running tmux")?;
    if let Some(mut i) = c.stdin.take() {
        i.write_all(text.as_bytes())?;
    }
    if !c.wait()?.success() {
        bail!("tmux load-buffer -w failed");
    }
    Ok(())
}

/// Every key table's bindings as (key, command), as `list-keys` prints
/// them (key unescaped: `\;` is `;`), by table: one tmux call.
pub fn all_bindings() -> std::collections::HashMap<String, Vec<(String, String)>> {
    let mut all: std::collections::HashMap<String, Vec<(String, String)>> = Default::default();
    for (table, key, cmd) in run(&["list-keys"])
        .unwrap_or_default()
        .lines()
        .filter_map(binding_line)
    {
        all.entry(table).or_default().push((key, cmd));
    }
    all
}

/// One key table's bindings as (key, command).
pub fn bindings(table: &str) -> Vec<(String, String)> {
    run(&["list-keys", "-T", table])
        .unwrap_or_default()
        .lines()
        .filter_map(binding_line)
        .map(|(_, key, cmd)| (key, cmd))
        .collect()
}

/// One `list-keys` line as (table, key, command).
fn binding_line(l: &str) -> Option<(String, String, String)> {
    let rest = l.trim_start().strip_prefix("bind-key")?.trim_start();
    let rest = rest.strip_prefix("-r").map(str::trim_start).unwrap_or(rest);
    let rest = rest.strip_prefix("-T")?.trim_start();
    let (table, rest) = rest.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let (key, cmd) = rest.split_once(char::is_whitespace)?;
    let key = key.strip_prefix('\\').unwrap_or(key);
    Some((table.to_string(), key.to_string(), cmd.trim().to_string()))
}

/// The keys a key table binds to entering copy mode (`copy-mode`, with
/// at most `-u`/`-e`): (key, whether it scrolls up a page on entry), from
/// that table's bindings (`all_bindings`). The user's own, honoured by
/// the overlay.
pub fn copy_mode_keys(bindings: Vec<(String, String)>) -> Vec<(String, bool)> {
    bindings
        .into_iter()
        .filter_map(|(key, cmd)| {
            let mut t = cmd.split_whitespace();
            (t.next()? == "copy-mode").then_some(())?;
            let flags: Vec<&str> = t.collect();
            flags
                .iter()
                .all(|f| matches!(*f, "-u" | "-e" | "-eu" | "-ue"))
                .then(|| (key, flags.iter().any(|f| f.contains('u'))))
        })
        .collect()
}

/// A server option's value (`copy-command`, …), empty if unset.
pub fn server_option(name: &str) -> String {
    run(&["show-options", "-sqv", name]).unwrap_or_default()
}

/// Expand a tmux format for a pane (`#{pane_search_string}`).
pub fn format(pane: &str, fmt: &str) -> String {
    run(&["display-message", "-p", "-t", pane, fmt]).unwrap_or_default()
}

/// Send a key to a pane `n` times (`send-keys -N`): a vi count.
pub fn send_key_repeat(pane: &str, n: u32, key: &str, literal: bool) -> Result<()> {
    let n = n.to_string();
    let mut args = vec!["send-keys", "-t", pane, "-N", n.as_str()];
    if literal {
        args.extend(["-l", "--"]);
    }
    args.push(key);
    run(&args)?;
    Ok(())
}

/// Put a pane in copy mode (no-op if it already is).
pub fn copy_mode(pane: &str) -> Result<()> {
    run(&["copy-mode", "-t", pane])?;
    Ok(())
}

/// Scroll a pane's history a few lines: up enters copy mode (leaving it at
/// the bottom, `-e`), as tmux's wheel binding does; down only in the mode.
pub fn scroll(pane: &str, up: bool) -> Result<()> {
    if up {
        run(&["copy-mode", "-e", "-t", pane])?;
    }
    let dir = if up { "scroll-up" } else { "scroll-down" };
    run(&["send-keys", "-t", pane, "-X", "-N", "3", dir])?;
    Ok(())
}

/// A session option's value (`prefix`, …), as the session sees it
/// (inherited from the global value when not set on it: `-A`).
pub fn session_option(session: &str, name: &str) -> Result<String> {
    // (show-options takes the plain name: `=name` isn't accepted there.)
    Ok(run(&["show-options", "-Aqv", "-t", session, name])?
        .trim()
        .to_string())
}

/// Send tmux key names (`Enter`, `C-c`, `M-x`, `Up`, …) to a pane.
pub fn send_keys(pane: &str, keys: &[&str]) -> Result<()> {
    let mut args = vec!["send-keys", "-t", pane];
    args.extend_from_slice(keys);
    run(&args)?;
    Ok(())
}

/// Type literal text into a pane.
pub fn send_text(pane: &str, text: &str) -> Result<()> {
    run(&["send-keys", "-t", pane, "-l", "--", text])?;
    Ok(())
}

/// Paste text into a pane as a bracketed paste (so multi-line text arrives as
/// one paste, not as a sequence of Enter-terminated lines).
pub fn paste(pane: &str, text: &str) -> Result<()> {
    use std::io::Write;
    let mut child = tmux_cmd()
        .args(["load-buffer", "-b", "rlord_paste", "-"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .context("running tmux")?;
    child
        .stdin
        .take()
        .context("no stdin")?
        .write_all(text.as_bytes())?;
    if !child.wait()?.success() {
        bail!("tmux load-buffer failed");
    }
    run(&["paste-buffer", "-p", "-d", "-b", "rlord_paste", "-t", pane])?;
    Ok(())
}

// ---- the user's tmux profile, per session ----

use crate::config::ProfileMode;
use crate::tmux_profile::TABLE as PROFILE_TABLE;

/// Marks a session whose profile is on: `full` or `keys` (from older rlord:
/// `1`, the full profile).
const PROFILE_ON: &str = "@rlord_profile";

/// The session and window options the profile set on a session (space
/// separated), for turning it off.
const PROFILE_SET: &str = "@rlord_profile_set";
const PROFILE_WSET: &str = "@rlord_profile_wset";

/// Server option marking the user's theme hooks as loaded
/// (`tmux.user.theme.conf`).
const PROFILE_THEME: &str = "@rlord_profile_theme";

/// The user's light/dark theme hooks on rlord's server: on only with the
/// full profile. The server config loads them at start (`write_conf`);
/// this switches them on a running server. `refresh` loads them again
/// (after a re-import). Off takes out the hooks (index 0, where the import
/// puts them) and the pane colours they manage, then re-reads
/// `tmux.local.conf` so the user's own tweaks still win. Anything else
/// their hook commands set stays until the server restarts
/// (`rlord reset --hard`).
pub fn set_profile_theme(on: bool, refresh: bool) -> Result<()> {
    let path = crate::tmux_profile::theme_path();
    let loaded = !run(&["show-options", "-gqv", PROFILE_THEME])?.is_empty();
    if on && path.exists() {
        if !loaded || refresh {
            // A bad line in the user's file (a theme file since deleted)
            // must not stop rlord's hooks reloading below, nor make every
            // sync retry it: the error is logged and the file counts as
            // loaded.
            if let Err(e) = run(&["source-file", &path.to_string_lossy()]) {
                tracing::warn!("loading your tmux theme hooks: {e:#}");
            }
            // rlord's own theme hooks again: an import before 1.25.0 sets
            // its hooks without an index, which replaces the whole array.
            run(&["source-file", &write_hooks()?.to_string_lossy()])?;
            run(&["set-option", "-g", PROFILE_THEME, "1"])?;
        }
        return Ok(());
    }
    if !loaded {
        return Ok(());
    }
    for h in crate::tmux_profile::THEME_HOOKS {
        let _ = run(&["set-hook", "-gu", &format!("{h}[0]")]);
    }
    for o in crate::tmux_profile::THEMED_WINDOW {
        let _ = run(&["set-option", "-gwu", o]);
    }
    run(&["set-option", "-gu", PROFILE_THEME])?;
    let local = conf_path().with_file_name("tmux.local.conf");
    if local.exists() {
        run(&["source-file", "-q", &local.to_string_lossy()])?;
    }
    Ok(())
}

/// What rlord's bar on an agent session shows (`tmux_bar`): its agent,
/// tint, display name and status, and rlord's keys.
pub struct AgentBar<'a> {
    pub hints: &'a [crate::tmux_bar::Hint],
    pub agent: &'a str,
    pub tint: &'static crate::tmux_bar::Tint,
    pub name: &'a str,
    /// `tmux_bar::status_value`.
    pub status: &'a str,
}

/// Session option holding what the bar was last set from (`bar_sig`):
/// while it matches, the bar is as rlord would set it and needn't be set
/// again. Turning a session's profile on or off clears it.
const BAR_SIG: &str = "@rlord-bar-sig";

/// An agent session's status bar. With the user's whole profile on:
/// rlord's keys lead the profile's status-right (re-applied after every
/// re-import), and the rest is theirs. Otherwise rlord's own bar
/// (`tmux_bar`): the agent, the session's name and status left, the keys
/// right, on a band in the session's tint. True when it (re)built rlord's
/// own bar. It always sets the bar; `bar_sig` tells when it needn't.
pub fn set_hint_bar(name: &str, bar: &AgentBar, profile_on: bool) -> Result<bool> {
    if !profile_on {
        run_batch(&own_bar(name, bar).0)?;
        return Ok(true);
    }
    let t = format!("{}:", exact(name));
    let sig = bar_sig(bar, true);
    // In the user's own bar: muted grey, whatever their colours, after
    // the held line. No rlord keys bound (rlord doesn't start without its
    // back key, so only for a moment, e.g. a config changed while
    // running): no keys, but still the held line.
    let hints = crate::tmux_bar::inline_hints(bar.hints);
    // The update notice (when there is one) before them.
    let styled = if bar.hints.is_empty() {
        HELD_HINT.to_string()
    } else {
        format!(
            "{HELD_HINT}{}#[fg=colour245] {hints} #[default]",
            full_update_piece()
        )
    };
    run(&["set-option", "-t", &t, HINTS_OPT, &styled])?;
    // Their profile hides the bar: respect it, marked as done while it
    // stays off (`bar_current`): turned on later, the keys go in then.
    if run(&["show-options", "-v", "-t", &t, "status"])?.trim() == "off" {
        run(&[
            "set-option",
            "-t",
            &t,
            BAR_SIG,
            &format!("{sig}{STATUS_OFF}"),
        ])?;
        return Ok(false);
    }
    let right = run(&["show-options", "-v", "-t", &t, "status-right"])?;
    let right = right.trim_end_matches('\n');
    let fresh = !right.contains(HINTS_REF);
    if fresh {
        run(&[
            "set-option",
            "-t",
            &t,
            "status-right",
            &format!("{HINTS_REF}{right}"),
        ])?;
    }
    // Room for the keys and the update notice on top of the user's own
    // length, every time (a bar set up by an older rlord has less).
    let len: usize = run(&["show-options", "-v", "-t", &t, "status-right-length"])?
        .trim()
        .parse()
        .unwrap_or(40);
    let added = run(&["show-options", "-qv", "-t", &t, RIGHT_ADDED])?
        .trim()
        .parse()
        .ok();
    let (want, add) = right_length(len, added, fresh, visible_len(&hints));
    if want != len || added != Some(add) {
        run(&[
            "set-option",
            "-t",
            &t,
            "status-right-length",
            &want.to_string(),
        ])?;
        run(&["set-option", "-t", &t, RIGHT_ADDED, &add.to_string()])?;
    }
    // Marked done only once the keys are in the bar.
    run(&["set-option", "-t", &t, BAR_SIG, &sig])?;
    Ok(false)
}

/// The update notice in the user's own bar (the whole profile): coloured
/// by `@rlord-theme`, as on rlord's own bar.
fn full_update_piece() -> String {
    let (d, l, p) = crate::tmux_bar::UPDATE_COLOURS;
    let fg = format!(
        "#{{?#{{==:#{{{t}}},dark}},{d},#{{?#{{==:#{{{t}}},light}},{l},{p}}}}}",
        t = crate::tmux_bar::THEME_OPT
    );
    crate::tmux_bar::update_piece(Some(&fg))
}

/// Columns the update notice may take in a bar: `↑ 1.28.0-dev.12 · `,
/// the longest command, the gap.
const UPDATE_ROOM: usize = 45;

/// Session option: how many columns rlord added to a whole-profile bar's
/// `status-right-length` (`right_length`).
const RIGHT_ADDED: &str = "@rlord-right-added";

/// A whole-profile bar's `status-right-length`: the user's own (`len`
/// less what rlord added before) plus room for rlord's keys (`hints_w`
/// wide) and the update notice. `added`: what `RIGHT_ADDED` says rlord
/// added; with the keys already in the bar but no record (a bar set up
/// before 1.28.0), what that rlord added, the keys alone. `fresh`: the
/// keys just went in (the length is the user's own). The length to set,
/// and what it adds.
fn right_length(len: usize, added: Option<usize>, fresh: bool, hints_w: usize) -> (usize, usize) {
    let before = if fresh {
        0
    } else {
        added.unwrap_or(hints_w + 2)
    };
    let base = len.saturating_sub(before);
    let add = hints_w + 2 + UPDATE_ROOM;
    (base + add, add)
}

/// Added to a whole-profile bar's signature while that bar is off.
const STATUS_OFF: &str = ":status-off";

/// Whether session `now`'s bar is as `set_hint_bar` would set it from
/// `bar` (`profile_on`: the whole profile): its signature matches, or,
/// with the whole profile, its bar was off when marked and still is.
pub fn bar_current(now: &SessionNow, bar: &AgentBar, profile_on: bool) -> bool {
    let sig = bar_sig(bar, profile_on);
    now.bar_sig == sig
        || (profile_on && now.status_off && now.bar_sig == format!("{sig}{STATUS_OFF}"))
}

/// What `set_hint_bar` sets a session's bar from, as a short signature
/// (`BAR_SIG`): the same while nothing that goes into the bar changed.
/// `profile_on`: rlord's keys in the user's own bar; else rlord's bar.
pub fn bar_sig(bar: &AgentBar, profile_on: bool) -> String {
    if profile_on {
        let hints = crate::tmux_bar::inline_hints(bar.hints);
        return format!("full:{:016x}", fnv(&[&hints, &full_update_piece()]));
    }
    own_bar_parts(bar).1
}

/// rlord's own bar on `name` (`set_hint_bar` without the profile) as
/// commands for `run_batch`, its signature (`bar_sig`) among them.
pub fn own_bar(name: &str, bar: &AgentBar) -> (Vec<Vec<String>>, String) {
    let (mut opts, sig) = own_bar_parts(bar);
    opts.push((BAR_SIG, sig.clone()));
    // The status only where it has none yet (a new tmux session): the
    // daemon keeps the one the list shows (`daemon::bar`), and this one
    // may be older.
    let cmds = session_option_cmds(
        name,
        &opts,
        &[(crate::tmux_bar::STATUS_OPT, bar.status.to_string())],
    );
    (cmds, sig)
}

/// rlord's own bar's options, and their signature.
fn own_bar_parts(bar: &AgentBar) -> (Vec<(&'static str, String)>, String) {
    let mut opts = crate::tmux_bar::session_options(bar.agent, bar.tint, bar.hints);
    opts.push((
        crate::tmux_bar::NAME_OPT,
        crate::tmux_bar::name_value(bar.name),
    ));
    let parts: Vec<&str> = opts.iter().flat_map(|(k, v)| [*k, v.as_str()]).collect();
    let sig = format!("own:{:016x}", fnv(&parts));
    (opts, sig)
}

/// FNV-1a over `parts`, each ended by a 0 byte: the same in every build.
fn fnv(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.bytes().chain([0]) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Keep rlord's bar on an agent session current: its display name and
/// status (`tmux_bar::name_value`, `status_value`). One tmux call.
pub fn set_bar_state(name: &str, label: &str, status: &str) -> Result<()> {
    run_batch(&bar_state_cmds(name, label, status))
}

/// `set_bar_state` as commands for `run_batch`.
pub fn bar_state_cmds(name: &str, label: &str, status: &str) -> Vec<Vec<String>> {
    session_option_cmds(
        name,
        &[
            (
                crate::tmux_bar::NAME_OPT,
                crate::tmux_bar::name_value(label),
            ),
            (crate::tmux_bar::STATUS_OPT, status.to_string()),
        ],
        &[],
    )
}

/// The update notice every bar reads (`tmux_bar::UPDATE_OPT`): set
/// globally to `notice` (version, update command), or unset with none.
/// Commands for `run_batch`.
pub fn update_notice_cmds(notice: Option<(&str, &str)>) -> Vec<Vec<String>> {
    use crate::tmux_bar::{UPDATE_CMD_OPT, UPDATE_OPT};
    let cmd = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    match notice {
        // (`#` doubled: drawn as text, never read as a format.)
        Some((version, command)) => vec![
            cmd(&[
                "set-option",
                "-g",
                UPDATE_CMD_OPT,
                &command.replace('#', "##"),
            ]),
            cmd(&["set-option", "-g", UPDATE_OPT, &version.replace('#', "##")]),
        ],
        None => vec![
            cmd(&["set-option", "-gu", UPDATE_OPT]),
            cmd(&["set-option", "-gu", UPDATE_CMD_OPT]),
        ],
    }
}

/// Set session options on `name`, and `if_unset` where the session has
/// none of its own yet: commands for `run_batch`.
fn session_option_cmds(
    name: &str,
    opts: &[(&str, String)],
    if_unset: &[(&str, String)],
) -> Vec<Vec<String>> {
    let t = format!("{}:", exact(name));
    let all = opts
        .iter()
        .map(|o| ("-t", o))
        .chain(if_unset.iter().map(|o| ("-oqt", o)));
    all.map(|(flags, (opt, val))| {
        vec![
            "set-option".into(),
            flags.into(),
            t.clone(),
            (*opt).into(),
            val.clone(),
        ]
    })
    .collect()
}

/// About tmux's limit on one command message (`MAX_IMSGSIZE`, 16 KB),
/// with room to spare: a batch is cut into chunks under it.
const BATCH_BYTES: usize = 12 * 1024;

/// Run tmux commands (each one's arguments) in as few tmux processes as
/// they fit in, joined with `;`. Each tmux process is a spawn, which on
/// some Macs costs tens of milliseconds: per-session work goes through
/// here. tmux stops a chunk at its first failing command (a session gone
/// meanwhile), so a chunk that fails runs again in halves, down to the
/// failing commands alone (`bisect`): only commands that may run twice
/// belong here (setting options, naming windows). The first error is
/// returned.
pub fn run_batch(cmds: &[Vec<String>]) -> Result<()> {
    match run_batch_report(cmds).into_iter().next() {
        Some((_, e)) => Err(e),
        None => Ok(()),
    }
}

/// `run_batch`, saying which commands failed: (index in `cmds`, error).
/// (A chunk tmux refused as a whole, that one command, counts as that
/// command failing.)
pub fn run_batch_report(cmds: &[Vec<String>]) -> Vec<(usize, anyhow::Error)> {
    let run_args = |cmds: &[Vec<String>]| {
        let args = batch_args(cmds);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run(&refs).map(|_| ())
    };
    let mut failed = Vec::new();
    let mut at = 0;
    for chunk in batch_chunks(cmds, BATCH_BYTES) {
        bisect(chunk, at, &run_args, &mut failed);
        at += chunk.len();
    }
    failed
}

/// Run `cmds` (starting at index `at`) as one batch; if it fails, each
/// half again as a batch, down to single commands: one failing command
/// costs about two runs per halving, not one run per command.
fn bisect(
    cmds: &[Vec<String>],
    at: usize,
    run: &dyn Fn(&[Vec<String>]) -> Result<()>,
    failed: &mut Vec<(usize, anyhow::Error)>,
) {
    if cmds.is_empty() {
        return;
    }
    match run(cmds) {
        Ok(()) => {}
        Err(e) if cmds.len() == 1 => failed.push((at, e)),
        Err(_) => {
            let mid = cmds.len() / 2;
            bisect(&cmds[..mid], at, run, failed);
            bisect(&cmds[mid..], at + mid, run, failed);
        }
    }
}

/// `cmds` cut into runs whose arguments together stay under `max` bytes
/// (a command bigger than that is a run of its own).
fn batch_chunks(cmds: &[Vec<String>], max: usize) -> Vec<&[Vec<String>]> {
    let mut out = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (i, c) in cmds.iter().enumerate() {
        // (Each argument and its NUL, and the `;` before the command.)
        let n: usize = c.iter().map(|a| a.len() + 1).sum::<usize>() + 2;
        if i > start && size + n > max {
            out.push(&cmds[start..i]);
            (start, size) = (i, 0);
        }
        size += n;
    }
    if start < cmds.len() {
        out.push(&cmds[start..]);
    }
    out
}

/// One tmux argument list for `cmds`, joined by `;`. An argument ending
/// in `;` would end its command: written `\;`, tmux reads it as `;`.
fn batch_args(cmds: &[Vec<String>]) -> Vec<String> {
    let mut args = Vec::new();
    for c in cmds {
        if !args.is_empty() {
            args.push(";".to_string());
        }
        args.extend(c.iter().map(|a| match a.strip_suffix(';') {
            Some(v) => format!("{v}\\;"),
            None => a.clone(),
        }));
    }
    args
}

/// One agent session as tmux has it now, what the daemon's upkeep
/// (`daemon::profile`) compares against: read for every session at once
/// (`sessions_now`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionNow {
    /// Its profile (`profile_state`).
    pub profile: ProfileMode,
    /// The agent's window and pane (as `window_pane_ids` picks them).
    pub window: String,
    pub pane: String,
    /// That window's name, and whether tmux renames it.
    pub window_name: String,
    pub auto_rename: bool,
    /// What its bar was last set from (`bar_sig`; empty: not since its
    /// profile changed, or by an older rlord).
    pub bar_sig: String,
    /// Its bar is off (`status`, as in effect).
    pub status_off: bool,
}

/// `sessions_now`' columns. The window's name last: the only one that
/// could hold a tab.
fn now_format() -> String {
    format!(
        "#{{session_name}}\t#{{window_id}}\t#{{pane_id}}\t#{{{AGENT_PANE}}}\t\
         #{{automatic-rename}}\t#{{{PROFILE_ON}}}\t#{{{BAR_SIG}}}\t#{{status}}\t#{{window_name}}"
    )
}

/// Every session on rlord's server as `SessionNow`, by session name: one
/// tmux call. No server: none.
pub fn sessions_now() -> Result<std::collections::HashMap<String, SessionNow>> {
    match run(&["list-panes", "-a", "-F", &now_format()]) {
        Ok(out) => Ok(parse_now(&out)),
        Err(e) if no_server(&e) => Ok(Default::default()),
        Err(e) => Err(e),
    }
}

/// One session as `SessionNow` (one tmux call); None when it is gone.
pub fn session_now(name: &str) -> Result<Option<SessionNow>> {
    match run(&["list-panes", "-s", "-t", &exact(name), "-F", &now_format()]) {
        Ok(out) => Ok(parse_now(&out).remove(name)),
        Err(e) if no_server(&e) || format!("{e:#}").contains("can't find session") => Ok(None),
        Err(e) => Err(e),
    }
}

/// `now_format` lines, one per pane, as one `SessionNow` per session: the
/// agent's window is the pinned pane's (`@rlord_pane`), else that of the
/// session's first pane.
fn parse_now(out: &str) -> std::collections::HashMap<String, SessionNow> {
    use std::collections::hash_map::Entry;
    // Per session: whether the pane kept is the pinned one, and it.
    let mut all: std::collections::HashMap<String, (bool, SessionNow)> = Default::default();
    for l in out.lines() {
        let f: Vec<&str> = l.splitn(9, '\t').collect();
        let [session, window, pane, pin, auto, profile, sig, status, wname] = f[..] else {
            continue;
        };
        let pinned = pane == pin;
        let slot = match all.entry(session.to_string()) {
            Entry::Occupied(o) if o.get().0 || !pinned => continue,
            Entry::Occupied(o) => o.into_mut(),
            Entry::Vacant(v) => v.insert((false, SessionNow::default())),
        };
        *slot = (
            pinned,
            SessionNow {
                profile: profile_mark(profile),
                window: window.to_string(),
                pane: pane.to_string(),
                window_name: wname.to_string(),
                auto_rename: auto != "0" && auto != "off",
                bar_sig: sig.to_string(),
                status_off: status == "off",
            },
        );
    }
    all.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

/// tmux failed because no server runs: nothing there, rather than an
/// error, for a caller listing what is.
fn no_server(e: &anyhow::Error) -> bool {
    let m = format!("{e:#}");
    m.contains("no server running") || m.contains("error connecting to")
}

/// The names of every session on rlord's server, telling no server (no
/// sessions) from tmux failing (an error: conclude nothing from it). One
/// tmux call.
pub fn session_names_checked() -> Result<std::collections::HashSet<String>> {
    match run(&["list-sessions", "-F", "#{session_name}"]) {
        Ok(o) => Ok(o.lines().map(str::to_string).collect()),
        Err(e) if no_server(&e) => Ok(Default::default()),
        Err(e) => Err(e),
    }
}

/// Name the agent's window after its session (and stop tmux renaming it), as
/// commands for `run_batch`: none when it already is.
pub fn name_window_cmds(now: &SessionNow, label: &str) -> Vec<Vec<String>> {
    let mut cmds = Vec::new();
    if now.window_name != label {
        cmds.push(vec![
            "rename-window".into(),
            "-t".into(),
            now.window.clone(),
            label.into(),
        ]);
    }
    if now.auto_rename || !cmds.is_empty() {
        cmds.push(vec![
            "set-option".into(),
            "-w".into(),
            "-t".into(),
            now.window.clone(),
            "automatic-rename".into(),
            "off".into(),
        ]);
    }
    cmds
}

/// `keep_agent_pane_on_exit` as commands for `run_batch`.
pub fn keep_pane_cmds(now: &SessionNow) -> Vec<Vec<String>> {
    vec![
        vec![
            "set-option".into(),
            "-p".into(),
            "-t".into(),
            now.pane.clone(),
            "remain-on-exit".into(),
            "on".into(),
        ],
        vec![
            "set-option".into(),
            "-wu".into(),
            "-t".into(),
            now.window.clone(),
            "remain-on-exit".into(),
        ],
    ]
}

/// The lines behind the bar's band (`tmux_bar::THEME_OPT`).
///
/// tmux (3.6 and later) reports each client's light or dark background
/// through the `client-light-theme` / `client-dark-theme` hooks; these set
/// `@rlord-theme`, which every agent session's bar reads. Gated in the
/// config on the server's own `#{version}`, since the tmux on PATH may be
/// newer than the running server. Index 90 (as the presence hooks): the
/// light/dark hooks an imported profile brings keep index 0. The option
/// is server-wide: with two terminals attached, the last to report a
/// theme sets the band for both.
///
/// Terminals don't always report at first, so then the startup pick, on
/// any tmux: the system's appearance when it can tell
/// (`themes::appearance_shell_checks`; on Linux without a GNOME setting it
/// can't, and the bar stays plain). It runs when the config loads (start,
/// `rlord reset`, a config reload), but never over a value a terminal's
/// report set: it marks its own (`BAR_PICK`).
///
/// Before `tmux.local.conf`, so the user's own lines win.
fn theme_hooks() -> String {
    let (dark, light) = crate::themes::appearance_shell_checks();
    let gate =
        r##"%if "#{m/r:^(next-)?(3[.]([6-9]|[1-9][0-9])|[4-9][.]|[1-9][0-9]+[.]),#{version}}""##;
    let opt = crate::tmux_bar::THEME_OPT;
    let set = |theme: &str, pick: &str| format!("set -g {opt} {theme} ; {pick}");
    let reported = format!("set -gu {BAR_PICK}");
    let picked = format!("set -g {BAR_PICK} 1");
    format!(
        "{gate}\n\
         set-hook -g client-light-theme[90] '{}'\n\
         set-hook -g client-dark-theme[90] '{}'\n\
         %endif\n\
         %if \"#{{||:#{{==:#{{{opt}}},}},#{{{BAR_PICK}}}}}\"\n\
         if-shell '{dark}' '{}'\n\
         if-shell '{light}' '{}'\n\
         %endif\n",
        set("light", &reported),
        set("dark", &reported),
        set("dark", &picked),
        set("light", &picked),
    )
}

/// Server option marking `@rlord-theme` as the startup pick, not a
/// terminal's report: a reload picks again only then (or when unset).
const BAR_PICK: &str = "@rlord-bar-pick";

/// Whether the running rlord server's tmux is 3.8 or later (a regex over
/// its `#{version}`; one tmux call).
#[cfg(test)]
fn server_at_least_3_8() -> bool {
    server_version_check().unwrap_or(false)
}

/// Whether the running rlord server's tmux is 3.8 or later; None when
/// tmux didn't answer.
fn server_version_check() -> Option<bool> {
    run(&[
        "display-message",
        "-p",
        r"#{m/r:^(next-)?(3[.]([89]|[1-9][0-9])|[4-9][.]|[1-9][0-9]+[.]),#{version}}",
    ])
    .ok()
    .map(|v| v.trim() == "1")
}

/// A popup in the terminal's own colours, so what runs in it looks as it
/// does in a plain terminal whatever its theme. tmux 3.8's default
/// `popup-style` is a grey block (`bg=themedarkgrey`): `terminal` names
/// the terminal's own colour there. Older tmux has no `terminal` colour
/// and a plain default popup style.
/// Asked of the server once per process (`server_version_check`; a
/// popup's colours on a key press shouldn't cost a tmux call each time).
/// A server restarted on another tmux meanwhile gets the old answer until
/// the daemon restarts (`rlord reset --hard` does both).
pub fn plain_popup_style() -> &'static str {
    // (Only an answer is kept: no server yet asks again next time.)
    static NEW: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);
    let mut new = NEW.lock().unwrap_or_else(|e| e.into_inner());
    if new.is_none() {
        *new = server_version_check();
    }
    if new.unwrap_or(false) {
        "bg=terminal,fg=terminal"
    } else {
        "bg=default,fg=default"
    }
}

/// Session option holding the styled key hints, and how status-right
/// refers to it (also how we tell it's already there).
const HINTS_OPT: &str = "@rlord-hints";
const HINTS_REF: &str = "#{E:@rlord-hints}";
/// Ahead of the hints while another screen holds the session: its line
/// ("Controlled by … · ⌥t to take over", `hold_keys`), in the user's own
/// bar and in rlord's (`tmux_bar::STATUS_RIGHT`). No comma in the branch:
/// it would end it.
pub(crate) const HELD_HINT: &str = "#{?@rlord-held,#[fg=yellow]#[bold] #{@rlord-held} #[default],}";

/// Whether a tmux binding's command is rlord's own nav (`rlord nav …`),
/// however the binary's path is quoted (`'/a b/rlord' nav home`).
pub fn is_rlord_nav(cmd: &str) -> bool {
    // The binary's name right before ` nav `, bare or closing a quote: not
    // any command that happens to say "rlord" and "nav".
    [
        "rlord nav ",
        "rlord' nav ",
        "rlord\" nav ",
        "rlord\\\" nav ",
    ]
    .iter()
    .any(|p| cmd.contains(p))
}

/// Whether `key` in the root table runs rlord's nav (it's skipped when the
/// user's own binding already holds it).
pub fn nav_key_bound(key: &str) -> bool {
    run(&["list-keys", "-T", "root", key])
        .map(|o| is_rlord_nav(&o))
        .unwrap_or(false)
}

/// `nav_key_bound` for each of `keys`, in one tmux call.
pub fn nav_keys_bound(keys: &[&str]) -> Vec<bool> {
    let root = table_bindings("root").unwrap_or_default();
    keys.iter()
        .map(|k| {
            root.iter()
                .any(|(t, c)| crate::keys::same_key(t, k) && is_rlord_nav(c))
        })
        .collect()
}

/// How a tmux key reads: `M-d` → `⌥d`, `C-x` → `⌃x` on a Mac; `Alt-d`,
/// `Ctrl-x` elsewhere.
pub fn key_label(key: &str) -> String {
    if cfg!(target_os = "macos") {
        key.replace("M-", "⌥").replace("C-", "⌃").replace("S-", "⇧")
    } else {
        key.replace("M-", "Alt-")
            .replace("C-", "Ctrl-")
            .replace("S-", "Shift-")
    }
}

/// Put one session on the user's imported tmux profile (`Full`), on its
/// keys only (`Keys`: the session and window files without their look,
/// `tmux_profile::keys_only`), or back on rlord's own (`Off`). Only that
/// session changes: its key table, its options, its windows. Requires an
/// imported profile to turn on. Switching between `Full` and `Keys`: turn
/// it off first.
pub fn set_profile(name: &str, mode: ProfileMode) -> Result<()> {
    match mode {
        ProfileMode::Off => profile_off(name),
        ProfileMode::Keys => apply_profile(name, mode, crate::tmux_profile::keys_paths()?, true),
        ProfileMode::Full => apply_profile(
            name,
            mode,
            (
                crate::tmux_profile::session_path(),
                crate::tmux_profile::window_path(),
            ),
            true,
        ),
    }
}

/// The overlord keeps rlord's tmux but gets the user's keys: their key
/// table (root bindings, with rlord's nav keys), prefix and copy-mode
/// keys, and nothing else (`tmux_profile::overlord_paths`). Marked as keys
/// only; `set_profile(Off)` undoes exactly this.
pub fn set_overlord_keys(name: &str) -> Result<()> {
    apply_profile(
        name,
        ProfileMode::Keys,
        crate::tmux_profile::overlord_paths()?,
        false,
    )
}

fn session_windows(name: &str) -> Result<Vec<String>> {
    Ok(
        run(&["list-windows", "-t", &exact(name), "-F", "#{window_id}"])?
            .lines()
            .map(str::to_string)
            .collect(),
    )
}

/// Source the profile's session and window files into one session
/// (`hook`: and into its new windows), and mark it.
fn apply_profile(
    name: &str,
    mode: ProfileMode,
    (session, window): (std::path::PathBuf, std::path::PathBuf),
    hook: bool,
) -> Result<()> {
    let t = format!("{}:", exact(name));
    if !crate::tmux_profile::exists() {
        bail!("no tmux profile imported — run `rlord tmux import`");
    }
    // The bar is set again after this (`bar_sig` no longer holds).
    run(&["set-option", "-qu", "-t", &t, BAR_SIG])?;
    // Pin the agent pane before the user can split around it.
    if run(&["show-options", "-qv", "-t", &t, AGENT_PANE])?.is_empty() {
        pin_agent_pane(name)?;
    }
    // The whole profile brings the user's bar: rlord's own goes first, so
    // none of it shows through where their files don't set an option.
    if mode == ProfileMode::Full {
        for opt in crate::tmux_bar::BAR_OPTIONS {
            run(&["set-option", "-qu", "-t", &t, opt])?;
        }
    }
    // What it sets, kept so off unsets exactly that (a re-import may
    // change the files meanwhile; rlord's own options, such as the
    // overlord's `window-size`, are never touched). Never empty: it
    // always sets the key table.
    let names = |p: &std::path::Path| -> Result<Vec<String>> {
        Ok(
            crate::tmux_profile::option_names(&std::fs::read_to_string(p)?)
                .into_iter()
                .map(str::to_string)
                .collect(),
        )
    };
    let mut snames = vec!["key-table".to_string()];
    snames.extend(names(&session)?);
    run(&["set-option", "-t", &t, PROFILE_SET, &snames.join(" ")])?;
    run(&[
        "set-option",
        "-t",
        &t,
        PROFILE_WSET,
        &names(&window)?.join(" "),
    ])?;
    // Marked before anything is applied: if sourcing fails halfway, off
    // still undoes what got set.
    let mark = if mode == ProfileMode::Keys {
        "keys"
    } else {
        "full"
    };
    run(&["set-option", "-t", &t, PROFILE_ON, mark])?;
    let session = session.to_string_lossy();
    let window = window.to_string_lossy();
    run(&["source-file", "-t", &t, &session])?;
    for w in session_windows(name)? {
        run(&["source-file", "-t", &w, &window])?;
    }
    if hook {
        let hook = format!("source-file -q {}", shell_quote(&window));
        run(&["set-hook", "-t", &t, "after-new-window", &hook])?;
    }
    run(&["set-option", "-t", &t, "key-table", PROFILE_TABLE])?;
    Ok(())
}

/// Take a session's profile off: unset what it set (`PROFILE_SET`,
/// `PROFILE_WSET`: the options its files named when it was turned on), on
/// the session and each window, and nothing else: rlord's own options
/// stay. A session an older rlord put on its profile has no such record:
/// then every session- and window-local option goes except rlord's own,
/// as that rlord did.
fn profile_off(name: &str) -> Result<()> {
    let t = format!("{}:", exact(name));
    let was = profile_state(name);
    if was == ProfileMode::Off {
        return Ok(()); // never on: nothing of ours to undo
    }
    // The bar is set again after this (`bar_sig` no longer holds).
    run(&["set-option", "-qu", "-t", &t, BAR_SIG])?;
    let listed = |opt: &str| -> Result<Vec<String>> {
        Ok(run(&["show-options", "-qv", "-t", &t, opt])?
            .split_whitespace()
            .map(str::to_string)
            .collect())
    };
    let (snames, wnames) = (listed(PROFILE_SET)?, listed(PROFILE_WSET)?);
    let mut args: Vec<String> = Vec::new();
    let mut unset = |target: &str, window: bool, n: &str| {
        if !args.is_empty() {
            args.push(";".into());
        }
        args.extend([
            "set-option".into(),
            if window { "-qwu" } else { "-qu" }.into(),
            "-t".into(),
            target.into(),
            n.into(),
        ]);
    };
    if snames.is_empty() {
        // (Keys only never set a look or `@` option: those are rlord's,
        // its bar's and the overlord's, and stay.)
        let rlord_owned = |n: &str| {
            was == ProfileMode::Keys && (n.starts_with('@') || crate::tmux_profile::is_look(n))
        };
        let local = |listing: String, keep: &[&str]| -> Vec<String> {
            let mut names: Vec<String> = listing
                .lines()
                .filter_map(|l| l.split([' ', '[']).next())
                .filter(|n| !n.is_empty() && !keep.contains(n) && !rlord_owned(n))
                .map(str::to_string)
                .collect();
            names.dedup();
            names
        };
        for n in local(run(&["show-options", "-t", &t])?, &[AGENT_PANE, PROFILE_ON]) {
            unset(&t, false, &n);
        }
        for w in session_windows(name)? {
            for n in local(run(&["show-options", "-w", "-t", &w])?, &["remain-on-exit"]) {
                unset(&w, true, &n);
            }
        }
    } else {
        for n in &snames {
            unset(&t, false, n);
        }
        for w in session_windows(name)? {
            for n in &wnames {
                unset(&w, true, n);
            }
        }
    }
    if !args.is_empty() {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run(&refs)?;
    }
    run(&["set-hook", "-u", "-t", &t, "after-new-window"])?;
    for o in [PROFILE_SET, PROFILE_WSET, PROFILE_ON] {
        run(&["set-option", "-qu", "-t", &t, o])?;
    }
    Ok(())
}

/// One session's profile change for `change_profiles`.
pub struct ProfileChange<'a> {
    /// The tmux session.
    pub name: &'a str,
    /// What it gets: `set_profile`'s mode, or the overlord's keys
    /// (`set_overlord_keys`) when `overlord` (any mode but Off).
    pub to: ProfileMode,
    pub overlord: bool,
}

/// `set_profile(Off)` where a profile is on, then `set_profile(to)` (or
/// `set_overlord_keys`), for many sessions: one tmux call to read them
/// all and a few batched ones to write, rather than about twenty calls a
/// session. The same commands in the same order as those, so the result
/// is the same. A session an older rlord turned on (no record of what it
/// set) goes through `profile_off` on its own. Returns the sessions whose
/// change failed, each with its first error (logged here); the others
/// went through.
pub fn change_profiles<'a>(changes: &[ProfileChange<'a>]) -> Vec<(&'a str, anyhow::Error)> {
    if changes.is_empty() {
        return Vec::new();
    }
    // Each session's windows, its first pane, and what tmux has of it.
    struct Now {
        windows: Vec<String>,
        first_pane: String,
        pinned: String,
        on: ProfileMode,
        set: String,
        wset: String,
    }
    let out = run(&[
        "list-panes",
        "-a",
        "-F",
        &format!(
            "#{{session_name}}\t#{{window_id}}\t#{{pane_id}}\t#{{{AGENT_PANE}}}\t\
             #{{{PROFILE_ON}}}\t#{{{PROFILE_SET}}}\t#{{{PROFILE_WSET}}}"
        ),
    ]);
    let out = match out {
        Ok(o) => o,
        // (Nothing read: every change failed.)
        Err(e) => {
            let m = format!("{e:#}");
            tracing::warn!(error = %m, "reading rlord's tmux sessions");
            return changes
                .iter()
                .map(|c| (c.name, anyhow::anyhow!("{m}")))
                .collect();
        }
    };
    let mut now: std::collections::HashMap<&str, Now> = Default::default();
    for l in out.lines() {
        let f: Vec<&str> = l.splitn(7, '\t').collect();
        let [session, window, pane, pinned, on, set, wset] = f[..] else {
            continue;
        };
        let n = now.entry(session).or_insert_with(|| Now {
            windows: Vec::new(),
            first_pane: pane.to_string(),
            pinned: pinned.to_string(),
            on: profile_mark(on),
            set: set.to_string(),
            wset: wset.to_string(),
        });
        if !n.windows.iter().any(|w| w == window) {
            n.windows.push(window.to_string());
        }
    }
    // The files for each kind of change, and the option names they set:
    // read once.
    let mut files: Vec<((ProfileMode, bool), ProfileFiles)> = Vec::new();
    let mut failed: Vec<(&'a str, anyhow::Error)> = Vec::new();
    fn fail<'a>(
        failed: &mut Vec<(&'a str, anyhow::Error)>,
        name: &'a str,
        what: &str,
        e: anyhow::Error,
    ) {
        tracing::warn!(session = name, error = %format!("{e:#}"), "{what}");
        if !failed.iter().any(|(n, _)| *n == name) {
            failed.push((name, e));
        }
    }
    // The commands so far, and whose each is (a failure is that
    // session's: `run_batch_report`).
    let mut batch = Batch::default();
    for c in changes {
        let Some(n) = now.get(c.name) else { continue };
        let t = format!("{}:", exact(c.name));
        // Off, as `profile_off` does it.
        if n.on != ProfileMode::Off {
            let snames: Vec<&str> = n.set.split_whitespace().collect();
            if snames.is_empty() {
                // No record of what it set: an older rlord's. The old way,
                // on its own, after what is batched so far (whose failures
                // are those sessions', not this one's).
                for (name, e) in batch.flush() {
                    fail(&mut failed, name, "applying tmux profiles", e);
                }
                if let Err(e) = profile_off(c.name) {
                    fail(&mut failed, c.name, "turning a tmux profile off", e);
                    continue;
                }
            } else {
                batch.push(c.name, &["set-option", "-qu", "-t", &t, BAR_SIG]);
                for s in &snames {
                    batch.push(c.name, &["set-option", "-qu", "-t", &t, s]);
                }
                for w in &n.windows {
                    for s in n.wset.split_whitespace() {
                        batch.push(c.name, &["set-option", "-qwu", "-t", w, s]);
                    }
                }
                batch.push(c.name, &["set-hook", "-u", "-t", &t, "after-new-window"]);
                for o in [PROFILE_SET, PROFILE_WSET, PROFILE_ON] {
                    batch.push(c.name, &["set-option", "-qu", "-t", &t, o]);
                }
            }
        }
        if c.to == ProfileMode::Off {
            continue;
        }
        // On, as `apply_profile` does it.
        let mode = if c.overlord { ProfileMode::Keys } else { c.to };
        let key = (c.to, c.overlord);
        let i = match files.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => match ProfileFiles::read(c.to, c.overlord) {
                Ok(f) => {
                    files.push((key, f));
                    files.len() - 1
                }
                Err(e) => {
                    fail(&mut failed, c.name, "reading the tmux profile", e);
                    continue;
                }
            },
        };
        let f = &files[i].1;
        batch.push(c.name, &["set-option", "-qu", "-t", &t, BAR_SIG]);
        if n.pinned.is_empty() {
            batch.push(c.name, &["set-option", "-t", &t, AGENT_PANE, &n.first_pane]);
        }
        if mode == ProfileMode::Full {
            for opt in crate::tmux_bar::BAR_OPTIONS {
                batch.push(c.name, &["set-option", "-qu", "-t", &t, opt]);
            }
        }
        batch.push(c.name, &["set-option", "-t", &t, PROFILE_SET, &f.snames]);
        batch.push(c.name, &["set-option", "-t", &t, PROFILE_WSET, &f.wnames]);
        let mark = if mode == ProfileMode::Keys {
            "keys"
        } else {
            "full"
        };
        batch.push(c.name, &["set-option", "-t", &t, PROFILE_ON, mark]);
        batch.push(c.name, &["source-file", "-t", &t, &f.session]);
        for w in &n.windows {
            batch.push(c.name, &["source-file", "-t", w, &f.window]);
        }
        if !c.overlord {
            let hook = format!("source-file -q {}", shell_quote(&f.window));
            batch.push(c.name, &["set-hook", "-t", &t, "after-new-window", &hook]);
        }
        batch.push(
            c.name,
            &["set-option", "-t", &t, "key-table", PROFILE_TABLE],
        );
    }
    for (name, e) in batch.flush() {
        fail(&mut failed, name, "applying tmux profiles", e);
    }
    failed
}

/// Commands for `run_batch_report`, each with the session it is for.
#[derive(Default)]
struct Batch<'a> {
    cmds: Vec<Vec<String>>,
    owners: Vec<&'a str>,
}

impl<'a> Batch<'a> {
    fn push(&mut self, owner: &'a str, args: &[&str]) {
        self.cmds.push(args.iter().map(|s| s.to_string()).collect());
        self.owners.push(owner);
    }

    /// Run what is batched; the sessions whose commands failed.
    fn flush(&mut self) -> Vec<(&'a str, anyhow::Error)> {
        let cmds = std::mem::take(&mut self.cmds);
        let owners = std::mem::take(&mut self.owners);
        run_batch_report(&cmds)
            .into_iter()
            .map(|(i, e)| (owners[i], e))
            .collect()
    }
}

/// The profile files a kind of change sources, and the option names
/// they set (`apply_profile`'s record of them).
struct ProfileFiles {
    session: String,
    window: String,
    snames: String,
    wnames: String,
}

impl ProfileFiles {
    fn read(mode: ProfileMode, overlord: bool) -> Result<ProfileFiles> {
        if !crate::tmux_profile::exists() {
            bail!("no tmux profile imported — run `rlord tmux import`");
        }
        let (session, window) = if overlord {
            crate::tmux_profile::overlord_paths()?
        } else if mode == ProfileMode::Keys {
            crate::tmux_profile::keys_paths()?
        } else {
            (
                crate::tmux_profile::session_path(),
                crate::tmux_profile::window_path(),
            )
        };
        let names = |p: &std::path::Path| -> Result<Vec<String>> {
            Ok(
                crate::tmux_profile::option_names(&std::fs::read_to_string(p)?)
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            )
        };
        let mut snames = vec!["key-table".to_string()];
        snames.extend(names(&session)?);
        Ok(ProfileFiles {
            snames: snames.join(" "),
            wnames: names(&window)?.join(" "),
            session: session.to_string_lossy().into_owned(),
            window: window.to_string_lossy().into_owned(),
        })
    }
}

/// Which profile a session has on (per tmux, not the database).
pub fn profile_state(name: &str) -> ProfileMode {
    let v = run(&[
        "show-options",
        "-qv",
        "-t",
        &format!("{}:", exact(name)),
        PROFILE_ON,
    ]);
    v.map(|v| profile_mark(&v)).unwrap_or(ProfileMode::Off)
}

/// A session's profile by its mark (`PROFILE_ON`): `keys`, none, or
/// anything else (`full`; an older rlord's `1`) for the whole profile.
fn profile_mark(mark: &str) -> ProfileMode {
    match mark.trim() {
        "keys" => ProfileMode::Keys,
        "" => ProfileMode::Off,
        _ => ProfileMode::Full,
    }
}

// ---- navigation: server-wide root-table bindings + the "home" pointer ----

const HOME_OPTION: &str = "@rlord_home";

/// What an Option-character fallback adds to its nav command
/// (`bind_nav_keys`): `rlord nav home --option-char`.
pub const OPTION_CHAR_FLAG: &str = "--option-char";

/// One nav binding, in the root table and the profile's: sessions with
/// the user's profile use their own key table (it does not fall back to
/// root), so rlord's keys must be there too.
/// Nothing to do where both tables (`tables`: root and the profile's, as
/// bound now) already have it; otherwise one tmux call, and `tables`
/// updated.
fn bind_nav(key: &str, cmd: &str, tables: &mut (KeyTable, KeyTable)) -> Result<()> {
    let args = ["run-shell", "-b", cmd];
    // (By tmux's own spelling of the key only: a key written otherwise,
    // `alt-d` that tmux refuses among them, is bound and so checked.)
    if same_binding(tables.0.get(key), &args) && same_binding(tables.1.get(key), &args) {
        return Ok(());
    }
    run(&[
        "bind-key",
        "-n",
        key,
        "run-shell",
        "-b",
        cmd,
        ";",
        "bind-key",
        "-T",
        PROFILE_TABLE,
        key,
        "run-shell",
        "-b",
        cmd,
    ])?;
    let now = args.join(" ");
    tables.0.insert(key.to_string(), now.clone());
    tables.1.insert(key.to_string(), now);
    Ok(())
}

/// A key table as `parse_bindings` reads it: key → command.
type KeyTable = std::collections::HashMap<String, String>;

/// A requested navigation key that rlord refused to take over, or that
/// tmux refused to bind (`rejected`: not a key tmux knows; `bound_to`
/// then says what tmux said).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyConflict {
    pub key: String,
    pub bound_to: String,
    pub rejected: bool,
}

/// What `bind_nav_keys` did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavBind {
    /// The keys it didn't bind, and why.
    pub conflicts: Vec<KeyConflict>,
    /// Every key in the root table before it bound, except rlord's own
    /// nav bindings (for suggesting a free one: `nav_keys`).
    pub root: Vec<String>,
}

/// Install `key → run-shell "<bin> nav <verb>"` in the root key table for each
/// enabled binding, and remove rlord bindings left over from a previous
/// config. These keys are global to the tmux server, so a key that is the
/// user's prefix or already bound to something that isn't ours is **skipped**
/// and reported, never overridden. Idempotent. `mouse`: `[tmux] mouse`
/// (passed in, so callers and tests decide, not the user's config file).
/// Keys compare however spelled (`keys::same_key`: config.toml's `m-d` is
/// tmux's `M-d`).
///
/// `option_chars` (`TmuxKeys::option_chars_on`: macOS): each `M-<letter>`
/// key bound is also bound to the character Option+letter types when the
/// terminal doesn't send Option as Meta (`keys::option_fallback`: `∂` for
/// `M-d`), running the same nav with `--option-char` (the first press
/// says how to fix the terminal). Every `M-` key rlord binds must go
/// through here to get it. Same rule as the key itself: never over a
/// binding of the user's (root or their profile's table), and never over
/// one of rlord's own keys (a primary key always wins); then skipped
/// quietly, as is a fallback tmux won't bind: the key itself works.
///
/// A key tmux won't bind (`alt-d`: tmux spells it `M-d`) is reported
/// (`rejected`), not an error. No key bound for `home` (back): rlord's
/// earlier `home` binding is kept, never left without a way back.
/// Err: no tmux server (nothing to bind on).
pub fn bind_nav_keys(
    bin: &str,
    bindings: &[(&str, &str)],
    mouse: bool,
    option_chars: bool,
) -> Result<NavBind> {
    use crate::keys::same_key;
    // (Fails without a server: then nothing is bound or unbound.)
    let root = parse_bindings(&run(&["list-keys", "-T", "root"])?);
    let prefix = run(&["show-options", "-gv", "prefix"]).unwrap_or_default();
    // The table of sessions on the user's profile: theirs, plus rlord's keys.
    let profile = table_bindings(PROFILE_TABLE).unwrap_or_default();
    // Both tables as bound now (`bind_nav` skips what is already there).
    let mut now = (root.clone(), profile.clone());
    // The user's binding on `k` in `table`, not rlord's.
    let theirs = |table: &std::collections::HashMap<String, String>, k: &str| {
        table
            .iter()
            .find(|(t, c)| same_key(t, k) && !is_rlord_nav(c))
            .map(|(_, c)| c.clone())
    };
    let mut conflicts = Vec::new();
    // (key, command), as bound.
    let mut bound: Vec<(String, String)> = Vec::new();
    let mut clickable = Vec::new();
    for (key, verb) in bindings {
        if same_key(key, &prefix) {
            conflicts.push(KeyConflict {
                key: key.to_string(),
                bound_to: "your tmux prefix".into(),
                rejected: false,
            });
            continue;
        }
        if let Some(cmd) = theirs(&root, key) {
            conflicts.push(KeyConflict {
                key: key.to_string(),
                bound_to: cmd,
                rejected: false,
            });
            continue;
        }
        let cmd = format!("{} nav {verb}", shell_quote(bin));
        // (Rebinding a key that is already rlord's is in place: no gap.)
        if let Err(e) = bind_nav(key, &cmd, &mut now) {
            conflicts.push(KeyConflict {
                key: key.to_string(),
                bound_to: format!("{e:#}"),
                rejected: true,
            });
            continue;
        }
        if let Some(range) = hint_range(verb) {
            clickable.push((range, cmd.clone()));
        }
        bound.push((key.to_string(), cmd));
    }
    // Each bound key's fallback, unless a key of rlord's (any primary, or
    // an earlier fallback) or of the user's is on that character.
    let mut fallbacks: Vec<String> = Vec::new();
    if option_chars {
        for (key, cmd) in &bound {
            let Some(c) = crate::keys::option_fallback(key).map(String::from) else {
                continue;
            };
            let rlords = bindings.iter().any(|(k, _)| same_key(k, &c))
                || fallbacks.iter().any(|f| same_key(f, &c));
            if rlords {
                tracing::debug!(key = %c, "Option-character fallback skipped: one of rlord's keys");
            } else if let Some(t) = theirs(&root, &c).or_else(|| theirs(&profile, &c)) {
                tracing::debug!(key = %c, bound_to = %t,
                    "Option-character fallback skipped: your tmux binds it");
            } else {
                match bind_nav(&c, &format!("{cmd} {OPTION_CHAR_FLAG}"), &mut now) {
                    Ok(()) => fallbacks.push(c),
                    Err(e) => tracing::warn!(key = %c, error = %format!("{e:#}"),
                        "Option-character fallback not bound"),
                }
            }
        }
    }
    // rlord bindings left over from a previous config: a key or fallback
    // no longer wanted. Kept while no key for `home` is bound: an earlier
    // way back beats none (`nav_keys` reports why).
    // (A home key is bound only if no later rlord key took the same key:
    // tmux keeps the last binding.)
    let home_bound = bound.iter().enumerate().any(|(i, (k, c))| {
        c.ends_with(" nav home") && !bound[i + 1..].iter().any(|(l, _)| same_key(l, k))
    });
    for key in installed_keys(&root) {
        let wanted = bound.iter().any(|(k, _)| same_key(k, &key))
            || fallbacks.iter().any(|f| same_key(f, &key));
        let home = root.get(&key).is_some_and(|c| c.contains(" nav home"));
        if !wanted && (home_bound || !home) {
            let _ = run(&["unbind-key", "-n", &key]);
            // (Only rlord's: the user's own binding there stays.)
            if profile.get(&key).is_some_and(|c| is_rlord_nav(c)) {
                let _ = run(&["unbind-key", "-T", PROFILE_TABLE, &key]);
            }
        }
    }
    // A click on a hint (`hint_range`) does what its key does. Only with
    // `[tmux] mouse` on; otherwise the click rlord bound before (mouse on
    // then) goes back to tmux's own.
    // (From the tables as read above: this changed neither table's click.)
    let tables = [("root", &root), (PROFILE_TABLE, &profile)];
    let listed = |t: &std::collections::HashMap<String, String>| {
        t.get(STATUS_CLICK).cloned().unwrap_or_default()
    };
    if mouse {
        let want = status_click(&clickable);
        let want: Vec<&str> = want.iter().map(String::as_str).collect();
        for (table, cur) in tables {
            let cur = listed(cur);
            // Only over tmux's own click or rlord's: one the user bound
            // themselves stays theirs, and the hints aren't clickable.
            if click_of(&cur) == Click::User {
                if !USER_CLICK_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::info!(
                        table,
                        "your own MouseDown1Status binding is kept: rlord's key hints aren't clickable"
                    );
                }
                continue;
            }
            if same_binding(Some(&cur), &want) {
                continue; // already this
            }
            let mut args = vec!["bind-key", "-T", table, STATUS_CLICK];
            args.extend(&want);
            run(&args)?;
        }
    } else {
        for (table, cur) in tables {
            if click_of(&listed(cur)) == Click::Ours {
                reset_click(table);
            }
        }
    }
    Ok(NavBind {
        conflicts,
        // (Not rlord's own: those are free for rlord's keys.)
        root: root
            .into_iter()
            .filter(|(_, c)| !is_rlord_nav(c))
            .map(|(k, _)| k)
            .collect(),
    })
}

/// Said once per daemon: a user's own status click keeps rlord's off.
static USER_CLICK_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whose a table's status click is.
#[derive(Debug, PartialEq)]
enum Click {
    /// Unbound, or tmux's own.
    Default,
    /// rlord's (`status_click`: its hint ranges are `rlord-…`).
    Ours,
    /// The user's.
    User,
}

fn click_binding(table: &str) -> Click {
    let line = run(&["list-keys", "-T", table, STATUS_CLICK]).unwrap_or_default();
    let cmd = line
        .lines()
        .next()
        .and_then(|l| {
            l.find(STATUS_CLICK)
                .map(|i| l[i + STATUS_CLICK.len()..].trim())
        })
        .unwrap_or("");
    click_of(cmd)
}

/// Whose a status click is, by its command as listed ("": unbound).
fn click_of(cmd: &str) -> Click {
    let cmd = cmd.trim();
    if cmd.is_empty() || cmd == STATUS_CLICK_DEFAULT {
        Click::Default
    } else if is_our_click(cmd) {
        Click::Ours
    } else {
        Click::User
    }
}

/// rlord's status click, however its binary's path is quoted: it tests
/// `mouse_status_range` against rlord's own range names.
fn is_our_click(cmd: &str) -> bool {
    cmd.contains("mouse_status_range") && cmd.contains(",rlord-")
}

/// Undo rlord's status click (`bind_nav_keys` with mouse on), and only
/// rlord's: back to tmux's default, in either table (the profile's
/// doesn't fall back to root: never left unbound). Anything else is left
/// alone. Best effort: no server, nothing to undo.
fn reset_status_click() {
    for table in ["root", PROFILE_TABLE] {
        if click_binding(table) == Click::Ours {
            reset_click(table);
        }
    }
}

/// `table`'s status click back to tmux's default.
fn reset_click(table: &str) {
    let mut args = vec!["bind-key", "-T", table, STATUS_CLICK];
    let cmd = status_click(&[]);
    args.extend(cmd.iter().map(String::as_str));
    let _ = run(&args);
}

/// Whether a binding's command as `list-keys` shows it (`parse_bindings`)
/// is `args`, as far as tmux's quoting there lets us tell (quotes,
/// backslashes and runs of spaces aside). When unsure it says no: the
/// key is then bound again, which is harmless.
fn same_binding(listed: Option<&String>, args: &[&str]) -> bool {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| !matches!(c, '"' | '\'' | '\\'))
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    listed.is_some_and(|l| norm(l) == norm(&args.join(" ")))
}

/// The status-line mouse key rlord binds for its clickable hints.
const STATUS_CLICK: &str = "MouseDown1Status";
/// tmux's own binding for it: switch to the clicked window.
const STATUS_CLICK_DEFAULT: &str = "switch-client -t =";

/// The status-line range a nav verb's hint carries, if it has a hint.
pub fn hint_range(verb: &str) -> Option<&'static str> {
    match verb {
        "home" => Some("rlord-list"),
        "overlord" => Some("rlord-overlord"),
        _ => None,
    }
}

/// `MouseDown1Status`'s command (as argv): the clicked hint's range runs
/// that key's command (`clicks`: range, command), anything else tmux's
/// default.
fn status_click(clicks: &[(&str, String)]) -> Vec<String> {
    let cond = |r: &str| format!("#{{==:#{{mouse_status_range}},{r}}}");
    let run_cmd = |c: &str| format!("run-shell -b {}", tmux_dq(c));
    let Some(((r0, c0), others)) = clicks.split_first() else {
        return STATUS_CLICK_DEFAULT.split(' ').map(String::from).collect();
    };
    // The others nest as the else, innermost (tmux's default) last.
    let mut rest = STATUS_CLICK_DEFAULT.to_string();
    for (r, c) in others.iter().rev() {
        rest = format!(
            "if-shell -F {} {} {}",
            tmux_dq(&cond(r)),
            tmux_dq(&run_cmd(c)),
            tmux_dq(&rest)
        );
    }
    // The outermost as argv: bind-key takes the command's words.
    vec!["if-shell".into(), "-F".into(), cond(r0), run_cmd(c0), rest]
}

/// How many characters a status-line string shows (`#[...]` styles and
/// ranges take none).
fn visible_len(s: &str) -> usize {
    let mut n = 0;
    let mut rest = s;
    while let Some(i) = rest.find("#[") {
        n += rest[..i].chars().count();
        rest = rest[i..].split_once(']').map_or("", |(_, r)| r);
    }
    n + rest.chars().count()
}

/// A tmux double-quoted string.
fn tmux_dq(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
    )
}

/// `(key, command)` pairs of one key table.
pub type Bindings = Vec<(String, String)>;

/// What else is bound on rlord's server, for the key checks: the root
/// table, the user's imported table, and the user's prefixes (theirs from
/// the profile, and the server's if it has one).
pub fn key_env() -> (Bindings, Bindings, Vec<String>) {
    let table = |t: &str| {
        table_bindings(t)
            .map(|m| m.into_iter().collect())
            .unwrap_or_default()
    };
    let mut prefixes: Vec<String> = Vec::new();
    for opt in ["prefix", "prefix2"] {
        if let Ok(p) = run(&["show-options", "-gv", opt]) {
            prefixes.push(p);
        }
    }
    let session = std::fs::read_to_string(crate::tmux_profile::session_path()).unwrap_or_default();
    prefixes.extend(crate::tmux_profile::prefixes(&session));
    prefixes.retain(|p| !p.is_empty() && p != "None");
    prefixes.dedup();
    (table("root"), table(PROFILE_TABLE), prefixes)
}

/// Point a session at another key table (`None`: back to its default).
/// The key screen points the list at an empty one while it listens, so the
/// key it tests reaches it even if rlord already binds it.
pub fn set_key_table(session: &str, table: Option<&str>) -> Result<()> {
    let t = format!("{}:", exact(session));
    match table {
        Some(tb) => run(&["set-option", "-t", &t, "key-table", tb])?,
        None => run(&["set-option", "-u", "-t", &t, "key-table"])?,
    };
    Ok(())
}

/// The terminal the user's client runs in (`iTerm2 3.5.0`; may be empty).
pub fn client_termtype() -> String {
    run(&["display-message", "-p", "#{client_termtype}"]).unwrap_or_default()
}

/// A server-wide flag (`@` option) rlord set: whether it is.
pub fn server_flag(name: &str) -> bool {
    run(&["show-options", "-gqv", name]).is_ok_and(|v| !v.trim().is_empty())
}

/// Set a server-wide flag (`server_flag`).
pub fn set_server_flag(name: &str) -> Result<()> {
    run(&["set-option", "-g", name, "1"])?;
    Ok(())
}

/// A message on `client`'s status line, held `ms` milliseconds.
pub fn display_message_for(client: &str, msg: &str, ms: u32) -> Result<()> {
    run(&["display-message", "-c", client, "-d", &ms.to_string(), msg])?;
    Ok(())
}

/// `client`'s terminal (`client_termtype`; may be empty).
pub fn client_termtype_of(client: &str) -> String {
    run(&["display-message", "-p", "-c", client, "#{client_termtype}"]).unwrap_or_default()
}

/// `key → command` for every binding in one key table.
fn table_bindings(table: &str) -> Result<std::collections::HashMap<String, String>> {
    match run(&["list-keys", "-T", table]) {
        Ok(o) => Ok(parse_bindings(&o)),
        Err(_) => Ok(Default::default()), // no server
    }
}

/// `list-keys` output as `key → command`.
fn parse_bindings(out: &str) -> std::collections::HashMap<String, String> {
    out.lines()
        .filter_map(|l| {
            // bind-key [-r] -T root <key> <command...>
            let mut parts = l
                .split_whitespace()
                .skip(1)
                .skip_while(|p| p.starts_with('-'));
            let (Some(_root), Some(key)) = (parts.next(), parts.next()) else {
                return None;
            };
            Some((key.to_string(), parts.collect::<Vec<_>>().join(" ")))
        })
        .collect()
}

/// The keys in a table (`parse_bindings`) bound to `rlord nav ...`.
fn installed_keys(table: &std::collections::HashMap<String, String>) -> Vec<String> {
    table
        .iter()
        .filter(|(_, cmd)| is_rlord_nav(cmd))
        .map(|(k, _)| k.clone())
        // (rlord's status click runs `nav` too: not a nav key.)
        .filter(|k| k != STATUS_CLICK)
        .collect()
}

/// Remove every rlord navigation binding, whatever key it is on.
pub fn unbind_nav_keys(bindings: &[(&str, &str)]) -> Result<()> {
    let mut keys = installed_nav_keys()?;
    keys.extend(bindings.iter().map(|(k, _)| k.to_string()));
    for key in keys {
        // Unbinding a key that isn't bound is not an error worth surfacing.
        let _ = run(&["unbind-key", "-n", &key]);
        let _ = run(&["unbind-key", "-T", PROFILE_TABLE, &key]);
    }
    reset_status_click();
    Ok(())
}

/// Root-table keys currently bound to `rlord nav ...` on this server.
fn installed_nav_keys() -> Result<Vec<String>> {
    Ok(installed_keys(&table_bindings("root")?))
}

/// Record where the TUI lives so `nav home` can find it. Empty = "no home;
/// detach instead" (the TUI sets this when it attaches from outside tmux).
pub fn set_home(session: &str) -> Result<()> {
    run(&["set-option", "-g", HOME_OPTION, session])?;
    Ok(())
}

pub fn home() -> Option<String> {
    run(&["show-options", "-gqv", HOME_OPTION])
        .ok()
        .filter(|s| !s.is_empty())
}

/// Session of the pane this process runs in (valid inside tmux / run-shell).
pub fn current_session() -> Option<String> {
    if !inside_rlord() {
        return None;
    }
    // This process's own pane ($TMUX_PANE), not whatever the active client
    // shows: a TUI restarted by `rlord reset` while the terminal is on an
    // agent session must still record its own session as home.
    let pane = std::env::var("TMUX_PANE").ok().filter(|p| !p.is_empty());
    let own = pane.as_deref().and_then(|p| {
        run(&["display-message", "-p", "-t", p, "#{session_name}"])
            .ok()
            .filter(|s| !s.is_empty())
    });
    // No pane, or a stale one (a key binding's job can inherit an id that
    // isn't on this server): the current client's session, as before.
    own.or_else(|| {
        run(&["display-message", "-p", "#{session_name}"])
            .ok()
            .filter(|s| !s.is_empty())
    })
}

/// Flash a message on the current client's status line.
pub fn display_message(msg: &str) -> Result<()> {
    run(&["display-message", msg])?;
    Ok(())
}

pub fn switch_client(session: &str) -> Result<()> {
    run(&["switch-client", "-t", &exact(session)])?;
    Ok(())
}

pub fn detach_client() -> Result<()> {
    run(&["detach-client"])?;
    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn rlord_nav_seen_through_quoted_paths() {
        assert!(super::is_rlord_nav("run-shell -b \"rlord nav home\""));
        assert!(super::is_rlord_nav(
            "run-shell -b \"'/Users/A B/bin/rlord' nav home\""
        ));
        assert!(!super::is_rlord_nav("run-shell -b \"my-script home\""));
        assert!(!super::is_rlord_nav(
            "run-shell \"~/rlord-scripts/x nav up\""
        ));
    }

    #[test]
    fn selection_maps_history_lines_to_the_screen() {
        // Snapshot of 191 history lines, at the bottom, 10 rows: line 200 is
        // row 9, whichever end the cursor is on.
        assert_eq!(
            screen_selection([0, 200, 2, 198], 191, 0, 10),
            Some(((2, 7), (0, 9)))
        );
        assert_eq!(
            screen_selection([2, 198, 0, 200], 191, 0, 10),
            Some(((2, 7), (0, 9)))
        );
        // Scrolled up 1: a row lower, the end clipped to the last row.
        assert_eq!(
            screen_selection([0, 200, 2, 198], 191, 1, 10),
            Some(((2, 8), (u16::MAX, 9)))
        );
        // Scrolled up 5: all below the screen.
        assert_eq!(screen_selection([0, 200, 2, 198], 191, 5, 10), None);
    }

    use super::*;

    #[test]
    fn sizes_read_as_width_by_height() {
        assert_eq!(parse_size("120x40\n"), Some((120, 40)));
        assert_eq!(parse_size("120"), None);
        assert_eq!(parse_size("x40"), None);
        assert_eq!(parse_size(""), None);
    }

    fn cmd(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// A test binary never resolves the user's real server, even when
    /// told to; anywhere else the variable or `rlord` stands.
    #[test]
    fn a_test_binary_never_reaches_the_real_socket() {
        assert!(in_test_binary());
        assert_ne!(socket_name(), "rlord");
        for env in [None, Some(""), Some("rlord")] {
            assert_eq!(resolve_socket(env, true, 7), "rlord-test-7");
            assert_eq!(resolve_socket(env, false, 7), "rlord");
        }
        assert_eq!(
            resolve_socket(Some("rlord-demo-1"), true, 7),
            "rlord-demo-1"
        );
        let p = std::path::Path::new;
        assert!(is_test_exe_path(p(
            "/w/target/debug/deps/rlord_daemon-0123456789abcdef"
        )));
        assert!(is_test_exe_path(p(
            "/w/target/debug/build/robot-overlord/4ef1a1b2c83778e0/out/rlord-4ef1a1b2c83778e0"
        )));
        assert!(!is_test_exe_path(p(
            "/w/target/debug/build/x/4ef1a1b2c83778e0/out/rlord-0000000000000000"
        )));
        for real in [
            "/w/target/debug/rlord",
            "/usr/local/bin/rlord",
            "/w/target/debug/deps/rlord",
            "/x/deps/my-tool",
        ] {
            assert!(!is_test_exe_path(p(real)), "{real}");
        }
    }

    /// A batch joins commands with `;`, escapes an argument ending in
    /// `;`, and is cut into chunks under the size limit, never mid-command.
    #[test]
    fn batches_join_commands_and_cut_under_the_limit() {
        let cmds = vec![
            cmd(&["set-option", "-t", "=a:", "@x", "one;"]),
            cmd(&["rename-window", "-t", "@1", "b"]),
        ];
        assert_eq!(
            batch_args(&cmds),
            cmd(&[
                "set-option",
                "-t",
                "=a:",
                "@x",
                "one\\;",
                ";",
                "rename-window",
                "-t",
                "@1",
                "b"
            ])
        );
        let many: Vec<Vec<String>> = (0..100)
            .map(|i| cmd(&["set-option", "-t", "=s:", "@opt", &"x".repeat(i)]))
            .collect();
        let chunks = batch_chunks(&many, 1000);
        assert!(chunks.len() > 1);
        assert_eq!(chunks.iter().map(|c| c.len()).sum::<usize>(), 100);
        for c in &chunks {
            let size: usize = batch_args(c).iter().map(|a| a.len() + 1).sum();
            assert!(size <= 1000 || c.len() == 1, "{size}");
        }
        // One command over the limit is a chunk by itself.
        let big = vec![cmd(&["a", &"x".repeat(50)]), cmd(&["b"])];
        assert_eq!(batch_chunks(&big, 10).len(), 2);
        assert!(batch_chunks(&[], 10).is_empty());
    }

    /// A failing batch is halved down to its failing commands: their
    /// indices come back, and one bad command among 64 costs a few runs.
    #[test]
    fn a_failing_batch_is_bisected_to_its_bad_commands() {
        let cmds: Vec<Vec<String>> = (0..64)
            .map(|i| cmd(&[if i == 37 || i == 50 { "bad" } else { "ok" }]))
            .collect();
        let runs = std::cell::Cell::new(0);
        let run = |c: &[Vec<String>]| -> Result<()> {
            runs.set(runs.get() + 1);
            if c.iter().any(|c| c[0] == "bad") {
                bail!("bad")
            }
            Ok(())
        };
        let mut failed = Vec::new();
        bisect(&cmds, 100, &run, &mut failed);
        let at: Vec<usize> = failed.iter().map(|(i, _)| *i).collect();
        assert_eq!(at, [137, 150]);
        assert!(runs.get() <= 2 * 2 * 7, "{}", runs.get());
        // None failing: one run.
        runs.set(0);
        let mut none = Vec::new();
        bisect(&cmds[..30], 0, &run, &mut none);
        assert!(none.is_empty() && runs.get() == 1);
    }

    /// One row per pane: the session's agent window is the pinned pane's
    /// when there is one, else the first pane's.
    #[test]
    fn reads_every_session_from_one_pane_listing() {
        let out = "a-rlord\t@1\t%1\t\t1\t\t\ton\ta\n\
                   b-rlord\t@2\t%2\t%3\t0\tkeys\town:12\ton\tlogs\n\
                   b-rlord\t@3\t%3\t%3\t0\tkeys\town:12\toff\tb\tx\n\
                   c-rlord\t@4\t%4\t\t0\t1\t\ton\tc\n\
                   junk";
        let now = parse_now(out);
        assert_eq!(now.len(), 3);
        let a = &now["a-rlord"];
        assert_eq!((a.window.as_str(), a.pane.as_str()), ("@1", "%1"));
        assert!(a.auto_rename && a.profile == ProfileMode::Off && a.bar_sig.is_empty());
        let b = &now["b-rlord"];
        assert_eq!((b.window.as_str(), b.window_name.as_str()), ("@3", "b\tx"));
        assert_eq!(
            (b.profile, b.bar_sig.as_str()),
            (ProfileMode::Keys, "own:12")
        );
        assert!(!b.auto_rename && b.status_off && !a.status_off);
        // An older rlord's mark: the whole profile.
        assert_eq!(now["c-rlord"].profile, ProfileMode::Full);
        // Named and not renamed by tmux: nothing to do; else both.
        assert!(name_window_cmds(b, "b\tx").is_empty());
        assert_eq!(name_window_cmds(a, "a").len(), 1);
        assert_eq!(name_window_cmds(b, "new").len(), 2);
    }

    #[test]
    fn the_overlay_reads_its_session_in_one_listing() {
        let s = parse_shown("@1\t%1\t%2\tC-a\tvi\trlord-user\n@2\t%2\t%2\tC-a\temacs\trlord-user")
            .unwrap();
        assert_eq!(
            (s.window.as_str(), s.pane.as_str(), s.mode_keys.as_str()),
            ("@2", "%2", "emacs")
        );
        let s = parse_shown("@1\t%1\t\tC-b\tvi\troot").unwrap();
        assert_eq!((s.pane.as_str(), s.prefix.as_str()), ("%1", "C-b"));
        assert!(parse_shown("").is_none());
    }

    /// A binding is the same whatever quoting `list-keys` shows it in.
    #[test]
    fn bindings_compare_through_tmux_quoting() {
        let listed = "run-shell -b \"/a b/rlord nav home\"".to_string();
        assert!(same_binding(
            Some(&listed),
            &["run-shell", "-b", "/a b/rlord nav home"]
        ));
        assert!(!same_binding(
            Some(&listed),
            &["run-shell", "-b", "/a b/rlord nav overlord"]
        ));
        assert!(!same_binding(None, &["run-shell"]));
    }

    /// A whole-profile bar's right length: the user's own plus rlord's
    /// room, the same however often it is set, and topped up on a bar an
    /// older rlord set (keys only, no record).
    #[test]
    fn the_whole_profile_right_length_is_idempotent() {
        let add = 20 + 2 + UPDATE_ROOM;
        // Keys just put in a length-40 bar.
        assert_eq!(right_length(40, None, true, 20), (40 + add, add));
        // Set again: unchanged.
        assert_eq!(
            right_length(40 + add, Some(add), false, 20),
            (40 + add, add)
        );
        // Before 1.28.0: 40 + 22 for the keys, nothing recorded.
        assert_eq!(right_length(62, None, false, 20), (40 + add, add));
        // Re-imported profile: its own length again (the record is stale).
        assert_eq!(right_length(50, Some(add), true, 20), (50 + add, add));
        // Never below the room itself.
        assert_eq!(right_length(5, Some(add), false, 20), (add, add));
    }

    /// A bar's signature changes with anything shown in it, and is the
    /// same in every build (stored in tmux across daemon versions).
    #[test]
    fn a_bar_signature_follows_what_the_bar_shows() {
        let hints = [crate::tmux_bar::Hint {
            key: "⌥d".into(),
            what: "list",
            range: None,
        }];
        let bar = |name: &'static str| AgentBar {
            hints: &hints,
            agent: "claude",
            tint: &crate::tmux_bar::TINTS[0],
            name,
            status: "● working",
        };
        assert_eq!(bar_sig(&bar("a"), false), bar_sig(&bar("a"), false));
        assert_ne!(bar_sig(&bar("a"), false), bar_sig(&bar("b"), false));
        assert!(bar_sig(&bar("a"), true).starts_with("full:"));
        // (The status is the daemon's to keep: not part of it.)
        let mut other = bar("a");
        other.status = "idle";
        assert_eq!(bar_sig(&bar("a"), false), bar_sig(&other, false));
        assert_eq!(fnv(&["a"]), 0x089b_e207_b544_f1e4);
        // A whole-profile bar marked while off stays current while off.
        let full = bar_sig(&bar("a"), true);
        let mut now = SessionNow {
            bar_sig: format!("{full}{STATUS_OFF}"),
            status_off: true,
            ..Default::default()
        };
        assert!(bar_current(&now, &bar("a"), true));
        // (Its inputs changed: other keys.)
        let no_keys = AgentBar {
            hints: &[],
            ..bar("a")
        };
        assert!(!bar_current(&now, &no_keys, true));
        now.status_off = false;
        assert!(!bar_current(&now, &bar("a"), true));
        now.bar_sig = full;
        assert!(bar_current(&now, &bar("a"), true));
        let (cmds, sig) = own_bar("s-rlord", &bar("a"));
        assert!(cmds
            .iter()
            .any(|c| c.contains(&BAR_SIG.to_string()) && c.contains(&sig)));
    }

    /// A dead pane's report keeps its last lines, without the blank ones,
    /// and at most `REPORT_MAX` characters from the end.
    #[test]
    fn a_dead_panes_report_is_clipped() {
        let text = "\n\nclaude: error  \n\n  \nNo conversation found\n\n\n";
        assert_eq!(clip_report(text), "claude: error\nNo conversation found");
        let long = format!("{}é\nend", "x".repeat(1000));
        let clipped = clip_report(&long);
        assert_eq!(clipped.chars().count(), REPORT_MAX);
        assert!(clipped.ends_with("é\nend"));
        assert_eq!(clip_report(""), "");
    }

    /// As tmux 3.8 answered on a scratch socket (2026-11-18): the pinned
    /// pane when it is in the session; no pin, the only pane; else left
    /// out. A session name may hold spaces.
    #[test]
    fn agent_panes_are_the_pinned_ones() {
        let p = parse_agent_panes(
            "%0\t0\t%0\ta b\n%1\t1\t%0\ta b\n%2\t1\t\tc\n%3\t0\t%4\td\n%4\t1\t%4\td\n\
             %5\t1\t%8\te\n%6\t0\t%8\te\n%7\t0\t%9\tf\n%10\t0\t\tg\n%11\t1\t\tg",
        );
        assert_eq!(
            (p["a b"].pane.as_str(), p["a b"].dead),
            ("%0", false),
            "the pinned pane, not the split"
        );
        assert!(p["c"].dead, "no pin, one pane: that one");
        assert_eq!((p["d"].pane.as_str(), p["d"].dead), ("%4", true));
        // The agent moved out by join-pane, a dead split left first: no
        // verdict (not that split).
        assert!(!p.contains_key("e"));
        // Its pin gone, a live split left: no verdict either.
        assert!(!p.contains_key("f"));
        // No pin and two panes: no telling which.
        assert!(!p.contains_key("g"));
    }

    /// Flags as tmux 3.8 printed them on a scratch socket with
    /// `focus-events on` (live check, 2026-11-18): `focused` goes when the
    /// terminal reports focus out and comes back on focus in.
    #[test]
    fn clients_say_whether_their_window_has_focus() {
        let out = "1795035108\t0\t/dev/ttys044\tattached,focused,UTF-8\t\ta b\n\
                   1795035109\t0\t/dev/ttys045\tattached,UTF-8\t\tc\n\
                   1795035110\t1\tclient-1\tattached,focused,control-mode\t\td";
        let c = people(parse_clients(out));
        assert_eq!(c.len(), 2, "a control-mode client is a program");
        assert!(c[0].focused && c[0].session == "a b");
        assert!(!c[1].focused && c[1].session == "c");
        // A flag list without `focused`: explicitly unfocused (tmux 3.2+
        // reports focus); an empty flag field: no focus info, focused.
        let c = people(parse_clients("1\t0\t/dev/ttys046\t\t\te"));
        assert!(c[0].focused && c[0].session == "e");
        // None focused: nobody is looking.
        let c = people(parse_clients(
            "1\t0\t/dev/ttys044\tattached,UTF-8\t\ta\n2\t0\t/dev/ttys045\tattached\t\tc",
        ));
        assert!(c.iter().all(|c| !c.focused));
    }

    #[test]
    fn user_client_is_most_recent() {
        let c = |n: &str, a| Client {
            name: n.into(),
            session: "s".into(),
            activity: a,
            focused: true,
        };
        let clients = vec![c("/dev/ttys1", 10), c("/dev/ttys2", 20)];
        assert_eq!(user_client(&clients, None).unwrap().name, "/dev/ttys2");
        assert!(user_client(&[], None).is_none());
        // A terminal showing rlord beats a more recently active one that isn't.
        let mut clients = clients;
        clients[0].session = "rlord_01abc".into();
        assert_eq!(user_client(&clients, None).unwrap().name, "/dev/ttys1");
        clients[0].session = "home".into();
        assert_eq!(
            user_client(&clients, Some("home")).unwrap().name,
            "/dev/ttys1"
        );
    }

    #[test]
    fn web_views_are_not_the_users_terminal() {
        let out = "10\t0\t/dev/ttys1\tattached\t\trlord-red-fox\n\
                   30\t0\t/dev/ttys9\tattached\trlord-red-fox\twebview-1\n\
                   40\t1\tclient-77\tcontrol-mode\t\trlord-red-fox\n\
                   20\t0\t/dev/ttys2\tattached\t\thome sweet home\n";
        let all = parse_clients(out);
        // The control-mode client is gone; names with spaces survive.
        assert_eq!(all.len(), 3);
        assert_eq!(all[2].0.session, "home sweet home");
        let people = people(all.clone());
        assert_eq!(people.len(), 2);
        // The browser (the most recent on an rlord session) is never
        // picked as the user's terminal.
        assert_eq!(user_client(&people, None).unwrap().name, "/dev/ttys1");
        // It counts as a client of the session its group shows.
        let v = views_in_group(all.clone(), "rlord-red-fox", "rlord-red-fox");
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].name.as_str(), v[0].activity), ("/dev/ttys9", 30));
        assert_eq!(v[0].session, "rlord-red-fox");
        assert!(views_in_group(all.clone(), "", "rlord-red-fox").is_empty());
        assert!(views_in_group(all, "other", "other").is_empty());
    }

    #[test]
    fn web_table_takes_pane_mouse_keys_only() {
        for k in [
            "MouseDown1Pane",
            "MouseDrag1Pane",
            "WheelUpPane",
            "DoubleClick1Pane",
            "TripleClick1Pane",
        ] {
            assert!(is_pane_mouse_key(k), "{k}");
        }
        for k in ["MouseDown1Status", "WheelUpStatus", "M-d", "F12", "C-b"] {
            assert!(!is_pane_mouse_key(k), "{k}");
        }
        assert!(is_view("webview-3") && !is_view("rlord-webview-3"));
        // A page's history keeps the newest whole lines.
        assert_eq!(clip_history("a\nb\n"), "a\nb\n");
        let long = format!("{}\nlast\n", "x".repeat(HISTORY_MAX_BYTES));
        assert_eq!(clip_history(&long), "last\n");
        // A cut inside a character (three bytes each) never panics.
        for pad in 0..3 {
            let wide = format!(
                "{}{}\nlast\n",
                "x".repeat(pad),
                "€".repeat(HISTORY_MAX_BYTES / 3)
            );
            assert_eq!(clip_history(&wide), "last\n");
        }
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("abc-1.2/x"), "abc-1.2/x");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn pane_command_shape() {
        let cmd = pane_command(
            &[("RLORD_SESSION_ID".into(), "abc".into())],
            &["claude".into(), "--session-id".into(), "u-1".into()],
        );
        assert_eq!(cmd, "exec env RLORD_SESSION_ID=abc claude --session-id u-1");
        let cmd = pane_command_unsetting(&["RLORD_SESSION_ID"], &[], &["codex".into()]);
        assert_eq!(cmd, "exec env -u RLORD_SESSION_ID codex");
    }

    #[test]
    fn legacy_cleanup_only_matches_rlord_made_sessions() {
        let none = || String::new();
        assert!(is_legacy_rlord_session("rlord_overlord", none));
        assert!(is_legacy_rlord_session(
            "rlord_01m73sevvpr2xq5xd773z5abcd",
            none
        ));
        assert!(!is_legacy_rlord_session("rlord_notes", none));
        assert!(!is_legacy_rlord_session("rlord-rusty-gear", none));
        assert!(!is_legacy_rlord_session("work", none));
        assert!(is_legacy_rlord_session("rlord", || "zsh\nrlord\n".into()));
        assert!(!is_legacy_rlord_session("rlord", || "zsh\nvim\n".into()));
    }

    /// Real-tmux integration test of the actual module functions, on a
    /// private server socket. Gated: `RLORD_TMUX_TESTS=1 cargo test`.
    /// Serialized with a lock in case tests ever share the socket env.
    #[test]
    fn tmux_lifecycle_on_private_server() {
        if std::env::var("RLORD_TMUX_TESTS").as_deref() != Ok("1") {
            return;
        }
        // Safety: test process only; the daemon never sets this. Always a
        // scratch socket of the test's own, never one from the environment:
        // the next line kills its server, and the environment may name a
        // real one (`rlord`, or a demo's after sourcing its env.sh).
        std::env::set_var(
            "RLORD_TMUX_SOCKET",
            format!("rlord-test-{}", std::process::id()),
        );
        let _ = tmux_cmd().args(["kill-server"]).output();

        let name = "rlord_testsess";
        new_session(name, "/tmp", "sleep 30").unwrap();
        assert!(has_session(name));
        let (w, p) = window_pane_ids(name).unwrap();
        assert!(w.starts_with('@') && p.starts_with('%'));
        respawn_pane(name, "/tmp", "sleep 30").unwrap();
        // A pin naming a pane that is gone: the respawn re-pins to the pane
        // it used, so the agent reads alive (not stopped again).
        run(&[
            "set-option",
            "-t",
            &format!("={name}:"),
            AGENT_PANE,
            "%9999",
        ])
        .unwrap();
        respawn_pane(name, "/tmp", "sleep 30").unwrap();
        let pin = run(&["show-options", "-v", "-t", &format!("={name}:"), AGENT_PANE]).unwrap();
        assert_eq!(pin, window_pane_ids(name).unwrap().1);
        assert_eq!(
            run(&["show-options", "-p", "-v", "-t", &pin, "remain-on-exit"]).unwrap(),
            "on"
        );
        let panes = agent_panes().unwrap();
        assert!(!panes[name].dead);

        // rlord's own bar without a profile...
        let opt = |o: &str| run(&["show-options", "-v", "-t", &format!("={name}:"), o]).unwrap();
        let hint = |key: &str, what, range| crate::tmux_bar::Hint {
            key: key.into(),
            what,
            range,
        };
        let hints = [
            hint("⌥d", "list", hint_range("home")),
            hint("⌥o", "overlord", hint_range("overlord")),
        ];
        let tint = &crate::tmux_bar::TINTS[1];
        let status = crate::tmux_bar::status_value("idle", 0);
        let bar = AgentBar {
            hints: &hints,
            agent: "claude",
            tint,
            name: "fix #2; the bar",
            status: &status,
        };
        set_hint_bar(name, &bar, false).unwrap();
        assert_eq!(opt("status").trim(), "on");
        assert_eq!(opt("status-style").trim(), *crate::tmux_bar::STATUS_STYLE);
        assert_eq!(opt("status-left").trim(), *crate::tmux_bar::STATUS_LEFT);
        assert_eq!(opt("status-right").trim(), *crate::tmux_bar::STATUS_RIGHT);
        assert_eq!(opt("@rlord-name"), "fix ##2; the bar");
        // The overlay's style is one this tmux accepts (and it isn't the
        // default grey popup block).
        run(&["set-option", "-g", "popup-style", plain_popup_style()]).unwrap();
        let ps = run(&["show-options", "-gv", "popup-style"]).unwrap();
        assert_eq!(ps.trim(), plain_popup_style());
        run(&["set-option", "-gu", "popup-style"]).unwrap();
        // The bar follows `@rlord-theme`: plain while unset, the tint's
        // band and chips for dark or light.
        let shown =
            |f: &str| run(&["display-message", "-p", "-t", &format!("={name}:"), f]).unwrap();
        let gopt = |o: &str| run(&["show-options", "-gqv", o]).unwrap();
        let theme = crate::tmux_bar::THEME_OPT;
        run(&["set-option", "-gu", theme]).unwrap();
        run(&["set-option", "-gu", BAR_PICK]).unwrap();
        let style = || shown(&crate::tmux_bar::STATUS_STYLE).trim().to_string();
        let left = || shown(&crate::tmux_bar::STATUS_LEFT).trim().to_string();
        let right = || shown(&crate::tmux_bar::STATUS_RIGHT).trim().to_string();
        assert_eq!(style(), "bg=default,fg=colour245");
        assert!(
            left().contains("#[bold]fix ##2; the bar#[nobold]  #[fg=colour37]○ your turn"),
            "{}",
            left()
        );
        assert!(right().contains("#[bold]⌥d#[nobold] list"), "{}", right());
        // The update notice: from the global options, on every bar; the
        // command only on a wide client (none here: just the version).
        assert!(!right().contains('↑'), "{}", right());
        run_batch(&update_notice_cmds(Some(("1.99.0", "rlord update")))).unwrap();
        assert_eq!(gopt(crate::tmux_bar::UPDATE_OPT).trim(), "1.99.0");
        assert!(
            right().starts_with("#[fg=colour33]#[bold]↑ 1.99.0#[nobold]#[default]   #[range=user|"),
            "{}",
            right()
        );
        let wide = run(&[
            "display-message",
            "-p",
            "-t",
            &format!("={name}:"),
            &crate::tmux_bar::update_piece(None).replace("#{client_width}", "200"),
        ])
        .unwrap();
        assert_eq!(
            wide.trim_end(),
            "#[bold]↑ 1.99.0 · rlord update#[nobold]#[default]"
        );
        run_batch(&update_notice_cmds(None)).unwrap();
        assert_eq!(gopt(crate::tmux_bar::UPDATE_OPT).trim(), "");
        assert!(!right().contains('↑'), "{}", right());
        run(&["set-option", "-g", theme, "dark"]).unwrap();
        assert_eq!(style(), "bg=#1d2d30,fg=#93b5b3");
        assert!(
            left().starts_with("#[fg=#e8835f]✻ #[bg=#2f5a5c,fg=#e4f5f3,bold] fix ##2; the bar "),
            "{}",
            left()
        );
        assert!(left().ends_with("#[fg=#6fd6d0]○ your turn"), "{}", left());
        assert!(
            right().contains(
                "#[bg=#2b4346,fg=#e4f5f3,bold] ⌥o #[bg=#1d2d30,fg=#93b5b3,nobold] overlord"
            ),
            "{}",
            right()
        );
        run(&["set-option", "-g", theme, "light"]).unwrap();
        assert_eq!(style(), "bg=#dff0ee,fg=#4b6a69");
        assert!(left().ends_with("#[fg=#0f7f86]○ your turn"), "{}", left());
        // The daemon's updates: name and status.
        set_bar_state(
            name,
            "renamed;",
            &crate::tmux_bar::status_value("working", 0),
        )
        .unwrap();
        assert_eq!(opt("@rlord-name"), "renamed;");
        assert!(left().ends_with("#[fg=#2b7a30]● working"), "{}", left());
        // Set up again: the name, but not the older status over the
        // daemon's.
        set_hint_bar(name, &bar, false).unwrap();
        assert_eq!(opt("@rlord-name"), "fix ##2; the bar");
        assert!(left().ends_with("#[fg=#2b7a30]● working"), "{}", left());
        run(&["set-option", "-gu", theme]).unwrap();
        // The generated lines load: the hooks (on this tmux, if it has
        // them) at index 90, leaving index 0 to the user's; the startup
        // pick, from the system's appearance where it can tell.
        let conf = std::env::temp_dir().join(format!("rlord-hooks-{}.conf", std::process::id()));
        std::fs::write(&conf, theme_hooks()).unwrap();
        let source = || run(&["source-file", &conf.to_string_lossy()]).unwrap();
        source();
        let picked = gopt(theme);
        if cfg!(target_os = "macos") {
            let want = if crate::themes::system_is_dark() {
                "dark"
            } else {
                "light"
            };
            assert_eq!(picked, want);
            assert_eq!(gopt(BAR_PICK), "1");
        } else {
            assert!(["", "dark", "light"].contains(&picked.as_str()), "{picked}");
        }
        let hooks = run(&["show-hooks", "-g"]).unwrap();
        if server_at_least_3_8() {
            assert!(hooks.contains("client-light-theme[90]"), "{hooks}");
            assert!(hooks.contains(theme), "{hooks}");
            // What a terminal's report runs: the theme, and no more picks
            // over it on a reload.
            run(&["set-hook", "-gR", "client-light-theme"]).unwrap();
            assert_eq!(gopt(theme), "light");
            assert_eq!(style(), "bg=#dff0ee,fg=#4b6a69");
            assert_eq!(gopt(BAR_PICK), "");
            run(&["set-option", "-g", theme, "reported"]).unwrap();
            source();
            assert_eq!(gopt(theme), "reported");
        }
        // A pick (not a report) is picked again on a reload.
        run(&["set-option", "-g", theme, "stale"]).unwrap();
        run(&["set-option", "-g", BAR_PICK, "1"]).unwrap();
        source();
        if cfg!(target_os = "macos") {
            assert_ne!(gopt(theme), "stale");
        }
        let _ = std::fs::remove_file(&conf);
        run(&["set-option", "-gu", theme]).unwrap();
        run(&["set-option", "-gu", BAR_PICK]).unwrap();
        // ...and in front of the profile's own status-right, once.
        run(&[
            "set-option",
            "-t",
            &format!("={name}:"),
            "status-right",
            "%H:%M",
        ])
        .unwrap();
        let one = AgentBar {
            hints: &hints[..1],
            ..bar
        };
        let base: usize = opt("status-right-length").trim().parse().unwrap();
        set_hint_bar(name, &one, true).unwrap();
        set_hint_bar(name, &one, true).unwrap();
        assert_eq!(opt("status-right").trim(), format!("{HINTS_REF}%H:%M"));
        // Room for the keys and the notice, added once however often set;
        // a bar an older rlord set (keys only, no record) is topped up.
        let w = visible_len(&crate::tmux_bar::inline_hints(one.hints));
        let full = (base + w + 2 + UPDATE_ROOM).to_string();
        assert_eq!(opt("status-right-length").trim(), full);
        run(&["set-option", "-t", &format!("={name}:"), "-u", RIGHT_ADDED]).unwrap();
        let old = (base + w + 2).to_string();
        run(&[
            "set-option",
            "-t",
            &format!("={name}:"),
            "status-right-length",
            &old,
        ])
        .unwrap();
        set_hint_bar(name, &one, true).unwrap();
        assert_eq!(opt("status-right-length").trim(), full);
        assert!(server_identity().is_some(), "its socket is there");
        assert!(opt(HINTS_OPT).contains("⌥d list"));
        // No rlord keys bound: none shown, but the held line stays.
        let none = AgentBar { hints: &[], ..bar };
        set_hint_bar(name, &none, true).unwrap();
        assert_eq!(opt(HINTS_OPT), HELD_HINT);
        assert_eq!(opt("status-right").trim(), format!("{HINTS_REF}%H:%M"));
        set_hint_bar(name, &one, true).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(key_label("M-d"), "⌥d");
        } else {
            assert_eq!(key_label("M-d"), "Alt-d");
            assert_eq!(key_label("C-M-x"), "Ctrl-Alt-x");
        }

        // Clickable hints: ranges count no width, and a status click on a
        // range runs that key's command (tmux's own click otherwise).
        assert_eq!(visible_len("#[range=user|rlord-list]⌥d list#[norange]"), 7);
        bind_nav_keys(
            "/bin/rl'x",
            &[("M-d", "home"), ("M-o", "overlord")],
            true,
            false,
        )
        .unwrap();
        for table in ["root", PROFILE_TABLE] {
            let k = run(&["list-keys", "-T", table, STATUS_CLICK]).unwrap();
            assert!(k.contains("mouse_status_range"), "{k}");
            assert!(
                k.contains("rlord-list") && k.contains("rlord-overlord"),
                "{k}"
            );
            assert!(k.contains("nav home") && k.contains("nav overlord"), "{k}");
            assert!(k.contains("switch-client -t ="), "{k}");
        }
        assert_eq!(
            status_click(&[]),
            ["switch-client", "-t", "="].map(String::from)
        );
        // Mouse off (or unbound): tmux's own click again, none of rlord's.
        let restored = || {
            for table in ["root", PROFILE_TABLE] {
                let k = run(&["list-keys", "-T", table, STATUS_CLICK]).unwrap();
                assert!(!k.contains(" nav "), "{k}");
                assert!(k.contains("switch-client -t ="), "{k}");
            }
        };
        bind_nav_keys("/bin/rl'x", &[("M-d", "home")], false, false).unwrap();
        restored();
        unbind_nav_keys(&[("M-d", "home"), ("M-o", "overlord")]).unwrap();
        // An unquoted path (as installed), bound twice: the click is still
        // rlord's (never taken for a nav key and unbound), the keys too.
        let bin = "/usr/local/bin/rlord";
        for _ in 0..2 {
            let c = bind_nav_keys(bin, &[("M-d", "home")], true, false)
                .unwrap()
                .conflicts;
            assert!(c.is_empty(), "{c:?}");
        }
        for table in ["root", PROFILE_TABLE] {
            let k = run(&["list-keys", "-T", table, STATUS_CLICK]).unwrap();
            assert!(k.contains("rlord nav home"), "{k}");
            assert_eq!(click_binding(table), Click::Ours);
        }
        assert!(!installed_nav_keys()
            .unwrap()
            .contains(&STATUS_CLICK.to_string()));
        unbind_nav_keys(&[("M-d", "home")]).unwrap();
        restored();
        // A click the user bound themselves is never touched: not bound
        // over with mouse on (the hints just aren't clickable), not reset.
        for table in ["root", PROFILE_TABLE] {
            run(&[
                "bind-key",
                "-T",
                table,
                STATUS_CLICK,
                "display-message",
                "mine",
            ])
            .unwrap();
        }
        bind_nav_keys(bin, &[("M-d", "home")], true, false).unwrap();
        bind_nav_keys(bin, &[("M-d", "home")], false, false).unwrap();
        unbind_nav_keys(&[("M-d", "home")]).unwrap();
        for table in ["root", PROFILE_TABLE] {
            let k = run(&["list-keys", "-T", table, STATUS_CLICK]).unwrap();
            assert!(
                k.contains("display-message mine") && !k.contains(" nav "),
                "{k}"
            );
        }

        // Option-character fallbacks: tmux takes the UTF-8 key names, in
        // both tables, beside the `M-` key; never over a user's binding;
        // gone with the key (rebound without it, or unbound).
        let fallback = |table: &str, c: &str| {
            run(&["list-keys", "-T", table, c])
                .unwrap_or_default()
                .contains(&format!("nav home {OPTION_CHAR_FLAG}"))
        };
        run(&["bind-key", "-n", "ø", "display-message", "mine"]).unwrap();
        let c = bind_nav_keys(bin, &[("M-d", "home"), ("M-o", "overlord")], false, true)
            .unwrap()
            .conflicts;
        assert!(c.is_empty(), "{c:?}");
        for table in ["root", PROFILE_TABLE] {
            assert!(fallback(table, "∂"), "{table}");
        }
        assert!(run(&["list-keys", "-T", "root", "ø"])
            .unwrap()
            .contains("display-message mine"));
        assert!(installed_nav_keys().unwrap().contains(&"∂".to_string()));
        bind_nav_keys(bin, &[("M-d", "home")], false, false).unwrap();
        assert!(!fallback("root", "∂") && !fallback(PROFILE_TABLE, "∂"));
        bind_nav_keys(bin, &[("M-d", "home")], false, true).unwrap();
        bind_nav_keys(bin, &[("M-d", "home")], false, true).unwrap();
        assert!(fallback("root", "∂"));
        // A primary key on a fallback's character wins, whatever the order.
        let both = [("M-d", "home"), ("∂", "next")];
        let c = bind_nav_keys(bin, &both, false, true).unwrap().conflicts;
        assert!(c.is_empty(), "{c:?}");
        for table in ["root", PROFILE_TABLE] {
            let k = run(&["list-keys", "-T", table, "∂"]).unwrap();
            assert!(
                k.contains("nav next") && !k.contains(OPTION_CHAR_FLAG),
                "{k}"
            );
        }
        // A key tmux won't take is reported, and the rest still bound.
        let c = bind_nav_keys(bin, &[("alt-d", "home"), ("M-o", "overlord")], false, true)
            .unwrap()
            .conflicts;
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].rejected && c[0].key == "alt-d", "{c:?}");
        assert!(nav_key_bound("M-o"));
        assert!(!fallback("root", "∂"));
        // ...and with no key for home bound, the earlier one stays.
        assert!(nav_key_bound("M-d"));
        // So too when a later rlord key takes the home key (back =
        // overlord = M-o, as a reload may bring): M-d stays home.
        let c = bind_nav_keys(bin, &[("M-o", "home"), ("M-o", "overlord")], false, true)
            .unwrap()
            .conflicts;
        assert!(c.is_empty(), "{c:?}");
        let home = run(&["list-keys", "-T", "root", "M-d"]).unwrap();
        assert!(home.contains("nav home"), "{home}");
        assert!(run(&["list-keys", "-T", "root", "M-o"])
            .unwrap()
            .contains("nav overlord"));
        unbind_nav_keys(&[("M-d", "home"), ("M-o", "overlord"), ("∂", "next")]).unwrap();
        assert!(!fallback("root", "∂") && !fallback(PROFILE_TABLE, "∂"));
        run(&["unbind-key", "-n", "ø"]).unwrap();
        // Spelled config.toml's way (`m-d`, `f12`): tmux lists `M-d`,
        // `F12`; still rlord's after a second bind, never unbound as stale.
        for _ in 0..2 {
            let c = bind_nav_keys(bin, &[("m-d", "home"), ("f12", "overlord")], false, true)
                .unwrap()
                .conflicts;
            assert!(c.is_empty(), "{c:?}");
        }
        assert!(nav_key_bound("M-d") && nav_key_bound("F12") && fallback("root", "∂"));
        unbind_nav_keys(&[("M-d", "home"), ("F12", "overlord")]).unwrap();
        // The user's binding of a fallback character in their profile's
        // table: no fallback over it, and theirs stays.
        run(&[
            "bind-key",
            "-T",
            PROFILE_TABLE,
            "∂",
            "display-message",
            "mine",
        ])
        .unwrap();
        bind_nav_keys(bin, &[("M-d", "home")], false, true).unwrap();
        assert!(!fallback("root", "∂") && !fallback(PROFILE_TABLE, "∂"));
        assert!(run(&["list-keys", "-T", PROFILE_TABLE, "∂"])
            .unwrap()
            .contains("display-message mine"));
        unbind_nav_keys(&[("M-d", "home")]).unwrap();
        run(&["unbind-key", "-T", PROFILE_TABLE, "∂"]).unwrap();

        kill_session(name).unwrap();
        assert!(!has_session(name));

        profile_modes_on_private_server();

        let _ = tmux_cmd().args(["kill-server"]).output();
    }

    /// The profile on one session: whole, keys only, off; and the theme
    /// hooks switching server-wide. (Part of the lifecycle test: same
    /// private server. Its own data dir for the profile files.)
    fn profile_modes_on_private_server() {
        let data = std::env::temp_dir().join(format!("rlord-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        crate::paths::with_test_data_dir(&data, profile_modes_in);
        let _ = std::fs::remove_dir_all(&data);
    }

    fn profile_modes_in() {
        crate::tmux_profile::write(&crate::tmux_profile::Profile {
            keys: "bind-key -T rlord-user M-h select-pane -L\n".into(),
            theme: "set-hook -g client-dark-theme 'set -g @dark 1'\n\
                    set-option -gw window-style bg=colour235\n"
                .into(),
            session: "set-option prefix C-a\nset-option mouse off\n\
                      set-option status-style bg=red\nset-option status-right mine\n"
                .into(),
            window: "set-option -w mode-keys vi\nset-option -w pane-border-style fg=blue\n".into(),
            report: Default::default(),
        })
        .unwrap();
        let name = "rlord_profsess";
        new_session(name, "/tmp", "sleep 30").unwrap();
        let t = format!("={name}:");
        let local = |o: &str| run(&["show-options", "-qv", "-t", &t, o]).unwrap();
        let window = || window_pane_ids(name).unwrap().0;
        let wlocal = |o: &str| run(&["show-options", "-wqv", "-t", &window(), o]).unwrap();

        // Keys only: the keys and behaviour, rlord's bar.
        let hints = [crate::tmux_bar::Hint {
            key: "⌥d".into(),
            what: "list",
            range: None,
        }];
        let bar = AgentBar {
            hints: &hints,
            agent: "codex",
            tint: &crate::tmux_bar::TINTS[0],
            name: "prof",
            status: "● working",
        };
        set_hint_bar(name, &bar, false).unwrap();
        set_profile(name, ProfileMode::Keys).unwrap();
        assert_eq!(profile_state(name), ProfileMode::Keys);
        assert_eq!(local("prefix"), "C-a");
        assert_eq!(local("mouse"), "off");
        assert_eq!(local("key-table"), PROFILE_TABLE);
        assert_eq!(local("status-style"), *crate::tmux_bar::STATUS_STYLE);
        assert_eq!(local("status-right"), *crate::tmux_bar::STATUS_RIGHT);
        assert_eq!(local("@rlord-name"), "prof");
        assert_eq!(wlocal("mode-keys"), "vi");
        assert_eq!(wlocal("pane-border-style"), "");
        // Off: what keys set goes; rlord's bar stays, and so do rlord's
        // own options (the overlord's pinned size).
        resize_window(name, 90, 20).unwrap();
        assert_eq!(wlocal("window-size"), "manual");
        set_profile(name, ProfileMode::Off).unwrap();
        assert_eq!(wlocal("window-size"), "manual");
        assert_eq!(local("@rlord_profile_set"), "");
        assert_eq!(profile_state(name), ProfileMode::Off);
        assert_eq!(local("prefix"), "");
        assert_eq!(local("key-table"), "");
        assert_eq!(wlocal("mode-keys"), "");
        assert_eq!(local("status-style"), *crate::tmux_bar::STATUS_STYLE);
        assert_eq!(local("@rlord-status"), "● working");
        assert!(!local(AGENT_PANE).is_empty());
        // The whole profile: its look too, and none of rlord's bar where
        // it sets nothing; off clears it.
        set_profile(name, ProfileMode::Full).unwrap();
        assert_eq!(profile_state(name), ProfileMode::Full);
        assert_eq!(local("status-style"), "bg=red");
        assert_eq!(local("status-right"), "mine");
        assert_eq!(local("status-left"), "");
        assert_eq!(wlocal("pane-border-style"), "fg=blue");
        set_hint_bar(name, &bar, true).unwrap();
        assert_eq!(local("status-right"), format!("{HINTS_REF}mine"));
        set_profile(name, ProfileMode::Off).unwrap();
        assert_eq!(local("status-style"), "");
        assert_eq!(local("prefix"), "");
        // An older rlord's mark (`1`) reads as the whole profile, and
        // off takes everything but rlord's own (it kept no record).
        run(&["set-option", "-t", &t, PROFILE_ON, "1"]).unwrap();
        run(&["set-option", "-t", &t, "prefix", "C-b"]).unwrap();
        run(&["set-option", "-w", "-t", &window(), "mode-keys", "vi"]).unwrap();
        assert_eq!(profile_state(name), ProfileMode::Full);
        set_profile(name, ProfileMode::Off).unwrap();
        assert_eq!(profile_state(name), ProfileMode::Off);
        assert_eq!(local("prefix"), "");
        assert_eq!(wlocal("mode-keys"), "");
        assert!(!local(AGENT_PANE).is_empty());
        // The overlord: only the prefix, copy-mode keys and key table.
        set_overlord_keys(name).unwrap();
        assert_eq!(profile_state(name), ProfileMode::Keys);
        assert_eq!(local("prefix"), "C-a");
        assert_eq!(local("mouse"), "");
        assert_eq!(local("key-table"), PROFILE_TABLE);
        assert_eq!(wlocal("mode-keys"), "vi");
        let hook = run(&["show-hooks", "-t", &t, "after-new-window"]).unwrap();
        assert!(!hook.contains("source-file"), "{hook}");
        set_profile(name, ProfileMode::Off).unwrap();
        assert_eq!(local("prefix"), "");
        assert_eq!(wlocal("mode-keys"), "");

        // The theme hooks: on (once), off again. rlord's own (index 90)
        // survive an older import's hooks, set without an index.
        let hooks = || run(&["show-hooks", "-g"]).unwrap();
        let ws = || run(&["show-options", "-gwv", "window-style"]).unwrap();
        run(&["source-file", &write_hooks().unwrap().to_string_lossy()]).unwrap();
        set_profile_theme(true, false).unwrap();
        assert!(hooks().contains("client-dark-theme[0]"), "{}", hooks());
        if server_at_least_3_8() {
            assert!(hooks().contains("client-dark-theme[90]"), "{}", hooks());
        }
        assert_eq!(ws(), "bg=colour235");
        set_profile_theme(false, false).unwrap();
        assert!(!hooks().contains("client-dark-theme[0]"), "{}", hooks());
        assert_eq!(ws(), "default");
        assert_eq!(run(&["show-options", "-gqv", PROFILE_THEME]).unwrap(), "");
        kill_session(name).unwrap();

        // `change_profiles` (many sessions in a few calls) leaves a session
        // as `set_profile` and `set_overlord_keys` do, one by one.
        let (one, many) = ("rlord_profone", "rlord_profmany");
        for n in [one, many] {
            new_session(n, "/tmp", "sleep 30").unwrap();
            set_hint_bar(n, &bar, false).unwrap();
        }
        let opts = |n: &str| {
            let t = format!("={n}:");
            let w = window_pane_ids(n).unwrap().0;
            let all = [
                run(&["show-options", "-t", &t]).unwrap(),
                run(&["show-options", "-w", "-t", &w]).unwrap(),
                run(&["show-hooks", "-t", &t]).unwrap(),
            ]
            .join("\n--\n");
            // (Its own pane's id aside.)
            all.lines()
                .filter(|l| !l.starts_with(AGENT_PANE))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let steps = [
            (ProfileMode::Keys, false),
            (ProfileMode::Full, false),
            (ProfileMode::Full, false),
            (ProfileMode::Keys, true),
            (ProfileMode::Off, false),
        ];
        for (to, overlord) in steps {
            set_profile(one, ProfileMode::Off).unwrap();
            match (to, overlord) {
                (ProfileMode::Off, _) => {}
                (_, true) => set_overlord_keys(one).unwrap(),
                _ => set_profile(one, to).unwrap(),
            }
            let failed = change_profiles(&[ProfileChange {
                name: many,
                to,
                overlord,
            }]);
            assert!(failed.is_empty(), "{failed:?}");
            assert_eq!(opts(one), opts(many), "{to:?} overlord={overlord}");
            assert_eq!(profile_state(many), profile_state(one));
        }
        for n in [one, many] {
            kill_session(n).unwrap();
        }
    }
}
