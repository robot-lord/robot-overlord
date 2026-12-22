//! UI control: the daemon's handle on what the user sees. Two halves:
//!
//! - **Terminal navigation** is done here directly with tmux: switching the
//!   user's terminal between the TUI ("home") and agent sessions.
//! - **TUI state** (list view, dialogs, the overlord overlay) is owned by the
//!   TUI; the daemon pushes it typed `ui` commands over the subscription
//!   stream. The TUI reports its view back so the overlord sees what the user
//!   sees.
//!
//! "Home" is the tmux session running the TUI. If there isn't one, it is
//! created on demand, so the overlord can always land the user on the list.

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use rlord_core::config::UiTarget;
use rlord_core::db::{ArchivedMode, SessionQuery, SortMode};
use rlord_core::tmux;
use rlord_core::types::Status;
use rlord_core::usage::UsageMetric;

use crate::{methods, overlord, Daemon};

const DEFAULT_VIEW_KEY: &str = "default_view";
/// The Usage column's measure as the user (or the overlord) last picked it:
/// sticky across TUI and daemon restarts, over config `usage`.
const USAGE_KEY: &str = "ui_usage";
/// tmux session created to host the TUI when none is running.
const HOME_SESSION: &str = "rlord";

/// The view shape shared with the TUI (and the web pages' reports).
pub(crate) fn normalize_view(v: &Value) -> Value {
    json!({
        "query": v.get("query").and_then(Value::as_str).unwrap_or(""),
        "sort": v.get("sort").and_then(Value::as_str).unwrap_or("updated"),
        "reverse": v.get("reverse").and_then(Value::as_bool).unwrap_or(false),
        // What the Usage column shows; null: the configured `usage`.
        "usage": v.get("usage").and_then(Value::as_str)
            .and_then(UsageMetric::parse).map(UsageMetric::label),
        "archived": v.get("archived").and_then(Value::as_str).unwrap_or("live"),
        // "sessions" (the flat list) or "groups" (sessions by tag).
        "tab": match v.get("tab").and_then(Value::as_str) {
            Some("groups") => "groups",
            _ => "sessions",
        },
        // The selected group on the groups tab: a tag, "" = untagged.
        "group": v.get("group").cloned().filter(Value::is_string).unwrap_or(Value::Null),
    })
}

pub fn default_view(d: &Daemon) -> Result<Value> {
    let saved = d.db().kv_get(DEFAULT_VIEW_KEY)?;
    let mut view = normalize_view(
        &saved
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(json!({})),
    );
    // The measure lives in `USAGE_KEY` alone (one an older default view
    // saved is ignored); null: config `usage`.
    view["usage"] = json!(usage_pref(d).map(UsageMetric::label));
    Ok(view)
}

/// The Usage column's saved measure (None: never picked; config `usage`).
pub fn usage_pref(d: &Daemon) -> Option<UsageMetric> {
    d.db()
        .kv_get(USAGE_KEY)
        .ok()
        .flatten()
        .as_deref()
        .and_then(UsageMetric::parse)
}

/// A requested measure: `Some(None)` for null or "default" (forget the
/// pick: config `usage` again), None when not asked.
fn usage_param(params: &Value) -> Result<Option<Option<UsageMetric>>> {
    Ok(match params.get("usage") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(u)) if u.trim().eq_ignore_ascii_case("default") => Some(None),
        Some(Value::String(u)) => {
            Some(Some(UsageMetric::parse(u).with_context(|| {
                format!("unknown usage '{u}' (turns|tokens|context|default)")
            })?))
        }
        Some(v) => bail!("usage must be a string or null, not {v}"),
    })
}

fn save_usage(d: &Daemon, m: Option<UsageMetric>) -> Result<()> {
    match m {
        Some(m) => d.db().kv_set(USAGE_KEY, m.label()),
        None => d.db().kv_delete(USAGE_KEY),
    }
}

/// `ui.usage`: save the Usage column's measure with `usage` (null or
/// "default" forgets it: config `usage` again); without it, read it back
/// (null: never picked).
pub fn usage(d: &Daemon, params: &Value) -> Result<Value> {
    if let Some(m) = usage_param(params)? {
        save_usage(d, m)?;
    }
    Ok(json!({"usage": usage_pref(d).map(UsageMetric::label)}))
}

// ---- which screen a UI command lands on ----
//
// A surface is somewhere the user looks at rlord: the terminal (a tmux
// client, with or without the TUI), a web page, or a paired device (the
// phone, through the relay). A command goes to one of them: the one the
// user did something on last (`[web] ui_target` can prefer one). The
// others get a one-line notice.

/// Where a UI command goes, chosen once per tool call (`target`) so the
/// command and anything that brings it to the front agree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The user's terminal (this tmux client).
    Terminal(tmux::Client),
    /// The web page with this id.
    Web(String),
    /// The paired device with this id (a phone, or a Mac in remote mode).
    Device(String),
    /// Nowhere to show anything.
    None,
}

impl Target {
    /// `"terminal"`, `"web"`, `"device"` or `"none"`: the `on` in tool
    /// answers (`ui.state`'s `device` names which).
    pub fn name(&self) -> &'static str {
        match self {
            Target::Terminal(_) => "terminal",
            Target::Web(_) => "web",
            Target::Device(_) => "device",
            Target::None => "none",
        }
    }
}

/// What `pick` chose (`Web` names an entry of its `pages`, `Device` one
/// of its `devices`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Picked<'a> {
    Terminal,
    Web(&'a str),
    Device(&'a str),
    None,
}

/// A surface besides the terminal, for `pick`: its id, its last use in ms
/// (None: never used) and its order of arrival.
pub(crate) type Use = (String, Option<i64>, u64);

/// The surface a command goes to. `terminal`: the user's terminal's last
/// input, epoch seconds (None: no terminal attached). `pages` and
/// `devices`: each open page's and each paired device's use. With
/// `Auto`, the later use wins, compared in whole seconds (tmux's
/// resolution); a tie or an unknown goes to the terminal. Among pages and
/// devices, the latest use, then the newest. A preference (`Terminal`,
/// `Web`: the pages and devices) wins whenever its surface is there.
pub(crate) fn pick<'a>(
    terminal: Option<i64>,
    pages: &'a [Use],
    devices: &'a [Use],
    pref: UiTarget,
) -> Picked<'a> {
    let other = pages
        .iter()
        .map(|p| (p, false))
        .chain(devices.iter().map(|p| (p, true)))
        .max_by_key(|((_, at, seq), _)| (*at, *seq));
    let away = |(p, device): (&'a Use, bool)| {
        if device {
            Picked::Device(&p.0)
        } else {
            Picked::Web(&p.0)
        }
    };
    match (terminal, other) {
        (None, None) => Picked::None,
        (Some(_), None) => Picked::Terminal,
        (None, Some(o)) => away(o),
        (Some(t), Some(o)) => match pref {
            UiTarget::Terminal => Picked::Terminal,
            UiTarget::Web => away(o),
            UiTarget::Auto => match o.0 .1 {
                Some(ms) if ms.div_euclid(1000) > t => away(o),
                _ => Picked::Terminal,
            },
        },
    }
}

/// The screen the overlord's next UI command lands on (see `pick`).
pub fn target(d: &Daemon) -> Target {
    target_among(d, true)
}

/// `target`, for a tool whose screen needs this computer (a terminal or a
/// local page: the code-folder form, the key screen): a paired device is
/// never chosen.
pub fn target_local(d: &Daemon) -> Target {
    target_among(d, false)
}

