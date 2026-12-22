//! `cargo xtask dev-daemon`: the dev loop. Rebuild, then restart the
//! daemon on the new binary (`cargo test` does not refresh
//! target/debug/rlord, so always build first).
//!
//! If a service manager owns the daemon (the launchd agent from
//! scripts/install-launchd.sh on macOS, the systemd user unit from
//! scripts/install-systemd.sh on Linux), it restarts it there; otherwise it
//! stops the old daemon and starts the new one under nohup.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::build::target_dir;
use crate::cmd::{self, cargo};

const USAGE: &str = "usage: cargo xtask dev-daemon";
const LAUNCHD_LABEL: &str = "robot-overlord.daemon";
const SYSTEMD_UNIT: &str = "rlord.service";

/// An environment variable, unset when empty (as the shell's `${X:-…}`).
fn var(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    env(name).filter(|v| !v.is_empty())
}

/// Mirrors rlord_core::paths::runtime_dir().
pub fn runtime_dir(env: &dyn Fn(&str) -> Option<String>, home: &Path) -> PathBuf {
    match var(env, "XDG_RUNTIME_DIR") {
        Some(dir) => Path::new(&dir).join("robot-overlord"),
        None => var(env, "XDG_DATA_HOME")
            .map_or_else(|| home.join(".local/share"), PathBuf::from)
            .join("robot-overlord/run"),
    }
}

/// Mirrors rlord_daemon::autostart::log_path().
pub fn default_log(env: &dyn Fn(&str) -> Option<String>, home: &Path, macos: bool) -> PathBuf {
    // A data dir other than the default takes its log with it.
    if let Some(data) =
        var(env, "XDG_DATA_HOME").filter(|d| Path::new(d) != home.join(".local/share"))
    {
        return Path::new(&var(env, "XDG_STATE_HOME").unwrap_or(data))
            .join("robot-overlord/rlordd.log");
    }
    if macos {
        home.join("Library/Logs/rlordd.log")
    } else {
        var(env, "XDG_STATE_HOME")
            .map_or_else(|| home.join(".local/state"), PathBuf::from)
            .join("robot-overlord/rlordd.log")
    }
}

/// A pid file's pid.
pub fn parse_pid(text: &str) -> Option<i32> {
    text.trim().parse().ok().filter(|&p| p > 0)
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn read_pid(pidfile: &Path) -> Option<i32> {
    std::fs::read_to_string(pidfile)
        .ok()
        .and_then(|t| parse_pid(&t))
}

/// The first `program` on PATH, as `command -v` finds it.
fn which(program: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

pub fn main(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        return cmd::usage(USAGE);
    }
    cmd::run(cargo().args(["build", "--workspace"]))?;
    let target = target_dir()?;
    let bin = target.join("debug/rlord");

    let env = |k: &str| std::env::var(k).ok();
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let macos = std::env::consts::OS == "macos";
    let pidfile = runtime_dir(&env, &home).join("daemon.pid");
    let mut old = read_pid(&pidfile).filter(|&p| alive(p));
    let default_log = default_log(&env, &home, macos);

    // SAFETY: getuid never fails.
    let launchd = format!("gui/{}/{LAUNCHD_LABEL}", unsafe { libc::getuid() });
    let log = if macos && cmd::succeeds(Command::new("launchctl").args(["print", &launchd]))? {
        cmd::run(Command::new("launchctl").args(["kickstart", "-k", &launchd]))?;
        default_log
    } else if !macos && cmd::on_path("systemctl") && systemd_loaded()? {
        cmd::run(Command::new("systemctl").args(["--user", "restart", SYSTEMD_UNIT]))?;
        default_log
    } else {
        if old.is_none() {
            // No usable pidfile: find a process whose argv is exactly
            // `[.../]rlord daemon` (anchored, so it never matches xtask).
            let found = Command::new("pgrep")
                .args(["-f", "(^|/)rlord daemon$"])
                .stderr(Stdio::null())
                .output()?;
            old = String::from_utf8_lossy(&found.stdout)
                .lines()
                .find_map(parse_pid);
        }
        if let Some(pid) = old {
            // SAFETY: plain SIGTERM to a pid we just found.
            unsafe { libc::kill(pid, libc::SIGTERM) };
            for _ in 0..30 {
                if !alive(pid) {
                    break;
                }
                cmd::sleep(Duration::from_millis(100))?;
            }
            if alive(pid) {
                bail!("old daemon {pid} did not exit");
            }
        }
        // Launch through the PATH symlink when it points at this build, so
        // the paths the daemon embeds in hooks/tmux bindings are the
        // stable ones.
        let mut launch = bin.clone();
        if let Some(linked) = which("rlord") {
            if linked
                .canonicalize()
                .ok()
                .is_some_and(|l| Some(l) == bin.canonicalize().ok())
            {
                launch = linked;
            }
        }
        let log = std::env::var_os("RLORD_LOG")
            .filter(|v| !v.is_empty())
            .map_or(default_log, PathBuf::from);
        if let Some(dir) = log.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let out = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .with_context(|| format!("opening {}", log.display()))?;
        // Not waited for: it outlives xtask. Without what cargo and rustup
        // set for xtask: the daemon passes its environment on to the tmux
        // server and every agent session.
        let mut daemon = Command::new("nohup");
        for (k, v) in std::env::vars_os() {
            let k = k.to_string_lossy().into_owned();
            match daemon_env(&k, &v.to_string_lossy(), &target) {
                EnvAction::Keep => {}
                EnvAction::Remove => {
                    daemon.env_remove(&k);
                }
                EnvAction::Set(v) => {
                    daemon.env(&k, v);
                }
            }
        }
        daemon
            .arg(&launch)
            .arg("daemon")
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out)
            .spawn()
            .context("couldn't start the daemon")?;
        log
    };

    let Some(new) = wait_new(&pidfile, old)? else {
        eprintln!("daemon failed to start (see {})", log.display());
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        eprintln!("{}", crate::smoke::tail(&text, 3));
        bail!("daemon failed to start");
    };
    cmd::run(Command::new(&bin).arg("ping").stdout(Stdio::null()))?;
    println!("daemon restarted (pid {new}, log: {})", log.display());
    Ok(())
}

