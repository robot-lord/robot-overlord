//! The code-folder form: where the user keeps repos (`[session] code_dir`).
//! The repo finder scans it and new repos go there.
//!
//! Describe, then hand off: an optional description for the overlord, and
//! the folder and what the finder scans as hints with rlord's suggestion
//! filled in. Every send goes to the overlord (`overlord.setup_request`),
//! description or not, and lands the user in it; the overlord checks the
//! folder, asks there if something is unclear, and saves it itself
//! (`set_code_folder`). No form comes back. Nothing is saved without the
//! overlord (the user's call, 2026-12-09): with none set up, the form says
//! so.
//!
//! Opened on first run (after the overlord's own dialog) and by `:setup`.
//! On first run, ctrl-d records the skip by plain code (`setup.apply
//! {skip: true}`): the user declining, not a save.
//!
//! While `[limits] auto_resume` is unset it also offers that as an
//! optional hint (the Auto-resume row, default "ask me later": left unset,
//! and the list asks at the first limit). On or off picked there is saved
//! by plain code (`limits.auto_resume`) as the form is sent: the user's
//! own pick of a yes/no setting, with nothing for the overlord to check.

use super::*;
use ratatui::widgets::Clear;
use rlord_core::config::{contract_tilde, expand_tilde};

/// What the repo finder scans, as the form will save it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Roots {
    /// Only the code folder (`repo_roots` removed).
    Follow,
    /// The user's configured roots, as they are.
    Keep(Vec<String>),
}

/// A suggested folder: its path (with `~`) and what it rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    path: String,
    projects: usize,
    of: usize,
    from_roots: bool,
    prompts: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Describe,
    Folder,
    Roots,
    AutoResume,
    Save,
}

pub(crate) struct SetupForm {
    /// The describe field. None: no overlord exists, the row is hidden.
    describe: Option<String>,
    /// The folder, shown with `~`.
    code_dir: String,
    /// The user edited or picked it.
    code_dir_chosen: bool,
    /// The suggestion, then alternatives.
    choices: Vec<Choice>,
    /// (source, projects) behind the suggestion.
    sources: Vec<(String, usize)>,
    roots: Roots,
    /// `repo_roots` as configured.
    configured: Vec<String>,
    /// The Roots row is shown: explicit roots other than the code folder.
    roots_row: bool,
    /// Opened by the first run: Esc is remembered (`setup.apply skip`).
    pub(crate) auto: bool,
    /// Open the overlord's overlay when this closes (first run).
    pub(crate) then_overlord: bool,
    row: usize,
    error: Option<String>,
    /// rlord's suggestion is still being worked out (off the UI thread;
    /// `fill` lands it).
    pub(crate) loading: bool,
    /// The user moved or typed since it opened: a late suggestion keeps
    /// their place.
    touched: bool,
    /// The roots edit is rlord's default (`roots_default`), not a pick.
    roots_from_default: bool,
    /// The code folder as configured now (with `~`; "" when unset): shown
    /// as the current setting, not as the user's pick.
    current: String,
    /// `$HOME` as given and resolved: only folders under it are looked at
    /// from this (UI) thread.
    homes: Vec<std::path::PathBuf>,
    /// Which folders macOS would ask about (built once).
    guard: rlord_core::privacy::Guard,
    /// The line under the folder (`folder_hint`), worked out once per
    /// edit, not per frame (it may look at the disk).
    hint: String,
    /// `[limits] auto_resume` isn't chosen yet: the Auto-resume row asks.
    auto_resume_row: bool,
    /// The user's pick on that row (None: the default, "ask me later").
    pub(crate) auto_resume: Option<bool>,
}

/// A setup request on its way to the overlord: its result, and the form
/// it came from (`App::poll_setup_send`).
pub(crate) type SetupSend = (mpsc::Receiver<Result<Value, String>>, Box<SetupForm>);

