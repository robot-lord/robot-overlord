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

/// Bring one session's tmux in line: its profile, and its window named
/// after the session. `refresh` re-applies a profile that is already on
/// (after a re-import), dropping options the new one lacks.
pub fn sync(db: &Db, cfg: &Config, s: &Session, refresh: bool) -> Result<()> {
    let Some(name) = s.tmux_session.as_deref().filter(|n| tmux::has_session(n)) else {
        return Ok(());
    };
    let want = wanted(db, cfg, s)?;
    let on = tmux::profile_state(name);
    if on != ProfileMode::Off && (on != want || refresh) {
        tmux::set_profile(name, ProfileMode::Off)?;
    }
    let overlord = overlord::is_overlord_role(&s.role);
    if want != ProfileMode::Off && (on != want || refresh) {
        if overlord {
            // Only the user's prefix, copy-mode keys and key table.
            tmux::set_overlord_keys(name)?;
        } else {
            tmux::set_profile(name, want)?;
        }
    }
    // The overlord keeps its own bar (keys only never touches it).
    if overlord {
        tmux::name_agent_window(name, &s.name)?;
        return Ok(());
    }
    // The session's bar (after the profile: turning it on or off resets
    // the bar): rlord's own (`tmux_bar`), or with the whole profile
    // rlord's keys in the user's bar. Its name, and its stored status
    // only on a bar that has none yet; when rlord's bar was (re)built,
    // `bar::forget` has the daemon's thread push the status the list
    // shows at once (`bar.rs`).
    let hints = hints(cfg);
    let status = tmux_bar::status_value(s.status.as_str(), 0);
    let bar = tmux::AgentBar {
        hints: &hints,
        agent: &s.agent,
        tint: tmux_bar::pick(cfg.tmux.bar_tint, &s.id),
        name: &s.name,
        status: &status,
    };
    if tmux::set_hint_bar(name, &bar, want == ProfileMode::Full)? {
        crate::bar::forget(name);
    }
    // Last: turning the profile off unsets window options, this included.
    tmux::name_agent_window(name, &s.name)?;
    Ok(())
}

/// `⌥d list`, `⌥o overlord`: the configured keys rlord actually bound.
fn hints(cfg: &Config) -> Vec<tmux_bar::Hint> {
    [
        (&cfg.tmux.back, "home", "list"),
        (&cfg.tmux.overlord, "overlord", "overlord"),
    ]
    .into_iter()
    .filter(|(k, _, _)| !k.trim().is_empty() && tmux::nav_key_bound(k))
    // Each a status-line range: a click does what the key does
    // (`tmux::bind_nav_keys`).
    .map(|(k, verb, what)| tmux_bar::Hint {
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
    drop(db);
    // (The profile resets a held session's key table.)
    crate::control::reassert(d);
}

pub fn sync_all(d: &Daemon, refresh: bool) {
    let db = d.db();
    sync_theme(&db, &d.config(), refresh);
    let all = db
        .sessions(&SessionQuery {
            include_overlord: true,
            ..Default::default()
        })
        .unwrap_or_default();
    for s in all {
        if let Err(e) = sync(&db, &d.config(), &s, refresh) {
            tracing::warn!(session = %s.id, error = %e, "applying tmux profile");
        }
    }
    drop(db);
    // (The profile resets a held session's key table.)
    crate::control::reassert(d);
}

/// The user's light/dark theme hooks, server-wide: loaded only while
/// some agent session gets the whole profile (`tmux::set_profile_theme`):
/// by the config or `RLORD_TMUX_PROFILE`, or a live session turned on by
/// itself (`rlord tmux profile on` with the config off). Never from tests:
/// they must not touch rlord's own server.
fn sync_theme(db: &Db, cfg: &Config, refresh: bool) {
    if cfg!(test) {
        return;
    }
    if let Err(e) = tmux::set_profile_theme(any_full(db, cfg), refresh) {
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
