//! A host for the phone app's runs (`cargo xtask app dev`, `app test-e2e`,
//! `app test-ios`): an in-memory daemon with a few fixture sessions, the
//! real `rlord-web` it supervises (`RLORD_WEB_BIN`), and the real relay in
//! process on 127.0.0.1 (plain `ws`, which the address rules allow only on
//! loopback). No tmux session is started (tmux is pointed at a scratch
//! socket), no agent runs, nothing leaves loopback.
//!
//! It prints one JSON line per event on stdout and takes one command per
//! line on stdin, or as a file `<dir>/control/<name>.cmd` (the simulator's
//! test runner writes those; the stack answers `<name>.done`):
//!
//! - `pair`: a new pairing code (`{"event":"qr","qr":"RLORD1:…"}`);
//!   `pair-for SECS` pairs a device that expires SECS seconds after it
//!   is confirmed (`relay.pair {lifetime}`);
//! - `restart-relay`: stop the relay and start it on the same port with the
//!   same key (a new `boot`, an empty queue);
//! - `stop-plugin`, `start-plugin`: stop or start `rlord-web`;
//! - `status`: `relay.status`;
//! - `web-url`: the local page's URL, with its token (to look at the
//!   desktop page beside the phone's);
//! - `hold-overlord`: a page (`page:stack`) takes the fake overlord's pane,
//!   so a device showing it is a viewer (the app's screenshots);
//! - `hold-pairing`: `--auto-confirm` waits, so a pairing stays on its six
//!   digits (the app's screenshots); `confirm` confirms it and lets
//!   `--auto-confirm` go on;
//! - `notice TEXT`: a notice (a toast) on the most recently used phone;
//! - `rpc METHOD JSON`: one user command, as the CLI sends it (the app's
//!   screenshots archive and unarchive a row with it);
//! - `quit` (or the end of stdin).
//!
//! With `--auto-confirm` a pending pairing is confirmed as soon as it
//! shows (`{"event":"confirmed","name","code"}`). A command from a file is
//! answered in its `.done` file with the event it said (`status`'s
//! `relay.status` among them).
//!
//! **A fake overlord.** When tmux is installed, the overlord is this same
//! program in a pane of the scratch tmux server (`remote_stack
//! fake-overlord`): a device's pane (and `overlord.new_session`) types into
//! it as into a real one, and it answers each line in a Claude Code
//! transcript that `session.messages`
//! reads (all but "this one gets lost", which clears its screen instead:
//! the compose card's "not sure it arrived"). Should rlord ever start an agent here (a restart), `claude`,
//! `codex` and `opencode` on this stack's PATH are this program too, and
//! the login shell is never asked: no real agent can run.
//!
//! Usage: `RLORD_WEB_BIN=… remote_stack --dir DIR [--sessions N] [--auto-confirm]`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use rlord_core::config::Config;
use rlord_core::db::{Db, NewSession};
use rlord_core::paths;
use rlord_core::tmux;
use rlord_core::types::{now_ms, Status};
use rlord_daemon::Daemon;

struct Args {
    dir: PathBuf,
    sessions: usize,
    auto_confirm: bool,
}

