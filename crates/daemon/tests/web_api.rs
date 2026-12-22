//! The daemon's web API (`web.rs`) over a real socket, against an
//! in-memory database: what the `rlord-web` plugin calls. No tmux (PATH
//! is emptied, and the tmux socket named is a scratch one), no agents.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use rlord_core::config::Config;
use rlord_core::db::{Db, NewSession};
use rlord_core::plugin;
use rlord_daemon::Daemon;

/// The page's copy of a snapshot (`crates/web/ui`): its hand-written types
/// are checked against it, and this file checks it against the daemon.
/// `RLORD_UPDATE_FIXTURES=1` rewrites it from a real snapshot.
const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../web/ui/test/fixtures/snapshot.json"
);

/// Once per test binary: no tmux, no agents, no login shell; rlord's
/// folders in a scratch place.
fn env() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("web-api");
        let _ = std::fs::remove_dir_all(&dir);
        let empty = dir.join("empty-path");
        std::fs::create_dir_all(&empty).unwrap();
        // Safety: set once, before any test thread reads them.
        std::env::set_var("PATH", &empty);
        std::env::set_var("RLORD_TMUX_SOCKET", "rlord-test-web-api");
        std::env::set_var("RLORD_NO_LOGIN_SHELL", "1");
        std::env::set_var("XDG_DATA_HOME", dir.join("data"));
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
        std::env::set_var("XDG_RUNTIME_DIR", dir.join("run"));
        // (The repo finder and the code-folder suggestion look in $HOME.)
        std::env::set_var("HOME", dir.join("home"));
        std::fs::create_dir_all(dir.join("home")).unwrap();
        // No web plugin to find (not even one built beside the tests).
        std::env::set_var("RLORD_WEB_BIN", dir.join("no-plugin"));
        dir
    })
}

struct Running {
    daemon: Arc<Daemon>,
    sock: PathBuf,
    _dir: tempfile::TempDir,
}

fn add(db: &Db, id: &str, role: &str, tmux: Option<&str>) {
    db.insert_session(&NewSession {
        id,
        name: id,
        agent: "claude",
        agent_session: Some(id),
        project_path: "/tmp",
        tmux_session: tmux,
        launch_spec: "{}",
        created_at: 1,
        repo_path: None,
        workspace_path: None,
        branch: Some("main"),
        role,
    })
    .unwrap();
}

/// Tests that write config.toml (one scratch file for them all) take
/// turns.
static CONFIG: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A daemon with an overlord and three sessions (two tagged `web`, one
/// also `wip`), serving on a temp socket.
fn start() -> Running {
    start_with(|_| {})
}

/// `start`, with `more` done to the database first.
fn start_with(more: impl FnOnce(&Db)) -> Running {
    env();
    let db = Db::open_in_memory().unwrap();
    add(&db, "overlord-1", "overlord", Some("overlord-rlord"));
    for id in ["alpha", "beta", "gamma"] {
        add(&db, id, "", None);
    }
    db.add_tag("alpha", "web").unwrap();
    db.add_tag("beta", "web").unwrap();
    db.add_tag("beta", "wip").unwrap();
    db.set_group_order(&["wip".to_string()]).unwrap();
    more(&db);
    let daemon = Daemon::new(db, Config::default());
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("d.sock");
    let (tx, rx) = std::sync::mpsc::channel();
    let (d2, s2) = (daemon.clone(), sock.clone());
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let listener = Daemon::bind(&s2).unwrap();
            tx.send(()).unwrap();
            let _ = d2.serve(listener).await;
        });
    });
    rx.recv().unwrap();
    Running {
        daemon,
        sock,
        _dir: dir,
    }
}

