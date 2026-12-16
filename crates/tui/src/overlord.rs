//! The TUI's side of the overlord:
//!
//! - **Startup check** — no overlord yet → a setup modal that is all defaults
//!   (Enter launches; agent, model, effort and Remote Control can be
//!   picked, and are saved to config.toml); an overlord on an outdated
//!   model → an upgrade modal.
//! - **UI commands** pushed by the daemon on the overlord's behalf: set the
//!   list view, open the new-session form pre-filled.
//! - **Opening it** — asks the daemon to pop the overlay (`rlord overlay`,
//!   see overlay.rs) up over this terminal.

use super::*;
use ratatui::widgets::Clear;

/// `ui.overlord`'s params from this terminal: `show` None toggles it,
/// Some forces it.
fn overlay_params(show: Option<bool>) -> Value {
    // (Not asked in tests: that runs rlord's tmux.)
    #[cfg(not(test))]
    let mut p = json!({
        "client": tmux::current_client(),
        "from": tmux::current_session(),
    });
    #[cfg(test)]
    let mut p = json!({});
    if let Some(show) = show {
        p["show"] = json!(show);
    }
    p
}

/// First-run setup: everything defaulted, Enter launches. One overlord:
/// its agent, model, effort and Remote Control, each pickable.
pub(crate) struct Setup {
    /// The agents that can run the overlord here (installed ones).
    agents: Vec<AgentChoice>,
    agent: usize,
    /// The model and effort picked, as indexes into the agent's choices.
    model: usize,
    effort: usize,
    /// Which row the arrows change (an index into `rows()`).
    row: usize,
    /// Remote Control for the overlord: Some(on?) when this machine can
    /// use it, None when it can't or isn't known yet.
    remote: Option<bool>,
    /// Why it can't, or a caveat when it can.
    remote_why: Option<String>,
    /// No agent that can run it is installed: the one offered is the
    /// configured default, and launching says how to install it.
    none_installed: bool,
    error: Option<String>,
}

/// One agent the overlord can run on, and what the dialog offers for it.
struct AgentChoice {
    name: String,
    label: String,
    /// Model choices ("" = the agent's own default) and where it starts.
    models: Vec<String>,
    model: usize,
    /// Effort choices ("" = the agent's default); empty: it has none.
    efforts: Vec<String>,
    effort: usize,
    /// Each model's own efforts (Codex's catalog), shown when the Model
    /// row moves to it; a model not listed keeps `efforts`.
    efforts_by: std::collections::HashMap<String, Vec<String>>,
    /// The default effort, kept across model changes when offered.
    effort_default: String,
    /// It has Remote Control.
    remote: bool,
    /// family → latest id, for the "→ resolves to" hint.
    catalog: Vec<(String, String)>,
}

/// A row of the setup dialog.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SetupRow {
    Agent,
    Model,
    Effort,
    Remote,
}

/// A one-time offer of Remote Control for an existing overlord.
pub(crate) struct RemoteOffer {
    note: Option<String>,
    error: Option<String>,
}

/// Keys pressed this soon after the limit offer opens are dropped: typed
/// before the user saw it.
const LIMIT_GRACE: std::time::Duration = std::time::Duration::from_millis(800);

/// The active overlord ran out of usage: switch it to another agent's?
/// Asked once per limit (`overlord.get`'s `limit.offer`); only the user
/// switches.
pub(crate) struct LimitSwitch {
    /// The limited overlord's agent, as shown ("Claude Code").
    from: String,
    /// When its limit resets, as shown ("3:00pm").
    until: String,
    /// Its reset time (ms): what "not now" declines.
    resets_at: i64,
    /// The agents to switch to: (name, label, has an overlord already).
    to: Vec<(String, String, bool)>,
    /// Which of `to` enter picks.
    pick: usize,
    /// When it opened (`LIMIT_GRACE`).
    opened: std::time::Instant,
    error: Option<String>,
}

impl LimitSwitch {
    /// The offer in an `overlord.get` answer, if it asks now.
    pub(crate) fn from_overlord(o: &Value) -> Option<Self> {
        let l = &o["limit"];
        if l["offer"] != true {
            return None;
        }
        let to: Vec<_> = l["switch_to"]
            .as_array()?
            .iter()
            .filter_map(|a| {
                let name = a["agent"].as_str()?.to_string();
                let label = a["label"].as_str().unwrap_or(&name).to_string();
                Some((name, label, a["exists"] == true))
            })
            .collect();
        if to.is_empty() {
            return None;
        }
        let agent = o["agent"].as_str().unwrap_or("");
        let from = rlord_core::agents::Agent::parse(agent)
            .map(|a| a.label().to_string())
            .unwrap_or_else(|| agent.to_string());
        Some(Self {
            from,
            until: l["until"].as_str().unwrap_or("later").to_string(),
            resets_at: l["resets_at"].as_i64().unwrap_or(0),
            to,
            pick: 0,
            opened: std::time::Instant::now(),
            error: None,
        })
    }
}

impl LimitSwitch {
    /// Take a newer reading of the offer, keeping the pick on the same
    /// agent where it is still offered. When it opened is kept only if
    /// what it says is the same: a changed dialog gets a new grace.
    fn refresh(&mut self, new: LimitSwitch) {
        let picked = self.to.get(self.pick).map(|t| t.0.clone());
        let pick = picked
            .and_then(|a| new.to.iter().position(|t| t.0 == a))
            .unwrap_or(0);
        let same = (&self.from, self.resets_at, &self.to) == (&new.from, new.resets_at, &new.to);
        *self = LimitSwitch {
            pick,
            opened: if same { self.opened } else { new.opened },
            error: self.error.take(),
            ..new
        };
    }
}

/// An existing overlord on an old model.
pub(crate) struct Upgrade {
    note: String,
    /// Model to switch to; None when switching can't help (the agent CLI
    /// resolves the alias to an old model — it needs updating instead).
    suggest: Option<String>,
    /// An offer of the default model: esc means "don't ask again".
    declinable: bool,
    error: Option<String>,
}