fn target_among(d: &Daemon, phones: bool) -> Target {
    let clients = tmux::list_clients();
    let home = tmux::home();
    let user = tmux::user_client(&clients, home.as_deref()).cloned();
    let pages = page_uses(d);
    let devices = if phones { device_uses(d) } else { vec![] };
    let pref = d.config().web.ui_target;
    let picked = match pick(user.as_ref().map(|c| c.activity), &pages, &devices, pref) {
        Picked::Terminal => None,
        Picked::Web(id) => Some(Target::Web(id.to_string())),
        Picked::Device(id) => Some(Target::Device(id.to_string())),
        Picked::None => Some(Target::None),
    };
    match (picked, user) {
        (Some(t), _) => t,
        (None, Some(c)) => Target::Terminal(c),
        (None, None) => Target::None,
    }
}

/// The error when there is no screen to show anything on.
fn no_screen() -> anyhow::Error {
    anyhow::anyhow!(
        "the user has no rlord screen open: they need to run `rlord` in a terminal, or open the web UI (`rlord web`)"
    )
}

/// The error when `what` has no screen on this computer to open on (it
/// never opens on a paired device).
pub(crate) fn no_local_screen(what: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "{what} opens only on this computer, never on a paired device (a phone or another computer), and the user has no rlord screen open here: they need to run `rlord` in a terminal, or open the web UI (`rlord web`)"
    )
}

/// What a surface is called in notices.
fn where_(t: &Target) -> &'static str {
    match t {
        Target::Web(_) => "in the web UI",
        Target::Device(_) => "on a paired device",
        _ => "in the terminal",
    }
}

/// Each screen's last use (ms; None: never), as `target` weighs them:
/// for control's "the screen used last" (`control.rs`).
pub(crate) fn surface_uses(
    d: &Daemon,
) -> std::collections::HashMap<crate::control::Surface, Option<i64>> {
    use crate::control::Surface;
    let clients = tmux::list_clients();
    let home = tmux::home();
    let term = tmux::user_client(&clients, home.as_deref()).map(|c| c.activity * 1000);
    let mut out: std::collections::HashMap<Surface, Option<i64>> = Default::default();
    out.insert(Surface::Terminal, term);
    for (id, at, _) in page_uses(d) {
        out.insert(Surface::Page(id), at);
    }
    for (id, at, _) in device_uses(d) {
        out.insert(Surface::Device(id), at);
    }
    out
}

/// The id of the most recently used open page, if any.
pub(crate) fn latest_page(d: &Daemon) -> Option<String> {
    page_uses(d)
        .into_iter()
        .max_by_key(|(_, at, seq)| (*at, *seq))
        .map(|p| p.0)
}

/// Each open page's last use: its own (an op, a report of input) or the
/// last key typed into the pane it shows (a browser's tmux client).
fn page_uses(d: &Daemon) -> Vec<(String, Option<i64>, u64)> {
    let pages = d.web_ui().pages().to_vec();
    let mut panes: std::collections::HashMap<String, Option<i64>> = Default::default();
    pages
        .into_iter()
        .map(|p| {
            let pane = pane_of(d, &p.route).and_then(|t| {
                *panes.entry(t.clone()).or_insert_with(|| {
                    tmux::view_clients(&t)
                        .iter()
                        .map(|c| c.activity * 1000)
                        .max()
                })
            });
            let at = match (p.last_input, pane) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            (p.id, at, p.seq)
        })
        .collect()
}

/// Each paired device's last use (an op from it, a report of input). A
/// device the plugin no longer lists as paired isn't one; one never used
/// counts only while it has a live session.
fn device_uses(d: &Daemon) -> Vec<Use> {
    let paired = crate::relay::paired(d);
    d.web_ui()
        .devices()
        .iter()
        .filter(|p| {
            paired
                .iter()
                .any(|q| q.id == p.id && (q.linked || p.last_input.is_some()))
        })
        .map(|p| (p.id.clone(), p.last_input, p.seq))
        .collect()
}

/// The id of the most recently used paired device, if any.
fn latest_device(d: &Daemon) -> Option<String> {
    device_uses(d)
        .into_iter()
        .max_by_key(|(_, at, seq)| (*at, *seq))
        .map(|p| p.0)
}

/// The tmux session a page's route shows, if it shows a pane.
fn pane_of(d: &Daemon, route: &Value) -> Option<String> {
    let db = d.db();
    let s = match route["kind"].as_str()? {
        "overlord" => overlord::session(&db).ok().flatten()?,
        "session" => db.resolve_ref(route["id"].as_str()?).ok()?,
        _ => return None,
    };
    s.tmux_session
}

/// The web part of `ui.state`: the most recently used page (null: none).
fn web_state(d: &Daemon, target: &Target) -> Value {
    let id = match target {
        Target::Web(id) => Some(id.clone()),
        _ => latest_page(d),
    };
    let w = d.web_ui();
    let Some(p) = id.and_then(|id| w.page(&id)).cloned() else {
        return Value::Null;
    };
    let open = w.pages().len();
    drop(w);
    json!({
        "open": open > 0,
        "pages": open,
        "showing": showing(d, &p.route),
        "visible": p.visible,
        "form": p.form,
    })
}

/// The device part of `ui.state`, shaped like `web`: the target device, or
/// the most recently used one (null: no device has used rlord). `open`:
/// it has a live session now; `devices`: how many paired devices have.
fn device_state(d: &Daemon, target: &Target) -> Value {
    let id = match target {
        Target::Device(id) => Some(id.clone()),
        _ => latest_device(d),
    };
    let Some(p) = id.and_then(|id| d.web_ui().device(&id).cloned()) else {
        return Value::Null;
    };
    let paired = crate::relay::paired(d);
    let me = paired.iter().find(|q| q.id == p.id);
    json!({
        "open": me.is_some_and(|q| q.linked),
        "devices": paired.iter().filter(|q| q.linked).count(),
        "name": me.map(|q| q.name.clone()),
        "showing": showing(d, &p.route),
        "visible": p.visible,
        "form": p.form,
    })
}

/// What a page's or a device's route shows, for `ui.state`.
fn showing(d: &Daemon, route: &Value) -> Value {
    let kind = route["kind"].as_str().unwrap_or("list");
    match kind {
        "session" | "overlord" => {
            let db = d.db();
            let s = if kind == "overlord" {
                overlord::session(&db).ok().flatten()
            } else {
                route["id"].as_str().and_then(|i| db.resolve_ref(i).ok())
            };
            match s {
                Some(s) => json!({"kind": kind, "id": s.id, "name": s.name}),
                None => json!({"kind": kind}),
            }
        }
        _ => json!({"kind": "session_list"}),
    }
}

/// What the user is looking at right now.
pub fn state(d: &Daemon) -> Result<Value> {
    let target = target(d);
    let clients = tmux::list_clients();
    let home = tmux::home().filter(|h| tmux::has_session(h));
    let user = tmux::user_client(&clients, home.as_deref()).cloned();
    let terminal = match &user {
        None => json!({"kind": "none", "note": "no terminal attached to tmux"}),
        Some(c) if Some(&c.session) == home.as_ref() => json!({"kind": "session_list"}),
        Some(c) if overlord::is_tmux_name(&c.session) => json!({"kind": "overlord"}),
        Some(c) => {
            let db = d.db();
            let all = db.sessions(&SessionQuery {
                archived: ArchivedMode::All,
                ..Default::default()
            })?;
            match all
                .iter()
                .find(|s| s.tmux_session.as_deref() == Some(c.session.as_str()))
            {
                Some(s) => json!({"kind": "session", "id": s.id, "name": s.name}),
                None => json!({"kind": "other_tmux_session", "tmux_session": c.session}),
            }
        }
    };
    let web = web_state(d, &target);
    let device = device_state(d, &target);
    Ok(json!({
        "target": target.name(),
        "terminal": terminal,
        "web": web,
        "device": device,
        "tui_running": d.tui_count() > 0,
        "overlord_overlay_open": d.overlay.lock().expect("ui mutex").is_some(),
        "current_view": current_view(d, &target)?,
        "default_view": default_view(d)?,
        "list_dividers": dividers_view(&dividers_now(d, &rlord_core::paths::config_path())),
    }))
}

