//! `cargo xtask ui-shots [--out DIR] [--keep]`: screenshots of rlord's UI
//! from this checkout, in a dark and a light terminal, on one page to
//! review.
//!
//! It starts the throwaway demo (`scripts/demo/demo.sh` builds this
//! checkout; made-up sessions, stand-in agents, its own data, config and
//! tmux server, no model) and has vhs (a real terminal) take the views
//! per theme: the list, three agent sessions attached (one per agent, each
//! bar in another tint), the overlord's overlay over the list, and the
//! error dialog twice: a plain error, and a session whose worktree was
//! removed (one more made-up session, `GONE_SESSION`, set up here). Per
//! theme it sets the list's colours (`theme = "rlord-dark"` /
//! `"rlord-light"`) and per session shot the bar's tint
//! (`[tmux] bar_tint`), each followed by `rlord reset`; and the agent
//! bar's band: vhs's terminal never reports a light or dark background, so
//! it runs rlord's own theme hook on the demo's server. The pinned
//! session gets a paragraph of description (`DESCRIBE`, shown in the
//! list's details), and two places it worked in (`PLACES`: the details'
//! "works in" line). Last per theme, the update notice: a newer release
//! made up in the demo's kv (`UPDATE_ON`), then the check turned on (the
//! demo has it off: no network) and `rlord reset` (a new daemon reads it
//! fresh: no check is due, as kv says one just ran), the list's header and
//! an agent session's bar shot, then taken out again (`UPDATE_OFF`).
//! Then the list's dividers: four sessions aged past 24 hours (one past a
//! week; `AGED`, moved back by `age_sql` and forward again before the next
//! theme), the list with its default lines at 24 hours and a week (the
//! toolbar's `┄ 24h 1w` beside the sort), their dialog (`-`), its add line
//! on the `3d` preset, the list with its three lines once it's added, and
//! the usage sort by context % with a line at 50% (the Usage column put
//! back to its default after).
//! The PNGs and `index.html` (images inline, dark and light side by side)
//! land in the output folder (default `target/ui-shots`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::Engine as _;

use crate::cmd;
use crate::screenshots::Demo;

const USAGE: &str = "usage: cargo xtask ui-shots [--out DIR] [--keep]";

/// One terminal theme: its name in the files, vhs's theme, rlord's
/// matching theme, and the tmux hook a terminal of that kind would run.
struct Theme {
    name: &'static str,
    vhs: &'static str,
    rlord: &'static str,
    hook: &'static str,
}

const THEMES: [Theme; 2] = [
    Theme {
        name: "dark",
        vhs: "Builtin Tango Dark",
        rlord: "rlord-dark",
        hook: "client-dark-theme",
    },
    Theme {
        name: "light",
        vhs: "Builtin Tango Light",
        rlord: "rlord-light",
        hook: "client-light-theme",
    },
];

/// The views, in page order: (file stem, heading).
const VIEWS: [(&str, &str); 14] = [
    ("list", "Session list"),
    ("session", "Agent session: Claude Code, iris bar"),
    ("session-codex", "Agent session: Codex, teal bar"),
    ("session-opencode", "Agent session: OpenCode, slate bar"),
    ("overlord", "Overlord overlay"),
    ("notice-plain", "Error dialog: plain"),
    ("notice-folder", "Error dialog: folder gone"),
    (
        "update-list",
        "Update notice in the header; in the details a paragraph description and where it works now",
    ),
    ("update-session", "Update notice: an agent session's bar"),
    (
        "dividers-list",
        "List dividers: the default lines at 24 hours and 1 week (┄ 24h 1w by the sort)",
    ),
    ("dividers-dialog", "List dividers: their dialog (-)"),
    ("dividers-add", "List dividers: adding one from the presets"),
    (
        "dividers-more",
        "List dividers: 24 hours, 3 days and 1 week",
    ),
    (
        "dividers-usage",
        "List dividers: sorted by usage, context %, a line at 50%",
    ),
];

/// Some sessions moved further back for the dividers' shots, so the list
/// has rows on both sides of 24 hours and one past a week: (session, how
/// many minutes back). `age_sql(1)` moves them forward again by as much.
const AGED: [(&str, i64); 4] = [
    ("terraform-upgrade", 2 * 60),
    ("image-pipeline", 2 * 24 * 60),
    ("flaky-login-test", 3 * 24 * 60),
    ("push-notifications", 7 * 24 * 60),
];

