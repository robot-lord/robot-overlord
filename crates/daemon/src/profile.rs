//! Which sessions use the user's imported tmux profile (see
//! `rlord_core::tmux_profile`), and how much of it. Per session: an
//! explicit on/off in the kv table, else `[tmux] profile` from the config;
//! "on" is the whole profile, or only its keys with `[tmux] profile =
//! "keys"`. Never the list's home session; the overlord gets only the
//! user's keys (it keeps its own bar). Agent sessions also get rlord's key
//! hints on their status bar.

use anyhow::Result;
use serde_json::{json, Value};

use rlord_core::config::{Config, ProfileMode};
use rlord_core::db::{Db, SessionQuery};
use rlord_core::types::Session;
use rlord_core::{tmux, tmux_bar, tmux_profile};

use crate::{methods, overlord, Daemon};

fn kv_key(id: &str) -> String {
    format!("tmux_profile:{id}")
}

/// The session's explicit choice, if any.
fn choice(db: &Db, s: &Session) -> Result<Option<bool>> {
    Ok(match db.kv_get(&kv_key(&s.id))?.as_deref() {
        Some("on") => Some(true),
        Some("off") => Some(false),
        _ => None,
    })
}

/// Which tmux setup agent sessions get, and why (`tmux_profile::effective`):
/// the user's whole profile, its keys only, or rlord's own everywhere (as
/// a new user sees it). Without `RLORD_TMUX_PROFILE`, each session's own
/// on/off still decides for it (`wanted`); with it, the override wins
/// over those.
pub fn mode(cfg: &Config) -> (ProfileMode, &'static str) {
    tmux_profile::effective(cfg.tmux.profile, cfg.tmux.profile_env.as_deref())
}

/// How `mode` reads in replies: `imported`, `keys` or `default` (the
/// `RLORD_TMUX_PROFILE` values).
fn mode_name(m: ProfileMode) -> &'static str {
    match m {
        ProfileMode::Full => "imported",
        ProfileMode::Keys => "keys",
        ProfileMode::Off => "default",
    }
}

/// What a session gets. The overlord: the user's keys whenever agent
/// sessions get any of the profile. An agent session that is on: the
/// whole profile, or its keys with `[tmux] profile = "keys"` (an explicit
/// "on" in a config of `false` is the whole profile).
fn wanted(db: &Db, cfg: &Config, s: &Session) -> Result<ProfileMode> {
    wanted_in(db, cfg, s, mode(cfg).0, tmux_profile::exists())
}

/// `wanted`, given `mode(cfg).0` and `tmux_profile::exists()` (looked up
/// once for many sessions, and not under the DB lock).
pub(crate) fn wanted_in(
    db: &Db,
    cfg: &Config,
    s: &Session,
    m: ProfileMode,
    imported: bool,
) -> Result<ProfileMode> {
    if overlord::is_overlord_role(&s.role) {
        return Ok(if m == ProfileMode::Off {
            ProfileMode::Off
        } else {
            ProfileMode::Keys
        });
    }
    if !imported || cfg.tmux.profile_env.is_some() {
        return Ok(m);
    }
    let on = choice(db, s)?.unwrap_or(cfg.tmux.profile != ProfileMode::Off);
    Ok(match (on, cfg.tmux.profile) {
        (false, _) => ProfileMode::Off,
        (true, ProfileMode::Keys) => ProfileMode::Keys,
        (true, _) => ProfileMode::Full,
    })
}

/// `tmux.profile_mode {env?}`: the `rlord` opening the list reports its
/// `RLORD_TMUX_PROFILE` (absent: none). A change re-applies every session.
/// Without `set`, only reports.
pub fn profile_mode(d: &Daemon, params: &Value) -> Result<Value> {
    if params.get("set") == Some(&Value::Bool(true)) {
        let env = tmux_profile::env_value(params["env"].as_str());
        if let Some(v) = &env {
            if !tmux_profile::ENV_VALUES.contains(&v.as_str()) {
                anyhow::bail!("RLORD_TMUX_PROFILE={v}: use default, keys or imported");
            }
        }
        // (Compared and set under one lock: two at once can't both miss.)
        let changed = d.update_config(|c| {
            let changed = c.tmux.profile_env != env;
            // (The server config the daemon writes follows it too.)
            tmux::use_profile_env(env.as_deref());
            c.tmux.profile_env = env;
            changed
        });
        if changed {
            sync_all(d, false);
        }
    }
    let (mode, why) = mode(&d.config());
    Ok(json!({"mode": mode_name(mode), "why": why, "imported": tmux_profile::exists()}))
}