/// The list view on `target`: a page's or a device's as it reported it,
/// else the TUI's (any: the default view until one is reported).
fn current_view(d: &Daemon, target: &Target) -> Result<Value> {
    let v = match target {
        Target::Web(id) => d.web_ui().page(id).map(|p| p.view.clone()),
        Target::Device(id) => d.web_ui().device(id).map(|p| p.view.clone()),
        _ => Some(d.ui_view.lock().expect("ui mutex").clone()),
    };
    match v.filter(|v| !v.is_null()) {
        Some(v) => Ok(normalize_view(&v)),
        None => default_view(d),
    }
}

/// `list.dividers {sort?, thresholds?, enabled?}`: change the list's
/// dividers in config.toml (`thresholds` replaces `sort`'s list; `enabled`
/// switches them all), keeping the rest of the file as the user wrote it,
/// and tell every TUI that is up. Without a change, what is set. Answers
/// `[list.dividers]` as it loads now.
pub fn dividers(d: &Daemon, params: &Value) -> Result<Value> {
    dividers_at(d, params, &rlord_core::paths::config_path())
}

/// `dividers` on the config file at `path`.
fn dividers_at(d: &Daemon, params: &Value, path: &std::path::Path) -> Result<Value> {
    use rlord_core::config::{Config, DividerEdit};
    use rlord_core::dividers::Breakpoint;
    let sort = match params.get("sort") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            Some(SortMode::parse(s.trim()).with_context(|| format!("unknown sort '{s}'"))?)
        }
        Some(v) => bail!("sort must be a string, not {v}"),
    };
    // A list of breakpoints (`thresholds`: the whole list; `add`,
    // `remove`: changes against what the file has), read by the sort they
    // are for: times, or percentages for usage.
    let list = |k: &str| -> Result<Option<Vec<Breakpoint>>> {
        let a = match params.get(k) {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::Array(a)) => a,
            Some(v) => bail!("{k} must be a list like [\"24h\", \"1w\"], not {v}"),
        };
        let m = match sort {
            None => bail!("which sort's dividers? (sort: updated, user, state, created or usage)"),
            Some(m) if rlord_core::dividers::key(m).is_none() => bail!(
                "the {} sort has no dividers: the sorts by time do (updated, user, state, created), and usage (context %)",
                m.title()
            ),
            Some(m) => m,
        };
        a.iter()
            .map(|v| match v {
                Value::String(s) => Breakpoint::parse_for(m, s).map_err(anyhow::Error::msg),
                other => bail!("a threshold is a string like \"24h\" or \"70%\", not {other}"),
            })
            .collect::<Result<Vec<_>>>()
            .map(Some)
    };
    let edit = DividerEdit {
        sort,
        thresholds: list("thresholds")?,
        add: list("add")?.unwrap_or_default(),
        remove: list("remove")?.unwrap_or_default(),
        enabled: None,
    };
    let enabled = match params.get("enabled") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(v) => bail!("enabled must be true or false, not {v}"),
    };
    let edit = DividerEdit { enabled, ..edit };
    if !edit.sets_points() && enabled.is_none() {
        // (A sort alone changes nothing: say so rather than just read.
        // With `enabled` it is ignored: the switch is for every sort.)
        if sort.is_some() {
            bail!("sort alone changes nothing: pass thresholds (the whole list), add or remove");
        }
        return Ok(serde_json::to_value(dividers_now(d, path))?);
    }
    // Read, edit, write, swap and push in one go: another writer waits.
    let _write = d.config_lock();
    let now = Config::set_dividers_at(path, &edit)?;
    d.update_config(|c| c.list.dividers = now.clone());
    // (The TUI that asked gets it too: the same values it applied.)
    d.ui_push(json!({"cmd": "list_dividers", "dividers": now, "by": params["by"]}));
    Ok(serde_json::to_value(&now)?)
}

/// The dividers as config.toml has them now (another process may have
/// written it since the daemon last read it): read under the writers' lock
/// when the file changed (its mtime and size) since the last read, taken
/// into the daemon's config and pushed to the lists that are up. A file
/// that doesn't load leaves the daemon's copy as it is (said in the log).
fn dividers_now(d: &Daemon, path: &std::path::Path) -> rlord_core::dividers::DividerConfig {
    let _write = d.config_lock();
    let stamp = std::fs::metadata(path)
        .ok()
        .map(|m| (m.modified().ok(), m.len()));
    let mut seen = d.config_seen.lock().unwrap_or_else(|e| e.into_inner());
    let key = (path.to_path_buf(), stamp);
    if stamp.is_some() && seen.as_ref() == Some(&key) {
        return d.config().list.dividers.clone();
    }
    match rlord_core::config::Config::load_at(path) {
        Ok(c) => {
            *seen = Some(key);
            let now = c.list.dividers;
            if d.config().list.dividers != now {
                d.update_config(|c| c.list.dividers = now.clone());
                d.ui_push(json!({"cmd": "list_dividers", "dividers": now}));
            }
            now
        }
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "config.toml doesn't load: the dividers as last read");
            d.config().list.dividers.clone()
        }
    }
}

/// The list's dividers as the overlord reads them: by the sort names its
/// tools use (`updated` is the last-message sort).
pub fn dividers_view(c: &rlord_core::dividers::DividerConfig) -> Value {
    let mut v = json!({"enabled": c.enabled});
    for m in rlord_core::dividers::ROWS {
        let list: Vec<String> = c.points(m).iter().map(ToString::to_string).collect();
        v[m.label()] = json!(list);
    }
    v
}

/// Switch the user's terminal to `tmux_session`. Returns whether the user
/// was already there.
fn switch_user_to(tmux_session: &str) -> Result<bool> {
    let clients = tmux::list_clients();
    let home = tmux::home();
    let Some(c) = tmux::user_client(&clients, home.as_deref()) else {
        bail!("no terminal is attached to tmux; the user needs to run `rlord` in a terminal");
    };
    if c.session == tmux_session {
        return Ok(true);
    }
    tmux::switch_client_of(&c.name, tmux_session)?;
    Ok(false)
}

/// Switch terminal `c` to `tmux_session` (the client `target` chose).
fn switch_to(c: &tmux::Client, tmux_session: &str) -> Result<()> {
    if c.session != tmux_session {
        tmux::switch_client_of(&c.name, tmux_session)?;
    }
    Ok(())
}

/// The overlord overlay as the daemon opened it: everything opening it
/// again at a new size needs (`reopen_overlay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Overlay {
    /// The terminal (tmux client) it is open on.
    pub client: String,
    /// Its token (so a replaced overlay's late "closed" report can't clear
    /// its successor).
    pub token: u64,
    /// Opened by a form that just sent the overlord a request (`--outbox`).
    pub landing: bool,
}

/// The overlay recorded in `slot` if it is on `client` and (given a
/// `token`) is the one with that token. An overlay's own report or
/// request names both: a replaced or closed one's matches nothing, and
/// since tokens start again with each daemon, neither does one from
/// before a restart that has another terminal's token.
fn recorded_on<'a>(
    slot: &'a Option<Overlay>,
    client: &str,
    token: Option<u64>,
) -> Option<&'a Overlay> {
    slot.as_ref()
        .filter(|o| o.client == client && token.is_none_or(|t| o.token == t))
}