/// Glue run in the demo's environment: every time of the `AGED` sessions
/// moved `sign` × their minutes (-1 back, +1 forward again).
fn age_sql(sign: i64) -> String {
    let mut sql = String::new();
    for (name, mins) in AGED {
        let d = sign * mins * 60_000;
        sql.push_str(&format!(
            "update sessions set created_at = created_at + {d}, \
             last_user_msg_at = last_user_msg_at + {d}, \
             last_agent_msg_at = last_agent_msg_at + {d}, \
             last_state_change_at = last_state_change_at + {d} where name = '{name}'; "
        ));
    }
    format!("sqlite3 \"$XDG_DATA_HOME/robot-overlord/state.db\" \"{sql}\"")
}

/// The pinned session's description: a paragraph, as the overlord now
/// writes them (the details pane wraps it). Glue run in the demo's
/// environment.
const DESCRIBE: &str = "rlord describe checkout-redesign 'Moving the checkout page onto the \
     new design system components. The cart and payment steps are done and their tests pass. \
     Next: the address form, then the confirmation page; the error states wait on copy from \
     design.' >/dev/null";

/// Two places the pinned session worked in, as rlord records them
/// (`session_places`): the newest another worktree and branch than its
/// own folder, so the details show it ("works in", one earlier). Glue
/// run in the demo's environment.
const PLACES: &str = r#"set -e
db="$XDG_DATA_HOME/robot-overlord/state.db"
id=$(sqlite3 "$db" "select id from sessions where name='checkout-redesign'")
now=$(($(date +%s) * 1000))
web=$RLORD_DEMO_DIR/src/acme-web
sqlite3 "$db" "insert or replace into session_places (session_id, path, branch, repo_path, first_seen, last_seen, seen_count, source) values ('$id', '$web', 'main', '$web', $now - 7200000, $now - 3600000, 1, 'hook'), ('$id', '$web/.worktrees/checkout-tokens', 'checkout-tokens', '$web', $now - 1800000, $now - 60000, 2, 'hook')"
"#;

/// A newer release than the demo's rlord, as if the daemon's check had
/// just found it (checked now: no check is due, so no network), written
/// before the `rlord reset` that turns the check on (the new daemon has
/// no notice kept from before). `UPDATE_OFF` takes the release out (the
/// next reset, with the check off again, clears the bars).
const UPDATE_ON: &str = r#"now=$(($(date +%s) * 1000))
sqlite3 "$XDG_DATA_HOME/robot-overlord/state.db" "insert or replace into kv (key, value) values ('update_check:latest', '99.0.0'), ('update_check:channel', 'stable'), ('update_check:via', 'gh'), ('update_check:last_at', '$now'), ('update_check:last_try', '$now')"
"#;
const UPDATE_OFF: &str = r#"sqlite3 "$XDG_DATA_HOME/robot-overlord/state.db" "delete from kv where key = 'update_check:latest'""#;

/// One more made-up session, for the folder-gone dialog: started on its
/// own worktree of a demo repo (rlord makes it), stopped, then its
/// worktree removed (its branch stays). Glue run in the demo's
/// environment.
const GONE_SESSION: &str = r#"set -e
repo=$RLORD_DEMO_DIR/src/acme-shop
git init -q -b main "$repo"
git -C "$repo" -c user.name=demo -c user.email=demo@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m init
printf idle > "$RLORD_DEMO_DIR/states/login-redirect"
printf '%s\n' "5 30000" > "$RLORD_DEMO_DIR/usage/login-redirect"
printf '%s\n' "● Done: login sends users back to the page they came from." > "$RLORD_DEMO_DIR/screens/login-redirect.txt"
rlord new --repo "$repo" --branch login-redirect --name login-redirect "Send users back where they were after login" >/dev/null
rlord tag login-redirect web auth >/dev/null
rlord describe login-redirect "Redirect back after login" >/dev/null
sleep 2
rlord stop login-redirect >/dev/null
wt=$(sqlite3 "$XDG_DATA_HOME/robot-overlord/state.db" "select project_path from sessions where name='login-redirect'")
git -C "$repo" worktree remove --force "$wt"
"#;

/// One agent session shot.
struct SessionShot {
    /// Its file stem (in `VIEWS`).
    stem: &'static str,
    /// The demo session attached; None: the one three rows down the list
    /// (waiting on you), opened from the list.
    session: Option<&'static str>,
    /// `[tmux] bar_tint` for it.
    tint: &'static str,
}