fn args() -> Result<Args> {
    let mut a = Args {
        dir: PathBuf::new(),
        sessions: 8,
        auto_confirm: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(s) = it.next() {
        match s.as_str() {
            "--dir" => a.dir = it.next().context("--dir DIR")?.into(),
            "--sessions" => a.sessions = it.next().context("--sessions N")?.parse()?,
            "--auto-confirm" => a.auto_confirm = true,
            other => bail!("unknown argument {other}"),
        }
    }
    if a.dir.as_os_str().is_empty() {
        bail!("usage: remote_stack --dir DIR [--sessions N] [--auto-confirm]");
    }
    if std::env::var_os("RLORD_WEB_BIN").is_none() {
        bail!("RLORD_WEB_BIN must name the rlord-web binary");
    }
    Ok(a)
}

fn say(v: Value) -> Value {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
    v
}

/// One user command over the daemon's socket, as the CLI sends it.
fn rpc(method: &str, params: Value) -> Result<Value> {
    let mut s = std::os::unix::net::UnixStream::connect(paths::socket_path())?;
    s.set_read_timeout(Some(Duration::from_secs(30)))?;
    let line = json!({"id": 1, "method": method, "params": params}).to_string() + "\n";
    s.write_all(line.as_bytes())?;
    let mut answer = String::new();
    BufReader::new(s).read_line(&mut answer)?;
    let v: Value = serde_json::from_str(&answer)?;
    match v.get("error") {
        Some(e) => bail!("{method}: {}", e["message"].as_str().unwrap_or("?")),
        None => Ok(v["result"].clone()),
    }
}

/// rlord's folders under `dir` (the daemon's socket in a short temporary
/// folder: a Unix socket's path is limited), tmux on a scratch socket,
/// `[web] port = 0`.
fn environment(dir: &Path) -> Result<tempfile::TempDir> {
    std::fs::create_dir_all(dir)?;
    let run = tempfile::Builder::new().prefix("rls").tempdir()?;
    // Safety: set before any thread starts.
    std::env::set_var("XDG_DATA_HOME", dir.join("data"));
    std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
    std::env::set_var("XDG_RUNTIME_DIR", run.path());
    std::env::set_var(
        "RLORD_TMUX_SOCKET",
        format!("rlord-app-stack-{}", std::process::id()),
    );
    std::env::set_var("RLORD_NO_LOGIN_SHELL", "1");
    // The agents' names are the fake overlord (never a real agent).
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin)?;
    let me = std::env::current_exe()?;
    for agent in AGENTS {
        let link = bin.join(agent);
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&me, &link)?;
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![bin];
    dirs.extend(std::env::split_paths(&path));
    std::env::set_var("PATH", std::env::join_paths(dirs)?);
    std::env::set_var(TRANSCRIPT_VAR, dir.join("overlord").join(TRANSCRIPT));
    let cfg = paths::config_path();
    std::fs::create_dir_all(cfg.parent().context("config folder")?)?;
    std::fs::write(&cfg, "[web]\nport = 0\n")?;
    Ok(run)
}

/// How one fixture row looks (the list's screenshots need variety).
struct Look {
    /// Appended to `fixture session {i}` (a long one tests truncation).
    suffix: &'static str,
    agent: &'static str,
    status: Status,
    /// Minutes since its last message.
    ago_min: i64,
    description: &'static str,
    tags: &'static [&'static str],
    branch: Option<&'static str>,
    notes: &'static str,
    pinned: bool,
}