/// Bring one session's tmux in line: its profile, its bar, and its window
/// named after the session. `refresh` re-applies a profile that is
/// already on (after a re-import), dropping options the new one lacks,
/// and sets the bar again even where it looks current. One tmux call to
/// read the session, and one to write what changed (`Work`).
pub fn sync(db: &Db, cfg: &Config, s: &Session, refresh: bool) -> Result<()> {
    let Some(name) = s.tmux_session.as_deref() else {
        return Ok(());
    };
    let Some(now) = tmux::session_now(name)? else {
        return Ok(());
    };
    let want = wanted(db, cfg, s)?;
    // (On the overlord's open path: the appearance as cached.)
    let mut work = Work {
        dark: rlord_core::themes::system_is_dark_cached(),
        // (Only the overlord's bar sets it.)
        update: overlord::is_overlord_role(&s.role)
            .then(|| crate::update_check::notice_in(db, cfg))
            .flatten(),
        ..Default::default()
    };
    work.plan(cfg, s, name, want, &now, refresh);
    work.run(cfg)
}

/// What `sync` does for sessions, gathered so that it runs in a few tmux
/// calls whatever their number: profiles turned on or off first
/// (`tmux::change_profiles`), then one batch (rlord's own bars, window
/// names, the overlord's bar), then rlord's keys in the user's own bars
/// (the whole profile: each reads that bar, so not batched).
#[derive(Default)]
struct Work<'a> {
    profiles: Vec<tmux::ProfileChange<'a>>,
    batch: Vec<Vec<String>>,
    /// Sessions on the whole profile whose bar needs rlord's keys.
    full_bars: Vec<(&'a str, &'a Session)>,
    /// Sessions whose own bar the batch rebuilds (`bar::forget` them).
    rebuilt: Vec<&'a str>,
    /// The key hints, worked out on first need (one tmux call).
    hints: Option<Vec<tmux_bar::Hint>>,
    /// The system's appearance, for the overlord's bar.
    dark: bool,
    /// The update notice (`update_check::notice`): set again with the
    /// overlord's bar, in the same batch (its server may be new; the
    /// agent bars' rebuilds have `bar.rs` push it).
    update: Option<crate::update_check::Notice>,
}

impl<'a> Work<'a> {
    /// Add one session whose tmux is `now`, given what it wants, skipping
    /// what is already as it should be (the window's name, a bar whose
    /// `tmux::bar_sig` matches) unless `refresh`.
    fn plan(
        &mut self,
        cfg: &Config,
        s: &'a Session,
        name: &'a str,
        want: ProfileMode,
        now: &tmux::SessionNow,
        refresh: bool,
    ) {
        let changed = now.profile != want || refresh;
        let overlord = overlord::is_overlord_role(&s.role);
        // Off where on, then on as wanted (the overlord: only the user's
        // prefix, copy-mode keys and key table).
        if changed && (now.profile != ProfileMode::Off || want != ProfileMode::Off) {
            self.profiles.push(tmux::ProfileChange {
                name,
                to: want,
                overlord,
            });
        }
        // (Turning the profile off unsets window options, the name's
        // included: then named again whatever it looked like before.)
        let mut window = now.clone();
        if changed {
            window.auto_rename = true;
        }
        // The overlord keeps its own bar (keys only never touches it), set
        // again each time (it follows the theme).
        if overlord {
            self.batch
                .extend(overlord::style_cmds(cfg, name, self.dark));
            self.batch.extend(tmux::update_notice_cmds(
                self.update
                    .as_ref()
                    .map(|n| (n.version.as_str(), n.command)),
            ));
            self.batch.extend(tmux::name_window_cmds(&window, &s.name));
            return;
        }
        // The session's bar (after the profile: turning it on or off
        // resets the bar): rlord's own (`tmux_bar`), or with the whole
        // profile rlord's keys in the user's bar. Its name, and its stored
        // status only on a bar that has none yet; when rlord's bar was
        // (re)built, `bar::forget` has the daemon's thread push the status
        // the list shows at once (`bar.rs`).
        let hints = self.hints.get_or_insert_with(|| hints(cfg));
        let status = tmux_bar::status_value(s.status.as_str(), 0);
        let bar = agent_bar(cfg, s, hints, &status);
        let full = want == ProfileMode::Full;
        if changed || !tmux::bar_current(now, &bar, full) {
            if full {
                self.full_bars.push((name, s));
            } else {
                self.batch.extend(tmux::own_bar(name, &bar).0);
                self.rebuilt.push(name);
            }
        }
        // Last: turning the profile off unsets window options, this one
        // included.
        self.batch.extend(tmux::name_window_cmds(&window, &s.name));
    }