const SESSIONS: [SessionShot; 3] = [
    SessionShot {
        stem: "session",
        session: None,
        tint: "iris",
    },
    SessionShot {
        stem: "session-codex",
        session: Some("image-pipeline"),
        tint: "teal",
    },
    SessionShot {
        stem: "session-opencode",
        session: Some("onboarding-emails"),
        tint: "slate",
    },
];

pub fn main(args: &[String], invoked_from: &Path) -> Result<()> {
    let mut out = PathBuf::from("target/ui-shots");
    let mut keep = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => match it.next() {
                Some(d) => out = invoked_from.join(d),
                None => return cmd::usage(USAGE),
            },
            "--keep" => keep = true,
            _ => return cmd::usage(format!("unknown argument {a}\n{USAGE}")),
        }
    }
    for tool in ["vhs", "tmux", "sqlite3", "python3"] {
        if !cmd::on_path(tool) {
            bail!("needs {tool} on PATH (vhs: brew install vhs)");
        }
    }
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let out = std::fs::canonicalize(&out)?;

    let mut demo = Demo::start("rlu", None)?;
    cmd::run(demo.sh(GONE_SESSION).stdin(std::process::Stdio::null()))?;
    cmd::run(demo.sh(DESCRIBE).stdin(std::process::Stdio::null()))?;
    cmd::run(demo.sh(PLACES).stdin(std::process::Stdio::null()))?;
    let config = demo.dir.join("config/robot-overlord/config.toml");
    let base_config = std::fs::read_to_string(&config)?;
    // The demo never asks GitHub; the update shot turns the check on.
    const CHECK_OFF: &str = "[update]\ncheck = false";
    if !base_config.contains(CHECK_OFF) {
        bail!("the demo's config.toml lost `{CHECK_OFF}` (scripts/demo/demo.sh)");
    }
    for t in &THEMES {
        // The list and the overlord's bar take the new theme; the agent
        // bars their tint. The band, as a terminal of this kind reporting
        // its background would set it (rlord's hook; none on tmux before
        // 3.6: plain bar).
        let setup = |tint: &str, check: bool| -> Result<()> {
            let base = if check {
                base_config.replace(CHECK_OFF, "[update]\ncheck = true")
            } else {
                base_config.clone()
            };
            std::fs::write(
                &config,
                format!(
                    "theme = \"{}\"\n{base}\n[tmux]\nbar_tint = \"{tint}\"\n",
                    t.rlord
                ),
            )?;
            cmd::run(
                demo.sh("rlord reset >/dev/null")
                    .stdin(std::process::Stdio::null()),
            )?;
            let _ = cmd::status_quiet(demo.tmux()?.args(["set-hook", "-gR", t.hook]));
            Ok(())
        };
        setup(SESSIONS[0].tint, false)?;
        vhs(&list_and_overlay_tape(&demo.dir, &out, t))?;
        vhs(&notices_tape(&demo.dir, &out, t))?;
        for (i, shot) in SESSIONS.iter().enumerate() {
            if i > 0 {
                setup(shot.tint, false)?;
            }
            vhs(&session_tape(&demo.dir, &out, t, shot))?;
        }
        // The update notice, then gone again for the next theme.
        let quiet = std::process::Stdio::null;
        cmd::run(demo.sh(UPDATE_ON).stdin(quiet()))?;
        setup(SESSIONS[0].tint, true)?;
        vhs(&update_tape(&demo.dir, &out, t))?;
        cmd::run(demo.sh(UPDATE_OFF).stdin(quiet()))?;
        // The dividers, on an older fleet, then the fleet as it was. (The
        // reset puts the config back: the line the dialog adds is gone.)
        cmd::run(demo.sh(&age_sql(-1)).stdin(quiet()))?;
        setup(SESSIONS[0].tint, false)?;
        vhs(&dividers_tape(&demo.dir, &out, t))?;
        cmd::run(demo.sh(&age_sql(1)).stdin(quiet()))?;
    }

    let page = out.join("index.html");
    std::fs::write(&page, index_html(&out)?)?;
    println!("{}", page.display());
    if keep {
        demo.keep = true;
        let d = demo.dir.display();
        println!("demo kept: source {d}/env.sh && rlord");
        println!("stop it:   scripts/demo/demo.sh --stop {d}");
    }
    Ok(())
}

