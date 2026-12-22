//! `rlord relay …`: remote access through one relay, by asking the daemon
//! (`relay.*`, crates/daemon/src/relay.rs), which asks the `rlord-web`
//! plugin. This binary holds no keys and makes no connection: it draws the
//! pairing QR code from the plugin's string (`rlord_core::qr`) and asks
//! the user.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use serde_json::{json, Value};

use rlord_core::pair_words;
use rlord_core::plugin;
use rlord_core::qr::{Qr, ANSI_OFF, ANSI_ON};
use rlord_core::timefmt::{fmt_ts, rel_age};

#[derive(Subcommand)]
pub enum RelayCmd {
    /// Use this relay (the address `rlord-relay address` prints): makes
    /// this machine's keys for it and turns remote access on
    Setup {
        /// `https://relay.example.com#k=<key fingerprint>`
        address: String,
        /// A registration token from the relay's owner (`rlord-relay token
        /// new`), for this machine's first connection
        #[arg(long, value_name = "T")]
        token: Option<String>,
        /// Move to another relay: deletes this machine's keys and every
        /// paired device first (each pairs again)
        #[arg(long)]
        reset: bool,
        /// With --reset: don't ask
        #[arg(long)]
        yes: bool,
    },
    /// Pair a device: shows a QR code to scan (for 5 minutes, one device),
    /// then asks you to confirm the device by its code
    Pair {
        /// Print the pairing string instead of drawing the code
        #[arg(long)]
        text: bool,
        /// How long the device stays paired: `never` (the default), or a
        /// duration such as `12h`, `7d`, `30d`, `1y` (units s, m, h, d, w,
        /// y). Past it this computer refuses the device, as if revoked;
        /// pair it again for more
        #[arg(long, value_name = "DUR", value_parser = parse_expires)]
        expires: Option<Expires>,
    },
    /// Confirm the device waiting to pair (check its code first). Asks
    /// on a terminal; without one it refuses
    Confirm,
    /// Turn away the device waiting to pair
    Reject,
    /// The paired devices
    Devices,
    /// Unpair a device (by its id, or its name)
    Revoke { device: String },
    /// Whether a device may type and change sessions (`on`, as new
    /// devices do) or is read-only (`off`: view-only, it only watches)
    Input {
        /// Its id, or its name
        device: String,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Remote access: on or off, the relay, the connection, the devices
    Status,
    /// Turn remote access off (closes the relay connection; devices stay
    /// paired, and `setup` turns it back on)
    Disable,
}

/// `rlord relay <cmd>`, with `call` (the CLI's daemon call).
pub fn run(cmd: RelayCmd, call: fn(&str, Value) -> Result<Value>) -> Result<()> {
    need_plugin()?;
    match cmd {
        RelayCmd::Setup {
            address,
            token,
            reset,
            yes,
        } => {
            if reset
                && !yes
                && !ask_yes(
                    "--reset deletes this machine's remote-access keys and unpairs every \
                     device. Go on? [y/N] ",
                    "--reset unpairs every device: add --yes to go on",
                )?
            {
                println!("nothing changed");
                return Ok(());
            }
            let mut p = json!({"address": address, "reset": reset});
            if let Some(t) = token {
                p["token"] = json!(t);
            }
            let r = call("relay.setup", p)?;
            println!(
                "remote access is on, through {} (key {})",
                r["relay"].as_str().unwrap_or("?"),
                short_key(r["relay_key"].as_str().unwrap_or(""))
            );
            println!("pair a device: rlord relay pair");
            Ok(())
        }
        RelayCmd::Pair { text, expires } => pair(text, expires.and_then(|e| e.0), call),
        RelayCmd::Confirm => confirm(call),
        RelayCmd::Reject => {
            call("relay.reject", json!({}))?;
            println!("turned the device away");
            Ok(())
        }
        RelayCmd::Devices => {
            let r = call("relay.devices", json!({}))?;
            print!("{}", devices_table(&r["devices"]));
            Ok(())
        }
        RelayCmd::Revoke { device } => {
            let r = call("relay.devices", json!({}))?;
            let id = pick_device(&r["devices"], &device)?;
            call("relay.revoke", json!({"device": id}))?;
            println!("unpaired {id}");
            Ok(())
        }
        RelayCmd::Input { device, state } => {
            let r = call("relay.devices", json!({}))?;
            let id = pick_device(&r["devices"], &device)?;
            let on = state == "on";
            call("relay.input", json!({"device": id, "input": on}))?;
            if on {
                println!("{id} may type into sessions and change them");
            } else {
                println!("{id} is view-only: it can watch sessions and change nothing");
            }
            Ok(())
        }
        RelayCmd::Status => {
            print!("{}", status_text(&call("relay.status", json!({}))?));
            Ok(())
        }
        RelayCmd::Disable => {
            call("relay.disable", json!({}))?;
            println!(
                "remote access is off; devices stay paired \
                 (`rlord relay setup <address>` turns it back on)"
            );
            Ok(())
        }
    }
}

/// `--expires`: a device's lifetime in seconds (None: never).
#[derive(Clone, Debug, PartialEq)]
pub struct Expires(Option<u64>);

fn parse_expires(s: &str) -> Result<Expires, String> {
    rlord_core::device_expiry::parse(s).map(Expires)
}

/// Remote access lives in the web plugin: without it, say how to get it
/// (before asking the daemon anything).
fn need_plugin() -> Result<()> {
    match plugin::locate_with(plugin::install_hash().as_deref()) {
        Ok(_) => Ok(()),
        Err(e) => bail!("remote access needs the web plugin: {e}"),
    }
}

/// Ask on a terminal; without one, fail with `no_terminal`.
fn ask_yes(question: &str, no_terminal: &str) -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        bail!("{no_terminal}");
    }
    print!("{question}");
    std::io::stdout().flush()?;
    let mut a = String::new();
    std::io::stdin().read_line(&mut a)?;
    Ok(matches!(
        a.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// How often `pair` asks whether a device has come.
const POLL: Duration = Duration::from_millis(500);

/// `rlord relay pair`: the offer, then the device's name and code, then
/// the user's answer. `lifetime`: how long the device stays paired, in
/// seconds (None: never).
fn pair(text: bool, lifetime: Option<u64>, call: fn(&str, Value) -> Result<Value>) -> Result<()> {
    let offer = call("relay.pair", json!({"lifetime": lifetime}))?;
    let qr = offer["qr"].as_str().context("no pairing offer came back")?;
    let expires = offer["expires"].as_i64();
    if text {
        println!("{qr}");
    } else {
        let colour = std::io::stdout().is_terminal();
        for line in Qr::new(qr)?.half_blocks(2) {
            if colour {
                println!("{ANSI_ON}{line}{ANSI_OFF}");
            } else {
                println!("{line}");
            }
        }
        println!("scan this on the device you are pairing (one device, for 5 minutes)");
    }
    if let Some(secs) = lifetime {
        println!(
            "the device expires {} after you confirm it",
            rlord_core::timefmt::rel_age_at(0, secs as i64 * 1000)
        );
    }
    eprintln!("waiting for the device… (Ctrl-C stops waiting; the offer runs out by itself)");
    // Until the offer's end (and a little), whatever the plugin says.
    let deadline = Instant::now()
        + expires
            .map(|e| e - rlord_core::types::now_ms() / 1000)
            .map_or(Duration::from_secs(300), |s| {
                Duration::from_secs(s.clamp(0, 600) as u64)
            })
        + Duration::from_secs(5);
    loop {
        let st = call("relay.status", json!({}))?;
        if st["pending"].is_object() {
            return answer(&st["pending"], call);
        }
        if Instant::now() >= deadline {
            bail!("no device came before the offer ran out: `rlord relay pair` makes another");
        }
        std::thread::sleep(POLL);
    }
}

/// What `pair` says when no terminal can answer: the device is left
/// waiting for a person to confirm it elsewhere.
const ANSWER_ELSEWHERE: &str = "confirm it in a terminal (`rlord relay confirm`), on the Devices \
     screen in `rlord`, or on the local page; `rlord relay reject` turns it away";

/// Why `confirm` refuses without a terminal.
const CONFIRM_NEEDS_TERMINAL: &str = "confirming a pairing needs a terminal: run `rlord relay \
     confirm` in one, or use the Devices screen in `rlord` or the local page";

/// Only a person confirms a pairing: `rlord relay confirm` asks yes or no
/// on a terminal and refuses without one, so a script or an agent running
/// the command can't pair a device. This stops the easy path only: a
/// process running as the user can still fake a terminal or call the
/// daemon's socket itself. The notice every surface shows for a new
/// pairing (`relay::remote_state` in the daemon) makes that visible.
fn may_confirm(terminal: bool) -> Result<()> {
    if !terminal {
        bail!("{CONFIRM_NEEDS_TERMINAL}");
    }
    Ok(())
}

/// The device waiting: show it, ask, and confirm or reject it. Without a
/// terminal it is left waiting, with where to answer it.
fn answer(pending: &Value, call: fn(&str, Value) -> Result<Value>) -> Result<()> {
    println!("{}", pending_text(pending));
    if !std::io::stdin().is_terminal() {
        println!("{ANSWER_ELSEWHERE}");
        return Ok(());
    }
    if ask_yes("Pair it? [y/N] ", "")? {
        // The code shown: another device may have taken this one's place
        // while the question waited, and the plugin pairs only the one
        // still showing it.
        let r = call("relay.confirm", confirm_params(pending))?;
        println!("{}", paired_text(&r["device"]));
    } else {
        call("relay.reject", json!({}))?;
        println!("turned the device away");
    }
    Ok(())
}

/// `relay.confirm`'s parameters for the device shown: its code.
fn confirm_params(pending: &Value) -> Value {
    json!({"code": pending["code"]})
}

/// `rlord relay confirm`: the waiting device, shown, then paired after a
/// yes typed on a terminal (`may_confirm`).
fn confirm(call: fn(&str, Value) -> Result<Value>) -> Result<()> {
    may_confirm(std::io::stdin().is_terminal())?;
    let st = call("relay.status", json!({}))?;
    if !st["pending"].is_object() {
        bail!("no device is waiting to pair (`rlord relay pair` starts a pairing)");
    }
    answer(&st["pending"], call)
}

/// "paired: phone (ab12…)", and when its lifetime ends.
fn paired_text(d: &Value) -> String {
    let mut t = format!(
        "paired: {} ({})",
        d["name"].as_str().unwrap_or("?"),
        d["id"].as_str().unwrap_or("?")
    );
    if let Some(e) = ms(&d["expires_at"]) {
        t.push_str(&format!("; it expires {} (pair it again then)", fmt_ts(e)));
    }
    t
}

/// The waiting device, one line each: its name and code, that the
/// device in hand must show the same, what to do if not, and any earlier
/// tries on this code that failed.
fn pending_lines(p: &Value) -> Vec<String> {
    let mut out = vec![
        format!(
            "\"{}\" wants to pair. Code: {}",
            p["name"].as_str().unwrap_or("?"),
            pair_words::spaced(p["code"].as_str().unwrap_or("?"))
        ),
        pair_words::MUST_MATCH.to_string(),
        pair_words::OR_NO.to_string(),
    ];
    out.extend(pair_words::failed(p["failed"].as_u64().unwrap_or(0)));
    out
}

fn pending_text(p: &Value) -> String {
    pending_lines(p).join("\n")
}

/// A key fingerprint, shortened for people.
fn short_key(k: &str) -> String {
    if k.chars().count() > 12 {
        format!("{}…", k.chars().take(12).collect::<String>())
    } else {
        k.to_string()
    }
}

/// Unix seconds as milliseconds, for `timefmt`.
fn ms(v: &Value) -> Option<i64> {
    v.as_i64().map(|s| s * 1000)
}

/// When a device's lifetime ends: "never", its date, or "expired".
fn expires_cell(d: &Value) -> String {
    if d["expired"] == true {
        return "expired".into();
    }
    ms(&d["expires_at"]).map_or("never".into(), fmt_ts)
}

/// `rlord relay devices`: name, id, paired, last seen, linked now, when
/// it expires, whether it may type.
fn devices_table(devices: &Value) -> String {
    let list = devices.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return "no paired devices (`rlord relay pair` adds one)\n".into();
    }
    let mut out = format!(
        "{:<24} {:<18} {:<21} {:<10} {:<6} {:<21} {}\n",
        "NAME", "ID", "PAIRED", "LAST SEEN", "LINKED", "EXPIRES", "TYPES"
    );
    for d in &list {
        out.push_str(&format!(
            "{:<24} {:<18} {:<21} {:<10} {:<6} {:<21} {}\n",
            d["name"].as_str().unwrap_or(""),
            d["id"].as_str().unwrap_or(""),
            ms(&d["paired_at"]).map_or("-".into(), fmt_ts),
            match ms(&d["last_seen"]) {
                Some(t) => format!("{} ago", rel_age(Some(t))),
                None => "never".into(),
            },
            if d["linked"] == true { "yes" } else { "no" },
            expires_cell(d),
            if d["input"] == false {
                "no (view-only)"
            } else {
                "yes"
            },
        ));
    }
    out
}

/// The device `given` names: an id, the start of one, or a name (each
/// matching one device only).
fn pick_device(devices: &Value, given: &str) -> Result<String> {
    let given = given.trim();
    let list = devices.as_array().cloned().unwrap_or_default();
    let id = |d: &Value| d["id"].as_str().unwrap_or("").to_string();
    let exact: Vec<String> = list
        .iter()
        .filter(|d| d["id"] == given || d["name"] == given)
        .map(id)
        .collect();
    let found: Vec<String> = if exact.is_empty() && !given.is_empty() {
        list.iter()
            .filter(|d| d["id"].as_str().is_some_and(|i| i.starts_with(given)))
            .map(id)
            .collect()
    } else {
        exact
    };
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no paired device {given:?} (`rlord relay devices` lists them)"),
        _ => bail!("more than one device matches {given:?}: give its id"),
    }
}

