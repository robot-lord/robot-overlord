//! List dividers in the TUI: where the dashed lines go in the session
//! list, and their settings dialog (`-`, a click on a line, the toolbar's
//! `┄ 24h 1w`, `:dividers`).
//!
//! Besides those, a plain line (dashes, no label) between the pinned
//! sessions and the rest, in every sort (`pinned`).
//!
//! The lines aren't rows: the row above one gets a one-line bottom margin
//! and the line is painted into it (`App::draw_list`), so moving, numbers
//! and counts never see them. Where they go is `rlord_core::dividers`.
//!
//! The dialog changes `[list.dividers]` at once, by plain code (rlord's own
//! config: no overlord turn), through the daemon's `list.dividers`, which
//! the overlord's `set_list_dividers` uses too.

use super::*;
use ratatui::widgets::Clear;
use rlord_core::dividers::{self, Breakpoint, DividerConfig, Placed, ROWS};

/// What a click on a divider, the toolbar's element or the dialog does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Click {
    /// Open the dialog (the toolbar's `┄ 24h 1w`).
    Open,
    /// A divider line in the list: a click (either button) opens the
    /// dialog (on the pinned line's row for that line).
    Line,
    PinnedLine,
    /// The on/off switch: its "on" or "off" sets it; its label (None)
    /// flips it.
    Switch(Option<bool>),
    /// The pinned line's on/off, the same way.
    Pinned(Option<bool>),
    /// A sort's row (its label): focus it. Row 1 is the first sort.
    Row(usize),
    /// A threshold chip on a sort's row: (row, chip) focus it.
    Chip(usize, usize),
    /// The chip's ×: remove it.
    Remove(usize, usize),
    /// "+ add" on a sort's row: the presets open under it.
    Add(usize),
    /// A preset in the add line: add it.
    Preset(usize),
}

/// The add line under a sort's row: a preset picked, or a time typed.
#[derive(Debug, Clone, Default)]
pub(crate) struct Adding {
    pub preset: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct DividerDialog {
    /// `[list.dividers]` as last saved.
    pub cfg: DividerConfig,
    /// 0: the switch; 1..=5: `ROWS[row - 1]` (the sorts by time, then
    /// usage); `PINNED_ROW`: the pinned line.
    pub row: usize,
    /// On a sort's row: the focused chip, or (its count) "+ add".
    pub col: usize,
    pub adding: Option<Adding>,
    pub error: Option<String>,
    /// What the list is sorted by (its row is marked).
    pub current: SortMode,
}

/// What a key or click asks for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Change {
    None,
    Close,
    Enabled(bool),
    /// The pinned line on or off.
    Pinned(bool),
    /// One breakpoint added to a sort's list, or removed from it: sent as
    /// a change, which the daemon makes against the file as it is then (a
    /// list from this dialog may be out of date).
    Add(SortMode, Breakpoint),
    Remove(SortMode, Breakpoint),
}

/// The dialog's last row: the pinned line's on/off, under the sorts.
pub(crate) const PINNED_ROW: usize = ROWS.len() + 1;

impl DividerDialog {
    /// On the list's sort (`current`) when it draws lines (`shown`: usage
    /// only with context %), else on the pinned line's row.
    pub(crate) fn new(cfg: DividerConfig, current: SortMode, shown: bool) -> Self {
        let row = match ROWS.iter().position(|m| *m == current) {
            Some(i) if shown => i + 1,
            _ => PINNED_ROW,
        };
        let col = ROWS.get(row - 1).map_or(0, |m| cfg.points(*m).len());
        DividerDialog {
            cfg,
            row,
            col,
            adding: None,
            error: None,
            current,
        }
    }

    /// The sort of the focused row (None on the switch or the pinned
    /// line).
    pub(crate) fn sort(&self) -> Option<SortMode> {
        self.row.checked_sub(1).and_then(|i| ROWS.get(i).copied())
    }

    fn list(&self) -> Vec<Breakpoint> {
        self.sort().map_or(Vec::new(), |m| self.cfg.points(m))
    }

    /// `s` as a breakpoint of the focused sort.
    fn parse(&self, s: &str) -> Result<Breakpoint, String> {
        let sort = self.sort().ok_or("pick a sort first")?;
        Breakpoint::parse_for(sort, s)
    }

    pub(crate) fn focus(&mut self, row: usize) {
        self.row = row.min(PINNED_ROW);
        self.col = self.list().len();
        self.adding = None;
    }

