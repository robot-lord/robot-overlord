//! The review page `cargo xtask ui-shots` writes (`ui_shots.rs` takes the
//! shots): one self-contained HTML file, every image and clip inline as a
//! data URI, so it can be published as it is (a claude.ai Artifact: data
//! URIs only, under 16 MiB).
//!
//! The round's author explains it in a notes file (TOML, `--notes`, default
//! `target/ui-shots/notes.toml`):
//!
//! ```toml
//! summary = """
//! What changed this round: paragraphs, `- ` lines as a list, `code`.
//! """
//! [screens]
//! "web/list" = "What to look at on this screen."
//! ```
//!
//! Each screen's id is shown on the page beside its title.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// One picture or clip of one version, or why it is missing.
#[derive(Debug, Clone, PartialEq)]
pub enum Src {
    /// `start`: seconds to cut from a clip's start (its page load).
    File {
        path: PathBuf,
        start: f64,
    },
    Missing(String),
}

/// One look of a screen (`dark`, `light`; "" for a clip): this version's
/// and, with `--base`, the base's.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub name: String,
    pub after: Src,
    pub before: Option<Src>,
}

/// One screen (or clip) on the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    /// `web/list`, `tui/session`, `clip/keys`: what the notes file names.
    pub id: String,
    pub title: String,
    pub clip: bool,
    pub looks: Vec<Look>,
}

/// A group of screens under one heading.
pub struct Section {
    pub anchor: &'static str,
    pub heading: &'static str,
    pub intro: &'static str,
    pub screens: Vec<Screen>,
}

/// The page's header: what was shot.
pub struct Meta {
    pub after: String,
    pub before: Option<String>,
    pub taken: String,
    pub command: String,
}

/// The round's notes.
#[derive(Debug, Default, PartialEq)]
pub struct Notes {
    pub summary: String,
    pub screens: BTreeMap<String, String>,
}

impl Notes {
    /// The notes file, if there is one at `path`.
    pub fn load(path: &Path) -> Result<Notes> {
        if !path.is_file() {
            return Ok(Notes::default());
        }
        let text = std::fs::read_to_string(path)?;
        Notes::parse(&text).with_context(|| format!("reading {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Notes> {
        let t: toml::Table = toml::from_str(text)?;
        let mut n = Notes::default();
        for (k, v) in &t {
            match (k.as_str(), v) {
                ("summary", toml::Value::String(s)) => n.summary = s.clone(),
                ("screens", toml::Value::Table(s)) => {
                    for (id, note) in s {
                        let note = note
                            .as_str()
                            .with_context(|| format!("screens.{id:?} is not text"))?;
                        n.screens.insert(id.clone(), note.to_string());
                    }
                }
                _ => anyhow::bail!("unknown key {k:?} (summary = \"…\", [screens] id = \"…\")"),
            }
        }
        Ok(n)
    }

    /// Ids the notes name that no screen has (a typo, or a screen gone).
    pub fn unknown<'a>(&'a self, sections: &[Section]) -> Vec<&'a str> {
        self.screens
            .keys()
            .filter(|id| {
                !sections
                    .iter()
                    .any(|s| s.screens.iter().any(|x| &x.id == *id))
            })
            .map(String::as_str)
            .collect()
    }
}

pub fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

/// A line of note text: escaped, `code` spans kept.
fn inline(s: &str) -> String {
    let mut out = String::new();
    for (i, part) in s.split('`').enumerate() {
        if i % 2 == 1 {
            out.push_str(&format!("<code>{}</code>", escape(part)));
        } else {
            out.push_str(&escape(part));
        }
    }
    out
}

/// Note text as HTML: blank lines end a paragraph, `- ` lines make a list.
pub fn render_text(text: &str) -> String {
    let mut out = String::new();
    for block in text.trim().split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let mut para: Vec<String> = Vec::new();
        let mut items: Vec<String> = Vec::new();
        let flush_para = |para: &mut Vec<String>, out: &mut String| {
            if !para.is_empty() {
                out.push_str(&format!("<p>{}</p>\n", inline(&para.join(" "))));
                para.clear();
            }
        };
        let flush_items = |items: &mut Vec<String>, out: &mut String| {
            if !items.is_empty() {
                out.push_str("<ul>\n");
                for i in items.iter() {
                    out.push_str(&format!("<li>{}</li>\n", inline(i)));
                }
                out.push_str("</ul>\n");
                items.clear();
            }
        };
        for l in lines {
            if let Some(item) = l.strip_prefix("- ") {
                flush_para(&mut para, &mut out);
                items.push(item.to_string());
            } else if !items.is_empty() {
                // A list item's continuation line.
                let last = items.last_mut().expect("non-empty");
                last.push(' ');
                last.push_str(l);
            } else {
                para.push(l.to_string());
            }
        }
        flush_para(&mut para, &mut out);
        flush_items(&mut items, &mut out);
    }
    out
}