/// Run one tape (written next to the shots, removed after).
fn vhs(tape: &str) -> Result<()> {
    let tmp = cmd::TempDir::new_in(Path::new("target"), "ui-shots-tape")?;
    let path = tmp.path().join("shots.tape");
    std::fs::write(&path, tape)?;
    cmd::run(Command::new("vhs").arg("-q").arg(&path))?;
    // vhs returns once the frames are written; give the PNGs a moment.
    cmd::sleep(Duration::from_millis(300))
}

/// The terminal every shot is taken in.
fn tape_settings(t: &Theme) -> String {
    format!(
        "Set Shell \"bash\"\n\
         Set FontSize 15\n\
         Set Width 1600\n\
         Set Height 940\n\
         Set Padding 16\n\
         Set Theme \"{vhs}\"\n\
         Set TypingSpeed 0\n",
        vhs = t.vhs,
    )
}

/// The terminal, opened on the list (past the first-run prompt, at the
/// top).
fn tape_head(demo: &Path, t: &Theme) -> String {
    format!(
        "{}Hide\n\
         Type \"source {d}/env.sh && clear && rlord\"\n\
         Enter\n\
         Sleep 3s\n\
         Escape\n\
         Sleep 1s\n\
         Type \"g\"\n\
         Sleep 1s\n\
         Show\n\
         Sleep 1s\n",
        tape_settings(t),
        d = demo.display(),
    )
}

/// The list, then the overlord over it (through the launcher: vhs's Alt
/// keys don't reach tmux as Meta). vhs saves a shot a moment after the
/// command: each is followed by a pause, so the next key isn't in it.
fn list_and_overlay_tape(demo: &Path, out: &Path, t: &Theme) -> String {
    let o = out.display();
    let n = t.name;
    format!(
        "{}Screenshot \"{o}/list-{n}.png\"\n\
         Sleep 1s\n\
         Type \":\"\n\
         Sleep 0.5s\n\
         Type \"overlord\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 3s\n\
         Screenshot \"{o}/overlord-{n}.png\"\n\
         Sleep 1s\n",
        tape_head(demo, t)
    )
}

/// The error dialog: a plain error (`:resume after limit` on the first
/// session, which isn't limited: refused, always), then, closed, the folder-gone
/// dialog (Enter on the session whose worktree was removed, found by the
/// filter so row order doesn't matter). Then closed, and the search
/// cleared (`esc` twice): the restart failed, so the session wasn't
/// entered and its search stays, and the list remembers it for the next
/// tape.
fn notices_tape(demo: &Path, out: &Path, t: &Theme) -> String {
    let o = out.display();
    let n = t.name;
    format!(
        "{}Type \"j\"\n\
         Sleep 0.5s\n\
         Type \":\"\n\
         Sleep 0.5s\n\
         Type \"resume after limit\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 1.5s\n\
         Screenshot \"{o}/notice-plain-{n}.png\"\n\
         Sleep 1s\n\
         Escape\n\
         Sleep 0.5s\n\
         Type \"/\"\n\
         Type \"login-redirect\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 2s\n\
         Screenshot \"{o}/notice-folder-{n}.png\"\n\
         Sleep 1s\n\
         Escape\n\
         Sleep 0.5s\n\
         Escape\n\
         Sleep 1s\n",
        tape_head(demo, t)
    )
}

/// An agent session attached (its bar, hints and band): opened from the
/// list, or attached directly by name.
fn session_tape(demo: &Path, out: &Path, t: &Theme, shot: &SessionShot) -> String {
    let o = out.display();
    let n = t.name;
    let stem = shot.stem;
    let open = match shot.session {
        None => format!("{}Down 3\nSleep 1s\nEnter\n", tape_head(demo, t)),
        Some(name) => format!(
            "{}Hide\n\
             Type \"source {d}/env.sh && clear && rlord attach {name}\"\n\
             Enter\n\
             Sleep 1s\n\
             Show\n",
            tape_settings(t),
            d = demo.display(),
        ),
    };
    format!(
        "{open}Sleep 2s\n\
         Screenshot \"{o}/{stem}-{n}.png\"\n\
         Sleep 1s\n"
    )
}