const LOOKS: [Look; 8] = [
    // A stopped session with a conversation, notes, a branch and a pin:
    // the Transcript (with Resume) and Details screenshots.
    Look {
        suffix: "",
        agent: "claude",
        status: Status::Stopped,
        ago_min: 95,
        description: "Phone app polish: tokens, buttons, list rows",
        tags: &["web", "phone"],
        branch: Some("feat/phone-polish"),
        notes: "Round 1 is CSS only.\nKeep the dock's heights; check light and dark.",
        pinned: true,
    },
    Look {
        suffix: "",
        agent: "codex",
        status: Status::Working,
        ago_min: 2,
        description: "Speed up the transcript reader",
        tags: &["web"],
        branch: None,
        notes: "",
        pinned: false,
    },
    Look {
        suffix: "",
        agent: "claude",
        status: Status::WaitingInput,
        ago_min: 25,
        description: "Release checklist for 1.4",
        tags: &["release", "ci", "infra"],
        branch: None,
        notes: "",
        pinned: false,
    },
    Look {
        suffix: "",
        agent: "opencode",
        status: Status::Idle,
        ago_min: 3 * 60,
        description: "",
        tags: &[],
        branch: None,
        notes: "",
        pinned: false,
    },
    Look {
        suffix: "",
        agent: "claude",
        status: Status::Error,
        ago_min: 26 * 60,
        description: "Relay reconnect after sleep",
        tags: &["infra"],
        branch: None,
        notes: "",
        pinned: false,
    },
    Look {
        suffix: ": migrate the relay's token store to the new key format and backfill",
        agent: "codex",
        status: Status::Idle,
        ago_min: 3 * 24 * 60,
        description: "Move every stored token to the new key format, keep the old ones readable \
                      until the next release, and backfill the devices paired before the change",
        tags: &["infra"],
        branch: None,
        notes: "",
        pinned: false,
    },
    Look {
        suffix: "",
        agent: "claude",
        status: Status::Stopped,
        ago_min: 6 * 24 * 60,
        description: "",
        tags: &[],
        branch: None,
        notes: "",
        pinned: false,
    },
    Look {
        suffix: "",
        agent: "claude",
        status: Status::Stopped,
        ago_min: 20 * 24 * 60,
        description: "Old spike: a TUI theme picker",
        tags: &["tui"],
        branch: None,
        notes: "",
        pinned: false,
    },
];

/// Fixture rows: ids `fixture-{i}` and names starting `fixture session
/// {i}` (tests look for them), none running. The first eight vary (see
/// `LOOKS`): statuses, ages, tags, a description, a branch, notes, a pin.
/// The in-memory daemon runs no background pass, so a status holds
/// without a pane. `fixture-0` has a short transcript under `dir`.
fn fixtures(db: &Db, dir: &Path, n: usize) -> Result<()> {
    let now = now_ms();
    for i in 0..n {
        let id = format!("fixture-{i}");
        let look = LOOKS.get(i);
        let name = format!("fixture session {i}{}", look.map_or("", |l| l.suffix));
        let ago = look.map_or(30 * 24 * 60, |l| l.ago_min) * 60_000;
        let live = look.is_some_and(|l| l.status != Status::Stopped);
        let tmux = format!("rlord-fixture-{i}");
        db.insert_session(&NewSession {
            id: &id,
            name: &name,
            agent: look.map_or("claude", |l| l.agent),
            agent_session: Some(&id),
            project_path: "/tmp",
            // (A name only: no such tmux session runs.)
            tmux_session: live.then_some(tmux.as_str()),
            launch_spec: "{}",
            created_at: now - ago - 2 * 24 * 3_600_000,
            repo_path: None,
            workspace_path: None,
            branch: look.and_then(|l| l.branch),
            role: "",
        })?;
        let Some(l) = look else { continue };
        db.set_status(&id, l.status, now - ago)?;
        db.touch_last_user_msg(&id, now - ago - 60_000)?;
        db.touch_last_agent_msg(&id, now - ago)?;
        if !l.description.is_empty() {
            db.set_description(&id, l.description)?;
        }
        for t in l.tags {
            db.add_tag(&id, t)?;
        }
        if !l.notes.is_empty() {
            db.set_notes(&id, l.notes)?;
        }
        if l.pinned {
            db.set_pinned(&id, true)?;
        }
    }
    // A favourite group.
    db.set_group_order(&["web".to_string()])?;
    if n > 0 {
        let t = dir.join("fixture-0.jsonl");
        let at = |min: i64| now - LOOKS[0].ago_min * 60_000 - min * 60_000;
        // A day earlier first (the day separator), then a run with a
        // tool line (its output).
        let lines = [
            transcript_line_at(
                "user",
                json!("Look at the phone app's screens tomorrow."),
                at(26 * 60),
            ),
            transcript_line_at(
                "assistant",
                json!([{"type": "text", "text": "Noted: the phone app's screens, tomorrow."}]),
                at(26 * 60 - 1),
            ),
            transcript_line_at(
                "user",
                json!("Make the phone app's buttons look like iOS ones."),
                at(12),
            ),
            transcript_line_at(
                "assistant",
                json!([
                    {"type": "text", "text": "Looking at the phone's stylesheet first."},
                    {"type": "tool_use", "name": "Bash", "input": {"command": "rg -n 'button' crates/web/ui/src/phone.css"}}
                ]),
                at(11),
            ),
            transcript_line_at(
                "user",
                json!([{"type": "tool_result", "content": "80:.phone button,\n81:.phone select,\n105:.phone .modal-back {"}]),
                at(11),
            ),
            transcript_line_at(
                "assistant",
                json!([{"type": "text", "text": "Buttons are now borderless with a soft fill; the main action of each screen is filled violet, and destructive ones are red text."}]),
                at(4),
            ),
            transcript_line_at("user", json!("Thanks. Leave the dock as it is."), at(2)),
            transcript_line_at(
                "assistant",
                json!([{"type": "text", "text": "Done: the dock keeps its sizes and only takes the new colours."}]),
                at(0),
            ),
        ];
        std::fs::write(&t, lines.join("\n") + "\n")?;
        db.upsert_transcript_source("fixture-0", &t.to_string_lossy())?;
    }
    Ok(())
}

