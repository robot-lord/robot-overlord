//! The error dialog. When something the user asked for didn't happen (a
//! restart, a stop, an archive, a save, an attach), it says so in a modal
//! they can't miss, rather than on the one-line status bar alone. It
//! closes with Esc, `q` or a click outside; `o` sends the error to the
//! overlord (what the user does about one anyway); `c` copies it.
//!
//! A typed error carries what fixes it (`rpc::Coded`): `folder_gone` (the
//! session's folder is gone) opens with the ways back
//! (`session.get`'s `folder_recovery`), the default first, so Enter on a
//! session whose worktree was removed is Enter twice to put it back.
//!
//! Opened only over the plain list: an error that comes while a form or
//! another dialog is open waits in `App::notices` and shows once the list
//! is back, one at a time. Hints, successes and errors a form already
//! shows in itself stay where they are (the status line, the form).

use std::collections::VecDeque;

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::prelude::*;
use ratatui::widgets::{Clear, Paragraph};
use serde_json::{json, Value};
use unicode_width::UnicodeWidthStr;

use crate::{keycap, keys_line, theme, try_reply, Action, App, Cap, Mode};

/// What a notice's action does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Act {
    /// `session.move {how, path?}` (a recovery), then restart and attach.
    Recover {
        id: String,
        name: String,
        how: String,
        path: Option<String>,
    },
    /// Ask for a folder, then `Recover` with `how: "path"`.
    MovePrompt { id: String, name: String },
    /// The archive confirmation.
    Archive { id: String, name: String },
}

/// One line of a notice: its key, its label and what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoticeAction {
    pub key: char,
    pub label: String,
    pub note: String,
    pub act: Act,
}

/// What "ask the overlord" sends (`overlord.report_error`).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Report {
    /// What the user tried: "restart login-flake".
    pub tried: String,
    /// The error as the daemon said it.
    pub error: String,
    /// The session it was about, by id.
    pub session: Option<String>,
    /// A typed error's data.
    pub data: Option<Value>,
    /// False when the overlord itself is what failed (no `o` then).
    pub can_ask: bool,
}

/// An open (or waiting) error dialog.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Notice {
    /// "Couldn't restart login-flake".
    pub title: String,
    pub body: String,
    /// One muted line under the body: "its branch is merged into main".
    pub hint: Option<String>,
    /// The fixes, the default first; may be empty.
    pub actions: Vec<NoticeAction>,
    pub sel: usize,
    pub report: Report,
    /// "(1 of 3)", when others wait behind it.
    pub of: Option<(usize, usize)>,
    /// Its options are still being worked out (`poll_options` fills it).
    pub loading: Option<u64>,
}

/// A folder notice's options on their way (`open_folder_notice`).
pub(crate) struct OptionsSend {
    rx: std::sync::mpsc::Receiver<std::result::Result<Value, String>>,
    token: u64,
    id: String,
    name: String,
    title: String,
    why: Option<String>,
    report: Report,
}

/// The folder prompt of `Move…`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MovePath {
    pub id: String,
    pub name: String,
    pub buf: String,
}

/// A recovery sent (`session.move`): its answer, and the session.
pub(crate) type RecoverSend = (
    std::sync::mpsc::Receiver<std::result::Result<Value, String>>,
    String,
    String,
);

/// An error sent to the overlord: its answer, and the notice (back if it
/// fails).
pub(crate) type ReportSend = (
    std::sync::mpsc::Receiver<std::result::Result<Value, String>>,
    Box<Notice>,
);

/// The error text as the user reads it (the transport's prefix off).
pub(crate) fn error_text(e: &anyhow::Error) -> String {
    let s = format!("{e:#}");
    s.strip_prefix("daemon error: ").unwrap_or(&s).to_string()
}

/// A notice with no fix: the error, `o` and `c`.
pub(crate) fn plain(tried: &str, error: &str, session: Option<&str>) -> Notice {
    Notice {
        title: format!("Couldn't {tried}"),
        body: error.to_string(),
        hint: None,
        actions: Vec::new(),
        sel: 0,
        report: Report {
            tried: tried.to_string(),
            error: error.to_string(),
            session: session.map(str::to_string),
            data: None,
            can_ask: true,
        },
        of: None,
        loading: None,
    }
}