/// The update notice: the list (its header; the pinned session selected,
/// its paragraph of description in the details), then the session three
/// rows down opened from it (its bar).
fn update_tape(demo: &Path, out: &Path, t: &Theme) -> String {
    let o = out.display();
    let n = t.name;
    format!(
        "{}Down 1\n\
         Sleep 1s\n\
         Screenshot \"{o}/update-list-{n}.png\"\n\
         Sleep 1s\n\
         Down 2\n\
         Sleep 1s\n\
         Enter\n\
         Sleep 2s\n\
         Screenshot \"{o}/update-session-{n}.png\"\n\
         Sleep 1s\n",
        tape_head(demo, t)
    )
}

/// The list's dividers: the list (its lines at 24 hours and a week,
/// `┄ 24h 1w` in the toolbar), their dialog (`-`), the add line (`+`, then
/// `→` twice: past 1h and 4h to 3d), and, added and closed, the list with
/// three lines. Then sorted by usage with the column on context % (both
/// through the launcher), the dialog opens on its `Context %` row: `+`,
/// `←` from 70% to 50%, added and closed, shot; and the column's measure
/// forgotten again (`:usage default`: it is kept across restarts, and the
/// next theme's shots show turns).
fn dividers_tape(demo: &Path, out: &Path, t: &Theme) -> String {
    let o = out.display();
    let n = t.name;
    format!(
        "{}Screenshot \"{o}/dividers-list-{n}.png\"\n\
         Sleep 1s\n\
         Type \"-\"\n\
         Sleep 1s\n\
         Screenshot \"{o}/dividers-dialog-{n}.png\"\n\
         Sleep 1s\n\
         Type \"+\"\n\
         Sleep 0.5s\n\
         Right 2\n\
         Sleep 1s\n\
         Screenshot \"{o}/dividers-add-{n}.png\"\n\
         Sleep 1s\n\
         Enter\n\
         Sleep 1s\n\
         Escape\n\
         Sleep 1.5s\n\
         Screenshot \"{o}/dividers-more-{n}.png\"\n\
         Sleep 1s\n\
         Type \":\"\n\
         Sleep 0.5s\n\
         Type \"sort usage\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 1s\n\
         Type \":\"\n\
         Sleep 0.5s\n\
         Type \"usage context\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 1s\n\
         Type \"-\"\n\
         Sleep 1s\n\
         Type \"+\"\n\
         Sleep 0.5s\n\
         Left\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 1s\n\
         Escape\n\
         Sleep 1.5s\n\
         Screenshot \"{o}/dividers-usage-{n}.png\"\n\
         Sleep 1s\n\
         Type \":\"\n\
         Sleep 0.5s\n\
         Type \"usage default\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 1s\n",
        tape_head(demo, t)
    )
}

/// The review page: one section per view, dark and light side by side
/// (stacked on a narrow screen), each image inline.
fn index_html(out: &Path) -> Result<String> {
    let mut sections = String::new();
    for (stem, heading) in VIEWS {
        let mut figures = String::new();
        for t in &THEMES {
            let file = format!("{stem}-{}.png", t.name);
            let png = std::fs::read(out.join(&file)).with_context(|| format!("reading {file}"))?;
            figures.push_str(&format!(
                "<figure><img alt=\"{heading}, {name} terminal\" src=\"data:image/png;base64,{data}\">\
                 <figcaption>{name} terminal</figcaption></figure>\n",
                name = t.name,
                data = base64::engine::general_purpose::STANDARD.encode(&png),
            ));
        }
        sections.push_str(&format!(
            "<section><h2>{heading}</h2><div class=\"pair\">\n{figures}</div></section>\n"
        ));
    }
    Ok(format!("{PAGE_HEAD}{sections}</main>\n</body>\n</html>\n"))
}