impl SetupForm {
    /// The form for a `setup.suggest` answer. `overlord`: one exists (the
    /// describe row is shown).
    pub(crate) fn from_suggest(sugg: &Value, overlord: bool, auto: bool) -> SetupForm {
        let choice = |c: &Value| Choice {
            path: contract_tilde(c["path"].as_str().unwrap_or("")),
            projects: c["projects"].as_u64().unwrap_or(0) as usize,
            of: c["of"].as_u64().unwrap_or(0) as usize,
            from_roots: c["from"] == "repo_roots",
            prompts: c["prompts"] == true,
        };
        let choices: Vec<Choice> = std::iter::once(&sugg["suggestion"])
            .filter(|s| s.is_object())
            .chain(sugg["alternatives"].as_array().into_iter().flatten())
            .map(choice)
            .filter(|c| !c.path.is_empty())
            .collect();
        let sources = rlord_core::code_dir::sources_of(&sugg["sources"]);
        let configured: Vec<String> = sugg["roots"]["configured"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let current = sugg["code_dir"].as_str().unwrap_or("");
        // (`code_dir_chosen` is only the user's own change in this form.)
        let (code_dir, chosen) = if current.is_empty() {
            (
                choices.first().map(|c| c.path.clone()).unwrap_or_default(),
                false,
            )
        } else {
            (contract_tilde(current), false)
        };
        // What saving rlord's suggestion does with the roots is the
        // daemon's call (`roots_default`), used as given.
        let roots_from_default = !configured.is_empty() && sugg["roots_default"] == "follow";
        let roots = if configured.is_empty() || sugg["roots_default"] == "follow" {
            Roots::Follow
        } else {
            Roots::Keep(configured.clone())
        };
        let mut f = SetupForm {
            describe: overlord.then(String::new),
            code_dir,
            code_dir_chosen: chosen,
            choices,
            sources,
            roots,
            configured,
            roots_row: false,
            auto,
            then_overlord: false,
            row: 0,
            error: None,
            loading: false,
            touched: false,
            roots_from_default,
            current: if current.is_empty() {
                String::new()
            } else {
                contract_tilde(current)
            },
            homes: rlord_core::privacy::home_paths(),
            guard: rlord_core::privacy::Guard::new(),
            hint: String::new(),
            auto_resume_row: false,
            auto_resume: None,
        };
        f.roots_row = f.roots_differ();
        // With a folder filled in, Enter sends it; with none, type one.
        let start = if f.code_dir.is_empty() {
            Row::Folder
        } else {
            Row::Save
        };
        f.row = f.rows().iter().position(|r| *r == start).unwrap_or(0);
        f.refresh_hint();
        f
    }

    /// Work out the line under the folder again (after an edit).
    pub(crate) fn refresh_hint(&mut self) {
        self.hint = folder_hint(self);
    }

    /// A form waiting on rlord's suggestion ("finding…").
    /// `status` (`setup.status`, cheap) gives the current code folder and
    /// roots, so saving before the suggestion lands can't drop roots the
    /// form hasn't seen.
    pub(crate) fn loading(overlord: bool, auto: bool, status: &Value) -> SetupForm {
        let known = json!({
            "code_dir": status["code_dir"],
            "roots": {"configured": status["repo_roots"]},
            "roots_default": status["roots_default"],
        });
        let mut f = SetupForm::from_suggest(&known, overlord, auto);
        // (A key present and null: not chosen yet.)
        f.auto_resume_row = status.get("auto_resume").is_some_and(Value::is_null);
        f.loading = true;
        f.refresh_hint();
        f
    }

    /// The suggestion arrived (Null: none could be made). What the user
    /// already typed or picked stays.
    pub(crate) fn fill(&mut self, sugg: &Value) {
        // Only the suggestion's own fields: the choices, what they rest
        // on, and the folder when none is shown yet. What is configured
        // (and the roots edit) came from `setup.status` and stays, so a
        // failed suggestion can't turn Save into dropping `repo_roots`.
        let new = SetupForm::from_suggest(sugg, false, self.auto);
        self.choices = new.choices;
        self.sources = new.sources;
        let at = self.current();
        if self.code_dir.trim().is_empty() && !self.code_dir_chosen {
            self.code_dir = new.code_dir;
        }
        self.loading = false;
        self.roots_row = self.roots_row || self.roots_differ();
        self.row = if self.touched {
            self.rows().iter().position(|r| *r == at).unwrap_or(0)
        } else {
            // As a fresh form starts: on Save with a folder, else on it.
            let start = if self.code_dir.is_empty() {
                Row::Folder
            } else {
                Row::Save
            };
            self.rows().iter().position(|r| *r == start).unwrap_or(0)
        };
        self.refresh_hint();
    }

    /// The configured roots are explicit and aren't just the code folder.
    fn roots_differ(&self) -> bool {
        rlord_core::config::roots_beyond_code_dir(&self.configured, &self.code_dir)
    }

    fn rows(&self) -> Vec<Row> {
        let mut v = Vec::new();
        if self.describe.is_some() {
            v.push(Row::Describe);
        }
        v.push(Row::Folder);
        if self.roots_row {
            v.push(Row::Roots);
        }
        if self.auto_resume_row {
            v.push(Row::AutoResume);
        }
        v.push(Row::Save);
        v
    }

    fn current(&self) -> Row {
        self.rows()[self.row.min(self.rows().len() - 1)]
    }

    /// ← / → on the folder row: the next or previous suggestion.
    fn cycle(&mut self, forward: bool) {
        let n = self.choices.len();
        if n == 0 {
            return;
        }
        let at = self.choices.iter().position(|c| c.path == self.code_dir);
        let to = match (at, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        self.code_dir = self.choices[to].path.clone();
        self.code_dir_chosen = true;
        self.refresh_hint();
        if !self.roots_row {
            self.roots_row = self.roots_differ();
        }
    }

    /// ← / → on the roots row: the code folder or the configured roots.
    /// The roots row's choices, in order: only the code folder, the
    /// configured roots (if any).
    fn roots_options(&self) -> Vec<Roots> {
        let mut v = vec![Roots::Follow];
        if !self.configured.is_empty() {
            v.push(Roots::Keep(self.configured.clone()));
        }
        v
    }

    fn toggle_roots(&mut self) {
        let o = self.roots_options();
        let next = o
            .iter()
            .position(|r| *r == self.roots)
            .map_or(0, |i| (i + 1) % o.len());
        self.roots = o[next].clone();
        self.roots_from_default = false;
    }

    /// The suggestion the folder field shows, if it is one.
    fn shown_choice(&self) -> Option<&Choice> {
        self.choices.iter().find(|c| c.path == self.code_dir)
    }

    /// ←/→/space on the Auto-resume row: ask me later (the default), on,
    /// off, and round again.
    fn toggle_auto_resume(&mut self) {
        self.auto_resume = match self.auto_resume {
            None => Some(true),
            Some(true) => Some(false),
            Some(false) => None,
        };
    }

    /// What the Auto-resume row picked, if it is shown and not left at
    /// "ask me later".
    pub(crate) fn auto_resume_pick(&self) -> Option<bool> {
        self.auto_resume.filter(|_| self.auto_resume_row)
    }

    /// The `overlord.setup_request` params, or why it can't be sent.
    pub(crate) fn save_call(&self) -> std::result::Result<Value, String> {
        let dir = self.code_dir.trim();
        if dir.is_empty() && self.loading {
            return Err("still finding a suggestion: type a folder, or wait a moment".into());
        }
        if self.describe.is_none() {
            return Err(
                "no overlord yet: set one up first (rlord asks on start), then send this".into(),
            );
        }
        let source = if dir.is_empty() {
            "not set"
        } else if self.code_dir_chosen {
            "picked by the user"
        } else if dir == self.current {
            "current setting"
        } else {
            "suggested by rlord"
        };
        let (roots, roots_source) = match &self.roots {
            Roots::Follow if self.roots_from_default => (json!("follow"), "default"),
            Roots::Follow => (json!("follow"), "user"),
            Roots::Keep(r) => (json!(r), "config"),
        };
        Ok(json!({
            "description": self.describe.as_deref().unwrap_or("").trim(),
            "code_dir": if dir.is_empty() { String::new() } else { expand_tilde(dir) },
            "code_dir_source": source,
            "roots": roots,
            "roots_source": roots_source,
        }))
    }

    /// `path` is `$HOME` (as given or resolved).
    fn is_home(&self, path: &str) -> bool {
        rlord_core::privacy::is_home_in(
            std::path::Path::new(path),
            &self.homes,
            self.guard.folds_case(),
        )
    }

    /// Whether this (UI) thread may look at `path` on disk: only under
    /// `$HOME`, and only where no macOS prompt guards. Anything else is
    /// left to the daemon's check.
    fn may_stat(&self, path: &std::path::Path) -> bool {
        self.homes.iter().any(|h| self.guard.is_within(path, h))
            && self.guard.prompts(path).is_none()
    }

    /// A click on row `i`: select it. True when it already was.
    pub(crate) fn click_row(&mut self, i: usize) -> bool {
        if self.row == i {
            return true;
        }
        self.row = i.min(self.rows().len() - 1);
        false
    }

    /// The Send row is focused (a click on it sends).
    pub(crate) fn on_save(&self) -> bool {
        self.current() == Row::Save
    }
}

impl App {
    /// First run: open the code-folder form when setup is needed. True
    /// when it opened.
    pub(crate) fn check_setup(&mut self) -> bool {
        // Put off with Esc: not again until the next start.
        if self.setup_put_off {
            return false;
        }
        // (A cheap look-up; the suggestion is worked out only if needed,
        // and off this thread.)
        match self.call("setup.status", Value::Null) {
            Some(st) => st["needed"] == true && self.open_setup_with(&st, true),
            None => false,
        }
    }

    /// The startup sequence (the overlord's dialogs, a pending command)
    /// is over once nothing is open: then the code folder, once. Never
    /// mid-session. Called on each pass of the event loop.
    pub(crate) fn continue_startup(&mut self) {
        if !self.startup_chain || !matches!(self.mode, Mode::Normal) {
            return;
        }
        self.startup_chain = false;
        let opened = self.check_setup();
        // Setup is behind the user (answered, or a code folder set): the
        // import offer, if anything is found. Otherwise after the form.
        if !opened && !self.setup_put_off {
            self.start_import_offer();
        }
        if std::mem::take(&mut self.overlay_after_startup) {
            match &mut self.mode {
                Mode::Setup(f) if opened => f.then_overlord = true,
                _ => self.show_overlord_after_offer(),
            }
        }
    }

    /// Open the code-folder form now, showing "finding…" while rlord's
    /// suggestion is worked out on another thread (it reads the agents'
    /// files). True when it opened.
    pub(crate) fn open_setup(&mut self, auto: bool) -> bool {
        match self.call("setup.status", Value::Null) {
            Some(st) => self.open_setup_with(&st, auto),
            None => false,
        }
    }

    /// `open_setup`, with `setup.status` in hand.
    fn open_setup_with(&mut self, status: &Value, auto: bool) -> bool {
        let Some(o) = self.call("overlord.get", Value::Null) else {
            return false;
        };
        self.drop_stale_suggestion(status);
        self.mode = Mode::Setup(Box::new(SetupForm::loading(!o.is_null(), auto, status)));
        self.load_suggestion();
        true
    }

    /// The kept suggestion was made for another config (the code folder or
    /// `repo_roots` changed since): drop it, so the next open asks again.
    fn drop_stale_suggestion(&mut self, status: &Value) {
        let stale = self.last_suggestion.as_ref().is_some_and(|v| {
            v["code_dir"] != status["code_dir"] || v["roots"]["configured"] != status["repo_roots"]
        });
        if stale {
            self.last_suggestion = None;
        }
    }

    /// Work out rlord's suggestion on another thread (it reads the agents'
    /// files); `poll_setup` fills the open form with it.
    /// Only the first open in a run asks the daemon: the answer is kept for
    /// the run and reused (reopening).
    fn load_suggestion(&mut self) {
        if let Some(v) = self.last_suggestion.clone() {
            if let Mode::Setup(f) = &mut self.mode {
                f.fill(&v);
            }
            return;
        }
        // (Tests never reach a real daemon, nor the agents' files it reads.)
        if cfg!(test) {
            return;
        }
        let launch = std::env::current_dir()
            .ok()
            .and_then(|d| rlord_core::git::main_repo_root(&d.to_string_lossy()));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let v = client_call(
                &paths::socket_path(),
                "setup.suggest",
                json!({"launch_dir": launch}),
            )
            .unwrap_or(Value::Null);
            let _ = tx.send(v);
        });
        self.setup_rx = Some(rx);
    }

