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
pub fn data_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(d) = TEST_DATA.with(|d| d.borrow().clone()) {
        return d.join("robot-overlord");
    }
    env_dir("XDG_DATA_HOME")
        .or_else(|| env_dir("HOME").map(|h| h.join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("robot-overlord")
}

/// Runtime root for the daemon socket: `$XDG_RUNTIME_DIR/robot-overlord`,
/// falling back to the data dir (which at least has correct ownership).
/// `cargo xtask dev-daemon` mirrors this to find the pid file.
pub fn runtime_dir() -> PathBuf {
    env_dir("XDG_RUNTIME_DIR")
        .map(|d| d.join("robot-overlord"))
        .unwrap_or_else(|| data_dir().join("run"))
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
    env_dir("XDG_CONFIG_HOME")
        .or_else(|| env_dir("HOME").map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("robot-overlord")
        .join("config.toml")
}