impl AgentChoice {
    fn from_status(a: &Value) -> Self {
        let list = |k: &str| -> Vec<String> {
            a[k].as_array()
                .map(|v| {
                    v.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        };
        // The default heads the choices when it isn't one of them.
        let with = |mut choices: Vec<String>, dflt: &str| {
            let at = match choices.iter().position(|c| c == dflt) {
                Some(i) => i,
                None => {
                    choices.insert(0, dflt.to_string());
                    0
                }
            };
            (choices, at)
        };
        let (models, model) = with(list("models"), a["model"].as_str().unwrap_or(""));
        // No efforts: it has no such setting (no row).
        let (efforts, effort) = match list("efforts") {
            e if e.is_empty() => (e, 0),
            e => with(e, a["effort"].as_str().unwrap_or("")),
        };
        let efforts_by = a["efforts_by_model"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| {
                        let e = v
                            .as_array()
                            .map(|l| {
                                l.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        (k.clone(), e)
                    })
                    .collect()
            })
            .unwrap_or_default();
        AgentChoice {
            efforts_by,
            effort_default: a["effort"].as_str().unwrap_or("").to_string(),
            name: a["name"].as_str().unwrap_or("claude").to_string(),
            label: a["label"].as_str().unwrap_or("Claude Code").to_string(),
            models,
            model,
            efforts,
            effort,
            remote: a["remote_control"] == true,
            catalog: catalog_of(a),
        }
    }
}

impl AgentChoice {
    /// The effort it starts on, by name (its index is into `efforts`).
    fn start_effort(&self) -> String {
        self.efforts.get(self.effort).cloned().unwrap_or_default()
    }
}

impl Setup {
    fn from_status(st: &Value) -> Self {
        let mut agents: Vec<AgentChoice> = st["agents"]
            .as_array()
            .map(|a| a.iter().map(AgentChoice::from_status).collect())
            .unwrap_or_default();
        let none_installed = agents.is_empty();
        if none_installed {
            // None found installed: offer the configured one (launching
            // says what's missing).
            agents.push(AgentChoice::from_status(&json!({
                "name": st["default_agent"], "label": st["default_agent"],
                "model": st["default_model"], "effort": st["default_effort"],
                "models": [], "efforts": [],
                "remote_control": st["default_agent"] == "claude",
            })));
        }
        let agent = agents
            .iter()
            .position(|a| Some(a.name.as_str()) == st["default_agent"].as_str())
            .unwrap_or(0);
        let mut s = Setup {
            model: agents[agent].model,
            effort: agents[agent].effort,
            agents,
            agent,
            row: 0,
            // On by default where it works: the point is to reach the
            // overlord from the Claude app.
            remote: (st["remote"]["available"] == true).then_some(true),
            // Nothing installed: not "couldn't run claude" here, the agent
            // row says it's missing.
            remote_why: st["remote"]["reason"]
                .as_str()
                .or(st["remote"]["note"].as_str())
                .filter(|_| !none_installed)
                .map(str::to_string),
            none_installed,
            error: None,
        };
        let keep = s.choice().start_effort();
        s.refit_efforts(&keep);
        // Start on the first row there is something to pick in.
        s.row = usize::from(s.agents.len() < 2);
        s
    }

    fn choice(&self) -> &AgentChoice {
        &self.agents[self.agent]
    }

    /// The rows shown, top to bottom: effort only for an agent that has
    /// one, Remote Control only where this machine and the agent can.
    fn rows(&self) -> Vec<SetupRow> {
        let mut v = vec![SetupRow::Agent, SetupRow::Model];
        if !self.efforts().is_empty() {
            v.push(SetupRow::Effort);
        }
        if self.remote.is_some() && self.choice().remote {
            v.push(SetupRow::Remote);
        }
        v
    }

    fn model(&self) -> &str {
        self.choice().models.get(self.model).map_or("", |m| m)
    }

    fn effort(&self) -> &str {
        self.efforts().get(self.effort).map_or("", |e| e)
    }

    /// The effort choices for the current model: its own (Codex's catalog,
    /// `efforts_by`), else the agent's list. Never changes the choice's
    /// lists, so switching agents and back finds them as sent.
    fn efforts(&self) -> &[String] {
        let c = self.choice();
        c.efforts_by
            .get(self.model())
            .filter(|e| !e.is_empty())
            .unwrap_or(&c.efforts)
    }

    /// The model changed: point the effort at the same level in the new
    /// list if offered, else the default, else the first.
    fn refit_efforts(&mut self, keep: &str) {
        let e = self.efforts();
        let dflt = &self.choice().effort_default;
        let at = e
            .iter()
            .position(|x| x == keep)
            .or_else(|| e.iter().position(|x| x == dflt))
            .unwrap_or(0);
        self.effort = at;
    }

    /// ← / →: the focused row's next or previous choice. Another agent
    /// starts on its own default model and effort.
    fn step(&mut self, forward: bool) {
        let next = |i: usize, n: usize| {
            if n == 0 {
                0
            } else if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            }
        };
        match self.rows().get(self.row) {
            Some(SetupRow::Agent) => {
                let to = next(self.agent, self.agents.len());
                if to != self.agent {
                    self.agent = to;
                    self.model = self.choice().model;
                    let keep = self.choice().start_effort();
                    self.refit_efforts(&keep);
                }
            }
            Some(SetupRow::Model) => {
                let keep = self.effort().to_string();
                self.model = next(self.model, self.choice().models.len());
                self.refit_efforts(&keep);
            }
            Some(SetupRow::Effort) => self.effort = next(self.effort, self.efforts().len()),
            Some(SetupRow::Remote) => self.remote = self.remote.map(|on| !on),
            None => {}
        }
        // (Another agent may have fewer rows.)
        self.row = self.row.min(self.rows().len().saturating_sub(1));
    }

    /// A click on row `i`: select it. True when it already was (the click
    /// then changes it, as → does).
    pub(crate) fn click_row(&mut self, i: usize) -> bool {
        if self.row == i {
            return true;
        }
        self.row = i.min(self.rows().len().saturating_sub(1));
        false
    }
}

fn catalog_of(st: &Value) -> Vec<(String, String)> {
    st["catalog"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    Some((
                        c["family"].as_str()?.to_string(),
                        c["latest"].as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

impl App {
    /// Called once before the event loop.
    pub(crate) fn startup(&mut self) {
        if tmux::inside_rlord() {
            keyscreen::clear_stuck_listen();
            if let Some(home) = tmux::current_session() {
                let _ = tmux::set_home(&home);
            }
        }
        if let Some(v) = self.call("ui.view.default", Value::Null) {
            self.apply_view(&v);
        }
        // Back on the session the user last had selected.
        if let Some(id) = self
            .call("ui.selected", json!({}))
            .and_then(|v| v["id"].as_str().map(str::to_string))
        {
            self.saved_sel = Some(id.clone());
            self.pending_select = Some(id);
        }
        // The startup sequence: the overlord's dialogs, then the code
        // folder (setupform.rs). A dialog that opens here goes on to setup
        // when it closes; otherwise setup is checked now. (Set before a
        // pending command too: a dialog it opens still leads to setup.)
        self.startup_chain = true;
        if let Some(cmd) = self
            .call("ui.pending", Value::Null)
            .filter(|c| !c.is_null())
        {
            self.handle_ui_cmd(cmd);
            return; // the overlord asked for something; don't bury it
        }
        self.check_overlord();
        // (The code folder follows once nothing is open: the event loop's
        // `continue_startup`.)
    }

    pub(crate) fn check_overlord(&mut self) {
        let Some(st) = self.call("overlord.status", Value::Null) else {
            return;
        };
        if st["exists"] != true {
            self.mode = Mode::OverlordSetup(Box::new(Setup::from_status(&st)));
            return;
        }
        // On an old model, or on another model than the default: offer the
        // switch.
        let f = &st["freshness"];
        if let Some(d) = st["suggest_default"].as_str() {
            self.mode = Mode::OverlordUpgrade(Box::new(Upgrade {
                note: format!(
                    "it runs {}; rlord's default for the overlord is now {d}",
                    st["model"].as_str().unwrap_or("?"),
                ),
                suggest: Some(d.to_string()),
                declinable: true,
                error: None,
            }));
            return;
        }
        if f["outdated"] == true {
            let suggest = f["suggest"]
                .as_str()
                .filter(|s| Some(*s) != st["model"].as_str())
                .map(str::to_string);
            self.mode = Mode::OverlordUpgrade(Box::new(Upgrade {
                note: f["note"].as_str().unwrap_or("outdated model").to_string(),
                suggest,
                declinable: false,
                error: None,
            }));
            return;
        } else if let Some(n) = f["note"].as_str() {
            self.status_line = format!("overlord: {n}");
        }
        // Remote Control for the overlord, offered once where it works.
        if st["remote"]["offer"] == true {
            self.mode = Mode::RemoteOffer(Box::new(RemoteOffer {
                note: st["remote"]["note"].as_str().map(str::to_string),
                error: None,
            }));
        }
    }

    /// Save the dialog's agent, model and effort as the `[overlord]`
    /// config (so later starts reuse them) when they differ from it.
    fn save_setup(&mut self, s: &Setup) -> Result<()> {
        let o = &self.config.overlord;
        let (agent, model, effort) = (s.choice().name.as_str(), s.model(), s.effort());
        if (o.agent.trim(), o.model.trim(), o.effort.trim()) == (agent, model, effort) {
            return Ok(());
        }
        Config::set_overlord(agent, model, effort)?;
        self.config = Config::load()?;
        // The daemon reads it too: the effort is a launch flag. (A back-key
        // problem is the daemon's to report, not a reason to stop here.)
        client_call(
            &paths::socket_path(),
            "config.reload",
            json!({"allow_blocked": true}),
        )?;
        Ok(())
    }

    pub(crate) fn handle_setup(&mut self, k: KeyEvent, mut s: Box<Setup>) {
        match k.code {
            KeyCode::Esc => {
                self.status_line = format!(
                    "overlord not started — press {} any time",
                    self.keys.label(Action::Overlord)
                );
            }
            KeyCode::Enter => {
                let remote = s.remote == Some(true) && s.choice().remote;
                let r = self.save_setup(&s).and_then(|_| {
                    client_call(
                        &paths::socket_path(),
                        "overlord.ensure",
                        json!({"agent": s.choice().name, "model": s.model(),
                               "effort": s.effort(), "remote_control": remote}),
                    )
                });
                match r {
                    Ok(_) => {
                        // Off by choice: don't offer it again later.
                        if s.remote == Some(false) {
                            let _ = client_call(
                                &paths::socket_path(),
                                "remote.decline_offer",
                                Value::Null,
                            );
                        }
                        self.dirty = true;
                        // First run: the code folder next (if it opens),
                        // then the overlord's overlay.
                        if self.startup_chain {
                            self.overlay_after_startup = true;
                        } else {
                            self.show_overlord();
                        }
                    }
                    Err(e) => {
                        s.error = Some(format!("{e:#}"));
                        self.mode = Mode::OverlordSetup(s);
                    }
                }
            }
            // Rows: tab / j / k / ↑ / ↓. The row's choice: ← / → / h / l
            // (space too).
            KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Char('j' | 'k')
            | KeyCode::Up
            | KeyCode::Down => {
                let rows = s.rows().len();
                let back = matches!(k.code, KeyCode::BackTab | KeyCode::Char('k') | KeyCode::Up);
                s.row = if back {
                    (s.row + rows - 1) % rows
                } else {
                    (s.row + 1) % rows
                };
                self.mode = Mode::OverlordSetup(s);
            }
            KeyCode::Right | KeyCode::Char('l' | ' ') => {
                s.step(true);
                self.mode = Mode::OverlordSetup(s);
            }
            KeyCode::Left | KeyCode::Char('h') => {
                s.step(false);
                self.mode = Mode::OverlordSetup(s);
            }
            _ => self.mode = Mode::OverlordSetup(s),
        }
    }

    pub(crate) fn handle_upgrade(&mut self, k: KeyEvent, mut u: Box<Upgrade>) {
        match k.code {
            KeyCode::Esc => {
                if u.declinable {
                    let _ = client_call(
                        &paths::socket_path(),
                        "overlord.decline_default",
                        json!({"model": u.suggest}),
                    );
                }
                self.status_line = "overlord model left as is".into();
            }
            KeyCode::Enter => {
                let r = match &u.suggest {
                    Some(m) => client_call(
                        &paths::socket_path(),
                        "overlord.set_model",
                        json!({"model": m}),
                    ),
                    None => client_call(&paths::socket_path(), "overlord.ensure", json!({}))
                        .and_then(|s| {
                            client_call(
                                &paths::socket_path(),
                                "session.restart",
                                json!({"ref": s["id"]}),
                            )
                        }),
                };
                match r {
                    Ok(_) => {
                        self.status_line = "overlord restarted (conversation resumed)".into();
                        self.dirty = true;
                    }
                    Err(e) => {
                        u.error = Some(format!("{e:#}"));
                        self.mode = Mode::OverlordUpgrade(u);
                    }
                }
            }
            _ => self.mode = Mode::OverlordUpgrade(u),
        }
    }

    /// Apply a `{query, sort, reverse, archived}` view.
    pub(crate) fn apply_view(&mut self, v: &Value) {
        if let Some(q) = v["query"].as_str() {
            self.filter = q.to_string();
            // (What entering a session goes back to.)
            self.base_filter = q.to_string();
        }
        if let Some(m) = v["sort"].as_str().and_then(SortMode::parse) {
            self.sort = m;
        }
        if let Some(r) = v["reverse"].as_bool() {
            self.reverse = r;
        }
        // A measure, or null: none picked (config `usage`). Absent: as is.
        match v.get("usage") {
            Some(Value::Null) => self.usage = self.config.usage,
            Some(u) => {
                if let Some(m) = u.as_str().and_then(rlord_core::usage::UsageMetric::parse) {
                    self.usage = m;
                }
            }
            None => {}
        }
        if let Some(a) = v["archived"].as_str() {
            self.show_archived = a == "only";
        }
        if let Some(t) = v["tab"].as_str() {
            self.tab = if t == "groups" {
                Tab::Groups
            } else {
                Tab::Sessions
            };
            self.group_focus = self.tab == Tab::Groups;
        }
        if let Some(g) = v["group"].as_str() {
            self.group_sel = Some(g.to_string());
            self.group_focus = false;
        }
        self.table.select(Some(0));
        self.dirty = true;
    }

    pub(crate) fn current_view(&self) -> Value {
        json!({
            "query": self.filter,
            "sort": self.sort.label(),
            "reverse": self.reverse,
            "usage": self.usage.label(),
            "archived": if self.show_archived { "only" } else { "live" },
            "tab": self.tab.label(),
            "group": if self.tab == Tab::Groups { json!(self.group_sel) } else { Value::Null },
        })
    }

    /// A command the overlord sent (via the daemon). One that replaces
    /// the auto-resume question leaves it pending: it opens again after.
    pub(crate) fn handle_ui_cmd(&mut self, cmd: Value) {
        let asking = matches!(self.mode, Mode::AutoResume(_));
        self.ui_cmd(cmd);
        if asking && !matches!(self.mode, Mode::AutoResume(_)) {
            self.auto_resume_pending = true;
        }
    }

    fn ui_cmd(&mut self, cmd: Value) {
        match cmd["cmd"].as_str() {
            // Something the daemon has to tell the user (a key of rlord's
            // stopped working, a terminal hint): the status line.
            // (`clear`: a notice no longer true, cleared if still shown.)
            Some("notice") => {
                if let Some(t) = cmd["text"].as_str() {
                    self.status_line = t.to_string();
                } else if cmd["clear"].as_str() == Some(self.status_line.as_str()) {
                    self.status_line.clear();
                }
            }
            Some("set_view") => {
                self.mode = Mode::Normal;
                self.apply_view(&cmd["view"]);
                self.pending_select = cmd["select"].as_str().map(str::to_string);
                self.status_line = "overlord set the view".into();
            }
            // The list's dividers changed (the dialog here, another TUI, or
            // the overlord's `set_list_dividers`): drawn from now on.
            Some("list_dividers") => {
                if let Ok(c) = serde_json::from_value::<rlord_core::dividers::DividerConfig>(
                    cmd["dividers"].clone(),
                ) {
                    if let Mode::Dividers(d) = &mut self.mode {
                        d.saved(c.clone());
                    }
                    if cmd["by"] == "overlord" {
                        self.status_line = "the overlord changed the list's dividers".into();
                    }
                    self.config.list.dividers = c;
                    self.dirty = true;
                }
            }
            Some("overlord_setup") => self.check_overlord(),
            // Never over something the user is typing into.
            Some("keys") if !matches!(self.mode, Mode::Normal | Mode::Help | Mode::Keys(_)) => {
                self.status_line =
                    "the overlord wants to open the key screen: finish here, then :keys".into();
            }
            Some("keys") => {
                self.open_keys(cmd["row"].as_str());
                self.status_line = "the overlord opened the key screen".into();
            }
            // Never over something the user is typing into.
            // (A setup form the user is working in counts as busy too.)
            Some("setup")
                if !matches!(self.mode, Mode::Normal | Mode::Help | Mode::Setup(_))
                    || matches!(&self.mode, Mode::Setup(f) if f.is_touched()) =>
            {
                self.pending_setup = Some(cmd.clone());
                self.status_line =
                    "the overlord wants to open setup: finish here, then :setup".into();
            }
            Some("setup") => {
                // At startup it is the first-run form, and the end of the
                // startup sequence (no second form after it).
                let first = std::mem::take(&mut self.startup_chain);
                self.open_setup_from(&cmd);
                if first {
                    if let Mode::Setup(f) = &mut self.mode {
                        f.auto = cmd["status"]["needed"] == true;
                    }
                }
                self.status_line =
                    "the overlord proposed a code folder — check it, then save".into();
            }
            Some("confirm_new_session") => {
                self.open_new_form(newform::FormKind::Overlord);
                if let Mode::NewSession(form) = &mut self.mode {
                    form.prefill_confirm(&cmd["prefill"]);
                }
                self.status_line =
                    "the overlord updated your new session — check it, then send".into();
            }
            Some("new_session") => {
                self.open_new_form(newform::FormKind::Manual);
                if let Mode::NewSession(form) = &mut self.mode {
                    form.prefill(&cmd["prefill"]);
                }
                self.status_line =
                    "overlord proposed a session — review, then enter to launch".into();
            }
            _ => {}
        }
    }

    /// Open the overlord over this terminal (a tmux popup running
    /// `rlord overlay`); the daemon starts it if needed. No overlord yet →
    /// the setup dialog.
    /// From another thread: the daemon starts a stopped overlord first,
    /// and the list doesn't wait on that (`poll_landing` says an error).
    pub(crate) fn show_overlord(&mut self) {
        let rx = self.spawn_call("ui.overlord", overlay_params(None));
        self.landing = Some(rx);
        self.landing_entered = None;
    }

    /// A form just sent the overlord a request: land the user in it, to
    /// watch it arrive. Forced open (`show: true`: never the toggle,
    /// which would close an overlay the daemon thinks is up), and like
    /// `show_overlord` from another thread.
    pub(crate) fn land_in_overlord(&mut self) {
        let mut params = overlay_params(Some(true));
        // (The overlay then shows the request on its way.)
        params["landing"] = json!(true);
        let rx = self.spawn_call("ui.overlord", params);
        self.landing = Some(rx);
        self.landing_entered = None;
    }

    /// Enter (or a double-click) on the overlord's row, inside rlord's tmux: the
    /// overlay, forced open as `land_in_overlord` does (a second Enter
    /// never closes it), without a request to show. No overlord yet: the
    /// setup dialog, as the overlay key gives. Once it opened, the search
    /// goes, as entering a session clears it (`id`: the row).
    pub(crate) fn enter_overlord(&mut self, id: Option<&str>) {
        let rx = self.spawn_call("ui.overlord", overlay_params(Some(true)));
        self.landing = Some(rx);
        self.landing_entered = Some(id.map(str::to_string));
    }

    /// The overlay asked for (`show_overlord`, `land_in_overlord`,
    /// `enter_overlord`): said only if it couldn't open. True when the
    /// screen changed.
    pub(crate) fn poll_landing(&mut self) -> bool {
        let Some(rx) = &self.landing else {
            return false;
        };
        let Some(r) = try_reply(rx, "the request was lost") else {
            return false;
        };
        self.landing = None;
        let entered = self.landing_entered.take();
        match r {
            Err(e) => {
                // (The overlord is what failed: no "ask the overlord".)
                let mut n = crate::notice::plain("open the overlord", &e, None);
                n.report.can_ask = false;
                self.notify(n);
                true
            }
            // (Not the setup dialog instead: nothing was entered.)
            Ok(v) if v["overlord"] == "shown" => match entered {
                Some(id) => {
                    self.entered(id.as_deref());
                    true
                }
                None => false,
            },
            Ok(_) => false,
        }
    }

    pub(crate) fn draw_setup(&self, f: &mut Frame, s: &Setup) {
        let area = newform::centered(f.area(), 78, 26);
        f.render_widget(Clear, area);
        let rows = s.rows();
        let choice = s.choice();
        let or_default = |v: &str| {
            if v.is_empty() {
                "agent default".to_string()
            } else {
                v.to_string()
            }
        };
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!(
                    "  The overlord is how you run rlord: one session you talk to ({}).",
                    tmux::key_label(&self.config.tmux.overlord)
                ),
                Style::default().fg(theme::text()),
            )),
            Line::from(Span::styled(
                "  It finds, jumps, organizes and launches; anything heavy it hands to",
                Style::default().fg(theme::text()),
            )),
            Line::from(Span::styled(
                "  subagents and new sessions.",
                Style::default().fg(theme::text()),
            )),
            Line::from(""),
        ];
        // Where each row's lines start, for the mouse.
        let mut starts = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let focused = s.row == i;
            let (name, value, extra, why): (&str, String, String, String) = match row {
                SetupRow::Agent => (
                    "Agent",
                    choice.label.clone(),
                    String::new(),
                    if s.none_installed {
                        "Not installed (no agent is): `rlord agents` says how to get one."
                            .into()
                    } else if s.agents.len() > 1 {
                        "The coding agent that runs it. Changing it resets model and effort."
                            .into()
                    } else {
                        "The coding agent that runs it (the only one installed that can)."
                            .into()
                    },
                ),
                SetupRow::Model => (
                    "Model",
                    or_default(s.model()),
                    choice
                        .catalog
                        .iter()
                        .find(|(fam, _)| fam == s.model())
                        .map(|(_, id)| format!(" → {id}"))
                        .unwrap_or_default(),
                    "A strong model: it decides what to launch and where.".into(),
                ),
                SetupRow::Effort => (
                    "Effort",
                    or_default(s.effort()),
                    String::new(),
                    "Medium: light work itself, the rest delegated. Lower is quicker, higher deeper."
                        .into(),
                ),
                SetupRow::Remote => (
                    "⇄ Remote",
                    if s.remote == Some(true) { "on" } else { "off" }.to_string(),
                    String::new(),
                    format!(
                        "Reach it from the Claude app or claude.ai; kept running for that.{}",
                        s.remote_why
                            .as_deref()
                            .map(|w| format!(" Note: {w}."))
                            .unwrap_or_default()
                    ),
                ),
            };
            starts.push(lines.len());
            // One choice only: nothing to step through.
            let fixed = *row == SetupRow::Agent && s.agents.len() < 2;
            lines.push(Line::from(vec![
                Span::styled(
                    if focused { "▌ " } else { "  " },
                    Style::default().fg(theme::accent()),
                ),
                Span::styled(format!("{name:<12}"), Style::default().bold()),
                Span::styled(
                    if fixed {
                        format!("  {value}  ")
                    } else {
                        format!("◀ {value} ▶")
                    },
                    if focused {
                        Style::default().bold().fg(theme::accent())
                    } else {
                        Style::default().fg(theme::text())
                    },
                ),
                Span::styled(extra, theme::faint()),
            ]));
            lines.push(Line::from(Span::styled(
                format!("    {why}"),
                theme::muted(),
            )));
            lines.push(Line::from(""));
        }
        if s.remote.is_none() {
            if let Some(why) = &s.remote_why {
                lines.push(Line::from(Span::styled(
                    format!("  ⇄ Remote Control isn't available here: {why}."),
                    theme::faint(),
                )));
                lines.push(Line::from(""));
            }
        } else if !s.choice().remote {
            // The row is gone for this agent: say why, so it isn't missed.
            lines.push(Line::from(Span::styled(
                format!(
                    "  ⇄ Remote Control is a Claude Code feature: none on {}.",
                    s.choice().label
                ),
                theme::faint(),
            )));
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            "  Saved to config.toml under [overlord]; change it there any time.",
            theme::faint(),
        )));
        lines.push(Line::from(""));
        lines.push(keys_line(&[
            ("enter", "launch", Cap::Context),
            ("tab", "row", Cap::Global),
            ("←/→", "change", Cap::Global),
            ("esc", "later", Cap::Global),
        ]));
        if let Some(e) = &s.error {
            lines.push(Line::from(Span::styled(
                format!("  {e}"),
                Style::default().fg(theme::red()),
            )));
        }
        self.modal_hits(f.area(), area, &lines);
        // Each row (its line and the one under it): a click selects it;
        // again changes it.
        for (i, at) in starts.iter().enumerate() {
            for l in 0..2 {
                self.hits
                    .row(area, area.y + 1 + *at as u16 + l, mouse::Hit::Pick(i));
            }
        }
        f.render_widget(
            Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                theme::modal("◆ Start your overlord")
                    .border_style(Style::default().fg(theme::overlord())),
            ),
            area,
        );
    }

    pub(crate) fn draw_upgrade(&self, f: &mut Frame, u: &Upgrade) {
        let area = newform::centered(f.area(), 70, 10);
        f.render_widget(Clear, area);
        let action = match &u.suggest {
            Some(m) => format!("switch to `{m}` and restart (conversation resumes)"),
            None => "restart it (after updating the CLI)".to_string(),
        };
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Your overlord could be on a better model:",
                Style::default().bold(),
            )),
            Line::from(format!("  {}", u.note)),
            Line::from(""),
            keys_line(&[("enter", &action, Cap::Context)]),
            keys_line(&[("esc", "keep it", Cap::Global)]),
        ];
        if let Some(e) = &u.error {
            lines.push(Line::from(Span::styled(
                format!("  {e}"),
                Style::default().fg(theme::red()),
            )));
        }
        self.modal_hits(f.area(), area, &lines);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(theme::modal("◆ Overlord model")),
            area,
        );
    }
}