/// One request; the whole response (`result` or `error`).
fn raw(sock: &Path, method: &str, params: Value) -> Value {
    let mut s = UnixStream::connect(sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    writeln!(
        s,
        "{}",
        json!({"id": 7, "method": method, "params": params})
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

fn ok(sock: &Path, method: &str, params: Value) -> Value {
    let r = raw(sock, method, params);
    assert!(r.get("error").is_none(), "{method}: {r}");
    r["result"].clone()
}

/// A local page's request (no page id).
fn op(sock: &Path, op: &str, args: Value) -> Value {
    raw(
        sock,
        "web.call",
        json!({"op": op, "args": args, "via": "local"}),
    )
}

#[test]
fn web_call_reaches_its_ops_and_nothing_else() {
    let r = start();
    // An op on the list reaches the real method.
    let got = op(&r.sock, "session.get", json!({"ref": "alpha"}));
    assert_eq!(got["result"]["id"], "alpha", "{got}");
    // ... labelled as a row is, with the status the list shows.
    assert_eq!(got["result"]["status_label"], "starting", "{got}");
    assert_eq!(got["result"]["shown_status"], "starting", "{got}");
    // A method error comes back as one.
    let got = op(&r.sock, "session.get", json!({"ref": "nosuch"}));
    assert!(got["error"]["message"].is_string(), "{got}");
    // Every forbidden family, the plugin's own lifecycle methods, and
    // methods simply not on the list: refused, with the typed code.
    for o in [
        "admin.reset",
        "mcp.call",
        "mcp.tools",
        "hook.emit",
        "web.hello",
        "web.call",
        "web.status",
        "web.start",
        "web.stop",
        "web.rotate",
        "web.pane_open",
        "web.pane_size",
        "web.pane_closed",
        "control.take",
        "control.get",
        "config.reload",
        "ui.goto",
        "ui.state",
        "tmux.reload",
        "setup.apply",
        "session.send",
        "session.context_add",
        "session.group",
        "tag.list",
        "overlord.set_model",
        "limits.resume",
        "remote.set",
        "",
    ] {
        let got = op(&r.sock, o, json!({}));
        assert_eq!(
            got["error"]["code"],
            plugin::RPC_ERR_NOT_ALLOWED,
            "{o}: {got}"
        );
    }
    // Nothing changed on the way.
    assert_eq!(
        ok(&r.sock, "session.get", json!({"ref": "alpha"}))["status"],
        "starting"
    );
}

/// A method's own error (not the allow-list's refusal).
fn method_error(got: &Value) -> String {
    assert!(got["error"].is_object(), "{got}");
    assert_ne!(got["error"]["code"], plugin::RPC_ERR_NOT_ALLOWED, "{got}");
    got["error"]["message"].as_str().unwrap_or("").to_string()
}

#[test]
fn actions_reach_their_methods() {
    let r = start();
    let get = |id: &str| ok(&r.sock, "session.get", json!({"ref": id}));
    let done = |o: &str, args: Value| {
        let got = op(&r.sock, o, args);
        assert!(got.get("error").is_none(), "{o}: {got}");
        got["result"].clone()
    };
    // Rename, describe, notes, tags, pin.
    done(
        "session.rename",
        json!({"ref": "alpha", "name": "alpha-two"}),
    );
    assert_eq!(get("alpha")["name"], "alpha-two");
    done(
        "session.describe",
        json!({"ref": "alpha", "description": " the web UI "}),
    );
    assert_eq!(get("alpha")["description"], "the web UI");
    done(
        "session.notes",
        json!({"ref": "alpha", "notes": "line one\nline two\n"}),
    );
    assert_eq!(get("alpha")["notes"], "line one\nline two");
    done(
        "session.tag",
        json!({"ref": "alpha", "add": ["ui"], "remove": ["web"]}),
    );
    assert_eq!(get("alpha")["tags"], json!(["ui"]));
    done("session.pin", json!({"ref": "alpha", "pinned": true}));
    assert_eq!(get("alpha")["pinned"], true);
    done("session.pin", json!({"ref": "alpha", "pinned": false}));
    assert_eq!(get("alpha")["pinned"], false);
    // The overlord's row stays fixed, as everywhere else.
    let got = op(
        &r.sock,
        "session.rename",
        json!({"ref": "overlord-1", "name": "x"}),
    );
    assert!(method_error(&got).contains("overlord"), "{got}");
    // Stop; an argument that isn't the op's own is dropped (the daemon
    // sets `interrupt` itself).
    let stopped = done(
        "session.stop",
        json!({"ref": "beta", "interrupt": "still_running"}),
    );
    assert_eq!(stopped["stopped"], "beta", "{stopped}");
    assert!(stopped.get("note").is_none(), "{stopped}");
    assert_eq!(get("beta")["status"], "stopped");
    // Archive and unarchive.
    done("session.archive", json!({"ref": "gamma"}));
    assert!(get("gamma")["archived_at"].is_number());
    done("session.unarchive", json!({"ref": "gamma"}));
    assert!(get("gamma")["archived_at"].is_null());
    // These start agents: here (no tmux, no agent) each reaches its method
    // and fails there.
    for (o, args) in [
        ("session.resume", json!({"ref": "beta"})),
        ("session.resume", json!({"ref": "nosuch"})),
        ("session.restart", json!({"ref": "beta"})),
        ("overlord.switch", json!({"agent": "nosuch"})),
    ] {
        method_error(&op(&r.sock, o, args));
    }
    // An archived session isn't resumed.
    done("session.archive", json!({"ref": "gamma"}));
    let got = op(&r.sock, "session.resume", json!({"ref": "gamma"}));
    assert!(method_error(&got).contains("unarchive"), "{got}");
    // Telling the overlord needs something to say (with text it would
    // start the overlord).
    let got = op(&r.sock, "overlord.ask", json!({"text": "  "}));
    assert!(method_error(&got).contains("nothing to send"), "{got}");
}

/// The details panel's op: the session as a row, the card in rlord's
/// words, sub-agents and events latest first, every tag in use (archived
/// sessions' too); the page's fixture.
#[test]
fn session_details_has_the_card_and_the_log() {
    let r = start_with(|db| {
        db.upsert_subagent(&rlord_core::types::Subagent {
            agent_id: "a1".into(),
            session_id: "alpha".into(),
            agent_type: "Explore".into(),
            description: "find the bug".into(),
            tool_use_id: None,
            spawn_depth: 1,
            background: false,
            started_at: Some(10),
            finished_at: None,
            transcript_path: None,
            result: "first line\nsecond line".into(),
            input_tokens: 0,
            output_tokens: 0,
        })
        .unwrap();
        add(db, "delta", "", None);
        db.add_tag("delta", "old").unwrap();
        db.set_archived("delta", Some(5)).unwrap();
    });
    let done = |o: &str, args: Value| {
        let got = op(&r.sock, o, args);
        assert!(got.get("error").is_none(), "{o}: {got}");
        got["result"].clone()
    };
    done(
        "session.describe",
        json!({"ref": "alpha", "description": "the details panel"}),
    );
    done("session.notes", json!({"ref": "alpha", "notes": "a\nb"}));
    let d = done("session.details", json!({"ref": "alpha"}));
    assert_eq!(d["session"]["id"], "alpha", "{d}");
    assert_eq!(d["session"]["status_label"], "starting", "{d}");
    // The card: the status in the TUI's words, the sub-agents counted.
    let card = |key: &str| {
        d["card"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["key"] == key)
            .map(|c| c["text"].as_str().unwrap().to_string())
    };
    assert_eq!(card("status").as_deref(), Some("the agent is starting."));
    assert_eq!(card("agents").as_deref(), Some("1 total · 1 running"));
    assert_eq!(card("remote"), None);
    // Sub-agents: the result's first line only.
    assert_eq!(d["subagents"][0]["agent_type"], "Explore");
    assert_eq!(d["subagents"][0]["result"], "first line");
    // Events, latest first, each payload one line.
    assert_eq!(d["events"][0]["kind"], "notes_edited", "{d}");
    assert_eq!(d["events"][1]["kind"], "described", "{d}");
    assert!(d["events"][1]["text"]
        .as_str()
        .unwrap()
        .contains("the details panel"));
    // Every tag in use, an archived session's too (the tags editor's
    // suggestions).
    let tags: Vec<&str> = d["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["tag"].as_str())
        .collect();
    assert!(tags.contains(&"web") && tags.contains(&"old"), "{tags:?}");
    // No such session: the method's error.
    method_error(&op(&r.sock, "session.details", json!({"ref": "nosuch"})));
    // A paired device asks too (the Mac app's remote page, API 4): the
    // same answer.
    let got = op_remote(&r.sock, PHONE, "session.details", json!({"ref": "alpha"}));
    assert_eq!(got["result"]["session"]["id"], d["session"]["id"], "{got}");
    assert_eq!(got["result"]["tags"], d["tags"], "{got}");
    fixture("session_details", &d);
}

/// The Groups tab's edits: the favourites in order and a rename, each
/// reaching the daemon's group methods, from a page or a device.
#[test]
fn group_ops_reach_the_group_methods() {
    let r = start();
    let done = |o: &str, args: Value| {
        let got = op(&r.sock, o, args);
        assert!(got.get("error").is_none(), "{o}: {got}");
        got["result"].clone()
    };
    let got = done("tag.order", json!({"order": ["web", "wip"]}));
    assert_eq!(got["order"], json!(["web", "wip"]));
    let groups = |r: &Running| {
        let snap = op(&r.sock, "snapshot", json!({"view": {}}))["result"].clone();
        snap["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                (
                    g["tag"].as_str().unwrap().to_string(),
                    g["favourite"] == true,
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(groups(&r)[0], ("web".to_string(), true));
    assert_eq!(groups(&r)[1], ("wip".to_string(), true));
    let got = done("tag.rename", json!({"from": "web", "to": "site"}));
    assert_eq!(got["sessions"], 2, "{got}");
    assert_eq!(
        ok(&r.sock, "session.get", json!({"ref": "alpha"}))["tags"],
        json!(["site"])
    );
    // A group is one word: the method says so.
    let got = op(
        &r.sock,
        "tag.rename",
        json!({"from": "site", "to": "two words"}),
    );
    assert!(method_error(&got).contains("one word"), "{got}");
    // From a paired device (the Mac app's remote page) with typing
    // allowed: the same edits.
    typing(&r.sock);
    let got = op_remote(&r.sock, PHONE, "tag.order", json!({"order": ["wip"]}));
    assert_eq!(got["result"]["order"], json!(["wip"]), "{got}");
    let got = op_remote(
        &r.sock,
        PHONE,
        "tag.rename",
        json!({"from": "site", "to": "www"}),
    );
    assert_eq!(got["result"]["sessions"], 2, "{got}");
    assert_eq!(
        ok(&r.sock, "session.get", json!({"ref": "alpha"}))["tags"],
        json!(["www"])
    );
}

/// The page's list of ops (`crates/web/ui/src/proto.ts`, `OPS`) is the
/// daemon's: a button can't send an op the daemon refuses, and an op added
/// here is typed there.
#[test]
fn the_pages_ops_are_the_daemons() {
    let proto = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../web/ui/src/proto.ts"
    ))
    .unwrap();
    let start = proto.find("export const OPS = [").expect("OPS in proto.ts");
    let body = &proto[start..];
    let body = &body[..body.find("] as const").expect("end of OPS")];
    let page: Vec<&str> = body.split('"').skip(1).step_by(2).collect();
    let daemon: Vec<&str> = rlord_daemon::web::OPS.iter().map(|o| o.op).collect();
    assert_eq!(page, daemon);
}

#[test]
fn hello_refuses_another_protocol() {
    let r = start();
    let hello = |p: u32| {
        raw(
            &r.sock,
            "web.hello",
            json!({"protocol": p, "version": "x", "pid": 1, "port": 0}),
        )
    };
    let got = hello(plugin::WEB_PROTOCOL);
    assert_eq!(got["result"]["protocol"], plugin::WEB_PROTOCOL, "{got}");
    assert_eq!(got["result"]["version"], env!("CARGO_PKG_VERSION"));
    // The remote API level, which the plugin puts in each device's hello.
    assert_eq!(got["result"]["api"], rlord_daemon::web::API, "{got}");
    let got = hello(plugin::WEB_PROTOCOL + 1);
    assert_eq!(got["error"]["code"], plugin::RPC_ERR_INCOMPATIBLE, "{got}");
    assert!(got["error"]["message"]
        .as_str()
        .unwrap()
        .contains("rlord web install"));
}

/// The fields of `a` and `b` agree: objects have the same keys, arrays'
/// first items agree, scalars have the same type. A null matches anything
/// (a field that may be empty). Returns where they differ.
fn shape_diff(a: &Value, b: &Value, at: &str) -> Vec<String> {
    match (a, b) {
        (Value::Null, _) | (_, Value::Null) => vec![],
        (Value::Object(x), Value::Object(y)) => {
            let mut d = vec![];
            for k in x.keys().filter(|k| !y.contains_key(*k)) {
                d.push(format!("{at}.{k}: only in the daemon's"));
            }
            for k in y.keys().filter(|k| !x.contains_key(*k)) {
                d.push(format!("{at}.{k}: only in the fixture"));
            }
            for (k, v) in x {
                if let Some(w) = y.get(k) {
                    d.extend(shape_diff(v, w, &format!("{at}.{k}")));
                }
            }
            d
        }
        (Value::Array(x), Value::Array(y)) => match (x.first(), y.first()) {
            (Some(v), Some(w)) => shape_diff(v, w, &format!("{at}[0]")),
            _ => vec![],
        },
        (Value::Bool(_), Value::Bool(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::String(_), Value::String(_)) => vec![],
        _ => vec![format!("{at}: {a} vs {b}")],
    }
}

#[test]
fn snapshot_has_the_pages_shape_and_says_unchanged() {
    let r = start();
    let snap = op(&r.sock, "snapshot", json!({"view": {"archived": "live"}}))["result"].clone();
    if std::env::var("RLORD_UPDATE_FIXTURES").as_deref() == Ok("1") {
        std::fs::create_dir_all(Path::new(FIXTURE).parent().unwrap()).unwrap();
        let text = serde_json::to_string_pretty(&snap).unwrap() + "\n";
        std::fs::write(FIXTURE, text).unwrap();
    }
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(FIXTURE).expect("the snapshot fixture"))
            .unwrap();
    let diff = shape_diff(&snap, &fixture, "snapshot");
    assert!(
        diff.is_empty(),
        "the snapshot changed shape: update crates/web/ui/src/proto.ts, then \
         RLORD_UPDATE_FIXTURES=1 cargo test -p robot-overlord-daemon --test web_api\n{}",
        diff.join("\n")
    );
    // What it holds: the rows (no overlord), labels, groups in their
    // order with counts and favourites, the overlord with its roster.
    let ids: Vec<&str> = snap["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 3, "{ids:?}");
    assert!(!ids.contains(&"overlord-1"));
    assert_eq!(snap["rows"][0]["status_label"], "starting");
    let groups: Vec<(String, u64, bool)> = snap["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["label"].as_str().unwrap().to_string(),
                g["count"].as_u64().unwrap(),
                g["favourite"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [
            ("#wip".to_string(), 1, true),
            ("#web".to_string(), 2, false),
            ("untagged".to_string(), 1, false),
        ]
    );
    assert_eq!(snap["overlord"]["id"], "overlord-1");
    assert!(snap["overlord"]["overlords"].as_array().unwrap().len() >= 2);
    assert!(snap["statuses"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["status"] == "waiting_input" && s["label"] == "needs you"));
    // The same rev again: nothing to send.
    let rev = snap["rev"].as_str().unwrap();
    let again = op(&r.sock, "snapshot", json!({"view": {}, "rev": rev}))["result"].clone();
    assert_eq!(again, json!({"unchanged": true, "rev": rev}));
    // A view is a session.list query.
    let tagged = op(&r.sock, "snapshot", json!({"view": {"tag": "wip"}}))["result"].clone();
    assert_eq!(tagged["rows"].as_array().unwrap().len(), 1);
    // The filter box's text takes the TUI's tokens; the rest is free text.
    let ids = |search: &str| -> Vec<String> {
        let s = op(&r.sock, "snapshot", json!({"view": {"search": search}}))["result"].clone();
        let mut v: Vec<String> = s["rows"]
            .as_array()
            .unwrap_or_else(|| panic!("{search}: {s}"))
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    };
    assert_eq!(ids("tag:wip"), ["beta"]);
    assert_eq!(ids("tag:web alpha"), ["alpha"]);
    assert_eq!(ids("status:starting"), ["alpha", "beta", "gamma"]);
    assert_eq!(ids("status:turn"), Vec::<String>::new());
    assert_eq!(ids("status:bg,limited"), Vec::<String>::new());
    assert_eq!(ids("gamma"), ["gamma"]);
    let bad = op(&r.sock, "snapshot", json!({"view": "everything"}));
    assert!(bad["error"].is_object(), "{bad}");
}

#[test]
fn rev_moves_on_a_change_and_never_repeats_across_a_restart() {
    let r = start();
    let rev0 = r.daemon.rev();
    ok(
        &r.sock,
        "session.describe",
        json!({"ref": "alpha", "description": "first"}),
    );
    let rev1 = r.daemon.rev();
    assert_ne!(rev0, rev1);
    let snap = op(&r.sock, "snapshot", json!({"rev": rev0}))["result"].clone();
    assert_eq!(snap["rev"], rev1.as_str());
    assert!(snap.get("unchanged").is_none());
    // A read changes nothing.
    ok(&r.sock, "session.list", json!({}));
    assert_eq!(r.daemon.rev(), rev1);
    // Another daemon (a restart): same count, another rev.
    let other = start();
    assert_ne!(other.daemon.rev(), rev0);
    assert_ne!(other.daemon.rev().split('-').next(), rev0.split('-').next());
}

#[test]
fn web_subscribe_coalesces_changes_and_carries_the_rev() {
    let r = start();
    let s = UnixStream::connect(&r.sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut w = s.try_clone().unwrap();
    writeln!(w, "{}", json!({"id": 1, "method": "web.subscribe"})).unwrap();
    let mut lines = BufReader::new(s).lines();
    let ack: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(ack["result"]["subscribed"], true);
    assert_eq!(ack["result"]["rev"], r.daemon.rev().as_str());
    // Then who holds which pane now (nobody).
    let control: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(
        control,
        json!({"notify": "control", "seq": 0, "sessions": {}})
    );
    // A burst of changes (more than the channel holds, so the subscriber
    // lags too).
    let began = Instant::now();
    for i in 0..100 {
        ok(
            &r.sock,
            "session.describe",
            json!({"ref": "alpha", "description": format!("d{i}")}),
        );
    }
    let last = r.daemon.rev();
    let mut got: Vec<Value> = vec![];
    while got.last().map(|v| v["rev"] != last.as_str()) != Some(false) {
        let line = lines
            .next()
            .expect("stream open")
            .expect("a notify in time");
        let v: Value = serde_json::from_str(&line).unwrap();
        // After a lag the control map comes again (lines were lost).
        if v["notify"] == "control" {
            assert_eq!(v, json!({"notify": "control", "seq": 0, "sessions": {}}));
            continue;
        }
        got.push(v);
    }
    let took = began.elapsed();
    // Folded: at most one notice per 100 ms (plus the first, sent at
    // once), each `changed` with a rev, the last with the final rev.
    let most = took.as_millis() / 100 + 2;
    assert!(
        got.len() as u128 <= most,
        "{} notices in {took:?}",
        got.len()
    );
    for v in &got {
        assert_eq!(v["notify"], "changed", "{v}");
        assert!(v["rev"].is_string(), "{v}");
    }
}

/// The plugin's own relay status moves the rev, marked `relay` so the
/// plugin wakes no device for it; any other change folded in with it
/// unmarks it.
#[test]
fn web_subscribe_marks_a_relay_status_change() {
    let r = start();
    let s = UnixStream::connect(&r.sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut w = s.try_clone().unwrap();
    writeln!(w, "{}", json!({"id": 1, "method": "web.subscribe"})).unwrap();
    let mut lines = BufReader::new(s).lines();
    lines.next().unwrap().unwrap();
    let mut until_rev = |rev: String| -> Value {
        loop {
            let v: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            if v["rev"] == rev.as_str() {
                return v;
            }
        }
    };
    let state =
        |connected: bool| json!({"relay": "https://relay.example.com", "connected": connected});
    ok(&r.sock, "web.remote_state", state(true));
    let v = until_rev(r.daemon.rev());
    assert_eq!(v["relay"], true, "{v}");
    // The same state again: nothing moved.
    let rev = r.daemon.rev();
    ok(&r.sock, "web.remote_state", state(true));
    assert_eq!(r.daemon.rev(), rev);
    ok(
        &r.sock,
        "session.describe",
        json!({"ref": "alpha", "description": "d"}),
    );
    let v = until_rev(r.daemon.rev());
    assert!(v.get("relay").is_none(), "{v}");
    // Both, folded or not: the last notice isn't marked.
    ok(&r.sock, "web.remote_state", state(false));
    ok(
        &r.sock,
        "session.describe",
        json!({"ref": "alpha", "description": "e"}),
    );
    let v = until_rev(r.daemon.rev());
    assert!(v.get("relay").is_none(), "{v}");
}

/// A local page's pane socket opening a pane: the daemon resolves the
/// target and starts nothing.
#[test]
fn pane_open_finds_the_pane_and_starts_nothing() {
    let r = start();
    let open = |target: &str| {
        raw(
            &r.sock,
            "web.pane_open",
            json!({"target": target, "surface": "page:p1-aa", "cols": 80, "rows": 24}),
        )
    };
    let o = open("overlord")["result"].clone();
    assert_eq!(o["id"], "overlord-1");
    assert_eq!(o["overlord"], true);
    assert_eq!(o["tmux_session"], "overlord-rlord");
    // (No tmux server here: not running, nothing started, nobody holds
    // it, and it would attach at its own size.)
    assert_eq!(
        (
            o["running"].clone(),
            o["control"].clone(),
            o["cols"].clone(),
            o["rows"].clone()
        ),
        (json!(false), json!(false), json!(80), json!(24)),
        "{o}"
    );
    assert!(o["window"].is_null(), "{o}");
    let a = open("alpha")["result"].clone();
    assert_eq!(
        (a["id"].as_str(), a["running"].as_bool()),
        (Some("alpha"), Some(false))
    );
    assert!(a["tmux_session"].is_null());
    let missing = open("nosuch");
    assert!(missing["error"].is_object(), "{missing}");
    // A bad surface or size: the plugin's mistake.
    for p in [
        json!({"target": "beta", "surface": "phone:x", "cols": 80, "rows": 24}),
        json!({"target": "beta", "surface": "page:p1", "cols": 1, "rows": 24}),
        json!({"target": "beta", "surface": "page:p1", "cols": 80}),
    ] {
        let got = raw(&r.sock, "web.pane_open", p.clone());
        assert_eq!(
            got["error"]["code"],
            plugin::RPC_ERR_BAD_REQUEST,
            "{p}: {got}"
        );
    }
    let rev = r.daemon.rev();
    open("beta");
    assert_eq!(
        r.daemon.rev(),
        rev,
        "opening a stopped pane changed something"
    );
    assert_eq!(
        ok(&r.sock, "session.get", json!({"ref": "overlord-1"}))["status"],
        "starting"
    );
    // Size and close of a pane nobody holds: nothing to do.
    let s = ok(
        &r.sock,
        "web.pane_size",
        json!({"target": "beta", "surface": "page:p1-aa", "cols": 90, "rows": 30}),
    );
    assert_eq!(s, json!({"control": false}));
    ok(
        &r.sock,
        "web.pane_closed",
        json!({"target": "beta", "surface": "page:p1-aa"}),
    );
    assert_eq!(r.daemon.rev(), rev);
}

/// A browser request from page `page` (the plugin stamps the id).
fn op_from(sock: &Path, page: &str, op: &str, args: Value) -> Value {
    raw(
        sock,
        "web.call",
        json!({"op": op, "args": args, "via": "local", "page": page}),
    )
}

fn ui_state(sock: &Path) -> Value {
    ok(sock, "ui.state", json!({}))
}

/// Slice 2: the plugin names the open pages, each reports what it shows,
/// and with no terminal (no tmux here) the page is where UI commands go.
#[test]
fn pages_register_report_and_drop() {
    let r = start();
    // No page, no terminal.
    let s = ui_state(&r.sock);
    assert_eq!((&s["target"], &s["web"]), (&json!("none"), &Value::Null));
    ok(
        &r.sock,
        "web.pages",
        json!({"pages": ["p1-aaaa", "p2-bbbb"]}),
    );
    let s = ui_state(&r.sock);
    assert_eq!(s["target"], "web");
    // Neither used yet: the newest.
    assert_eq!(s["web"]["pages"], 2);
    assert_eq!(s["web"]["showing"]["kind"], "session_list");
    // p1 reports a session, its view and a form, with input: it is the
    // most recent now.
    let rep = op_from(
        &r.sock,
        "p1-aaaa",
        "page.report",
        json!({"route": {"kind": "session", "id": "alpha"},
               "view": {"query": "tag:web", "sort": "name"},
               "visible": true, "form": "describe", "input": true,
               // Not the browser's to set: dropped.
               "page": "p2-bbbb", "last_input": 1}),
    );
    assert!(rep["error"].is_null(), "{rep}");
    let s = ui_state(&r.sock);
    assert_eq!(
        s["web"]["showing"],
        json!({"kind": "session", "id": "alpha", "name": "alpha"})
    );
    assert_eq!(
        (&s["web"]["visible"], &s["web"]["form"]),
        (&json!(true), &json!("describe"))
    );
    assert_eq!(s["current_view"]["query"], "tag:web");
    assert_eq!(s["current_view"]["sort"], "name");
    assert_eq!(s["current_view"]["tab"], "sessions");
    // A bad route or form is refused; a page that isn't open can't report.
    let bad = op_from(
        &r.sock,
        "p1-aaaa",
        "page.report",
        json!({"route": {"kind": "admin"}}),
    );
    assert!(bad["error"].is_object(), "{bad}");
    let bad = op_from(
        &r.sock,
        "p1-aaaa",
        "page.report",
        json!({"form": "anything"}),
    );
    assert!(bad["error"].is_object(), "{bad}");
    let bad = op_from(&r.sock, "p9-zzzz", "page.report", json!({"visible": true}));
    assert!(bad["error"].is_object(), "{bad}");
    // A user-driven op from p2 makes it the most recent (a second later:
    // whole seconds); a look-up doesn't.
    std::thread::sleep(Duration::from_millis(1100));
    op_from(&r.sock, "p2-bbbb", "snapshot", json!({}));
    assert_eq!(ui_state(&r.sock)["web"]["form"], "describe");
    op_from(
        &r.sock,
        "p2-bbbb",
        "session.pin",
        json!({"ref": "gamma", "pinned": true}),
    );
    let s = ui_state(&r.sock);
    assert_eq!(
        (&s["web"]["showing"]["kind"], &s["web"]["form"]),
        (&json!("session_list"), &Value::Null)
    );
    // p2 closes: p1 again. Then both.
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    assert_eq!(ui_state(&r.sock)["web"]["form"], "describe");
    ok(&r.sock, "web.pages", json!({"pages": []}));
    assert_eq!(ui_state(&r.sock)["target"], "none");
}

/// The pages go when the plugin's `web.subscribe` stream does.
#[test]
fn pages_go_with_the_plugin() {
    let r = start();
    let s = UnixStream::connect(&r.sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut w = s.try_clone().unwrap();
    writeln!(w, "{}", json!({"id": 1, "method": "web.subscribe"})).unwrap();
    let mut lines = BufReader::new(s).lines();
    lines.next().unwrap().unwrap();
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    assert_eq!(ui_state(&r.sock)["target"], "web");
    drop(lines);
    drop(w);
    // (The daemon finds the stream gone on its next write.)
    let start = Instant::now();
    loop {
        ok(
            &r.sock,
            "session.describe",
            json!({"ref": "alpha", "description": "x"}),
        );
        if ui_state(&r.sock)["target"] == "none" {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "pages kept");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The overlord's tool call, as `rlord mcp --overlord` makes it.
fn tool(sock: &Path, name: &str, args: Value) -> Value {
    raw(
        sock,
        "mcp.call",
        json!({"name": name, "arguments": args, "overlord": true}),
    )
}

/// The plugin's `web.subscribe` stream: its UI lines, read as they come.
struct WebStream {
    lines: std::io::Lines<BufReader<UnixStream>>,
    _w: UnixStream,
}

impl WebStream {
    fn open(sock: &Path) -> WebStream {
        let s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut w = s.try_clone().unwrap();
        writeln!(w, "{}", json!({"id": 1, "method": "web.subscribe"})).unwrap();
        let mut lines = BufReader::new(s).lines();
        lines.next().unwrap().unwrap();
        WebStream { lines, _w: w }
    }

    /// The next UI command (changes skipped).
    fn next_ui(&mut self) -> Value {
        loop {
            let l = self.lines.next().expect("open").expect("a line in time");
            let v: Value = serde_json::from_str(&l).unwrap();
            if v["notify"] == "ui" {
                return v;
            }
        }
    }
}

/// With only a web page open (no tmux here), the overlord's UI tools land
/// on it: each puts its command, addressed to the page, on the plugin's
/// stream and says `on: "web"`. With no page either, they fail naming
/// both ways in.
#[test]
fn the_overlords_ui_tools_land_on_a_page() {
    let r = start();
    for (name, args) in [
        ("show_list", json!({})),
        ("set_list_view", json!({"query": "tag:web"})),
        ("goto_session", json!({"session": "alpha"})),
        ("open_keys", json!({})),
    ] {
        let got = tool(&r.sock, name, args);
        let e = method_error(&got);
        assert!(
            e.contains("rlord web") && e.contains("terminal"),
            "{name}: {e}"
        );
    }
    let mut stream = WebStream::open(&r.sock);
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    let on_web = |got: &Value, name: &str| {
        assert!(got["error"].is_null(), "{name}: {got}");
        let t = got["result"].clone();
        assert_eq!(t["on"], "web", "{name}: {t}");
        t
    };
    on_web(&tool(&r.sock, "show_list", json!({})), "show_list");
    let c = stream.next_ui();
    assert_eq!(
        (&c["page"], &c["cmd"]),
        (&json!("p1-aaaa"), &json!({"cmd": "show_list"}))
    );

    // set_list_view starts from the page's view and leaves the TUI's alone.
    op_from(
        &r.sock,
        "p1-aaaa",
        "page.report",
        json!({"view": {"sort": "name", "tab": "groups"}}),
    );
    let t = on_web(
        &tool(
            &r.sock,
            "set_list_view",
            json!({"query": "tag:web", "select": "beta"}),
        ),
        "set_list_view",
    );
    assert_eq!(
        (&t["view"]["sort"], &t["view"]["tab"]),
        (&json!("name"), &json!("groups"))
    );
    let c = stream.next_ui();
    assert_eq!(c["cmd"]["cmd"], "set_view");
    assert_eq!(c["cmd"]["view"]["query"], "tag:web");
    assert_eq!(c["cmd"]["select"], "beta");
    assert_eq!(stream.next_ui()["cmd"]["cmd"], "show_list");
    let s = ui_state(&r.sock);
    assert_eq!(s["current_view"]["query"], "tag:web");
    // ... show: false sends the view only.
    tool(
        &r.sock,
        "set_list_view",
        json!({"sort": "state", "show": false}),
    );
    let c = stream.next_ui();
    assert_eq!(c["cmd"]["view"]["sort"], "state");
    tool(&r.sock, "show_list", json!({}));
    assert_eq!(stream.next_ui()["cmd"]["cmd"], "show_list");

    // set_code_folder: without a folder it saves nothing and suggests;
    // with one it saves (its checks are setup.rs's) and tells the page.
    let config = CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    let t = tool(&r.sock, "set_code_folder", json!({"repo_roots": []}))["result"].clone();
    assert_eq!(t["saved"], false, "{t}");
    assert!(t.get("suggestion").is_some(), "{t}");
    let code = env().join("home").join("tool-code");
    let e = method_error(&tool(
        &r.sock,
        "set_code_folder",
        json!({"code_dir": code.to_str().unwrap()}),
    ));
    assert!(e.contains("create it?"), "{e}");
    let e = method_error(&tool(
        &r.sock,
        "set_code_folder",
        json!({"code_dir": env().join("home").to_str().unwrap()}),
    ));
    assert!(e.contains("whole home folder"), "{e}");
    let t = on_web(
        &tool(
            &r.sock,
            "set_code_folder",
            json!({"code_dir": code.to_str().unwrap(), "create": true, "repo_roots": []}),
        ),
        "set_code_folder",
    );
    assert_eq!(
        (t["saved"].as_bool(), t["created"].as_bool()),
        (Some(true), Some(true)),
        "{t}"
    );
    assert_eq!(t["changed"][0], "code_dir", "{t}");
    assert!(code.is_dir());
    let c = stream.next_ui();
    assert_eq!(c["page"], "p1-aaaa");
    assert_eq!(c["cmd"]["cmd"], "notice");
    assert_eq!(
        c["cmd"]["text"],
        "code folder: ~/tool-code · the repo finder scans it"
    );
    drop(config);

    // The key screen: read-only in the page, and the answer says so.
    let t = on_web(
        &tool(&r.sock, "open_keys", json!({"key": "keys.quit"})),
        "open_keys",
    );
    assert!(t["note"].as_str().unwrap().contains("read-only"), "{t}");
    let c = stream.next_ui();
    assert_eq!(c["cmd"], json!({"cmd": "keys", "row": "keys.quit"}));
    // A page can read the keys.
    let k = op_from(&r.sock, "p1-aaaa", "keys.list", json!({}));
    assert!(
        k["result"]["keys"]
            .as_array()
            .is_some_and(|a| !a.is_empty()),
        "{k}"
    );
    // The page binds its keys from these (`keymap.ts`), the page's own
    // three (`[web]`) among them, defaults unchanged.
    let spec = |id: &str| {
        k["result"]["keys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .map(|r| (r["spec"].clone(), r["where"].clone()))
    };
    assert_eq!(
        spec("web.switcher"),
        Some((json!("alt-k"), json!("web page")))
    );
    assert_eq!(spec("web.previous_session").unwrap().0, "alt-l");
    assert_eq!(spec("web.next_waiting").unwrap().0, "alt-j");
    fixture("keys_list", &k["result"]);

    // The terminal's colours in rlord's theme (the demo's default, the
    // rlord family: both variants, following the system).
    let t = op_from(&r.sock, "p1-aaaa", "term.theme", json!({}))["result"].clone();
    assert_eq!(t["theme"], "rlord");
    assert_eq!(t["follows"], true);
    assert_eq!(t["dark"]["name"], "rlord-dark");
    assert_eq!(t["light"]["name"], "rlord-light");
    assert_eq!(t["dark"]["colors"]["background"], "#0d0d10");
    // The same table as the TUI's (`Palette::terminal`).
    let light = rlord_core::themes::resolve("rlord", false).terminal();
    for (k, v) in light {
        assert_eq!(t["light"]["colors"][k], v, "{k}");
    }
    // The page around it, from the same palette (`Palette::page`).
    for (k, v) in rlord_core::themes::resolve("rlord", false).page() {
        assert_eq!(t["light"]["page"][k], v, "{k}");
    }
    assert_eq!(t["dark"]["page"]["bg"], "#121214");
    fixture("term_theme", &t);

    // get_ui_state names the screen.
    let t = tool(&r.sock, "get_ui_state", json!({}))["result"].clone();
    assert_eq!(t["target"], "web");
    assert_eq!(t["web"]["open"], true);
}

/// The filter box's text, sent as `query` (the TUI's view shape), filters
/// as `list_sessions` does; the page's own default view comes from the
/// daemon.
#[test]
fn snapshot_takes_query_and_the_default_view() {
    let r = start();
    let ids = |view: Value| -> Vec<String> {
        let s = op(&r.sock, "snapshot", json!({"view": view}))["result"].clone();
        let mut v: Vec<String> = s["rows"]
            .as_array()
            .unwrap_or_else(|| panic!("{s}"))
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    };
    let listed = |q: &str| -> Vec<String> {
        let got = tool(&r.sock, "list_sessions", json!({"query": q}))["result"].clone();
        let rows = got
            .as_array()
            .cloned()
            .or_else(|| got["sessions"].as_array().cloned())
            .unwrap_or_else(|| panic!("{got}"));
        let mut v: Vec<String> = rows
            .iter()
            .filter_map(|r| r["id"].as_str().map(str::to_string))
            .collect();
        v.sort();
        v
    };
    for q in [
        "tag:web status:starting",
        "tag:wip",
        "tag:web status:turn",
        "gamma",
    ] {
        assert_eq!(ids(json!({"query": q, "usage": null})), listed(q), "{q}");
    }
    assert_eq!(ids(json!({"query": "tag:wip"})), ["beta"]);
    let v = op(&r.sock, "view.default", json!({}))["result"].clone();
    assert_eq!(
        (&v["sort"], &v["tab"]),
        (&json!("updated"), &json!("sessions"))
    );
}

/// `crates/web/ui/test/fixtures/<name>.json`: written from `got` with
/// `RLORD_UPDATE_FIXTURES=1`, else `got` must have its shape. The page's
/// types are checked against these files (`fixture.test.ts`).
fn fixture(name: &str, got: &Value) {
    let path = PathBuf::from(FIXTURE).with_file_name(format!("{name}.json"));
    if std::env::var("RLORD_UPDATE_FIXTURES").as_deref() == Ok("1") {
        // (This machine's scratch folder: not in a committed file.)
        let text = serde_json::to_string_pretty(got)
            .unwrap()
            .replace(env().to_str().unwrap(), "/scratch");
        std::fs::write(&path, text + "\n").unwrap();
    }
    let want: Value = serde_json::from_str(
        &std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("fixture {}", path.display())),
    )
    .unwrap();
    let diff = shape_diff(got, &want, name);
    assert!(
        diff.is_empty(),
        "{name} changed shape: update crates/web/ui/src/proto.ts, then \
         RLORD_UPDATE_FIXTURES=1 cargo test -p robot-overlord-daemon --test web_api\n{}",
        diff.join("\n")
    );
}

/// The forms' ops: each reaches its function with only its arguments,
/// and their answers (and one of each UI command) are the page's
/// fixtures.
#[test]
fn the_forms_ops_and_fixtures() {
    let r = start();
    let res = |o: &str, args: Value| {
        let got = op(&r.sock, o, args);
        assert!(got["error"].is_null(), "{o}: {got}");
        got["result"].clone()
    };
    let defaults = res("form.defaults", json!({"no_listing": false}));
    assert!(
        defaults["agents"].is_object() || defaults["agents"].is_array(),
        "{defaults}"
    );
    fixture("form_defaults", &defaults);
    // A repo for the finder to find (a folder with `.git`: no git here).
    std::fs::create_dir_all(env().join("home/src/demo/.git")).unwrap();
    let mut repos = res("form.repos", json!({}));
    let began = Instant::now();
    while repos["repos"].as_array().is_none_or(Vec::is_empty)
        && began.elapsed() < Duration::from_secs(5)
    {
        std::thread::sleep(Duration::from_millis(50));
        repos = res("form.repos", json!({}));
    }
    assert!(repos["repos"][0]["path"].is_string(), "{repos}");
    fixture("form_repos", &repos);
    let setup = res("form.setup", json!({"launch_dir": "/etc"}));
    assert!(setup["status"]["needed"].is_boolean(), "{setup}");
    assert!(setup["suggest"].is_object(), "{setup}");
    fixture("form_setup", &setup);

    // The launches and the requests reach their methods (no tmux or
    // overlord here: they fail there, not at the allow-list).
    for (o, args) in [
        ("session.fork", json!({"ref": "alpha"})),
        (
            "overlord.new_session",
            json!({"description": "a thing", "project": "/tmp"}),
        ),
        (
            "overlord.setup_request",
            json!({"description": "my code is in ~/src"}),
        ),
    ] {
        method_error(&op(&r.sock, o, args));
    }
    // One of each UI command, as a page gets them.
    let mut stream = WebStream::open(&r.sock);
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    let mut cmds = serde_json::Map::new();
    let mut take = |stream: &mut WebStream, want: &str| {
        let c = stream.next_ui();
        assert_eq!(c["cmd"]["cmd"], want, "{c}");
        cmds.insert(want.to_string(), c["cmd"].clone());
    };
    tool(&r.sock, "show_list", json!({}));
    take(&mut stream, "show_list");
    tool(
        &r.sock,
        "set_list_view",
        json!({"query": "tag:web", "select": "alpha", "show": false}),
    );
    take(&mut stream, "set_view");
    tool(&r.sock, "open_keys", json!({"key": "keys.quit"}));
    take(&mut stream, "keys");
    // goto (the session isn't running and can't be started here, so the
    // command is written as goto_session sends it) and the notice.
    cmds.insert(
        "goto".into(),
        json!({"cmd": "goto", "id": "alpha", "overlord": false}),
    );
    cmds.insert(
        "notice".into(),
        json!({"cmd": "notice", "text": "code folder: ~/ko · the repo finder scans it"}),
    );
    fixture("ui_cmds", &Value::Object(cmds));
}

// ---- slice 3: remote access ----

/// A paired device's request, as the plugin passes it on.
fn op_remote(sock: &Path, device: &str, op: &str, args: Value) -> Value {
    raw(
        sock,
        "web.call",
        json!({"op": op, "args": args, "via": "remote", "device": device}),
    )
}

fn not_allowed(got: &Value) -> String {
    assert_eq!(got["error"]["code"], plugin::RPC_ERR_NOT_ALLOWED, "{got}");
    got["error"]["message"].as_str().unwrap().to_string()
}

/// Every `web.call` says who asked; a device reaches only the ops marked
/// `remote`, with only their arguments, and never as a page.
#[test]
fn a_device_reaches_only_the_remote_ops() {
    let r = start();
    typing(&r.sock);
    // No `via`, another one, or a device without its id: refused.
    for params in [
        json!({"op": "session.get", "args": {"ref": "alpha"}}),
        json!({"op": "session.get", "args": {"ref": "alpha"}, "via": "phone"}),
        json!({"op": "session.get", "args": {"ref": "alpha"}, "via": "remote"}),
        json!({"op": "session.get", "args": {"ref": "alpha"}, "via": "remote", "device": ""}),
    ] {
        let m = not_allowed(&raw(&r.sock, "web.call", params.clone()));
        assert!(m.contains("via"), "{params}: {m}");
    }
    // Each local-only op: refused from a device, before anything runs.
    let local: Vec<&str> = rlord_daemon::web::OPS
        .iter()
        .filter(|o| !o.remote)
        .map(|o| o.op)
        .collect();
    assert_eq!(
        local,
        [
            "device.list",
            "device.pair",
            "device.pair_cancel",
            "device.confirm",
            "device.reject",
            "device.revoke",
            "device.input",
            "update.notice",
        ]
    );
    for o in &local {
        let m = not_allowed(&op_remote(&r.sock, "ab12cd34", o, json!({})));
        assert!(m.contains("remote device"), "{o}: {m}");
    }
    // Each remote op reaches its method (here, with nothing to run, many
    // fail there: never at the allow-list).
    for o in rlord_daemon::web::OPS.iter().filter(|o| o.remote) {
        let got = op_remote(&r.sock, "ab12cd34", o.op, json!({}));
        assert_ne!(
            got["error"]["code"],
            plugin::RPC_ERR_NOT_ALLOWED,
            "{}: {got}",
            o.op
        );
    }
    let got = op_remote(&r.sock, "ab12cd34", "session.get", json!({"ref": "alpha"}));
    assert_eq!(got["result"]["id"], "alpha", "{got}");
    let got = op_remote(
        &r.sock,
        "ab12cd34",
        "session.describe",
        json!({"ref": "alpha", "description": "from the phone"}),
    );
    assert!(got["error"].is_null(), "{got}");
    assert_eq!(
        ok(&r.sock, "session.get", json!({"ref": "alpha"}))["description"],
        "from the phone"
    );
    // Only its arguments: the daemon's own `interrupt` is dropped.
    let stopped = op_remote(
        &r.sock,
        "ab12cd34",
        "session.stop",
        json!({"ref": "beta", "interrupt": "still_running"}),
    );
    assert_eq!(stopped["result"]["stopped"], "beta", "{stopped}");
    assert!(stopped["result"].get("note").is_none(), "{stopped}");
    // A device's snapshot has no relay state; a page's has.
    let snap = op_remote(&r.sock, "ab12cd34", "snapshot", json!({}))["result"].clone();
    assert!(
        snap["rows"].is_array() && snap.get("relay").is_none(),
        "{snap}"
    );
    let snap = op(&r.sock, "snapshot", json!({}))["result"].clone();
    assert_eq!(snap["relay"]["devices"], 1, "{snap}");

    // A device is never a page: a page id passed along is ignored, and
    // its ops don't count as use of that page.
    ok(
        &r.sock,
        "web.pages",
        json!({"pages": ["p1-aaaa", "p2-bbbb"]}),
    );
    op_from(
        &r.sock,
        "p1-aaaa",
        "page.report",
        json!({"form": "describe", "input": true}),
    );
    std::thread::sleep(Duration::from_millis(1100));
    let got = raw(
        &r.sock,
        "web.call",
        json!({"op": "session.pin", "args": {"ref": "gamma", "pinned": true},
               "via": "remote", "device": "ab12cd34", "page": "p2-bbbb"}),
    );
    assert!(got["error"].is_null(), "{got}");
    assert_eq!(ui_state(&r.sock)["web"]["form"], "describe");
}

/// The user's relay commands are the socket's alone: no op names them, no
/// MCP tool reaches them, and `relay.` is a forbidden family.
#[test]
fn relay_commands_are_the_users_only() {
    let r = start();
    for m in [
        "relay.status",
        "relay.setup",
        "relay.pair",
        "relay.pair_cancel",
        "relay.confirm",
        "relay.reject",
        "relay.devices",
        "relay.revoke",
        "relay.disable",
    ] {
        not_allowed(&op(&r.sock, m, json!({})));
        not_allowed(&op_remote(&r.sock, "ab12cd34", m, json!({})));
        let got = tool(&r.sock, m, json!({}));
        assert!(got["error"].is_object(), "{m}: {got}");
    }
    // No tool's code names one (the tools reach methods through
    // `Daemon::rpc`, which has none of them either: a unit test).
    let mcp = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/mcp.rs")).unwrap();
    assert!(!mcp.contains("\"relay."), "mcp.rs names a relay.* method");
    let tools = ok(&r.sock, "mcp.tools", json!({"overlord": true}));
    assert!(!tools.to_string().contains("relay."), "{tools}");
    // The socket answers them. With no plugin: what to install.
    let st = ok(&r.sock, "relay.status", json!({}));
    assert_eq!(
        (&st["enabled"], &st["reported"], &st["plugin"]["installed"]),
        (&json!(false), &json!(false), &json!(false)),
        "{st}"
    );
    let e = method_error(&raw(&r.sock, "relay.confirm", json!({"code": "123456"})));
    assert!(e.contains("rlord web install"), "{e}");
    let e = method_error(&raw(&r.sock, "relay.pair", json!({})));
    assert!(e.contains("rlord relay setup"), "{e}");
}

/// A stand-in for the plugin: subscribes, answers each relay command it
/// is sent with `answer`, and records them.
struct FakePlugin {
    seen: std::sync::mpsc::Receiver<Value>,
    _thread: std::thread::JoinHandle<()>,
}

impl FakePlugin {
    fn start(sock: &Path, answer: fn(&Value) -> Value) -> FakePlugin {
        let s = UnixStream::connect(sock).unwrap();
        let mut w = s.try_clone().unwrap();
        writeln!(w, "{}", json!({"id": 1, "method": "web.subscribe"})).unwrap();
        let mut lines = BufReader::new(s).lines();
        lines.next().unwrap().unwrap();
        let (tx, seen) = std::sync::mpsc::channel();
        let sock = sock.to_path_buf();
        let thread = std::thread::spawn(move || {
            let _w = w;
            for l in lines {
                let Ok(l) = l else { return };
                let v: Value = serde_json::from_str(&l).unwrap();
                if v["notify"] != "remote" {
                    continue;
                }
                let mut reply = answer(&v["req"]);
                reply["id"] = v["id"].clone();
                let got = raw(&sock, "web.remote_reply", reply);
                assert!(got["error"].is_null(), "{got}");
                if tx.send(v).is_err() {
                    return;
                }
            }
        });
        FakePlugin {
            seen,
            _thread: thread,
        }
    }

    /// The next command it was sent (`{notify, id, req}`).
    fn next(&self) -> Value {
        self.seen.recv_timeout(Duration::from_secs(5)).unwrap()
    }
}

/// How the stand-in answers: as the protocol says (docs/working/
/// e2e-protocol.md, "Host and daemon").
fn plugin_answer(req: &Value) -> Value {
    match req["cmd"].as_str().unwrap() {
        "setup" => json!({"ok": {"origin": "https://relay.example.com",
                                 "fingerprint": "q83vEjRWeJq83vEjRWeJq83vEjRWeJq83vEjRWeJq80"}}),
        "pair" => json!({"ok": {"qr": "RLORD1:AQIDBAUGBwgJCgsMDQ4PEA", "expires": 1_900_000_000,
                                "lifetime": req["lifetime"]}}),
        "confirm" => json!({"ok": {"device": {"id": "ab12cd34ef560789", "name": "phone"}}}),
        "revoke" if req["device"] == "nosuch" => json!({"error": "no device nosuch"}),
        _ => json!({"ok": {}}),
    }
}

/// The user's commands go to the plugin on its stream and its answers
/// come back; setup and disable write `[remote]`; the page's `device.*`
/// ops take the same path.
#[test]
fn relay_commands_go_to_the_plugin_and_back() {
    let r = start();
    let _config = CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = FakePlugin::start(&r.sock, plugin_answer);
    // A TUI's stream never sees them (a setup token travels in one).
    let events = UnixStream::connect(&r.sock).unwrap();
    events
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let mut ew = events.try_clone().unwrap();
    writeln!(
        ew,
        "{}",
        json!({"id": 1, "method": "events.subscribe", "params": {"client": "tui"}})
    )
    .unwrap();
    let mut event_lines = BufReader::new(events).lines();
    event_lines.next().unwrap().unwrap();

    // Setup: forwarded as asked; the answer is written to config.toml.
    let got = ok(
        &r.sock,
        "relay.setup",
        json!({"address": " https://relay.example.com#k=q83v ", "token": "t0k"}),
    );
    assert_eq!(got["relay"], "https://relay.example.com", "{got}");
    let sent = plugin.next();
    assert!(sent["id"].is_string(), "{sent}");
    assert_eq!(
        sent["req"],
        json!({"cmd": "setup", "address": "https://relay.example.com#k=q83v", "token": "t0k",
               "reset": false})
    );
    let cfg = Config::load().unwrap();
    assert!(cfg.remote.enabled);
    assert_eq!(cfg.remote.relay, "https://relay.example.com");
    assert_eq!(
        cfg.remote.relay_key,
        "q83vEjRWeJq83vEjRWeJq83vEjRWeJq83vEjRWeJq80"
    );
    let st = ok(&r.sock, "relay.status", json!({}));
    assert_eq!(st["enabled"], true, "{st}");
    let e = method_error(&raw(&r.sock, "relay.setup", json!({})));
    assert!(e.contains("address"), "{e}");

    // Pair: the offer, with its modules for a page to draw.
    let got = ok(&r.sock, "relay.pair", json!({}));
    assert_eq!(plugin.next()["req"], json!({"cmd": "pair"}));
    assert_eq!(got["qr"], "RLORD1:AQIDBAUGBwgJCgsMDQ4PEA");
    assert_eq!(got["expires"], 1_900_000_000);
    let rows = got["qr_rows"].as_array().unwrap();
    assert!(rows.len() >= 21, "{got}");
    assert!(rows.iter().all(|r| r.as_str().unwrap().len() == rows.len()));
    // ... the same from the page's Devices view; never from a device.
    let page = op(&r.sock, "device.pair", json!({}))["result"].clone();
    assert_eq!(plugin.next()["req"], json!({"cmd": "pair"}));
    assert_eq!(page["qr_rows"], got["qr_rows"]);
    fixture("device_pair", &page);
    not_allowed(&op_remote(&r.sock, "ab12cd34", "device.pair", json!({})));
    // With a lifetime (the user's choice: how long the device stays
    // paired), from either; a bad one goes nowhere.
    ok(&r.sock, "relay.pair", json!({"lifetime": 604_800}));
    assert_eq!(
        plugin.next()["req"],
        json!({"cmd": "pair", "lifetime": 604_800})
    );
    let got = op(
        &r.sock,
        "device.pair",
        json!({"lifetime": 3600, "other": 1}),
    );
    assert!(got["error"].is_null(), "{got}");
    assert_eq!(
        plugin.next()["req"],
        json!({"cmd": "pair", "lifetime": 3600})
    );
    for bad in [json!(0), json!("7d"), json!(-1)] {
        let e = method_error(&raw(&r.sock, "relay.pair", json!({"lifetime": bad})));
        assert!(e.contains("lifetime"), "{e}");
    }
    not_allowed(&op_remote(
        &r.sock,
        "ab12cd34",
        "device.pair",
        json!({"lifetime": 60}),
    ));

    // The rest, each as the protocol names it.
    for (method, params, req) in [
        (
            "relay.pair_cancel",
            json!({}),
            json!({"cmd": "pair_cancel"}),
        ),
        (
            "relay.confirm",
            json!({"code": "012345"}),
            json!({"cmd": "confirm", "code": "012345"}),
        ),
        ("relay.reject", json!({}), json!({"cmd": "reject"})),
        (
            "relay.revoke",
            json!({"device": "ab12cd34"}),
            json!({"cmd": "revoke", "device": "ab12cd34"}),
        ),
    ] {
        ok(&r.sock, method, params);
        assert_eq!(plugin.next()["req"], req, "{method}");
    }
    let got = ok(&r.sock, "relay.confirm", json!({"code": "012345"}));
    plugin.next();
    assert_eq!(got["device"]["name"], "phone");
    // A confirm names the device the user checked, by the code it showed:
    // without one (or with something else) it is refused, never sent.
    for params in [
        json!({}),
        json!({"code": ""}),
        json!({"code": "12345"}),
        json!({"code": "12345a"}),
        json!({"code": 123456}),
    ] {
        let e = method_error(&raw(&r.sock, "relay.confirm", params.clone()));
        assert!(e.contains("code"), "{params}: {e}");
        let got = op(&r.sock, "device.confirm", params.clone());
        assert!(got["error"].is_object(), "{params}: {got}");
    }
    for (o, args, req) in [
        (
            "device.pair_cancel",
            json!({}),
            json!({"cmd": "pair_cancel"}),
        ),
        (
            "device.confirm",
            json!({"code": "654321"}),
            json!({"cmd": "confirm", "code": "654321"}),
        ),
        ("device.reject", json!({}), json!({"cmd": "reject"})),
        (
            "device.revoke",
            json!({"device": "ab12cd34", "id": "other"}),
            json!({"cmd": "revoke", "device": "ab12cd34"}),
        ),
    ] {
        let got = op(&r.sock, o, args);
        assert!(got["error"].is_null(), "{o}: {got}");
        assert_eq!(plugin.next()["req"], req, "{o}");
    }
    // The plugin's error is the command's.
    let e = method_error(&raw(&r.sock, "relay.revoke", json!({"device": "nosuch"})));
    assert!(e.contains("no device nosuch"), "{e}");
    plugin.next();
    let e = method_error(&raw(&r.sock, "relay.revoke", json!({})));
    assert!(e.contains("device id"), "{e}");
    // A late or unknown answer is refused.
    let got = raw(&r.sock, "web.remote_reply", json!({"id": "r999", "ok": {}}));
    assert!(got["error"].is_object(), "{got}");

    // Disable: the plugin closes its connection; enabled = false.
    ok(&r.sock, "relay.disable", json!({}));
    assert_eq!(plugin.next()["req"], json!({"cmd": "disable"}));
    assert!(!Config::load().unwrap().remote.enabled);
    let e = method_error(&raw(&r.sock, "relay.pair", json!({})));
    assert!(e.contains("off"), "{e}");

    for l in event_lines.by_ref() {
        let Ok(l) = l else { break };
        assert!(!l.contains("remote"), "a TUI got a relay command: {l}");
    }
}

/// A device paired since the last report, by any path, puts a notice on
/// every surface: the terminal, each page, and the other paired devices
/// with a live session. The first report after the plugin starts is no
/// news, nor is the same state again.
#[test]
fn a_new_pairing_is_told_everywhere() {
    let r = start();
    let mut stream = WebStream::open(&r.sock);
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    let state = |devices: Value| {
        json!({"relay": "https://relay.example.com", "connected": true, "devices": devices,
               "pairing": null, "pending": null})
    };
    let phone = json!({"id": PHONE, "name": "pocket", "linked": true});
    let tablet = json!({"id": "cd56", "name": "tab", "linked": false});
    // The first report: what it lists was paired before.
    ok(&r.sock, "web.remote_state", state(json!([phone.clone()])));
    ok(&r.sock, "web.remote_state", state(json!([phone.clone()])));
    // The tablet is paired: the page and the phone hear of it.
    ok(
        &r.sock,
        "web.remote_state",
        state(json!([phone.clone(), tablet.clone()])),
    );
    let mut got = [stream.next_ui(), stream.next_ui()];
    got.sort_by_key(|v| v["device"].is_null());
    let (to_device, to_page) = (&got[0], &got[1]);
    assert_eq!(to_page["page"], "p1-aaaa", "{to_page}");
    let text = to_page["cmd"]["text"].as_str().unwrap();
    assert!(
        text.contains("paired a device") && text.contains("\"tab\"") && text.contains("Devices"),
        "{text}"
    );
    assert_eq!(to_device["device"], PHONE, "{to_device}");
    assert!(to_device["n"].is_null(), "a notice isn't kept: {to_device}");
    assert!(
        to_device["cmd"]["text"]
            .as_str()
            .unwrap()
            .contains("\"tab\""),
        "{to_device}"
    );
    // The same again, or one unpaired: nothing to tell. The next notice
    // is the next pairing's.
    ok(
        &r.sock,
        "web.remote_state",
        state(json!([phone.clone(), tablet.clone()])),
    );
    ok(&r.sock, "web.remote_state", state(json!([phone.clone()])));
    ok(
        &r.sock,
        "web.remote_state",
        state(json!([phone, {"id": "ef78", "name": "laptop"}])),
    );
    let n = stream.next_ui();
    assert!(n["cmd"]["text"].as_str().unwrap().contains("laptop"), "{n}");
}

/// The plugin's mirror: kept, answered from, a change of `rev`, and a
/// notice on every surface when a device starts waiting for the user.
#[test]
fn the_mirror_and_the_confirmation_notice() {
    let r = start();
    let mut stream = WebStream::open(&r.sock);
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    // A TUI too: the terminal's surface.
    let tui = UnixStream::connect(&r.sock).unwrap();
    tui.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut tw = tui.try_clone().unwrap();
    writeln!(
        tw,
        "{}",
        json!({"id": 1, "method": "events.subscribe", "params": {"client": "tui"}})
    )
    .unwrap();
    let mut tui_lines = BufReader::new(tui).lines();
    tui_lines.next().unwrap().unwrap();
    let state = |pending: Value| {
        json!({
            "relay": "https://relay.example.com", "connected": true, "error": null,
            "devices": [{"id": "ab12cd34ef560789", "name": "phone", "paired_at": 1_800_000_000,
                         "last_seen": 1_800_000_100, "linked": true,
                         "expires_at": 1_830_000_000, "expired": false},
                        {"id": "cd34ef5607891234", "name": "old tablet",
                         "paired_at": 1_700_000_000, "last_seen": 1_700_000_100,
                         "linked": false, "expires_at": 1_700_604_800, "expired": true}],
            "pairing": {"expires": 1_800_000_300},
            "pending": pending,
        })
    };
    let rev = r.daemon.rev();
    ok(
        &r.sock,
        "web.remote_state",
        state(json!({"name": "tablet", "code": "123456", "expires": 1_800_000_120})),
    );
    assert_ne!(r.daemon.rev(), rev);
    let n = stream.next_ui();
    assert_eq!(n["page"], "p1-aaaa");
    assert_eq!(n["cmd"]["cmd"], "notice");
    let text = n["cmd"]["text"].as_str().unwrap();
    assert!(
        text.contains("\"tablet\" wants to pair. Code: 123 456.")
            && text.contains("Your device must show the same code.")
            && text.contains("Devices"),
        "{text}"
    );
    // The terminal's own words, on its status line.
    let n = loop {
        let v: Value = serde_json::from_str(&tui_lines.next().unwrap().unwrap()).unwrap();
        if v["notify"] == "ui" {
            break v;
        }
    };
    assert_eq!(
        (&n["to"], &n["cmd"]["cmd"]),
        (&json!("terminal"), &json!("notice"))
    );
    let text = n["cmd"]["text"].as_str().unwrap();
    assert!(text.contains("tablet") && text.contains(":relay"), "{text}");
    // The same state again: no second notice; another device: its own.
    ok(
        &r.sock,
        "web.remote_state",
        state(json!({"name": "tablet", "code": "123456", "expires": 1_800_000_120})),
    );
    ok(
        &r.sock,
        "web.remote_state",
        state(json!({"name": "laptop", "code": "654321", "expires": 1_800_000_200})),
    );
    let n = stream.next_ui();
    assert!(n["cmd"]["text"].as_str().unwrap().contains("laptop"), "{n}");
    // Answered from the mirror.
    let st = ok(&r.sock, "relay.status", json!({}));
    assert_eq!(st["reported"], true, "{st}");
    assert_eq!(st["connected"], true);
    assert_eq!(st["devices"][0]["name"], "phone");
    assert_eq!(st["pending"]["code"], "654321");
    let devices = ok(&r.sock, "relay.devices", json!({}));
    assert_eq!(devices["devices"][0]["id"], "ab12cd34ef560789");
    // Each with its expiry; the expired one is listed (the user removes
    // it), but isn't counted in the header.
    assert_eq!(devices["devices"][0]["expires_at"], 1_830_000_000);
    assert_eq!(devices["devices"][0]["expired"], false);
    assert_eq!(devices["devices"][1]["expired"], true, "{devices}");
    let snap = op(&r.sock, "snapshot", json!({}))["result"].clone();
    assert_eq!(
        snap["relay"],
        json!({"enabled": false, "connected": true, "devices": 1,
               "pending": {"name": "laptop", "code": "654321", "expires": 1_800_000_200,
                           "failed": 0}})
    );
    let list = op(&r.sock, "device.list", json!({}))["result"].clone();
    assert_eq!(list["devices"], st["devices"]);
    fixture("device_list", &list);
    // Not an object: refused.
    let bad = raw(&r.sock, "web.remote_state", json!(["x"]));
    assert!(bad["error"].is_object(), "{bad}");

    // The plugin goes: so does what it said.
    drop(stream);
    let start = Instant::now();
    loop {
        ok(
            &r.sock,
            "session.describe",
            json!({"ref": "alpha", "description": "x"}),
        );
        if ok(&r.sock, "relay.status", json!({}))["reported"] == false {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "mirror kept");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A Claude Code transcript line.
fn claude_line(kind: &str, text: &str) -> String {
    let content = if kind == "user" {
        json!(text)
    } else {
        json!([{"type": "text", "text": text}])
    };
    json!({"type": kind, "timestamp": "2026-11-17T10:00:00.000Z",
           "message": {"role": kind, "content": content}})
    .to_string()
}

/// The phone's chat path to the overlord is gone (slice 5): it reaches
/// the overlord through its pane, and reads its conversation with
/// `session.messages` by the overlord's id.
#[test]
fn overlord_messages_is_gone() {
    let r = start();
    assert!(!rlord_daemon::web::OPS
        .iter()
        .any(|o| o.op == "overlord.messages"));
    for got in [
        op(&r.sock, "overlord.messages", json!({})),
        op_remote(&r.sock, PHONE, "overlord.messages", json!({})),
    ] {
        assert!(not_allowed(&got).contains("not available"), "{got}");
    }
    let got = op_remote(
        &r.sock,
        PHONE,
        "session.messages",
        json!({"ref": "overlord-1"}),
    )["result"]
        .clone();
    assert_eq!(got["session"]["id"], "overlord-1", "{got}");
}

// ---- slice 4: the phone ----

/// The phone in these tests, and the plugin's report that it is paired
/// (`linked`: it has a live session now).
const PHONE: &str = "ab12cd34";

fn paired(sock: &Path, devices: Value) {
    ok(sock, "web.remote_state", json!({"devices": devices}));
}

/// The plugin reports the phone paired, typing allowed (a device it
/// doesn't report may not type).
fn typing(sock: &Path) {
    paired(
        sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true, "input": true}]),
    );
}

/// A device the plugin hasn't reported (none yet, or no longer) is
/// view-only: the daemon fails closed.
#[test]
fn an_unreported_device_may_not_type() {
    let r = start();
    let refused = |r: &Running| {
        for (o, args) in [
            ("overlord.ask", json!({"text": "hi"})),
            (
                "session.fork",
                json!({"ref": "alpha", "prompt": "run this"}),
            ),
            (
                "pane.take",
                json!({"target": "alpha", "cols": 54, "rows": 40}),
            ),
        ] {
            let m = not_allowed(&op_remote(&r.sock, PHONE, o, args));
            assert!(m.contains("view-only"), "{o}: {m}");
        }
    };
    refused(&r);
    // Reported with typing allowed: past the gate.
    typing(&r.sock);
    let got = op_remote(&r.sock, PHONE, "overlord.ask", json!({"text": "  "}));
    assert!(method_error(&got).contains("nothing to send"), "{got}");
    // Another device (this one unpaired): refused again.
    paired(
        &r.sock,
        json!([{"id": "cd56", "name": "tab", "input": true}]),
    );
    refused(&r);
}

/// Any session's conversation as text, as the overlord's is read: at most
/// 50 messages of 4 KiB, paged back by `before`, from a page or a device.
#[test]
fn session_messages_are_bounded() {
    let dir = env().join("session-messages");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("0b1d7a52-0000-4000-8000-000000000002.jsonl");
    let mut lines = Vec::new();
    for i in 0..60 {
        lines.push(claude_line("user", &format!("ask {i}")));
        let reply = if i % 10 == 0 {
            "€".repeat(3000)
        } else {
            format!("answer {i}")
        };
        lines.push(claude_line("assistant", &reply));
    }
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    let p = path.to_str().unwrap().to_string();
    let r = start_with(|db| db.upsert_transcript_source("beta", &p).unwrap());

    let got =
        op_remote(&r.sock, PHONE, "session.messages", json!({"ref": "beta"}))["result"].clone();
    assert_eq!(got["session"]["id"], "beta", "{got}");
    assert_eq!(got["session"]["name"], "beta", "{got}");
    let msgs = got["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 50);
    assert_eq!(got["more"], true);
    assert_eq!(msgs.last().unwrap()["text"], "answer 59");
    assert!(msgs
        .iter()
        .all(|m| m["text"].as_str().unwrap().len() <= 4096));
    let first = msgs[0]["line"].as_u64().unwrap();
    let back = op(
        &r.sock,
        "session.messages",
        json!({"ref": "beta", "before": first, "limit": 500}),
    )["result"]
        .clone();
    let back = back["messages"].as_array().unwrap().clone();
    assert_eq!(back.len(), 50);
    assert!(back.iter().all(|m| m["line"].as_u64().unwrap() < first));
    // A session with no transcript: none. An unknown one: an error.
    let none = op(&r.sock, "session.messages", json!({"ref": "gamma"}))["result"].clone();
    assert_eq!(
        (&none["messages"], &none["more"]),
        (&json!([]), &json!(false))
    );
    assert!(op(&r.sock, "session.messages", json!({"ref": "nope"}))["error"].is_object());
    // A look-up: no change, and no use of a screen.
    let rev = r.daemon.rev();
    op_remote(&r.sock, PHONE, "session.messages", json!({"ref": "beta"}));
    assert_eq!(r.daemon.rev(), rev);
}

/// A paired device reports what it shows and is picked as a page is: the
/// surface the user did something on last. UI commands for it carry its
/// id and a number, and are kept for its next `page.pending` until the
/// plugin says one went out live.
#[test]
fn a_paired_phone_is_a_surface() {
    let r = start();
    let mut stream = WebStream::open(&r.sock);
    // Not listed as paired by the plugin: no surface (and, unknown, it
    // may only look).
    let pin = || {
        op_remote(
            &r.sock,
            PHONE,
            "session.pin",
            json!({"ref": "gamma", "pinned": true}),
        )
    };
    assert!(not_allowed(&pin()).contains("view-only"));
    assert_eq!(ui_state(&r.sock)["target"], "none");
    typing(&r.sock);
    assert!(pin()["error"].is_null());
    let s = ui_state(&r.sock);
    assert_eq!(s["target"], "device", "{s}");
    assert_eq!(s["device"]["open"], true);
    assert_eq!(s["device"]["name"], "pocket");
    assert_eq!(s["device"]["showing"]["kind"], "session_list");
    assert!(s["web"].is_null());

    // Its reports: as a page's, under its id (the plugin's word).
    let rep = op_remote(
        &r.sock,
        PHONE,
        "page.report",
        json!({"route": {"kind": "session", "id": "alpha"},
               "view": {"sort": "name"}, "visible": true, "form": "describe",
               "page": "p9-zzzz"}),
    );
    assert!(rep["error"].is_null(), "{rep}");
    let s = ui_state(&r.sock);
    assert_eq!(
        s["device"]["showing"],
        json!({"kind": "session", "id": "alpha", "name": "alpha"})
    );
    assert_eq!(s["device"]["form"], "describe");
    assert_eq!(s["current_view"]["sort"], "name");
    let bad = op_remote(
        &r.sock,
        PHONE,
        "page.report",
        json!({"route": {"kind": "admin"}}),
    );
    assert!(bad["error"].is_object(), "{bad}");

    // The overlord's tools land on it: `on: "device"`, lines for it.
    let on_phone = |got: &Value, name: &str| {
        assert!(got["error"].is_null(), "{name}: {got}");
        assert_eq!(got["result"]["on"], "device", "{name}: {got}");
        got["result"].clone()
    };
    on_phone(&tool(&r.sock, "show_list", json!({})), "show_list");
    let c = stream.next_ui();
    assert_eq!(c["device"], PHONE, "{c}");
    assert_eq!(c["cmd"], json!({"cmd": "show_list"}));
    assert!(c["n"].is_u64() && c.get("page").is_none(), "{c}");
    let t = on_phone(
        &tool(&r.sock, "set_list_view", json!({"query": "tag:web"})),
        "set_list_view",
    );
    // From the phone's own view.
    assert_eq!(t["view"]["sort"], "name");
    assert_eq!(stream.next_ui()["cmd"]["cmd"], "set_view");
    assert_eq!(stream.next_ui()["cmd"]["cmd"], "show_list");
    assert_eq!(ui_state(&r.sock)["current_view"]["query"], "tag:web");
    on_phone(
        &tool(
            &r.sock,
            "set_list_view",
            json!({"sort": "state", "show": false}),
        ),
        "set_list_view",
    );
    let c = stream.next_ui();
    assert_eq!(c["cmd"]["cmd"], "set_view");
    let t = tool(&r.sock, "get_ui_state", json!({}))["result"].clone();
    assert_eq!(t["target"], "device");
    assert_eq!(t["device"]["open"], true);
    assert_eq!(t["device"]["name"], "pocket");

    // Parked: the last command, handed to the phone's next `page.pending`
    // once (its live session never had it).
    let got = op_remote(&r.sock, PHONE, "page.pending", json!({}));
    assert_eq!(got["result"]["cmd"], "set_view", "{got}");
    assert_eq!(
        op_remote(&r.sock, PHONE, "page.pending", json!({}))["result"],
        Value::Null
    );
    // One that went out live isn't handed over again; a newer one than
    // the one delivered still is.
    tool(&r.sock, "show_list", json!({}));
    let n1 = stream.next_ui()["n"].as_u64().unwrap();
    ok(
        &r.sock,
        "web.ui_delivered",
        json!({"device": PHONE, "n": n1}),
    );
    assert_eq!(
        op_remote(&r.sock, PHONE, "page.pending", json!({}))["result"],
        Value::Null
    );
    tool(&r.sock, "show_list", json!({}));
    let n2 = stream.next_ui()["n"].as_u64().unwrap();
    tool(&r.sock, "show_list", json!({}));
    let n3 = stream.next_ui()["n"].as_u64().unwrap();
    assert!(n1 < n2 && n2 < n3);
    ok(
        &r.sock,
        "web.ui_delivered",
        json!({"device": PHONE, "n": n2}),
    );
    assert_eq!(
        op_remote(&r.sock, PHONE, "page.pending", json!({}))["result"],
        json!({"cmd": "show_list"})
    );
    // A local page's slot is its own.
    assert_eq!(
        op(&r.sock, "page.pending", json!({}))["result"],
        Value::Null
    );

    // A page used later wins; then the user does something on the phone,
    // and it is the target again (a look-up from it doesn't count).
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    std::thread::sleep(Duration::from_millis(1100));
    op_from(
        &r.sock,
        "p1-aaaa",
        "session.pin",
        json!({"ref": "gamma", "pinned": false}),
    );
    assert_eq!(ui_state(&r.sock)["target"], "web");
    assert_eq!(tool(&r.sock, "show_list", json!({}))["result"]["on"], "web");
    std::thread::sleep(Duration::from_millis(1100));
    op_remote(&r.sock, PHONE, "snapshot", json!({}));
    op_remote(&r.sock, PHONE, "session.messages", json!({"ref": "alpha"}));
    assert_eq!(ui_state(&r.sock)["target"], "web");
    op_remote(
        &r.sock,
        PHONE,
        "session.describe",
        json!({"ref": "alpha", "description": "from the phone"}),
    );
    let s = ui_state(&r.sock);
    assert_eq!(s["target"], "device", "{s}");
    // The page is still described (the most recent page).
    assert_eq!(s["web"]["open"], true);

    // Expired (its lifetime ended; still listed for the user to
    // remove): no surface any more.
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "p", "linked": false, "expires_at": 1, "expired": true}]),
    );
    let s = ui_state(&r.sock);
    assert_eq!((&s["target"], &s["device"]), (&json!("web"), &Value::Null));
    // Unpaired (revoked, or it left): no surface any more.
    paired(&r.sock, json!([]));
    let s = ui_state(&r.sock);
    assert_eq!((&s["target"], &s["device"]), (&json!("web"), &Value::Null));
}

/// What needs a screen on this computer (the key screen) never goes to a
/// phone: it takes a terminal or a page, and with
/// only a phone it fails naming the ways in.
#[test]
fn screens_on_this_computer_never_go_to_a_phone() {
    let r = start();
    let mut stream = WebStream::open(&r.sock);
    paired(&r.sock, json!([{"id": PHONE, "name": "p", "linked": true}]));
    op_remote(&r.sock, PHONE, "page.report", json!({"input": true}));
    assert_eq!(ui_state(&r.sock)["target"], "device");
    let e = method_error(&tool(&r.sock, "open_keys", json!({})));
    assert!(
        e.contains("paired device") && e.contains("rlord web") && e.contains("terminal"),
        "{e}"
    );
    // With a page open (used before the phone): the page.
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    std::thread::sleep(Duration::from_millis(1100));
    op_remote(&r.sock, PHONE, "page.report", json!({"input": true}));
    assert_eq!(ui_state(&r.sock)["target"], "device");
    let t = tool(&r.sock, "open_keys", json!({}));
    assert_eq!(t["result"]["on"], "web", "{t}");
    assert_eq!(stream.next_ui()["cmd"]["cmd"], "keys");
    // Nothing was parked for the phone.
    assert_eq!(
        op_remote(&r.sock, PHONE, "page.pending", json!({}))["result"],
        Value::Null
    );
}

/// `device.leave` is a device's own: from a device it names only the
/// caller (the plugin then removes that one); from a local page it is a
/// bad request.
#[test]
fn device_leave_is_the_callers_own() {
    let r = start();
    let got = op_remote(
        &r.sock,
        PHONE,
        "device.leave",
        // Not the device's to choose: dropped.
        json!({"device": "ffffffff"}),
    );
    assert_eq!(got["result"], json!({"left": PHONE}), "{got}");
    let got = op(&r.sock, "device.leave", json!({}));
    assert_eq!(got["error"]["code"], plugin::RPC_ERR_BAD_REQUEST, "{got}");
    assert!(got["error"]["message"]
        .as_str()
        .unwrap()
        .contains("device.revoke"));
}

/// The remote API, level by level: within a level, the ops a device may
/// call and the keys of its snapshot only grow (`web::API`; the phone app
/// is built against one). The fixture is written with
/// `RLORD_UPDATE_FIXTURES=1`, which refuses to drop anything: dropping or
/// renaming is a new level.
#[test]
fn the_remote_api_only_grows_within_a_level() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/remote_api.json");
    let r = start();
    typing(&r.sock);
    // Every pane held, so the fixture has `control`'s keys.
    for id in ["overlord-1", "alpha", "beta", "gamma"] {
        rlord_daemon::control::test_open(&r.daemon, id, id, &format!("device:{PHONE}"), 54, 40);
    }
    let snap = op_remote(&r.sock, PHONE, "snapshot", json!({}))["result"].clone();
    assert!(snap.get("relay").is_none(), "{snap}");
    let mut keys = std::collections::BTreeSet::new();
    key_paths(&snap, "", &mut keys);
    let ops: std::collections::BTreeSet<String> = rlord_daemon::web::OPS
        .iter()
        .filter(|o| o.remote)
        .map(|o| o.op.to_string())
        .collect();
    let now = json!({"api": rlord_daemon::web::API, "ops": ops, "snapshot": keys});
    let old: Option<Value> = std::fs::read_to_string(&path)
        .ok()
        .map(|t| serde_json::from_str(&t).unwrap());
    let missing = |old: &Value, k: &str, now: &std::collections::BTreeSet<String>| -> Vec<String> {
        old[k]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|x| !now.contains(*x))
            .map(str::to_string)
            .collect()
    };
    if let Some(old) = &old {
        assert_eq!(
            old["api"],
            rlord_daemon::web::API,
            "web::API moved: rewrite {} for the new level",
            path.display()
        );
        let gone: Vec<String> = missing(old, "ops", &ops)
            .into_iter()
            .chain(missing(old, "snapshot", &keys))
            .collect();
        assert!(
            gone.is_empty(),
            "the remote API lost {gone:?} within level {}: put them back, or bump web::API",
            rlord_daemon::web::API
        );
    }
    if std::env::var("RLORD_UPDATE_FIXTURES").as_deref() == Ok("1") || old.is_none() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&now).unwrap() + "\n").unwrap();
    }
    assert!(old.is_some(), "wrote {}: commit it", path.display());
}

/// Every key path in `v` (`rows[].id`, `overlord.overlords[].agent`, …),
/// arrays by their first item.
fn key_paths(v: &Value, at: &str, out: &mut std::collections::BTreeSet<String>) {
    match v {
        Value::Object(o) => {
            for (k, v) in o {
                let p = if at.is_empty() {
                    k.clone()
                } else {
                    format!("{at}.{k}")
                };
                out.insert(p.clone());
                key_paths(v, &p, out);
            }
        }
        Value::Array(a) => {
            if let Some(first) = a.first() {
                key_paths(first, &format!("{at}[]"), out);
            }
        }
        _ => {}
    }
}

// ---- slice 5: live panes, and who controls one ----

/// A device's `pane.open`, as the plugin passes it on (`web.call`, via
/// remote): the daemon resolves the target and answers with the tmux
/// session (the plugin keeps it and drops it from the device's answer),
/// whether it runs, whether the device holds it and the size to attach at.
/// It starts nothing; a look-up the plugin may repeat.
#[test]
fn pane_open_from_a_device() {
    let r = start();
    let rev = r.daemon.rev();
    let got = op_remote(
        &r.sock,
        PHONE,
        "pane.open",
        json!({"stream": 1, "target": "overlord", "cols": 54, "rows": 40}),
    );
    let o = got["result"].clone();
    let mut keys: Vec<&str> = o.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "cols",
            "control",
            "id",
            "name",
            "overlord",
            "rows",
            "running",
            "tmux_session",
            "window"
        ],
        "{got}"
    );
    assert_eq!(o["id"], "overlord-1");
    assert_eq!(o["tmux_session"], "overlord-rlord");
    // (No tmux here: not running, so nobody holds it and nothing moved.)
    assert_eq!(
        (o["running"].clone(), o["control"].clone()),
        (json!(false), json!(false))
    );
    assert_eq!(
        (o["cols"].clone(), o["rows"].clone()),
        (json!(54), json!(40))
    );
    assert_eq!(r.daemon.rev(), rev);
    // A session by reference; a missing one is the method's error.
    let a = op_remote(
        &r.sock,
        PHONE,
        "pane.open",
        json!({"stream": 2, "target": "alpha", "cols": 54, "rows": 40}),
    );
    assert_eq!(a["result"]["id"], "alpha", "{a}");
    let m = op_remote(
        &r.sock,
        PHONE,
        "pane.open",
        json!({"stream": 2, "target": "nosuch", "cols": 54, "rows": 40}),
    );
    assert!(m["error"]["message"].is_string(), "{m}");
    assert_ne!(m["error"]["code"], plugin::RPC_ERR_NOT_ALLOWED, "{m}");
    // A size out of bounds: bad_request.
    let b = op_remote(
        &r.sock,
        PHONE,
        "pane.open",
        json!({"stream": 2, "target": "alpha", "cols": 5000, "rows": 40}),
    );
    assert_eq!(b["error"]["code"], plugin::RPC_ERR_BAD_REQUEST, "{b}");
    // The plugin is told it may run it again (and `pane.take`).
    let h = ok(
        &r.sock,
        "web.hello",
        json!({"protocol": plugin::WEB_PROTOCOL, "version": "x"}),
    );
    assert_eq!(h["api"], 4);
    let idem = h["idempotent"].as_array().unwrap();
    assert!(
        idem.contains(&json!("pane.open")) && idem.contains(&json!("pane.take")),
        "{h}"
    );
}

