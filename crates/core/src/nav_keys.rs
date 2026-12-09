//! Whether rlord's way back works: its `back` and `overlord` keys
//! (`[tmux]`), and what stops them.
//!
//! The back key is the only way from an agent session to the list, so an
//! unbound one strands the user inside a session: rlord refuses to start
//! on it (`Issue::blocks`) and says how to fix it. The overlord key only
//! gets a warning: the list opens the overlord too.
//!
//! `bind_and_check` is the one entry point (the TUI's start, `rlord tmux
//! bind`, the daemon): it binds the keys and reports. The rest is pure.

use crate::config::{Config, ProfileMode, TmuxKeys};
use crate::keys::{same_key, Key};
use crate::tmux::KeyConflict;

/// Why a key rlord needs doesn't work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Set to `""` in config.toml.
    Off,
    /// Not a key tmux knows (`alt-d`; what tmux said, or how tmux spells
    /// it).
    Invalid(String),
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
    /// (`suggest`; None: none of the usual ones is).
    pub fn message(&self, config: &str, suggest: Option<&str>) -> String {
        let what = if self.blocks() {
            "rlord's key back to the list"
        } else {
            "rlord's overlord key"
        };
        let field = self.field;
        let then = if self.blocks() {
            "Nothing would bring you back from an agent session"
        } else {
            "It won't open the overlord (the list still does)"
        };
        let fix = match suggest {
            Some(s) => {
                format!("Set [tmux] {field} in {config} to a free key, e.g. {field} = \"{s}\"")
            }
            None => format!(
                "Set [tmux] {field} in {config} to a key nothing else uses (rlord's usual \
                 choices are all taken: pick a free key)"
            ),
        };
        match &self.problem {
            Problem::Off => format!("{what} is off ([tmux] {field} = \"\"). {then}. {fix}"),
            Problem::Invalid(why) => format!(
                "{what}, \"{}\" ([tmux] {field}), isn't a key tmux knows ({why}). {then}. {fix}",
                self.key
            ),
            Problem::Taken(by) => format!(
                "{what}, {} ([tmux] {field} = \"{}\"), is taken: {by}. {then}. {fix}",
                crate::tmux::key_label(&self.key),
                self.key
            ),
        }
    }
}

/// What stops `back` and `overlord`. `conflicts`: what
/// `tmux::bind_nav_keys` refused or tmux rejected; `profile_prefixes`: the
/// imported profile's prefixes when sessions use it (`profile_prefixes`),
/// which tmux reads before any binding. An `overlord` set to `""` is the
/// user's choice, not an issue. An Option-character fallback never takes
/// a key of rlord's (`tmux::bind_nav_keys`: primary keys win), so a key
/// that is another key's fallback character is fine.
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
        if let Some(why) = misspelled(key) {
            out.push(issue(Problem::Invalid(why)));
            continue;
        }
        // What tmux said about this key as spelled here (another key's
        // spelling of it, e.g. a rejected `alt-d`, is that key's).
        if let Some(c) = conflicts.iter().find(|c| c.key.trim() == key) {
            let problem = if c.rejected {
                Problem::Invalid(format!("tmux says: {}", clip(&c.bound_to)))
            } else if c.bound_to == "your tmux prefix" {
                Problem::Taken("it's your tmux prefix".into())
            } else {
                Problem::Taken(format!(
                    "your tmux config binds it to `{}`",
                    clip(&c.bound_to)
                ))
            };
            out.push(issue(problem));
            continue;
        }
        // rlord's own keys bind in order (`TmuxKeys::bindings`): a later
        // one on the same key takes it, if tmux bound it (not skipped,
        // not rejected, not spelled the way tmux rejects).
        if field == "back" {
            let later = [
                ("next", &keys.next),
                ("prev", &keys.prev),
                ("overlord", &keys.overlord),
            ];
            let wins = |k: &str| {
                let k = k.trim();
                same_key(k, key)
                    && misspelled(k).is_none()
                    && !conflicts.iter().any(|c| c.key.trim() == k)
            };
            if let Some((other, _)) = later.iter().find(|(_, k)| wins(k)) {
                out.push(issue(Problem::Taken(format!(
                    "it's also [tmux] {other}, which wins"
                ))));
                continue;
            }
        }
        if profile_prefixes.iter().any(|p| same_key(p, key)) {
            out.push(issue(Problem::Taken(
                "it's the prefix of your imported tmux profile (`rlord tmux import`)".into(),
            )));
        }
    }
    out
}