    /// The suggestion for an open form, if it has arrived (the event loop
    /// asks on each pass). True when the screen changed.
    pub(crate) fn poll_setup(&mut self) -> bool {
        let Some(rx) = &self.setup_rx else {
            return false;
        };
        let v = match rx.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Value::Null,
        };
        self.setup_rx = None;
        if !v.is_null() {
            self.last_suggestion = Some(v.clone());
        }
        match &mut self.mode {
            Mode::Setup(f) if f.loading => {
                f.fill(&v);
                true
            }
            _ => false,
        }
    }

    /// The setup request's delivery: said once it's done (then the import
    /// offer, as after any close); on failure the form comes back with the
    /// user's text, once nothing else is open. True when the screen
    /// changed.
    pub(crate) fn poll_setup_send(&mut self) -> bool {
        if let Some((rx, _)) = &self.setup_send {
            let Some(r) = try_reply(rx, "the request was lost") else {
                return false;
            };
            let (_, mut f) = self.setup_send.take().expect("checked");
            match r {
                Ok(_) => {
                    self.status_line = "sent to the overlord".into();
                    if !self.setup_put_off {
                        self.start_import_offer();
                    }
                }
                Err(e) => {
                    self.status_line = format!("couldn't reach the overlord: {e}");
                    f.error = Some(format!("not sent: {e}"));
                    self.setup_retry = Some(f);
                }
            }
        }
        if self.setup_retry.is_some() && matches!(self.mode, Mode::Normal) {
            self.mode = Mode::Setup(self.setup_retry.take().expect("checked"));
            return true;
        }
        false
    }

    /// The form closed without sending (put off, skipped, or closed).
    fn close_setup(&mut self, f: &SetupForm) {
        // The import offer comes next (the daemon says whether it
        // applies). Put off with Esc: both wait for the next start.
        if !self.setup_put_off {
            self.start_import_offer();
        }
        if f.then_overlord {
            self.show_overlord_after_offer();
        }
    }

    pub(crate) fn handle_setup_form(&mut self, k: KeyEvent, mut f: Box<SetupForm>) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let row = f.current();
        let n = f.rows().len();
        if ctrl && k.code == KeyCode::Char('s') {
            return self.save_setup_form(f);
        }
        // Don't ask again (first run): recorded, so the form stops
        // opening; with no code folder the finder then lists only repos
        // already used (unless `repo_roots` is set).
        if ctrl && k.code == KeyCode::Char('d') && f.auto {
            let _ = self.call("setup.apply", json!({"skip": true}));
            self.status_line =
                "won't ask again · the finder lists only repos you've used · :setup any time"
                    .into();
            self.close_setup(&f);
            return;
        }
        if !matches!(k.code, KeyCode::Esc | KeyCode::Enter) {
            f.touched = true;
        }
        match k.code {
            // Later: nothing is recorded, so it asks again next start.
            KeyCode::Esc => {
                if f.auto {
                    self.setup_put_off = true;
                    self.status_line =
                        "no code folder yet · asks again next start · :setup any time".into();
                }
                self.close_setup(&f);
                return;
            }
            KeyCode::Tab | KeyCode::Down => f.row = (f.row + 1) % n,
            KeyCode::BackTab | KeyCode::Up => f.row = (f.row + n - 1) % n,
            KeyCode::Enter if row == Row::Describe => {
                if let Some(d) = &mut f.describe {
                    d.push('\n');
                }
            }
            KeyCode::Enter => return self.save_setup_form(f),
            KeyCode::Left | KeyCode::Right if row == Row::Folder => {
                f.cycle(k.code == KeyCode::Right);
                f.error = None;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if row == Row::Roots => {
                f.toggle_roots();
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if row == Row::AutoResume => {
                f.toggle_auto_resume();
                f.error = None;
            }
            KeyCode::Char('y') if row == Row::AutoResume => {
                f.auto_resume = Some(true);
                f.error = None;
            }
            KeyCode::Char('n') if row == Row::AutoResume => {
                f.auto_resume = Some(false);
                f.error = None;
            }
            KeyCode::Backspace => match row {
                Row::Describe => {
                    if let Some(d) = &mut f.describe {
                        d.pop();
                    }
                }
                Row::Folder => {
                    f.code_dir.pop();
                    f.code_dir_chosen = true;
                    f.error = None;
                    f.refresh_hint();
                }
                _ => {}
            },
            KeyCode::Char(c) if !ctrl => match row {
                Row::Describe => {
                    if let Some(d) = &mut f.describe {
                        d.push(c);
                    }
                }
                Row::Folder => {
                    f.code_dir.push(c);
                    f.code_dir_chosen = true;
                    f.error = None;
                    if !f.roots_row {
                        f.roots_row = f.roots_differ();
                    }
                    f.refresh_hint();
                }
                _ => {}
            },
            _ => {}
        }
        self.mode = Mode::Setup(f);
    }

    fn save_setup_form(&mut self, mut f: Box<SetupForm>) {
        let p = match f.save_call() {
            Ok(p) => p,
            Err(e) => {
                f.error = Some(e);
                f.row = f.rows().iter().position(|r| *r == Row::Folder).unwrap_or(0);
                self.mode = Mode::Setup(f);
                return;
            }
        };
        let exists = self
            .call("overlord.status", Value::Null)
            .is_some_and(|st| st["exists"] == true);
        if !exists {
            f.error = Some(
                "no overlord yet: set one up first (rlord asks on start), then send this".into(),
            );
            self.mode = Mode::Setup(f);
            return;
        }
        // The overlord isn't asked about auto-resume: the user's pick is
        // saved now it is going.
        if let Some(on) = f.auto_resume_pick() {
            if self.call("limits.auto_resume", json!({"on": on})).is_some() {
                self.config.limits.auto_resume = Some(on);
                f.auto_resume_row = false;
            }
        }
        // In the background: a stopped overlord can take a while.
        // The form is kept until it's delivered (`poll_setup_send`).
        let rx = self.spawn_call("overlord.setup_request", p);
        self.setup_send = Some((rx, f));
        self.status_line = "sending to the overlord…".into();
        self.land_in_overlord();
    }

    pub(crate) fn draw_setup_form(&self, f: &mut Frame, s: &SetupForm) {
        let accent = Style::default().fg(theme::accent());
        let muted = theme::muted();
        let width = f.area().width.min(84).saturating_sub(8).max(10) as usize;
        // Under the title: where the form goes.
        let mut lines: Vec<Line> = vec![
            Line::from(Span::styled(
                "  Sends this to the overlord, which checks the folder",
                muted,
            )),
            Line::from(Span::styled("  and updates your settings.", muted)),
            Line::from(""),
        ];
        let rows = s.rows();
        let mut starts = Vec::new();
        // (`optional`: a faint marker after the name, in its column.)
        let label = |focused: bool, name: &str, optional: bool| {
            let style = if focused {
                Style::default().fg(theme::yellow()).bold()
            } else {
                Style::default().bold()
            };
            let mut v = vec![Span::styled(if focused { "▌ " } else { "  " }, accent)];
            if optional {
                let pad = 19usize.saturating_sub(name.chars().count() + " optional".len());
                v.push(Span::styled(name.to_string(), style));
                v.push(Span::styled(
                    format!(" optional{:pad$}", ""),
                    theme::faint(),
                ));
            } else {
                v.push(Span::styled(format!("{name:<19}"), style));
            }
            v
        };
        for (i, row) in rows.iter().enumerate() {
            let focused = s.row == i;
            starts.push(lines.len());
            match row {
                Row::Describe => {
                    let d = s.describe.as_deref().unwrap_or("");
                    let mut spans = label(focused, "Describe", true);
                    let mut body: Vec<String> = d
                        .lines()
                        .flat_map(|l| {
                            let chars: Vec<char> = l.chars().collect();
                            if chars.is_empty() {
                                return vec![String::new()];
                            }
                            chars
                                .chunks(width.saturating_sub(21).max(10))
                                .map(|c| c.iter().collect())
                                .collect::<Vec<String>>()
                        })
                        .collect();
                    if d.ends_with('\n') {
                        body.push(String::new());
                    }
                    if body.is_empty() {
                        spans.push(Span::styled(
                            if focused { "▏" } else { "" }.to_string(),
                            accent,
                        ));
                        spans.push(Span::styled(
                            "e.g. \"work in ~/ko, personal in ~/proj\"",
                            theme::faint(),
                        ));
                        lines.push(Line::from(spans));
                    } else {
                        let last = body.len() - 1;
                        for (j, b) in body.into_iter().enumerate() {
                            let mut sp = if j == 0 {
                                spans.clone()
                            } else {
                                vec![Span::raw(" ".repeat(21))]
                            };
                            let cursor = if focused && j == last { "▏" } else { "" };
                            sp.push(Span::raw(format!("{b}{cursor}")));
                            lines.push(Line::from(sp));
                        }
                    }
                }
                Row::Folder => {
                    let mut spans = label(focused, "Code folder", false);
                    let style = Style::default().fg(theme::text());
                    let shown = if focused && s.choices.len() > 1 {
                        format!("◀ {}▏ ▶", s.code_dir)
                    } else if focused {
                        format!("{}▏", s.code_dir)
                    } else {
                        s.code_dir.clone()
                    };
                    spans.push(Span::styled(shown, style));
                    lines.push(Line::from(spans));
                    let hint = s.hint.clone();
                    // (A long hint starts further left, to fit.)
                    let indent = if hint.chars().count() + 21 > width {
                        4
                    } else {
                        21
                    };
                    lines.push(Line::from(Span::styled(
                        format!("{:indent$}{hint}", ""),
                        muted,
                    )));
                }
                Row::Roots => {
                    let mut spans = label(focused, "Repo finder scans", false);
                    let (value, was) = match &s.roots {
                        Roots::Follow => (
                            "the code folder".to_string(),
                            (!s.configured.is_empty())
                                .then(|| format!("  (was {})", s.configured.join(", "))),
                        ),
                        Roots::Keep(r) => (
                            format!("the code folder and {} (as configured)", r.join(", ")),
                            None,
                        ),
                    };
                    let style = Style::default().fg(theme::text());
                    spans.push(Span::styled(
                        if focused {
                            format!("◀ {value} ▶")
                        } else {
                            value
                        },
                        style,
                    ));
                    if let Some(w) = was {
                        spans.push(Span::styled(w, theme::faint()));
                    }
                    lines.push(Line::from(spans));
                }
                Row::AutoResume => {
                    let mut spans = label(focused, "Auto-resume", false);
                    let value = match s.auto_resume {
                        None => "ask me later (when a session first hits a limit)",
                        Some(true) => "on: limited sessions carry on when the limit resets",
                        Some(false) => "off: resume one from its menu",
                    };
                    let style = if s.auto_resume.is_none() {
                        theme::faint()
                    } else {
                        Style::default().fg(theme::text())
                    };
                    spans.push(Span::styled(
                        if focused {
                            format!("◀ {value} ▶")
                        } else {
                            value.to_string()
                        },
                        style,
                    ));
                    lines.push(Line::from(spans));
                    lines.push(Line::from(Span::styled(
                        format!(
                            "{:21}(optional) after a usage limit, not the overlord's · [limits] auto_resume",
                            ""
                        ),
                        muted,
                    )));
                }
                Row::Save => {
                    lines.push(Line::from(""));
                    starts.pop();
                    starts.push(lines.len());
                    let text = "[ Send to the overlord ]";
                    lines.push(Line::from(vec![
                        Span::styled(if focused { "▌ " } else { "  " }, accent),
                        Span::styled(
                            text,
                            if focused {
                                accent.bold()
                            } else {
                                Style::default().bold()
                            },
                        ),
                    ]));
                }
            }
            lines.push(Line::from(""));
        }
        lines.push(keys_line(&[
            ("enter", "send", Cap::Context),
            ("tab", "move", Cap::Global),
            ("←/→", "other suggestions", Cap::Global),
            if s.auto {
                ("esc", "ask me next start", Cap::Global)
            } else {
                ("esc", "close", Cap::Global)
            },
        ]));
        if s.auto {
            lines.push(keys_line(&[("ctrl-d", "don't ask again", Cap::Global)]));
            lines.push(Line::from(Span::styled(
                "    then the finder lists only repos you've used, unless repo_roots is set",
                theme::faint(),
            )));
        }
        if let Some(e) = &s.error {
            lines.push(Line::from(Span::styled(
                format!("  {e}"),
                Style::default().fg(theme::red()),
            )));
        }
        // As tall as what it shows.
        let area = newform::centered(f.area(), 84, lines.len() as u16 + 3);
        f.render_widget(Clear, area);
        self.modal_hits(f.area(), area, &lines);
        for (i, at) in starts.iter().enumerate() {
            self.hits
                .row(area, area.y + 1 + *at as u16, mouse::Hit::Pick(i));
        }
        f.render_widget(
            Paragraph::new(lines).block(theme::modal("◆ Where do you keep your code?")),
            area,
        );
    }
}