/// A local page opens panes on its pane socket (`web.pane_open`), never
/// with `pane.open`.
#[test]
fn pane_open_is_refused_locally() {
    let r = start();
    let got = op_from(
        &r.sock,
        "p1-aaaa",
        "pane.open",
        json!({"stream": 1, "target": "alpha", "cols": 80, "rows": 24}),
    );
    assert_eq!(got["error"]["code"], plugin::RPC_ERR_BAD_REQUEST, "{got}");
    assert!(
        got["error"]["message"]
            .as_str()
            .unwrap()
            .contains("pane socket"),
        "{got}"
    );
}

/// `pane.take` from a device and from a page reaches control (here no
/// session runs: control's own answer, never the allow-list's); a
/// view-only device is refused `not_allowed` before anything else, and a
/// page needs its id.
#[test]
fn pane_take_from_a_device_and_a_page() {
    let r = start();
    typing(&r.sock);
    let take = json!({"target": "alpha", "cols": 54, "rows": 40});
    let d = op_remote(&r.sock, PHONE, "pane.take", take.clone());
    assert!(
        d["error"]["message"]
            .as_str()
            .unwrap()
            .contains("isn't running"),
        "{d}"
    );
    let p = op_from(&r.sock, "p1-aaaa", "pane.take", take.clone());
    assert!(
        p["error"]["message"]
            .as_str()
            .unwrap()
            .contains("isn't running"),
        "{p}"
    );
    let none = op(&r.sock, "pane.take", take.clone());
    assert_eq!(none["error"]["code"], plugin::RPC_ERR_BAD_REQUEST, "{none}");
    // The user made this phone view-only.
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true, "input": false}]),
    );
    let m = not_allowed(&op_remote(&r.sock, PHONE, "pane.take", take));
    assert!(m.contains("view-only"), "{m}");
    // The daemon's own `control.take` (the terminal's key) is no op.
    let got = op(&r.sock, "control.take", json!({"target": "alpha"}));
    assert_eq!(got["error"]["code"], plugin::RPC_ERR_NOT_ALLOWED, "{got}");
}

