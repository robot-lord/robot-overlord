//! `cargo xtask app dev` and `app test-e2e`: the apps' pages without the
//! apps (the phone's, and the Mac app's remote page: the desktop page over
//! a paired device's bridge). Both start the loopback host (`app::Stack`:
//! an in-memory daemon with fixture sessions and a fake overlord, the real
//! `rlord-web`, the real relay, all on 127.0.0.1) and `rlord-device bridge`
//! (the app's engine, native, its message bridge offered on a loopback
//! websocket), handed the host's pairing code as if scanned. The host
//! confirms a pairing by itself.
//!
//! - `dev [--mac]` builds the dev page (`--mode app-dev` into
//!   `dist-app-dev/`, or `mac-dev` into `dist-mac-dev/`: the page plus the
//!   dev bridge, its `connect-src` naming the bridge only), serves it with
//!   `vite preview` on 127.0.0.1, rebuilds it on change, and takes the
//!   host's commands on stdin. The page's Scan (Pair) button gets a fresh
//!   pairing code from the host.
//! - `test-e2e` runs `vitest.app-e2e.config.ts` (each page's own store and
//!   `RemoteTransport` in Node over a bridge of its own: the phone's file,
//!   then the Mac page's), with the bridge's URL and the host's control
//!   folder in `RLORD_BRIDGE_URL` and `RLORD_STACK_CONTROL`; then the Mac
//!   app's remote page in headless Chromium (`playwright.mac.config.ts`,
//!   `test/mac-e2e/`) on a third bridge, its URL in `RLORD_MAC_URL`.
//!
//! No Xcode, no simulator, no real agent; nothing leaves loopback.

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::app::Stack;
use crate::cmd::{self, run};
use crate::{web, web_app, web_e2e};

const UI: &str = "crates/web/ui";
const E2E_CONFIG: &str = "vitest.app-e2e.config.ts";
const MAC_BROWSER_CONFIG: &str = "playwright.mac.config.ts";

/// Which app's page runs in a desktop browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Phone,
    /// The Mac app's remote page.
    Mac,
}

impl Page {
    /// Its dev build's vite mode.
    fn mode(self) -> &'static str {
        match self {
            Page::Phone => "app-dev",
            Page::Mac => "mac-dev",
        }
    }

    fn dist(self) -> &'static str {
        match self {
            Page::Phone => "dist-app-dev",
            Page::Mac => "dist-mac-dev",
        }
    }

    fn html(self) -> &'static str {
        match self {
            Page::Phone => "app-dev.html",
            Page::Mac => "mac-dev.html",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Page::Phone => "the phone page",
            Page::Mac => "the Mac app's remote page",
        }
    }
}

