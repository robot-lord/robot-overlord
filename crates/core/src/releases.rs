//! rlord's own releases: the newest one on GitHub (the daemon's update
//! check, every four hours), how two versions compare, and how this copy of rlord is
//! updated (by the way it was installed). Plain code: the daemon
//! (`update_check.rs`) keeps the state and the schedule, the TUI shows
//! the notice.
//!
//! The list comes from the same place `update.sh` reads it: `gh release
//! list` when the GitHub CLI is logged in, else GitHub's public releases
//! API through `curl`. Each runs with a time limit; nothing is installed.

use std::cmp::Ordering;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::Value;

pub const REPO: &str = "robot-lord/robot-overlord";
/// Between two checks that worked (a failed one is tried again at the
/// daemon's next hourly wake).
pub const INTERVAL_MS: i64 = 4 * 60 * 60 * 1000;
/// Each command the check runs (`gh`, `curl`).
const LIMIT: Duration = Duration::from_secs(10);

/// One release: its tag (`v1.2.3`, `v1.3.0-dev.1`), whether GitHub
/// marks it a pre-release (a development build), and whether it is still
/// a draft (being released: not out yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
    pub draft: bool,
}

/// A version, `X.Y.Z` or `X.Y.Z-pre` (a leading `v` allowed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    nums: [u64; 3],
    pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix('v').unwrap_or(s);
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (s, None),
        };
        let mut it = core.split('.').map(|n| n.parse::<u64>().ok());
        let nums = [it.next()??, it.next()??, it.next()??];
        if it.next().is_some() {
            return None;
        }
        Some(Version { nums, pre })
    }
}