    /// Run it all; the first error is returned once everything has run.
    fn run(self, cfg: &Config) -> Result<()> {
        let mut first: Option<anyhow::Error> = None;
        let mut note = |r: Result<()>| {
            if let Err(e) = r {
                first.get_or_insert(e);
            }
        };
        // (Each failure logged there.)
        let failed = tmux::change_profiles(&self.profiles);
        note(tmux::run_batch(&self.batch));
        let hints = self.hints.unwrap_or_default();
        let mut rebuilt = self.rebuilt;
        // A session whose whole profile didn't go on gets rlord's own bar,
        // not the user's bar with rlord's keys (nor its mark).
        let mut own = Vec::new();
        for (name, s) in self.full_bars {
            let status = tmux_bar::status_value(s.status.as_str(), 0);
            let bar = agent_bar(cfg, s, &hints, &status);
            if failed.iter().any(|(n, _)| *n == name) {
                own.extend(tmux::own_bar(name, &bar).0);
                rebuilt.push(name);
            } else {
                note(tmux::set_hint_bar(name, &bar, true).map(|_| ()));
            }
        }
        note(tmux::run_batch(&own));
        for name in rebuilt {
            crate::bar::forget(name);
        }
        match failed.into_iter().next() {
            Some((_, e)) => Err(e),
            None => first.map_or(Ok(()), Err),
        }
    }
}

/// Session `s`'s bar, as rlord sets it.
fn agent_bar<'b>(
    cfg: &Config,
    s: &'b Session,
    hints: &'b [tmux_bar::Hint],
    status: &'b str,
) -> tmux::AgentBar<'b> {
    tmux::AgentBar {
        hints,
        agent: &s.agent,
        tint: tmux_bar::pick(cfg.tmux.bar_tint, &s.id),
        name: &s.name,
        status,
    }
}

/// `⌥d list`, `⌥o overlord`: the configured keys rlord actually bound.
/// One tmux call.
fn hints(cfg: &Config) -> Vec<tmux_bar::Hint> {
    let keys = [
        (&cfg.tmux.back, "home", "list"),
        (&cfg.tmux.overlord, "overlord", "overlord"),
    ];
    let wanted: Vec<_> = keys
        .into_iter()
        .filter(|(k, _, _)| !k.trim().is_empty())
        .collect();
    let names: Vec<&str> = wanted.iter().map(|(k, _, _)| k.as_str()).collect();
    let bound = tmux::nav_keys_bound(&names);
    wanted
        .into_iter()
        .zip(bound)
        .filter(|(_, b)| *b)
        // Each a status-line range: a click does what the key does
        // (`tmux::bind_nav_keys`).
        .map(|((k, verb, what), _)| tmux_bar::Hint {
            key: tmux::key_label(k),
            what,
            range: tmux::hint_range(verb),
        })
        .collect()
}

pub fn sync_ref(d: &Daemon, r: &str) {
    let db = d.db();
    let res = db
        .resolve_ref(r)
        .and_then(|s| sync(&db, &d.config(), &s, false));
    if let Err(e) = res {
        tracing::warn!(session = %r, error = %e, "applying tmux profile");
    }
}

/// One `sync_all` at a time (daemon start's runs beside `rlord reset`'s).
static SYNC_ALL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `sync` for every session: read under the DB lock, then tmux without
/// it. One tmux call reads every session (`tmux::sessions_now`), and the
/// changes go in a few batched calls, so this costs about the same with
/// 40 sessions as with one.
pub fn sync_all(d: &Daemon, refresh: bool) {
    let _one = SYNC_ALL.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = d.config();
    let (m, imported) = (mode(&cfg).0, tmux_profile::exists());
    let plans: Vec<(Session, ProfileMode)> = {
        let db = d.db();
        db.sessions(&SessionQuery {
            include_overlord: true,
            ..Default::default()
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| match wanted_in(&db, &cfg, &s, m, imported) {
            Ok(w) => Some((s, w)),
            Err(e) => {
                tracing::warn!(session = %s.id, error = %e, "applying tmux profile");
                None
            }
        })
        .collect()
    };
    // The update notice, for the overlords' bars only (kept by the daemon).
    let update = plans
        .iter()
        .any(|(s, _)| overlord::is_overlord_role(&s.role))
        .then(|| crate::update_check::notice(d))
        .flatten();
    // Whether any agent session gets the whole profile (`any_full`).
    let full = m == ProfileMode::Full
        || plans.iter().any(|(s, w)| {
            s.status != rlord_core::types::Status::Stopped
                && !overlord::is_overlord_role(&s.role)
                && *w == ProfileMode::Full
        });
    set_theme(full, refresh);
    let now = match tmux::sessions_now() {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(error = %e, "reading rlord's tmux sessions");
            return;
        }
    };
    let mut work = Work {
        dark: rlord_core::themes::system_is_dark_fresh(),
        update,
        ..Default::default()
    };
    for (s, want) in &plans {
        let Some(name) = s.tmux_session.as_deref() else {
            continue;
        };
        if let Some(n) = now.get(name) {
            work.plan(&cfg, s, name, *want, n, refresh);
        }
    }
    if let Err(e) = work.run(&cfg) {
        tracing::warn!(error = %e, "applying tmux profile");
    }
}