    /// The presets the add line offers for the focused sort: those it
    /// doesn't have yet.
    pub(crate) fn presets(&self) -> Vec<&'static str> {
        let Some(sort) = self.sort() else {
            return Vec::new();
        };
        let have = self.list();
        dividers::presets(sort)
            .iter()
            .copied()
            // (The same line written another way counts: 1d is 24h.)
            .filter(|p| {
                let b = self.parse(p).expect("preset");
                !have.iter().any(|h| h.same(&b))
            })
            .collect()
    }

    fn start_adding(&mut self) {
        let presets = self.presets();
        // 24h (or 70%) when it's free: the usual first line.
        let preset = presets
            .iter()
            .position(|p| *p == "24h" || *p == "70%")
            .unwrap_or(0);
        self.adding = Some(Adding {
            preset,
            text: String::new(),
        });
    }

    /// `t` added to the focused sort.
    fn with(&self, t: Breakpoint) -> Change {
        match self.sort() {
            Some(sort) => Change::Add(sort, t),
            None => Change::None,
        }
    }

    /// The focused sort's `i`th breakpoint removed.
    fn without(&self, i: usize) -> Change {
        match (self.sort(), self.list().get(i)) {
            (Some(sort), Some(b)) => Change::Remove(sort, b.clone()),
            _ => Change::None,
        }
    }

    /// The add line's Enter: the typed time, else the picked preset.
    fn add(&mut self) -> Change {
        let Some(a) = &self.adding else {
            return Change::None;
        };
        let t = if a.text.trim().is_empty() {
            match self.presets().get(a.preset) {
                Some(p) => self.parse(p).expect("preset"),
                None => {
                    self.error = Some("type one: every preset is set".into());
                    return Change::None;
                }
            }
        } else {
            match self.parse(&a.text) {
                Ok(t) => t,
                Err(e) => {
                    self.error = Some(e);
                    return Change::None;
                }
            }
        };
        if self.list().iter().any(|o| o.same(&t)) {
            self.error = Some(format!("{t} is set already"));
            return Change::None;
        }
        // (The add line stays, text and pick, until the save works.)
        self.with(t)
    }

    /// What a key does. The caller saves the change it returns (an add,
    /// a removal, a switch) and hands back the saved config (`saved`).
    pub(crate) fn key(&mut self, k: KeyEvent) -> Change {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        self.error = None;
        // The add line takes typing first.
        let n = self.presets().len().max(1);
        if let Some(a) = &mut self.adding {
            match k.code {
                KeyCode::Esc => self.adding = None,
                KeyCode::Enter => return self.add(),
                KeyCode::Backspace => {
                    a.text.pop();
                }
                KeyCode::Left if a.text.is_empty() => a.preset = a.preset.saturating_sub(1),
                KeyCode::Right if a.text.is_empty() => a.preset = (a.preset + 1).min(n - 1),
                KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => {
                    self.adding = None;
                    return self.key(k);
                }
                // (A time is short: twelve characters hold "90 minutes".)
                KeyCode::Char(c)
                    if !ctrl
                        && (c.is_ascii_alphanumeric() || c == ' ' || c == '%')
                        && a.text.chars().count() < 12 =>
                {
                    a.text.push(c)
                }
                _ => {}
            }
            let max = self.presets().len().saturating_sub(1);
            if let Some(a) = &mut self.adding {
                a.preset = a.preset.min(max);
            }
            return Change::None;
        }
        let rows = PINNED_ROW + 1;
        let len = self.list().len();
        match k.code {
            KeyCode::Esc => return Change::Close,
            KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => self.focus((self.row + 1) % rows),
            KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => {
                self.focus((self.row + rows - 1) % rows)
            }
            KeyCode::Char('n') | KeyCode::Char('p') if ctrl => {
                let down = k.code == KeyCode::Char('n');
                self.focus(if down {
                    (self.row + 1) % rows
                } else {
                    (self.row + rows - 1) % rows
                })
            }
            // The switch: any of its keys flips it.
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Char(' ')
            | KeyCode::Enter
            | KeyCode::Char('h')
            | KeyCode::Char('l')
                if self.row == 0 =>
            {
                return Change::Enabled(!self.cfg.enabled)
            }
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Char(' ')
            | KeyCode::Enter
            | KeyCode::Char('h')
            | KeyCode::Char('l')
                if self.row == PINNED_ROW =>
            {
                return Change::Pinned(!self.cfg.pinned)
            }
            KeyCode::Left | KeyCode::Char('h') => self.col = self.col.saturating_sub(1),
            KeyCode::Right | KeyCode::Char('l') => self.col = (self.col + 1).min(len),
            // (Only on a sort's row: there's nothing to add to elsewhere.)
            KeyCode::Char('+') | KeyCode::Char('a') if self.sort().is_some() => {
                self.col = len;
                self.start_adding()
            }
            KeyCode::Enter | KeyCode::Char(' ') if self.col >= len => self.start_adding(),
            KeyCode::Char('x') | KeyCode::Delete | KeyCode::Backspace if self.col < len => {
                return self.without(self.col)
            }
            _ => {}
        }
        Change::None
    }

    /// What a click in the dialog does (as `key`).
    pub(crate) fn click(&mut self, c: Click) -> Change {
        self.error = None;
        match c {
            Click::Switch(to) => {
                self.focus(0);
                let now = self.cfg.enabled;
                match to.unwrap_or(!now) {
                    v if v == now => Change::None,
                    v => Change::Enabled(v),
                }
            }
            Click::Pinned(to) => {
                self.focus(PINNED_ROW);
                let now = self.cfg.pinned;
                match to.unwrap_or(!now) {
                    v if v == now => Change::None,
                    v => Change::Pinned(v),
                }
            }
            Click::Row(r) => {
                self.focus(r);
                Change::None
            }
            Click::Chip(r, i) => {
                self.focus(r);
                self.col = i.min(self.list().len());
                Change::None
            }
            Click::Remove(r, i) => {
                self.focus(r);
                let ch = self.without(i);
                self.col = i;
                ch
            }
            Click::Add(r) => {
                let again = self.row == r && self.adding.is_some();
                self.focus(r);
                if !again {
                    self.start_adding();
                }
                Change::None
            }
            Click::Preset(i) => match self.presets().get(i) {
                Some(p) => {
                    let t = self.parse(p).expect("preset");
                    if let Some(a) = &mut self.adding {
                        a.preset = i;
                    }
                    self.with(t)
                }
                None => Change::None,
            },
            Click::Open | Click::Line | Click::PinnedLine => Change::None,
        }
    }

    /// The config as saved: shown from now on; the focus kept in range.
    pub(crate) fn saved(&mut self, cfg: DividerConfig) {
        // (On "+ add" it stays there, however many chips come before it.)
        let at_add = self.col >= self.list().len();
        self.cfg = cfg;
        let len = self.list().len();
        self.col = if at_add { len } else { self.col.min(len) };
        // (The add line's pick within the presets still free.)
        let max = self.presets().len().saturating_sub(1);
        if let Some(a) = &mut self.adding {
            a.preset = a.preset.min(max);
        }
    }
}

/// The time a row is sorted by (as the list's time column shows it):
/// None for a sort that isn't by time.
pub(crate) fn sort_time(s: &Value, sort: SortMode) -> Option<i64> {
    match sort {
        // (As the sort: created when there's none.)
        SortMode::User => s["last_user_msg_at"].as_i64().or(s["created_at"].as_i64()),
        SortMode::State => s["last_state_change_at"]
            .as_i64()
            .or(s["created_at"].as_i64()),
        SortMode::Created => s["created_at"].as_i64(),
        SortMode::Activity => updated_at(s),
        SortMode::Name | SortMode::Usage => None,
    }
}

/// Words a line of the dialog's text wraps into, at most `width` wide.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    for w in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + w.chars().count() > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(w);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// A dialog line being built: its spans and where each click lands.
#[derive(Default)]
struct Built {
    lines: Vec<Line<'static>>,
    /// (line, x from the text's left, width, what it does)
    hits: Vec<(usize, u16, u16, Click)>,
}

impl Built {
    fn line(&mut self, spans: Vec<(Span<'static>, Option<Click>)>) {
        let y = self.lines.len();
        let mut x = 0u16;
        let mut out = Vec::with_capacity(spans.len());
        for (s, c) in spans {
            let w = s.width() as u16;
            if let Some(c) = c {
                self.hits.push((y, x, w, c));
            }
            x += w;
            out.push(s);
        }
        self.lines.push(Line::from(out));
    }
    fn text(&mut self, l: Line<'static>) {
        self.lines.push(l);
    }
}

impl App {
    /// The sort the list is in: the view's, or the one a `sort:` (`o:`)
    /// token in the search sets (`SessionQuery::apply_search_text`), as
    /// the daemon sorts it. (The direction has no token.)
    pub(crate) fn list_sort(&self) -> SortMode {
        let mut q = SessionQuery {
            sort: self.sort,
            ..Default::default()
        };
        q.apply_search_text(&self.filter);
        q.sort
    }

    /// Where the list's dividers go now: the sort's breakpoints over the
    /// rows shown (the overlord's and pinned rows sit above the sort), and
    /// the pinned line under the pinned rows, in any sort. Usage has its
    /// lines only while its column shows context %.
    pub(crate) fn placed_dividers(&self) -> Vec<Placed> {
        dividers::with_pinned(self.placed_breakpoints(), self.pinned_gap())
    }

    /// Where the pinned line goes in the rows shown (`place_pinned`);
    /// None while it is off or there is no gap for it.
    pub(crate) fn pinned_gap(&self) -> Option<usize> {
        if !self.config.list.dividers.pinned_active() {
            return None;
        }
        let rows: Vec<Option<bool>> = self
            .sessions
            .iter()
            .map(|s| (!is_overlord_role(s)).then(|| s["pinned"].as_bool().unwrap_or(false)))
            .collect();
        dividers::place_pinned(&rows)
    }

    /// The sort's breakpoints placed over the rows shown.
    fn placed_breakpoints(&self) -> Vec<Placed> {
        let sort = self.list_sort();
        let points = self.config.list.dividers.active(sort, self.usage);
        if points.is_empty() {
            return Vec::new();
        }
        let values: Vec<Option<i64>> = self
            .sessions
            .iter()
            .map(|s| {
                if is_overlord_role(s) || s["pinned"].as_bool().unwrap_or(false) {
                    None
                } else if sort == SortMode::Usage {
                    Usage::from_json(&s["usage"])
                        .and_then(|u| u.context_pct())
                        .map(|p| p as i64)
                } else {
                    sort_time(s, sort)
                }
            })
            .collect();
        dividers::place(&values, rlord_core::types::now_ms(), &points, self.reverse)
    }

