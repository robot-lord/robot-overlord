//! rlord's own releases: the newest one on GitHub (the daemon's daily
//! update check), how two versions compare, and how this copy of rlord is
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
/// Between two checks.
pub const INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
/// Each command the check runs (`gh`, `curl`).
const LIMIT: Duration = Duration::from_secs(10);

/// One release: its tag (`v1.2.3`, `v1.3.0-dev.1`) and whether GitHub
/// marks it a pre-release (a development build).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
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

/// The newest release on the channel: `dev_builds` lets pre-releases in
/// (the `dev` channel, on macOS, where they are built); otherwise only
/// stable ones count. Its version without the `v`.
pub fn newest(releases: &[Release], dev_builds: bool) -> Option<String> {
    releases
        .iter()
        .filter(|r| dev_builds || !r.prerelease)
        .filter_map(|r| Version::parse(&r.tag).map(|v| (v, r)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, r)| r.tag.trim().trim_start_matches('v').to_string())
}

/// Whether `[update] channel` takes development builds here: `dev`, on
/// macOS (the only platform they are built for, as `update.sh`).
pub fn dev_builds(channel: &str) -> bool {
    channel.trim() == "dev" && cfg!(target_os = "macos")
}

/// `gh release list --json tagName,isPrerelease`.
pub fn parse_gh(json: &str) -> Result<Vec<Release>> {
    parse(json, "tagName", "isPrerelease")
}

/// GitHub's `GET /repos/{repo}/releases`.
pub fn parse_api(json: &str) -> Result<Vec<Release>> {
    parse(json, "tag_name", "prerelease")
}

fn parse(json: &str, tag: &str, pre: &str) -> Result<Vec<Release>> {
    let v: Value = serde_json::from_str(json).context("release list isn't JSON")?;
    let Some(a) = v.as_array() else {
        bail!("release list isn't a list");
    };
    Ok(a.iter()
        .filter_map(|r| {
            Some(Release {
                tag: r.get(tag)?.as_str()?.to_string(),
                prerelease: r.get(pre).and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect())
}

/// Whether a check is due: never checked, a day since the last, or the
/// clock went back past it.
pub fn due(last_at: Option<i64>, now: i64) -> bool {
    last_at.is_none_or(|t| now - t >= INTERVAL_MS || t > now)
}

/// The releases, newest first, from GitHub: through `gh` when it's logged
/// in, else the public API through `curl`. Every command is cut off after
/// `LIMIT`.
pub fn fetch() -> Result<Vec<Release>> {
    let tmp = std::env::temp_dir();
    let run = |mut cmd: Command| -> Result<String> {
        cmd.stderr(Stdio::null()).env("GH_PROMPT_DISABLED", "1");
        let (st, out) = crate::process::run_to_file(cmd, &tmp, LIMIT, None)?;
        if !st.success() {
            bail!("exited with {st}");
        }
        Ok(out)
    };
    let mut auth = Command::new("gh");
    auth.args(["auth", "status"]);
    if run(auth).is_ok() {
        let mut gh = Command::new("gh");
        gh.args([
            "release",
            "list",
            "-R",
            REPO,
            "--limit",
            "50",
            "--json",
            "tagName,isPrerelease",
        ]);
        return parse_gh(&run(gh).context("gh release list")?);
    }
    let mut curl = Command::new("curl");
    curl.args([
        "-fsSL",
        "--max-time",
        "10",
        "-H",
        "Accept: application/vnd.github+json",
    ])
    .arg(format!(
        "https://api.github.com/repos/{REPO}/releases?per_page=50"
    ));
    parse_api(&run(curl).context("curl")?)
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
}

/// How rlord was installed when it wasn't by get.sh or `rlord update`
/// (which own ~/.local/bin), and how to update it that way. `exe` is the
/// canonical path of the running binary.
pub fn installed_by(exe: &Path) -> Option<&'static str> {
    match Install::of(exe) {
        Install::Homebrew => Some("Homebrew: update it with `brew upgrade rlord`"),
        Install::Package => Some(
            "a .deb or .rpm package: install the newer release's package the same way \
             (https://github.com/robot-lord/robot-overlord/releases)",
        ),
        Install::Cargo => Some("cargo: update it with `cargo install robot-overlord`"),
        Install::Script => None,
    }
}

/// The short command (or step) that updates the rlord at `exe` (canonical),
/// for the update notice.
pub fn update_command(exe: &Path) -> &'static str {
    match Install::of(exe) {
        Install::Homebrew => "brew upgrade rlord",
        Install::Package => "get the new .deb/.rpm",
        Install::Cargo => "cargo install robot-overlord",
        Install::Script => "rlord update",
    }
}

/// `update_command` for the running binary.
pub fn own_update_command() -> &'static str {
    match std::env::current_exe().and_then(|e| e.canonicalize()) {
        Ok(exe) => update_command(&exe),
        Err(_) => "rlord update",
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
        assert!(!dev_builds("stable"));
        assert_eq!(dev_builds("dev"), cfg!(target_os = "macos"));
    }

    #[test]
    fn parses_gh_and_the_api() {
        let gh = r#"[{"isPrerelease":true,"tagName":"v1.21.0-dev.1"},
                     {"isPrerelease":false,"tagName":"v1.20.0"}]"#;
        assert_eq!(
            parse_gh(gh).unwrap(),
            [rel("v1.21.0-dev.1", true), rel("v1.20.0", false)]
        );
        let api = r#"[{"url":"x","tag_name":"v1.20.0","name":"1.20.0","prerelease":false,
                       "draft":false,"assets":[{"name":"a"}]},
                      {"tag_name":"v1.21.0-dev.1","prerelease":true},
                      {"name":"no tag"}]"#;
        assert_eq!(
            parse_api(api).unwrap(),
            [rel("v1.20.0", false), rel("v1.21.0-dev.1", true)]
        );
        // An error body (rate limited) isn't a list.
        assert!(parse_api(r#"{"message":"API rate limit exceeded"}"#).is_err());
        assert!(parse_gh("not json").is_err());
    }

    #[test]
    fn a_check_is_due_daily() {
        let now = 10 * INTERVAL_MS;
        assert!(due(None, now));
        assert!(!due(Some(now - 1000), now));
        assert!(!due(Some(now - INTERVAL_MS + 1), now));
        assert!(due(Some(now - INTERVAL_MS), now));
        assert!(due(Some(now + 60_000), now), "the clock went back");
    }

    #[test]
    fn the_update_command_follows_the_install() {
        let cmd = |p: &str| update_command(Path::new(p));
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
        assert!(installed_by(Path::new("/usr/bin/rlord")).is_some_and(|h| h.contains(".deb")));
        assert!(
            installed_by(Path::new("/opt/homebrew/Cellar/rlord/1.0.0/bin/rlord"))
                .is_some_and(|h| h.contains("brew upgrade"))
        );
        assert!(installed_by(Path::new("/home/me/.cargo/bin/rlord")).is_some());
        assert_eq!(installed_by(Path::new("/home/me/.local/bin/rlord")), None);
        assert_eq!(installed_by(Path::new("/usr/local/bin/rlord")), None);
        // A dev symlink resolves into the checkout.
        assert_eq!(
            installed_by(Path::new("/src/rlord/target/release/rlord")),
            None
        );
    }
}