impl Ord for Version {
    /// Semver order, as `update.sh`'s `newer`: a pre-release (`X.Y.Z-dev.N`)
    /// sorts below its `X.Y.Z`; pre-releases by their dot-separated parts,
    /// numbers as numbers (`dev.10` after `dev.9`).
    fn cmp(&self, other: &Self) -> Ordering {
        self.nums
            .cmp(&other.nums)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => pre_cmp(a, b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn pre_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    _ => x.cmp(y),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

/// Whether version `a` is newer than `b`. False when either isn't one.
pub fn newer(a: &str, b: &str) -> bool {
    matches!((Version::parse(a), Version::parse(b)), (Some(a), Some(b)) if a > b)
}

/// The newest published release on the channel: `dev_builds` lets
/// pre-releases in (`dev_builds`); otherwise only stable ones count.
/// Drafts never do. Its version without the `v`.
pub fn newest(releases: &[Release], dev_builds: bool) -> Option<String> {
    releases
        .iter()
        .filter(|r| !r.draft && (dev_builds || !r.prerelease))
        .filter_map(|r| Version::parse(&r.tag).map(|v| (v, r)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r.tag.trim().trim_start_matches('v').to_string())
}

/// Whether `[update] channel` takes development builds for this install:
/// `dev`, on an Apple Silicon Mac (the only platform they are built for),
/// installed by get.sh or `rlord update` (the only way to get one:
/// Homebrew, cargo and the packages only ever have stable releases).
pub fn dev_builds(channel: &str, install: Install) -> bool {
    channel.trim() == "dev"
        && cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && install == Install::Script
}

/// `gh release list --json tagName,isPrerelease,isDraft`.
pub fn parse_gh(json: &str) -> Result<Vec<Release>> {
    parse(json, "tagName", "isPrerelease", "isDraft")
}

/// GitHub's `GET /repos/{repo}/releases`.
pub fn parse_api(json: &str) -> Result<Vec<Release>> {
    parse(json, "tag_name", "prerelease", "draft")
}

fn parse(json: &str, tag: &str, pre: &str, draft: &str) -> Result<Vec<Release>> {
    let v: Value = serde_json::from_str(json).context("release list isn't JSON")?;
    let Some(a) = v.as_array() else {
        bail!("release list isn't a list");
    };
    Ok(a.iter()
        .filter_map(|r| {
            Some(Release {
                tag: r.get(tag)?.as_str()?.to_string(),
                prerelease: r.get(pre).and_then(Value::as_bool).unwrap_or(false),
                draft: r.get(draft).and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect())
}

/// Whether a check is due: never checked, `INTERVAL_MS` since the last,
/// or the clock went back past it.
pub fn due(last_at: Option<i64>, now: i64) -> bool {
    last_at.is_none_or(|t| now - t >= INTERVAL_MS || t > now)
}

/// Which way a check got its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// `gh release list` (the GitHub CLI, logged in).
    Gh,
    /// GitHub's public releases API through `curl`.
    Curl,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Via::Gh => "gh",
            Via::Curl => "curl",
        }
    }
}

/// A check's answer: the releases, and which way it got them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub releases: Vec<Release>,
    pub via: Via,
}

/// Where `gh` and `curl` usually are when they aren't on PATH: a daemon
/// started by launchd or systemd has the PATH its unit was written with
/// (or a bare one), which may lack the folder `gh` was installed to since.
pub const FOLDERS: [&str; 4] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// The command to run: `found` (where PATH or the user's login shell
/// has it: `agents::install::resolve`), else, last, the first `name` in
/// `FOLDERS` (`is_exe` says whether a path is a command). None: none
/// anywhere.
pub fn find_command(
    name: &str,
    found: Option<std::path::PathBuf>,
    is_exe: impl Fn(&Path) -> bool,
) -> Option<std::path::PathBuf> {
    found.or_else(|| {
        FOLDERS
            .iter()
            .map(|d| Path::new(d).join(name))
            .find(|p| is_exe(p))
    })
}

/// The releases from GitHub (`fetch_with`, running each command with a
/// time limit of `LIMIT`). The commands get the daemon's environment as
/// it is: `curl` and `gh` read a proxy from `HTTPS_PROXY` / `https_proxy`
/// / `ALL_PROXY` themselves.
pub fn fetch() -> Result<Fetched> {
    let tmp = scratch_dir();
    fetch_with(|program, args| {
        use crate::agents::install::{is_exe, on_path, resolve};
        // PATH, then the user's login shell (cached, time-limited; never
        // from a test binary), then the usual folders.
        let found = if crate::tmux::in_test_binary() {
            on_path(program)
        } else {
            resolve(program)
        };
        let exe = find_command(program, found, is_exe).with_context(|| {
            format!(
                "not found on PATH, by your login shell, or in {}",
                FOLDERS.join(", ")
            )
        })?;
        std::fs::create_dir_all(&tmp)?;
        let errs = crate::process::unique_file(&tmp, "err");
        let mut cmd = Command::new(&exe);
        cmd.args(args).env("GH_PROMPT_DISABLED", "1");
        match std::fs::File::create(&errs) {
            Ok(f) => cmd.stderr(f),
            Err(_) => cmd.stderr(Stdio::null()),
        };
        let r = crate::process::run_to_file(cmd, &tmp, LIMIT, None);
        let said = std::fs::read_to_string(&errs).unwrap_or_default();
        let _ = std::fs::remove_file(&errs);
        let (st, out) = r?;
        if !st.success() {
            let said = first_words(&said);
            if said.is_empty() {
                bail!("exited with {st}");
            }
            bail!("exited with {st}: {said}");
        }
        Ok(out)
    })
}

/// Where a check's commands print (`process::run_to_file`'s `out-…`, their
/// stderr's `err-…`): rlord's own folder, swept at daemon start
/// (`process::sweep`) of what a check cut short left.
pub fn scratch_dir() -> std::path::PathBuf {
    crate::paths::data_dir().join("update-check")
}

/// What a command said on stderr, for an error: its first non-empty line
/// (`curl: (6) Could not resolve host: …`; gh's "please run: gh auth
/// login"), clipped. Redacted (`redact`) before it is clipped: a clip
/// through a URL's credentials would hide them from it.
fn first_words(stderr: &str) -> String {
    let stderr = redact(stderr);
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut s: String = line.chars().take(200).collect();
    if line.chars().count() > 200 {
        s.push('…');
    }
    s
}

/// The releases, through `gh` (logged in: needed while the repo was
/// private), else on any error from it (not installed, not logged in, a
/// bad answer) the public API through `curl`. `run` runs one command and
/// hands back what it printed. When both fail, the error says why each
/// did (`gh: …; curl: …`), with credentials taken out (`redact`).
pub fn fetch_with(mut run: impl FnMut(&str, &[&str]) -> Result<String>) -> Result<Fetched> {
    let gh = run(
        "gh",
        &[
            "release",
            "list",
            "-R",
            REPO,
            "--limit",
            "100",
            "--json",
            "tagName,isPrerelease,isDraft",
        ],
    )
    .and_then(|out| parse_gh(&out));
    let gh_err = match gh {
        Ok(releases) => {
            return Ok(Fetched {
                releases,
                via: Via::Gh,
            })
        }
        Err(e) => e,
    };
    tracing::debug!(error = %redact(&format!("{gh_err:#}")), "gh release list: trying the API");
    let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=100");
    let curl = run(
        "curl",
        &[
            "-fsSL",
            "--max-time",
            "10",
            "-H",
            "Accept: application/vnd.github+json",
            &url,
        ],
    )
    .and_then(|out| parse_api(&out));
    match curl {
        Ok(releases) => Ok(Fetched {
            releases,
            via: Via::Curl,
        }),
        Err(e) => bail!("{}", redact(&format!("gh: {gh_err:#}; curl: {e:#}"))),
    }
}

/// `text` with what could be a secret taken out: a URL's `user:password@`
/// (a proxy's, as curl may print it) and GitHub tokens (`ghp_…`, `gho_…`,
/// `github_pat_…`).
pub fn redact(text: &str) -> String {
    // URL credentials: `scheme://user[:pass]@host` → `scheme://***@host`.
    // The URL runs to whitespace or a quote, and everything up to its last
    // `@` goes: a password may hold `/` or `@` (a path with `@` in it is
    // taken out too, which is the safe side).
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                out.push_str(&tail[at..end]);
            }
            None => out.push_str(&tail[..end]),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    // GitHub tokens, wherever they appear.
    let mut clean = String::with_capacity(out.len());
    let mut words = out.as_str();
    'outer: while !words.is_empty() {
        for p in ["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
            if words.starts_with(p) {
                let len = words
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(words.len());
                clean.push_str(p);
                clean.push_str("***");
                words = &words[len..];
                continue 'outer;
            }
        }
        let c = words.chars().next().unwrap();
        clean.push(c);
        words = &words[c.len_utf8()..];
    }
    clean
}

/// How the rlord at a (canonical) path was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    Homebrew,
    /// A `.deb` or `.rpm` (in `/usr/bin`).
    Package,
    /// `cargo install`.
    Cargo,
    /// get.sh or `rlord update` (`~/.local/bin`), or anything else (a dev
    /// symlink into a checkout).
    Script,
}

impl Install {
    pub fn of(exe: &Path) -> Install {
        let p = exe.to_string_lossy();
        if p.contains("/Cellar/") {
            Install::Homebrew
        } else if p.starts_with("/usr/bin/") {
            Install::Package
        } else if p.contains("/.cargo/bin/") {
            Install::Cargo
        } else {
            Install::Script
        }
    }