/// `rlord relay status`.
fn status_text(st: &Value) -> String {
    let s = |k: &str| st[k].as_str().unwrap_or("").to_string();
    let mut out = String::new();
    let on = st["enabled"] == true;
    out.push_str(&format!(
        "remote access: {}\n",
        if on { "on" } else { "off" }
    ));
    if s("relay").is_empty() {
        out.push_str("relay:   none (`rlord relay setup <relay address>`)\n");
    } else {
        out.push_str(&format!(
            "relay:   {} (key {})\n",
            s("relay"),
            short_key(&s("relay_key"))
        ));
    }
    let p = &st["plugin"];
    let plugin = match p["state"].as_str().unwrap_or("") {
        _ if p["installed"] != true => format!(
            "not usable: {}",
            p["problem"].as_str().unwrap_or("not installed")
        ),
        "running" => "running".to_string(),
        other => format!("{other} (`rlord web status`)"),
    };
    out.push_str(&format!("plugin:  {plugin}\n"));
    if st["reported"] != true {
        if on {
            out.push_str("link:    unknown (the plugin hasn't reported)\n");
        }
        return out;
    }
    let link = if st["connected"] == true {
        "connected".to_string()
    } else {
        match st["error"].as_str() {
            Some(e) => format!("not connected: {e}"),
            None => "not connected".to_string(),
        }
    };
    out.push_str(&format!("link:    {link}\n"));
    let devices = st["devices"].as_array().cloned().unwrap_or_default();
    let linked = devices.iter().filter(|d| d["linked"] == true).count();
    let expired = devices.iter().filter(|d| d["expired"] == true).count();
    let paired = if expired > 0 {
        format!(
            "{} paired ({expired} expired: `rlord relay revoke` removes one)",
            devices.len()
        )
    } else {
        format!("{} paired", devices.len())
    };
    out.push_str(&format!(
        "devices: {paired}, {linked} linked now (`rlord relay devices`)\n"
    ));
    if let Some(e) = ms(&st["pairing"]["expires"]) {
        out.push_str(&format!("pairing: open until {}\n", fmt_ts(e)));
    }
    if st["pending"].is_object() {
        for (i, l) in pending_lines(&st["pending"]).iter().enumerate() {
            let head = if i == 0 { "waiting: " } else { "         " };
            out.push_str(&format!("{head}{l}\n"));
        }
        out.push_str("         `rlord relay confirm` or `rlord relay reject`\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devices() -> Value {
        json!([
            {"id": "ab12cd34ef560789", "name": "phone", "paired_at": 1_800_000_000,
             "last_seen": null, "linked": true},
            {"id": "ab99000011112222", "name": "tablet", "paired_at": 1_800_000_000,
             "last_seen": 1_800_000_100, "linked": false, "input": false,
             "expires_at": 1_800_604_800, "expired": false},
            {"id": "cd00000011112222", "name": "old", "paired_at": 1_700_000_000,
             "last_seen": 1_700_000_100, "linked": false,
             "expires_at": 1_700_604_800, "expired": true},
        ])
    }

    /// The prompt: the code, that the device in hand must show it, what
    /// to do if not; and earlier failed tries on this code when there
    /// were some.
    #[test]
    fn the_pairing_prompt_says_the_codes_must_match() {
        let p = json!({"name": "laptop", "code": "123456", "expires": 9});
        assert_eq!(
            pending_text(&p),
            "\"laptop\" wants to pair. Code: 123 456\n\
             Your device must show the same code.\n\
             If it shows another code or none, answer no: a different device scanned this."
        );
        let mut p = p;
        p["failed"] = json!(2);
        assert!(
            pending_text(&p).ends_with("\n2 earlier tries with this code failed."),
            "{}",
            pending_text(&p)
        );
    }

    /// The confirm names the device shown, by its code: the plugin
    /// refuses it if another device waits by then.
    #[test]
    fn the_confirm_carries_the_code_shown() {
        let p = json!({"name": "tab", "code": "012345", "expires": 9, "failed": 0});
        assert_eq!(confirm_params(&p), json!({"code": "012345"}));
    }

    /// Confirming needs a terminal; without one it is refused, naming the
    /// places a person can confirm. `pair` without one leaves the device
    /// waiting and names the same places.
    #[test]
    fn confirming_needs_a_terminal() {
        assert!(may_confirm(true).is_ok());
        let e = may_confirm(false).unwrap_err().to_string();
        assert!(e.contains("needs a terminal"), "{e}");
        for place in ["Devices screen", "local page", "rlord relay confirm"] {
            assert!(e.contains(place), "{e}");
            assert!(ANSWER_ELSEWHERE.contains(place), "{ANSWER_ELSEWHERE}");
        }
        assert!(ANSWER_ELSEWHERE.contains("in a terminal"));
    }

    #[test]
    fn expires_takes_a_duration_or_never() {
        assert_eq!(parse_expires("never"), Ok(Expires(None)));
        assert_eq!(parse_expires("7d"), Ok(Expires(Some(604_800))));
        assert_eq!(parse_expires("12h"), Ok(Expires(Some(43_200))));
        assert!(parse_expires("soon").is_err());
        assert_eq!(
            paired_text(&json!({"name": "phone", "id": "ab12", "expires_at": null})),
            "paired: phone (ab12)"
        );
        assert_eq!(
            paired_text(&json!({"name": "phone", "id": "ab12", "expires_at": 1_800_604_800})),
            "paired: phone (ab12); it expires 2027-01-22 08:00:00Z (pair it again then)"
        );
    }

    #[test]
    fn a_device_is_named_by_id_prefix_or_name() {
        let d = devices();
        assert_eq!(pick_device(&d, "phone").unwrap(), "ab12cd34ef560789");
        assert_eq!(pick_device(&d, "ab99").unwrap(), "ab99000011112222");
        assert_eq!(
            pick_device(&d, "ab12cd34ef560789").unwrap(),
            "ab12cd34ef560789"
        );
        assert!(pick_device(&d, "ab")
            .unwrap_err()
            .to_string()
            .contains("more than one"));
        assert!(pick_device(&d, "laptop")
            .unwrap_err()
            .to_string()
            .contains("no paired device"));
        assert!(pick_device(&d, "").is_err());
    }

    #[test]
    fn devices_and_status_read_plainly() {
        let t = devices_table(&devices());
        assert!(
            t.contains("phone") && t.contains("never") && t.contains("yes"),
            "{t}"
        );
        assert!(devices_table(&json!([])).contains("rlord relay pair"));
        // Which may type: a view-only one says so.
        let tablet = t.lines().find(|l| l.starts_with("tablet")).unwrap();
        assert!(tablet.ends_with("no (view-only)"), "{t}");
        // When each expires.
        assert!(t.lines().next().unwrap().contains("EXPIRES"), "{t}");
        assert!(tablet.contains("2027-01-22 08:00:00Z"), "{t}");
        let row = |n: &str| t.lines().find(|l| l.starts_with(n)).unwrap().to_string();
        assert!(row("phone").contains(" never "), "{t}");
        assert!(row("old").contains(" expired "), "{t}");
        assert!(
            t.lines()
                .find(|l| l.starts_with("phone"))
                .unwrap()
                .ends_with("yes"),
            "{t}"
        );
        let st = json!({
            "enabled": true, "relay": "https://relay.example.com",
            "relay_key": "q83vEjRWeJq83vEjRWeJq83vEjRWeJq83vEjRWeJq80",
            "plugin": {"installed": true, "state": "running", "problem": null},
            "reported": true, "connected": false, "error": "wrong relay",
            "devices": devices(), "pairing": null,
            "pending": {"name": "laptop", "code": "123456", "expires": 1},
        });
        let t = status_text(&st);
        assert!(t.contains("remote access: on"), "{t}");
        assert!(t.contains("key q83vEjRWeJq8…"), "{t}");
        assert!(t.contains("not connected: wrong relay"), "{t}");
        assert!(
            t.contains("3 paired (1 expired: `rlord relay revoke` removes one), 1 linked now"),
            "{t}"
        );
        assert!(
            t.contains("waiting: \"laptop\" wants to pair. Code: 123 456\n"),
            "{t}"
        );
        assert!(
            t.contains("         Your device must show the same code.\n"),
            "{t}"
        );
        let off = status_text(&json!({
            "enabled": false, "relay": "", "relay_key": "",
            "plugin": {"installed": false, "state": "stopped",
                       "problem": "the web plugin is not installed (run `rlord web install`)"},
            "reported": false,
        }));
        assert!(
            off.contains("remote access: off") && off.contains("rlord web install"),
            "{off}"
        );
    }
}
