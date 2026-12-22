use std::path::PathBuf;

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
thread_local! {
    /// A test's own data root, for this thread only (`with_test_data_dir`).
    static TEST_DATA: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` with `data_dir` (on this thread) under `dir`: a test's own
/// files without changing the environment other tests read.
#[cfg(test)]
pub fn with_test_data_dir<T>(dir: &std::path::Path, f: impl FnOnce() -> T) -> T {
    TEST_DATA.with(|d| *d.borrow_mut() = Some(dir.to_path_buf()));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_DATA.with(|d| *d.borrow_mut() = None);
        }
    }
    let _reset = Reset;
    f()
}

/// Persistent data root: `$XDG_DATA_HOME/robot-overlord` or `~/.local/share/robot-overlord`.
/// In a cargo test binary (`tmux::in_test_binary`), never that: a scratch
/// root of the test process's own (`test_root`), whatever the environment
/// says, so no test reads or writes the user's rlord data or reaches its
/// daemon.
pub fn data_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(d) = TEST_DATA.with(|d| d.borrow().clone()) {
        return d.join("robot-overlord");
    }
    if crate::tmux::in_test_binary() {
        return test_root().join("data/robot-overlord");
    }
    real_data_dir()
}

/// The data root the environment names (what an installed rlord uses).
fn real_data_dir() -> PathBuf {
    env_dir("XDG_DATA_HOME")
        .or_else(|| env_dir("HOME").map(|h| h.join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("robot-overlord")
}

thread_local! {
    /// A test's own scratch root, for this thread only (`with_test_root`).
    static TEST_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// A test binary's own scratch root: the one `with_test_root` set on this
/// thread, else `<temp>/rlord-test-<pid>`. In a test binary, rlord's data
/// and runtime folders and every agent's folder (Claude's config dir,
/// Codex's home, OpenCode's XDG dirs) resolve under it, whatever the
/// environment says.
pub fn test_root() -> PathBuf {
    TEST_ROOT
        .with(|r| r.borrow().clone())
        .unwrap_or_else(|| std::env::temp_dir().join(format!("rlord-test-{}", std::process::id())))
}

/// Run `f` with `test_root` (on this thread) at `dir`: a test that needs
/// agents' folders of its own (in a test binary only; elsewhere it has no
/// effect on where anything resolves).
pub fn with_test_root<T>(dir: &std::path::Path, f: impl FnOnce() -> T) -> T {
    TEST_ROOT.with(|r| *r.borrow_mut() = Some(dir.to_path_buf()));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_ROOT.with(|r| *r.borrow_mut() = None);
        }
    }
    let _reset = Reset;
    f()
}

/// Runtime root for the daemon socket: `$XDG_RUNTIME_DIR/robot-overlord`,
/// falling back to the data dir (which at least has correct ownership).
/// `cargo xtask dev-daemon` mirrors this to find the pid file. In a test
/// binary: under its scratch data root (`data_dir`).
pub fn runtime_dir() -> PathBuf {
    if crate::tmux::in_test_binary() {
        return data_dir().join("run");
    }
    env_dir("XDG_RUNTIME_DIR")
        .map(|d| d.join("robot-overlord"))
        .unwrap_or_else(|| data_dir().join("run"))
}

/// Whether `p` is in the user's own rlord data or runtime folder (what
/// the environment names, or the defaults): where a test must never go
/// (`rlord_daemon::client_call` refuses such a socket in a test binary).
pub fn is_real_path(p: &std::path::Path) -> bool {
    let mut roots = vec![real_data_dir()];
    if let Some(h) = env_dir("HOME") {
        roots.push(h.join(".local/share/robot-overlord"));
    }
    if let Some(r) = env_dir("XDG_RUNTIME_DIR") {
        roots.push(r.join("robot-overlord"));
    }
    roots.iter().any(|r| p.starts_with(r))
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("daemon.sock")
}

pub fn pid_path() -> PathBuf {
    runtime_dir().join("daemon.pid")
}

pub fn db_path() -> PathBuf {
    data_dir().join("state.db")
}

/// User config: `$XDG_CONFIG_HOME/robot-overlord/config.toml` or `~/.config/...`.
pub fn config_path() -> PathBuf {
    // A test binary never reads the user's config: its own scratch root.
    if crate::tmux::in_test_binary() {
        return test_root().join("config/robot-overlord/config.toml");
    }
    env_dir("XDG_CONFIG_HOME")
        .or_else(|| env_dir("HOME").map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("robot-overlord")
        .join("config.toml")
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    /// Every agent's folder in a test binary is under its scratch root,
    /// whatever the environment says; a test can set its own.
    #[test]
    fn a_test_never_resolves_an_agents_own_folder() {
        let root = test_root();
        for p in [
            crate::agents::claude::config_dir(),
            crate::agents::codex::home(),
            crate::agents::opencode::db_path(),
        ] {
            assert!(p.starts_with(&root), "{}", p.display());
        }
        let dir = std::path::Path::new("/nonexistent/rlord-own-root");
        with_test_root(dir, || {
            assert!(crate::agents::claude::config_dir().starts_with(dir));
        });
        assert!(crate::agents::claude::config_dir().starts_with(&root));
    }

    /// A test binary's socket and data are its own scratch ones, never
    /// the user's rlord's (whatever XDG_DATA_HOME or HOME say).
    #[test]
    fn a_test_never_resolves_the_users_rlord() {
        assert!(crate::tmux::in_test_binary());
        for p in [data_dir(), runtime_dir(), socket_path(), db_path()] {
            assert!(!is_real_path(&p), "{} is the user's", p.display());
            assert!(p.starts_with(test_root()), "{}", p.display());
        }
        assert!(config_path().starts_with(test_root()));
        if let Some(h) = env_dir("HOME") {
            assert!(is_real_path(
                &h.join(".local/share/robot-overlord/run/daemon.sock")
            ));
        }
    }
}