/// The overlay an overlay's own `params` (`client`, `token`) name, if it
/// is the recorded one (`recorded_on`; both are needed).
fn recorded_by<'a>(slot: &'a Option<Overlay>, params: &Value) -> Option<&'a Overlay> {
    let client = params.get("client").and_then(Value::as_str)?;
    let token = params.get("token").and_then(Value::as_u64)?;
    recorded_on(slot, client, Some(token))
}

/// The overlay closed itself (`ui.overlay.report`, its `client` and
/// `token`): forgotten, unless another has replaced it.
pub(crate) fn overlay_closed(d: &Daemon, params: &Value) {
    let mut slot = d.overlay.lock().expect("ui mutex");
    if recorded_by(&slot, params).is_some() {
        *slot = None;
    }
}

/// Close the overlord overlay wherever it is open.
fn hide_overlord(d: &Daemon) {
    *d.overlay.lock().expect("ui mutex") = None;
    for c in tmux::list_clients() {
        let _ = tmux::close_popup(&c.name);
    }
}

/// Close the overlay if it is open on `client`; returns whether it was.
/// (Option-D while the overlay is up closes it rather than navigating.)
pub fn close_overlay_on(d: &Daemon, params: &Value) -> Result<Value> {
    let client = params.get("client").and_then(Value::as_str);
    let open_here = client
        .is_some_and(|c| recorded_on(&d.overlay.lock().expect("ui mutex"), c, None).is_some());
    if open_here {
        hide_overlord(d);
    }
    Ok(json!({"closed": open_here}))
}

/// Toggle the overlord overlay over the user's terminal (`show: true` /
/// `false` force it). `client` is the terminal (the key handler passes its
/// own; otherwise it is guessed); `from` the session it is showing. In the
/// overlord's own session the overlay is off — you're already there. No
/// overlord yet → the TUI's setup dialog instead.
pub fn overlord(d: &Daemon, params: &Value) -> Result<Value> {
    let show = params.get("show").and_then(Value::as_bool);
    if show == Some(false) {
        hide_overlord(d);
        return Ok(json!({"overlord": "hidden"}));
    }
    if params
        .get("from")
        .and_then(Value::as_str)
        .is_some_and(overlord::is_tmux_name)
    {
        return Ok(json!({"overlord": "already here"}));
    }
    if d.db().overlord()?.is_none() {
        let home = ensure_home()?;
        // Queue first, so a TUI only now starting picks it up as pending.
        d.ui_cmd(json!({"cmd": "overlord_setup"}));
        switch_user_to(&home)?;
        return Ok(json!({"setup": true}));
    }
    overlord::ensure(&d.db(), &d.config(), &json!({}))?;
    d.changed();
    let client = match params.get("client").and_then(Value::as_str) {
        Some(c) => c.to_string(),
        None => {
            let clients = tmux::list_clients();
            let home = tmux::home();
            tmux::user_client(&clients, home.as_deref())
                .map(|c| c.name.clone())
                .context("no terminal is attached to tmux; run `rlord` in a terminal")?
        }
    };
    // tmux may run this key's binding even while the popup is open (rather
    // than handing the key to the popup): the same key on the same terminal
    // closes it.
    let open_here = recorded_on(&d.overlay.lock().expect("ui mutex"), &client, None).is_some();
    if open_here && show != Some(true) {
        hide_overlord(d);
        return Ok(json!({"overlord": "hidden"}));
    }
    // Forced open (a form just sent the overlord a request): opened again
    // on this terminal, never toggled shut. A record of one open here may
    // be stale (a terminal closed with the overlay up leaves it behind),
    // and tmux opens no second popup over one still up: this terminal's
    // is closed first (others' are left alone).
    if show == Some(true) {
        let _ = tmux::close_popup(&client);
    }
    open_overlay(d, &client, params["landing"] == true, None)?;
    Ok(json!({"overlord": "shown"}))
}

/// Open the overlord overlay on `client` (closing any popup there first)
/// at its configured size, and record it. `landing`: a form just sent the
/// overlord a request (`--outbox`). `was`: opened again in place of this
/// overlay, only while it still is the recorded one (`reopen_overlay`);
/// false when it wasn't.
fn open_overlay(d: &Daemon, client: &str, landing: bool, was: Option<&Overlay>) -> Result<bool> {
    let token = d
        .overlay_seq
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    // The terminal's size now, which tmux sizes the popup from: the
    // overlay's measure for a resize (`--size`). (Read before any lock.)
    let size = tmux::client_size(client);
    // `landing`: a form just sent the overlord a request; the overlay
    // shows it on its way (`overlord.outbox`).
    // `--option-chars`: the overlay honours the Option-character fallback
    // as the tmux bindings do (worked out here, once per daemon, so the
    // overlay never asks the keyboard layout itself).
    // `--appearance`: the system's light or dark, as the daemon knows it
    // (the overlay would otherwise spawn a process to ask, every open).
    // `--client`: its terminal, whose size the overlay watches
    // (`reopen_overlay`), from `--size`.
    let cmd = format!(
        "exec {} overlay --token {token} --client {}{} --appearance {}{}{}",
        tmux::shell_quote(&methods::rlord_bin()),
        tmux::shell_quote(client),
        size.map(|(w, h)| format!(" --size {w}x{h}"))
            .unwrap_or_default(),
        if rlord_core::themes::system_is_dark_cached() {
            "dark"
        } else {
            "light"
        },
        if landing { " --outbox" } else { "" },
        if !cfg!(test) && d.config().tmux.option_chars_on() {
            " --option-chars"
        } else {
            ""
        },
    );
    // When this conversation started and how many came before: the
    // overlord restarts on a fresh one after sitting idle. (With several
    // agents to run an overlord on, the overlay's own switcher row says
    // it, for whichever is active: this title can't change once open.)
    let several = rlord_core::agents::Agent::ALL
        .into_iter()
        .filter(|a| rlord_core::agents::install::missing(*a).is_none())
        .count()
        > 1;
    let fresh = {
        let db = d.db();
        let found = overlord::session(&db)?.filter(|_| !several);
        found
            .map(|o| crate::recall::summary(&db, &o))
            .and_then(|v| crate::recall::fresh_label(&v))
            .map(|l| format!(" · {l}"))
            .unwrap_or_default()
    };
    let title = format!(
        " ◆ overlord{fresh} · {} close ",
        tmux::key_label(&d.config().tmux.overlord)
    );
    let cfg = d.config();
    let opened = Overlay {
        client: client.to_string(),
        token,
        landing,
    };
    // Recorded before the popup opens (and no tmux call under the lock):
    // the old overlay's "closed" report, which a reopen sets off, then
    // finds another token and clears nothing.
    {
        let mut slot = d.overlay.lock().expect("ui mutex");
        // (A reopen: not if the overlay closed or was replaced meanwhile;
        // a close in progress wins.)
        if was.is_some_and(|w| recorded_on(&slot, client, Some(w.token)).is_none()) {
            return Ok(false);
        }
        *slot = Some(opened.clone());
    }
    let r = tmux::open_popup(
        client,
        &cfg.overlord.width,
        &cfg.overlord.height,
        &title,
        &format!("fg={}", crate::overlord::color(&cfg)),
        // The terminal's own colours: the agent inside picked its text
        // colours for those (a painted background clashed with them). The
        // overlord's colour is on the border and title.
        tmux::plain_popup_style(),
        &cmd,
    );
    if r.is_err() {
        roll_back(&mut d.overlay.lock().expect("ui mutex"), &opened, was);
    }
    r.map(|()| true)
}

/// The popup for `opened` didn't open: a fresh open is forgotten; a
/// reopen's old overlay (`was`) is still up, so it is recorded again.
/// (Unless another has been recorded meanwhile.)
fn roll_back(slot: &mut Option<Overlay>, opened: &Overlay, was: Option<&Overlay>) {
    if slot.as_ref() == Some(opened) {
        *slot = was.cloned();
    }
}