/// The page. `embed` turns a file into a data URI (images and clips).
pub fn page(
    meta: &Meta,
    notes: &Notes,
    sections: &[Section],
    embed: &mut dyn FnMut(&Path, f64, bool) -> Result<String>,
) -> Result<String> {
    let compare = meta.before.is_some();
    let mut body = String::new();
    body.push_str("<header>\n<h1>rlord UI review</h1>\n<p class=\"sub\">");
    match &meta.before {
        Some(b) => body.push_str(&format!(
            "<b>After</b> {} · <b>before</b> {}",
            escape(&meta.after),
            escape(b)
        )),
        None => body.push_str(&escape(&meta.after)),
    }
    body.push_str(&format!(
        "<br>Taken {} by <code>{}</code>: the demo fleet (made-up sessions, stand-in agents, no model).</p>\n",
        escape(&meta.taken),
        escape(&meta.command)
    ));
    body.push_str("<nav class=\"toc\">");
    if !notes.summary.trim().is_empty() {
        body.push_str("<a href=\"#changed\">What changed</a>");
    }
    for s in sections.iter().filter(|s| !s.screens.is_empty()) {
        body.push_str(&format!("<a href=\"#{}\">{}</a>", s.anchor, s.heading));
    }
    body.push_str("</nav>\n");
    body.push_str("<div class=\"controls\" role=\"group\" aria-label=\"view\">");
    body.push_str(
        "<span>Look <button type=\"button\" data-look=\"both\">both</button>\
         <button type=\"button\" data-look=\"dark\">dark</button>\
         <button type=\"button\" data-look=\"light\">light</button></span>",
    );
    if compare {
        body.push_str(
            "<span>Compare <button type=\"button\" data-mode=\"side\">side by side</button>\
             <button type=\"button\" data-mode=\"flip\">flip (tap a picture)</button></span>",
        );
    }
    body.push_str("</div>\n</header>\n<main>\n");
    if !notes.summary.trim().is_empty() {
        body.push_str(&format!(
            "<section id=\"changed\" class=\"summary\"><h2>What changed this round</h2>\n{}</section>\n",
            render_text(&notes.summary)
        ));
    }
    for s in sections.iter().filter(|s| !s.screens.is_empty()) {
        body.push_str(&format!(
            "<section id=\"{}\"><h2>{}</h2>\n<p class=\"intro\">{}</p>\n",
            s.anchor,
            escape(s.heading),
            escape(s.intro)
        ));
        for sc in &s.screens {
            body.push_str(&screen(sc, notes, compare, embed)?);
        }
        body.push_str("</section>\n");
    }
    Ok(format!(
        "{PAGE_HEAD}{body}</main>\n<script>\n{SCRIPT}</script>\n</body>\n</html>\n"
    ))
}