/// The user's light/dark theme hooks, server-wide: loaded only while
/// some agent session gets the whole profile (`tmux::set_profile_theme`):
/// by the config or `RLORD_TMUX_PROFILE`, or a live session turned on by
/// itself (`rlord tmux profile on` with the config off). Never from tests:
/// they must not touch rlord's own server.
fn sync_theme(db: &Db, cfg: &Config, refresh: bool) {
    set_theme(any_full(db, cfg), refresh);
}

/// `sync_theme`, knowing whether any session gets the whole profile.
fn set_theme(full: bool, refresh: bool) {
    if cfg!(test) {
        return;
    }
    if let Err(e) = tmux::set_profile_theme(full, refresh) {
        tracing::debug!(error = %e, "switching the tmux profile's theme hooks");
    }
}
/// Whether any agent session gets the whole profile: the mode, or a live
/// session's own choice.
fn any_full(db: &Db, cfg: &Config) -> bool {
    if mode(cfg).0 == ProfileMode::Full {
        return true;
    }
    db.running_sessions().unwrap_or_default().iter().any(|s| {
        !overlord::is_overlord_role(&s.role)
            && wanted(db, cfg, s).is_ok_and(|m| m == ProfileMode::Full)
    })
}

/// `tmux.profile {ref, set?: on|off|default|toggle}` → the session's state.
pub fn profile(d: &Daemon, params: &Value) -> Result<Value> {
    let db = d.db();
    let s = db.resolve_ref(methods::p_str(params, "ref")?)?;
    if let Some(set) = params.get("set").and_then(Value::as_str) {
        if overlord::is_overlord_role(&s.role) {
            anyhow::bail!("the overlord keeps rlord's tmux");
        }
        if !tmux_profile::exists() && set != "default" && set != "off" {
            anyhow::bail!("no tmux profile imported yet — run `rlord tmux import`");
        }
        let v = match set {
            "on" => "on",
            "off" => "off",
            "default" => "",
            "toggle" => {
                if wanted(&db, &d.config(), &s)? != ProfileMode::Off {
                    "off"
                } else {
                    "on"
                }
            }
            other => anyhow::bail!("unknown setting '{other}' (on, off, default, toggle)"),
        };
        db.kv_set(&kv_key(&s.id), v)?;
        sync(&db, &d.config(), &s, false)?;
        // (It may be the one session on the whole profile, or the last.)
        sync_theme(&db, &d.config(), false);
    }
    let want = wanted(&db, &d.config(), &s)?;
    Ok(json!({
        "name": s.name,
        "on": want != ProfileMode::Off,
        "keys_only": want == ProfileMode::Keys,
        "explicit": choice(&db, &s)?.is_some(),
        "default": d.config().tmux.profile != ProfileMode::Off,
        "imported": tmux_profile::exists(),
    }))
}

/// After an import: reload rlord's tmux config, re-bind rlord's keys (the
/// profile's table starts empty of them), re-apply every session.
pub fn reload(d: &Daemon) -> Result<Value> {
    // (No tmux server yet is fine: it loads the new config when it starts.)
    let _ = tmux::source_conf();
    let report = d.bind_nav_keys();
    sync_all(d, true);
    Ok(json!({
        "reloaded": true,
        "imported": tmux_profile::exists(),
        "nav_problems": report.messages(),
        "back_blocked": report.blocked,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `RLORD_TMUX_PROFILE=default` wins for that run, whatever the
    /// config; unset, the config decides again; anything else is refused.
    #[test]
    fn the_env_override_picks_the_default_setup() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let set = |env: Value| profile_mode(&d, &json!({"set": true, "env": env}));
        let v = set(json!("default")).unwrap();
        assert_eq!(
            (v["mode"].as_str(), v["why"].as_str()),
            (Some("default"), Some("RLORD_TMUX_PROFILE"))
        );
        assert!(set(json!("mine")).is_err());
        // `keys`: the user's keys on rlord's look (without an imported
        // profile, still rlord's own).
        let v = set(json!("keys")).unwrap();
        let want = if tmux_profile::exists() {
            ("keys", "RLORD_TMUX_PROFILE")
        } else {
            ("default", "no profile imported")
        };
        assert_eq!(
            (v["mode"].as_str(), v["why"].as_str()),
            (Some(want.0), Some(want.1))
        );
        let v = set(Value::Null).unwrap();
        assert_ne!(v["why"], "RLORD_TMUX_PROFILE");
        // Without `set`: only reports.
        set(json!("default")).unwrap();
        let v = profile_mode(&d, &json!({})).unwrap();
        assert_eq!(v["mode"], "default");
        set(Value::Null).unwrap();
    }
}