impl App {
    pub(crate) fn handle_remote_offer(&mut self, k: KeyEvent, mut o: Box<RemoteOffer>) {
        match k.code {
            KeyCode::Esc => {
                let _ = client_call(&paths::socket_path(), "remote.decline_offer", Value::Null);
                self.status_line =
                    "Remote Control off — ask the overlord to turn it on any time".into();
            }
            KeyCode::Enter => match client_call(
                &paths::socket_path(),
                "remote.set",
                // Don't hold the list up waiting for the link: the list
                // shows it (⇄) once connected.
                json!({"overlord": true, "on": true, "wait": false}),
            ) {
                Ok(r) => {
                    self.status_line = format!(
                        "overlord: Remote Control on — {}",
                        r["note"].as_str().unwrap_or("connecting")
                    );
                    self.dirty = true;
                }
                Err(e) => {
                    o.error = Some(format!("{e:#}"));
                    self.mode = Mode::RemoteOffer(o);
                }
            },
            _ => self.mode = Mode::RemoteOffer(o),
        }
    }

    /// Open the limit-switch offer if the overlord row (`overlord.get`)
    /// asks for it and nothing else is open.
    /// Already open: brought up to date, or closed once the offer no
    /// longer applies (switched elsewhere, the limit reset, no target left).
    pub(crate) fn offer_limit_switch(&mut self, o: &Value) {
        let fresh = LimitSwitch::from_overlord(o);
        match (&mut self.mode, fresh) {
            (Mode::Normal, Some(l)) => self.mode = Mode::LimitSwitch(Box::new(l)),
            (Mode::LimitSwitch(_), None) => self.mode = Mode::Normal,
            (Mode::LimitSwitch(l), Some(new)) => l.refresh(new),
            _ => {}
        }
    }