/// What to do with one of xtask's environment variables for the daemon.
#[derive(Debug, PartialEq, Eq)]
pub enum EnvAction {
    Keep,
    Remove,
    Set(String),
}

/// Variables cargo and rustup set for `cargo xtask` itself (the user's own
/// CARGO_HOME, RUSTUP_HOME and CARGO_TARGET_DIR are left alone).
fn cargo_injected(name: &str) -> bool {
    matches!(
        name,
        "CARGO"
            | "CARGO_CRATE_NAME"
            | "CARGO_BIN_NAME"
            | "CARGO_PRIMARY_PACKAGE"
            | "RUSTUP_TOOLCHAIN"
            | "RUSTUP_TOOLCHAIN_SOURCE"
    ) || name.starts_with("CARGO_MANIFEST_")
        || name.starts_with("CARGO_PKG_")
}

/// The library search paths cargo extends for the program it runs.
const DYLIB_VARS: [&str; 3] = [
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
];

/// The daemon's value for a variable xtask has: cargo's and rustup's own
/// removed; from the library paths, the entries cargo added (the build's
/// target dir, a rustup toolchain), keeping any the user set.
pub fn daemon_env(name: &str, value: &str, target_dir: &Path) -> EnvAction {
    if cargo_injected(name) {
        return EnvAction::Remove;
    }
    if !DYLIB_VARS.contains(&name) {
        return EnvAction::Keep;
    }
    let ours = |p: &Path| {
        p.starts_with(target_dir) || p.components().any(|c| c.as_os_str() == "toolchains")
    };
    let kept: Vec<PathBuf> = std::env::split_paths(value)
        .filter(|p| !p.as_os_str().is_empty() && !ours(p))
        .collect();
    if kept.is_empty() {
        return EnvAction::Remove;
    }
    match std::env::join_paths(&kept) {
        Ok(joined) if joined.to_string_lossy() == value => EnvAction::Keep,
        Ok(joined) => EnvAction::Set(joined.to_string_lossy().into_owned()),
        Err(_) => EnvAction::Keep,
    }
}

fn systemd_loaded() -> Result<bool> {
    let out = Command::new("systemctl")
        .args(["--user", "show", SYSTEMD_UNIT, "-p", "LoadState", "--value"])
        .stderr(Stdio::null())
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim() == "loaded")
}