struct Relay {
    running: Option<rlord_relay::Running>,
    dir: PathBuf,
    listen: std::net::SocketAddr,
}

impl Relay {
    async fn start(dir: &Path, listen: std::net::SocketAddr) -> Result<Relay> {
        let mut cfg = rlord_relay::Config::new(dir);
        cfg.listen = listen;
        let running = rlord_relay::start(cfg).await?;
        let listen = running.addr();
        Ok(Relay {
            running: Some(running),
            dir: dir.to_path_buf(),
            listen,
        })
    }

    fn get(&self) -> &rlord_relay::Running {
        self.running.as_ref().expect("the relay runs")
    }

    async fn restart(&mut self) -> Result<()> {
        if let Some(r) = self.running.take() {
            r.shutdown().await;
        }
        let mut cfg = rlord_relay::Config::new(&self.dir);
        cfg.listen = self.listen;
        self.running = Some(rlord_relay::start(cfg).await?);
        Ok(())
    }
}

/// One command: the event it said (None: quit).
async fn command(line: &str, daemon: &Arc<Daemon>, relay: &mut Relay) -> Result<Option<Value>> {
    if let Some(rest) = line.trim().strip_prefix("rpc ") {
        let (method, params) = rest.split_once(' ').unwrap_or((rest, "{}"));
        let method = method.to_string();
        let params: Value = serde_json::from_str(params).context("rpc METHOD JSON")?;
        let result = tokio::task::spawn_blocking(move || rpc(&method, params)).await??;
        return Ok(Some(say(json!({"event": "rpc", "result": result}))));
    }
    if let Some(text) = line.trim().strip_prefix("notice ") {
        let d = daemon.clone();
        let text = text.to_string();
        let sent =
            tokio::task::spawn_blocking(move || rlord_daemon::ui::test_notice(&d, &text)).await?;
        return Ok(Some(say(json!({"event": "notice", "sent": sent}))));
    }
    let lifetime = match line.trim().strip_prefix("pair-for ") {
        Some(n) => Some(n.trim().parse::<u64>().context("pair-for SECS")?),
        None => None,
    };
    Ok(Some(match line.trim() {
        "" => json!({}),
        l if l == "pair" || lifetime.is_some() => {
            let p = tokio::task::spawn_blocking(move || {
                rpc("relay.pair", json!({"lifetime": lifetime}))
            })
            .await??;
            // The code works once the plugin is linked to the relay (its
            // rendezvous is open there): only then is it handed out.
            connected().await?;
            say(json!({"event": "qr", "qr": p["qr"]}))
        }
        "restart-relay" => {
            relay.restart().await?;
            say(json!({"event": "relay", "boot": relay.get().boot()}))
        }
        "stop-plugin" => {
            let d = daemon.clone();
            tokio::task::spawn_blocking(move || d.web().stop()).await?;
            say(json!({"event": "plugin", "running": false}))
        }
        "start-plugin" => {
            let d = daemon.clone();
            tokio::task::spawn_blocking(move || d.web().start(false)).await??;
            say(json!({"event": "plugin", "running": true}))
        }
        "status" => {
            let s = tokio::task::spawn_blocking(|| rpc("relay.status", json!({}))).await??;
            say(json!({"event": "status", "status": s}))
        }
        "web-url" => {
            let s = tokio::task::spawn_blocking(|| rpc("web.status", json!({}))).await??;
            let port = s["port"].as_u64().context("the plugin reported no port")?;
            let url = rlord_core::plugin::page_url(port)?;
            say(json!({"event": "web-url", "url": url}))
        }
        "hold-overlord" => {
            let d = daemon.clone();
            let held = tokio::task::spawn_blocking(move || {
                rlord_daemon::control::test_take(
                    &d,
                    OVERLORD_ID,
                    OVERLORD_TMUX,
                    "page:stack",
                    80,
                    24,
                )
            })
            .await?;
            say(json!({"event": "held", "held": held}))
        }
        "hold-pairing" => {
            HOLD_PAIRING.store(true, Ordering::SeqCst);
            say(json!({"event": "holding"}))
        }
        "confirm" => {
            let s = tokio::task::spawn_blocking(|| rpc("relay.status", json!({}))).await??;
            let pending = s["pending"].clone();
            let code = json!({"code": pending["code"]});
            tokio::task::spawn_blocking(move || rpc("relay.confirm", code)).await??;
            HOLD_PAIRING.store(false, Ordering::SeqCst);
            say(json!({"event": "confirmed", "name": pending["name"], "code": pending["code"]}))
        }
        "quit" => return Ok(None),
        other => say(json!({"event": "error", "message": format!("unknown command {other}")})),
    }))
}