/// `ui.overlay.reopen`: the overlay with `token` saw its terminal's size
/// change and settle (tmux sizes a popup once, when it opens), and has
/// left copy mode: open it again on that terminal as it was opened
/// (`--outbox` kept), at the size its config now gives. Only while that
/// token is still the recorded overlay, on the `client` it says it is on:
/// one closed (Option-O, a navigation) or replaced meanwhile stays so,
/// and tokens start again with each daemon, so after a restart another
/// terminal's overlay may hold the same one. The new overlay starts
/// afresh; what it shows (the active overlord, a form's request) comes
/// from the daemon.
pub fn reopen_overlay(d: &Daemon, params: &Value) -> Result<Value> {
    let was = recorded_by(&d.overlay.lock().expect("ui mutex"), params).cloned();
    let reopened = match was {
        Some(o) => open_overlay(d, &o.client, o.landing, Some(&o))?,
        None => false,
    };
    Ok(json!({"reopened": reopened}))
}

/// Post-restart cleanup for `rlord reset`: close overlays, drop parked UI
/// commands, resync session state with tmux, re-apply rlord's tmux config and
/// key bindings, and restart the list (if it's open) so it starts fresh.
pub fn reset(d: &Daemon, params: &Value) -> Result<Value> {
    // On a daemon just started (`rlord reset` restarts it first): after
    // its own tmux pass, not beside it.
    d.wait_started(std::time::Duration::from_secs(120));
    hide_overlord(d);
    // `--rescan`: forget every transcript read position and recount
    // sub-agent totals from the transcripts (after parsing changes, or if
    // numbers look wrong).
    if params["rescan"].as_bool() == Some(true) {
        d.db().clear_transcript_cursors()?;
        rlord_core::agents::transcript::clear_cursors();
    }
    *d.pending_ui.lock().expect("ui mutex") = None;
    *d.pending_web.lock().expect("ui mutex") = None;
    methods::reconcile(&|| d.db())?;
    let _ = tmux::source_conf();
    d.bind_nav_keys();
    crate::profile::sync_all(d, true);
    if let Some(home) = tmux::home().filter(|h| tmux::has_session(h)) {
        let cmd = format!("exec {} tui", tmux::shell_quote(&methods::rlord_bin()));
        let _ = tmux::respawn_plain(&home, &cmd);
    }
    // Every overlord that is up: fresh folder and launch flags, as before
    // (`ensure`), but not its bar and keys again: `sync_all` just did
    // them, the appearance asked fresh once for the whole pass. (One that
    // isn't running stays so, as it always has here.)
    let up = tmux::session_names_checked().unwrap_or_default();
    let overlords = overlord::all(&d.db()).unwrap_or_default();
    let cfg = d.config();
    for o in overlords {
        if o.tmux_session.as_deref().is_some_and(|t| up.contains(t)) {
            if let Err(e) = overlord::ensure_without_sync(&d.db(), &cfg, &o.id) {
                tracing::debug!(error = %e, id = %o.id, "refreshing the overlord on reset");
            }
        }
    }
    d.changed();
    let all = d.db().sessions(&SessionQuery {
        include_overlord: true,
        ..Default::default()
    })?;
    let running = all.iter().filter(|s| s.status != Status::Stopped).count();
    Ok(json!({"running": running, "stopped": all.len() - running}))
}

/// The TUI's tmux session, creating one running `rlord tui` if needed.
fn ensure_home() -> Result<String> {
    if let Some(h) = tmux::home().filter(|h| tmux::has_session(h)) {
        return Ok(h);
    }
    if !tmux::has_session(HOME_SESSION) {
        let home_dir = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let cmd = format!("exec {} tui", tmux::shell_quote(&methods::rlord_bin()));
        tmux::new_plain_session(HOME_SESSION, &home_dir, &cmd)?;
    }
    tmux::set_home(HOME_SESSION)?;
    Ok(HOME_SESSION.to_string())
}

/// `show_list` (the overlord's): the list on the user's screen.
pub fn show_list(d: &Daemon) -> Result<Value> {
    let t = target(d);
    show_list_on(d, &t)?;
    Ok(json!({"shown": "session_list", "on": t.name()}))
}

/// Show the list on `t`: the terminal goes to the TUI (hiding the
/// overlay); a page or a device is sent `show_list`.
fn show_list_on(d: &Daemon, t: &Target) -> Result<()> {
    match t {
        Target::Terminal(c) => {
            let home = ensure_home()?;
            hide_overlord(d);
            switch_to(c, &home)
        }
        Target::Web(_) | Target::Device(_) => {
            d.ui_cmd_to(t, json!({"cmd": "show_list"}));
            Ok(())
        }
        Target::None => Err(no_screen()),
    }
}

/// `goto_session`: the session on the user's screen, resumed first if it
/// is stopped.
pub fn goto(d: &Daemon, params: &Value) -> Result<Value> {
    let r = methods::p_str(params, "ref")?;
    let to = target(d);
    if to == Target::None {
        return Err(no_screen());
    }
    let s = ensure_running(d, r)?;
    let t = s
        .tmux_session
        .as_deref()
        .context("session has no tmux session")?;
    let is_overlord = overlord::is_overlord_role(&s.role);
    match &to {
        Target::Terminal(c) => {
            if is_overlord {
                // Full screen: hand the window's size back from any overlay.
                let _ = tmux::auto_size_window(t);
            }
            hide_overlord(d);
            switch_to(c, t)?;
        }
        _ => d.ui_cmd_to(
            &to,
            json!({"cmd": "goto", "id": s.id, "overlord": is_overlord}),
        ),
    }
    d.notice_others(
        &to,
        &format!("the overlord showed {} {}", s.name, where_(&to)),
    );
    Ok(json!({"switched_to": {"id": s.id, "name": s.name}, "on": to.name()}))
}

/// Make sure session `r` runs: an overlord is ensured, a stopped session
/// (or one whose tmux session is gone) is restarted on its conversation.
/// Returns its row as it is now. (Enter in the list, and the web UI's
/// Resume.)
pub fn ensure_running(d: &Daemon, r: &str) -> Result<rlord_core::types::Session> {
    let found = d.db().resolve_ref(r)?;
    let id = found.id.clone();
    let needs_start = |s: &rlord_core::types::Session| {
        s.status == Status::Stopped || !s.tmux_session.as_deref().is_some_and(tmux::has_session)
    };
    // (Asked before the locks, and only when it will be restarted: see
    // `Daemon::restart_hooks`.)
    let hooks = (!overlord::is_overlord_role(&found.role) && needs_start(&found))
        .then(|| d.restart_hooks(&id))
        .flatten();
    // (Where its conversation is: looked at before the locks too.)
    let look = (!overlord::is_overlord_role(&found.role) && needs_start(&found))
        .then(|| d.restart_look(&id))
        .flatten();
    let s = {
        // (Its lock before the DB: a start or restart may follow.)
        let _session = d.sessions.lock(&id);
        let db = d.db();
        let s = db.resolve_ref(&id)?;
        if overlord::is_overlord_role(&s.role) {
            overlord::ensure(&db, &d.config(), &json!({}))?;
        } else if needs_start(&s) {
            methods::session_restart_with(
                &db,
                &json!({"ref": s.id, "hooks_work": hooks}),
                look.as_ref(),
            )?;
        }
        db.resolve_ref(&s.id)?
    };
    d.changed();
    Ok(s)
}