fn screen(
    sc: &Screen,
    notes: &Notes,
    compare: bool,
    embed: &mut dyn FnMut(&Path, f64, bool) -> Result<String>,
) -> Result<String> {
    let anchor = sc.id.replace('/', "-");
    let mut o = format!(
        "<article id=\"{anchor}\"><h3>{} <code class=\"id\">{}</code></h3>\n",
        escape(&sc.title),
        escape(&sc.id)
    );
    if let Some(n) = notes.screens.get(&sc.id) {
        o.push_str(&format!("<div class=\"note\">{}</div>\n", render_text(n)));
    }
    let figure = |embed: &mut dyn FnMut(&Path, f64, bool) -> Result<String>,
                  src: &Src,
                  which: &str,
                  caption: &str|
     -> Result<String> {
        let alt = escape(&format!("{}, {caption}", sc.title));
        let media = match src {
            // (A clip too big to inline is left off, saying why.)
            Src::File { path, start } if sc.clip => match embed(path, *start, true) {
                Ok(uri) => format!(
                    "<video src=\"{uri}\" autoplay loop muted playsinline controls aria-label=\"{alt}\"></video>"
                ),
                Err(e) => format!(
                    "<div class=\"missing\"><b>Left off.</b> {}</div>",
                    escape(&format!("{e:#}"))
                ),
            },
            Src::File { path, start } => format!(
                "<img alt=\"{alt}\" loading=\"lazy\" src=\"{}\">",
                embed(path, *start, false)?
            ),
            Src::Missing(why) => format!(
                "<div class=\"missing\"><b>Not on this version.</b> {}</div>",
                escape(why)
            ),
        };
        Ok(format!(
            "<figure class=\"{which}\">{media}<figcaption>{}</figcaption></figure>\n",
            escape(caption)
        ))
    };
    if compare {
        // One row per look: before, then after.
        for l in &sc.looks {
            let label = |w: &str| {
                if l.name.is_empty() {
                    w.to_string()
                } else {
                    format!("{w}, {}", l.name)
                }
            };
            let before = l
                .before
                .clone()
                .unwrap_or_else(|| Src::Missing("not taken".into()));
            o.push_str(&format!(
                "<div class=\"pair cmp{}\">\n",
                look_class(&l.name)
            ));
            o.push_str(&figure(embed, &before, "before", &label("before"))?);
            o.push_str(&figure(embed, &l.after, "after", &label("after"))?);
            o.push_str("</div>\n");
        }
    } else {
        // The looks side by side.
        o.push_str("<div class=\"pair\">\n");
        for l in &sc.looks {
            let caption = if l.name.is_empty() {
                "this checkout".to_string()
            } else {
                l.name.clone()
            };
            let class = format!("one{}", look_class(&l.name));
            o.push_str(&figure(embed, &l.after, class.trim(), &caption)?);
        }
        o.push_str("</div>\n");
    }
    o.push_str("</article>\n");
    Ok(o)
}

fn look_class(name: &str) -> String {
    if name.is_empty() {
        String::new()
    } else {
        format!(" look-{name}")
    }
}

const PAGE_HEAD: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>rlord UI review</title>
<meta name="claude:search" content="A review page of screenshots of rlord, a terminal and web manager for AI coding sessions. Each screen of the desktop web page and the terminal UI is shown in dark and light, before and after a change, with a note on what to look at. Short looping clips show flows where feel matters.">
<style>
/* VOICE plain review sheet; IDEA a contact sheet; PICTURE the screenshots;
   COLOUR neutral page, one accent; TYPE system UI; LAYOUT pairs that stack. */
:root { color-scheme: light dark; --bg: #f6f6f4; --fg: #1d1d1f; --muted: #5f5f67; --frame: #d4d4d8;
  --panel: #ffffff; --accent: #5b4bc4; }
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) { --bg: #16161a; --fg: #ececf0; --muted: #a0a0aa; --frame: #34343c;
    --panel: #1e1e23; --accent: #a99bff; }
}
:root[data-theme="dark"] { color-scheme: dark; --bg: #16161a; --fg: #ececf0; --muted: #a0a0aa;
  --frame: #34343c; --panel: #1e1e23; --accent: #a99bff; }
:root[data-theme="light"] { color-scheme: light; }
* { box-sizing: border-box; min-width: 0; }
body { margin: 0; background: var(--bg); color: var(--fg);
  font: 16px/1.55 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; overflow-x: clip; }
header, main { max-width: 1800px; margin: 0 auto; padding: 0 16px; }
header { padding-top: 24px; }
h1 { font-size: 26px; line-height: 1.1; margin: 0 0 6px; }
.sub { color: var(--muted); margin: 0 0 12px; font-size: 14px; }
code { font: 0.9em ui-monospace, Menlo, monospace; overflow-wrap: anywhere; }
.toc { display: flex; flex-wrap: wrap; gap: 4px 16px; margin: 0 0 12px; }
.toc a { color: var(--accent); }
.controls { position: sticky; top: 0; z-index: 2; display: flex; flex-wrap: wrap; gap: 8px 20px;
  padding: 8px 0; background: var(--bg); border-bottom: 1px solid var(--frame); font-size: 14px; }
.controls button { font: inherit; color: var(--fg); background: var(--panel); border: 1px solid var(--frame);
  border-radius: 6px; padding: 6px 10px; margin-left: 4px; min-height: 36px; cursor: pointer; }
.controls button[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); font-weight: 600; }
.controls button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
h2 { font-size: 21px; margin: 36px 0 4px; }
.intro { color: var(--muted); margin: 0 0 8px; }
.summary { background: var(--panel); border: 1px solid var(--frame); border-radius: 8px; padding: 4px 18px 10px;
  margin-top: 20px; max-width: 980px; }