/// Waits (at most 30 s) until the plugin is linked to the relay.
async fn connected() -> Result<()> {
    let until = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let s = tokio::task::spawn_blocking(|| rpc("relay.status", json!({}))).await??;
        if s["connected"] == true {
            return Ok(());
        }
        if tokio::time::Instant::now() > until {
            bail!("the plugin never linked to the relay: {s}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// While set, `auto_confirm` leaves a pending pairing alone (`hold-pairing`).
static HOLD_PAIRING: AtomicBool = AtomicBool::new(false);

/// Confirms a pending pairing as soon as it shows (unless held).
async fn auto_confirm() {
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if HOLD_PAIRING.load(Ordering::SeqCst) {
            continue;
        }
        let Ok(Ok(s)) = tokio::task::spawn_blocking(|| rpc("relay.status", json!({}))).await else {
            continue;
        };
        if s["pending"].is_object() {
            let pending = s["pending"].clone();
            let code = json!({"code": pending["code"]});
            if let Ok(Ok(_)) = tokio::task::spawn_blocking(move || rpc("relay.confirm", code)).await
            {
                say(
                    json!({"event": "confirmed", "name": pending["name"], "code": pending["code"]}),
                );
            }
        }
    }
}

/// Commands from stdin and from `<dir>/control/*.cmd`, one channel.
fn commands(control: PathBuf) -> tokio::sync::mpsc::Receiver<(String, Option<PathBuf>)> {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    let stdin_tx = tx.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if stdin_tx.blocking_send((line, None)).is_err() {
                return;
            }
        }
        let _ = stdin_tx.blocking_send(("quit".into(), None));
    });
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(100));
        let Ok(entries) = std::fs::read_dir(&control) else {
            continue;
        };
        let mut cmds: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "cmd"))
            .collect();
        cmds.sort();
        for p in cmds {
            let line = std::fs::read_to_string(&p).unwrap_or_default();
            let _ = std::fs::remove_file(&p);
            if tx
                .blocking_send((line, Some(p.with_extension("done"))))
                .is_err()
            {
                return;
            }
        }
    });
    rx
}