/// A key spelled the list's way (`alt-d`, `ctrl-x`), which tmux rejects:
/// how tmux spells it. Cheap, without tmux; anything subtler is left to
/// tmux itself (`KeyConflict::rejected`).
fn misspelled(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    let listy = ["alt-", "ctrl-", "meta-", "shift-"]
        .iter()
        .any(|m| lower.starts_with(m) || lower.contains(&format!("-{m}")));
    if !listy {
        return None;
    }
    Some(match Key::parse(key) {
        Some(k) => format!("tmux writes it {}", k.tmux()),
        None => "tmux writes keys like M-d, C-x, F5".into(),
    })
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

/// A key to suggest for an issue: the first of a few that isn't `bad`
/// or in `busy` (rlord's other keys, prefixes, every key bound on rlord's
/// server). None when none is free.
pub fn suggest(bad: &str, busy: &[String]) -> Option<&'static str> {
    const CANDIDATES: &[&str] = &["M-d", "M-q", "M-h", "M-j", "F12"];
    CANDIDATES
        .iter()
        .find(|c| !same_key(c, bad) && !busy.iter().any(|b| same_key(b, c)))
        .copied()
}

/// The keys a suggestion for `field` must avoid: rlord's other keys
/// (not `field`'s own), the overlay's switch key, what tmux refused, the
/// profile's prefixes, and `root`: every key bound on rlord's server.
pub fn busy(
    keys: &TmuxKeys,
    field: &str,
    conflicts: &[KeyConflict],
    profile_prefixes: &[String],
    root: &[String],
) -> Vec<String> {
    let all = [
        ("back", &keys.back),
        ("next", &keys.next),
        ("prev", &keys.prev),
        ("overlord", &keys.overlord),
    ];
    let own = all
        .iter()
        .find(|(f, _)| *f == field)
        .map_or("", |(_, k)| k.as_str());
    all.iter()
        .filter(|(f, k)| *f != field && !k.trim().is_empty())
        .map(|(_, k)| k.to_string())
        .chain(std::iter::once(keys.overlord_switch.clone()))
        .chain(conflicts.iter().map(|c| c.key.clone()))
        .chain(profile_prefixes.iter().cloned())
        // (Its own binding is rlord's, not in the way.)
        .chain(root.iter().filter(|k| !same_key(k, own)).cloned())
        .collect()
}

/// What `bind_and_check` found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// The back key's problem: rlord won't run.
    pub blocked: Option<String>,
    /// The overlord key's.
    pub warnings: Vec<String>,
    /// Other keys tmux didn't take (`next`, `prev`), for the log.
    pub skipped: Vec<String>,
    /// What `tmux::bind_nav_keys` didn't bind (every key, for `rlord tmux
    /// bind`).
    pub conflicts: Vec<KeyConflict>,
    /// tmux was to be asked (`bin`) but no server runs: nothing bound.
    pub no_server: bool,
}

impl Report {
    /// Every message for the user: the blocking one first.
    pub fn messages(&self) -> Vec<String> {
        self.blocked.iter().chain(&self.warnings).cloned().collect()
    }
}

/// Whether `bind_and_check` reads the imported profile's prefixes.
#[derive(Debug, Clone, Copy)]
pub enum Profile<'a> {
    /// No (tests: never the user's profile).
    Skip,
    /// Yes, with this `RLORD_TMUX_PROFILE`.
    Read(Option<&'a str>),
}