const DEV_HELP: &str = "\
commands: pair (a new pairing code, as if scanned), restart-relay, stop-plugin,
          start-plugin, status, network up|down (the phone's network), quit";

/// `app dev [--mac] [--port N]`.
pub fn dev(root: &Path, args: &[String]) -> Result<()> {
    let (which, port) = dev_args(args)?;
    let ui = root.join(UI);
    web::ensure_installed(&ui)?;
    build_device()?;
    let mut stack = Stack::start(root, true)?;
    if !stack.overlord {
        eprintln!("note: no fake overlord (tmux isn't installed): asks will fail");
    }
    let qr = stack.pairing_code()?;
    let page_port = match port {
        Some(p) => p,
        None => free_port()?,
    };
    let page = page_url(page_port);
    let state = cmd::TempDir::new_in(&root.join("target"), "app-device")?;
    // The Mac page offers this computer's name for the device, as the app
    // offers the Mac's.
    let name = (which == Page::Mac).then(computer_name);
    let mut bridge = DeviceBridge::start(
        root,
        state.path(),
        Some(&qr),
        name.as_deref(),
        Some(&page_origin(page_port)),
    )?;

    // The page, built once (and checked), then rebuilt on change.
    let _servers = serve(&ui, which, bridge.port, page_port, true)?;

    println!(
        "\n{}: {page}{}\n(host relay {}, bridge {})\n{DEV_HELP}",
        which.name(),
        which.html(),
        stack.relay,
        bridge.url
    );
    let (tx, rx) = mpsc::channel();
    let stdin_tx = tx.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if stdin_tx.send(Input::Line(line)).is_err() {
                return;
            }
        }
        let _ = stdin_tx.send(Input::Line("quit".into()));
    });
    let events = std::mem::replace(&mut bridge.events, mpsc::channel().1);
    std::thread::spawn(move || {
        for ev in events {
            if tx.send(Input::Bridge(ev)).is_err() {
                return;
            }
        }
    });
    for input in rx {
        let r = match input {
            Input::Line(line) => match dev_command(&line) {
                Ok(DevCommand::Quit) => break,
                Ok(c) => dev_run(c, &mut stack, &mut bridge),
                Err(e) => Err(e),
            },
            Input::Bridge(ev) if ev["event"] == "scan" => {
                println!("the page asked to scan: a new pairing code");
                stack
                    .pairing_code()
                    .and_then(|qr| bridge.send(&format!("qr {qr}")))
            }
            Input::Bridge(ev) if ev["event"] == "page" => {
                let on = ev["connected"] == true;
                println!("page {}", if on { "connected" } else { "gone" });
                Ok(())
            }
            Input::Bridge(_) => Ok(()),
        };
        if let Err(e) = r {
            eprintln!("{e:#}");
        }
    }
    bridge.quit();
    stack.quit();
    Ok(())
}

enum Input {
    Line(String),
    Bridge(Value),
}

/// A command typed to `app dev`.
#[derive(Debug, PartialEq, Eq)]
enum DevCommand {
    Pair,
    /// For the host stack, with the event it answers with.
    Stack(&'static str, &'static str),
    /// For the bridge, as is.
    Bridge(String),
    Nothing,
    Quit,
}

fn dev_command(line: &str) -> Result<DevCommand> {
    Ok(match line.trim() {
        "" => DevCommand::Nothing,
        "pair" => DevCommand::Pair,
        "restart-relay" => DevCommand::Stack("restart-relay", "relay"),
        "stop-plugin" => DevCommand::Stack("stop-plugin", "plugin"),
        "start-plugin" => DevCommand::Stack("start-plugin", "plugin"),
        "status" => DevCommand::Stack("status", "status"),
        c @ ("network up" | "network down") => DevCommand::Bridge(c.to_string()),
        "quit" | "exit" => DevCommand::Quit,
        other => bail!("unknown command {other:?}\n{DEV_HELP}"),
    })
}

fn dev_run(c: DevCommand, stack: &mut Stack, bridge: &mut DeviceBridge) -> Result<()> {
    match c {
        DevCommand::Pair => {
            let qr = stack.pairing_code()?;
            bridge.send(&format!("qr {qr}"))?;
            println!("scanned a new pairing code");
        }
        DevCommand::Stack(command, answer) => {
            stack.send(command)?;
            println!("{}", stack.wait(answer)?);
        }
        DevCommand::Bridge(line) => bridge.send(&line)?,
        DevCommand::Nothing | DevCommand::Quit => {}
    }
    Ok(())
}

fn dev_args(args: &[String]) -> Result<(Page, Option<u16>)> {
    const USAGE: &str = "usage: cargo xtask app dev [--mac] [--port N]";
    let mut page = Page::Phone;
    let mut port = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--mac" => page = Page::Mac,
            "--port" => {
                let n = it.next().context("--port N")?;
                port = Some(n.parse().context("--port N")?);
            }
            _ => return cmd::usage(USAGE),
        }
    }
    Ok((page, port))
}