const PAGE_HEAD: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>rlord UI shots</title>
<style>
:root { --bg: #f6f6f4; --fg: #1d1d1f; --muted: #66666e; --frame: #d8d8dc; }
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) { --bg: #16161a; --fg: #ececf0; --muted: #9a9aa4; --frame: #33333a; }
}
:root[data-theme="dark"] { --bg: #16161a; --fg: #ececf0; --muted: #9a9aa4; --frame: #33333a; }
body { margin: 0; background: var(--bg); color: var(--fg);
  font: 15px/1.5 -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
main { max-width: 1800px; margin: 0 auto; padding: 24px 16px 48px; }
h1 { font-size: 22px; margin: 0 0 4px; }
.sub { color: var(--muted); margin: 0 0 24px; }
h2 { font-size: 17px; margin: 32px 0 12px; }
.pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(320px, 1fr)); gap: 16px; }
figure { margin: 0; }
img { display: block; width: 100%; height: auto; border: 1px solid var(--frame); border-radius: 6px; }
figcaption { color: var(--muted); font-size: 13px; margin-top: 6px; }
</style>
</head>
<body>
<main>
<h1>rlord UI shots</h1>
<p class="sub">The demo fleet in a dark and a light terminal, taken by <code>cargo xtask ui-shots</code>.</p>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tapes_shoot_each_view_per_theme() {
        let (d, o) = (Path::new("/d"), Path::new("/o"));
        let a = list_and_overlay_tape(d, o, &THEMES[1]);
        assert!(a.contains("Set Theme \"Builtin Tango Light\""));
        assert!(a.contains("source /d/env.sh && clear && rlord"));
        assert!(a.contains("Screenshot \"/o/list-light.png\""));
        assert!(a.contains("Screenshot \"/o/overlord-light.png\""));
        let e = notices_tape(d, o, &THEMES[0]);
        assert!(e.contains("Type \"resume after limit\""));
        assert!(e.contains("Type \"login-redirect\""));
        assert!(e.find("notice-plain-dark.png") < e.find("notice-folder-dark.png"));
        let b = session_tape(d, o, &THEMES[0], &SESSIONS[0]);
        assert!(b.contains("Screenshot \"/o/session-dark.png\""));
        assert!(b.contains("Down 3"));
        let u = update_tape(d, o, &THEMES[1]);
        assert!(u.find("update-list-light.png") < u.find("update-session-light.png"));
        // The made-up release is newer than any rlord; turned off by
        // removing it.
        assert!(UPDATE_ON.contains("'update_check:latest', '99.0.0'"));
        assert!(UPDATE_OFF.contains("delete from kv where key = 'update_check:latest'"));
        let v = dividers_tape(d, o, &THEMES[0]);
        let order = [
            "dividers-list",
            "dividers-dialog",
            "dividers-add",
            "dividers-more",
            "dividers-usage",
        ]
        .map(|s| v.find(&format!("{s}-dark.png")).unwrap());
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{v}");
        assert!(v.contains("Type \"-\"") && v.contains("Right 2"));
        // The Usage column's measure is forgotten after its shot.
        assert!(
            v.find("dividers-usage-dark.png") < v.find("Type \"usage default\""),
            "{v}"
        );
        // Aged and put back by the same amounts.
        let (back, fwd) = (age_sql(-1), age_sql(1));
        assert!(
            back.contains("created_at = created_at + -7200000"),
            "{back}"
        );
        assert!(fwd.contains("created_at = created_at + 7200000"), "{fwd}");
        assert_eq!(back.matches("update sessions").count(), AGED.len());
        let c = session_tape(d, o, &THEMES[0], &SESSIONS[1]);
        assert!(c.contains("rlord attach image-pipeline\""));
        assert!(c.contains("Screenshot \"/o/session-codex-dark.png\""));
        // Every view has a shot in every theme; each session shot its own
        // tint.
        let tints: std::collections::HashSet<_> = SESSIONS.iter().map(|s| s.tint).collect();
        assert_eq!(tints.len(), SESSIONS.len());
        for (stem, _) in VIEWS {
            for t in &THEMES {
                let shot = format!("/o/{stem}-{}.png", t.name);
                let mut tapes = vec![
                    list_and_overlay_tape(d, o, t),
                    notices_tape(d, o, t),
                    update_tape(d, o, t),
                    dividers_tape(d, o, t),
                ];
                tapes.extend(SESSIONS.iter().map(|s| session_tape(d, o, t, s)));
                assert!(tapes.iter().any(|x| x.contains(&shot)), "{shot}");
            }
        }
    }

    #[test]
    fn the_page_inlines_every_shot() {
        let dir = cmd::TempDir::new_in(&std::env::temp_dir(), "ui-shots-test").unwrap();
        for (stem, _) in VIEWS {
            for t in &THEMES {
                std::fs::write(dir.path().join(format!("{stem}-{}.png", t.name)), b"png").unwrap();
            }
        }
        let html = index_html(dir.path()).unwrap();
        assert_eq!(
            html.matches("data:image/png;base64,cG5n").count(),
            VIEWS.len() * 2
        );
        assert!(html.contains("<title>rlord UI shots</title>"));
        assert!(html.find("Session list") < html.find("Overlord overlay"));
    }
}
