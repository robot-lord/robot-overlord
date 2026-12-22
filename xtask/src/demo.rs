//! A throwaway demo rlord (`scripts/demo/demo.sh --web`) for the tasks
//! that test against one: `app test-term` (the real Claude Code on the
//! fake model) and `web e2e` (stand-in agents, the desktop page in a
//! browser). Its own data, config and tmux socket (`<prefix>-<pid>`), and
//! the web plugin on a free port of its own; never `tmux -L rlord` or the
//! default server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::cmd::run;

/// The demo rlord, stopped (and its folder removed) when dropped.
pub struct Demo {
    root: PathBuf,
    pub dir: PathBuf,
    /// Its tmux socket's name (`tmux -L <socket>`).
    pub socket: String,
    /// `<prefix>_KEEP=1` in the environment leaves it running.
    keep_var: String,
}

impl Demo {
    /// `demo.sh --web [flags…] /tmp/<prefix>-<pid>` with `env` added, then
    /// a free `[web] port`. A short folder: the daemon's unix socket lives
    /// under it.
    pub fn start(root: &Path, prefix: &str, flags: &[&str], env: &[(&str, &str)]) -> Result<Demo> {
        let id = std::process::id();
        let dir = PathBuf::from(format!("/tmp/{prefix}-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        let socket = format!("{prefix}-{id}");
        let keep_var = format!("{}_KEEP", prefix.to_ascii_uppercase().replace('-', "_"));
        let d = Demo {
            root: root.to_path_buf(),
            dir: dir.clone(),
            socket: socket.clone(),
            keep_var,
        };
        let mut c = Command::new(root.join("scripts/demo/demo.sh"));
        c.arg("--web")
            .args(flags)
            .arg(&dir)
            .env("RLORD_DEMO_SOCKET", &socket);
        for (k, v) in env {
            c.env(k, v);
        }
        run(&mut c)?;
        // The plugin on a free port of its own (another demo or a real
        // install may have the default one).
        let cfg = d.config_path();
        let mut text = std::fs::read_to_string(&cfg)?;
        text.push_str(&format!("\n[web]\nport = {}\n", free_port()?));
        // An older checkout's demo (`ui-shots --base`) has no code folder of
        // its own: give it the demo's, so its repo finder doesn't scan this
        // machine's home into the new-session form.
        let scratch_code_dir = !text.contains("code_dir");
        if scratch_code_dir {
            let src = dir.join("src");
            text.push_str(&format!(
                "\n[session]\ncode_dir = {:?}\n",
                src.display().to_string()
            ));
        }
        std::fs::write(&cfg, text)?;
        if scratch_code_dir {
            d.rpc("config.reload")?;
        }
        Ok(d)
    }

    /// One call to its daemon (JSON lines on its socket), no parameters.
    pub fn rpc(&self, method: &str) -> Result<serde_json::Value> {
        self.rpc_with(method, serde_json::json!({}))
    }

    /// `rpc`, with `params`.
    pub fn rpc_with(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        use std::io::{BufRead, BufReader, Write};
        let mut s = std::os::unix::net::UnixStream::connect(self.daemon_socket())
            .with_context(|| format!("connecting to the demo daemon for {method}"))?;
        s.set_read_timeout(Some(Duration::from_secs(10)))?;
        writeln!(
            s,
            "{}",
            serde_json::json!({"id": 1, "method": method, "params": params})
        )?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        let v: serde_json::Value = serde_json::from_str(&line)
            .with_context(|| format!("{method}: the daemon answered {line:?}"))?;
        if !v["error"].is_null() {
            anyhow::bail!("{method}: {}", v["error"]);
        }
        Ok(v["result"].clone())
    }

    /// Its `config.toml`.
    pub fn config_path(&self) -> PathBuf {
        self.dir.join("config/robot-overlord/config.toml")
    }

    /// Its daemon's socket.
    pub fn daemon_socket(&self) -> PathBuf {
        self.dir.join("run/robot-overlord/daemon.sock")
    }

    /// The demo's environment (`env.sh`'s exports).
    pub fn env(&self) -> Result<BTreeMap<String, String>> {
        let text = std::fs::read_to_string(self.dir.join("env.sh"))?;
        Ok(parse_env(&text, &std::env::var("PATH").unwrap_or_default()))
    }

    /// The demo's `rlord`, in its environment.
    pub fn rlord(&self, args: &[&str]) -> Result<Command> {
        let mut c = Command::new(self.dir.join("bin/rlord"));
        c.args(args).envs(self.env()?);
        Ok(c)
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        // (<PREFIX>_KEEP=1: leave it running, to look at after a failure.)
        if std::env::var(&self.keep_var).as_deref() == Ok("1") {
            eprintln!(
                "kept the demo: scripts/demo/demo.sh --stop {}",
                self.dir.display()
            );
            return;
        }
        let _ = Command::new(self.root.join("scripts/demo/demo.sh"))
            .arg("--stop")
            .arg(&self.dir)
            .status();
        // (An agent's processes may write its home once more on the way
        // out: remove again after a moment.)
        for _ in 0..3 {
            let _ = std::fs::remove_dir_all(&self.dir);
            std::thread::sleep(Duration::from_millis(500));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `export A=1 B=2` lines as a map (`$PATH` as given).
pub fn parse_env(text: &str, path: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("export ") else {
            continue;
        };
        for kv in rest.split_whitespace() {
            if let Some((k, v)) = kv.split_once('=') {
                m.insert(k.to_string(), v.replace("$PATH", path));
            }
        }
    }
    m
}

pub fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).context("finding a free port")?;
    Ok(l.local_addr()?.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demos_env_is_read() {
        let text = "export XDG_DATA_HOME=/tmp/d/data XDG_CONFIG_HOME=/tmp/d/config\n\
                    # a comment\nexport PATH=/tmp/d/bin:$PATH\n";
        let m = parse_env(text, "/usr/bin");
        assert_eq!(m["XDG_DATA_HOME"], "/tmp/d/data");
        assert_eq!(m["PATH"], "/tmp/d/bin:/usr/bin");
        assert_eq!(m.len(), 3);
    }
}