/// Builds `which`'s dev page for the bridge on `bridge_port`, checks its
/// policy, and serves it on `page_port` (with `watch`, rebuilt on
/// change). The servers stop when the returned value is dropped.
fn serve(
    ui: &Path,
    which: Page,
    bridge_port: u16,
    page_port: u16,
    watch: bool,
) -> Result<Vec<Reaped>> {
    let port_env = bridge_port.to_string();
    run(web::tool(ui, "vite")?
        .args(["build", "--mode", which.mode()])
        .env("VITE_RLORD_BRIDGE_PORT", &port_env))?;
    web_app::check_dev(&ui.join(which.dist()), which.html(), bridge_port)?;
    let mut servers = vec![];
    if watch {
        servers.push(Reaped(
            web::tool(ui, "vite")?
                .args(["build", "--mode", which.mode(), "--watch"])
                .env("VITE_RLORD_BRIDGE_PORT", &port_env)
                .stdout(Stdio::null())
                .spawn()
                .context("starting vite build --watch")?,
        ));
    }
    servers.push(Reaped(
        web::tool(ui, "vite")?
            .args(preview_args(which, page_port))
            .stdout(Stdio::null())
            .spawn()
            .context("starting vite preview")?,
    ));
    Ok(servers)
}

/// `app test-e2e`.
pub fn test_e2e(root: &Path, args: &[String]) -> Result<()> {
    if !args.is_empty() {
        return cmd::usage("usage: cargo xtask app test-e2e");
    }
    let ui = root.join(UI);
    web::ensure_installed(&ui)?;
    web_e2e::install_browser(&ui)?;
    build_device()?;
    let mut stack = Stack::start(root, true)?;
    if !stack.overlord {
        bail!("the host stack has no fake overlord: test-e2e needs tmux");
    }
    // Each page pairs a device of its own (one engine, one host each).
    let result = node_run(root, &ui, &mut stack, "phone")
        .and_then(|()| node_run(root, &ui, &mut stack, "mac"))
        .and_then(|()| browser_run(root, &ui, &mut stack));
    stack.quit();
    result
}

/// One file of `vitest.app-e2e.config.ts` (`test/app-e2e/<file>.test.ts`)
/// over a newly paired bridge.
fn node_run(root: &Path, ui: &Path, stack: &mut Stack, file: &str) -> Result<()> {
    let qr = stack.pairing_code()?;
    let state = cmd::TempDir::new_in(&root.join("target"), "app-device")?;
    let mut bridge = DeviceBridge::start(root, state.path(), Some(&qr), None, None)?;
    let mut c = web::tool(ui, "vitest")?;
    c.args([
        "run",
        "--config",
        E2E_CONFIG,
        &format!("test/app-e2e/{file}.test.ts"),
    ]);
    for (k, v) in e2e_env(&bridge.url, &stack.control) {
        c.env(k, v);
    }
    let result = run(&mut c).with_context(|| format!("app-e2e {file}"));
    bridge.quit();
    result
}

/// The Mac app's remote page in headless Chromium (`playwright.mac.config.ts`)
/// over a bridge that takes only that page's origin. The bridge isn't given
/// the pairing code: the page pastes it (`RLORD_MAC_QR`), as in the app.
fn browser_run(root: &Path, ui: &Path, stack: &mut Stack) -> Result<()> {
    let qr = stack.pairing_code()?;
    let page_port = free_port()?;
    let state = cmd::TempDir::new_in(&root.join("target"), "app-device")?;
    let name = computer_name();
    let mut bridge = DeviceBridge::start(
        root,
        state.path(),
        None,
        Some(&name),
        Some(&page_origin(page_port)),
    )?;
    let result = (|| {
        let _servers = serve(ui, Page::Mac, bridge.port, page_port, false)?;
        wait_listening(page_port)?;
        let mut c = web::tool(ui, "playwright")?;
        c.args(["test", "--config", MAC_BROWSER_CONFIG]);
        c.env(
            "RLORD_MAC_URL",
            format!("{}{}", page_url(page_port), Page::Mac.html()),
        )
        .env("RLORD_STACK_CONTROL", &stack.control)
        .env("RLORD_MAC_QR", &qr)
        .env("RLORD_MAC_NAME", &name)
        .env("RLORD_MAC_SHOTS", root.join("target/web-e2e/mac-shots"));
        run(&mut c).context("the Mac app's remote page's browser tests failed")
    })();
    bridge.quit();
    result
}