.summary h2 { margin-top: 14px; }
article { margin: 28px 0 0; }
h3 { font-size: 17px; margin: 0 0 6px; }
h3 .id { color: var(--muted); font-weight: 400; font-size: 13px; margin-left: 6px; }
.note { max-width: 980px; border-left: 3px solid var(--accent); padding: 0 0 0 12px; margin: 0 0 10px; }
.note p, .note ul { margin: 4px 0; }
.pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 340px), 1fr)); gap: 14px;
  margin-bottom: 14px; }
figure { margin: 0; }
img, video { display: block; width: 100%; height: auto; border: 1px solid var(--frame); border-radius: 6px;
  background: #000; }
figcaption { color: var(--muted); font-size: 13px; margin-top: 4px; }
.missing { aspect-ratio: 16 / 10; display: grid; place-content: center; text-align: center; padding: 16px;
  border: 1px dashed var(--frame); border-radius: 6px; color: var(--muted); font-size: 14px; }
.missing b { color: var(--fg); display: block; margin-bottom: 4px; }
body.only-dark .look-light, body.only-light .look-dark { display: none; }
body.flip .cmp { grid-template-columns: minmax(0, 1fr); max-width: 1440px; cursor: pointer; }
body.flip .cmp figure.before { display: none; }
body.flip .cmp.show-before figure.before { display: block; }
body.flip .cmp.show-before figure.after { display: none; }
@media (prefers-reduced-motion: reduce) { video { animation: none; } }
</style>
</head>
<body>
"#;

/// The look and compare switches (remembered in this browser if it can).
const SCRIPT: &str = r#"{
  const store = (k, v) => { try { if (v === undefined) return localStorage.getItem(k); localStorage.setItem(k, v); } catch (e) {} return null; };
  const set = (attr, value, cls) => {
    for (const b of document.querySelectorAll(`[data-${attr}]`)) b.setAttribute("aria-pressed", String(b.dataset[attr] === value));
    cls(value);
    store(`ui-shots-${attr}`, value);
  };
  const look = (v) => { document.body.classList.toggle("only-dark", v === "dark"); document.body.classList.toggle("only-light", v === "light"); };
  const mode = (v) => document.body.classList.toggle("flip", v === "flip");
  for (const b of document.querySelectorAll("[data-look]")) b.addEventListener("click", () => set("look", b.dataset.look, look));
  for (const b of document.querySelectorAll("[data-mode]")) b.addEventListener("click", () => set("mode", b.dataset.mode, mode));
  set("look", store("ui-shots-look") || "both", look);
  if (document.querySelector("[data-mode]")) set("mode", store("ui-shots-mode") || "side", mode);
  for (const p of document.querySelectorAll(".cmp")) p.addEventListener("click", (e) => {
    if (!document.body.classList.contains("flip") || e.target.closest("video")) return;
    p.classList.toggle("show-before");
  });
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(path: &str) -> Src {
        Src::File {
            path: PathBuf::from(path),
            start: 0.0,
        }
    }

    fn sections(before: bool) -> Vec<Section> {
        let b = |p: &str| before.then(|| shot(p));
        vec![Section {
            anchor: "web",
            heading: "Desktop web page",
            intro: "intro",
            screens: vec![
                Screen {
                    id: "web/list".into(),
                    title: "Session list".into(),
                    clip: false,
                    looks: vec![
                        Look {
                            name: "dark".into(),
                            after: shot("a-dark"),
                            before: b("b-dark"),
                        },
                        Look {
                            name: "light".into(),
                            after: shot("a-light"),
                            before: before.then(|| Src::Missing("no <keys>".into())),
                        },
                    ],
                },
                Screen {
                    id: "clip/keys".into(),
                    title: "Keys".into(),
                    clip: true,
                    looks: vec![Look {
                        name: String::new(),
                        after: Src::File {
                            path: "clip".into(),
                            start: 1.5,
                        },
                        before: b("clip-b"),
                    }],
                },
            ],
        }]
    }

    fn embed(p: &Path, start: f64, clip: bool) -> Result<String> {
        Ok(format!(
            "data:{};base64,{}@{start}",
            if clip { "video/webm" } else { "image/webp" },
            p.display()
        ))
    }

    fn meta(before: bool) -> Meta {
        Meta {
            after: "feat @ abc".into(),
            before: before.then(|| "origin/x @ def".into()),
            taken: "2026-12-09 10:00".into(),
            command: "cargo xtask ui-shots --web".into(),
        }
    }

    #[test]
    fn notes_parse_and_name_unknown_screens() {
        let n = Notes::parse(
            "summary = \"\"\"\nRound 5.\n\"\"\"\n[screens]\n\"web/list\" = \"the rows\"\n\"web/nope\" = \"x\"\n",
        )
        .unwrap();
        assert_eq!(n.summary.trim(), "Round 5.");
        assert_eq!(n.screens["web/list"], "the rows");
        assert_eq!(n.unknown(&sections(false)), vec!["web/nope"]);
        assert!(Notes::parse("sumary = \"x\"").is_err());
        assert!(Notes::parse("[screens]\n\"web/list\" = 3").is_err());
        assert_eq!(
            Notes::load(Path::new("/no/such/notes.toml")).unwrap(),
            Notes::default()
        );
    }

    #[test]
    fn text_is_escaped_with_paragraphs_lists_and_code() {
        let h = render_text("One <b>\nline.\n\n- a `x<y`\n  more\n- b\n\nEnd & done");
        assert_eq!(
            h,
            "<p>One &lt;b&gt; line.</p>\n<ul>\n<li>a <code>x&lt;y</code> more</li>\n<li>b</li>\n</ul>\n<p>End &amp; done</p>\n"
        );
        assert_eq!(render_text("  \n\n "), "");
    }

    #[test]
    fn before_and_after_pair_per_look() {
        let notes =
            Notes::parse("summary = \"Did `x`.\"\n[screens]\n\"web/list\" = \"Look at <this>\"")
                .unwrap();
        let html = page(&meta(true), &notes, &sections(true), &mut embed).unwrap();
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<meta name=\"claude:search\""));
        assert!(html.contains("What changed this round"));
        assert!(html.contains("<p>Did <code>x</code>.</p>"));
        assert!(html.contains("Look at &lt;this&gt;"));
        assert!(html.contains("data-mode=\"flip\""));
        // Before, then after, in each look's row.
        let dark = html.find("pair cmp look-dark").unwrap();
        let b = html[dark..].find("b-dark").unwrap();
        let a = html[dark..].find("a-dark").unwrap();
        assert!(b < a);
        // A screen the base doesn't have says why.
        assert!(html.contains("Not on this version.</b> no &lt;keys&gt;"));
        // A clip is a looping video, cut where the page had loaded.
        assert!(html.contains("<video src=\"data:video/webm;base64,clip@1.5\" autoplay loop muted"));
        assert!(html.contains("id=\"clip-keys\""));
        assert!(html.contains("<code class=\"id\">web/list</code>"));
    }

    #[test]
    fn a_clip_too_big_is_left_off_not_fatal() {
        let mut big = |p: &Path, s: f64, clip: bool| {
            if clip {
                anyhow::bail!("clip is 3000 KiB")
            }
            embed(p, s, clip)
        };
        let html = page(&meta(false), &Notes::default(), &sections(false), &mut big).unwrap();
        assert!(html.contains("<b>Left off.</b> clip is 3000 KiB"));
        assert!(!html.contains("<video"));
    }

    #[test]
    fn without_a_base_the_looks_sit_side_by_side() {
        let html = page(
            &meta(false),
            &Notes::default(),
            &sections(false),
            &mut embed,
        )
        .unwrap();
        assert!(!html.contains("data-mode="));
        assert!(!html.contains("What changed"));
        assert!(!html.contains("figure class=\"before\""));
        assert!(html.contains("<figure class=\"one look-dark\">"));
        assert!(html.contains("<figcaption>light</figcaption>"));
        assert_eq!(html.matches("data:image/webp").count(), 2);
    }
}
