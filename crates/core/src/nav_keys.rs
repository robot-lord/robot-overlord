//! Whether rlord's way back works: its `back` and `overlord` keys
//! (`[tmux]`), and what stops them.
//!
//! The back key is the only way from an agent session to the list, so an
//! unbound one strands the user inside a session: rlord refuses to start
//! on it (`Issue::blocks`) and says how to fix it. The overlord key only
//! gets a warning: the list opens the overlord too.
//!
//! Pure logic: callers hand in what tmux reported (`tmux::bind_nav_keys`'
//! conflicts) and the imported profile's prefixes.

use crate::config::{Config, ProfileMode, TmuxKeys};
use crate::keys::Key;
use crate::tmux::KeyConflict;

/// Why a key rlord needs doesn't work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Set to `""` in config.toml.
    Off,
    /// Something else holds it; what, said briefly ("it's your tmux
    /// prefix", "it's bound to `copy-mode`").
    Taken(String),
}

/// One of rlord's keys that doesn't work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// `back` or `overlord` (`[tmux] <field>`).
    pub field: &'static str,
    /// As configured (empty when `Off`).
    pub key: String,
    pub problem: Problem,
}

impl Issue {
    /// rlord won't run with it: the back key.
    pub fn blocks(&self) -> bool {
        self.field == "back"
    }

    /// What to tell the user, in one line: the key, why it doesn't work,
    /// and the fix. `config` is config.toml's path; `suggest` a free key
    /// (`suggest`).
    pub fn message(&self, config: &str, suggest: &str) -> String {
        let what = if self.field == "back" {
            "rlord's key back to the list"
        } else {
            "rlord's overlord key"
        };
        let field = self.field;
        match &self.problem {
            Problem::Off => format!(
                "{what} is off ([tmux] {field} is empty in {config}), so nothing brings you \
                 back from an agent session. Set it to a free key, e.g. {field} = \"{suggest}\""
            ),
            Problem::Taken(by) => {
                let label = crate::tmux::key_label(&self.key);
                let then = if self.blocks() {
                    "Nothing would bring you back from an agent session"
                } else {
                    "It won't open the overlord (the list still does)"
                };
                format!(
                    "{what}, {label} ([tmux] {field} = \"{}\"), is taken: {by}. {then}. Set \
                     [tmux] {field} in {config} to a free key, e.g. {field} = \"{suggest}\"",
                    self.key
                )
            }
        }
    }
}

/// What stops `back` and `overlord`. `conflicts`: what
/// `tmux::bind_nav_keys` refused to take over; `profile_prefixes`: the
/// imported profile's prefixes when sessions use it (`profile_prefixes`),
/// which tmux reads before any binding. An `overlord` set to `""` is the
/// user's choice, not an issue.
pub fn issues(
    keys: &TmuxKeys,
    conflicts: &[KeyConflict],
    profile_prefixes: &[String],
) -> Vec<Issue> {
    let mut out = Vec::new();
    for (field, key) in [("back", &keys.back), ("overlord", &keys.overlord)] {
        let key = key.trim();
        let issue = |problem| Issue {
            field,
            key: key.to_string(),
            problem,
        };
        if key.is_empty() {
            if field == "back" {
                out.push(issue(Problem::Off));
            }
            continue;
        }
        // rlord's own keys bind in order (`TmuxKeys::bindings`): a later
        // one on the same key takes it.
        if field == "back" {
            let later = [
                ("next", &keys.next),
                ("prev", &keys.prev),
                ("overlord", &keys.overlord),
            ];
            if let Some((other, _)) = later.iter().find(|(_, k)| same(k, key)) {
                out.push(issue(Problem::Taken(format!(
                    "it's also [tmux] {other}, which wins"
                ))));
                continue;
            }
        }
        if let Some(c) = conflicts.iter().find(|c| same(&c.key, key)) {
            let by = if c.bound_to == "your tmux prefix" {
                "it's your tmux prefix".to_string()
            } else {
                format!("your tmux config binds it to `{}`", clip(&c.bound_to))
            };
            out.push(issue(Problem::Taken(by)));
            continue;
        }
        if profile_prefixes.iter().any(|p| same(p, key)) {
            out.push(issue(Problem::Taken(
                "it's the prefix of your imported tmux profile (`rlord tmux import`)".into(),
            )));
        }
    }
    out
}

/// The imported profile's prefixes, when agent sessions get the profile
/// (`[tmux] profile`, `env`: `RLORD_TMUX_PROFILE`). None without one.
pub fn profile_prefixes(cfg: &Config, env: Option<&str>) -> Vec<String> {
    let (mode, _) = crate::tmux_profile::effective(cfg.tmux.profile, env);
    if mode == ProfileMode::Off {
        return vec![];
    }
    std::fs::read_to_string(crate::tmux_profile::session_path())
        .map(|s| crate::tmux_profile::prefixes(&s))
        .unwrap_or_default()
}