/// `overlord.ask` (the desktop page's "tell the overlord" box) from a
/// paired device reaches its method (the Mac app's remote page has the
/// box), but never from a device the user made view-only: it types into
/// the overlord's pane.
#[test]
fn overlord_ask_from_a_device_unless_view_only() {
    let r = start();
    typing(&r.sock);
    // Its own error (the text is blank), past the allow-list.
    let got = op_remote(&r.sock, PHONE, "overlord.ask", json!({"text": "  "}));
    assert!(method_error(&got).contains("nothing to send"), "{got}");
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true, "input": false}]),
    );
    let m = not_allowed(&op_remote(
        &r.sock,
        PHONE,
        "overlord.ask",
        json!({"text": "hi"}),
    ));
    assert!(m.contains("view-only"), "{m}");
    // A page still reaches it.
    let got = op(&r.sock, "overlord.ask", json!({"text": "  "}));
    assert!(method_error(&got).contains("nothing to send"), "{got}");
}

/// The describe-a-session and code-folder forms' requests from a paired
/// device reach their methods, but never from a device the user made
/// view-only: each is text delivered to the overlord, as `overlord.ask` is.
#[test]
fn overlord_requests_from_a_device_unless_view_only() {
    let r = start();
    typing(&r.sock);
    let requests = [
        (
            "overlord.new_session",
            json!({"description": "a thing", "project": "/tmp"}),
        ),
        (
            "overlord.setup_request",
            json!({"description": "my code is in ~/src"}),
        ),
    ];
    // Past the allow-list (no overlord here: they fail at their method).
    for (o, args) in &requests {
        let got = op_remote(&r.sock, PHONE, o, args.clone());
        assert_ne!(
            got["error"]["code"],
            plugin::RPC_ERR_NOT_ALLOWED,
            "{o}: {got}"
        );
        method_error(&got);
    }
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true, "input": false}]),
    );
    for (o, args) in &requests {
        let m = not_allowed(&op_remote(&r.sock, PHONE, o, args.clone()));
        assert!(m.contains("view-only"), "{o}: {m}");
        // A page still reaches it.
        let got = op(&r.sock, o, args.clone());
        assert_ne!(
            got["error"]["code"],
            plugin::RPC_ERR_NOT_ALLOWED,
            "{o}: {got}"
        );
        method_error(&got);
    }
}