/// The folder-gone notice for session `row` (`id`, `name`) from its
/// `folder_recovery` (`session.get`): one action per option, the default
/// first. `title` and `why` say what happened.
pub(crate) fn folder_notice(
    id: &str,
    name: &str,
    title: String,
    why: Option<String>,
    recovery: &Value,
    report: Report,
) -> Notice {
    let folder = recovery["folder"].as_str().unwrap_or("");
    let body = why.unwrap_or_else(|| {
        format!(
            "Its folder {} is gone. The session and its conversation are kept.",
            rlord_core::config::contract_tilde(folder)
        )
    });
    let mut actions = Vec::new();
    // (Its worktree put back on a branch that is there, and a new branch:
    // both offered, each its own key.)
    let both = recovery["options"]
        .as_array()
        .is_some_and(|a| a.iter().any(|o| o["how"] == "recreate"));
    for o in recovery["options"].as_array().into_iter().flatten() {
        let how = o["how"].as_str().unwrap_or("");
        let note = o["note"].as_str().unwrap_or("").to_string();
        let recover = |how: &str| Act::Recover {
            id: id.to_string(),
            name: name.to_string(),
            how: how.to_string(),
            path: None,
        };
        let (key, label, act) = match how {
            "conversation" => ('f', "Follow it", recover(how)),
            "worked" => ('w', "Where it worked", recover(how)),
            "recreate_new" if both => ('n', "New branch", recover(how)),
            "recreate" | "recreate_new" => ('r', "Recreate", recover(how)),
            "checkout" => ('b', "Its branch", recover(how)),
            "main" => ('h', "Main checkout", recover(how)),
            "path" => (
                'm',
                "Move…",
                Act::MovePrompt {
                    id: id.to_string(),
                    name: name.to_string(),
                },
            ),
            "archive" => (
                'x',
                "Archive",
                Act::Archive {
                    id: id.to_string(),
                    name: name.to_string(),
                },
            ),
            _ => continue,
        };
        actions.push(NoticeAction {
            key,
            label: label.into(),
            note,
            act,
        });
    }
    Notice {
        title,
        body,
        hint: recovery["hint"].as_str().map(str::to_string),
        actions,
        sel: 0,
        // (Still a gone folder for the report, with its options: the
        // refusal's own data kept, the ways back added.)
        report: Report {
            data: Some({
                let mut d = match &report.data {
                    Some(Value::Object(m)) => Value::Object(m.clone()),
                    _ => json!({}),
                };
                d["code"] = json!("folder_gone");
                d["options"] = recovery["options"].clone();
                d["folder"] = recovery["folder"].clone();
                d
            }),
            ..report
        },
        of: None,
        loading: None,
    }
}

/// `text` broken at spaces into lines of at most `width` columns; a word
/// longer than a line (a path) is broken where the line ends.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split(' ') {
            if !line.is_empty() && line.width() + 1 + word.width() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            for c in word.chars() {
                if line.width() + c.to_string().width() > width {
                    out.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        out.push(line);
    }
    out
}