/// A key to suggest for `[tmux] back`: the first of a few that isn't
/// `bad` or in `busy` (rlord's other keys, prefixes, tmux bindings).
pub fn suggest(bad: &str, busy: &[String]) -> &'static str {
    const CANDIDATES: &[&str] = &["M-d", "M-q", "M-h", "M-j", "F12"];
    CANDIDATES
        .iter()
        .find(|c| !same(c, bad) && !busy.iter().any(|b| same(b, c)))
        .copied()
        .unwrap_or("F12")
}

/// The keys an issue's suggestion must avoid: rlord's other keys,
/// what tmux refused, and the profile's prefixes.
pub fn busy(
    keys: &TmuxKeys,
    conflicts: &[KeyConflict],
    profile_prefixes: &[String],
) -> Vec<String> {
    keys.bindings()
        .iter()
        .map(|(k, _)| k.to_string())
        .chain(std::iter::once(keys.overlord_switch.clone()))
        .chain(conflicts.iter().map(|c| c.key.clone()))
        .chain(profile_prefixes.iter().cloned())
        .collect()
}

/// Each issue's message, with a suggestion that avoids `busy`.
pub fn messages(issues: &[Issue], config: &str, busy: &[String]) -> Vec<(bool, String)> {
    issues
        .iter()
        .map(|i| (i.blocks(), i.message(config, suggest(&i.key, busy))))
        .collect()
}

/// The same key, however spelled (`M-d`, `alt-d`).
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() || b.is_empty() {
        return false;
    }
    match (Key::parse(a), Key::parse(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn clip(s: &str) -> String {
    const MAX: usize = 50;
    if s.chars().count() <= MAX {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(MAX - 1).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(back: &str, overlord: &str) -> TmuxKeys {
        TmuxKeys {
            back: back.into(),
            overlord: overlord.into(),
            ..TmuxKeys::default()
        }
    }

    fn conflict(key: &str, by: &str) -> KeyConflict {
        KeyConflict {
            key: key.into(),
            bound_to: by.into(),
        }
    }

    #[test]
    fn the_defaults_have_no_issues() {
        assert!(issues(&TmuxKeys::default(), &[], &[]).is_empty());
    }

    /// `back = ""` blocks; `overlord = ""` is the user's choice.
    #[test]
    fn an_empty_back_key_blocks_an_empty_overlord_key_is_fine() {
        let i = issues(&keys(" ", ""), &[], &[]);
        assert_eq!(i.len(), 1);
        assert_eq!(i[0].field, "back");
        assert_eq!(i[0].problem, Problem::Off);
        assert!(i[0].blocks());
        let m = i[0].message("/c/config.toml", "M-d");
        assert!(m.contains("[tmux] back is empty in /c/config.toml"), "{m}");
        assert!(m.ends_with("back = \"M-d\""), "{m}");
    }

    /// A key the user's tmux holds (a binding, the prefix), or the
    /// imported profile's prefix: back blocks, overlord only warns.
    #[test]
    fn a_taken_key_names_what_holds_it() {
        let c = [
            conflict("M-d", "copy-mode -u"),
            conflict("M-o", "your tmux prefix"),
        ];
        let i = issues(&TmuxKeys::default(), &c, &[]);
        assert_eq!(i.len(), 2);
        assert!(i[0].blocks() && !i[1].blocks());
        assert_eq!(
            i[0].problem,
            Problem::Taken("your tmux config binds it to `copy-mode -u`".into())
        );
        assert_eq!(i[1].problem, Problem::Taken("it's your tmux prefix".into()));
        let m = i[1].message("cfg", "M-q");
        assert!(m.contains("won't open the overlord"), "{m}");

        // The profile's prefix, however it's spelled.
        let i = issues(&keys("alt-d", ""), &[], &["M-d".into()]);
        assert_eq!(i.len(), 1);
        assert!(
            matches!(&i[0].problem, Problem::Taken(by) if by.contains("imported tmux profile"))
        );
        // A long binding is clipped.
        let long = "x".repeat(80);
        let i = issues(&TmuxKeys::default(), &[conflict("M-d", &long)], &[]);
        assert!(matches!(&i[0].problem, Problem::Taken(by) if by.chars().count() < 90));
    }

    /// Back on the same key as a later rlord key: that one wins in tmux.
    #[test]
    fn back_shared_with_another_rlord_key() {
        let i = issues(&keys("M-o", "M-o"), &[], &[]);
        assert_eq!(i.len(), 1);
        assert_eq!(
            i[0].problem,
            Problem::Taken("it's also [tmux] overlord, which wins".into())
        );
    }

    /// The suggestion skips the bad key and anything busy.
    #[test]
    fn suggestions_are_free_keys() {
        assert_eq!(suggest("", &[]), "M-d");
        assert_eq!(suggest("M-d", &[]), "M-q");
        assert_eq!(suggest("M-d", &["alt-q".into()]), "M-h");
        let k = TmuxKeys::default();
        let b = busy(&k, &[conflict("M-q", "x")], &["M-h".into()]);
        assert_eq!(suggest("M-d", &b), "M-j");
        let off = keys("", "M-o");
        let m = messages(&issues(&off, &[], &[]), "cfg", &busy(&off, &[], &[]));
        assert_eq!(m.len(), 1);
        assert!(m[0].0 && m[0].1.ends_with("back = \"M-d\""), "{:?}", m);
    }
}