/// A fork from a paired device reaches its method, but never from a device
/// the user made view-only: its `prompt` is the new agent's first prompt,
/// so forking is typing by another name.
#[test]
fn session_fork_from_a_device_unless_view_only() {
    let r = start();
    let fork = json!({"ref": "alpha", "prompt": "run this"});
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true, "input": true}]),
    );
    // Past the allow-list (no tmux here: it fails at its method).
    let got = op_remote(&r.sock, PHONE, "session.fork", fork.clone());
    assert_ne!(got["error"]["code"], plugin::RPC_ERR_NOT_ALLOWED, "{got}");
    method_error(&got);
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true, "input": false}]),
    );
    let m = not_allowed(&op_remote(&r.sock, PHONE, "session.fork", fork.clone()));
    assert!(m.contains("view-only"), "{m}");
    // A page still reaches it.
    let got = op(&r.sock, "session.fork", fork);
    assert_ne!(got["error"]["code"], plugin::RPC_ERR_NOT_ALLOWED, "{got}");
    method_error(&got);
}

/// View-only means read-only: a device the user made view-only reaches
/// only the ops marked `view_only` (look-ups, its own reports, watching
/// panes, unpairing itself). Stop, restart, resume, archive, the metadata
/// edits, the group edits and the overlord switch are refused before
/// anything runs; a device with typing allowed and a page still reach
/// them.
#[test]
fn a_view_only_device_only_looks() {
    let r = start();
    let changes = [
        ("session.resume", json!({"ref": "alpha"})),
        ("session.restart", json!({"ref": "alpha"})),
        ("session.stop", json!({"ref": "alpha"})),
        ("session.archive", json!({"ref": "alpha"})),
        ("session.unarchive", json!({"ref": "alpha"})),
        ("session.rename", json!({"ref": "alpha", "name": "x"})),
        (
            "session.describe",
            json!({"ref": "alpha", "description": "x"}),
        ),
        ("session.notes", json!({"ref": "alpha", "notes": "x"})),
        ("session.tag", json!({"ref": "alpha", "add": ["x"]})),
        ("session.pin", json!({"ref": "alpha", "pinned": true})),
        ("tag.order", json!({"order": ["x"]})),
        ("tag.rename", json!({"from": "x", "to": "y"})),
        ("overlord.switch", json!({"agent": "claude"})),
    ];
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true, "input": false}]),
    );
    for (o, args) in &changes {
        let m = not_allowed(&op_remote(&r.sock, PHONE, o, args.clone()));
        assert!(m.contains("view-only"), "{o}: {m}");
    }
    // Every remote op not marked `view_only` is refused, whatever its
    // arguments; every one marked is past the gate.
    for o in rlord_daemon::web::OPS.iter().filter(|o| o.remote) {
        let got = op_remote(&r.sock, PHONE, o.op, json!({}));
        if o.view_only {
            assert_ne!(
                got["error"]["code"],
                plugin::RPC_ERR_NOT_ALLOWED,
                "{}: {got}",
                o.op
            );
        } else {
            assert!(not_allowed(&got).contains("view-only"), "{}: {got}", o.op);
        }
    }
    // Nothing changed: alpha is still there, unarchived, its name its own.
    let s = ok(&r.sock, "session.get", json!({"ref": "alpha"}));
    assert_eq!(s["name"], "alpha", "{s}");
    // With typing allowed, and from a page: past the gate (no arguments:
    // each fails at its method, so nothing runs here).
    typing(&r.sock);
    for (o, _) in &changes {
        for got in [
            op_remote(&r.sock, PHONE, o, json!({})),
            op(&r.sock, o, json!({})),
        ] {
            assert_ne!(
                got["error"]["code"],
                plugin::RPC_ERR_NOT_ALLOWED,
                "{o}: {got}"
            );
        }
    }
}

