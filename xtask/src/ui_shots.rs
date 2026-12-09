//! `cargo xtask ui-shots [--out DIR] [--keep]`: screenshots of rlord's UI
//! from this checkout, in a dark and a light terminal, on one page to
//! review.
//!
//! It starts the throwaway demo (`scripts/demo/demo.sh` builds this
//! checkout; made-up sessions, stand-in agents, its own data, config and
//! tmux server, no model) and has vhs (a real terminal) take three views
//! per theme: the list, an agent session attached, and the overlord's
//! overlay over the list. Per theme it sets the list's colours
//! (`theme = "rlord-dark"` / `"rlord-light"`, then `rlord reset`) and the
//! agent bar's band: vhs's terminal never reports a light or dark
//! background, so it runs rlord's own theme hook on the demo's server.
//! The PNGs and `index.html` (images inline, dark and light side by side)
//! land in the output folder (default `target/ui-shots`).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};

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
const VIEWS: [(&str, &str); 3] = [
    ("list", "Session list"),
    ("session", "Agent session"),
    ("overlord", "Overlord overlay"),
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
    let config = demo.dir.join("config/robot-overlord/config.toml");
    let base_config = std::fs::read_to_string(&config)?;
    for t in &THEMES {
        std::fs::write(&config, format!("theme = \"{}\"\n{base_config}", t.rlord))?;
        // The list and the overlord's bar take the new theme.
        cmd::run(
            demo.sh("rlord reset >/dev/null")
                .stdin(std::process::Stdio::null()),
        )?;
        // The band, as a terminal of this kind reporting its background
        // would set it (rlord's hook; none on tmux before 3.6: plain bar).
        let _ = cmd::status_quiet(demo.tmux()?.args(["set-hook", "-gR", t.hook]));
        vhs(&list_and_overlay_tape(&demo.dir, &out, t))?;
        vhs(&session_tape(&demo.dir, &out, t))?;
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

/// The terminal every shot is taken in, opened on the list (past the
/// first-run prompt, at the top).
fn tape_head(demo: &Path, t: &Theme) -> String {
    format!(
        "Set Shell \"bash\"\n\
         Set FontSize 15\n\
         Set Width 1600\n\
         Set Height 940\n\
         Set Padding 16\n\
         Set Theme \"{vhs}\"\n\
         Set TypingSpeed 0\n\
         Hide\n\
         Type \"source {d}/env.sh && clear && rlord\"\n\
         Enter\n\
         Sleep 3s\n\
         Escape\n\
         Sleep 1s\n\
         Type \"g\"\n\
         Sleep 1s\n\
         Show\n\
         Sleep 1s\n",
        vhs = t.vhs,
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

/// A session waiting on you, attached (its bar, hints and band).
fn session_tape(demo: &Path, out: &Path, t: &Theme) -> String {
    let o = out.display();
    let n = t.name;
    format!(
        "{}Down 3\n\
         Sleep 1s\n\
         Enter\n\
         Sleep 2s\n\
         Screenshot \"{o}/session-{n}.png\"\n\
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
                data = base64(&png),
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

/// Standard base64 (with padding).
fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0x00]), "//4A");
    }

    #[test]
    fn tapes_shoot_each_view_per_theme() {
        let (d, o) = (Path::new("/d"), Path::new("/o"));
        let a = list_and_overlay_tape(d, o, &THEMES[1]);
        assert!(a.contains("Set Theme \"Builtin Tango Light\""));
        assert!(a.contains("source /d/env.sh && clear && rlord"));
        assert!(a.contains("Screenshot \"/o/list-light.png\""));
        assert!(a.contains("Screenshot \"/o/overlord-light.png\""));
        let b = session_tape(d, o, &THEMES[0]);
        assert!(b.contains("Screenshot \"/o/session-dark.png\""));
        // Every view has a shot in every theme.
        for (stem, _) in VIEWS {
            for t in &THEMES {
                let shot = format!("/o/{stem}-{}.png", t.name);
                let tapes = [list_and_overlay_tape(d, o, t), session_tape(d, o, t)];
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
        assert_eq!(html.matches("data:image/png;base64,cG5n").count(), 6);
        assert!(html.contains("<title>rlord UI shots</title>"));
        assert!(html.find("Session list") < html.find("Overlord overlay"));
    }
}