/// Set (and optionally save as default) the list view on the user's
/// screen (the TUI's, or a page's); show it unless `show: false`.
pub fn set_view(d: &Daemon, params: &Value) -> Result<Value> {
    let to = target(d);
    let mut view = current_view(d, &to)?;
    let obj = view.as_object_mut().context("bad view state")?;
    if let Some(q) = params.get("query").and_then(Value::as_str) {
        obj.insert("query".into(), json!(q.trim()));
    }
    if let Some(sort) = params.get("sort").and_then(Value::as_str) {
        let m = SortMode::parse(sort).with_context(|| {
            format!("unknown sort '{sort}' (updated|user|state|created|name|usage)")
        })?;
        obj.insert("sort".into(), json!(m.label()));
    }
    // (Saved below, once the whole view is known to be good.)
    let usage = usage_param(params)?;
    if let Some(m) = usage {
        // Null: the TUI goes back to config `usage`.
        obj.insert("usage".into(), json!(m.map(UsageMetric::label)));
    }
    if let Some(r) = params.get("reverse").and_then(Value::as_bool) {
        obj.insert("reverse".into(), json!(r));
    }
    if let Some(a) = params.get("archived").and_then(Value::as_str) {
        if !matches!(a, "live" | "only") {
            bail!("archived must be 'live' or 'only'");
        }
        obj.insert("archived".into(), json!(a));
    }
    if let Some(t) = params.get("tab").and_then(Value::as_str) {
        if !matches!(t, "sessions" | "groups") {
            bail!("tab must be 'sessions' or 'groups'");
        }
        obj.insert("tab".into(), json!(t));
    }
    if let Some(g) = params.get("group").and_then(Value::as_str) {
        obj.insert("group".into(), json!(g.trim()));
        obj.insert("tab".into(), json!("groups"));
    }
    let view = normalize_view(&view);
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("set_view"));
    cmd.insert("view".into(), view.clone());
    if let Some(sel) = params.get("select").and_then(Value::as_str) {
        let id = d.db().resolve_ref(sel)?.id;
        cmd.insert("select".into(), json!(id));
    }
    // Valid throughout: now save. The measure is sticky (as when the user
    // picks it) and kept only under its own key, never in the default view.
    if let Some(m) = usage {
        save_usage(d, m)?;
    }
    if params.get("save_as_default").and_then(Value::as_bool) == Some(true) {
        let mut saved = view.clone();
        if let Some(o) = saved.as_object_mut() {
            o.remove("usage");
        }
        d.db().kv_set(DEFAULT_VIEW_KEY, &saved.to_string())?;
    }
    match &to {
        Target::Web(id) => {
            if let Some(p) = d.web_ui().page_mut(id) {
                p.view = view.clone();
            }
            d.ui_cmd_to(&to, Value::Object(cmd));
        }
        Target::Device(id) => {
            d.web_ui().device_mut(id).view = view.clone();
            d.ui_cmd_to(&to, Value::Object(cmd));
        }
        // (No screen: kept for the next TUI, as before.)
        _ => {
            *d.ui_view.lock().expect("ui mutex") = view.clone();
            d.ui_cmd(Value::Object(cmd));
        }
    }
    let shown = if params.get("show").and_then(Value::as_bool).unwrap_or(true) {
        show_list_on(d, &to)?;
        true
    } else {
        false
    };
    Ok(json!({"view": view, "shown": shown, "on": to.name()}))
}

/// Send form command `cmd` to the user's screen: on the terminal the list
/// is shown too (the TUI opens it there); on a page the command opens it.
/// The other screen gets a notice naming the form.
fn open_form(d: &Daemon, to: &Target, cmd: Value, form: &str) -> Result<()> {
    if *to == Target::None {
        return Err(no_screen());
    }
    d.ui_cmd_to(to, cmd);
    show_form(d, to, form)
}

/// After a form's command went to `to`: on the terminal, show the list
/// (where the TUI opens it); tell the other screen.
pub(crate) fn show_form(d: &Daemon, to: &Target, form: &str) -> Result<()> {
    match to {
        Target::None => return Err(no_screen()),
        Target::Terminal(_) => show_list_on(d, to)?,
        Target::Web(_) | Target::Device(_) => {}
    }
    d.notice_others(to, &format!("the overlord opened {form} {}", where_(to)));
    Ok(())
}

/// Every key rlord binds, as set now, with what stands in each one's way
/// (plain code: the config, rlord's tmux server, Claude Code's key file).
pub fn keys_list(d: &Daemon) -> Result<Value> {
    use rlord_core::keys::{self, Env, Key, SLOTS};
    let cfg = d.config();
    let env = Env::read();
    let rows: Vec<Value> = SLOTS
        .iter()
        .map(|s| {
            let spec = s.current(&cfg);
            let key = Key::parse(&spec);
            let findings: Vec<Value> = key
                .as_ref()
                .map(|k| keys::check(&cfg, &env, s, k))
                .unwrap_or_default()
                .into_iter()
                .map(|f| json!({"level": f.level.name(), "text": f.text}))
                .collect();
            json!({
                "id": s.id(),
                "does": s.does,
                "where": s.scope.name(),
                "key": key.as_ref().map(Key::label).unwrap_or_else(|| "off".into()),
                // The key in the list's spelling (`alt-d`, `R`, `enter`;
                // "" when off): the web page binds its keys from this.
                "spec": key.as_ref().map(Key::list).unwrap_or_default(),
                "default": s.default_spec(),
                "findings": findings,
            })
        })
        .collect();
    Ok(json!({
        "keys": rows,
        "note": "taken = doesn't work as set; shadows = rlord takes it from something else. Keys change only on the user's key screen (open_keys): only they can test a key reaches rlord.",
    }))
}

/// Open the key screen (at one key, if given) and show it. Keys are
/// changed only in a terminal (the screen tests that a key reaches rlord
/// there), so it goes to the terminal whenever one is attached; with only
/// a web page, the page shows the keys read-only. Never on a paired
/// device.
pub fn keys_open(d: &Daemon, params: &Value) -> Result<Value> {
    let row = params.get("key").and_then(Value::as_str).unwrap_or("");
    if !row.is_empty() && rlord_core::keys::slot(row).is_none() {
        bail!("unknown key id '{row}' (see keys_list)");
    }
    let clients = tmux::list_clients();
    let home = tmux::home();
    let to = match tmux::user_client(&clients, home.as_deref()) {
        Some(c) => Target::Terminal(c.clone()),
        None => target_local(d),
    };
    if to == Target::None {
        return Err(no_local_screen("the key screen"));
    }
    open_form(d, &to, json!({"cmd": "keys", "row": row}), "the key screen")?;
    let note = match to {
        Target::Web(_) => "the web UI shows the keys read-only: changing one needs a terminal (the user runs `rlord` and opens the key screen there)",
        _ => "the user presses the new key there; it's tested and saved to config.toml when they confirm",
    };
    Ok(json!({"shown": "key screen", "on": to.name(), "note": note}))
}

/// Tests: a one-line notice (a toast) on the most recently used paired
/// device, as a command for it carries one. Whether there was one to send
/// it to. Only with the `test-helpers` feature (the web crate's
/// `remote_stack`, for the phone app's screenshots).
#[cfg(feature = "test-helpers")]
#[doc(hidden)]
pub fn test_notice(d: &Daemon, text: &str) -> bool {
    let Some(device) = latest_device(d) else {
        return false;
    };
    d.ui_cmd_to(
        &Target::Device(device),
        json!({"cmd": "notice", "text": text}),
    );
    true
}

#[cfg(test)]
mod overlay_tests {
    use super::*;
    use rlord_core::db::Db;