/// Wait (up to 5s) for the pidfile to name a live daemon other than `old`.
fn wait_new(pidfile: &Path, old: Option<i32>) -> Result<Option<i32>> {
    for _ in 0..50 {
        if let Some(new) = read_pid(pidfile) {
            if Some(new) != old && alive(new) {
                return Ok(Some(new));
            }
        }
        cmd::sleep(Duration::from_millis(100))?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn finds_the_runtime_dir() {
        let home = Path::new("/home/u");
        assert_eq!(
            runtime_dir(&env_of(&[("XDG_RUNTIME_DIR", "/run/user/1")]), home),
            Path::new("/run/user/1/robot-overlord")
        );
        assert_eq!(
            runtime_dir(&env_of(&[("XDG_DATA_HOME", "/data")]), home),
            Path::new("/data/robot-overlord/run")
        );
        // Empty counts as unset.
        assert_eq!(
            runtime_dir(
                &env_of(&[("XDG_RUNTIME_DIR", ""), ("XDG_DATA_HOME", "")]),
                home
            ),
            Path::new("/home/u/.local/share/robot-overlord/run")
        );
    }

    #[test]
    fn finds_the_log() {
        let home = Path::new("/home/u");
        let none = env_of(&[]);
        assert_eq!(
            default_log(&none, home, true),
            Path::new("/home/u/Library/Logs/rlordd.log")
        );
        assert_eq!(
            default_log(&none, home, false),
            Path::new("/home/u/.local/state/robot-overlord/rlordd.log")
        );
        assert_eq!(
            default_log(&env_of(&[("XDG_STATE_HOME", "/s")]), home, false),
            Path::new("/s/robot-overlord/rlordd.log")
        );
        assert_eq!(
            default_log(&env_of(&[("XDG_DATA_HOME", "/d")]), home, true),
            Path::new("/d/robot-overlord/rlordd.log")
        );
        assert_eq!(
            default_log(
                &env_of(&[("XDG_DATA_HOME", "/home/u/.local/share")]),
                home,
                true
            ),
            Path::new("/home/u/Library/Logs/rlordd.log")
        );
    }

    #[test]
    fn strips_what_cargo_and_rustup_set() {
        let t = Path::new("/src/target");
        for name in [
            "CARGO",
            "CARGO_MANIFEST_DIR",
            "CARGO_MANIFEST_PATH",
            "CARGO_PKG_NAME",
            "CARGO_PKG_VERSION",
            "CARGO_CRATE_NAME",
            "CARGO_BIN_NAME",
            "CARGO_PRIMARY_PACKAGE",
            "RUSTUP_TOOLCHAIN",
            "RUSTUP_TOOLCHAIN_SOURCE",
        ] {
            assert_eq!(daemon_env(name, "x", t), EnvAction::Remove, "{name}");
        }
        for name in [
            "CARGO_HOME",
            "RUSTUP_HOME",
            "CARGO_TARGET_DIR",
            "PATH",
            "HOME",
        ] {
            assert_eq!(daemon_env(name, "/x", t), EnvAction::Keep, "{name}");
        }
    }

    #[test]
    fn strips_cargos_library_paths_only() {
        let t = Path::new("/src/target");
        let tc = "/u/.rustup/toolchains/1.100.0-aarch64-apple-darwin/lib";
        // Only what cargo added: gone.
        assert_eq!(
            daemon_env(
                "DYLD_FALLBACK_LIBRARY_PATH",
                &format!("/src/target/debug/deps:/src/target/debug:{tc}"),
                t
            ),
            EnvAction::Remove
        );
        // The user's own entries stay, in order.
        assert_eq!(
            daemon_env(
                "LD_LIBRARY_PATH",
                &format!("/src/target/debug/deps:{tc}:/opt/lib:/usr/local/lib"),
                t
            ),
            EnvAction::Set("/opt/lib:/usr/local/lib".into())
        );
        assert_eq!(
            daemon_env("LD_LIBRARY_PATH", "/opt/lib", t),
            EnvAction::Keep
        );
    }

    #[test]
    fn reads_pids() {
        assert_eq!(parse_pid("1234\n"), Some(1234));
        assert_eq!(parse_pid(""), None);
        assert_eq!(parse_pid("0"), None);
        assert_eq!(parse_pid("-1"), None);
        assert_eq!(parse_pid("12ab"), None);
    }
}
