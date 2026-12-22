//! `cargo xtask ui-shots`: screenshots of rlord's UI from this checkout,
//! dark and light, on one review page (`target/ui-shots/index.html`,
//! written by `ui_shots_page.rs`), optionally beside a base ref's.
//!
//! - **Terminal UI** (`--tui`): the throwaway demo (`scripts/demo/demo.sh`
//!   builds the checkout; made-up sessions, stand-in agents, its own data,
//!   config and tmux server, no model) shot by vhs (a real terminal) per
//!   theme: the list, three agent sessions attached (one per agent, each
//!   bar in another tint), and the overlord's overlay over the list. Per
//!   theme it sets the list's colours (`theme = "rlord-dark"` /
//!   `"rlord-light"`) and per session shot the bar's tint (`[tmux]
//!   bar_tint`), each followed by `rlord reset`; and the agent bar's band:
//!   vhs's terminal never reports a light or dark background, so it runs
//!   rlord's own theme hook on the demo's server. Also the error dialog
//!   twice (a plain error, and a session whose worktree was removed: one
//!   more made-up session, `GONE_SESSION`, set up here); the pinned
//!   session with a paragraph of description (`DESCRIBE`); last per
//!   theme, the update notice (a newer release made up in the demo's kv,
//!   `UPDATE_ON`, the check turned on and `rlord reset`, then taken out
//!   again, `UPDATE_OFF`); and the list's dividers on a fleet aged past
//!   24 hours and a week (`AGED`, `age_sql`): the default lines, their
//!   dialog (`-`), adding one, and the usage sort with a line at 50%.
//! - **Desktop web page** (`--web`): `test/web-e2e/review.spec.ts`
//!   (Playwright) against the demo with its web plugin (`web_e2e::review`):
//!   every key screen dark and light, and short clips of flows (`--no-clips`
//!   leaves them out).
//! - **Before and after** (`--base REF`): the same shots of REF, built in
//!   a git worktree at `target/ui-shots-base` (kept, so the next run builds
//!   only what changed), paired with this checkout's. This checkout's web
//!   spec drives both, so a screen the base can't reach shows as missing.
//!
//! Neither `--tui` nor `--web`: both. The round's notes (a summary and a
//! note per screen) come from `--notes FILE` (default
//! `target/ui-shots/notes.toml`). Images are lossless WebP when `cwebp` is
//! installed, clips re-encoded by `ffmpeg` when it is; the page says how
//! big it came out (an Artifact holds 16 MiB).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::Engine as _;

use crate::cmd;
use crate::screenshots::Demo;
use crate::ui_shots_page::{self as page_mod, Look, Meta, Notes, Screen, Section, Src};
use crate::web_e2e;

const USAGE: &str = "usage: cargo xtask ui-shots [--tui] [--web] [--base REF] [--notes FILE] [--no-clips] [--out DIR] [--keep]

  --tui, --web    which UI to shoot (default: both)
  --base REF      shoot REF too (a worktree in target/ui-shots-base) and pair each screen
  --notes FILE    the round's summary and per-screen notes (TOML; default <out>/notes.toml)
  --no-clips      no recorded web flows
  --out DIR       default target/ui-shots
  --keep          leave this checkout's terminal demo running";

/// Where the base ref is checked out and built.
const BASE_WORKTREE: &str = "target/ui-shots-base";
/// The web page's sources (its node_modules run the review spec).
const UI: &str = "crates/web/ui";
/// A clip bigger than this (after re-encoding) is left off the page.
const CLIP_MAX: usize = 2 << 20;

#[derive(Debug, PartialEq)]
struct Opts {
    tui: bool,
    web: bool,
    base: Option<String>,
    notes: Option<PathBuf>,
    clips: bool,
    out: PathBuf,
    keep: bool,
}

fn parse(args: &[String], invoked_from: &Path) -> Result<Opts> {
    let mut o = Opts {
        tui: false,
        web: false,
        base: None,
        notes: None,
        clips: true,
        out: PathBuf::from("target/ui-shots"),
        keep: false,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| match it.next() {
            Some(v) => Ok(v.clone()),
            None => cmd::usage(format!("{name} needs a value\n{USAGE}")),
        };
        match a.as_str() {
            "--tui" => o.tui = true,
            "--web" => o.web = true,
            "--base" => o.base = Some(value("--base")?),
            "--notes" => o.notes = Some(invoked_from.join(value("--notes")?)),
            "--no-clips" => o.clips = false,
            "--out" => o.out = invoked_from.join(value("--out")?),
            "--keep" => o.keep = true,
            _ => return cmd::usage(format!("unknown argument {a}\n{USAGE}")),
        }
    }
    if !o.tui && !o.web {
        o.tui = true;
        o.web = true;
    }
    Ok(o)
}