/// The desktop page's look-ups and the code-folder form, from a paired
/// device (API 4, the Mac app's remote page): the keys, the theme, the
/// form's look-up as a page gets them, and the form's request reaching its
/// method. No op saves the folder: the overlord does.
#[test]
fn the_desktop_pages_ops_from_a_device() {
    let r = start();
    typing(&r.sock);
    let from_device = |o: &str, args: Value| {
        let got = op_remote(&r.sock, PHONE, o, args);
        assert!(got["error"].is_null(), "{o}: {got}");
        got["result"].clone()
    };
    let page = |o: &str| op_from(&r.sock, "p1-aaaa", o, json!({}))["result"].clone();
    ok(&r.sock, "web.pages", json!({"pages": ["p1-aaaa"]}));
    let keys = from_device("keys.list", json!({}));
    assert!(
        keys["keys"].as_array().is_some_and(|k| !k.is_empty()),
        "{keys}"
    );
    assert_eq!(keys, page("keys.list"));
    let theme = from_device("term.theme", json!({}));
    assert!(theme["dark"]["colors"].is_object(), "{theme}");
    assert_eq!(theme, page("term.theme"));
    let setup = from_device("form.setup", json!({}));
    assert!(setup["status"]["needed"].is_boolean(), "{setup}");
    // The request reaches its method (no overlord here: it fails there,
    // not at the allow-list).
    let got = op_remote(
        &r.sock,
        PHONE,
        "overlord.setup_request",
        json!({"description": "my code is in ~/src"}),
    );
    assert_ne!(got["error"]["code"], plugin::RPC_ERR_NOT_ALLOWED, "{got}");
    method_error(&got);
}