fn main() -> Result<()> {
    // The fake overlord: by name (an agent's, on this stack's PATH) or
    // by its own command.
    let argv0 = std::env::args().next().unwrap_or_default();
    let called = Path::new(&argv0)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if AGENTS.contains(&called) || std::env::args().nth(1).as_deref() == Some("fake-overlord") {
        return fake_overlord();
    }
    let a = args()?;
    let _run = environment(&a.dir)?;
    let control = a.dir.join("control");
    std::fs::create_dir_all(&control)?;
    let db = Db::open_in_memory()?;
    fixtures(&db, &a.dir, a.sessions)?;
    let overlord = match start_overlord(&db, &a.dir) {
        Ok(()) => true,
        Err(e) => {
            say(json!({"event": "error", "message": format!("no fake overlord: {e:#}")}));
            false
        }
    };
    let daemon = Daemon::new(db, Config::load()?);
    // A debug plugin built from this checkout: no compiled-in hash.
    daemon.web().set_expected_hash(None);
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let listener = Daemon::bind(&paths::socket_path())?;
        let d = daemon.clone();
        tokio::spawn(async move { d.serve(listener).await });
        let d = daemon.clone();
        tokio::task::spawn_blocking(move || d.web().start(false)).await??;
        let mut relay = Relay::start(&a.dir.join("relay"), "127.0.0.1:0".parse()?).await?;
        let token = relay
            .get()
            .admin()
            .token_new(1, Duration::from_secs(600), "local")?;
        let address = relay.get().address().to_string();
        tokio::task::spawn_blocking(move || {
            rpc(
                "relay.setup",
                json!({"address": address, "token": token, "reset": true}),
            )
        })
        .await??;
        say(json!({
            "event": "ready",
            "relay": relay.get().origin(),
            "control": control,
            "sessions": a.sessions,
            "overlord": overlord,
        }));
        if a.auto_confirm {
            tokio::spawn(auto_confirm());
        }
        let mut rx = commands(control);
        while let Some((line, done)) = rx.recv().await {
            let said = match command(&line, &daemon, &mut relay).await {
                Ok(said) => said,
                Err(e) => Some(say(json!({"event": "error", "message": e.to_string()}))),
            };
            if let Some(done) = done {
                let text = said.as_ref().map(Value::to_string).unwrap_or_default();
                // Whole or not at all: a reader polls for the name, so it
                // is renamed into place once written.
                let tmp = done.with_extension("done.tmp");
                if std::fs::write(&tmp, text).is_ok() {
                    let _ = std::fs::rename(&tmp, &done);
                }
            }
            if said.is_none() {
                break;
            }
        }
        if let Some(r) = relay.running.take() {
            r.shutdown().await;
        }
        let d = daemon.clone();
        tokio::task::spawn_blocking(move || d.web().stop()).await?;
        anyhow::Ok(())
    })?;
    rt.shutdown_background();
    // The scratch tmux server (`RLORD_TMUX_SOCKET`), the fake overlord's,
    // and its socket file.
    let socket = std::process::Command::new("tmux")
        .args(["-L", &tmux::socket_name(), "display-message", "-p"])
        .arg("#{socket_path}")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|p| !p.is_empty());
    let _ = tmux::kill_server();
    if let Some(p) = socket {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}

/// The names rlord starts agents by.
const AGENTS: [&str; 3] = ["claude", "codex", "opencode"];
/// Where the fake overlord writes its transcript (set by `environment`).
const TRANSCRIPT_VAR: &str = "RLORD_STACK_TRANSCRIPT";
const TRANSCRIPT: &str = "fake-overlord.jsonl";
const OVERLORD_ID: &str = "fake-overlord";
const OVERLORD_TMUX: &str = "rlord-fake-overlord";

