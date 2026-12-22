//! `cargo xtask app mac|test-mac`: the Mac app (apps/macos,
//! docs/working/mac-app.md). Local builds only, signed by the project's
//! team with Xcode's automatic signing (a Mac development profile, for
//! the keychain access group remote mode's keys live in). The shipped
//! build (Developer ID, hardened runtime, notarized) is `app_dist.rs`.
//!
//! Both first make what the Xcode build consumes: the remote page, the
//! UniFFI bindings and the engine's macOS slice (`app::prepare_mac`).
//!
//! `app mac` builds it and opens it for this Mac's own rlord; `app mac
//! --demo` runs it against a throwaway demo rlord instead (its own data,
//! tmux socket and plugin port: `demo.rs`) and the loopback host
//! (`remote_stack.rs`, whose pairing code it prints to paste), with the
//! app's own files in a scratch folder (`RLORD_MAC_DATA`), until the app
//! quits. `app test-mac` runs its XCTest and XCUITest against such a demo
//! and host. The app is always told which `rlord` to run (`RLORD_BIN`,
//! used alone), so a test never reaches this Mac's own rlord, daemon or
//! tmux server.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};

use crate::cmd::{self, run};
use crate::demo::Demo;

/// The demo's name prefix (`/tmp/rlord-mac-<pid>`, `tmux -L rlord-mac-<pid>`).
const DEMO: &str = "rlord-mac";

pub(crate) fn mac_dir(root: &Path) -> PathBuf {
    root.join("apps/macos")
}

fn app_path(root: &Path) -> PathBuf {
    mac_dir(root).join("build/Build/Products/Debug/rlord.app")
}

/// `xcodebuild <action>` on the Mac app's project, Debug, this Mac.
fn xcodebuild(root: &Path, action: &[&str]) -> Result<Command> {
    let (marketing, build) = crate::app::apple_versions(&crate::app::workspace_version(root)?);
    let mut c = crate::app::xcode("xcodebuild");
    c.current_dir(mac_dir(root)).args(xcodebuild_args(action));
    c.arg(format!("MARKETING_VERSION={marketing}"));
    c.arg(format!("CURRENT_PROJECT_VERSION={build}"));
    Ok(c)
}

/// What to do when the signed build fails: the usual cause is Xcode
/// without the team's account, so no profile can be made.
const SIGNING_HINT: &str = "the Mac app's build failed. If Xcode said \"No Accounts\" or found \
     no provisioning profile: open Xcode, Settings, Accounts, and sign in with an Apple ID in \
     the project's team (apps/macos/Config/Base.xcconfig's DEVELOPMENT_TEAM), then run this \
     again; it registers the app id and this Mac and makes the profile. Without that team, set \
     your own DEVELOPMENT_TEAM and PRODUCT_BUNDLE_IDENTIFIER in apps/macos/Local.xcconfig \
     (Local.xcconfig.example). The app needs the signature: its keys live in its keychain \
     access group";

/// A build that signs: Xcode may register the app id and this Mac and
/// make the team's development profile.
fn signed_build(root: &Path, action: &[&str]) -> Result<()> {
    let mut c = xcodebuild(root, action)?;
    c.args(PROVISIONING);
    run(&mut c).context(SIGNING_HINT)
}

/// Lets Xcode create the team's Mac development profile and register
/// this Mac (the first build on a Mac).
const PROVISIONING: [&str; 2] = [
    "-allowProvisioningUpdates",
    "-allowProvisioningDeviceRegistration",
];