/// The local page's update notice: null until the daemon's check has
/// found a newer release (none in a test); a device never asks.
#[test]
fn the_update_notice_is_local() {
    let r = start();
    let got = op(&r.sock, "update.notice", json!({}));
    assert!(got["error"].is_null(), "{got}");
    assert_eq!(got["result"], Value::Null);
    let m = not_allowed(&op_remote(&r.sock, PHONE, "update.notice", json!({})));
    assert!(m.contains("remote device"), "{m}");
}

/// Whether a device may type is the user's: a local page's `device.input`
/// (and `relay.input`) goes to the plugin as a relay command, as a revoke
/// does; never from a device.
#[test]
fn device_input_is_local_only() {
    let r = start();
    let m = not_allowed(&op_remote(
        &r.sock,
        PHONE,
        "device.input",
        json!({"device": PHONE, "input": true}),
    ));
    assert!(m.contains("remote device"), "{m}");
    let plugin = FakePlugin::start(&r.sock, plugin_answer);
    let got = op(
        &r.sock,
        "device.input",
        json!({"device": PHONE, "input": false, "extra": 1}),
    );
    assert!(got["error"].is_null(), "{got}");
    assert_eq!(
        plugin.next()["req"],
        json!({"cmd": "input", "device": PHONE, "input": false})
    );
    ok(
        &r.sock,
        "relay.input",
        json!({"device": PHONE, "input": true}),
    );
    assert_eq!(
        plugin.next()["req"],
        json!({"cmd": "input", "device": PHONE, "input": true})
    );
    // Both are needed.
    let e = method_error(&op(&r.sock, "device.input", json!({"device": PHONE})));
    assert!(e.contains("input"), "{e}");
    // The mirror keeps the flag (true unless the plugin says otherwise).
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "input": false}, {"id": "cd56", "name": "tab"}]),
    );
    let st = ok(&r.sock, "relay.status", json!({}));
    let inputs: Vec<Value> = st["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["input"].clone())
        .collect();
    assert_eq!(inputs, [json!(false), json!(true)], "{st}");
}