    /// An overlay's own report or reopen request counts only while its
    /// token and client are the recorded ones: not once it was closed (a
    /// close under way wins) or replaced, nor another terminal's with the
    /// same token (tokens start again with each daemon). (No tmux: a
    /// refused reopen opens nothing.)
    #[test]
    fn only_the_recorded_overlay_is_reopened_or_forgotten() {
        let o = Overlay {
            client: "/dev/ttys1".into(),
            token: 7,
            landing: true,
        };
        let slot = Some(o.clone());
        assert_eq!(recorded_on(&slot, "/dev/ttys1", Some(7)), Some(&o));
        assert_eq!(
            recorded_on(&slot, "/dev/ttys1", None),
            Some(&o),
            "any token"
        );
        assert_eq!(recorded_on(&slot, "/dev/ttys1", Some(6)), None);
        assert_eq!(recorded_on(&slot, "/dev/ttys2", Some(7)), None);
        assert_eq!(recorded_on(&None, "/dev/ttys1", Some(7)), None);
        let by = |p: Value| recorded_by(&slot, &p).is_some();
        assert!(by(json!({"client": "/dev/ttys1", "token": 7})));
        assert!(!by(json!({"token": 7})), "both needed");
        assert!(!by(json!({"client": "/dev/ttys1"})), "both needed");
        let d = Daemon::new(Db::open_in_memory().unwrap(), Default::default());
        let seq = || d.overlay_seq.load(std::sync::atomic::Ordering::SeqCst);
        let before = seq();
        // Closed meanwhile: refused.
        let r = reopen_overlay(&d, &json!({"token": 7, "client": "/dev/ttys1"})).unwrap();
        assert_eq!(r["reopened"], false);
        // Replaced: refused, and the newer one kept.
        *d.overlay.lock().unwrap() = Some(o.clone());
        let r = reopen_overlay(&d, &json!({"token": 6, "client": "/dev/ttys1"})).unwrap();
        assert_eq!(r["reopened"], false);
        // The same token on another terminal (tokens start again with each
        // daemon: an overlay from before a restart): refused.
        let r = reopen_overlay(&d, &json!({"token": 7, "client": "/dev/ttys2"})).unwrap();
        assert_eq!(r["reopened"], false);
        let r = reopen_overlay(&d, &json!({"token": 7})).unwrap();
        assert_eq!(r["reopened"], false, "no client: refused");
        assert_eq!(seq(), before, "nothing opened");
        // A close report: from the recorded overlay only.
        overlay_closed(&d, &json!({"client": "/dev/ttys1", "token": 6}));
        overlay_closed(&d, &json!({"client": "/dev/ttys2", "token": 7}));
        overlay_closed(&d, &json!({"token": 7}));
        assert_eq!(*d.overlay.lock().unwrap(), Some(o.clone()));
        overlay_closed(&d, &json!({"client": "/dev/ttys1", "token": 7}));
        assert_eq!(*d.overlay.lock().unwrap(), None);
    }

    /// A popup that didn't open: a reopen's old overlay (still up) is
    /// recorded again, a fresh open forgotten, and one recorded meanwhile
    /// kept.
    #[test]
    fn a_failed_popup_rolls_the_record_back() {
        let ov = |token| Overlay {
            client: "/dev/ttys1".into(),
            token,
            landing: false,
        };
        let mut slot = Some(ov(8));
        roll_back(&mut slot, &ov(8), Some(&ov(7)));
        assert_eq!(slot, Some(ov(7)), "the reopened one is still up");
        let mut slot = Some(ov(8));
        roll_back(&mut slot, &ov(8), None);
        assert_eq!(slot, None, "a fresh open");
        let mut slot = Some(ov(9));
        roll_back(&mut slot, &ov(8), Some(&ov(7)));
        assert_eq!(slot, Some(ov(9)), "replaced meanwhile");
    }
}

#[cfg(test)]
mod target_tests {
    use super::*;

    fn pages(p: &[(&str, Option<i64>, u64)]) -> Vec<(String, Option<i64>, u64)> {
        p.iter().map(|(i, a, s)| (i.to_string(), *a, *s)).collect()
    }

    #[test]
    fn the_surface_used_last_wins() {
        use Picked::{Terminal, Web};
        let auto = UiTarget::Auto;
        let no: &[Use] = &[];
        // Nothing, one surface, the other.
        assert_eq!(pick(None, no, no, auto), Picked::None);
        assert_eq!(pick(Some(100), no, no, auto), Terminal);
        let one = pages(&[("p1", None, 1)]);
        assert_eq!(pick(None, &one, no, auto), Web("p1"));
        // Both: the later, in whole seconds; a tie or a page never used
        // goes to the terminal.
        assert_eq!(pick(Some(100), &one, no, auto), Terminal);
        let used = pages(&[("p1", Some(101_000), 1)]);
        assert_eq!(pick(Some(100), &used, no, auto), Web("p1"));
        let tie = pages(&[("p1", Some(100_900), 1)]);
        assert_eq!(pick(Some(100), &tie, no, auto), Terminal);
        assert_eq!(pick(Some(102), &used, no, auto), Terminal);
        // Several pages: the latest use, then the newest.
        let several = pages(&[
            ("p1", Some(105_000), 1),
            ("p2", Some(103_000), 2),
            ("p3", None, 3),
        ]);
        assert_eq!(pick(Some(100), &several, no, auto), Web("p1"));
        let unused = pages(&[("p1", None, 1), ("p2", None, 2)]);
        assert_eq!(pick(None, &unused, no, auto), Web("p2"));
        // A preference wins while its surface is there.
        assert_eq!(pick(Some(100), &used, no, UiTarget::Terminal), Terminal);
        assert_eq!(pick(Some(200), &one, no, UiTarget::Web), Web("p1"));
        assert_eq!(pick(None, &one, no, UiTarget::Terminal), Web("p1"));
        assert_eq!(pick(Some(1), no, no, UiTarget::Web), Terminal);
    }

    /// Devices stand beside pages by the same rule: the latest use wins,
    /// then the newest; against the terminal, the later in whole seconds.
    #[test]
    fn a_device_is_picked_as_a_page_is() {
        use Picked::{Device, Terminal, Web};
        let auto = UiTarget::Auto;
        let no: &[Use] = &[];
        let phone = pages(&[("ab12", Some(110_000), 4)]);
        assert_eq!(pick(None, no, &phone, auto), Device("ab12"));
        assert_eq!(pick(Some(100), no, &phone, auto), Device("ab12"));
        assert_eq!(pick(Some(110), no, &phone, auto), Terminal);
        // A page used later wins; one used earlier doesn't.
        let later = pages(&[("p1", Some(120_000), 1)]);
        assert_eq!(pick(Some(100), &later, &phone, auto), Web("p1"));
        let earlier = pages(&[("p1", Some(105_000), 1)]);
        assert_eq!(pick(Some(100), &earlier, &phone, auto), Device("ab12"));
        // Never used: by arrival, a device among pages too.
        let unused = pages(&[("p1", None, 1)]);
        let new_phone = pages(&[("cd34", None, 2)]);
        assert_eq!(pick(None, &unused, &new_phone, auto), Device("cd34"));
        // The `web` preference covers devices; `terminal` beats them.
        assert_eq!(
            pick(Some(200), &earlier, &phone, UiTarget::Web),
            Device("ab12")
        );
        assert_eq!(pick(Some(1), no, &phone, UiTarget::Terminal), Terminal);
    }
}

#[cfg(test)]
mod divider_tests {
    use super::*;
    use rlord_core::db::Db;