    /// Tell the daemon this limit's offer was answered (`resets_at`).
    fn answer_limit_offer(l: &LimitSwitch) -> anyhow::Result<()> {
        client_call(
            &paths::socket_path(),
            "overlord.answer_limit_offer",
            json!({"resets_at": l.resets_at}),
        )
        .map(drop)
    }

    pub(crate) fn handle_limit_switch(&mut self, k: KeyEvent, mut l: Box<LimitSwitch>) {
        // It opens on a background refresh, maybe mid-typing: keys pressed
        // before the user could have seen it are dropped, and only the
        // deliberate `y` switches (not enter).
        if l.opened.elapsed() < LIMIT_GRACE {
            self.mode = Mode::LimitSwitch(l);
            return;
        }
        // The quit key is never trapped here.
        if self.keys.action(&k) == Some(Action::Quit) {
            self.mode = Mode::ConfirmQuit;
            return;
        }
        match k.code {
            // Always closes; an answer that didn't reach the daemon is
            // said in the status line (it may ask again).
            KeyCode::Esc => {
                self.status_line = match Self::answer_limit_offer(&l) {
                    Ok(()) => format!(
                        "overlord stays on {} (out of usage until {})",
                        l.from, l.until
                    ),
                    Err(e) => format!("error: {e:#}"),
                };
            }
            KeyCode::Tab | KeyCode::Right | KeyCode::Down | KeyCode::Char('j') => {
                l.pick = (l.pick + 1) % l.to.len();
                self.mode = Mode::LimitSwitch(l);
            }
            KeyCode::BackTab | KeyCode::Left | KeyCode::Up | KeyCode::Char('k') => {
                l.pick = (l.pick + l.to.len() - 1) % l.to.len();
                self.mode = Mode::LimitSwitch(l);
            }
            KeyCode::Char('y') => {
                let agent = l.to[l.pick].0.clone();
                match self.try_switch_overlord(&agent) {
                    // Answered: this limit isn't offered again. (Only once
                    // switched: a failed switch keeps the offer.)
                    Ok(()) => {
                        let _ = Self::answer_limit_offer(&l);
                    }
                    Err(e) => {
                        l.error = Some(format!("{e:#}"));
                        self.mode = Mode::LimitSwitch(l);
                    }
                }
            }
            _ => self.mode = Mode::LimitSwitch(l),
        }
    }

