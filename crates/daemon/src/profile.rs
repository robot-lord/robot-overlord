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
/// read the session, and one to write what changed (`plan`), besides a
/// profile turned on or off.
pub fn sync(db: &Db, cfg: &Config, s: &Session, refresh: bool) -> Result<()> {
    let Some(name) = s.tmux_session.as_deref() else {
        return Ok(());
    };
    let Some(now) = tmux::session_now(name)? else {
        return Ok(());
    };
    let want = wanted(db, cfg, s)?;
    let mut hints = None;
    let mut batch = Vec::new();
    let rebuilt = plan(cfg, s, name, want, &now, refresh, &mut hints, &mut batch)?;
    tmux::run_batch(&batch)?;
    if rebuilt {
        crate::bar::forget(name);
    }
    Ok(())
}

/// What `sync` does for one session whose tmux is `now`, given what it
/// wants: turns a profile on or off at once (rare: several tmux calls),
/// and adds the rest to `batch`, skipping what is already as it should be
/// (the window's name, a bar whose `tmux::bar_sig` matches) unless
/// `refresh`. `hints`: the key hints, worked out on first need and kept
/// for the next session. True when rlord's own bar goes in the batch
/// (`bar::forget` it once the batch has run).
#[allow(clippy::too_many_arguments)]
fn plan(
    cfg: &Config,
    s: &Session,
    name: &str,
    want: ProfileMode,
    now: &tmux::SessionNow,
    refresh: bool,
    hints: &mut Option<Vec<tmux_bar::Hint>>,
    batch: &mut Vec<Vec<String>>,
) -> Result<bool> {
    let on = now.profile;
    let changed = on != want || refresh;
    if on != ProfileMode::Off && changed {
        tmux::set_profile(name, ProfileMode::Off)?;
    }
    let overlord = overlord::is_overlord_role(&s.role);
    if want != ProfileMode::Off && changed {
        if overlord {
            // Only the user's prefix, copy-mode keys and key table.
            tmux::set_overlord_keys(name)?;
        } else {
            tmux::set_profile(name, want)?;
        }
    }
    // (Turning the profile off unsets window options, the name's
    // included: then named again whatever it looked like before.)
    let window = |batch: &mut Vec<Vec<String>>| {
        let mut now = now.clone();
        if changed {
            now.auto_rename = true;
        }
        batch.extend(tmux::name_window_cmds(&now, &s.name));
    };
    // The overlord keeps its own bar (keys only never touches it).
    if overlord {
        window(batch);
        return Ok(false);
    }
    // The session's bar (after the profile: turning it on or off resets
    // the bar): rlord's own (`tmux_bar`), or with the whole profile
    // rlord's keys in the user's bar. Its name, and its stored status
    // only on a bar that has none yet; when rlord's bar was (re)built,
    // `bar::forget` has the daemon's thread push the status the list
    // shows at once (`bar.rs`).
    let hints = hints.get_or_insert_with(|| self::hints(cfg));
    let status = tmux_bar::status_value(s.status.as_str(), 0);
    let bar = tmux::AgentBar {
        hints,
        agent: &s.agent,
        tint: tmux_bar::pick(cfg.tmux.bar_tint, &s.id),
        name: &s.name,
        status: &status,
    };
    let full = want == ProfileMode::Full;
    let mut rebuilt = false;
    if changed || now.bar_sig != tmux::bar_sig(&bar, full) {
        if full {
            // (It reads the user's bar to put the keys in it: not batched.)
            tmux::set_hint_bar(name, &bar, true)?;
        } else {
            batch.extend(tmux::own_bar(name, &bar).0);
            rebuilt = true;
        }
    }
    // Last: turning the profile off unsets window options, this included.
    window(batch);
    Ok(rebuilt)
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
/// 40 sessions as with one (besides profiles turned on or off).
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
    let mut hints = None;
    let mut batch = Vec::new();
    let mut rebuilt = Vec::new();
    for (s, want) in &plans {
        let Some(name) = s.tmux_session.as_deref() else {
            continue;
        };
        let Some(n) = now.get(name) else { continue };
        match plan(&cfg, s, name, *want, n, refresh, &mut hints, &mut batch) {
            Ok(true) => rebuilt.push(name),
            Ok(false) => {}
            Err(e) => tracing::warn!(session = %s.id, error = %e, "applying tmux profile"),
        }
    }
    if let Err(e) = tmux::run_batch(&batch) {
        tracing::warn!(error = %e, "applying tmux profile");
    }
    for name in rebuilt {
        crate::bar::forget(name);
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