    /// The overlord's tool and the TUI's dialog change the same section:
    /// written to config.toml (the rest kept), the daemon's config swapped,
    /// and every TUI told. A read changes nothing and pushes nothing.
    #[test]
    fn dividers_are_saved_and_pushed() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Default::default());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "theme = \"nord\" # mine\n").unwrap();
        let mut rx = d.notify.subscribe();
        let read = dividers_at(&d, &json!({}), &path).unwrap();
        assert_eq!(read["activity"], json!(["24h", "1w"]));
        assert!(rx.try_recv().is_err(), "an unchanged read pushes nothing");
        // A read is from the file: another process's write shows, is
        // taken into the daemon's config and pushed to the lists.
        std::fs::write(
            &path,
            "theme = \"nord\" # mine\n[list.dividers]\nstate = [\"2h\"]\n",
        )
        .unwrap();
        let read = dividers_at(&d, &json!({}), &path).unwrap();
        assert_eq!(read["state"], json!(["2h"]));
        assert_eq!(d.config().list.dividers.state.len(), 1);
        let push: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(push["cmd"]["dividers"]["state"], json!(["2h"]));
        // Unchanged since: not read again, nothing pushed.
        dividers_at(&d, &json!({}), &path).unwrap();
        assert!(rx.try_recv().is_err());
        // A file that doesn't load: the copy as it was, no error.
        std::fs::write(&path, "[list.dividers]\nstate = [\"soon\"]\n").unwrap();
        let read = dividers_at(&d, &json!({}), &path).unwrap();
        assert_eq!(read["state"], json!(["2h"]));
        // Back as it was (pushed too).
        std::fs::write(&path, "theme = \"nord\" # mine\n").unwrap();
        dividers_at(&d, &json!({}), &path).unwrap();
        assert!(rx.try_recv().is_ok());
        let v = dividers_at(
            &d,
            &json!({"sort": "updated", "thresholds": ["3d", "24h"]}),
            &path,
        )
        .unwrap();
        assert_eq!(v["activity"], json!(["24h", "3d"]));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("theme = \"nord\" # mine\n"), "{text}");
        assert_eq!(d.config().list.dividers.activity.len(), 2);
        let push: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        assert_eq!(push["notify"], "ui");
        assert_eq!(push["cmd"]["cmd"], "list_dividers");
        assert_eq!(push["cmd"]["dividers"]["activity"], json!(["24h", "3d"]));
        // Off, then another sort by any of its names.
        dividers_at(&d, &json!({"enabled": false}), &path).unwrap();
        assert!(!d.config().list.dividers.enabled);
        dividers_at(
            &d,
            &json!({"sort": "last-prompt", "thresholds": ["4h"]}),
            &path,
        )
        .unwrap();
        // Usage: percentages.
        dividers_at(&d, &json!({"sort": "usage", "thresholds": ["70%"]}), &path).unwrap();
        let view = dividers_view(&d.config().list.dividers);
        assert_eq!(
            view,
            json!({"enabled": false, "updated": ["24h", "3d"], "user": ["4h"],
                   "state": [], "created": [], "usage": ["70%"]})
        );
        // The switch with a sort: the sort is ignored (it is for all).
        dividers_at(&d, &json!({"sort": "user", "enabled": true}), &path).unwrap();
        assert!(d.config().list.dividers.enabled);
        dividers_at(&d, &json!({"enabled": false}), &path).unwrap();
        // Added and removed against the file (the TUI's dialog).
        let v = dividers_at(
            &d,
            &json!({"sort": "updated", "add": ["1h"], "remove": ["1d"]}),
            &path,
        )
        .unwrap();
        assert_eq!(v["activity"], json!(["1h", "3d"]));
        // Refused, nothing written: a sort without dividers, a bad time, no sort.
        let before = std::fs::read_to_string(&path).unwrap();
        for bad in [
            json!({"sort": "name", "thresholds": ["1h"]}),
            json!({"sort": "updated", "thresholds": ["soon"]}),
            json!({"sort": "usage", "thresholds": ["24h"]}),
            json!({"sort": "updated", "thresholds": ["70%"]}),
            json!({"thresholds": ["1h"]}),
            json!({"sort": "nope", "thresholds": ["1h"]}),
            json!({"enabled": "yes"}),
            json!({"sort": "updated"}),
            json!({"add": ["1h"]}),
        ] {
            assert!(dividers_at(&d, &bad, &path).is_err(), "{bad}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
}

#[cfg(test)]
mod divider_race_tests {
    use super::*;
    use rlord_core::db::Db;

    /// Writers at once each add their own line: none is lost.
    #[test]
    fn concurrent_changes_all_land() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Default::default());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "").unwrap();
        let adds = ["1h", "2h", "3h", "4h", "5h", "6h", "7h", "8h"];
        std::thread::scope(|s| {
            for a in adds {
                let (d, path) = (&d, &path);
                s.spawn(move || {
                    dividers_at(d, &json!({"sort": "state", "add": [a]}), path).unwrap()
                });
            }
        });
        let c = rlord_core::config::Config::load_at(&path).unwrap();
        assert_eq!(c.list.dividers.state.len(), adds.len(), "{c:?}");
        assert_eq!(d.config().list.dividers, c.list.dividers);
        // No tmp file left behind (the writers' lock file stays).
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["config.toml"]);
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use rlord_core::db::Db;

    /// The measure is sticky: whoever picks it (the TUI, or the overlord's
    /// `set_list_view usage`), the next start's default view has it, and
    /// list requests without one use it over config `usage`.
    #[test]
    fn the_usage_measure_is_sticky() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Default::default());
        assert_eq!(usage(&d, &json!({})).unwrap()["usage"], Value::Null);
        assert_eq!(default_view(&d).unwrap()["usage"], Value::Null);
        assert_eq!(crate::usage::metric(&d, &json!({})), UsageMetric::Turns);
        usage(&d, &json!({"usage": "tokens"})).unwrap();
        assert_eq!(default_view(&d).unwrap()["usage"], "tokens");
        assert_eq!(crate::usage::metric(&d, &json!({})), UsageMetric::Tokens);
        assert!(usage(&d, &json!({"usage": "bogus"})).is_err());
        // The overlord's set_list_view (not shown: no tmux here).
        set_view(&d, &json!({"usage": "context", "show": false})).unwrap();
        assert_eq!(usage(&d, &json!({})).unwrap()["usage"], "context");
        assert_eq!(default_view(&d).unwrap()["usage"], "context");
        // A set_list_view that fails saves nothing, the measure included.
        assert!(set_view(&d, &json!({"usage": "turns", "tab": "nope", "show": false})).is_err());
        assert_eq!(usage(&d, &json!({})).unwrap()["usage"], "context");
        // Saving the default view keeps the measure out of it.
        set_view(
            &d,
            &json!({"sort": "name", "save_as_default": true, "show": false}),
        )
        .unwrap();
        let saved = d.db().kv_get(DEFAULT_VIEW_KEY).unwrap().unwrap();
        assert!(!saved.contains("usage"), "{saved}");
        // A measure an older default view saved is ignored.
        d.db()
            .kv_set(DEFAULT_VIEW_KEY, r#"{"usage": "turns", "sort": "name"}"#)
            .unwrap();
        let v = default_view(&d).unwrap();
        assert_eq!(
            (v["usage"].as_str(), v["sort"].as_str()),
            (Some("context"), Some("name"))
        );
        // Forgetting it: config `usage` again (null, "default", or the
        // overlord's "default").
        usage(&d, &json!({"usage": null})).unwrap();
        assert_eq!(default_view(&d).unwrap()["usage"], Value::Null);
        assert_eq!(crate::usage::metric(&d, &json!({})), UsageMetric::Turns);
        usage(&d, &json!({"usage": "tokens"})).unwrap();
        usage(&d, &json!({"usage": "default"})).unwrap();
        assert_eq!(usage(&d, &json!({})).unwrap()["usage"], Value::Null);
        usage(&d, &json!({"usage": "tokens"})).unwrap();
        let r = set_view(&d, &json!({"usage": "default", "show": false})).unwrap();
        assert_eq!(r["view"]["usage"], Value::Null);
        assert_eq!(usage(&d, &json!({})).unwrap()["usage"], Value::Null);
    }
}
