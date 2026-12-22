//! `cargo xtask web e2e`: the desktop page in a real browser (Playwright,
//! Chromium, headless) against a scratch rlord. It starts:
//!
//! - a demo rlord with stand-in agents (`scripts/demo/demo.sh --web`: its
//!   own data, config and tmux socket, `RLORD_NO_LOGIN_SHELL=1`, a
//!   stand-in login shell, the plugin on a free port of `127.0.0.1`);
//! - its web plugin (`rlord web url`, which prints the page's address);
//! - the Playwright project `playwright.config.ts` (`test/web-e2e/`).
//!
//! The tests are told (environment): `RLORD_E2E_URL` (the page, with its
//! token), `RLORD_E2E_SHOTS` (where screenshots go), `RLORD_E2E_TMUX` and
//! `RLORD_E2E_SOCKET` (to look at the demo's tmux: `tmux -L`), and
//! `RLORD_E2E_DAEMON` (the demo daemon's socket) with `RLORD_E2E_CONFIG`
//! (its `config.toml`), to change a key and reload. Never `tmux -L rlord`
//! or the default server, no real agent, no model.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

use crate::cmd::{self, run};
use crate::demo::Demo;
use crate::web;

const CONFIG: &str = "playwright.config.ts";

const USAGE: &str =
    "usage: cargo xtask web e2e [--shots DIR] [--grep PATTERN] [--repeat-each N] [--headed]

  the desktop page in headless Chromium (Playwright) against a demo rlord with stand-in
  agents; screenshots into --shots (default target/web-e2e/shots). --repeat-each runs
  each test N times against the one demo (flake hunting, with RLORD_E2E_THROTTLE=4 for
  a slower page CPU; a spec that leaves the demo changed fails its repeats).
  RLORD_WEB_E2E_KEEP=1 leaves the demo running afterwards.";

/// The task's options.
#[derive(Debug, Default, PartialEq, Eq)]
struct Opts {
    shots: Option<PathBuf>,
    grep: Option<String>,
    repeat_each: Option<u32>,
    headed: bool,
}

fn parse(args: &[String]) -> Result<Opts> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--shots" => o.shots = Some(it.next().context("--shots needs a folder")?.into()),
            "--grep" => o.grep = Some(it.next().context("--grep needs a pattern")?.clone()),
            "--repeat-each" => {
                let n = it.next().context("--repeat-each needs a count")?;
                o.repeat_each = Some(n.parse().context("--repeat-each needs a count")?);
            }
            "--headed" => o.headed = true,
            _ => return cmd::usage(USAGE),
        }
    }
    Ok(o)
}

pub fn main(root: &Path, ui: &Path, args: &[String], invoked_from: &Path) -> Result<()> {
    let opts = parse(args)?;
    prepare(ui)?;
    let shots = match opts.shots {
        Some(p) if p.is_absolute() => p,
        Some(p) => invoked_from.join(p),
        None => root.join("target/web-e2e/shots"),
    };
    std::fs::create_dir_all(&shots)?;

    let demo = Demo::start(root, "rlord-web-e2e", &[], &[])?;
    let mut c = playwright(ui, &demo, &shots)?;
    if let Some(g) = &opts.grep {
        c.args(["--grep", g]);
    }
    if let Some(n) = opts.repeat_each {
        c.args(["--repeat-each", &n.to_string()]);
    }
    if opts.headed {
        c.arg("--headed");
    }
    let r = run(&mut c);
    drop(demo);
    r.context("the desktop page's browser tests failed")?;
    println!("screenshots in {}", shots.display());
    Ok(())
}

/// The review page's screens (`ui-shots --web`): `test/web-e2e/review.spec.ts`
/// from `ui` (this checkout's tests) against a demo of the checkout at
/// `demo_root` (this one, or `--base`'s), into `shots`. With `clips`, also
/// its short recorded flows.
pub fn review(demo_root: &Path, ui: &Path, shots: &Path, clips: bool) -> Result<()> {
    prepare(ui)?;
    std::fs::create_dir_all(shots)?;
    let demo = Demo::start(demo_root, "rlord-review", &[], &[])?;
    let mut c = playwright(ui, &demo, shots)?;
    c.env("RLORD_E2E_REVIEW", "1")
        .env("RLORD_E2E_CLIPS", if clips { "1" } else { "0" });
    let r = run(&mut c);
    drop(demo);
    r.context("the review page's browser run failed")
}

/// What the demo needs, the page's tools and Playwright's Chromium.
fn prepare(ui: &Path) -> Result<()> {
    for tool in ["tmux", "sqlite3", "python3"] {
        if which(tool).is_none() {
            bail!("web e2e needs {tool} (the demo uses it)");
        }
    }
    web::ensure_installed(ui)?;
    install_browser(ui)
}

/// `playwright test` against `demo`'s page, told where everything is.
fn playwright(ui: &Path, demo: &Demo, shots: &Path) -> Result<Command> {
    let tmux = which("tmux").context("tmux")?;
    let out = cmd::output(&mut demo.rlord(&["web", "url"])?)?;
    let url = page_url(&out).with_context(|| format!("`rlord web url` printed no URL:\n{out}"))?;
    let mut c = web::tool(ui, "playwright")?;
    c.args(["test", "--config", CONFIG]);
    c.env("RLORD_E2E_URL", &url)
        .env("RLORD_E2E_SHOTS", shots)
        .env("RLORD_E2E_TMUX", &tmux)
        .env("RLORD_E2E_SOCKET", &demo.socket)
        .env("RLORD_E2E_DAEMON", demo.daemon_socket())
        .env("RLORD_E2E_CONFIG", demo.config_path());
    Ok(c)
}

/// Playwright's Chromium, if it isn't cached yet (`--with-deps` on CI,
/// whose runner may lack the libraries; it uses sudo there).
pub(crate) fn install_browser(ui: &Path) -> Result<()> {
    let mut c = web::tool(ui, "playwright")?;
    c.arg("install");
    if std::env::var_os("CI").is_some() {
        c.arg("--with-deps");
    }
    c.arg("chromium");
    run(&mut c)
}

/// The page's address in `rlord web url`'s output: the first
/// `http://127.0.0.1:…` word.
fn page_url(out: &str) -> Option<String> {
    out.split_whitespace()
        .find(|w| w.starts_with("http://127.0.0.1:"))
        .map(str::to_string)
}

fn which(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join(program))
            .find(|f| f.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_url_is_found() {
        let out = "rlord-web is running\n  http://127.0.0.1:47999/#t=abc123\n";
        assert_eq!(
            page_url(out).as_deref(),
            Some("http://127.0.0.1:47999/#t=abc123")
        );
        assert_eq!(page_url("not running"), None);
        // Only loopback.
        assert_eq!(page_url("http://localhost:1/#t=x"), None);
    }

    #[test]
    fn options() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(parse(&a(&[])).unwrap(), Opts::default());
        let o = parse(&a(&["--shots", "x", "--grep", "keys", "--headed"])).unwrap();
        assert_eq!(o.shots, Some(PathBuf::from("x")));
        assert_eq!(o.grep.as_deref(), Some("keys"));
        assert!(o.headed);
        assert_eq!(
            parse(&a(&["--repeat-each", "5"])).unwrap().repeat_each,
            Some(5)
        );
        assert!(parse(&a(&["--repeat-each", "x"])).is_err());
        assert!(parse(&a(&["--nope"])).is_err());
        assert!(parse(&a(&["--shots"])).is_err());
    }
}