/// Waits until something listens on 127.0.0.1:`port` (the page's server).
fn wait_listening(port: u16) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(30);
    while Instant::now() < until {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("the page's server never listened on 127.0.0.1:{port}")
}

/// What the end-to-end tests are told.
fn e2e_env(bridge_url: &str, control: &str) -> [(&'static str, String); 2] {
    [
        ("RLORD_BRIDGE_URL", bridge_url.to_string()),
        ("RLORD_STACK_CONTROL", control.to_string()),
    ]
}

pub(crate) fn build_device() -> Result<()> {
    run(cmd::cargo().args([
        "build",
        "-p",
        "robot-overlord-e2e-device",
        "--bin",
        "rlord-device",
    ]))
}

/// `rlord-device bridge`, run for a task: its events (one JSON line each
/// on its stdout) and its stdin.
pub(crate) struct DeviceBridge {
    child: Child,
    stdin: ChildStdin,
    events: mpsc::Receiver<Value>,
    pub(crate) url: String,
    port: u16,
}

const BRIDGE_WAIT: Duration = Duration::from_secs(30);

impl DeviceBridge {
    pub(crate) fn start(
        root: &Path,
        state: &Path,
        qr: Option<&str>,
        name: Option<&str>,
        origin: Option<&str>,
    ) -> Result<DeviceBridge> {
        let bin = root.join("target/debug/rlord-device");
        let mut child = Command::new(&bin)
            .args(bridge_args(state, qr, name, origin))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("starting {}", bin.display()))?;
        let stdin = child.stdin.take().context("bridge stdin")?;
        let stdout = child.stdout.take().context("bridge stdout")?;
        let (tx, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                match serde_json::from_str::<Value>(&line) {
                    Ok(v) if v["event"].is_string() => {
                        if tx.send(v).is_err() {
                            break;
                        }
                    }
                    _ => eprintln!("bridge: {line}"),
                }
            }
        });
        let mut b = DeviceBridge {
            child,
            stdin,
            events,
            url: String::new(),
            port: 0,
        };
        let until = Instant::now() + BRIDGE_WAIT;
        let ready = loop {
            let left = until.saturating_duration_since(Instant::now());
            let v = b
                .events
                .recv_timeout(left)
                .context("rlord-device bridge never said it was ready")?;
            if v["event"] == "ready" {
                break v;
            }
        };
        (b.url, b.port) = ready_url(&ready).context("the bridge's ready line")?;
        println!("device bridge ready: {}", b.url);
        Ok(b)
    }

    pub(crate) fn send(&mut self, line: &str) -> Result<()> {
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()?;
        Ok(())
    }

    pub(crate) fn quit(&mut self) {
        let _ = self.send("quit");
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for DeviceBridge {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A child process killed when dropped (the dev page's servers).
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bridge_args(
    state: &Path,
    qr: Option<&str>,
    name: Option<&str>,
    origin: Option<&str>,
) -> Vec<String> {
    let mut a = vec![
        "bridge".to_string(),
        "--state".into(),
        state.to_string_lossy().into_owned(),
        "--port".into(),
        "0".into(),
    ];
    if let Some(q) = qr {
        a.extend(["--qr".into(), q.to_string()]);
    }
    if let Some(n) = name {
        a.extend(["--name".into(), n.to_string()]);
    }
    if let Some(o) = origin {
        a.extend(["--origin".into(), o.to_string()]);
    }
    a
}

/// This computer's name, as the Mac app offers it for the device (macOS's
/// computer name; else the host name; else a plain word).
fn computer_name() -> String {
    let said = |c: &mut Command| {
        cmd::output(c)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    said(Command::new("scutil").args(["--get", "ComputerName"]))
        .or_else(|| said(&mut Command::new("hostname")))
        .unwrap_or_else(|| "this computer".to_string())
}

/// The bridge's `ready` line: its URL and port.
fn ready_url(v: &Value) -> Option<(String, u16)> {
    let url = v["url"].as_str()?.to_string();
    let port = u16::try_from(v["port"].as_u64()?).ok()?;
    url.starts_with("ws://127.0.0.1:").then_some((url, port))
}

fn page_origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

fn page_url(port: u16) -> String {
    format!("{}/", page_origin(port))
}

fn preview_args(which: Page, port: u16) -> Vec<String> {
    [
        "preview",
        "--mode",
        which.mode(),
        "--outDir",
        which.dist(),
        "--host",
        "127.0.0.1",
        "--port",
        &port.to_string(),
        "--strictPort",
    ]
    .map(String::from)
    .to_vec()
}

/// A free port on 127.0.0.1 (for the page's server).
fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).context("finding a free port")?;
    Ok(l.local_addr()?.port())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_bridge_is_started_with_the_code_and_the_page_origin() {
        let a = bridge_args(
            Path::new("/s"),
            Some("RLORD1:q"),
            Some("my Mac"),
            Some("http://127.0.0.1:5"),
        );
        assert_eq!(
            a,
            [
                "bridge",
                "--state",
                "/s",
                "--port",
                "0",
                "--qr",
                "RLORD1:q",
                "--name",
                "my Mac",
                "--origin",
                "http://127.0.0.1:5"
            ]
        );
        let bare = bridge_args(Path::new("/s"), None, None, None);
        for flag in ["--qr", "--name", "--origin"] {
            assert!(!bare.contains(&flag.to_string()), "{flag}");
        }
    }

    #[test]
    fn the_bridges_ready_line() {
        let v = json!({"event": "ready", "url": "ws://127.0.0.1:4100/", "port": 4100});
        assert_eq!(ready_url(&v), Some(("ws://127.0.0.1:4100/".into(), 4100)));
        // Never anything but loopback.
        let v = json!({"event": "ready", "url": "ws://0.0.0.0:4100/", "port": 4100});
        assert_eq!(ready_url(&v), None);
        assert_eq!(ready_url(&json!({"event": "ready"})), None);
    }

    #[test]
    fn the_page_is_served_on_loopback() {
        assert_eq!(page_url(5173), "http://127.0.0.1:5173/");
        for which in [Page::Phone, Page::Mac] {
            let a = preview_args(which, 5173);
            let at = |f: &str| a.iter().position(|x| x == f).map(|i| a[i + 1].as_str());
            assert_eq!(at("--host"), Some("127.0.0.1"));
            assert_eq!(at("--port"), Some("5173"));
            assert_eq!(at("--outDir"), Some(which.dist()));
            assert_eq!(at("--mode"), Some(which.mode()));
            assert!(a.contains(&"--strictPort".to_string()));
        }
        assert_eq!(Page::Mac.html(), "mac-dev.html");
    }

    #[test]
    fn dev_commands() {
        assert_eq!(dev_command("pair").unwrap(), DevCommand::Pair);
        assert_eq!(
            dev_command(" stop-plugin ").unwrap(),
            DevCommand::Stack("stop-plugin", "plugin")
        );
        assert_eq!(
            dev_command("network down").unwrap(),
            DevCommand::Bridge("network down".into())
        );
        assert_eq!(dev_command("").unwrap(), DevCommand::Nothing);
        assert_eq!(dev_command("quit").unwrap(), DevCommand::Quit);
        assert!(dev_command("rm -rf").is_err());
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(dev_args(&[]).unwrap(), (Page::Phone, None));
        assert_eq!(
            dev_args(&a(&["--port", "4000"])).unwrap(),
            (Page::Phone, Some(4000))
        );
        assert_eq!(
            dev_args(&a(&["--mac", "--port", "4000"])).unwrap(),
            (Page::Mac, Some(4000))
        );
        assert!(dev_args(&a(&["--port"])).is_err());
        assert!(dev_args(&a(&["--ios"])).is_err());
    }

    #[test]
    fn the_tests_are_told_the_bridge_and_the_control_folder() {
        let env = e2e_env("ws://127.0.0.1:1/", "/c");
        assert_eq!(env[0], ("RLORD_BRIDGE_URL", "ws://127.0.0.1:1/".into()));
        assert_eq!(env[1], ("RLORD_STACK_CONTROL", "/c".into()));
    }
}