/// The fake overlord's row (active, idle, its transcript known) and its
/// pane on the scratch tmux server.
fn start_overlord(db: &Db, dir: &Path) -> Result<()> {
    let tmux_there = std::process::Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success());
    if !tmux_there {
        bail!("tmux isn't installed");
    }
    let home = dir.join("overlord");
    std::fs::create_dir_all(&home)?;
    let transcript = home.join(TRANSCRIPT);
    // A message each way before its greeting (the Transcript tab's
    // screenshots).
    let lines = [
        transcript_line("user", "What needs me today?"),
        transcript_line(
            "assistant",
            "fixture session 2 waits for you: the 1.4 release checklist.",
        ),
        transcript_line("assistant", "Fake overlord here: ask me anything."),
    ];
    std::fs::write(&transcript, lines.join("\n") + "\n")?;
    let home_s = home.to_string_lossy().to_string();
    db.insert_session(&NewSession {
        id: OVERLORD_ID,
        name: "overlord",
        agent: "claude",
        agent_session: Some(OVERLORD_ID),
        project_path: &home_s,
        tmux_session: Some(OVERLORD_TMUX),
        launch_spec: "{}",
        created_at: 1,
        repo_path: None,
        workspace_path: None,
        branch: None,
        role: "overlord",
    })?;
    db.upsert_transcript_source(OVERLORD_ID, &transcript.to_string_lossy())?;
    db.set_active_overlord(OVERLORD_ID)?;
    let me = std::env::current_exe()?;
    let cmd = format!("{} fake-overlord", tmux::shell_quote(&me.to_string_lossy()));
    tmux::new_session(OVERLORD_TMUX, &home_s, &cmd)?;
    db.set_status(OVERLORD_ID, Status::Idle, now_ms())?;
    Ok(())
}

/// A Claude Code transcript line (what `session.messages` reads).
fn transcript_line(kind: &str, text: &str) -> String {
    let content = if kind == "user" {
        json!(text)
    } else {
        json!([{"type": "text", "text": text}])
    };
    transcript_line_at(kind, content, now_ms())
}

/// A transcript line with its content as given, written at `at` (ms).
fn transcript_line_at(kind: &str, content: Value, at: i64) -> String {
    let at = rlord_core::agents::opencode::iso_ms(at);
    json!({"type": kind, "timestamp": at, "message": {"role": kind, "content": content}})
        .to_string()
}

/// The fake overlord's first line.
const BANNER: &str = "fake overlord (rlord's app stack): no agent runs here";
/// A line the fake overlord swallows, clearing its screen.
const LOST_LINE: &str = "this one gets lost";

/// The fake overlord, in its pane: each line typed is a user message, and
/// its answer follows, both in the transcript (but `LOST_LINE`, which
/// clears the screen and leaves no trace).
fn fake_overlord() -> Result<()> {
    let path = std::env::var_os(TRANSCRIPT_VAR).context("no transcript for the fake overlord")?;
    let mut out = std::io::stdout();
    writeln!(out, "{BANNER}")?;
    write!(out, "> ")?;
    out.flush()?;
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let text = line.trim();
        if text == LOST_LINE {
            // The screen cleared as if the line never came: the compose
            // card's "not sure it arrived" (the app's screenshots).
            // (Its first line again: tests find the pane by it.)
            write!(out, "\x1b[2J\x1b[H{BANNER}\r\n")?;
        } else if !text.is_empty() {
            let answer = format!("Fake overlord here: you said \"{text}\".");
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&path)?;
            writeln!(f, "{}", transcript_line("user", text))?;
            writeln!(f, "{}", transcript_line("assistant", &answer))?;
            writeln!(out, "{answer}")?;
        }
        write!(out, "> ")?;
        out.flush()?;
    }
    Ok(())
}