/// A typed folder as rlord keeps it (`absolute_dir`: `~` expanded, `.`
/// and `..` resolved lexically), before any guard check or stat: so
/// `~/src/../Documents/x` is seen as the guarded folder it is. A relative
/// path stays as typed (and is refused).
fn clean_dir(dir: &str) -> String {
    rlord_core::config::absolute_dir(dir).unwrap_or_else(|_| expand_tilde(dir.trim()))
}

/// The line under the folder: what the suggestion rests on, or what
/// saving will do.
fn folder_hint(s: &SetupForm) -> String {
    let dir = s.code_dir.trim();
    if dir.is_empty() && s.loading {
        return "finding where your projects are…".into();
    }
    if dir.is_empty() {
        return "rlord found no projects yet: type your repos' folder (created if missing)".into();
    }
    if let Some(c) = s.shown_choice() {
        if c.prompts {
            return "macOS will ask permission for this folder once".into();
        }
        let mut h = rlord_core::code_dir::basis(c.projects, c.of, &s.sources);
        if c.from_roots {
            h.push_str(" · in your repo_roots");
        }
        return h;
    }
    let path = clean_dir(dir);
    let p = std::path::Path::new(&path);
    if !p.is_absolute() {
        return "a full path, like ~/code".into();
    }
    if s.is_home(&path) {
        return "your whole home folder: the repo finder scans all of it".into();
    }
    if s.guard.prompts(p).is_some() {
        return "macOS will ask permission for this folder once".into();
    }
    if dir == s.current {
        return "your current code folder".into();
    }
    // (Only under `$HOME` is the disk looked at from here.)
    if !s.may_stat(p) {
        return "not checked here: rlord checks it when you save".into();
    }
    if !p.is_dir() {
        return "will be created".into();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sugg(best: Option<&str>, configured: &[&str]) -> Value {
        json!({
            "code_dir": "",
            "suggestion": best.map(|b| json!({"path": b, "projects": 3, "of": 4, "from": "vote", "prompts": false})),
            "alternatives": [{"path": "/elsewhere/work", "projects": 1, "of": 4, "from": "vote", "prompts": false}],
            "sources": {"claude": 3, "rlord": 1},
            "roots": {"configured": configured, "effective": []},
            // (As the daemon says before setup was done.)
            "roots_default": if configured == ["~"] { "follow" } else { "leave" },
        })
    }

    fn app() -> App {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        App::new(rx, Config::default(), keys)
    }

    #[test]
    fn focus_starts_on_send_with_a_suggestion() {
        let f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &[]), true, true);
        assert_eq!(f.current(), Row::Save);
        assert_eq!(f.rows(), [Row::Describe, Row::Folder, Row::Save]);
        assert_eq!(f.code_dir, "/elsewhere/ko");
        // No suggestion, no overlord: the folder field, no describe row.
        let mut s = sugg(None, &[]);
        s["alternatives"] = json!([]);
        let f = SetupForm::from_suggest(&s, false, true);
        assert_eq!(f.current(), Row::Folder);
        assert_eq!(f.rows(), [Row::Folder, Row::Save]);
        assert!(f.hint.starts_with("rlord found no projects yet"));
        assert!(f.save_call().is_err());
    }

    /// `[limits] auto_resume` unset: an optional hint, "ask me later" by
    /// default, never part of the request (saved by plain code as the
    /// form is sent). Set: the row isn't there.
    #[test]
    fn auto_resume_is_an_optional_hint_while_unset() {
        let status = json!({"code_dir": "/elsewhere/ko", "repo_roots": [],
                            "roots_default": "leave", "auto_resume": null});
        let mut f = SetupForm::loading(false, true, &status);
        assert_eq!(f.rows(), [Row::Folder, Row::AutoResume, Row::Save]);
        // No overlord: nothing is saved or sent without it.
        assert!(f.save_call().unwrap_err().contains("no overlord"));
        f.describe = Some("work in ~/ko".into());
        f.toggle_auto_resume();
        let p = f.save_call().unwrap();
        assert!(p.get("auto_resume").is_none(), "{p}");
        assert_eq!(f.auto_resume_pick(), Some(true));
        f.toggle_auto_resume();
        assert_eq!(f.auto_resume_pick(), Some(false));
        f.toggle_auto_resume();
        assert_eq!(f.auto_resume_pick(), None, "back to ask me later");
        for set in [json!(true), json!(false)] {
            let mut st = status.clone();
            st["auto_resume"] = set;
            let mut f = SetupForm::loading(false, true, &st);
            assert_eq!(f.rows(), [Row::Folder, Row::Save]);
            f.auto_resume = Some(true);
            assert_eq!(f.auto_resume_pick(), None, "no row, no pick");
        }
    }

    /// The pick is saved by plain code as the request goes, which then
    /// lands in the overlord.
    #[test]
    fn the_auto_resume_pick_is_saved_as_the_form_is_sent() {
        let mut app = app();
        app.rpc
            .answers
            .insert("overlord.status".into(), json!({"exists": true}));
        app.rpc
            .answers
            .insert("limits.auto_resume".into(), json!({"ok": true}));
        let status = json!({"code_dir": "/elsewhere/ko", "repo_roots": [],
                            "roots_default": "leave", "auto_resume": null});
        let mut f = SetupForm::loading(true, false, &status);
        f.loading = false;
        f.auto_resume = Some(true);
        app.save_setup_form(Box::new(f));
        assert!(app
            .rpc
            .calls
            .iter()
            .any(|(m, p)| m == "limits.auto_resume" && p["on"] == true));
        assert_eq!(app.config.limits.auto_resume, Some(true));
        assert_eq!(
            app.rpc.spawned_methods(),
            ["overlord.setup_request", "ui.overlord"]
        );
    }

    #[test]
    fn arrows_cycle_choices_and_roots_row_shows_when_it_should() {
        let mut f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &["~"]), true, true);
        // `["~"]`: the row shows, preselecting the code folder.
        assert!(f.roots_row && f.roots == Roots::Follow);
        f.row = 1;
        f.cycle(true);
        assert_eq!(
            (f.code_dir.as_str(), f.code_dir_chosen),
            ("/elsewhere/work", true)
        );
        f.cycle(true);
        assert_eq!(f.code_dir, "/elsewhere/ko");
        // Other explicit roots: kept by default.
        let f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &["/x"]), true, true);
        assert_eq!(f.roots, Roots::Keep(vec!["/x".into()]));
        // Roots that are the code folder: no row.
        let f =
            SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &["/elsewhere/ko"]), true, true);
        assert!(!f.roots_row);
    }

    /// Every send, description or not, is a request to the overlord with
    /// each hint's source.
    #[test]
    fn send_asks_the_overlord() {
        let mut f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &["~"]), true, true);
        let p = f.save_call().unwrap();
        assert_eq!(p["description"], "");
        assert_eq!(p["code_dir"], "/elsewhere/ko");
        assert_eq!(p["code_dir_source"], "suggested by rlord");
        f.describe = Some("mine are in ~/proj".into());
        let p = f.save_call().unwrap();
        assert_eq!(p["roots"], "follow");
        assert_eq!(p["description"], "mine are in ~/proj");
        f.code_dir = "/elsewhere/kode".into();
        f.code_dir_chosen = true;
        assert_eq!(
            f.save_call().unwrap()["code_dir_source"],
            "picked by the user"
        );
    }

    /// The form opens at once; the suggestion lands later, keeping what
    /// the user typed meanwhile.
    #[test]
    fn a_late_suggestion_fills_the_form() {
        let mut f = SetupForm::loading(true, true, &Value::Null);
        assert!(f.loading && f.code_dir.is_empty());
        assert_eq!(f.hint, "finding where your projects are…");
        assert!(f.save_call().unwrap_err().contains("still finding"));
        f.fill(&sugg(Some("/elsewhere/ko"), &[]));
        assert!(!f.loading);
        assert_eq!(
            (f.code_dir.as_str(), f.current()),
            ("/elsewhere/ko", Row::Save)
        );
        // Typed before it arrived: kept, and the focus stays.
        let mut f = SetupForm::loading(true, true, &Value::Null);
        f.row = 1;
        f.touched = true;
        f.code_dir = "/mine".into();
        f.code_dir_chosen = true;
        f.describe = Some("d".into());
        f.fill(&sugg(Some("/elsewhere/ko"), &[]));
        assert_eq!(f.code_dir, "/mine");
        assert_eq!(f.current(), Row::Folder);
        assert_eq!(f.describe.as_deref(), Some("d"));
        assert_eq!(f.choices.len(), 2);
        // No answer: an empty form, no longer loading.
        let mut f = SetupForm::loading(false, true, &Value::Null);
        f.fill(&Value::Null);
        assert!(!f.loading);
        assert!(f.hint.starts_with("rlord found no projects yet"));
    }

    /// Sent before the suggestion arrives: the configured roots (from the
    /// cheap status) are sent as configured, never replaced by "follow".
    #[test]
    fn an_early_send_keeps_configured_roots() {
        let st =
            json!({"needed": true, "code_dir": "", "repo_roots": ["/x"], "roots_default": "leave"});
        let mut f = SetupForm::loading(true, true, &st);
        assert_eq!(f.roots, Roots::Keep(vec!["/x".into()]));
        f.code_dir = "/c".into();
        let p = f.save_call().unwrap();
        assert_eq!(
            (p["roots"].clone(), p["roots_source"].clone()),
            (json!(["/x"]), json!("config"))
        );
        // The current code folder is shown at once too.
        let st = json!({"code_dir": "/c", "repo_roots": [], "done": true});
        assert_eq!(SetupForm::loading(false, false, &st).code_dir, "/c");
    }

    /// The daemon's `roots_default` is used as given.
    #[test]
    fn the_roots_default_comes_from_the_daemon() {
        let mut s = sugg(Some("/elsewhere/ko"), &["~"]);
        s["roots_default"] = json!("follow");
        assert_eq!(
            SetupForm::from_suggest(&s, false, false).roots,
            Roots::Follow
        );
        s["roots_default"] = json!("leave");
        assert_eq!(
            SetupForm::from_suggest(&s, false, false).roots,
            Roots::Keep(vec!["~".into()])
        );
    }

    /// The suggestion failed (Null): the configured roots stay.
    #[test]
    fn a_failed_suggestion_keeps_the_roots() {
        let st = json!({"code_dir": "", "repo_roots": ["/x"], "roots_default": "leave"});
        let mut f = SetupForm::loading(true, true, &st);
        f.fill(&Value::Null);
        assert!(!f.loading);
        assert_eq!(f.roots, Roots::Keep(vec!["/x".into()]));
        f.code_dir = "/c".into();
        assert_eq!(f.save_call().unwrap()["roots_source"], "config");
    }

    /// Put off with Esc: not opened again this run by `check_setup` (a
    /// dialog closing).
    #[test]
    fn a_form_put_off_stays_off_this_run() {
        let mut app = app();
        app.setup_put_off = true;
        // (No daemon is asked: it returns before any call.)
        assert!(!app.check_setup());
        assert!(matches!(app.mode, Mode::Normal));
        assert!(app.rpc.calls.is_empty());
    }

    /// The hint is worked out on edits, not on every frame.
    #[test]
    fn the_hint_follows_edits() {
        let mut f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &[]), false, true);
        assert!(f.hint.starts_with("3 of 4 projects"), "{}", f.hint);
        f.cycle(true);
        assert!(f.hint.starts_with("1 of 4 projects"), "{}", f.hint);
        f.code_dir = "rel".into();
        f.refresh_hint();
        assert_eq!(f.hint, "a full path, like ~/code");
    }

    /// The suggestion is asked for once a run: a reopened form reuses it.
    #[test]
    fn the_suggestion_is_reused_within_a_run() {
        let mut app = app();
        app.rpc.answers.insert(
            "setup.status".into(),
            json!({"code_dir": "", "repo_roots": []}),
        );
        app.rpc
            .answers
            .insert("overlord.get".into(), json!({"id": "o"}));
        app.last_suggestion = Some(sugg(Some("/elsewhere/ko"), &[]));
        assert!(app.open_setup(false));
        let Mode::Setup(f) = &app.mode else {
            panic!("form not open")
        };
        assert!(!f.loading && app.setup_rx.is_none());
        assert_eq!((f.code_dir.as_str(), f.choices.len()), ("/elsewhere/ko", 2));
    }

    /// A setup request that couldn't be sent brings the form back with the
    /// user's text, and says why.
    #[test]
    fn a_failed_request_reopens_the_form() {
        let mut app = app();
        let mut f = SetupForm::from_suggest(&sugg(None, &[]), true, false);
        f.describe = Some("mine are in ~/ko".into());
        let (tx, srx) = mpsc::channel();
        app.setup_send = Some((srx, Box::new(f)));
        assert!(!app.poll_setup_send());
        tx.send(Err("boom".to_string())).unwrap();
        assert!(app.poll_setup_send());
        assert!(app.status_line.contains("boom"));
        let Mode::Setup(f) = &app.mode else {
            panic!("form not back")
        };
        assert_eq!(f.describe.as_deref(), Some("mine are in ~/ko"));
        // Delivered: said so, nothing reopened.
        app.mode = Mode::Normal;
        let (tx, srx) = mpsc::channel();
        let f = SetupForm::from_suggest(&sugg(None, &[]), true, false);
        app.setup_send = Some((srx, Box::new(f)));
        tx.send(Ok(json!({"sent": true}))).unwrap();
        assert!(!app.poll_setup_send());
        assert_eq!(app.status_line, "sent to the overlord");
        assert!(matches!(app.mode, Mode::Normal));
    }

    /// A described folder is sent to the overlord, and the user lands in
    /// it at once (its overlay forced open, nothing waited on).
    #[test]
    fn a_setup_request_lands_in_the_overlord() {
        let mut app = app();
        app.rpc
            .answers
            .insert("overlord.status".into(), json!({"exists": true}));
        let mut f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &[]), true, false);
        f.describe = Some("mine are in ~/ko".into());
        app.save_setup_form(Box::new(f));
        assert_eq!(
            app.rpc.spawned_methods(),
            ["overlord.setup_request", "ui.overlord"]
        );
        assert!(app.rpc.landed(), "{:?}", app.rpc.calls);
        assert!(app.setup_send.is_some());
        assert!(matches!(app.mode, Mode::Normal));
        // No overlord: the form says so, and nothing is sent or saved.
        let mut app = self::app();
        app.rpc
            .answers
            .insert("overlord.status".into(), json!({"exists": false}));
        let f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &[]), true, false);
        app.save_setup_form(Box::new(f));
        let Mode::Setup(f) = &app.mode else {
            panic!("form closed")
        };
        assert!(f.error.as_deref().unwrap().contains("no overlord yet"));
        assert!(app.rpc.spawned_methods().is_empty());
    }

    /// ←/→ on the roots row cycles only the code folder and the configured
    /// roots; a default Follow is sent as such.
    #[test]
    fn roots_cycle_between_follow_and_configured() {
        let mut f = SetupForm::from_suggest(&sugg(Some("/elsewhere/ko"), &["~"]), true, false);
        assert!(f.roots_from_default);
        f.describe = Some("x".into());
        assert_eq!(f.save_call().unwrap()["roots_source"], "default");
        f.toggle_roots();
        assert_eq!(f.roots, Roots::Keep(vec!["~".into()]));
        f.toggle_roots();
        assert_eq!(f.roots, Roots::Follow);
        assert_eq!(f.save_call().unwrap()["roots_source"], "user");
    }

    /// A path with `..` is resolved before the guard and the home rule
    /// see it.
    #[test]
    fn typed_paths_are_resolved_before_any_check() {
        let mut f = SetupForm::from_suggest(&sugg(None, &[]), false, false);
        f.homes = vec![std::path::PathBuf::from("/h")];
        f.guard = rlord_core::privacy::Guard::with(Some(std::path::Path::new("/h")), false);
        f.code_dir = "/h/src/../Documents/code".into();
        f.refresh_hint();
        assert!(f.hint.starts_with("macOS will ask"), "{}", f.hint);
        f.code_dir = "/h/x/..".into();
        f.refresh_hint();
        assert!(f.hint.contains("whole home folder"), "{}", f.hint);
    }

    /// A kept suggestion made for another config is dropped on open.
    #[test]
    fn a_stale_suggestion_is_dropped() {
        let mut app = app();
        app.last_suggestion = Some(sugg(Some("/elsewhere/ko"), &[]));
        app.drop_stale_suggestion(&json!({"code_dir": "", "repo_roots": []}));
        assert!(app.last_suggestion.is_some());
        app.drop_stale_suggestion(&json!({"code_dir": "/now", "repo_roots": []}));
        assert!(app.last_suggestion.is_none());
    }

    /// Outside `$HOME` the form doesn't look at the disk: "not checked
    /// here". `$HOME` itself is called out.
    #[test]
    fn only_home_folders_are_looked_at_here() {
        let mut f = SetupForm::from_suggest(&sugg(None, &[]), false, false);
        f.homes = vec![std::path::PathBuf::from("/h")];
        f.code_dir = "/srv/code".into();
        f.refresh_hint();
        assert!(f.hint.starts_with("not checked here"), "{}", f.hint);
        assert!(!f.may_stat(std::path::Path::new("/srv/code")));
        f.code_dir = "/h".into();
        f.refresh_hint();
        assert!(f.hint.contains("whole home folder"), "{}", f.hint);
    }

    /// A configured folder is the current setting, not the user's pick.
    #[test]
    fn the_configured_folder_is_the_current_setting() {
        let mut s = sugg(None, &[]);
        s["code_dir"] = json!("/c");
        let mut f = SetupForm::from_suggest(&s, true, false);
        assert!(!f.code_dir_chosen);
        f.describe = Some("x".into());
        assert_eq!(f.save_call().unwrap()["code_dir_source"], "current setting");
    }

    /// Startup: a pending command's screen first; the code folder once
    /// nothing is open; nothing mid-session.
    #[test]
    fn setup_follows_the_startup_sequence_only() {
        let mut app = app();
        app.startup_chain = true;
        // A pending command's screen is open: wait.
        app.mode = Mode::Help;
        app.continue_startup();
        assert!(app.startup_chain);
        // Closed, the sequence ends (put off: no daemon call is made).
        app.mode = Mode::Normal;
        app.setup_put_off = true;
        app.continue_startup();
        assert!(!app.startup_chain);
        // Mid-session: nothing.
        app.setup_put_off = false;
        app.continue_startup();
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn draws_the_form() {
        use ratatui::backend::TestBackend;
        let app = app();
        let mut s = sugg(None, &[]);
        s["alternatives"] = json!([]);
        let f = SetupForm::from_suggest(&s, true, true);
        let mut term = ratatui::Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|fr| app.draw_setup_form(fr, &f)).unwrap();
        let buf = term.backend().buffer();
        let out: String = (0..30)
            .map(|y| {
                (0..100)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        for want in [
            "Where do you keep your code?",
            "Sends this to the overlord, which checks the folder",
            "and updates your settings.",
            "Describe optional",
            "e.g. \"work in ~/ko, personal in ~/proj\"",
            "Code folder",
            "rlord found no projects yet",
            "Send to the overlord",
        ] {
            assert!(out.contains(want), "{want:?} missing:\n{out}");
        }
        for gone in [
            "The folder you keep",
            "Tell the overlord",
            "(optional) e.g.",
        ] {
            assert!(!out.contains(gone), "{gone:?}:\n{out}");
        }
    }
}