/// Bind rlord's nav keys on its tmux server with `bin` (`None`: leave
/// tmux alone, as before tmux starts or in tests), then check what stops
/// `back` and `overlord`. The one check the TUI's start, `rlord tmux
/// bind` and the daemon share. No tmux server: only what the config
/// shows.
pub fn bind_and_check(cfg: &Config, bin: Option<&str>, profile: Profile) -> Report {
    let mut no_server = false;
    let bound = match bin {
        Some(bin) => crate::tmux::bind_nav_keys(
            bin,
            &cfg.tmux.bindings(),
            cfg.tmux.mouse,
            cfg.tmux.option_chars_on(),
        )
        .unwrap_or_else(|e| {
            tracing::debug!(error = %e, "nav keys not bound (no tmux server yet?)");
            no_server = true;
            Default::default()
        }),
        None => Default::default(),
    };
    let prefixes = match profile {
        Profile::Skip => vec![],
        Profile::Read(env) => profile_prefixes(cfg, env),
    };
    let config = crate::paths::config_path().display().to_string();
    let mut r = report(&cfg.tmux, &bound.conflicts, &prefixes, &bound.root, &config);
    r.conflicts = bound.conflicts;
    r.no_server = no_server;
    r
}

/// `bind_and_check`'s report from what tmux said (pure).
pub fn report(
    keys: &TmuxKeys,
    conflicts: &[KeyConflict],
    profile_prefixes: &[String],
    root: &[String],
    config: &str,
) -> Report {
    let mut r = Report::default();
    for i in issues(keys, conflicts, profile_prefixes) {
        let busy = busy(keys, i.field, conflicts, profile_prefixes, root);
        // A misspelled key's own tmux spelling is the best fix, if free.
        let respelled = Key::parse(&i.key).map(|k| k.tmux()).filter(|t| {
            matches!(i.problem, Problem::Invalid(_)) && !busy.iter().any(|b| same_key(b, t))
        });
        let m = match respelled {
            Some(t) => i.message(config, Some(&t)),
            None => i.message(config, suggest(&i.key, &busy)),
        };
        if i.blocks() {
            r.blocked.get_or_insert(m);
        } else {
            r.warnings.push(m);
        }
    }
    let ours = [keys.back.trim(), keys.overlord.trim()];
    for c in conflicts {
        if !ours.iter().any(|k| same_key(k, &c.key)) {
            r.skipped.push(format!(
                "nav key {} skipped: {} (change [tmux] in config.toml)",
                c.key, c.bound_to
            ));
        }
    }
    r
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
            rejected: false,
        }
    }

    #[test]
    fn the_defaults_have_no_issues() {
        assert!(issues(&TmuxKeys::default(), &[], &[]).is_empty());
        let r = report(&TmuxKeys::default(), &[], &[], &[], "cfg");
        assert_eq!(r, Report::default());
    }

    /// `back = ""` blocks; `overlord = ""` is the user's choice.
    #[test]
    fn an_empty_back_key_blocks_an_empty_overlord_key_is_fine() {
        let i = issues(&keys(" ", ""), &[], &[]);
        assert_eq!(i.len(), 1);
        assert_eq!(i[0].field, "back");
        assert_eq!(i[0].problem, Problem::Off);
        assert!(i[0].blocks());
        let m = i[0].message("/c/config.toml", Some("M-d"));
        assert!(m.contains("is off ([tmux] back = \"\")"), "{m}");
        assert!(
            m.ends_with("Set [tmux] back in /c/config.toml to a free key, e.g. back = \"M-d\""),
            "{m}"
        );
        let m = i[0].message("cfg", None);
        assert!(m.contains("pick a free key") && !m.contains("e.g."), "{m}");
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
        let m = i[1].message("cfg", Some("M-q"));
        assert!(m.contains("won't open the overlord"), "{m}");

        // The profile's prefix, however it's spelled.
        let i = issues(&keys("m-d", ""), &[], &["M-d".into()]);
        assert_eq!(i.len(), 1);
        assert!(
            matches!(&i[0].problem, Problem::Taken(by) if by.contains("imported tmux profile"))
        );
        // A long binding is clipped.
        let long = "x".repeat(80);
        let i = issues(&TmuxKeys::default(), &[conflict("M-d", &long)], &[]);
        assert!(matches!(&i[0].problem, Problem::Taken(by) if by.chars().count() < 90));
    }

    /// The list's spelling (`alt-d`) is caught without tmux, and the fix
    /// is tmux's spelling; a key tmux itself rejected is invalid too.
    #[test]
    fn keys_tmux_cant_read() {
        let i = issues(&keys("alt-d", "M-o"), &[], &[]);
        assert_eq!(i[0].problem, Problem::Invalid("tmux writes it M-d".into()));
        let r = report(&keys("alt-d", "M-o"), &[], &[], &[], "cfg");
        let m = r.blocked.unwrap();
        assert!(m.ends_with("back = \"M-d\""), "{m}");
        assert!(misspelled("C-alt-x").is_some());
        assert!(misspelled("M-d").is_none() && misspelled("F12").is_none());

        let rejected = KeyConflict {
            key: "Hyper-d".into(),
            bound_to: "unknown key: Hyper-d".into(),
            rejected: true,
        };
        let r = report(&keys("Hyper-d", "M-o"), &[rejected], &[], &[], "cfg");
        let m = r.blocked.unwrap();
        assert!(m.contains("tmux says: unknown key: Hyper-d"), "{m}");
        assert!(m.ends_with("back = \"M-d\""), "{m}");
    }

    /// Back on the same key as a later rlord key: that one wins in tmux.
    /// On another key's Option character: primary keys win, no issue.
    #[test]
    fn back_shared_with_another_rlord_key() {
        let i = issues(&keys("M-o", "M-o"), &[], &[]);
        assert_eq!(i.len(), 1);
        assert_eq!(
            i[0].problem,
            Problem::Taken("it's also [tmux] overlord, which wins".into())
        );
        assert!(issues(&keys("ø", "M-o"), &[], &[]).is_empty());
        // A later key tmux rejected or skipped doesn't win, and its
        // rejection isn't back's.
        let k = TmuxKeys {
            next: "alt-d".into(),
            prev: "m-d".into(),
            ..TmuxKeys::default()
        };
        let rejected = KeyConflict {
            key: "alt-d".into(),
            bound_to: "unknown key: alt-d".into(),
            rejected: true,
        };
        let held = conflict("m-d", "copy-mode");
        assert!(issues(&k, &[rejected.clone(), held], &[]).is_empty());
        // (Offline, the spelling alone says tmux would reject it.)
        let k = TmuxKeys {
            next: "alt-d".into(),
            ..TmuxKeys::default()
        };
        assert!(issues(&k, &[], &[]).is_empty());
        assert!(issues(&k, &[rejected], &[]).is_empty());
    }

    /// The suggestion is never the bad key, never busy (rlord's keys, the
    /// server's bindings); none free: none named.
    #[test]
    fn suggestions_are_free_keys() {
        assert_eq!(suggest("", &[]), Some("M-d"));
        assert_eq!(suggest("M-d", &[]), Some("M-q"));
        assert_eq!(suggest("M-d", &["alt-q".into()]), Some("M-h"));
        let k = TmuxKeys::default();
        let b = busy(&k, "back", &[conflict("M-q", "x")], &["M-h".into()], &[]);
        assert_eq!(suggest("M-d", &b), Some("M-j"));
        let all: Vec<String> = ["M-q", "M-h", "M-j", "F12"].map(String::from).to_vec();
        assert_eq!(suggest("M-d", &all), None);

        // The server's bindings count; back's own doesn't.
        let off = keys("", "M-o");
        let root: Vec<String> = ["M-d", "M-o", "MouseDown1Status"]
            .map(String::from)
            .to_vec();
        let r = report(&off, &[], &[], &root, "cfg");
        assert!(r.blocked.unwrap().ends_with("back = \"M-q\""));
        let taken = keys("M-d", "M-o");
        let r = report(&taken, &[conflict("M-d", "x")], &[], &root, "cfg");
        assert!(r.blocked.unwrap().ends_with("back = \"M-q\""));
        let r = report(&off, &[], &[], &[root, all].concat(), "cfg");
        assert!(r.blocked.unwrap().contains("pick a free key"));
    }

    /// `next`/`prev` keys tmux didn't take are for the log only.
    #[test]
    fn other_skipped_keys_are_logged_not_blocking() {
        let k = TmuxKeys {
            next: "M-g".into(),
            ..TmuxKeys::default()
        };
        let r = report(&k, &[conflict("M-g", "copy-mode")], &[], &[], "cfg");
        assert!(r.blocked.is_none() && r.warnings.is_empty());
        assert_eq!(r.skipped.len(), 1);
    }
}