fn xcodebuild_args(action: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = [
        "-project",
        "rlord.xcodeproj",
        "-scheme",
        "rlord",
        "-configuration",
        "Debug",
        "-destination",
        "platform=macOS,arch=arm64",
        "-derivedDataPath",
        "build",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    a.extend(action.iter().map(|s| s.to_string()));
    a
}

fn ensure_macos() -> Result<()> {
    if !cfg!(target_os = "macos") || !cfg!(target_arch = "aarch64") {
        bail!("the Mac app builds on an Apple Silicon Mac only");
    }
    Ok(())
}

/// `app mac [--demo]`.
pub fn mac(root: &Path, args: &[String]) -> Result<()> {
    ensure_macos()?;
    let demo = match args {
        [] => false,
        [a] if a == "--demo" => true,
        _ => return cmd::usage("usage: cargo xtask app mac [--demo]"),
    };
    crate::app::prepare_mac(root)?;
    signed_build(root, &["build"])?;
    let app = app_path(root);
    if !demo {
        run(Command::new("open").arg("-n").arg(&app))?;
        println!("opened {}", app.display());
        return Ok(());
    }
    let demo = Demo::start(root, DEMO, &[], &[])?;
    let env = app_env(&demo)?;
    let mut stack = crate::app::Stack::start(root, true)?;
    let qr = stack.pairing_code()?;
    println!(
        "the app runs against the demo in {} (its own tmux socket {}); quit it (Cmd-Q) to stop the demo\n\
         to pair with the loopback host: Server, Pair with Another Computer, and paste\n{qr}",
        demo.dir.display(),
        demo.socket
    );
    let mut c = Command::new(app.join("Contents/MacOS/rlord"));
    c.env_clear().envs(&env);
    let r = cmd::status(&mut c);
    stack.quit();
    drop(demo);
    r.map(|_| ())
}

/// What the app runs with against `demo`: the demo's environment (its
/// XDG dirs, tmux socket, stand-in agents, `RLORD_NO_LOGIN_SHELL=1`), its
/// `rlord` as `RLORD_BIN`, and this user's `HOME`.
fn app_env(demo: &Demo) -> Result<BTreeMap<String, String>> {
    let mut env = demo.env()?;
    env.insert(
        "RLORD_BIN".into(),
        demo.dir.join("bin/rlord").display().to_string(),
    );
    // The app's own files (its server list, each paired computer's
    // engine and keys) in the demo's folder too.
    env.insert(
        "RLORD_MAC_DATA".into(),
        demo.dir.join("app-data").display().to_string(),
    );
    if let Ok(home) = std::env::var("HOME") {
        env.entry("HOME".into()).or_insert(home);
    }
    if let Ok(user) = std::env::var("USER") {
        env.entry("USER".into()).or_insert(user);
    }
    Ok(env)
}

const UNIT_TARGET: &str = "rlordTests";
const UI_TARGET: &str = "rlordUITests";

/// The unit tests' classes: `class NAME: XCTestCase` in `apps/macos/rlordTests`.
fn unit_classes(root: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(root.join("apps/macos").join(UNIT_TARGET))? {
        let path = e?.path();
        if path.extension().is_some_and(|x| x == "swift") {
            out.extend(test_classes(&std::fs::read_to_string(&path)?));
        }
    }
    Ok(out)
}

/// The names of the `XCTestCase` classes a Swift file declares.
fn test_classes(swift: &str) -> Vec<String> {
    swift
        .lines()
        .filter(|l| l.contains("XCTestCase"))
        .filter_map(|l| {
            let rest = &l[l.find("class ")? + "class ".len()..];
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

/// `--only` as xcodebuild's `-only-testing` takes it: prefixed with its
/// target as test-ios does (`CLASS/TEST` is a UI test, unless CLASS is a
/// unit test class); a form that names its target already stays.
fn only_testing(only: &str, unit_classes: &[String]) -> String {
    let first = only.split('/').next().unwrap_or_default();
    if first == UNIT_TARGET || first == UI_TARGET {
        only.to_string()
    } else if unit_classes.iter().any(|c| c == first) {
        format!("{UNIT_TARGET}/{only}")
    } else {
        format!("{UI_TARGET}/{only}")
    }
}

/// `app test-mac [--unit] [--only CLASS/TEST]`.
pub fn test_mac(root: &Path, args: &[String]) -> Result<()> {
    ensure_macos()?;
    let mut unit = false;
    let mut ui = false;
    let mut only = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--unit" => unit = true,
            "--ui" => ui = true,
            "--only" => {
                only = Some(
                    it.next()
                        .context("--only needs a test (CLASS/TEST)")?
                        .clone(),
                )
            }
            other => {
                return cmd::usage(format!(
                    "unknown option {other}\nusage: cargo xtask app test-mac [--unit | --ui] [--only CLASS/TEST]"
                ))
            }
        }
    }
    let only = match only {
        Some(o) => Some(only_testing(&o, &unit_classes(root)?)),
        None => None,
    };
    crate::app::prepare_mac(root)?;
    if unit {
        // The Swift unit tests alone; the live page test skips (no demo).
        signed_build(root, &["build-for-testing"])?;
        let mut c = xcodebuild(root, &["test-without-building"])?;
        c.arg(format!(
            "-only-testing:{}",
            only.as_deref().unwrap_or(UNIT_TARGET)
        ));
        return run(&mut c);
    }
    // Built first, then run: the UI tests' runner is re-signed in between
    // (`unsandbox_runner`).
    signed_build(root, &["build-for-testing"])?;
    unsandbox_runner(root)?;
    let mut c = xcodebuild(root, &["test-without-building"])?;
    if let Some(o) = &only {
        c.arg(format!("-only-testing:{o}"));
    } else if !ui {
        let said = cmd::output(&mut Command::new("automationmodetool")).unwrap_or_default();
        if !automation_ready(&said) {
            // XCUITest would wait for the user's password and time out.
            // rlordTests' live tests run the same flows without it.
            eprintln!(
                "note: macOS asks for your password before UI tests can drive an app \
                 ({}); skipping rlordUITests. Run `sudo automationmodetool \
                 enable-automationmode-without-authentication` once, or `cargo xtask app \
                 test-mac --ui` and authenticate when asked.",
                said.lines()
                    .next()
                    .unwrap_or("automationmodetool said nothing")
                    .trim()
            );
            c.arg("-skip-testing:rlordUITests");
        }
    }
    let demo = Demo::start(root, DEMO, &[], &[])?;
    let env = app_env(&demo)?;
    let control = demo.dir.join("control");
    std::fs::create_dir_all(&control)?;
    let fake = demo.dir.join("fake");
    std::fs::create_dir_all(&fake)?;
    let no_plugin = fake.join("rlord-no-plugin");
    write_script(&no_plugin, FAKE_NO_PLUGIN)?;
    // The loopback host to pair with (it confirms pairings by itself).
    let mut stack = match crate::app::Stack::start(root, true) {
        Ok(s) => s,
        Err(e) => {
            drop(demo);
            return Err(e);
        }
    };
    // The tests are told (TEST_RUNNER_ reaches them without the prefix):
    // the environment to launch the app with, the control folders (the
    // demo's, the host's: `pair` there gives a fresh code), the shots
    // folder, and the fake rlord whose plugin isn't installed.
    let shots = root.join("target/web-e2e/mac-shots");
    std::fs::create_dir_all(&shots)?;
    c.env("TEST_RUNNER_RLORD_APP_ENV", serde_json::to_string(&env)?)
        .env("TEST_RUNNER_RLORD_CONTROL", &control)
        .env("TEST_RUNNER_RLORD_STACK_CONTROL", &stack.control)
        .env("TEST_RUNNER_RLORD_SHOTS", &shots)
        .env("TEST_RUNNER_RLORD_FAKE_NO_PLUGIN", &no_plugin);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watcher = {
        let stop = stop.clone();
        let control = control.clone();
        let rlord = demo.dir.join("bin/rlord");
        let socket = demo.socket.clone();
        let env = env.clone();
        std::thread::spawn(move || serve_control(&control, &rlord, &socket, &env, &stop))
    };
    let r = run(&mut c);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = watcher.join();
    stack.quit();
    drop(demo);
    r.context("the Mac app's tests failed")
}

/// Whether XCUITest can drive the app without the user typing a password:
/// `automationmodetool` says Automation Mode is on, or needs no password
/// (it says so in capitals: "DOES NOT REQUIRE").
fn automation_ready(said: &str) -> bool {
    let said = said.to_lowercase();
    said.contains("automation mode is enabled") || said.contains("does not require")
}

/// The UI tests' runner (`rlordUITests-Runner.app`), as Xcode builds it.
fn runner_path(root: &Path) -> PathBuf {
    mac_dir(root).join("build/Build/Products/Debug/rlordUITests-Runner.app")
}

/// What the runner is re-signed with: debuggable, and no App Sandbox.
const RUNNER_ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.get-task-allow</key>
  <true/>
</dict>
</plist>
"#;

/// Xcode signs the macOS UI test runner into the App Sandbox: it may read
/// anywhere but write only its own container, so it couldn't ask the demo
/// for anything through the control folder. Re-signed ad hoc without it
/// (the app under test keeps the team's signature; the runner needs no
/// keychain); the runner stays this Mac's, local only.
fn unsandbox_runner(root: &Path) -> Result<()> {
    let runner = runner_path(root);
    if !runner.exists() {
        return Ok(());
    }
    let ent = mac_dir(root).join("build/runner.entitlements");
    std::fs::write(&ent, RUNNER_ENTITLEMENTS)?;
    run(Command::new("codesign")
        .args(["--force", "--sign", "-", "--entitlements"])
        .arg(&ent)
        .arg(&runner))
    .context("re-signing the UI tests' runner without the App Sandbox")
}

/// A `rlord` whose plugin isn't installed: what the app's "Install the
/// web plugin" screen is tested against.
const FAKE_NO_PLUGIN: &str = r#"#!/bin/sh
# A stand-in rlord for the Mac app's tests: its web plugin isn't installed.
case "$1 $2" in
  "web url") echo '{"error":"the web plugin is not installed (a test stand-in)","installed":false}'; exit 1 ;;
  "web status") echo 'plugin:  not usable: a test stand-in'; exit 0 ;;