/// One checkout to shoot: this one ("after") or the base ("before").
struct Version {
    root: PathBuf,
    dir: PathBuf,
    label: String,
}

pub fn main(args: &[String], invoked_from: &Path) -> Result<()> {
    let o = parse(args, invoked_from)?;
    let mut tools = vec!["tmux", "sqlite3", "python3"];
    if o.tui {
        tools.push("vhs");
    }
    for tool in tools {
        if !cmd::on_path(tool) {
            bail!("needs {tool} on PATH (vhs: brew install vhs)");
        }
    }
    std::fs::create_dir_all(&o.out).with_context(|| format!("creating {}", o.out.display()))?;
    let out = std::fs::canonicalize(&o.out)?;
    let root = std::env::current_dir()?;

    let after = Version {
        root: root.clone(),
        dir: fresh_dir(&out.join("after"))?,
        label: describe_head(&root)?,
    };
    let before = match &o.base {
        Some(rev) => {
            let (wt, label) = base_checkout(&root, rev)?;
            Some(Version {
                root: wt,
                dir: fresh_dir(&out.join("before"))?,
                label,
            })
        }
        None => {
            let _ = std::fs::remove_dir_all(out.join("before"));
            None
        }
    };

    // The base first, so the demo `--keep` leaves is this checkout's.
    if let Some(b) = &before {
        // (Best effort: what the base can't shoot shows as missing.)
        if o.tui {
            if let Err(e) = shoot_tui(&b.root, &b.dir, false, true) {
                eprintln!("warning: the base's terminal shots: {e:#}");
            }
        }
        if o.web {
            if let Err(e) = web_e2e::review(&b.root, &root.join(UI), &b.dir, o.clips) {
                eprintln!("warning: the base's web shots: {e:#}");
            }
        }
    }
    if o.tui {
        shoot_tui(&root, &after.dir, o.keep, false)?;
    }
    if o.web {
        web_e2e::review(&root, &root.join(UI), &after.dir, o.clips)?;
    }

    let mut sections = Vec::new();
    if o.web {
        sections.push(web_section(
            &after.dir,
            before.as_ref().map(|b| b.dir.as_path()),
        )?);
        sections.push(clip_section(
            &after.dir,
            before.as_ref().map(|b| b.dir.as_path()),
        )?);
    }
    if o.tui {
        sections.push(tui_section(
            &after.dir,
            before.as_ref().map(|b| b.dir.as_path()),
        ));
    }
    let notes_path = o.notes.clone().unwrap_or_else(|| out.join("notes.toml"));
    let notes = Notes::load(&notes_path)?;
    for id in notes.unknown(&sections) {
        eprintln!(
            "warning: {} names {id:?}, which no screen has",
            notes_path.display()
        );
    }
    let meta = Meta {
        after: after.label.clone(),
        before: before.as_ref().map(|b| b.label.clone()),
        taken: cmd::output(Command::new("date").arg("+%Y-%m-%d %H:%M"))?,
        command: format!("cargo xtask ui-shots {}", args.join(" "))
            .trim()
            .to_string(),
    };
    let tmp = cmd::TempDir::new_in(&root.join("target"), "ui-shots-embed")?;
    let mut embed = |p: &Path, start: f64, clip: bool| embed(tmp.path(), p, start, clip);
    let html = page_mod::page(&meta, &notes, &sections, &mut embed)?;
    let page = out.join("index.html");
    std::fs::write(&page, &html)?;
    let mib = html.len() as f64 / (1 << 20) as f64;
    println!("{} ({mib:.1} MiB)", page.display());
    if mib > 15.0 {
        eprintln!(
            "warning: over 15 MiB: an Artifact holds 16 MiB; try --no-clips or fewer screens"
        );
    }
    Ok(())
}

/// `dir`, emptied (a stale shot must not pass for a new one).
fn fresh_dir(dir: &Path) -> Result<PathBuf> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    Ok(dir.to_path_buf())
}