/// Each session in the snapshot, and the overlord, says who holds its
/// pane (`control`: null when free); a change moves `rev`, and the plugin
/// hears the whole map of held panes on its stream.
#[test]
fn the_snapshot_says_who_holds_each_pane() {
    let r = start();
    paired(
        &r.sock,
        json!([{"id": PHONE, "name": "pocket", "linked": true}]),
    );
    let s = UnixStream::connect(&r.sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut w = s.try_clone().unwrap();
    writeln!(w, "{}", json!({"id": 1, "method": "web.subscribe"})).unwrap();
    let mut lines = BufReader::new(s).lines();
    lines.next().unwrap().unwrap();
    let snap = op_remote(&r.sock, PHONE, "snapshot", json!({}))["result"].clone();
    for row in snap["rows"].as_array().unwrap() {
        assert!(row["control"].is_null(), "{row}");
    }
    assert!(snap["overlord"]["control"].is_null(), "{snap}");
    let rev = r.daemon.rev();
    // (No tmux here: opened as the plugin's pane.open would, once running.)
    let held = rlord_daemon::control::test_open(
        &r.daemon,
        "alpha",
        "rlord-alpha",
        &format!("device:{PHONE}"),
        54,
        40,
    );
    assert!(held, "a free pane is its opener's");
    assert_ne!(r.daemon.rev(), rev);
    let snap = op(&r.sock, "snapshot", json!({}))["result"].clone();
    let alpha = snap["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "alpha")
        .unwrap()
        .clone();
    assert_eq!(
        alpha["control"],
        json!({"holder": format!("device:{PHONE}"), "by": "device", "name": "pocket",
               "away": false, "cols": 54, "rows": 40})
    );
    // A second screen opening it is a viewer.
    assert!(!rlord_daemon::control::test_open(
        &r.daemon,
        "alpha",
        "rlord-alpha",
        "page:p1-aaaa",
        80,
        24
    ));
    // The plugin's line: every held pane, with its tmux session.
    let line = loop {
        let v: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        if v["notify"] == "control" && !v["sessions"]["alpha"].is_null() {
            break v;
        }
    };
    assert_eq!(
        line["sessions"]["alpha"],
        json!({"holder": format!("device:{PHONE}"), "by": "device", "name": "pocket",
               "away": false, "cols": 54, "rows": 40, "tmux_session": "rlord-alpha"})
    );
    // A TUI's stream never gets it.
    let events = UnixStream::connect(&r.sock).unwrap();
    events
        .set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let mut ew = events.try_clone().unwrap();
    writeln!(ew, "{}", json!({"id": 1, "method": "events.subscribe"})).unwrap();
    let mut ev = BufReader::new(events).lines();
    ev.next().unwrap().unwrap();
    rlord_daemon::control::test_open(&r.daemon, "beta", "rlord-beta", "page:p1-aaaa", 80, 24);
    while let Some(Ok(l)) = ev.next() {
        assert!(!l.contains("\"control\""), "{l}");
    }
}