esac
exit 1
"#;

fn write_script(path: &Path, text: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// A command a test may ask for, by its file's name (`<name>.cmd`).
#[derive(Debug, PartialEq)]
enum Control {
    /// `rlord web new-token`: the page's token is refused.
    NewToken,
    /// `rlord web stop`: the plugin is gone.
    WebStop,
    /// Every pane of the demo's tmux server, captured.
    Screen,
}

fn parse_control(name: &str) -> Option<Control> {
    match name.strip_suffix(".cmd")? {
        "new-token" => Some(Control::NewToken),
        "web-stop" => Some(Control::WebStop),
        "screen" => Some(Control::Screen),
        _ => None,
    }
}

/// Carry out the tests' `<name>.cmd` files until `stop`: each answered by
/// `<name>.out` (what it printed; the first line `ok` or `failed`).
fn serve_control(
    dir: &Path,
    rlord: &Path,
    socket: &str,
    env: &BTreeMap<String, String>,
    stop: &std::sync::atomic::AtomicBool,
) {
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        let names = cmd::file_names(dir).unwrap_or_default();
        for name in names {
            let Some(what) = parse_control(&name) else {
                continue;
            };
            let _ = std::fs::remove_file(dir.join(&name));
            let out = match what {
                Control::NewToken => {
                    answer(Command::new(rlord).args(["web", "new-token"]).envs(env))
                }
                Control::WebStop => answer(Command::new(rlord).args(["web", "stop"]).envs(env)),
                Control::Screen => screens(socket),
            };
            let base = name.trim_end_matches(".cmd");
            let tmp = dir.join(format!("{base}.tmp"));
            if std::fs::write(&tmp, out).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join(format!("{base}.out")));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn answer(c: &mut Command) -> String {
    match c.output() {
        Ok(o) if o.status.success() => format!("ok\n{}", String::from_utf8_lossy(&o.stdout)),
        Ok(o) => format!("failed\n{}", String::from_utf8_lossy(&o.stderr)),
        Err(e) => format!("failed\n{e}"),
    }
}

/// Every pane on the demo's own tmux server (`tmux -L <socket>`).
fn screens(socket: &str) -> String {
    let panes = Command::new("tmux")
        .args(["-L", socket, "list-panes", "-a", "-F", "#{pane_id}"])
        .output();
    let Ok(panes) = panes else {
        return "failed\ntmux".into();
    };
    let mut out = String::from("ok\n");
    for id in String::from_utf8_lossy(&panes.stdout).lines() {
        if let Ok(o) = Command::new("tmux")
            .args(["-L", socket, "capture-pane", "-p", "-t", id])
            .output()
        {
            out.push_str(&String::from_utf8_lossy(&o.stdout));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_is_prefixed_with_its_target() {
        let unit = test_classes(
            "final class ServersTests: XCTestCase {\n@MainActor\nfinal class HeldRouteTests: XCTestCase {\nclass Fake: Remote {",
        );
        assert_eq!(unit, ["ServersTests", "HeldRouteTests"]);
        assert_eq!(
            only_testing("ServersTests/testX", &unit),
            "rlordTests/ServersTests/testX"
        );
        assert_eq!(
            only_testing("HeldRouteTests", &unit),
            "rlordTests/HeldRouteTests"
        );
        assert_eq!(
            only_testing("RemoteModeUITests/testPair", &unit),
            "rlordUITests/RemoteModeUITests/testPair"
        );
        for whole in [
            "rlordTests",
            "rlordTests/ServersTests/testX",
            "rlordUITests/A/testB",
        ] {
            assert_eq!(only_testing(whole, &unit), whole);
        }
    }

    #[test]
    fn controls_are_known_by_name() {
        assert_eq!(parse_control("new-token.cmd"), Some(Control::NewToken));
        assert_eq!(parse_control("web-stop.cmd"), Some(Control::WebStop));
        assert_eq!(parse_control("screen.cmd"), Some(Control::Screen));
        assert_eq!(parse_control("screen.out"), None);
        assert_eq!(parse_control("rm-rf.cmd"), None);
    }

    #[test]
    fn builds_for_this_mac_in_its_own_folder() {
        let a = xcodebuild_args(&["test"]);
        assert!(a
            .windows(2)
            .any(|w| w == ["-destination", "platform=macOS,arch=arm64"]));
        assert!(a.windows(2).any(|w| w == ["-derivedDataPath", "build"]));
        assert_eq!(a.last().unwrap(), "test");
    }

    #[test]
    fn builds_may_provision_and_say_how_to_sign_in() {
        assert!(PROVISIONING.contains(&"-allowProvisioningUpdates"));
        assert!(PROVISIONING.contains(&"-allowProvisioningDeviceRegistration"));
        for words in ["Settings, Accounts", "DEVELOPMENT_TEAM", "Local.xcconfig"] {
            assert!(SIGNING_HINT.contains(words), "{words}");
        }
    }

    #[test]
    fn ui_tests_run_only_without_a_password_prompt() {
        assert!(!automation_ready(
            "Automation Mode is disabled.\nThis device requires user authentication to enable Automation Mode."
        ));
        assert!(automation_ready("Automation Mode is enabled."));
        assert!(automation_ready(
            "Automation Mode is disabled.\nThis device does not require user authentication to enable Automation Mode."
        ));
        assert!(automation_ready(
            "Automation Mode is disabled.\nThis device DOES NOT REQUIRE user authentication to enable Automation Mode."
        ));
        assert!(!automation_ready(""));
    }

    #[test]
    fn the_runner_loses_the_sandbox_only() {
        assert!(!RUNNER_ENTITLEMENTS.contains("app-sandbox"));
        assert!(!RUNNER_ENTITLEMENTS.contains("temporary-exception"));
        assert!(RUNNER_ENTITLEMENTS.contains("com.apple.security.get-task-allow"));
    }

    #[test]
    fn the_stand_in_says_its_plugin_is_missing() {
        assert!(FAKE_NO_PLUGIN.contains(r#""installed":false"#));
        assert!(FAKE_NO_PLUGIN.starts_with("#!/bin/sh\n"));
    }
}