/// `branch @ abc1234`, with "uncommitted changes" when the tree is dirty.
fn describe_head(root: &Path) -> Result<String> {
    let git = |args: &[&str]| cmd::output(cmd::git().current_dir(root).args(args));
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
    let sha = git(&["rev-parse", "--short", "HEAD"])?;
    let dirty = !git(&["status", "--porcelain", "--untracked-files=no"])?.is_empty();
    Ok(format!(
        "{branch} @ {sha}{}",
        if dirty {
            " with uncommitted changes"
        } else {
            ""
        }
    ))
}

/// The base ref checked out (detached) in `BASE_WORKTREE`, created the
/// first time and moved to the ref after; its build products stay. Returns
/// its folder and `ref @ sha`.
fn base_checkout(root: &Path, rev: &str) -> Result<(PathBuf, String)> {
    let git = || {
        let mut c = cmd::git();
        c.current_dir(root);
        c
    };
    let sha = cmd::output(
        git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{rev}^{{commit}}")),
    )
    .with_context(|| format!("--base {rev}: not a commit here (fetch it first?)"))?;
    let wt = root.join(BASE_WORKTREE);
    cmd::run(git().args(["worktree", "prune"]))?;
    if wt.join(".git").exists() {
        cmd::run(
            cmd::git()
                .current_dir(&wt)
                .args(["checkout", "-q", "--force", "--detach", &sha]),
        )?;
    } else {
        let _ = std::fs::remove_dir_all(&wt);
        cmd::run(
            git()
                .args(["worktree", "add", "-q", "--detach"])
                .arg(&wt)
                .arg(&sha),
        )?;
    }
    let short = &sha[..sha.len().min(7)];
    Ok((wt, format!("{rev} @ {short}")))
}

/// A file as a data URI: an image as lossless WebP (cwebp), a clip from
/// `start` and re-encoded (ffmpeg); either as it is without the tool.
fn embed(tmp: &Path, path: &Path, start: f64, clip: bool) -> Result<String> {
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let n = std::fs::read_dir(tmp)?.count();
    if clip {
        let small = tmp.join(format!("{n}.webm"));
        let ok = cmd::on_path("ffmpeg")
            && cmd::status_quiet(
                Command::new("ffmpeg")
                    .args(["-v", "error", "-y", "-ss", &format!("{start:.2}"), "-i"])
                    .arg(path)
                    .args([
                        "-an",
                        "-c:v",
                        "libvpx-vp9",
                        "-crf",
                        "40",
                        "-b:v",
                        "0",
                        "-row-mt",
                        "1",
                        "-deadline",
                        "good",
                        "-cpu-used",
                        "4",
                        "-vf",
                        "fps=15",
                    ])
                    .arg(&small),
            )?
            .success();
        let bytes = std::fs::read(if ok { &small } else { path })?;
        if bytes.len() > CLIP_MAX {
            bail!(
                "{} is {} KiB after encoding: over {} KiB, drop it (--no-clips) or shorten it",
                path.display(),
                bytes.len() >> 10,
                CLIP_MAX >> 10
            );
        }
        return Ok(format!("data:video/webm;base64,{}", b64(&bytes)));
    }
    let webp = tmp.join(format!("{n}.webp"));
    if cmd::on_path("cwebp")
        && cmd::status_quiet(
            Command::new("cwebp")
                .args(["-quiet", "-lossless", "-z", "6"])
                .arg(path)
                .arg("-o")
                .arg(&webp),
        )?
        .success()
    {
        return Ok(format!(
            "data:image/webp;base64,{}",
            b64(&std::fs::read(&webp)?)
        ));
    }
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(format!("data:image/png;base64,{}", b64(&bytes)))
}

/// A shot's file in `dir`, or why there is none.
fn file_or_missing(dir: &Path, name: &str) -> Src {
    let path = dir.join(name);
    if path.is_file() {
        Src::File { path, start: 0.0 }
    } else {
        Src::Missing("not taken (see the run's warnings)".into())
    }
}

/// One entry of `review.json` (written by `review.spec.ts`).
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    kind: String,
    id: String,
    title: String,
    look: String,
    src: Src,
}

/// `review.json` in `dir`; None when the run wrote none.
fn read_review(dir: &Path) -> Result<Option<Vec<Entry>>> {
    let path = dir.join("review.json");
    if !path.is_file() {
        return Ok(None);
    }
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)
        .with_context(|| format!("reading {}", path.display()))?;
    let mut out = Vec::new();
    for e in v.as_array().context("review.json: not a list")? {
        let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
        let src = match e["file"].as_str() {
            Some(f) => Src::File {
                path: dir.join(f),
                start: e["start"].as_f64().unwrap_or(0.0),
            },
            None => Src::Missing(s("missing")),
        };
        out.push(Entry {
            kind: s("kind"),
            id: s("id"),
            title: s("title"),
            look: s("look"),
            src,
        });
    }
    Ok(Some(out))
}