    pub(crate) fn draw_limit_switch(&self, f: &mut Frame, l: &LimitSwitch) {
        // The error wraps inside the 72-wide box (70 columns in its border).
        let err_rows = l.error.as_ref().map_or(0, |e| {
            use unicode_width::UnicodeWidthStr;
            (e.width() + 2).div_ceil(70)
        });
        let h = 10 + l.to.len() as u16 + u16::try_from(err_rows).unwrap_or(u16::MAX);
        let area = newform::centered(f.area(), 72, h);
        f.render_widget(Clear, area);
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                format!(
                    "  Your {} overlord is out of usage until {}.",
                    l.from, l.until
                ),
                Style::default().bold(),
            )),
            Line::from(Span::styled(
                "  Switch the active overlord to another agent? The old one keeps its",
                theme::muted(),
            )),
            Line::from(Span::styled(
                "  conversation: switch back any time (:overlord <agent>).",
                theme::muted(),
            )),
            Line::from(""),
        ];
        for (i, (_, label, exists)) in l.to.iter().enumerate() {
            let mark = if i == l.pick { "▸" } else { " " };
            let note = if *exists {
                ""
            } else {
                "  (set up on first switch)"
            };
            let style = if i == l.pick {
                Style::default().bold()
            } else {
                Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(format!("  {mark} {label}"), style),
                Span::styled(note.to_string(), theme::faint()),
            ]));
        }
        lines.push(Line::from(""));
        let mut keys = vec![("y", "switch", Cap::Context)];
        if l.to.len() > 1 {
            keys.push(("tab", "next agent", Cap::Context));
        }
        lines.push(keys_line(&keys));
        lines.push(keys_line(&[(
            "esc",
            "not now (won't ask again for this limit)",
            Cap::Global,
        )]));
        if let Some(e) = &l.error {
            lines.push(Line::from(Span::styled(
                format!("  {e}"),
                Style::default().fg(theme::red()),
            )));
        }
        self.modal_hits(f.area(), area, &lines);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(theme::modal("Overlord out of usage")),
            area,
        );
    }

    pub(crate) fn draw_remote_offer(&self, f: &mut Frame, o: &RemoteOffer) {
        let area = newform::centered(f.area(), 72, 12);
        f.render_widget(Clear, area);
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Reach your overlord from your phone?",
                Style::default().bold(),
            )),
            Line::from(Span::styled(
                "  Remote Control lets you talk to it from the Claude app (Code tab) or",
                theme::muted(),
            )),
            Line::from(Span::styled(
                "  claude.ai while it keeps running here. Any session can have it too:",
                theme::muted(),
            )),
            Line::from(Span::styled(
                "  ask the overlord (\"turn on remote control for <session>\").",
                theme::muted(),
            )),
        ];
        if let Some(n) = &o.note {
            lines.push(Line::from(Span::styled(
                format!("  Note: {n}."),
                theme::faint(),
            )));
        }
        lines.push(Line::from(""));
        lines.push(keys_line(&[("enter", "turn it on", Cap::Context)]));
        lines.push(keys_line(&[(
            "esc",
            "no thanks (won't ask again)",
            Cap::Global,
        )]));
        if let Some(e) = &o.error {
            lines.push(Line::from(Span::styled(
                format!("  {e}"),
                Style::default().fg(theme::red()),
            )));
        }
        self.modal_hits(f.area(), area, &lines);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(theme::modal("⇄ Remote Control")),
            area,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Option-O and the startup paths open the overlay off the UI thread
    /// too (the daemon may start the overlord first), as a toggle.
    #[test]
    fn showing_the_overlord_never_waits() {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.show_overlord();
        assert_eq!(app.rpc.spawned_methods(), ["ui.overlord"]);
        assert!(app.rpc.spawned[0].1.get("show").is_none(), "a toggle");
        assert!(app.rpc.calls.is_empty(), "{:?}", app.rpc.calls);
        app.rpc.spawned[0]
            .2
            .send(Err("no terminal".into()))
            .unwrap();
        assert!(app.poll_landing());
        assert!(app.status_line.contains("no terminal"));
    }

    /// A list with the overlord's row selected and a search typed.
    fn overlord_selected(in_tmux: bool) -> App {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.sessions = vec![json!({"id": "o", "name": "overlord", "role": "overlord",
                                   "status": "idle", "agent": "claude", "tags": [],
                                   "archived_at": null})];
        app.overlord_rows = 1;
        app.all = app.sessions.clone();
        app.table.select(Some(0));
        app.filter = "over".into();
        app.in_rlord_tmux = in_tmux;
        app
    }

    /// Inside rlord's tmux, Enter on the overlord's row opens its overlay,
    /// forced open (never the toggle) and with no request to show, off the
    /// UI thread; the search goes once it opened.
    #[test]
    fn enter_on_the_overlords_row_opens_its_overlay() {
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let mut app = overlord_selected(true);
        app.handle_key(enter, &mut handler_term()).unwrap();
        assert_eq!(app.rpc.spawned_methods(), ["ui.overlord"]);
        let p = &app.rpc.spawned[0].1;
        assert_eq!(p["show"], json!(true), "{p}");
        assert!(p.get("landing").is_none(), "{p}");
        assert!(
            app.rpc.calls.is_empty(),
            "not full screen: {:?}",
            app.rpc.calls
        );
        assert_eq!(app.filter, "over", "kept until it opened");
        app.rpc.spawned[0]
            .2
            .send(Ok(json!({"overlord": "shown"})))
            .unwrap();
        assert!(app.poll_landing());
        assert_eq!(app.filter, "");
        // No overlord yet: the daemon gives the setup dialog instead, and
        // the search stays.
        let mut app = overlord_selected(true);
        app.handle_key(enter, &mut handler_term()).unwrap();
        app.rpc.spawned[0]
            .2
            .send(Ok(json!({"setup": true})))
            .unwrap();
        app.poll_landing();
        assert_eq!(app.filter, "over");
        // Outside tmux there is no popup: full screen, as before.
        let mut app = overlord_selected(false);
        app.handle_key(enter, &mut handler_term()).unwrap();
        assert!(app.rpc.spawned.is_empty());
        assert_eq!(app.rpc.calls[0].0, "overlord.ensure");
    }

    /// The limit offer opens only when the daemon says to ask, and lists
    /// where to go.
    #[test]
    fn the_limit_offer_reads_the_overlord_row() {
        let mut o = json!({
            "agent": "claude",
            "limit": {"until": "3:00pm", "resets_at": 42, "offer": true,
                "switch_to": [{"agent": "codex", "label": "Codex", "exists": true}]},
        });
        let l = LimitSwitch::from_overlord(&o).unwrap();
        assert_eq!(l.from, "Claude Code");
        assert_eq!((l.until.as_str(), l.resets_at), ("3:00pm", 42));
        assert_eq!(l.to, [("codex".into(), "Codex".into(), true)]);
        o["limit"]["offer"] = json!(false);
        assert!(LimitSwitch::from_overlord(&o).is_none());
        assert!(LimitSwitch::from_overlord(&json!({"agent": "claude"})).is_none());
    }

    fn status(agents: Value, remote: bool) -> Value {
        json!({"exists": false, "default_agent": "claude", "default_model": "opus",
               "default_effort": "medium", "agents": agents,
               "remote": {"available": remote}})
    }

    fn claude() -> Value {
        json!({"name": "claude", "label": "Claude Code", "model": "opus", "effort": "medium",
               "models": ["opus", "sonnet", "haiku"],
               "efforts": ["low", "medium", "high", "max"], "remote_control": true})
    }

    #[test]
    fn setup_defaults_and_rows() {
        // One agent: Opus at medium effort, Remote Control on; the first row
        // with a choice is the model.
        let s = Setup::from_status(&status(json!([claude()]), true));
        assert_eq!(
            (s.choice().name.as_str(), s.model(), s.effort()),
            ("claude", "opus", "medium")
        );
        assert_eq!(
            s.rows(),
            [
                SetupRow::Agent,
                SetupRow::Model,
                SetupRow::Effort,
                SetupRow::Remote
            ]
        );
        assert_eq!(s.rows()[s.row], SetupRow::Model);
        assert_eq!(s.remote, Some(true));
        // Remote Control not available here: no row for it.
        let s = Setup::from_status(&status(json!([claude()]), false));
        assert_eq!(
            s.rows(),
            [SetupRow::Agent, SetupRow::Model, SetupRow::Effort]
        );
    }

    fn codex_choice() -> Value {
        json!({"name": "codex", "label": "Codex", "model": "gpt-a",
            "effort": "medium", "models": ["gpt-a", "gpt-b", ""],
            "efforts": ["low", "medium", "xhigh"],
            "efforts_by_model": {"gpt-a": ["low", "medium", "xhigh"],
                                 "gpt-b": ["low", "high"], "": ["low", "medium", "high"]}})
    }

    /// Codex: the effort row follows the model (its catalog's levels),
    /// keeping the chosen effort where offered.
    #[test]
    fn setup_efforts_follow_the_codex_model() {
        let mut s = Setup::from_status(&status(json!([codex_choice()]), false));
        assert_eq!((s.model(), s.effort()), ("gpt-a", "medium"));
        s.row = 1; // Model
        s.step(true);
        assert_eq!(s.model(), "gpt-b");
        assert_eq!(s.efforts(), ["low", "high"]);
        assert_eq!(s.effort(), "low");
        s.step(true);
        // "low" is offered here too: kept.
        assert_eq!((s.model(), s.effort()), ("", "low"));
        // Lists are never replaced: back on gpt-a its own list again.
        s.step(true);
        assert_eq!(s.model(), "gpt-a");
        assert_eq!(s.efforts(), ["low", "medium", "xhigh"]);
        // Agent row: to Claude and back resets Codex to its default.
        let mut s = Setup::from_status(&status(json!([claude(), codex_choice()]), false));
        s.row = 0;
        s.step(true);
        assert_eq!(
            (s.choice().name.as_str(), s.model(), s.effort()),
            ("codex", "gpt-a", "medium")
        );
        s.row = 1;
        s.step(true);
        s.row = 0;
        s.step(true);
        s.step(true);
        assert_eq!((s.model(), s.effort()), ("gpt-a", "medium"));
        assert_eq!(s.efforts(), ["low", "medium", "xhigh"]);
    }

    #[test]
    fn setup_with_no_agent_installed_offers_the_default_as_missing() {
        // A fresh machine: the configured agent is offered, flagged as not
        // installed, without the "couldn't run claude" Remote Control note.
        let mut st = status(json!([]), false);
        st["remote"]["reason"] = json!("couldn't run claude: No such file or directory");
        let s = Setup::from_status(&st);
        assert!(s.none_installed);
        assert_eq!(s.choice().name, "claude");
        assert_eq!(s.remote_why, None);
        let s = Setup::from_status(&status(json!([claude()]), false));
        assert!(!s.none_installed);
    }

    #[test]
    fn setup_rows_are_pickable_and_an_agent_change_resets_them() {
        let codex = json!({"name": "codex", "label": "Codex", "model": "", "effort": "medium",
                           "models": ["gpt-x"], "efforts": ["low", "medium", "high"],
                           "remote_control": false});
        let opencode = json!({"name": "opencode", "label": "OpenCode", "model": "",
                              "effort": "", "models": [], "efforts": [],
                              "remote_control": false});
        let mut s = Setup::from_status(&status(json!([claude(), codex, opencode]), true));
        // Several agents: the agent row comes first.
        assert_eq!(s.rows()[s.row], SetupRow::Agent);
        // Model and effort are pickable.
        s.row = 1;
        s.step(true);
        assert_eq!(s.model(), "sonnet");
        s.row = 2;
        s.step(true);
        assert_eq!(s.effort(), "high");
        s.step(false);
        s.step(false);
        assert_eq!(s.effort(), "low");
        // Remote Control toggles.
        s.row = 3;
        s.step(true);
        assert_eq!(s.remote, Some(false));
        // Another agent: its own default model and effort; Codex has no
        // Remote Control row.
        s.row = 0;
        s.step(true);
        assert_eq!(
            (s.choice().name.as_str(), s.model(), s.effort()),
            ("codex", "", "medium")
        );
        assert_eq!(
            s.rows(),
            [SetupRow::Agent, SetupRow::Model, SetupRow::Effort]
        );
        // OpenCode: its default model, and no effort row at all.
        s.step(true);
        assert_eq!(
            (s.choice().name.as_str(), s.model(), s.effort()),
            ("opencode", "", "")
        );
        assert_eq!(s.rows(), [SetupRow::Agent, SetupRow::Model]);
        // Back to Claude: its defaults again, not what was picked before.
        s.step(true);
        assert_eq!((s.model(), s.effort()), ("opus", "medium"));
    }

    #[test]
    fn setup_draws_one_overlord() {
        use ratatui::backend::TestBackend;
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let app = App::new(rx, Config::default(), keys);
        let s = Setup::from_status(&status(json!([claude()]), true));
        let mut term = ratatui::Terminal::new(TestBackend::new(100, 34)).unwrap();
        term.draw(|f| app.draw_setup(f, &s)).unwrap();
        let buf = term.backend().buffer();
        let out: String = (0..34)
            .map(|y| {
                (0..100)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        for want in [
            "Agent",
            "Claude Code",
            "Model",
            "◀ opus ▶",
            "Effort",
            "◀ medium ▶",
            "Remote",
        ] {
            assert!(out.contains(want), "{want:?} missing:\n{out}");
        }
        assert!(!out.to_lowercase().contains("mastermind"), "{out}");
    }
}