    /// How the running binary was installed (by its canonical path),
    /// worked out once per process: the daemon asks at start, before an
    /// update can replace (or, on Linux, delete) its binary, and the bar
    /// thread asks on every pass.
    pub fn own() -> Install {
        static OWN: std::sync::OnceLock<Install> = std::sync::OnceLock::new();
        *OWN.get_or_init(|| {
            std::env::current_exe()
                .and_then(|e| e.canonicalize())
                .map_or(Install::Script, |e| Install::of(&e))
        })
    }

    /// The short command (or step) that updates it: the update notice's.
    pub fn command(self) -> &'static str {
        match self {
            Install::Homebrew => "brew upgrade rlord",
            Install::Package => "get the new .deb/.rpm",
            Install::Cargo => "cargo install robot-overlord",
            Install::Script => "rlord update",
        }
    }

    /// When it wasn't get.sh or `rlord update` (which own ~/.local/bin):
    /// what installed it, and how to update it that way.
    pub fn how(self) -> Option<String> {
        let cmd = self.command();
        match self {
            Install::Homebrew => Some(format!("Homebrew: update it with `{cmd}`")),
            Install::Package => Some(format!(
                "a .deb or .rpm package: {cmd} and install it the same way \
                 (https://github.com/{REPO}/releases)"
            )),
            Install::Cargo => Some(format!("cargo: update it with `{cmd}`")),
            Install::Script => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_like_update_sh() {
        assert!(newer("1.21.0", "1.20.0"));
        assert!(newer("v1.10.0", "1.9.9"), "numbers, not text");
        assert!(newer("2.0.0", "1.99.99"));
        assert!(!newer("1.20.0", "1.20.0"));
        assert!(!newer("1.19.0", "1.20.0"));
        // A dev build sorts below its release, above the one before.
        assert!(newer("1.21.0", "1.21.0-dev.3"));
        assert!(!newer("1.21.0-dev.3", "1.21.0"));
        assert!(newer("1.21.0-dev.1", "1.20.0"));
        let v = |s| Version::parse(s).unwrap();
        assert!(v("1.21.0-dev.3") < v("1.21.0") && v("1.21.0") > v("1.21.0-dev.3"));
        assert!(newer("1.21.0-dev.10", "1.21.0-dev.9"));
        assert!(!newer("1.21.0-dev.2", "1.21.0-dev.2"));
        // Not versions: never newer.
        assert!(!newer("latest", "1.0.0"));
        assert!(!newer("1.2", "1.0.0"));
        assert!(!newer("1.2.0-", "1.0.0"));
    }

    fn rel(tag: &str, prerelease: bool) -> Release {
        Release {
            tag: tag.into(),
            prerelease,
            draft: false,
        }
    }

    fn draft(tag: &str, prerelease: bool) -> Release {
        Release {
            draft: true,
            ..rel(tag, prerelease)
        }
    }

    #[test]
    fn the_channel_picks_the_newest() {
        let list = [
            rel("v1.21.0-dev.2", true),
            rel("v1.20.0", false),
            rel("v1.21.0-dev.1", true),
            rel("v1.19.2", false),
            rel("nightly", false),
        ];
        assert_eq!(newest(&list, false).as_deref(), Some("1.20.0"));
        assert_eq!(newest(&list, true).as_deref(), Some("1.21.0-dev.2"));
        // A stable release beats its own dev builds on the dev channel.
        let list = [rel("v1.21.0-dev.2", true), rel("v1.21.0", false)];
        assert_eq!(newest(&list, true).as_deref(), Some("1.21.0"));
        let list = [rel("v1.21.0", false), rel("v1.21.0-dev.2", true)];
        assert_eq!(newest(&list, true).as_deref(), Some("1.21.0"));
        assert_eq!(newest(&[rel("v1.0.0-dev.1", true)], false), None);
        assert_eq!(newest(&[], true), None);
        // A draft (a release being made) isn't out yet.
        let list = [
            draft("v1.22.0", false),
            draft("v1.22.0-dev.1", true),
            rel("v1.21.0", false),
        ];
        assert_eq!(newest(&list, true).as_deref(), Some("1.21.0"));
        assert!(!dev_builds("stable", Install::Script));
        assert_eq!(
            dev_builds("dev", Install::Script),
            cfg!(all(target_os = "macos", target_arch = "aarch64"))
        );
        // Only get.sh's copy can get a dev build.
        for i in [Install::Homebrew, Install::Cargo, Install::Package] {
            assert!(!dev_builds("dev", i), "{i:?}");
        }
    }

    #[test]
    fn parses_gh_and_the_api() {
        let gh = r#"[{"isPrerelease":true,"tagName":"v1.21.0-dev.1","isDraft":false},
                     {"isPrerelease":false,"tagName":"v1.20.0"},
                     {"isPrerelease":false,"tagName":"v1.22.0","isDraft":true}]"#;
        assert_eq!(
            parse_gh(gh).unwrap(),
            [
                rel("v1.21.0-dev.1", true),
                rel("v1.20.0", false),
                draft("v1.22.0", false)
            ]
        );
        let api = r#"[{"url":"x","tag_name":"v1.20.0","name":"1.20.0","prerelease":false,
                       "draft":false,"assets":[{"name":"a"}]},
                      {"tag_name":"v1.21.0-dev.1","prerelease":true},
                      {"tag_name":"v1.22.0","prerelease":false,"draft":true},
                      {"name":"no tag"}]"#;
        assert_eq!(
            parse_api(api).unwrap(),
            [
                rel("v1.20.0", false),
                rel("v1.21.0-dev.1", true),
                draft("v1.22.0", false)
            ]
        );
        // An error body (rate limited) isn't a list.
        assert!(parse_api(r#"{"message":"API rate limit exceeded"}"#).is_err());
        assert!(parse_gh("not json").is_err());
    }

    #[test]
    fn a_check_is_due_every_four_hours() {
        assert_eq!(INTERVAL_MS, 4 * 60 * 60 * 1000);
        let now = 10 * INTERVAL_MS;
        assert!(due(None, now));
        assert!(!due(Some(now - 1000), now));
        assert!(!due(Some(now - INTERVAL_MS + 1), now));
        assert!(due(Some(now - INTERVAL_MS), now));
        assert!(due(Some(now + 60_000), now), "the clock went back");
    }

    #[test]
    fn fetch_tries_gh_then_curl() {
        use std::cell::RefCell;
        let gh_json = r#"[{"tagName":"v1.21.0","isPrerelease":false,"isDraft":false}]"#;
        let api_json = r#"[{"tag_name":"v1.20.0","prerelease":false,"draft":false}]"#;
        let ran = RefCell::new(Vec::new());
        // gh answers: curl isn't run, and no `gh auth status` first.
        let got = fetch_with(|p, args| {
            ran.borrow_mut().push(format!("{p} {}", args.join(" ")));
            match p {
                "gh" => Ok(gh_json.into()),
                _ => Ok(api_json.into()),
            }
        })
        .unwrap();
        assert_eq!(got.releases, [rel("v1.21.0", false)]);
        assert_eq!(got.via, Via::Gh);
        let ran = ran.into_inner();
        assert_eq!(ran.len(), 1, "{ran:?}");
        assert!(ran[0].starts_with("gh release list") && ran[0].contains("isDraft"));
        // Any gh error (not installed, logged out, a bad answer): curl.
        for gh in [
            Err(anyhow::anyhow!("not logged in")),
            Ok("<html>".to_string()),
        ] {
            let mut gh = Some(gh);
            let got = fetch_with(|p, _| match p {
                "gh" => gh.take().unwrap(),
                _ => Ok(api_json.into()),
            })
            .unwrap();
            assert_eq!(got.releases, [rel("v1.20.0", false)]);
            assert_eq!(got.via, Via::Curl);
        }
        // Both fail: the error says why each did.
        let e = fetch_with(|p, _| match p {
            "gh" => anyhow::bail!("not found on PATH or in /opt/homebrew/bin"),
            _ => anyhow::bail!("exited with exit status: 6: curl: (6) Could not resolve host"),
        })
        .unwrap_err()
        .to_string();
        assert_eq!(
            e,
            "gh: not found on PATH or in /opt/homebrew/bin; \
             curl: exited with exit status: 6: curl: (6) Could not resolve host"
        );
        // A rate-limited API answer is an error too.
        let e = fetch_with(|p, _| match p {
            "gh" => anyhow::bail!("x"),
            _ => Ok(r#"{"message":"API rate limit exceeded"}"#.into()),
        })
        .unwrap_err()
        .to_string();
        assert!(e.contains("curl: release list isn't a list"), "{e}");
    }

    /// Under launchd the PATH may lack Homebrew's folder: `gh` (and
    /// `curl`) are looked for in the usual places too.
    #[test]
    fn gh_is_found_off_path() {
        use std::path::PathBuf;
        let on = Some(PathBuf::from("/my/bin/gh"));
        assert_eq!(find_command("gh", on.clone(), |_| true), on);
        let brew = |p: &Path| p == Path::new("/opt/homebrew/bin/gh");
        assert_eq!(
            find_command("gh", None, brew),
            Some(PathBuf::from("/opt/homebrew/bin/gh"))
        );
        let local = |p: &Path| p == Path::new("/usr/local/bin/gh");
        assert_eq!(
            find_command("gh", None, local),
            Some(PathBuf::from("/usr/local/bin/gh"))
        );
        let sys = |p: &Path| p == Path::new("/usr/bin/curl");
        assert_eq!(
            find_command("curl", None, sys),
            Some(PathBuf::from("/usr/bin/curl"))
        );
        assert_eq!(find_command("gh", None, |_| false), None);
    }

    /// No credentials in what is logged or kept: a proxy URL's user and
    /// password, GitHub tokens.
    #[test]
    fn errors_are_redacted() {
        assert_eq!(
            redact("curl: (7) Failed to connect to http://me:s3cret@proxy.corp:8080 port 8080"),
            "curl: (7) Failed to connect to http://***@proxy.corp:8080 port 8080"
        );
        assert_eq!(
            redact("proxy https://token@p.example/x and https://api.github.com/repos"),
            "proxy https://***@p.example/x and https://api.github.com/repos"
        );
        assert_eq!(
            redact("bad credentials ghp_abcDEF123 and github_pat_11AB_cd."),
            "bad credentials ghp_*** and github_pat_***."
        );
        assert_eq!(redact("plain: no secret here"), "plain: no secret here");
        // A password with `/` or `@` in it.
        assert_eq!(
            redact("via http://me:pa/ss@proxy:8080; curl: (7)"),
            "via http://***@proxy:8080; curl: (7)"
        );
        assert_eq!(
            redact("'https://me:p@ss/w@proxy.corp/x' failed"),
            "'https://***@proxy.corp/x' failed"
        );
        assert_eq!(
            redact("https://api.github.com/repos/robot-lord/robot-overlord/releases"),
            "https://api.github.com/repos/robot-lord/robot-overlord/releases"
        );
        assert_eq!(
            first_words(
                "\n To get started with GitHub CLI, please run:  gh auth login\n\
                 Alternatively, populate the GH_TOKEN environment variable.\n"
            ),
            "To get started with GitHub CLI, please run:  gh auth login"
        );
        assert_eq!(first_words(&"x".repeat(300)).chars().count(), 201);
        // A password long enough that the clip would cut through it.
        let long = format!(
            "curl: (7) proxy http://me:{}@proxy.corp:8080 refused",
            "s3cret".repeat(40)
        );
        let w = first_words(&long);
        assert!(!w.contains("s3cret"), "{w}");
        assert!(
            w.starts_with("curl: (7) proxy http://***@proxy.corp:8080"),
            "{w}"
        );
    }

    #[test]
    fn the_update_command_follows_the_install() {
        let cmd = |p: &str| Install::of(Path::new(p)).command();
        assert_eq!(
            cmd("/opt/homebrew/Cellar/rlord/1.0.0/bin/rlord"),
            "brew upgrade rlord"
        );
        assert_eq!(
            cmd("/usr/local/Cellar/rlord/1.0.0/bin/rlord"),
            "brew upgrade rlord"
        );
        assert!(cmd("/usr/bin/rlord").contains(".deb"));
        assert_eq!(
            cmd("/home/me/.cargo/bin/rlord"),
            "cargo install robot-overlord"
        );
        assert_eq!(cmd("/home/me/.local/bin/rlord"), "rlord update");
        assert_eq!(cmd("/usr/local/bin/rlord"), "rlord update");
        assert_eq!(cmd("/src/rlord/target/release/rlord"), "rlord update");
    }

    #[test]
    fn knows_package_managed_installs() {
        let how = |p: &str| Install::of(Path::new(p)).how();
        assert!(how("/usr/bin/rlord").is_some_and(|h| h.contains(".deb")));
        assert!(how("/opt/homebrew/Cellar/rlord/1.0.0/bin/rlord")
            .is_some_and(|h| h.contains("`brew upgrade rlord`")));
        assert!(how("/home/me/.cargo/bin/rlord").is_some());
        assert_eq!(how("/home/me/.local/bin/rlord"), None);
        assert_eq!(how("/usr/local/bin/rlord"), None);
        // A dev symlink resolves into the checkout.
        assert_eq!(how("/src/rlord/target/release/rlord"), None);
    }
}