/// Screens of one kind from the web run: this checkout's order, each look
/// paired with the base's (`before`: None without `--base`).
fn web_screens(
    after: &[Entry],
    before: Option<&Option<Vec<Entry>>>,
    kind: &str,
    prefix: &str,
) -> Vec<Screen> {
    let mut screens: Vec<Screen> = Vec::new();
    for e in after.iter().filter(|e| e.kind == kind) {
        let id = format!("{prefix}/{}", e.id);
        let pair = before.map(|b| match b {
            Some(list) => list
                .iter()
                .find(|x| x.kind == e.kind && x.id == e.id && x.look == e.look)
                .map(|x| x.src.clone())
                .unwrap_or_else(|| Src::Missing("not in the base's run".into())),
            None => Src::Missing("the base's web run failed (see the run's warnings)".into()),
        });
        let look = Look {
            name: e.look.clone(),
            after: e.src.clone(),
            before: pair,
        };
        match screens.iter_mut().find(|s| s.id == id) {
            Some(s) => s.looks.push(look),
            None => screens.push(Screen {
                id,
                title: e.title.clone(),
                clip: kind == "clip",
                looks: vec![look],
            }),
        }
    }
    screens
}

fn web_section(after: &Path, before: Option<&Path>) -> Result<Section> {
    let a = read_review(after)?.context("the web run wrote no review.json")?;
    let b = before.map(read_review).transpose()?;
    Ok(Section {
        anchor: "web",
        heading: "Desktop web page",
        intro: "The page rlord-web serves on 127.0.0.1, at 1440×900 in headless Chromium, \
                the browser set to dark and to light.",
        screens: web_screens(&a, b.as_ref(), "shot", "web"),
    })
}

fn clip_section(after: &Path, before: Option<&Path>) -> Result<Section> {
    let a = read_review(after)?.unwrap_or_default();
    let b = before.map(read_review).transpose()?;
    Ok(Section {
        anchor: "clips",
        heading: "Flows (clips)",
        intro: "Short recordings of the desktop page where feel matters, dark, looping.",
        screens: web_screens(&a, b.as_ref(), "clip", "clip"),
    })
}

fn tui_section(after: &Path, before: Option<&Path>) -> Section {
    let screens = VIEWS
        .iter()
        .map(|(stem, heading)| Screen {
            id: format!("tui/{stem}"),
            title: heading.to_string(),
            clip: false,
            looks: THEMES
                .iter()
                .map(|t| {
                    let name = format!("tui-{stem}-{}.png", t.name);
                    Look {
                        name: t.name.to_string(),
                        after: file_or_missing(after, &name),
                        before: before.map(|b| file_or_missing(b, &name)),
                    }
                })
                .collect(),
        })
        .collect();
    Section {
        anchor: "tui",
        heading: "Terminal UI",
        intro: "The demo fleet in vhs's terminal, a dark and a light theme.",
        screens,
    }
}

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
        "Update notice in the header; a paragraph description in the details",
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