/// `s` cut to `width` columns, with `…` when cut.
fn clip_to(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_string();
    }
    let mut out = String::new();
    for c in s.chars() {
        if out.width() + c.to_string().width() + 1 > width {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

impl App {
    /// Queue notice `n` (shown once the list is back: `poll_notices`),
    /// and say so on the status line too (a one-row terminal, the
    /// footer).
    pub(crate) fn notify(&mut self, n: Notice) {
        let first = n.body.lines().next().unwrap_or("").to_string();
        self.status_line = format!(
            "error: {} (see dialog)",
            rlord_core::agents::transcript::clip(&first, 80)
        );
        self.notices.push_back(n);
    }

    /// A user action `tried` ("restart login-flake") failed with `e`: a
    /// notice, with the fixes when the error says what they are.
    pub(crate) fn fail(&mut self, tried: &str, e: &anyhow::Error, session: Option<&str>) {
        let text = error_text(e);
        let coded = rlord_daemon::rpc::Coded::of(e);
        if let (Some(c), Some(id)) = (coded, session) {
            if c.code() == Some("folder_gone") {
                let report = Report {
                    tried: tried.to_string(),
                    error: text.clone(),
                    session: Some(id.to_string()),
                    data: Some(c.data.clone()),
                    can_ask: true,
                };
                let name = c.data["name"].as_str().unwrap_or("it").to_string();
                self.open_folder_notice(id, &name, format!("Couldn't {tried}"), Some(text), report);
                return;
            }
        }
        let mut n = plain(tried, &text, session);
        n.report.data = coded.map(|c| c.data.clone());
        self.notify(n);
    }

    /// `method` for a user action `tried`: its answer, or a notice.
    pub(crate) fn call_for(
        &mut self,
        tried: &str,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Option<Value> {
        match self.call_raw(method, params) {
            Ok(v) => Some(v),
            Err(e) => {
                self.fail(tried, &e, session);
                None
            }
        }
    }

    /// The folder-gone notice for session `id`, open at once (the list
    /// never waits): its recovery options are asked for off the UI thread
    /// (`session.get {recovery: true}`: git) and fill it when they come
    /// (`poll_options`). Until then it says it is working them out.
    pub(crate) fn open_folder_notice(
        &mut self,
        id: &str,
        name: &str,
        title: String,
        why: Option<String>,
        report: Report,
    ) {
        self.notice_seq += 1;
        let token = self.notice_seq;
        let body = why.clone().unwrap_or_else(|| {
            format!("{name}'s folder is gone. The session and its conversation are kept.")
        });
        self.notify(Notice {
            title: title.clone(),
            body,
            hint: Some("working out the ways back…".into()),
            actions: Vec::new(),
            sel: 0,
            report: report.clone(),
            of: None,
            loading: Some(token),
        });
        let rx = self.spawn_call("session.get", json!({"ref": id, "recovery": true}));
        self.options_send.push(OptionsSend {
            rx,
            token,
            id: id.to_string(),
            name: name.to_string(),
            title,
            why,
            report,
        });
    }

    /// The recovery options asked for by `open_folder_notice`: each fills
    /// its notice, open or still waiting (closed meanwhile: dropped).
    fn poll_options(&mut self) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < self.options_send.len() {
            let Some(r) = try_reply(&self.options_send[i].rx, "the request was lost") else {
                i += 1;
                continue;
            };
            let o = self.options_send.remove(i);
            let filled = match r {
                Ok(v) if v["folder_recovery"].is_object() => folder_notice(
                    &o.id,
                    &o.name,
                    o.title,
                    o.why,
                    &v["folder_recovery"],
                    o.report,
                ),
                // (Back meanwhile, or not to be had: what failed, plainly.)
                r => {
                    let mut n = plain(&o.report.tried, o.why.as_deref().unwrap_or(""), Some(&o.id));
                    n.title = o.title;
                    if n.body.is_empty() {
                        n.body = o.report.error.clone();
                    }
                    n.report = o.report;
                    if let Err(e) = r {
                        n.hint = Some(format!("couldn't work out the ways back: {e}"));
                    }
                    n
                }
            };
            let fill = |n: &mut Notice| {
                let of = n.of;
                *n = filled.clone();
                n.of = of;
            };
            match &mut self.mode {
                Mode::Notice(n) if n.loading == Some(o.token) => fill(n),
                _ => {
                    if let Some(n) = self.notices.iter_mut().find(|n| n.loading == Some(o.token)) {
                        fill(n);
                    }
                }
            }
            changed = true;
        }
        changed
    }

    /// Open the next waiting notice once the list is back, and take the
    /// answers of a recovery or a report sent. True when the screen
    /// changed.
    pub(crate) fn poll_notices(&mut self) -> bool {
        let mut changed = self.poll_recover() | self.poll_report() | self.poll_options();
        if matches!(self.mode, Mode::Normal) {
            if let Some(mut n) = self.notices.pop_front() {
                self.notices_shown += 1;
                let total = self.notices_shown + self.notices.len();
                n.of = (total > 1).then_some((self.notices_shown, total));
                self.mode = Mode::Notice(Box::new(n));
                changed = true;
            } else {
                self.notices_shown = 0;
            }
        }
        changed
    }

    /// Recoveries sent: each answer handled, whatever order they come in.
    fn poll_recover(&mut self) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < self.recover_send.len() {
            let Some(r) = try_reply(&self.recover_send[i].0, "the request was lost") else {
                i += 1;
                continue;
            };
            let (_, id, name) = self.recover_send.remove(i);
            match r {
                Ok(v) => {
                    self.status_line = format!(
                        "{name}: in {} now; starting it…",
                        rlord_core::config::contract_tilde(v["to"].as_str().unwrap_or("?"))
                    );
                    // Restarted and attached as Enter would have (the
                    // loop, which has the terminal).
                    self.attach_after.push(id);
                    self.dirty = true;
                }
                Err(e) => {
                    let tried = format!("recover {name}");
                    let e = e.strip_prefix("daemon error: ").unwrap_or(&e).to_string();
                    self.notify(plain(&tried, &e, Some(&id)));
                }
            }
            changed = true;
        }
        changed
    }

    /// Error reports sent: a failed one brings its notice back.
    fn poll_report(&mut self) -> bool {
        let mut changed = false;
        let mut i = 0;
        while i < self.report_send.len() {
            let Some(r) = try_reply(&self.report_send[i].0, "the request was lost") else {
                i += 1;
                continue;
            };
            let (_, mut n) = self.report_send.remove(i);
            match r {
                Ok(_) => self.status_line = "sent to the overlord".into(),
                Err(e) => {
                    // (The notice again, with why; the user can retry.)
                    n.hint = Some(format!("not sent: {e}"));
                    self.status_line = "not sent to the overlord".into();
                    self.notices.push_front(*n);
                }
            }
            changed = true;
        }
        changed
    }

    /// A key on an open notice.
    pub(crate) fn handle_notice(&mut self, k: KeyEvent, mut n: Box<Notice>) {
        // Quitting is never trapped; staying brings the notice back.
        if self.keys.action(&k) == Some(Action::Quit) {
            self.notices.push_front(*n);
            self.notices_shown = self.notices_shown.saturating_sub(1);
            self.mode = Mode::ConfirmQuit;
            return;
        }
        let plain_key = k.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') if plain_key => {}
            KeyCode::Up | KeyCode::BackTab if !n.actions.is_empty() => {
                n.sel = crate::wrap_step(n.sel, n.actions.len(), false);
                self.mode = Mode::Notice(n);
            }
            KeyCode::Down | KeyCode::Tab if !n.actions.is_empty() => {
                n.sel = crate::wrap_step(n.sel, n.actions.len(), true);
                self.mode = Mode::Notice(n);
            }
            // (Its options still on their way: it stays open for them.)
            KeyCode::Enter if n.loading.is_some() => self.mode = Mode::Notice(n),
            KeyCode::Enter => {
                if let Some(a) = n.actions.get(n.sel).cloned() {
                    self.run_notice_act(a.act);
                }
            }
            KeyCode::Char('o') if plain_key && n.report.can_ask => self.ask_overlord(n),
            KeyCode::Char('c') if plain_key => {
                let text = format!("{}\n{}", n.title, n.body);
                #[cfg(not(test))]
                crate::overlay::copy_text("rlord-error", &text);
                let _ = text;
                self.status_line = "copied the error".into();
                self.mode = Mode::Notice(n);
            }
            KeyCode::Char(c) if plain_key && n.actions.iter().any(|a| a.key == c) => {
                let a = n
                    .actions
                    .iter()
                    .find(|a| a.key == c)
                    .cloned()
                    .expect("checked");
                self.run_notice_act(a.act);
            }
            // (Anything else: it stays open.)
            _ => self.mode = Mode::Notice(n),
        }
    }

    fn run_notice_act(&mut self, act: Act) {
        match act {
            Act::Recover {
                id,
                name,
                how,
                path,
            } => self.recover(&id, &name, &how, path),
            Act::MovePrompt { id, name } => {
                self.mode = Mode::MovePath(Box::new(MovePath {
                    id,
                    name,
                    buf: String::new(),
                }))
            }
            Act::Archive { id, name } => self.confirm_archive_of(&id, &name),
        }
    }

    /// `session.move {how}` for session `id`, off the UI thread; then it
    /// is restarted and attached (`poll_recover`).
    pub(crate) fn recover(&mut self, id: &str, name: &str, how: &str, path: Option<String>) {
        self.status_line = match how {
            "recreate" | "recreate_new" => format!("recreating {name}'s worktree…"),
            _ => format!("moving {name}…"),
        };
        let mut params = json!({"ref": id, "how": how});
        if let Some(p) = path {
            params["path"] = json!(p);
        }
        let rx = self.spawn_call("session.move", params);
        // (Another may be on its way: each is kept and answered.)
        self.recover_send
            .push((rx, id.to_string(), name.to_string()));
    }

    /// `o`: the error to the active overlord, sent at once; the user lands
    /// in the overlord to watch it arrive. A failed send brings the notice
    /// back (`poll_report`).
    fn ask_overlord(&mut self, n: Box<Notice>) {
        let r = &n.report;
        let params = json!({
            "title": n.title, "action": r.tried, "text": r.error,
            "session": r.session, "data": r.data,
        });
        let rx = self.spawn_call("overlord.report_error", params);
        self.report_send.push((rx, n));
        self.status_line = "sending to the overlord…".into();
        self.land_in_overlord();
    }

    /// A key in the `Move…` folder prompt.
    pub(crate) fn handle_move_path(&mut self, k: KeyEvent, mut m: Box<MovePath>) -> Result<()> {
        match k.code {
            KeyCode::Esc => self.status_line = "cancelled".into(),
            KeyCode::Enter => {
                let p = m.buf.trim();
                if p.is_empty() {
                    self.mode = Mode::MovePath(m);
                    return Ok(());
                }
                let p = rlord_core::config::expand_tilde(p);
                self.recover(&m.id, &m.name, "path", Some(p));
            }
            KeyCode::Backspace => {
                m.buf.pop();
                self.mode = Mode::MovePath(m);
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                m.buf.push(c);
                self.mode = Mode::MovePath(m);
            }
            _ => self.mode = Mode::MovePath(m),
        }
        Ok(())
    }

    pub(crate) fn draw_notice(&self, f: &mut Frame, n: &Notice) {
        let screen = f.area();
        let w = screen.width.saturating_sub(4).clamp(40, 80);
        let inner = (w as usize).saturating_sub(6).max(20);
        let mut lines: Vec<Line> = vec![Line::from("")];
        let title = match n.of {
            Some((i, t)) => format!("{} ({i} of {t})", n.title),
            None => n.title.clone(),
        };
        for l in wrap(&title, inner) {
            lines.push(Line::from(format!("  {l}")).bold());
        }
        lines.push(Line::from(""));
        for l in wrap(&n.body, inner) {
            lines.push(Line::from(format!("  {l}")));
        }
        if let Some(h) = &n.hint {
            for l in wrap(h, inner) {
                lines.push(Line::from(format!("  {l}")).style(theme::muted()));
            }
        }
        let first_action = if n.actions.is_empty() {
            None
        } else {
            lines.push(Line::from(""));
            Some(lines.len())
        };
        let label_w = n.actions.iter().map(|a| a.label.width()).max().unwrap_or(0);
        for (i, a) in n.actions.iter().enumerate() {
            let mark = if i == n.sel { theme::SELECT_BAR } else { "  " };
            let [cap, _] = keycap(&a.key.to_string(), "", Cap::Global);
            let mut spans = vec![Span::raw(mark.to_string()), cap];
            spans.push(Span::raw(format!(" {:<label_w$}  ", a.label)).bold());
            // (The note cut to the line: the full text is in the report.)
            let room = inner.saturating_sub(label_w + 7);
            spans.push(Span::styled(clip_to(&a.note, room), theme::muted()));
            lines.push(Line::from(spans));
        }
        lines.push(Line::from(""));
        let default = n.actions.get(n.sel).map(|a| a.label.to_lowercase());
        let mut keys: Vec<(&str, &str, Cap)> = Vec::new();
        if let Some(d) = default.as_deref() {
            keys.push(("enter", d.trim_end_matches('…'), Cap::Context));
        }
        if n.report.can_ask {
            keys.push(("o", "ask the overlord", Cap::Global));
        }
        keys.push(("c", "copy", Cap::Global));
        keys.push(("esc", "close", Cap::Global));
        lines.push(keys_line(&keys));
        let h = (lines.len() as u16 + 2).min(screen.height);
        let area = crate::newform::centered(screen, w, h);
        f.render_widget(Clear, area);
        self.modal_hits(screen, area, &lines);
        // Each action line: a click picks it.
        if let Some(first) = first_action {
            for i in 0..n.actions.len() {
                let y = area.y + 1 + (first + i) as u16;
                if y + 1 < area.y + area.height {
                    let r = Rect::new(area.x + 1, y, area.width.saturating_sub(2), 1);
                    self.hits.add(r, crate::mouse::Hit::Pick(i));
                }
            }
        }
        let block = theme::modal("Error").border_style(Style::default().fg(theme::red()));
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    pub(crate) fn draw_move_path(&self, f: &mut Frame, m: &MovePath) {
        let screen = f.area();
        let w = screen.width.saturating_sub(4).clamp(40, 80);
        let lines = vec![
            Line::from(""),
            Line::from(format!("  Continue {} in which folder?", m.name)).bold(),
            Line::from(""),
            Line::from(vec![
                Span::raw("  "),
                Span::raw(m.buf.clone()),
                Span::styled("▏", Style::default().fg(theme::accent())),
            ]),
            Line::from("  An absolute path (~ works). Its conversation goes with it.")
                .style(theme::muted()),
            Line::from(""),
            keys_line(&[
                ("enter", "move", Cap::Context),
                ("esc", "cancel", Cap::Global),
            ]),
        ];
        let area = crate::newform::centered(screen, w, lines.len() as u16 + 2);
        f.render_widget(Clear, area);
        self.modal_hits(screen, area, &lines);
        f.render_widget(Paragraph::new(lines).block(theme::modal("Move")), area);
    }
}

/// Notices waiting for the list (`App::notices`).
pub(crate) type Queue = VecDeque<Notice>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::KeyMap;
    use rlord_core::config::{Config, Keys};
    use std::sync::mpsc;

    fn app() -> App {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.sessions = vec![
            json!({"id": "s1", "name": "login-flake", "status": "stopped", "agent": "claude",
                   "agent_session": "a", "tags": [], "archived_at": null,
                   "project_path": "/w/login", "folder_gone": true}),
            json!({"id": "s2", "name": "api", "status": "idle", "agent": "codex",
                   "agent_session": "b", "tags": [], "archived_at": null,
                   "project_path": "/w/api"}),
        ];
        app.all = app.sessions.clone();
        app.table.select(Some(1));
        app
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn open(app: &App) -> &Notice {
        match &app.mode {
            Mode::Notice(n) => n,
            _ => panic!("no notice open"),
        }
    }

    fn recovery() -> Value {
        json!({"folder_recovery": {
            "folder": "/w/login", "default": "recreate", "hint": null,
            "options": [
                {"how": "recreate", "note": "put the worktree back at /w/login on login"},
                {"how": "main", "note": "continue in the main checkout /w"},
                {"how": "path", "note": "continue in another folder"},
                {"how": "archive", "note": "keep it, out of the list"},
            ],
        }})
    }

    /// A failed archive is a notice (the status line says so too); Esc
    /// closes it; a click outside lands on `Outside`, which closes it.
    #[test]
    fn a_failed_action_opens_a_notice() {
        let mut app = app();
        app.rpc
            .failures
            .insert("session.archive".into(), ("api is locked".into(), None));
        app.action("session.archive", "archived");
        assert!(
            app.status_line.contains("(see dialog)"),
            "{}",
            app.status_line
        );
        assert!(app.poll_notices());
        let n = open(&app);
        assert_eq!(n.title, "Couldn't archive api");
        assert_eq!(n.body, "api is locked");
        assert!(n.actions.is_empty() && n.report.can_ask);
        // Drawn: a click anywhere around it is `Outside`.
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        assert_eq!(app.hits.at(0, 0), Some(crate::mouse::Hit::Outside));
        let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
            unreachable!()
        };
        app.handle_notice(key(KeyCode::Esc), n);
        assert!(matches!(app.mode, Mode::Normal));
        assert!(!app.poll_notices() || !matches!(app.mode, Mode::Notice(_)));
    }

    /// An error while something else is open waits for the list; several
    /// show one at a time, numbered.
    #[test]
    fn a_notice_waits_for_the_list() {
        let mut app = app();
        app.mode = Mode::Help;
        app.notify(plain("stop api", "one", None));
        app.notify(plain("stop api", "two", None));
        app.poll_notices();
        assert!(matches!(app.mode, Mode::Help));
        app.mode = Mode::Normal;
        app.poll_notices();
        assert_eq!(open(&app).of, Some((1, 2)));
        assert_eq!(open(&app).body, "one");
        app.mode = Mode::Normal;
        app.poll_notices();
        assert_eq!(open(&app).of, Some((2, 2)));
        app.mode = Mode::Normal;
        app.poll_notices();
        assert!(matches!(app.mode, Mode::Normal));
    }

    /// Quit is never trapped: it asks to quit, and the notice comes back
    /// after "stay".
    #[test]
    fn quit_still_asks_to_quit() {
        let mut app = app();
        app.notify(plain("stop api", "no", None));
        app.poll_notices();
        let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
            unreachable!()
        };
        app.handle_notice(KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::SHIFT), n);
        assert!(matches!(app.mode, Mode::ConfirmQuit));
        app.mode = Mode::Normal;
        app.poll_notices();
        assert_eq!(open(&app).body, "no");
    }

    /// Hints stay on the status line: no notice.
    #[test]
    fn a_hint_is_no_notice() {
        let mut app = app();
        app.quit_hint();
        app.poll_notices();
        assert!(matches!(app.mode, Mode::Normal));
    }

    /// The options asked for by an open folder notice: answered with
    /// `recovery()`'s value.
    fn answer_options(app: &mut App) {
        let (m, p, tx) = app
            .rpc
            .spawned
            .iter()
            .rev()
            .find(|(m, ..)| m == "session.get")
            .expect("options asked for");
        assert_eq!((m.as_str(), &p["recovery"]), ("session.get", &json!(true)));
        tx.send(Ok(recovery())).unwrap();
    }

    /// A restart refused because the folder is gone opens the dialog at
    /// once, "working out the ways back"; the options, asked for off the
    /// UI thread, fill it, Recreate first; Enter sends that recovery off
    /// the UI thread, and its answer restarts and attaches it.
    #[test]
    fn a_gone_folder_opens_the_recovery_default_first() {
        let mut app = app();
        app.rpc.failures.insert(
            "session.restart".into(),
            (
                "api's folder /w/api is gone".into(),
                Some(json!({"code": "folder_gone", "session": "s2", "name": "api"})),
            ),
        );
        app.action("session.restart", "restarted");
        // (No blocking look-up on the UI thread.)
        assert!(app.rpc.calls.iter().all(|(m, _)| m != "session.get"));
        app.poll_notices();
        let n = open(&app);
        assert_eq!(n.title, "Couldn't restart api");
        assert!(n.loading.is_some() && n.actions.is_empty());
        assert_eq!(n.hint.as_deref(), Some("working out the ways back…"));
        answer_options(&mut app);
        assert!(app.poll_notices());
        let n = open(&app);
        assert_eq!(n.body, "api's folder /w/api is gone");
        assert_eq!(n.actions[0].label, "Recreate");
        assert!(n.loading.is_none());
        let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
            unreachable!()
        };
        app.handle_notice(key(KeyCode::Enter), n);
        let (m, p, tx) = app.rpc.spawned.last().unwrap();
        assert_eq!(m, "session.move");
        assert_eq!(p, &json!({"ref": "s2", "how": "recreate"}));
        tx.send(Ok(json!({"to": "/w/api"}))).unwrap();
        assert!(app.poll_notices());
        assert_eq!(app.attach_after, ["s2"]);
        // A failed recovery: a second notice.
        app.attach_after.clear();
        app.recover("s2", "api", "main", None);
        let (_, p, tx) = app.rpc.spawned.last().unwrap();
        assert_eq!(p["how"], "main");
        tx.send(Err("daemon error: main doesn't apply".into()))
            .unwrap();
        app.poll_notices();
        assert_eq!(open(&app).title, "Couldn't recover api");
        assert_eq!(open(&app).body, "main doesn't apply");
    }

    /// Options that land after the notice was closed are dropped; ones
    /// for a notice still waiting fill it there.
    #[test]
    fn options_fill_the_notice_wherever_it_is() {
        let mut app = app();
        app.mode = Mode::Help;
        app.open_folder_notice("s1", "login-flake", "t".into(), None, Report::default());
        answer_options(&mut app);
        app.poll_notices();
        assert!(matches!(app.mode, Mode::Help));
        assert_eq!(app.notices[0].actions.len(), 4, "filled while waiting");
        // Closed before its options came: nothing reopens.
        app.notices.clear();
        app.mode = Mode::Normal;
        app.open_folder_notice("s1", "login-flake", "t".into(), None, Report::default());
        app.poll_notices();
        app.mode = Mode::Normal;
        answer_options(&mut app);
        app.poll_notices();
        assert!(matches!(app.mode, Mode::Normal));
    }

    /// Where it last worked has its own key; with its worktree put back on
    /// a branch that is there, a new branch gets another.
    #[test]
    fn where_it_worked_and_a_new_branch_have_their_own_keys() {
        let r = json!({"folder": "/w/x", "options": [
            {"how": "worked", "note": "it last worked in /w/y: continue there", "to": "/w/y"},
            {"how": "recreate", "note": "put the worktree back at /w/x on feat/old"},
            {"how": "recreate_new", "note": "branch feat/x is gone: a new one"},
            {"how": "archive", "note": "keep it, out of the list"}]});
        let n = folder_notice("s1", "x", "t".into(), None, &r, Report::default());
        let keys: Vec<(char, &str)> = n
            .actions
            .iter()
            .map(|a| (a.key, a.label.as_str()))
            .collect();
        assert_eq!(
            keys,
            [
                ('w', "Where it worked"),
                ('r', "Recreate"),
                ('n', "New branch"),
                ('x', "Archive")
            ]
        );
    }

    /// Each key sends its option; `m` asks for a folder first.
    #[test]
    fn each_key_sends_its_option() {
        for (k, want) in [
            ('r', Some("recreate")),
            ('h', Some("main")),
            ('m', None),
            ('x', None),
        ] {
            let mut app = app();
            app.open_folder_notice(
                "s1",
                "login-flake",
                "login-flake's folder is gone".into(),
                None,
                Report::default(),
            );
            answer_options(&mut app);
            app.poll_notices();
            assert_eq!(open(&app).title, "login-flake's folder is gone");
            let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
                unreachable!()
            };
            app.handle_notice(key(KeyCode::Char(k)), n);
            match want {
                Some(how) => assert_eq!(app.rpc.spawned.last().unwrap().1["how"], how),
                None if k == 'm' => {
                    let Mode::MovePath(m) = std::mem::replace(&mut app.mode, Mode::Normal) else {
                        panic!("no folder prompt")
                    };
                    let mut m = m;
                    m.buf = "/w/other".into();
                    app.handle_move_path(key(KeyCode::Enter), m).unwrap();
                    let p = &app.rpc.spawned.last().unwrap().1;
                    assert_eq!(
                        (p["how"].as_str(), p["path"].as_str()),
                        (Some("path"), Some("/w/other"))
                    );
                }
                None => assert!(matches!(app.mode, Mode::Confirm(_)), "archive asks first"),
            }
        }
    }

    /// Enter on a stopped row whose folder is gone restarts it first: a
    /// Claude conversation filed under another folder that is there is
    /// followed as before (the restart answers); only a refusal opens the
    /// dialog.
    #[test]
    fn enter_on_a_gone_folder_tries_the_restart_first() {
        let mut app = app();
        let row = app.sessions[0].clone();
        app.rpc.answers.insert(
            "session.restart".into(),
            json!({"id": "s1", "name": "login-flake", "tmux_session": "rlord_s1",
                   "project_path": "/w/elsewhere"}),
        );
        let v = app.resume_for_attach(&row).expect("followed");
        assert_eq!(v["project_path"], "/w/elsewhere");
        assert_eq!(app.rpc.calls.last().unwrap().0, "session.restart");
        app.poll_notices();
        assert!(matches!(app.mode, Mode::Normal), "no dialog");
        // Refused (the folder is really gone): the dialog.
        app.rpc.answers.remove("session.restart");
        app.rpc.failures.insert(
            "session.restart".into(),
            (
                "login-flake's folder /w/login is gone".into(),
                Some(json!({"code": "folder_gone", "session": "s1", "name": "login-flake"})),
            ),
        );
        assert!(app.resume_for_attach(&row).is_none());
        app.poll_notices();
        assert!(open(&app).loading.is_some());
    }

    /// Recovered sessions are opened only with the list in front, and only
    /// the last one; the others are restarted.
    #[test]
    fn only_the_last_recovery_is_attached_and_only_from_the_list() {
        let mut app = app();
        app.rpc
            .answers
            .insert("session.restart".into(), json!({"name": "login-flake"}));
        app.attach_after = vec!["s1".into(), "s2".into()];
        app.mode = Mode::Help;
        assert_eq!(app.take_attach_after(), None, "deferred");
        assert_eq!(app.attach_after.len(), 2);
        app.mode = Mode::Normal;
        assert_eq!(app.take_attach_after().as_deref(), Some("s2"));
        let restarts: Vec<&Value> = app
            .rpc
            .calls
            .iter()
            .filter(|(m, _)| m == "session.restart")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(restarts, [&json!({"ref": "s1"})]);
        assert!(app.attach_after.is_empty());
    }

    /// A recovered session filtered out of the list is started all the
    /// same and said so; one in the list is selected for attaching.
    #[test]
    fn a_recovered_session_out_of_the_list_is_started_anyway() {
        let mut app = app();
        app.rpc
            .answers
            .insert("session.restart".into(), json!({"name": "hidden"}));
        assert!(!app.select_recovered("s9"));
        assert!(app
            .rpc
            .calls
            .iter()
            .any(|(m, p)| m == "session.restart" && p["ref"] == "s9"));
        assert!(
            app.status_line.starts_with("started hidden"),
            "{}",
            app.status_line
        );
        // In the list: selected, for the loop to attach.
        assert!(app.select_recovered("s1"));
        assert_eq!(app.selected_id().as_deref(), Some("s1"));
    }

    /// A folder notice's report still says the folder is gone, with the
    /// options (what the overlord's report lists).
    #[test]
    fn a_folder_notice_reports_the_gone_folder() {
        let mut app = app();
        app.open_folder_notice(
            "s1",
            "login-flake",
            "t".into(),
            None,
            Report {
                data: Some(json!({"code": "folder_gone", "name": "login-flake"})),
                can_ask: true,
                ..Default::default()
            },
        );
        answer_options(&mut app);
        app.poll_notices();
        let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
            unreachable!()
        };
        app.handle_notice(key(KeyCode::Char('o')), n);
        let (_, p, _) = app
            .rpc
            .spawned
            .iter()
            .find(|(m, ..)| m == "overlord.report_error")
            .unwrap();
        assert_eq!(p["data"]["code"], "folder_gone");
        assert_eq!(p["data"]["name"], "login-flake");
        assert_eq!(p["data"]["options"][0]["how"], "recreate");
    }

    /// The folder prompt expands `~` and `~/…` (the shared helpers).
    #[test]
    fn the_folder_prompt_expands_the_home_folder() {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let home = home.to_string_lossy().into_owned();
        for (typed, want) in [("~", home.clone()), ("~/w/x", format!("{home}/w/x"))] {
            let mut app = app();
            let m = Box::new(MovePath {
                id: "s1".into(),
                name: "login-flake".into(),
                buf: typed.into(),
            });
            app.handle_move_path(key(KeyCode::Enter), m).unwrap();
            assert_eq!(app.rpc.spawned.last().unwrap().1["path"], want.as_str());
        }
        assert_eq!(
            rlord_core::config::contract_tilde(&format!("{home}/w/x")),
            "~/w/x"
        );
    }

    /// Two recoveries (or reports) on their way at once: both answers are
    /// handled, in whatever order they come.
    #[test]
    fn every_recovery_and_report_in_flight_is_answered() {
        let mut app = app();
        app.recover("s1", "login-flake", "recreate", None);
        app.recover("s2", "api", "main", None);
        assert_eq!(app.recover_send.len(), 2);
        let txs: Vec<_> = app
            .rpc
            .spawned
            .iter()
            .map(|(_, _, tx)| tx.clone())
            .collect();
        txs[1].send(Ok(json!({"to": "/w"}))).unwrap();
        txs[0].send(Err("daemon error: no".into())).unwrap();
        app.poll_notices();
        assert_eq!(app.attach_after, ["s2"]);
        assert!(app.recover_send.is_empty());
        assert_eq!(open(&app).title, "Couldn't recover login-flake");
        // Reports: both kept, both answered.
        let mut app = super::tests::app();
        for body in ["one", "two"] {
            app.notify(plain("stop api", body, Some("s2")));
            app.poll_notices();
            let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
                unreachable!()
            };
            app.handle_notice(key(KeyCode::Char('o')), n);
        }
        assert_eq!(app.report_send.len(), 2);
        let txs: Vec<_> = app
            .rpc
            .spawned
            .iter()
            .filter(|(m, ..)| m == "overlord.report_error")
            .map(|(_, _, tx)| tx.clone())
            .collect();
        txs[0].send(Err("down".into())).unwrap();
        txs[1].send(Err("down".into())).unwrap();
        app.poll_notices();
        assert!(app.report_send.is_empty());
        assert_eq!(
            app.notices.len() + usize::from(matches!(app.mode, Mode::Notice(_))),
            2
        );
    }

    /// `o` sends the report at once and lands in the overlord; a failed
    /// send brings the notice back saying so. No `o` when the overlord is
    /// what failed.
    #[test]
    fn ask_the_overlord_sends_and_lands() {
        let mut app = app();
        app.notify(plain("stop api", "it hung", Some("s2")));
        app.poll_notices();
        let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
            unreachable!()
        };
        app.handle_notice(key(KeyCode::Char('o')), n);
        assert_eq!(
            app.rpc.spawned_methods(),
            ["overlord.report_error", "ui.overlord"]
        );
        let (_, p, tx) = &app.rpc.spawned[0];
        assert_eq!(p["action"], "stop api");
        assert_eq!(p["text"], "it hung");
        assert_eq!(p["session"], "s2");
        tx.send(Err("the overlord isn't running".into())).unwrap();
        app.poll_notices();
        assert_eq!(
            open(&app).hint.as_deref(),
            Some("not sent: the overlord isn't running")
        );
        // The overlord is what failed: `o` does nothing.
        let mut app = app_with_overlord_failure();
        let Mode::Notice(n) = std::mem::replace(&mut app.mode, Mode::Normal) else {
            unreachable!()
        };
        app.handle_notice(key(KeyCode::Char('o')), n);
        assert!(app.rpc.spawned.is_empty());
        assert!(matches!(app.mode, Mode::Notice(_)));
    }

    /// A notice about the overlord itself (as `switch_overlord` and the
    /// overlay's failures make): no `o`. (Never `switch_overlord` here: it
    /// calls the daemon socket directly.)
    fn app_with_overlord_failure() -> App {
        let mut app = app();
        let mut n = plain("switch the overlord", "it didn't start", None);
        n.report.can_ask = false;
        app.notify(n);
        app.poll_notices();
        assert!(!open(&app).report.can_ask);
        app
    }

    #[test]
    fn wrap_breaks_at_spaces() {
        assert_eq!(wrap("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(wrap("longword x", 4), ["long", "word", "x"]);
        assert_eq!(clip_to("abcdef", 4), "abc…");
        assert_eq!(clip_to("abc", 4), "abc");
        assert_eq!(wrap("a\nb", 10), ["a", "b"]);
    }

    #[test]
    fn a_folder_notice_offers_the_options_default_first() {
        let rec = json!({
            "folder": "/w/x", "default": "recreate", "hint": "its branch is merged into main",
            "options": [
                {"how": "recreate", "note": "put the worktree back"},
                {"how": "main", "note": "continue in the main checkout"},
                {"how": "path", "note": "continue in another folder"},
                {"how": "archive", "note": "keep it, out of the list"},
            ],
        });
        let n = folder_notice("01s", "s", "t".into(), None, &rec, Report::default());
        let keys: String = n.actions.iter().map(|a| a.key).collect();
        assert_eq!(keys, "rhmx");
        assert_eq!(n.sel, 0);
        assert!(n.body.contains("/w/x is gone"), "{}", n.body);
        assert_eq!(n.hint.as_deref(), Some("its branch is merged into main"));
        assert_eq!(
            n.actions[0].act,
            Act::Recover {
                id: "01s".into(),
                name: "s".into(),
                how: "recreate".into(),
                path: None
            }
        );
    }
}