    /// A divider line in the list, `width` wide from the list's left
    /// padding: a few dashes, its label, dashes to the end. `lead`: dashes
    /// before the label (they line it up with the names). The pinned
    /// line has no label: dashes across.
    pub(crate) fn divider_line(p: &Placed, width: u16, lead: u16) -> Line<'static> {
        let dash = Style::default().fg(theme::divider());
        let Some(label) = p.label() else {
            return Line::styled("╌".repeat(usize::from(width)), dash);
        };
        let label = format!(" {label} ");
        let lead = usize::from(lead);
        let rest = usize::from(width).saturating_sub(lead + label.chars().count());
        Line::from(vec![
            Span::styled("╌".repeat(lead), dash),
            Span::styled(label, dash),
            Span::styled("╌".repeat(rest), dash),
        ])
    }

    /// `-`, a click on a divider, the toolbar's `┄`, `:dividers`.
    pub(crate) fn open_dividers(&mut self) {
        let sort = self.list_sort();
        self.mode = Mode::Dividers(Box::new(DividerDialog::new(
            self.config.list.dividers.clone(),
            sort,
            dividers::shown_for(sort, self.usage),
        )));
    }

    pub(crate) fn handle_dividers(&mut self, k: KeyEvent, mut d: Box<DividerDialog>) {
        let ch = d.key(k);
        if ch == Change::Close {
            return;
        }
        self.save_dividers(&mut d, ch);
        self.mode = Mode::Dividers(d);
    }

    /// A click on a divider, the toolbar's element, or in the dialog.
    pub(crate) fn click_dividers(&mut self, c: Click, right: bool) {
        match c {
            Click::Open if !right => self.open_dividers(),
            Click::Line => self.open_dividers(),
            Click::PinnedLine => {
                self.open_dividers();
                if let Mode::Dividers(d) = &mut self.mode {
                    d.focus(PINNED_ROW);
                }
            }
            Click::Open => {}
            // (A right-click in the dialog changes nothing.)
            _ if right => {}
            c => match std::mem::replace(&mut self.mode, Mode::Normal) {
                Mode::Dividers(mut d) => {
                    let ch = d.click(c);
                    self.save_dividers(&mut d, ch);
                    self.mode = Mode::Dividers(d);
                }
                other => self.mode = other,
            },
        }
    }

    /// Save a change (`list.dividers`): applied once the daemon has
    /// written it, else the dialog says why.
    fn save_dividers(&mut self, d: &mut DividerDialog, ch: Change) {
        let was_add = matches!(ch, Change::Add(..));
        let params = match ch {
            Change::None | Change::Close => return,
            Change::Enabled(on) => json!({"enabled": on}),
            Change::Pinned(on) => json!({"pinned": on}),
            Change::Add(sort, b) => json!({"sort": sort.label(), "add": [b.to_string()]}),
            Change::Remove(sort, b) => json!({"sort": sort.label(), "remove": [b.to_string()]}),
        };
        match self
            .call_raw("list.dividers", params)
            .and_then(|v| Ok(serde_json::from_value::<DividerConfig>(v)?))
        {
            Ok(cfg) => {
                // Saved: the add line has done its job.
                if was_add {
                    d.adding = None;
                }
                d.saved(cfg.clone());
                self.config.list.dividers = cfg;
                self.dirty = true;
            }
            Err(e) => d.error = Some(format!("not saved: {e:#}")),
        }
    }