/// The terminal UI's shots into `out` (`tui-<view>-<theme>.png`), from a
/// demo of the checkout at `root`. `best_effort` (the `--base` checkout):
/// a shot this demo can't take is skipped with a warning, not an error.
fn shoot_tui(root: &Path, out: &Path, keep: bool, best_effort: bool) -> Result<()> {
    let mut demo = Demo::start(root, "rlu", None)?;
    cmd::run(demo.sh(GONE_SESSION).stdin(std::process::Stdio::null()))?;
    cmd::run(demo.sh(DESCRIBE).stdin(std::process::Stdio::null()))?;
    let config = demo.dir.join("config/robot-overlord/config.toml");
    let base_config = std::fs::read_to_string(&config)?;
    // The demo never asks GitHub; the update shot turns the check on.
    const CHECK_OFF: &str = "[update]\ncheck = false";
    let update_shot = base_config.contains(CHECK_OFF);
    if !update_shot {
        let why = format!("the demo's config.toml lacks `{CHECK_OFF}` (scripts/demo/demo.sh)");
        if !best_effort {
            bail!("{why}");
        }
        eprintln!("warning: {}: {why}; no update notice shot", root.display());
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
        vhs(&list_and_overlay_tape(&demo.dir, out, t))?;
        vhs(&notices_tape(&demo.dir, out, t))?;
        for (i, shot) in SESSIONS.iter().enumerate() {
            if i > 0 {
                setup(shot.tint, false)?;
            }
            vhs(&session_tape(&demo.dir, out, t, shot))?;
        }
        // The update notice, then gone again for the next theme.
        let quiet = std::process::Stdio::null;
        if update_shot {
            cmd::run(demo.sh(UPDATE_ON).stdin(quiet()))?;
            setup(SESSIONS[0].tint, true)?;
            vhs(&update_tape(&demo.dir, out, t))?;
        }
        cmd::run(demo.sh(UPDATE_OFF).stdin(quiet()))?;
        // The dividers, on an older fleet, then the fleet as it was. (The
        // reset puts the config back: the line the dialog adds is gone.)
        cmd::run(demo.sh(&age_sql(-1)).stdin(quiet()))?;
        setup(SESSIONS[0].tint, false)?;
        vhs(&dividers_tape(&demo.dir, out, t))?;
        cmd::run(demo.sh(&age_sql(1)).stdin(quiet()))?;
    }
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
        "{}Screenshot \"{o}/tui-list-{n}.png\"\n\
         Sleep 1s\n\
         Type \":\"\n\
         Sleep 0.5s\n\
         Type \"overlord\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 3s\n\
         Screenshot \"{o}/tui-overlord-{n}.png\"\n\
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
         Screenshot \"{o}/tui-notice-plain-{n}.png\"\n\
         Sleep 1s\n\
         Escape\n\
         Sleep 0.5s\n\
         Type \"/\"\n\
         Type \"login-redirect\"\n\
         Sleep 0.5s\n\
         Enter\n\
         Sleep 2s\n\
         Screenshot \"{o}/tui-notice-folder-{n}.png\"\n\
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
         Screenshot \"{o}/tui-{stem}-{n}.png\"\n\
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
         Screenshot \"{o}/tui-update-list-{n}.png\"\n\
         Sleep 1s\n\
         Down 2\n\
         Sleep 1s\n\
         Enter\n\
         Sleep 2s\n\
         Screenshot \"{o}/tui-update-session-{n}.png\"\n\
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
        "{}Screenshot \"{o}/tui-dividers-list-{n}.png\"\n\
         Sleep 1s\n\
         Type \"-\"\n\
         Sleep 1s\n\
         Screenshot \"{o}/tui-dividers-dialog-{n}.png\"\n\
         Sleep 1s\n\
         Type \"+\"\n\
         Sleep 0.5s\n\
         Right 2\n\
         Sleep 1s\n\
         Screenshot \"{o}/tui-dividers-add-{n}.png\"\n\
         Sleep 1s\n\
         Enter\n\
         Sleep 1s\n\
         Escape\n\
         Sleep 1.5s\n\
         Screenshot \"{o}/tui-dividers-more-{n}.png\"\n\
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
         Screenshot \"{o}/tui-dividers-usage-{n}.png\"\n\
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tapes_shoot_each_view_per_theme() {
        let (d, o) = (Path::new("/d"), Path::new("/o"));
        let a = list_and_overlay_tape(d, o, &THEMES[1]);
        assert!(a.contains("Set Theme \"Builtin Tango Light\""));
        assert!(a.contains("source /d/env.sh && clear && rlord"));
        assert!(a.contains("Screenshot \"/o/tui-list-light.png\""));
        assert!(a.contains("Screenshot \"/o/tui-overlord-light.png\""));
        let e = notices_tape(d, o, &THEMES[0]);
        assert!(e.contains("Type \"resume after limit\""));
        assert!(e.contains("Type \"login-redirect\""));
        assert!(e.find("tui-notice-plain-dark.png") < e.find("tui-notice-folder-dark.png"));
        let b = session_tape(d, o, &THEMES[0], &SESSIONS[0]);
        assert!(b.contains("Screenshot \"/o/tui-session-dark.png\""));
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
        assert!(c.contains("Screenshot \"/o/tui-session-codex-dark.png\""));
        // Every view has a shot in every theme; each session shot its own
        // tint.
        let tints: std::collections::HashSet<_> = SESSIONS.iter().map(|s| s.tint).collect();
        assert_eq!(tints.len(), SESSIONS.len());
        for (stem, _) in VIEWS {
            for t in &THEMES {
                let shot = format!("/o/tui-{stem}-{}.png", t.name);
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
    fn options() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let here = Path::new("/w");
        let o = parse(&a(&[]), here).unwrap();
        assert!(o.tui && o.web && o.clips && o.base.is_none());
        assert_eq!(o.out, PathBuf::from("target/ui-shots"));
        let o = parse(
            &a(&[
                "--web",
                "--base",
                "origin/x",
                "--notes",
                "n.toml",
                "--no-clips",
                "--out",
                "o",
            ]),
            here,
        )
        .unwrap();
        assert!(o.web && !o.tui && !o.clips);
        assert_eq!(o.base.as_deref(), Some("origin/x"));
        assert_eq!(o.notes, Some(PathBuf::from("/w/n.toml")));
        assert_eq!(o.out, PathBuf::from("/w/o"));
        assert!(parse(&a(&["--base"]), here).is_err());
        assert!(parse(&a(&["--nope"]), here).is_err());
    }

    #[test]
    fn web_shots_pair_with_the_bases_by_id_and_look() {
        let dir = cmd::TempDir::new_in(&std::env::temp_dir(), "ui-shots-web-test").unwrap();
        let (after, before) = (dir.path().join("after"), dir.path().join("before"));
        std::fs::create_dir_all(&after).unwrap();
        std::fs::create_dir_all(&before).unwrap();
        std::fs::write(
            after.join("review.json"),
            r#"[{"kind":"shot","id":"list","title":"List","look":"dark","file":"web-list-dark.png"},
                {"kind":"shot","id":"list","title":"List","look":"light","file":"web-list-light.png"},
                {"kind":"shot","id":"overlord","title":"Overlord","look":"dark","file":"web-overlord-dark.png"},
                {"kind":"clip","id":"keys","title":"Keys","file":"clip-keys.webm","start":1.25}]"#,
        )
        .unwrap();
        std::fs::write(
            before.join("review.json"),
            r#"[{"kind":"shot","id":"list","title":"List","look":"dark","file":"web-list-dark.png"},
                {"kind":"shot","id":"overlord","title":"Overlord","look":"dark","missing":"Timeout 4000ms"}]"#,
        )
        .unwrap();
        let s = web_section(&after, Some(&before)).unwrap();
        let ids: Vec<_> = s.screens.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["web/list", "web/overlord"]);
        let list = &s.screens[0];
        assert_eq!(list.looks.len(), 2);
        assert_eq!(
            list.looks[0].before,
            Some(Src::File {
                path: before.join("web-list-dark.png"),
                start: 0.0
            })
        );
        assert_eq!(
            list.looks[1].before,
            Some(Src::Missing("not in the base's run".into()))
        );
        assert_eq!(
            s.screens[1].looks[0].before,
            Some(Src::Missing("Timeout 4000ms".into()))
        );
        let c = clip_section(&after, Some(&before)).unwrap();
        assert_eq!(c.screens.len(), 1);
        assert!(c.screens[0].clip);
        assert_eq!(c.screens[0].id, "clip/keys");
        assert_eq!(
            c.screens[0].looks[0].after,
            Src::File {
                path: after.join("clip-keys.webm"),
                start: 1.25
            }
        );
        // No base: nothing to pair.
        let s = web_section(&after, None).unwrap();
        assert!(s
            .screens
            .iter()
            .all(|x| x.looks.iter().all(|l| l.before.is_none())));
        // The base's run wrote nothing: each screen says so.
        let empty = dir.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let s = web_section(&after, Some(&empty)).unwrap();
        assert!(
            matches!(&s.screens[0].looks[0].before, Some(Src::Missing(w)) if w.contains("failed"))
        );
    }

    #[test]
    fn terminal_shots_are_found_by_view_and_theme() {
        let dir = cmd::TempDir::new_in(&std::env::temp_dir(), "ui-shots-tui-test").unwrap();
        std::fs::write(dir.path().join("tui-list-dark.png"), b"png").unwrap();
        let s = tui_section(dir.path(), None);
        assert_eq!(s.screens.len(), VIEWS.len());
        assert_eq!(s.screens[0].id, "tui/list");
        assert!(matches!(s.screens[0].looks[0].after, Src::File { .. }));
        assert!(matches!(s.screens[0].looks[1].after, Src::Missing(_)));
    }
}