    pub(crate) fn draw_dividers(&self, f: &mut Frame, d: &DividerDialog) {
        let screen = f.area();
        let w = screen.width.min(70);
        // Inside the border and padding.
        let room = usize::from(w.saturating_sub(4));
        let accent = Style::default().fg(theme::accent());
        let text = Style::default().fg(theme::text());
        let on = d.cfg.enabled;
        let mut b = Built::default();
        b.text(Line::from(""));
        for p in [
            "A dashed line where the list's rows get older than a time, and a plain one under the pinned sessions.",
            "⇅ marks the list's sort. Changes save at once.",
        ] {
            for l in wrap(p, room.saturating_sub(1)) {
                b.text(Line::styled(format!(" {l}"), theme::muted()));
            }
        }
        b.text(Line::from(""));
        let bar = |focused: bool| -> Span<'static> {
            Span::styled(if focused { "▌" } else { " " }, accent)
        };
        // Labels line up the chips (the widest is "Status change").
        const LABEL_W: usize = 16;
        let label = |focused: bool, name: &str, dim: bool| {
            Span::styled(
                format!("{name:<LABEL_W$}"),
                if focused {
                    Style::default().fg(theme::yellow()).bold()
                } else if dim {
                    theme::faint()
                } else {
                    Style::default().fg(theme::text()).bold()
                },
            )
        };
        // The switch.
        let focused = d.row == 0;
        let choice = |this: bool, word: &str| -> Span<'static> {
            if this {
                Span::styled(
                    format!(" {word} "),
                    Style::default()
                        .fg(theme::on_accent())
                        .bg(theme::accent())
                        .bold(),
                )
            } else {
                Span::styled(format!(" {word} "), theme::muted())
            }
        };
        b.line(vec![
            (bar(focused), None),
            (label(focused, "Dividers", false), Some(Click::Switch(None))),
            (choice(on, "on"), Some(Click::Switch(Some(true)))),
            (Span::raw(" "), None),
            (choice(!on, "off"), Some(Click::Switch(Some(false)))),
        ]);
        b.text(Line::from(""));
        // One row per sort: its breakpoints as chips, then "+ add". Usage
        // last, a line apart (another kind: how full, not how old).
        for (i, m) in ROWS.iter().enumerate() {
            let row = i + 1;
            let focused = d.row == row;
            if *m == SortMode::Usage {
                b.text(Line::from(""));
            }
            let mut spans = vec![(bar(focused), None)];
            // The sort's own name, capitalized; usage's row is context %.
            let name = match m {
                SortMode::Usage => "Context %".to_string(),
                m => {
                    let t = m.title();
                    let mut c = t.chars();
                    c.next()
                        .map(|f| f.to_uppercase().chain(c).collect())
                        .unwrap_or_default()
                }
            };
            let name = name.as_str();
            // (The list's sort: its name, then ⇅, as the toolbar has it.)
            if *m == d.current {
                let named = label(focused, name, !on);
                let pad = LABEL_W.saturating_sub(name.chars().count() + 2);
                spans.push((
                    Span::styled(name.to_string(), named.style),
                    Some(Click::Row(row)),
                ));
                spans.push((
                    Span::styled(
                        format!(" ⇅{}", " ".repeat(pad)),
                        Style::default().fg(theme::accent_dim()),
                    ),
                    Some(Click::Row(row)),
                ));
            } else {
                spans.push((label(focused, name, !on), Some(Click::Row(row))));
            }
            let list = d.cfg.points(*m);
            // Chips that don't fit go on to the next line, under the first
            // (so "+ add" is always there to click).
            let width =
                |v: &[(Span, Option<Click>)]| v.iter().map(|(s, _)| s.width()).sum::<usize>();
            let mut wrap_for = |spans: &mut Vec<(Span<'static>, Option<Click>)>, w: usize| {
                if width(spans) + w > room && spans.len() > 2 {
                    b.line(std::mem::replace(
                        spans,
                        vec![(Span::raw(" ".repeat(1 + LABEL_W)), None)],
                    ));
                }
            };
            for (j, t) in list.iter().enumerate() {
                let sel = focused && d.col == j && d.adding.is_none();
                let chip = if sel {
                    Style::default().fg(theme::on_accent()).bg(theme::accent())
                } else if on {
                    Style::default().fg(theme::text()).bg(theme::chip())
                } else {
                    Style::default().fg(theme::faint_c()).bg(theme::chip())
                };
                let label = format!(" {t} ");
                wrap_for(&mut spans, label.chars().count() + 2);
                spans.push((Span::styled(label, chip.bold()), Some(Click::Chip(row, j))));
                spans.push((Span::styled("× ", chip), Some(Click::Remove(row, j))));
                spans.push((Span::raw(" "), None));
            }
            let add_sel = focused && d.col >= list.len();
            wrap_for(&mut spans, 5);
            spans.push((
                Span::styled(
                    "+ add",
                    if add_sel {
                        accent.bold()
                    } else {
                        theme::faint()
                    },
                ),
                Some(Click::Add(row)),
            ));
            if *m == SortMode::Usage && width(&spans) + 28 <= room {
                spans.push((
                    Span::styled("  usage sort, context % only", theme::faint()),
                    None,
                ));
            }
            b.line(spans);
            // The add line, under its sort.
            if focused {
                if let Some(a) = &d.adding {
                    let mut spans = vec![
                        (Span::raw(" "), None),
                        (Span::raw(" ".repeat(LABEL_W)), None),
                    ];
                    for (j, p) in d.presets().iter().enumerate() {
                        let sel = a.text.is_empty() && a.preset == j;
                        spans.push((
                            Span::styled(
                                format!(" {p} "),
                                if sel {
                                    Style::default()
                                        .fg(theme::on_accent())
                                        .bg(theme::accent())
                                        .bold()
                                } else {
                                    Style::default().fg(theme::accent())
                                },
                            ),
                            Some(Click::Preset(j)),
                        ));
                        spans.push((Span::raw(" "), None));
                    }
                    let typed = [
                        (Span::styled(" or type ", theme::muted()), None),
                        (
                            Span::styled(
                                format!("{}▏", a.text),
                                if a.text.is_empty() { accent } else { text },
                            ),
                            None,
                        ),
                    ];
                    // (Too narrow for both: the typing on a line of its own.)
                    let used: usize = spans.iter().map(|(s, _)| s.width()).sum();
                    if used + 22 > room {
                        b.line(spans);
                        spans = vec![(Span::raw(" ".repeat(LABEL_W)), None)];
                    }
                    spans.extend(typed);
                    b.line(spans);
                }
            }
        }
        // The pinned line: its own on/off, a line apart (every sort).
        b.text(Line::from(""));
        let focused = d.row == PINNED_ROW;
        let pin = d.cfg.pinned;
        // (Dimmed while every divider is off: it is off too.)
        let pick = |this: bool, word: &str| -> Span<'static> {
            if this && on {
                choice(true, word)
            } else if this {
                Span::styled(format!(" {word} "), theme::faint().bold())
            } else {
                choice(false, word)
            }
        };
        let mut spans = vec![
            (bar(focused), None),
            (
                label(focused, "Pinned line", !on),
                Some(Click::Pinned(None)),
            ),
            (pick(pin, "on"), Some(Click::Pinned(Some(true)))),
            (Span::raw(" "), None),
            (pick(!pin, "off"), Some(Click::Pinned(Some(false)))),
        ];
        // (Shorter when narrow; none when even that doesn't fit.)
        let used: usize = spans.iter().map(|(s, _)| s.width()).sum();
        if let Some(t) = ["  under pinned ones, any sort", "  any sort"]
            .into_iter()
            .find(|t| used + t.chars().count() <= room)
        {
            spans.push((Span::styled(t, theme::faint()), None));
        }
        b.line(spans);
        if !on {
            b.text(Line::styled(
                " Off: no line in any sort (each keeps its times).",
                theme::faint(),
            ));
        } else if dividers::key(d.current).is_none() {
            b.text(Line::styled(
                format!(
                    " The list is sorted by {}: {}.",
                    d.current.title(),
                    if pin {
                        "only the pinned line there"
                    } else {
                        "no lines there"
                    }
                ),
                theme::faint(),
            ));
        }
        b.text(Line::from(""));
        let hints: Vec<(&str, &str, Cap)> = if d.adding.is_some() {
            vec![
                ("enter", "add", Cap::Context),
                ("←→", "pick", Cap::Global),
                ("esc", "back", Cap::Global),
            ]
        } else if d.row == 0 || d.row == PINNED_ROW {
            // (The pinned line while every divider is off: it stays off
            // whatever its own switch says.)
            let what = match (d.row == 0, on, d.cfg.pinned) {
                (false, false, _) => "switch (all dividers off)",
                (true, true, _) | (false, true, true) => "turn off",
                _ => "turn on",
            };
            vec![
                ("space", what, Cap::Context),
                ("↑↓", "row", Cap::Global),
                ("esc", "close", Cap::Global),
            ]
        } else {
            vec![
                ("+", "add", Cap::Context),
                ("x", "remove", Cap::Context),
                ("←→", "pick", Cap::Global),
                ("↑↓", "row", Cap::Global),
                ("esc", "close", Cap::Global),
            ]
        };
        // (Indented one, as the rest of the text.)
        let mut spans = vec![Span::raw(" ")];
        for (k, l, cap) in hints {
            spans.extend(keycap(k, l, cap));
        }
        b.text(Line::from(spans));
        if let Some(e) = &d.error {
            for l in wrap(e, room.saturating_sub(1)) {
                b.text(Line::styled(
                    format!(" {l}"),
                    Style::default().fg(theme::red()),
                ));
            }
        }
        let area = newform::centered(screen, w, b.lines.len() as u16 + 2);
        f.render_widget(Clear, area);
        self.modal_hits(screen, area, &b.lines);
        let (x0, y0) = (area.x + 2, area.y + 1);
        for (line, x, w, c) in &b.hits {
            let y = y0 + *line as u16;
            if y + 1 < area.bottom() {
                let x = x0 + x;
                let w = (*w).min(area.right().saturating_sub(2).saturating_sub(x));
                self.hits
                    .add(Rect::new(x, y, w, 1), mouse::Hit::Dividers(*c));
            }
        }
        f.render_widget(
            Paragraph::new(b.lines).block(theme::modal("┄ List dividers")),
            area,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use rlord_core::dividers::Threshold;

    /// The sorts by time: every row of the dialog but usage's.
    const SORTS: [SortMode; 4] = [ROWS[0], ROWS[1], ROWS[2], ROWS[3]];

    const H: i64 = 3_600_000;

    /// The overlord's row, a pinned session (old), then sessions `hours`
    /// ago (every time of theirs), in the order given (the daemon's).
    fn timed(hours: &[i64]) -> App {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        let now = rlord_core::types::now_ms();
        app.sessions = vec![
            json!({"id": "o", "name": "overlord", "role": "overlord", "status": "idle",
                   "agent": "claude", "tags": [], "archived_at": null}),
            json!({"id": "p", "name": "pinned-old", "status": "idle", "agent": "claude",
                   "pinned": true, "tags": ["web"], "archived_at": null,
                   "created_at": now - 400 * H, "last_agent_msg_at": now - 300 * H}),
        ];
        app.sessions.extend(hours.iter().enumerate().map(|(i, h)| {
            let t = now - h * H;
            json!({"id": format!("s{i}"), "name": format!("sess-{i}"), "status": "idle",
                   "agent": "claude", "tags": ["web"], "archived_at": null,
                   "created_at": t, "last_agent_msg_at": t, "last_user_msg_at": t,
                   "last_state_change_at": t})
        }));
        app.overlord_rows = 1;
        app.all = app.sessions.clone();
        app.table.select(Some(2));
        app
    }

    fn drawn_at(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    fn drawn(app: &mut App) -> Vec<String> {
        drawn_at(app, 150, 34)
    }

    /// Where `text` is on screen (its first cell).
    fn find(rows: &[String], text: &str) -> Option<(u16, u16)> {
        rows.iter().enumerate().find_map(|(y, r)| {
            r.find(text)
                .map(|b| (r[..b].chars().count() as u16, y as u16))
        })
    }

    fn at(rows: &[String], text: &str) -> (u16, u16) {
        find(rows, text).unwrap_or_else(|| panic!("{text:?} not on screen:\n{}", rows.join("\n")))
    }

    /// The column of `text` in row `y`.
    fn x_in(rows: &[String], y: u16, text: &str) -> u16 {
        let r = &rows[usize::from(y)];
        let b = r
            .find(text)
            .unwrap_or_else(|| panic!("{text:?} not in {r}"));
        r[..b].chars().count() as u16
    }

    /// The labels of the lines drawn in the list, top to bottom.
    fn lines(rows: &[String]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| {
                let i = r.find("╌ ")? + "╌ ".len();
                let end = r[i..].find(" ╌")? + i;
                Some(r[i..end].to_string())
            })
            .collect()
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn press(app: &mut App, c: KeyCode) {
        app.handle_key(key(c), &mut handler_term()).unwrap();
    }

    fn click(app: &mut App, (x, y): (u16, u16), right: bool) {
        let button = if right {
            MouseButton::Right
        } else {
            MouseButton::Left
        };
        let m = MouseEvent {
            kind: MouseEventKind::Down(button),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse(m, &mut handler_term()).unwrap();
    }

    fn set(app: &mut App, sort: SortMode, list: &[&str]) {
        let list = list
            .iter()
            .map(|s| Breakpoint::parse_for(sort, s).unwrap())
            .collect();
        app.config.list.dividers.set_points(sort, list).unwrap();
    }

    fn dialog(app: &App) -> &DividerDialog {
        match &app.mode {
            Mode::Dividers(d) => d,
            _ => panic!("the dialog isn't open"),
        }
    }

    /// The default: last message, lines at 24 hours and a week (only the
    /// first has rows past it here), in the gap between the rows, not a
    /// row of its own. Moving, row numbers and the count
    /// pass over it; the mouse finds the rows under it where they are.
    #[test]
    fn a_divider_sits_between_rows_and_is_no_row() {
        let mut app = timed(&[1, 3, 30, 50]);
        let rows = drawn(&mut app);
        assert_eq!(lines(&rows), ["older than 24 hours"]);
        let (lx, ly) = at(&rows, "older than 24 hours");
        assert_eq!(at(&rows, "sess-1").1 + 1, ly);
        assert_eq!(at(&rows, "sess-2").1, ly + 1);
        // Numbered on: sess-2 is the 4th of the fleet.
        let below = &rows[usize::from(ly) + 1];
        assert!(below.contains("  4  "), "{below}");
        assert!(at(&rows, "Sessions  6").1 < ly);
        assert_eq!(app.hits.at(lx, ly), Some(mouse::Hit::Dividers(Click::Line)));
        let (x, y) = at(&rows, "sess-2");
        assert_eq!(app.hits.at(x, y), Some(mouse::Hit::Row(4)));
        // j from the row above the line lands on the row below it; k back.
        app.table.select(Some(3));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.table.selected(), Some(4));
        press(&mut app, KeyCode::Char('k'));
        assert_eq!(app.table.selected(), Some(3));
        // A click on the line, either button, opens the settings.
        click(&mut app, (lx, ly), false);
        assert!(matches!(app.mode, Mode::Dividers(_)));
        app.mode = Mode::Normal;
        drawn(&mut app);
        click(&mut app, (lx, ly), true);
        assert!(matches!(app.mode, Mode::Dividers(_)));
        // Rows past a week: its line too, under the 24-hour one.
        let mut app = timed(&[1, 30, 200]);
        assert_eq!(
            lines(&drawn(&mut app)),
            ["older than 24 hours", "older than 1 week"]
        );
    }

    /// Each sort by time has its own times; name and usage have none.
    #[test]
    fn each_time_sort_draws_its_own() {
        for sort in SORTS {
            let mut app = timed(&[1, 30]);
            for m in SORTS {
                set(&mut app, m, &[]);
            }
            set(&mut app, sort, &["1d"]);
            app.sort = sort;
            assert_eq!(lines(&drawn(&mut app)), ["older than 1 day"], "{sort:?}");
            for other in SORTS.iter().filter(|o| **o != sort) {
                app.sort = *other;
                assert!(lines(&drawn(&mut app)).is_empty(), "{other:?}");
            }
        }
        // Last prompt has lines by default too.
        let mut app = timed(&[1, 30]);
        app.sort = SortMode::User;
        assert_eq!(lines(&drawn(&mut app)), ["older than 24 hours"]);
        for sort in [SortMode::Name, SortMode::Usage] {
            app.sort = sort;
            assert!(lines(&drawn(&mut app)).is_empty(), "{sort:?}");
        }
        // Switched off: none anywhere (the times kept).
        app.sort = SortMode::Activity;
        app.config.list.dividers.enabled = false;
        assert!(lines(&drawn(&mut app)).is_empty());
        assert_eq!(app.config.list.dividers.activity.len(), 2);
    }

    /// Sorted by usage, a line where rows get less full than a context %:
    /// only while the Usage column shows context (off by default).
    #[test]
    fn the_usage_sort_splits_by_context() {
        let mut app = timed(&[1, 2, 3]);
        // Fullest first, as the daemon sorts them (200k window).
        for (s, ctx) in app.sessions[2..].iter_mut().zip([180_000, 150_000, 40_000]) {
            s["usage"] = json!({"turns": 3, "tokens": 9, "context": ctx, "window": 200_000});
        }
        app.sort = SortMode::Usage;
        app.usage = UsageMetric::Context;
        assert!(lines(&drawn(&mut app)).is_empty(), "off by default");
        set(&mut app, SortMode::Usage, &["70%"]);
        let rows = drawn(&mut app);
        assert_eq!(lines(&rows), ["70% full or less"]);
        assert_eq!(at(&rows, "70% full or less").1 + 1, at(&rows, "sess-2").1);
        assert!(find(&rows, "┄ 70%").is_some());
        // Least used first: said for the fuller rows below.
        app.sessions[2..].reverse();
        app.reverse = true;
        assert_eq!(lines(&drawn(&mut app)), ["over 70% full"]);
        // Turns or tokens in the column: no line, no times in the
        // toolbar (a plain `┄` for the pinned line; none with that off).
        app.usage = UsageMetric::Turns;
        let rows = drawn(&mut app);
        assert!(lines(&rows).is_empty());
        assert!(find(&rows, "┄ 70%").is_none() && find(&rows, "┄ off").is_none());
        assert!(find(&rows, "┄").is_some());
        app.config.list.dividers.pinned = false;
        assert!(find(&drawn(&mut app), "┄").is_none());
    }

    #[test]
    fn several_lines_and_the_edges() {
        let mut app = timed(&[1, 30, 100, 200]);
        set(&mut app, SortMode::Activity, &["24h", "3d"]);
        assert_eq!(
            lines(&drawn(&mut app)),
            ["older than 24 hours", "older than 3 days"]
        );
        // Oldest first: the same gaps, said for the rows below.
        let mut app = timed(&[200, 100, 30, 1]);
        app.reverse = true;
        set(&mut app, SortMode::Activity, &["24h", "3d"]);
        assert_eq!(
            lines(&drawn(&mut app)),
            ["newer than 3 days", "newer than 24 hours"]
        );
        // Every row on one side (the pinned row doesn't count), or none.
        for hours in [&[1, 2][..], &[30, 40], &[]] {
            let mut app = timed(hours);
            assert!(lines(&drawn(&mut app)).is_empty(), "{hours:?}");
        }
        // A filtered list: placed among what is shown.
        let mut app = timed(&[1, 2, 30, 40]);
        app.sessions
            .retain(|s| s["name"] != "sess-1" && s["name"] != "sess-2");
        let rows = drawn(&mut app);
        assert_eq!(
            at(&rows, "older than 24 hours").1 + 1,
            at(&rows, "sess-3").1
        );
    }

    /// The groups tab lists a group's sessions in the same order: its
    /// lines are drawn there too.
    #[test]
    fn the_groups_tab_has_them_too() {
        let mut app = timed(&[1, 30]);
        app.tab = Tab::Groups;
        app.all = app.sessions[1..].to_vec();
        app.overlord_rows = 0;
        app.regroup();
        app.group_focus = false;
        let rows = drawn(&mut app);
        assert_eq!(lines(&rows), ["older than 24 hours"]);
        // (The preview's title names the selected session too: the row.)
        let y = usize::from(at(&rows, "older than 24 hours").1);
        assert!(rows[y - 1].contains("sess-0"), "{}", rows[y - 1]);
        assert!(rows[y + 1].contains("sess-1"), "{}", rows[y + 1]);
    }

    /// The list row of session `name` (its agent marker, then the name:
    /// not the preview's title or the details).
    fn row_y(rows: &[String], name: &str) -> u16 {
        at(rows, &format!("✻  {name} ")).1
    }

    /// Whether the row under `name` is the next row (no line between).
    fn next_row(rows: &[String], name: &str, next: &str) -> bool {
        row_y(rows, name) + 1 == row_y(rows, next)
    }

    /// Whether a plain line (dashes across, no label) is right under
    /// `name` in the list.
    fn plain_under(rows: &[String], name: &str) -> bool {
        let r = &rows[usize::from(row_y(rows, name)) + 1];
        // (In the list's box, whichever pane it is.)
        r.split('│').any(|seg| {
            let seg = seg.trim();
            seg.chars().count() > 30 && seg.chars().all(|c| c == '╌')
        })
    }

    /// The pinned line: plain dashes between the pinned rows and the
    /// rest, in every sort, name and usage too; not a row.
    #[test]
    fn a_plain_line_parts_the_pinned_from_the_rest() {
        for sort in [
            SortMode::Activity,
            SortMode::User,
            SortMode::State,
            SortMode::Created,
            SortMode::Name,
            SortMode::Usage,
        ] {
            let mut app = timed(&[1, 30]);
            app.sort = sort;
            let rows = drawn(&mut app);
            assert!(
                plain_under(&rows, "pinned-old"),
                "{sort:?}:\n{}",
                rows.join("\n")
            );
            assert_eq!(
                row_y(&rows, "pinned-old") + 2,
                row_y(&rows, "sess-0"),
                "{sort:?}"
            );
        }
        // With the age lines: each in its own gap.
        let mut app = timed(&[1, 30]);
        let rows = drawn(&mut app);
        assert_eq!(lines(&rows), ["older than 24 hours"]);
        assert!(plain_under(&rows, "pinned-old"));
        // A click on it opens the settings on its own row; j steps over
        // it.
        let (x, y) = at(&rows, "pinned-old");
        assert_eq!(
            app.hits.at(x, y + 1),
            Some(mouse::Hit::Dividers(Click::PinnedLine))
        );
        click(&mut app, (x, y + 1), false);
        assert_eq!(dialog(&app).row, PINNED_ROW);
        app.mode = Mode::Normal;
        app.table.select(Some(1));
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.table.selected(), Some(2));
        // Off (its own switch, or every divider): none.
        app.config.list.dividers.pinned = false;
        let rows = drawn(&mut app);
        assert!(next_row(&rows, "pinned-old", "sess-0"));
        assert_eq!(lines(&rows), ["older than 24 hours"], "the others stay");
        app.config.list.dividers.pinned = true;
        app.config.list.dividers.enabled = false;
        assert!(next_row(&drawn(&mut app), "pinned-old", "sess-0"));
    }

    /// Only with pinned and unpinned rows both shown: a filter that leaves
    /// one kind draws none; one that leaves both, between them.
    #[test]
    fn the_pinned_line_follows_what_is_shown() {
        // No pinned row shown: none (the overlord's rule only).
        let mut app = timed(&[1, 2]);
        app.sessions.retain(|s| s["id"] != "p");
        let rows = drawn(&mut app);
        assert!(!rows.iter().any(|r| r.contains("pinned-old")));
        assert!(next_row(&rows, "sess-0", "sess-1"));
        // Only pinned rows shown (every row pinned): none.
        let mut app = timed(&[1, 30]);
        for s in &mut app.sessions[2..] {
            s["pinned"] = json!(true);
        }
        let rows = drawn(&mut app);
        assert!(next_row(&rows, "pinned-old", "sess-0"));
        assert!(next_row(&rows, "sess-0", "sess-1"));
        // Filtered, both kinds left: between them.
        let mut app = timed(&[1, 2, 30]);
        app.sessions[2]["pinned"] = json!(true);
        app.filter = "sess".into();
        app.overlord_rows = 0;
        app.sessions.retain(|s| s["id"] != "o" && s["id"] != "p");
        let rows = drawn(&mut app);
        assert!(plain_under(&rows, "sess-0"));
        assert_eq!(lines(&rows), ["older than 24 hours"]);
        assert_eq!(row_y(&rows, "sess-1") + 2, row_y(&rows, "sess-2"));
        // The groups tab: a group's rows keep the order, pinned first.
        let mut app = timed(&[1, 30]);
        app.tab = Tab::Groups;
        app.all = app.sessions[1..].to_vec();
        app.overlord_rows = 0;
        app.regroup();
        app.group_focus = false;
        assert!(plain_under(&drawn(&mut app), "pinned-old"));
    }

    /// The dialog's pinned row: its keys and a click switch the line,
    /// saved at once like the rest.
    #[test]
    fn the_dialog_switches_the_pinned_line() {
        let mut app = timed(&[1, 30]);
        let mut saved = serde_json::to_value(DividerConfig::default()).unwrap();
        saved["pinned"] = json!(false);
        app.rpc.answers.insert("list.dividers".into(), saved);
        app.open_dividers();
        // Up from the first sort wraps past the switch to the last row.
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Up);
        assert_eq!(dialog(&app).row, PINNED_ROW);
        assert_eq!(dialog(&app).sort(), None);
        // + adds nothing there.
        press(&mut app, KeyCode::Char('+'));
        assert!(dialog(&app).adding.is_none());
        assert!(calls(&app).is_empty());
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(calls(&app).last().unwrap(), &json!({"pinned": false}));
        assert!(!app.config.list.dividers.pinned);
        // By mouse: its "on".
        let rows = drawn(&mut app);
        let (_, y) = at(&rows, "Pinned line");
        click(&mut app, (x_in(&rows, y, " on "), y), false);
        assert_eq!(calls(&app).last().unwrap(), &json!({"pinned": true}));
        // A click sets what it says: "off" while off sends nothing; the
        // label flips it.
        let n = calls(&app).len();
        click(&mut app, (x_in(&rows, y, " off "), y), false);
        assert_eq!(calls(&app).len(), n, "off already");
        click(&mut app, (x_in(&rows, y, "Pinned line"), y), false);
        assert_eq!(calls(&app).last().unwrap(), &json!({"pinned": true}));
        // The switch the same way: its "on" while on sends nothing.
        let (_, sy) = at(&rows, "Dividers ");
        let n = calls(&app).len();
        click(&mut app, (x_in(&rows, sy, " on "), sy), false);
        assert_eq!(calls(&app).len(), n);
        assert_eq!(dialog(&app).row, 0);
        // Down from the switch to the first sort; up wraps to the pinned
        // row.
        press(&mut app, KeyCode::Up);
        assert_eq!(dialog(&app).row, PINNED_ROW);
        press(&mut app, KeyCode::Down);
        assert_eq!(dialog(&app).row, 0);
        // Every divider off: the pinned row's hint says so.
        press(&mut app, KeyCode::Up);
        let Mode::Dividers(d) = &mut app.mode else {
            panic!("the dialog isn't open")
        };
        d.cfg.enabled = false;
        assert!(find(&drawn(&mut app), "all dividers off").is_some());
    }

    /// Its key, the toolbar's `┄ 24h` and `:dividers` open the dialog on
    /// the list's sort; esc or a click outside closes it.
    #[test]
    fn the_key_and_the_toolbar_open_the_dialog() {
        let mut app = timed(&[1, 30]);
        assert!(app.keys.action(&key(KeyCode::Char('-'))) == Some(Action::Dividers));
        press(&mut app, KeyCode::Char('-'));
        let d = dialog(&app);
        assert_eq!((d.row, d.sort()), (1, Some(SortMode::Activity)));
        let rows = drawn(&mut app);
        assert!(find(&rows, "Last message ⇅").is_some());
        click(&mut app, (0, 33), false);
        assert!(matches!(app.mode, Mode::Normal));
        // The toolbar shows the sort's times, and opens it.
        let rows = drawn(&mut app);
        let (x, y) = at(&rows, "┄ 24h 1w");
        click(&mut app, (x + 2, y), false);
        assert!(matches!(app.mode, Mode::Dividers(_)));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));
        // On a sort with none: a plain `┄` while the pinned line is on
        // (by name too, and a click opens it); `┄ off` without it, and
        // by name nothing.
        app.sort = SortMode::State;
        let rows = drawn(&mut app);
        assert!(find(&rows, "┄").is_some() && find(&rows, "┄ off").is_none());
        app.sort = SortMode::Name;
        let rows = drawn(&mut app);
        click(&mut app, at(&rows, "┄"), false);
        assert!(matches!(app.mode, Mode::Dividers(_)));
        app.mode = Mode::Normal;
        app.config.list.dividers.pinned = false;
        assert!(find(&drawn(&mut app), "┄").is_none());
        app.sort = SortMode::State;
        assert!(find(&drawn(&mut app), "┄ off").is_some());
        app.config.list.dividers.pinned = true;
        // On, but no pinned line drawn (no pinned row shown): as without
        // it, `┄ off` on a time sort, nothing by name.
        app.sessions.retain(|s| s["id"] != "p");
        assert!(find(&drawn(&mut app), "┄ off").is_some());
        app.sort = SortMode::Name;
        assert!(find(&drawn(&mut app), "┄").is_none());
        // On a sort without lines (name; usage without context %) the
        // dialog opens on the pinned line's row.
        app.open_dividers();
        assert_eq!(dialog(&app).row, PINNED_ROW);
        assert!(find(&drawn(&mut app), "sorted by name: only the pinned line").is_some());
        app.mode = Mode::Normal;
        app.sort = SortMode::Usage;
        app.open_dividers();
        assert_eq!(dialog(&app).row, PINNED_ROW);
        app.mode = Mode::Normal;
        app.usage = UsageMetric::Context;
        app.open_dividers();
        assert_eq!(dialog(&app).sort(), Some(SortMode::Usage));
    }

    fn calls(app: &App) -> Vec<Value> {
        app.rpc
            .calls
            .iter()
            .filter(|(m, _)| m == "list.dividers")
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// Each change is saved at once (`list.dividers`) and applied once
    /// saved; a failure is said in the dialog and changes nothing.
    #[test]
    fn the_dialog_saves_each_change_by_key() {
        let mut app = timed(&[1, 30]);
        let saved = json!({"enabled": true, "activity": ["1h", "24h"], "user": [],
                           "state": [], "created": [], "usage": []});
        app.rpc.answers.insert("list.dividers".into(), saved);
        app.open_dividers();
        // + opens the presets (24h and 1w are set: the first free one,
        // 1h), enter adds it.
        press(&mut app, KeyCode::Char('+'));
        assert_eq!(dialog(&app).presets(), ["1h", "4h", "3d"]);
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            calls(&app).last().unwrap(),
            &json!({"sort": "updated", "add": ["1h"]})
        );
        assert_eq!(app.config.list.dividers.activity.len(), 2);
        // A typed time, refused: said, nothing sent.
        press(&mut app, KeyCode::Char('a'));
        for c in "5 parsecs".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert!(dialog(&app)
            .error
            .as_deref()
            .unwrap()
            .contains("isn't a time"));
        assert_eq!(calls(&app).len(), 1);
        press(&mut app, KeyCode::Esc);
        assert!(
            matches!(app.mode, Mode::Dividers(_)),
            "esc leaves the add line"
        );
        // ← to the first chip, x removes it.
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Left);
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(
            calls(&app).last().unwrap(),
            &json!({"sort": "updated", "remove": ["1h"]})
        );
        // Down to the next sort; up past the first to the switch: space
        // turns them all off.
        press(&mut app, KeyCode::Down);
        assert_eq!(dialog(&app).sort(), Some(SortMode::User));
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Up);
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(calls(&app).last().unwrap(), &json!({"enabled": false}));
        // The daemon refuses: the dialog says so; the list is unchanged.
        app.rpc
            .failures
            .insert("list.dividers".into(), ("can't write".into(), None));
        let before = app.config.list.dividers.clone();
        press(&mut app, KeyCode::Char(' '));
        assert!(dialog(&app).error.as_deref().unwrap().contains("not saved"));
        assert_eq!(app.config.list.dividers, before);
        // Esc closes it.
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, Mode::Normal));
    }

    /// Everything in the dialog can be clicked: a sort's "+ add", a
    /// preset, a chip's ×, the switch.
    #[test]
    fn the_dialog_works_by_mouse() {
        let mut app = timed(&[1, 30]);
        app.rpc.answers.insert(
            "list.dividers".into(),
            json!({"enabled": true, "activity": ["24h"], "user": ["4h"], "state": [],
                   "created": []}),
        );
        app.open_dividers();
        let rows = drawn(&mut app);
        let (_, y) = at(&rows, "Last prompt");
        click(&mut app, (x_in(&rows, y, "+ add"), y), false);
        let d = dialog(&app);
        assert_eq!((d.sort(), d.adding.is_some()), (Some(SortMode::User), true));
        let rows = drawn(&mut app);
        let (x, y) = at(&rows, " 4h ");
        click(&mut app, (x + 1, y), false);
        assert_eq!(
            calls(&app).last().unwrap(),
            &json!({"sort": "user", "add": ["4h"]})
        );
        assert_eq!(app.config.list.dividers.user.len(), 1);
        // The chip's × removes it.
        let rows = drawn(&mut app);
        let (_, y) = at(&rows, "Last prompt");
        click(&mut app, (x_in(&rows, y, "4h ×") + 3, y), false);
        assert_eq!(
            calls(&app).last().unwrap(),
            &json!({"sort": "user", "remove": ["4h"]})
        );
        // Usage's row takes percentages.
        let rows = drawn(&mut app);
        let (_, y) = at(&rows, "Context %");
        click(&mut app, (x_in(&rows, y, "+ add"), y), false);
        let rows = drawn(&mut app);
        click(&mut app, at(&rows, " 70% "), false);
        assert_eq!(
            calls(&app).last().unwrap(),
            &json!({"sort": "usage", "add": ["70%"]})
        );
        // The switch.
        let rows = drawn(&mut app);
        click(&mut app, at(&rows, " off "), false);
        assert_eq!(calls(&app).last().unwrap(), &json!({"enabled": false}));
        assert!(matches!(app.mode, Mode::Dividers(_)));
    }

    /// A change made elsewhere (another TUI, the overlord) is drawn at
    /// once, in the list and an open dialog.
    #[test]
    fn a_pushed_change_is_drawn() {
        let mut app = timed(&[1, 30, 200]);
        app.open_dividers();
        app.handle_ui_cmd(json!({"cmd": "list_dividers", "by": "overlord",
            "dividers": {"enabled": true, "activity": ["1w"], "user": [], "state": [],
                         "created": []}}));
        assert_eq!(dialog(&app).cfg.activity, [Threshold::parse("1w").unwrap()]);
        assert!(app.status_line.contains("overlord"));
        app.mode = Mode::Normal;
        assert_eq!(lines(&drawn(&mut app)), ["older than 1 week"]);
    }

    /// At a phone's width the dialog still shows every row and its keys;
    /// the add line puts the typing under the presets.
    #[test]
    fn the_dialog_fits_a_narrow_screen() {
        let mut app = timed(&[1, 30]);
        app.open_dividers();
        press(&mut app, KeyCode::Char('+'));
        press(&mut app, KeyCode::Char('9'));
        let rows = drawn_at(&mut app, 44, 30);
        for t in [
            "Last message ⇅",
            "Last prompt",
            "Status change",
            "Created",
            "Context %",
            "Pinned line",
            "or type 9▏",
            "esc",
        ] {
            assert!(find(&rows, t).is_some(), "{t}:\n{}", rows.join("\n"));
        }
    }

    /// Many chips at a phone's width wrap onto a second line under the
    /// first; "+ add" stays on screen, in the box, and clickable.
    #[test]
    fn many_chips_wrap_and_add_stays_reachable() {
        let mut app = timed(&[1, 30]);
        set(
            &mut app,
            SortMode::Activity,
            &["1h", "4h", "24h", "3d", "1w"],
        );
        app.open_dividers();
        let rows = drawn_at(&mut app, 44, 30);
        let (_, y) = at(&rows, "Last message");
        let next = &rows[usize::from(y) + 1];
        assert!(
            next.contains("1w ×") && next.contains("+ add"),
            "{}",
            rows.join("\n")
        );
        assert!(next.trim_end().ends_with('│'), "inside the box: {next}");
        let x = x_in(&rows, y + 1, "+ add");
        assert_eq!(
            app.hits.at(x, y + 1),
            Some(mouse::Hit::Dividers(Click::Add(1)))
        );
        // Every chip still clickable, the wrapped one too.
        let x = x_in(&rows, y + 1, "1w ×");
        assert_eq!(
            app.hits.at(x + 1, y + 1),
            Some(mouse::Hit::Dividers(Click::Chip(1, 4)))
        );
    }

    /// A change from elsewhere that takes presets away keeps the add
    /// line's pick on one that is still there.
    #[test]
    fn the_add_line_pick_stays_in_range() {
        let mut app = timed(&[1, 30]);
        app.open_dividers();
        press(&mut app, KeyCode::Char('+'));
        press(&mut app, KeyCode::Right);
        press(&mut app, KeyCode::Right);
        assert_eq!(dialog(&app).adding.as_ref().unwrap().preset, 2);
        app.handle_ui_cmd(json!({"cmd": "list_dividers", "dividers": {"enabled": true,
            "activity": ["1h", "4h", "24h", "1w"], "user": [], "state": [], "created": [],
            "usage": []}}));
        let d = dialog(&app);
        assert_eq!(d.presets(), ["3d"]);
        assert_eq!(d.adding.as_ref().unwrap().preset, 0);
    }

    /// A header click compares with the sort the list is in: with a
    /// `sort:created` token, clicking the time column flips its direction.
    #[test]
    fn a_header_click_follows_the_sort_token() {
        let mut app = timed(&[1, 30]);
        app.filter = "sort:created".into();
        let rows = drawn(&mut app);
        let (x, y) = at(&rows, "Created ▼");
        click(&mut app, (x, y), false);
        assert!(app.reverse, "flipped, not switched");
        // The toolbar says what the list is sorted by.
        assert!(find(&drawn(&mut app), "⇅ created ▲").is_some());
    }

    /// A save that fails keeps the add line as it was (to try again);
    /// one that works closes it. A right-click in the dialog does nothing.
    #[test]
    fn the_add_line_stays_until_saved() {
        let mut app = timed(&[1, 30]);
        app.rpc
            .failures
            .insert("list.dividers".into(), ("can't write".into(), None));
        app.open_dividers();
        press(&mut app, KeyCode::Char('+'));
        for c in "90m".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        let d = dialog(&app);
        assert!(d.error.as_deref().unwrap().contains("not saved"));
        assert_eq!(d.adding.as_ref().unwrap().text, "90m");
        app.rpc.failures.clear();
        app.rpc.answers.insert(
            "list.dividers".into(),
            json!({"enabled": true, "activity": ["90m", "24h", "1w"], "user": [],
                   "state": [], "created": [], "usage": []}),
        );
        press(&mut app, KeyCode::Enter);
        assert!(dialog(&app).adding.is_none());
        // A right-click on the switch: nothing sent, nothing changed.
        let rows = drawn(&mut app);
        let n = calls(&app).len();
        click(&mut app, at(&rows, " off "), true);
        assert_eq!(calls(&app).len(), n);
        assert!(app.config.list.dividers.enabled);
    }

    /// `+` on the switch row adds nothing (no add line there).
    #[test]
    fn plus_on_the_switch_does_nothing() {
        let mut app = timed(&[1, 30]);
        app.open_dividers();
        press(&mut app, KeyCode::Up);
        assert_eq!(dialog(&app).row, 0);
        press(&mut app, KeyCode::Char('+'));
        press(&mut app, KeyCode::Char('a'));
        assert!(dialog(&app).adding.is_none());
        assert!(calls(&app).is_empty());
    }

    /// A `sort:` token in the search sorts the list: its lines, its
    /// toolbar element and the dialog follow it, not the view's sort.
    #[test]
    fn a_sort_token_in_the_search_is_the_sort() {
        let mut app = timed(&[1, 30]);
        set(&mut app, SortMode::Activity, &[]);
        set(&mut app, SortMode::Created, &["1d"]);
        app.filter = "sort:created".into();
        let rows = drawn(&mut app);
        assert_eq!(lines(&rows), ["older than 1 day"]);
        assert!(find(&rows, "┄ 1d").is_some());
        app.open_dividers();
        assert_eq!(dialog(&app).sort(), Some(SortMode::Created));
        app.mode = Mode::Normal;
        app.filter = "o:name".into();
        assert!(lines(&drawn(&mut app)).is_empty());
    }
}
