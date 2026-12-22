//! `rlord overlay`: the overlord as an overlay. It runs inside a tmux popup
//! (`display-popup`) over whatever the user is looking at — an agent session
//! or the rlord list — and draws the overlord's live pane, forwarding every
//! keystroke to it. The overlord's tmux window is sized to the popup, so the
//! agent lays itself out for exactly the space it's shown in.
//!
//! Option-O (or Option-D) closes it: inside a popup, keys reach this program
//! rather than tmux's key table, so the key that opened it closes it.
//!
//! With more than one agent installed, the top row is a switcher: each
//! agent's marker, the active overlord's highlighted. A click on one, or
//! the switch key (`[tmux] overlord_switch`, Option-S), makes that agent's
//! overlord the active one and shows its pane instead, without closing
//! the overlay (`View`, `SwitchBar`).
//!
//! The top row ends in a close button (`CLOSE`): a click on it closes the
//! overlay as the key does. tmux swallows clicks outside a popup, so the
//! status bar's hints can't be clicked while it is up; this is the mouse
//! way out.
//!
//! The overlay is the terminal's screen for the overlord. While a browser
//! or a phone controls the overlord's pane (the daemon's `control`), the
//! overlay is a viewer: it pins nothing, draws the frame it captures as it
//! is, says who controls it, and sends no keys but its own (close, switch,
//! and the take key, `[tmux] take`, which takes the pane over).
//!
//! tmux sizes a popup once, when it opens, and can't resize an open one.
//! So the overlay watches its terminal's size (`--client`, read with each
//! frame's capture): once a change has held still for `RESIZE_QUIET`, it
//! leaves copy mode as it does on closing and asks the daemon to open it
//! again at the configured size (`ui.overlay.reopen`, `ResizeWatch`).

use std::sync::mpsc;
use std::time::{Duration, Instant};

use ansi_to_tui::IntoText;
use anyhow::Result;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::style::{Color, Stylize};
use ratatui::text::{Line, Text};
use ratatui::widgets::Paragraph;
use serde_json::json;

use rlord_core::paths;
use rlord_core::tmux;
use rlord_daemon::client_call;
use rlord_daemon::overlord;

/// Frame interval: how often the overlord's pane is re-captured.
const FRAME_MS: u64 = 40;

/// How often the overlay asks who controls the overlord's pane.
const CONTROL_EVERY: Duration = Duration::from_millis(500);

/// The overlord's `control` (null: free, or the terminal's).
fn control_now() -> serde_json::Value {
    client_call(
        &paths::socket_path(),
        "control.get",
        json!({"target": "overlord"}),
    )
    .map(|v| v["control"].clone())
    .unwrap_or_default()
}

/// The viewer's line when another screen controls the pane: "Controlled
/// by <name> · <take key> to take over". None: this terminal may type.
fn viewer_line(c: &serde_json::Value, take: &str) -> Option<String> {
    let holder = c["holder"].as_str()?;
    if holder == "terminal" {
        return None;
    }
    let name = c["name"]
        .as_str()
        .filter(|n| !n.is_empty())
        .unwrap_or("another screen");
    let away = if c["away"] == true { " (away)" } else { "" };
    let take = if take.is_empty() {
        String::new()
    } else {
        format!(" · {take} to take over")
    };
    Some(format!("Controlled by {name}{away}{take}"))
}

/// What a key does in a viewer's overlay: only its own keys work.
#[derive(Debug, PartialEq, Eq)]
enum ViewerKey {
    Close,
    Take,
    Switch,
    /// Not sent: the pane is another screen's.
    Ignore,
}

fn viewer_key(keys: &OverlayKeys, k: &KeyEvent) -> ViewerKey {
    if keys.closes(k) {
        ViewerKey::Close
    } else if keys.takes(k) {
        ViewerKey::Take
    } else if keys.switches(k) {
        ViewerKey::Switch
    } else {
        ViewerKey::Ignore
    }
}

/// How long the terminal's new size must hold before the overlay is
/// opened again at it: dragging a window edge is one reopen, at the end.
const RESIZE_QUIET: Duration = Duration::from_millis(200);

/// `token` identifies this overlay to the daemon (it was minted when the
/// daemon opened the popup). `outbox`: a form just sent the overlord a
/// request; its top row says so until it is delivered. `option_chars`:
/// the Option-character fallback is on (the daemon worked it out once,
/// `TmuxKeys::option_chars_on`). `dark`: the system's appearance, as the
/// daemon knows it (None: asked here). `client`: the terminal it is open
/// on, whose size it follows (None: it doesn't); `size`: that terminal's
/// size when the popup opened (None: the first size seen).
pub fn run(
    token: Option<u64>,
    outbox: bool,
    option_chars: bool,
    dark: Option<bool>,
    client: Option<String>,
    size: Option<(u16, u16)>,
) -> Result<()> {
    let report = |open: bool| {
        let _ = client_call(
            &paths::socket_path(),
            "ui.overlay.report",
            json!({"open": open, "token": token, "client": client}),
        );
    };
    report(true);
    let mut terminal = ratatui::init();
    let _ =
        ratatui::crossterm::execute!(std::io::stdout(), EnableBracketedPaste, EnableMouseCapture);
    let cfg = rlord_core::config::Config::load().unwrap_or_default();
    let keys = OverlayKeys::from_config(&cfg, option_chars);
    // The overlay draws in the user's theme: the copy bar wears the
    // overlord's colour.
    crate::theme::set(rlord_core::themes::resolve(
        &cfg.theme,
        dark.unwrap_or_else(rlord_core::themes::system_is_dark),
    ));
    let outbox = outbox.then(watch_outbox);
    let watch = client.as_deref().zip(token);
    let r = show(&mut terminal, &keys, outbox.as_ref(), watch, size);
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        DisableBracketedPaste,
        DisableMouseCapture
    );
    ratatui::restore();
    report(false);
    r
}

/// Show the active overlord until the overlay is closed; when the user
/// switches, the newly active one, in the same overlay. `watch`: its
/// terminal (client) and its token, to be opened again at the terminal's
/// new size; `opened_at`: the size the popup was opened for.
fn show(
    terminal: &mut ratatui::DefaultTerminal,
    keys: &OverlayKeys,
    outbox: Option<&mpsc::Receiver<Option<Notice>>>,
    watch: Option<(&str, u64)>,
    opened_at: Option<(u16, u16)>,
) -> Result<()> {
    // Why the last switch didn't happen (shown in the switcher).
    let mut notice: Option<String> = None;
    // (Across switches: the size the popup opened at stays the measure.)
    let mut resize = ResizeWatch {
        opened_at,
        ..Default::default()
    };
    loop {
        let view = View::load(keys, notice.take());
        // Its pane, window and options: one tmux call.
        let shown = tmux::shown(&view.tmux)?;
        let pane = shown.pane.clone();
        // The user's tmux prefix there (prefix then `[` enters copy mode).
        let prefix = parse_key(&shown.prefix);
        let client = watch.map(|(c, _)| c);
        let exit = run_loop(
            terminal,
            &view,
            &shown,
            keys,
            prefix,
            outbox,
            client,
            &mut resize,
        );
        // A browser or phone controls it: its mode and its size are its
        // own, not this overlay's to undo.
        let viewer = viewer_line(&control_now(), "").is_some();
        if !viewer {
            // Never leave the overlord in copy mode: what's sent to it next
            // would be taken by the mode's keys. (Before a reopen too.)
            let _ = tmux::cancel_mode(&pane);
        }
        // The terminal's size settled: the daemon opens this overlay again
        // only while it is still its overlay, on this terminal (a close
        // under way wins), closing this popup as it opens the new one.
        let reopened = matches!(exit, Ok(Exit::Reopen))
            && watch.is_some_and(|(client, token)| {
                reopened(client_call(
                    &paths::socket_path(),
                    "ui.overlay.reopen",
                    json!({"token": token, "client": client}),
                ))
            });
        // The window follows clients again once nobody is embedding it.
        // (Not for a reopen: the new overlay sizes it to its popup, and
        // the agent would lay itself out twice.)
        if !viewer && !reopened {
            let _ = tmux::auto_size_window(&view.tmux);
        }
        match exit? {
            Exit::Close => return Ok(()),
            Exit::Reopen if reopened => return Ok(()),
            // Refused (another terminal's overlay is the daemon's now, or
            // the daemon restarted) or no daemon to ask: stay, at this
            // size, and don't ask again for it.
            Exit::Reopen => resize.settle(),
            Exit::Switch(agent) => {
                // (Starting one for the first time takes a moment.)
                terminal.draw(|f| {
                    f.render_widget(
                        Paragraph::new(format!(" switching the overlord to {agent}…"))
                            .fg(crate::theme::overlord()),
                        f.area(),
                    )
                })?;
                if let Err(e) = client_call(
                    &paths::socket_path(),
                    "overlord.switch",
                    json!({"agent": agent}),
                ) {
                    notice = Some(format!("{e:#}"));
                }
            }
        }
    }
}

/// `ui.overlay.reopen`'s answer: whether the daemon opened the overlay
/// again (this one then closes). A refusal or a failed call: it didn't.
fn reopened(reply: Result<serde_json::Value>) -> bool {
    reply.is_ok_and(|v| v["reopened"] == true)
}

/// How `run_loop` ended.
enum Exit {
    Close,
    /// The terminal's size changed and settled: open the overlay again.
    Reopen,
    /// Make this agent's overlord the active one, and show it.
    Switch(String),
}

/// What the overlay shows: the active overlord's tmux session, and the
/// switcher when there is more than one agent to run an overlord on.
struct View {
    tmux: String,
    bar: Option<SwitchBar>,
}

/// The switcher row: every installed agent, the active overlord's first
/// among equals.
#[derive(Clone)]
struct SwitchBar {
    /// (agent, its marker, active, has an overlord).
    agents: Vec<(String, String, bool, bool)>,
    /// About the active one: "fresh 2h ago · 14 earlier", a usage limit.
    info: String,
    /// It is stopped on a usage limit (the info says until when).
    limited: bool,
    /// The switch key, as it reads ("⌥s").
    key: String,
    /// Why the last switch failed.
    notice: Option<String>,
    /// A passing word in place of the switch hint (`ONLY_ONE`).
    hint: Option<String>,
}

impl View {
    fn load(keys: &OverlayKeys, notice: Option<String>) -> View {
        let o = client_call(&paths::socket_path(), "overlord.get", json!({})).unwrap_or_default();
        let tmux = o["tmux_session"]
            .as_str()
            .unwrap_or(overlord::TMUX_NAME)
            .to_string();
        let agents: Vec<(String, String, bool, bool)> = o["overlords"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["installed"] == true || a["active"] == true)
            .filter_map(|a| {
                let name = a["agent"].as_str()?;
                let marker = rlord_core::agents::install::tool(name)
                    .map(|t| t.marker.iter().map(|(text, _)| *text).collect::<String>())
                    .unwrap_or_default();
                Some((
                    name.to_string(),
                    marker,
                    a["active"] == true,
                    a["exists"] == true,
                ))
            })
            .collect();
        let limit = o["limit"]["until"].as_str();
        let info = match (
            limit,
            rlord_daemon::recall::fresh_label(&o["conversations"]),
        ) {
            (Some(_), _) if o["limit"]["reset"] == true => "usage limit reset just now".into(),
            (Some(until), _) => format!("out of usage until {until}: switch to another"),
            (None, Some(fresh)) => fresh,
            (None, None) => String::new(),
        };
        let bar = (agents.len() > 1).then(|| SwitchBar {
            agents,
            info,
            limited: limit.is_some(),
            key: keys.switch.as_ref().map(|k| k.label()).unwrap_or_default(),
            notice,
            hint: None,
        });
        View { tmux, bar }
    }
}

impl SwitchBar {
    /// The row, and where each agent is on it: (first column, one past the
    /// last, agent).
    fn line(&self) -> (ratatui::text::Line<'static>, Vec<(u16, u16, String)>) {
        use crate::theme;
        use ratatui::style::Style;
        use ratatui::text::Span;
        use unicode_width::UnicodeWidthStr;
        let hue = theme::overlord();
        let mut spans = Vec::new();
        let mut hits = Vec::new();
        let mut x = 0u16;
        for (i, (agent, marker, active, exists)) in self.agents.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled("│", Style::default().fg(theme::faint_c())));
                x += 1;
            }
            let text = format!(" {marker} {agent} ");
            let w = text.width() as u16;
            let style = if *active {
                Style::default().bold().fg(theme::on_accent()).bg(hue)
            } else if *exists {
                Style::default().fg(theme::text())
            } else {
                // Not started yet: the first switch starts it.
                Style::default().fg(theme::muted_c())
            };
            spans.push(Span::styled(text, style));
            hits.push((x, x + w, agent.clone()));
            x += w;
        }
        let mut tail = Vec::new();
        if let Some(n) = &self.notice {
            spans.push(Span::styled(
                format!("  {n}"),
                Style::default().fg(theme::red()),
            ));
        } else {
            if !self.info.is_empty() {
                tail.push(self.info.clone());
            }
            if let Some(h) = &self.hint {
                tail.push(h.clone());
            } else if !self.key.is_empty() && self.next().is_some() {
                tail.push(format!("{} or click to switch", self.key));
            } else {
                tail.push("click to switch".into());
            }
            spans.push(Span::styled(
                format!("  {}", tail.join(" · ")),
                Style::default().fg(if self.limited {
                    theme::yellow()
                } else {
                    theme::muted_c()
                }),
            ));
        }
        (ratatui::text::Line::from(spans), hits)
    }

    /// The overlord after the active one (round again at the end): only
    /// agents that have one. The key never creates an overlord; that is
    /// a click on the row, `:overlord <agent>` or the CLI.
    fn next(&self) -> Option<String> {
        let at = self.agents.iter().position(|a| a.2)?;
        let n = self.agents.len();
        (1..n)
            .map(|i| &self.agents[(at + i) % n])
            .find(|a| a.3)
            .map(|a| a.0.clone())
    }
}

/// How often the overlay asks whether a form's request is on its way,
/// and how long it waits for the answer.
const OUTBOX_MS: u64 = 500;
const OUTBOX_TIMEOUT_MS: u64 = 400;
/// How long it waits for a delivery to start (the form's send and the
/// overlay are asked for at the same time), and at most.
const OUTBOX_GRACE: Duration = Duration::from_secs(5);
const OUTBOX_CAP: Duration = Duration::from_secs(150);

/// What the top row says about a form's request (`overlord.outbox`).
#[derive(Clone, Debug, PartialEq)]
struct Notice {
    text: String,
    /// Followed by `HINT` when there is room.
    hint: bool,
    failed: bool,
}

/// Why the user landed here: the form only sent the overlord a message.
const HINT: &str = "You can type requests like this here.";

fn notice_of(v: &serde_json::Value) -> Option<Notice> {
    let what = v["what"].as_str()?;
    let (text, hint, failed) = match v["state"].as_str()? {
        "sending" => (
            format!("{what} is on its way to the overlord as a message."),
            true,
            false,
        ),
        "delivered" => (
            format!("{what} went to the overlord as a message."),
            true,
            false,
        ),
        _ => (
            format!(
                "{what} wasn't sent: {}",
                v["error"].as_str().unwrap_or("unknown error")
            ),
            false,
            true,
        ),
    };
    Some(Notice { text, hint, failed })
}

/// Ask the daemon, on another thread, about a form's request
/// (`overlord.outbox`), and send each answer as the top row's notice. A
/// call that fails or times out says nothing. Stops once there is none
/// (after the grace, or once one was seen), after the cap, or when the
/// overlay closes.
fn watch_outbox() -> mpsc::Receiver<Option<Notice>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut seen = false;
        loop {
            let v = rlord_daemon::client_call_within(
                &paths::socket_path(),
                "overlord.outbox",
                json!({}),
                Some(Duration::from_millis(OUTBOX_TIMEOUT_MS)),
            );
            let answer = answer_of(v);
            let now = answer.as_ref().map(Option::is_some);
            if let Some(n) = answer {
                if tx.send(n).is_err() {
                    return;
                }
            }
            seen |= now == Some(true);
            if outbox_done(now, seen, start.elapsed()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(OUTBOX_MS));
        }
    });
    rx
}

/// The daemon's word on the outbox: None when the call failed or timed
/// out (unknown: it says nothing), else the notice, if any.
fn answer_of(r: Result<serde_json::Value>) -> Option<Option<Notice>> {
    r.ok().map(|v| notice_of(&v))
}

/// Whether `watch_outbox` can stop. `now`: whether a request is in the
/// outbox (None: the daemon didn't say). Done once it says none, and
/// either one was seen (delivered and shown, or its failure gone) or none
/// started within the grace; or past the cap.
fn outbox_done(now: Option<bool>, seen: bool, waited: Duration) -> bool {
    waited > OUTBOX_CAP || (now == Some(false) && (seen || waited > OUTBOX_GRACE))
}

/// The top row, `width` wide: the switcher (its notices and hints kept,
/// and its clickable places where they are), then a form's notice, which
/// drops its hint, then is cut, to stay clear of the close button.
fn top_line(
    switcher: Option<&Line<'static>>,
    notice: Option<&Notice>,
    width: u16,
) -> Line<'static> {
    use ratatui::style::Style;
    use ratatui::text::Span;
    use unicode_width::UnicodeWidthStr;
    let mut line = switcher.cloned().unwrap_or_default();
    let Some(n) = notice else {
        return line;
    };
    let used: usize = line.spans.iter().map(|s| s.content.width()).sum();
    // (Room after the switcher and a gap, before the close button.)
    let room = (width.saturating_sub(CLOSE_W) as usize).saturating_sub(used + 2);
    let style = if n.failed {
        Style::default().fg(crate::theme::red())
    } else {
        Style::default().bold().fg(crate::theme::overlord())
    };
    let text = format!(" {}", n.text);
    let with_hint = n.hint && text.width() + 1 + HINT.width() <= room;
    let text = if text.width() <= room {
        text
    } else if room > 1 {
        let mut cut = String::new();
        for c in text.chars() {
            if cut.width() + c.to_string().width() + 1 > room {
                break;
            }
            cut.push(c);
        }
        cut + "…"
    } else {
        return line;
    };
    if !line.spans.is_empty() {
        line.spans.push(Span::raw("  "));
    }
    line.spans.push(Span::styled(text, style));
    if with_hint {
        line.spans.push(Span::styled(
            format!(" {HINT}"),
            Style::default().fg(crate::theme::muted_c()),
        ));
    }
    line
}

/// Shown for `HINT_FOR` when the switch key is pressed with only one
/// overlord.
const ONLY_ONE: &str = "only one overlord: open :overlord <agent> to add another";
const HINT_FOR: Duration = Duration::from_secs(4);

/// The close button at the right end of the top row.
const CLOSE: &str = " ✕ ";
const CLOSE_W: u16 = 3;

/// Whether the overlay has its top row (switcher and close button): only
/// with room for it.
fn has_top(height: u16) -> bool {
    height > 3
}

/// Whether a click at `column` on the top row hits the close button.
fn hits_close(width: u16, column: u16) -> bool {
    column >= width.saturating_sub(CLOSE_W)
}

/// The overlay's terminal's size, watched for a change that settles.
#[derive(Debug, Default)]
struct ResizeWatch {
    /// The size the popup was sized for: as the daemon read it when it
    /// opened the popup (`--size`), else the first one seen.
    opened_at: Option<(u16, u16)>,
    /// A different size, and since when it has held.
    changed: Option<((u16, u16), Instant)>,
}

impl ResizeWatch {
    /// The terminal is `size` at `now`: true once a change from the size
    /// the popup opened at has held for `RESIZE_QUIET`. Back at that size
    /// before then: nothing to do.
    fn see(&mut self, size: (u16, u16), now: Instant) -> bool {
        let opened_at = *self.opened_at.get_or_insert(size);
        if size == opened_at {
            self.changed = None;
            return false;
        }
        match self.changed {
            Some((s, since)) if s == size => now.duration_since(since) >= RESIZE_QUIET,
            _ => {
                self.changed = Some((size, now));
                false
            }
        }
    }

    /// Stay at the size seen last (the reopen couldn't be asked for).
    fn settle(&mut self) {
        if let Some((s, _)) = self.changed.take() {
            self.opened_at = Some(s);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_loop(
    terminal: &mut ratatui::DefaultTerminal,
    view: &View,
    shown: &tmux::Shown,
    keys: &OverlayKeys,
    prefix: Option<(bool, bool, char)>,
    outbox_rx: Option<&mpsc::Receiver<Option<Notice>>>,
    client: Option<&str>,
    resize: &mut ResizeWatch,
) -> Result<Exit> {
    let pane = shown.pane.as_str();
    // The switcher takes the top row; the overlord's pane gets the rest.
    let mut switcher = view.bar.as_ref().map(|b| b.line());
    // tmux's copy mode on the overlord's pane: the overlay isn't a pane, so it
    // puts the real pane in copy mode, draws that mode's screen, and keys go
    // to the mode (the user's copy bindings: select, yank, search, q).
    let mut in_mode = false;
    let mut after_prefix = false;
    // vi copy mode's prompts (search, jump) draw on the client, under the
    // popup: the overlay reads them itself.
    let vi = shown.mode_keys == "vi";
    let mut prompt: Option<Prompt> = None;
    // The user's own keys into copy mode: the session's key table (e.g.
    // M-a) and after the prefix (e.g. a, PPage; `[` always). Every
    // table's bindings in one tmux call.
    let table = Some(shown.key_table.clone())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "root".into());
    let mut tables = tmux::all_bindings();
    let mut take = |t: &str| tables.remove(t).unwrap_or_default();
    let direct_copy = tmux::copy_mode_keys(take(&table));
    let mut prefixed_copy = tmux::copy_mode_keys(take("prefix"));
    // `[` only when nothing in the user's config enters copy mode.
    if prefixed_copy.is_empty() && direct_copy.is_empty() {
        prefixed_copy.push(("[".into(), false));
    }
    // Copy mode's own table: its prompts (tmux draws them on the client,
    // under the popup, so the overlay reads them) and the hints in its bar.
    let mode_keys = ModeKeys::from_bindings(&take(if vi { "copy-mode-vi" } else { "copy-mode" }));
    // A count typed through the repeat prompt, for the next key.
    let mut repeat: Option<u32> = None;
    // The newest paste buffer when copy mode began: a new one when it ends
    // goes to the clipboard (a yank to tmux's buffer alone would otherwise
    // reach no client: none shows the overlord's window).
    let mut buffer_at_entry: Option<Option<String>> = None;
    // The pane's history size when copy mode began: the mode's snapshot,
    // which its selection lines count in (taken just before the overlay
    // enters it; on first sight if it was entered elsewhere).
    let mut history_at_entry: Option<i64> = None;
    // Where copy mode is in the history (tmux draws its own `[n/m]`
    // marker on the client, not into a capture): shown in the mode's bar.
    let mut position = (0i64, 0i64);
    // `touch <runtime dir>/overlay-debug` logs the events the overlay gets
    // (to find why a key does nothing on some terminal setup).
    let debug_log = {
        let dir = paths::runtime_dir();
        dir.join("overlay-debug")
            .exists()
            .then(|| dir.join("overlay-debug.log"))
    };
    let log = |what: &str| {
        if let Some(p) = &debug_log {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
            {
                let _ = writeln!(f, "{what}");
            }
        }
    };
    log(&format!(
        "start: prefix={prefix:?} vi={vi} copy keys: {direct_copy:?} prefix+{prefixed_copy:?}"
    ));
    // Enter copy mode (scrolled up a page for `copy-mode -u`).
    let enter = |up: bool, history_at_entry: &mut Option<i64>, error: &mut Option<String>| {
        *history_at_entry = tmux::history_size(pane);
        let r = tmux::copy_mode(pane).and_then(|_| {
            if up {
                tmux::send_keys(pane, &["-X", "page-up"])
            } else {
                Ok(())
            }
        });
        if let Err(e) = r {
            *error = Some(format!("{e:#}"));
        }
    };
    let mut size = (0u16, 0u16);
    let mut screen = Text::default();
    let mut cursor: Option<(u16, u16)> = None;
    let mut error: Option<String> = None;
    let mut last = Instant::now() - Duration::from_secs(1);
    // A form's request on its way here, shown after the switcher.
    let mut outbox: Option<Notice> = None;
    // When a passing hint on the switcher goes.
    let mut hint_until: Option<Instant> = None;
    // Another screen controls the pane: its line (this overlay is a
    // viewer). Asked again every `CONTROL_EVERY`.
    let take = keys.take.as_ref().map(|k| k.label()).unwrap_or_default();
    let mut held = viewer_line(&control_now(), &take);
    let mut held_at = Instant::now();
    loop {
        if held_at.elapsed() >= CONTROL_EVERY {
            held_at = Instant::now();
            let now = viewer_line(&control_now(), &take);
            if now != held {
                // Back to this terminal: laid out for the popup again.
                if now.is_none() {
                    size = (0, 0);
                }
                held = now;
                last = Instant::now() - Duration::from_secs(1);
            }
        }
        if hint_until.is_some_and(|t| Instant::now() >= t) {
            hint_until = None;
            // (Without the notice it replaced: that is older still.)
            switcher = view.bar.as_ref().map(|b| {
                let mut b = b.clone();
                b.notice = None;
                b.line()
            });
            last = Instant::now() - Duration::from_secs(1);
        }
        let area = terminal.size()?;
        if (area.width, area.height) != size && area.width > 0 && area.height > 0 {
            size = (area.width, area.height);
            // Resizing reflows copy mode's snapshot, so its line numbers no
            // longer match what was recorded on entry: leave the mode
            // rather than draw a wrong selection.
            // (Or just entered by the overlay: `in_mode` lags a frame,
            // `history_at_entry` doesn't.)
            if in_mode || history_at_entry.is_some() {
                let _ = tmux::cancel_mode(pane);
                history_at_entry = None;
            }
            let top = u16::from(has_top(size.1));
            // (A viewer pins nothing: the window is the holder's size.)
            if held.is_none() {
                if let Err(e) = tmux::resize_window_id(&shown.window, size.0, size.1 - top) {
                    error = Some(format!("{e:#}"));
                }
            }
            last = Instant::now() - Duration::from_secs(1);
        }
        // (The newest word from `watch_outbox`, never waited on.)
        if let Some(rx) = outbox_rx {
            while let Ok(line) = rx.try_recv() {
                outbox = line;
            }
        }
        if last.elapsed() >= Duration::from_millis(FRAME_MS) {
            last = Instant::now();
            match tmux::capture_frame(pane, client) {
                Ok(f) => {
                    if f.in_mode && !in_mode {
                        buffer_at_entry = Some(tmux::newest_buffer());
                        history_at_entry.get_or_insert(f.history);
                    } else if !f.in_mode {
                        history_at_entry = None;
                    }
                    if !f.in_mode && in_mode {
                        prompt = None;
                        repeat = None;
                        if let Some(before) = buffer_at_entry.take() {
                            let now = tmux::newest_buffer();
                            if now.is_some() && now != before {
                                copy_to_clipboard(now.as_deref().unwrap_or_default());
                            }
                        }
                    }
                    if f.in_mode != in_mode {
                        log(&format!("pane in_mode={}", f.in_mode));
                    }
                    in_mode = f.in_mode;
                    // (After the copy mode's end above: a yank on this
                    // frame reaches the clipboard first.)
                    if f.client_size.is_some_and(|s| resize.see(s, last)) {
                        log(&format!("terminal resized to {:?}", f.client_size));
                        return Ok(Exit::Reopen);
                    }
                    position = (f.scroll, history_at_entry.unwrap_or(f.history));
                    screen = f.ansi.as_bytes().into_text().unwrap_or_default();
                    let on_screen = f
                        .selection
                        .zip(history_at_entry)
                        .and_then(|(sel, h0)| tmux::screen_selection(sel, h0, f.scroll, f.height));
                    if let Some(sel) = on_screen {
                        highlight(&mut screen, sel);
                    }
                    cursor = f.cursor_visible.then_some((f.cursor_x, f.cursor_y));
                    error = None;
                }
                Err(e) => error = Some(format!("{e:#}")),
            }
        }
        terminal.draw(|f| {
            let full = f.area();
            // Under the top row (switcher, close button), when there is
            // room for it.
            let top = u16::from(has_top(full.height));
            if top == 1 {
                let line = top_line(
                    switcher.as_ref().map(|(l, _)| l),
                    outbox.as_ref(),
                    full.width,
                );
                f.render_widget(
                    Paragraph::new(line).style(
                        ratatui::style::Style::default()
                            .fg(crate::theme::text())
                            .bg(crate::theme::chip()),
                    ),
                    ratatui::layout::Rect::new(full.x, full.y, full.width, 1),
                );
                let w = CLOSE_W.min(full.width);
                f.render_widget(
                    Paragraph::new(CLOSE).style(
                        ratatui::style::Style::default()
                            .bold()
                            .fg(crate::theme::on_accent())
                            .bg(crate::theme::overlord()),
                    ),
                    ratatui::layout::Rect::new(full.x + full.width - w, full.y, w, 1),
                );
            }
            let a = ratatui::layout::Rect::new(full.x, full.y + top, full.width, full.height - top);
            match &error {
                Some(e) => f.render_widget(
                    Paragraph::new(format!("overlord unavailable: {e}")).fg(Color::Red),
                    a,
                ),
                None => {
                    f.render_widget(Paragraph::new(screen.clone()), a);
                    // Copy mode looks like the live screen at the bottom of
                    // the history: say so, with its keys.
                    let bar = match &prompt {
                        // Another screen's pane: who has it, and the key.
                        _ if held.is_some() => Some(ratatui::text::Line::styled(
                            format!(" {}", held.as_deref().unwrap_or_default()),
                            ratatui::style::Style::default()
                                .fg(crate::theme::yellow())
                                .bold(),
                        )),
                        Some(p) => Some(bar_line("COPY", p.label(), String::new())),
                        None if in_mode => Some(bar_line(
                            "COPY",
                            format!(
                                "{}/{}{}",
                                position.0,
                                position.1,
                                repeat.map(|n| format!(" ×{n}")).unwrap_or_default(),
                            ),
                            mode_keys.hints.clone(),
                        )),
                        None => None,
                    };
                    if let Some(line) = bar {
                        let row = ratatui::layout::Rect::new(
                            a.x,
                            a.y + a.height.saturating_sub(1),
                            a.width,
                            1,
                        );
                        f.render_widget(
                            Paragraph::new(line).style(
                                ratatui::style::Style::default()
                                    .fg(crate::theme::text())
                                    .bg(crate::theme::chip()),
                            ),
                            row,
                        );
                    }
                    if let Some((x, y)) = cursor
                        .filter(|(x, y)| *x < a.width && *y < a.height)
                        .filter(|_| held.is_none())
                    {
                        f.set_cursor_position((a.x + x, a.y + y));
                    }
                }
            }
        })?;
        if !event::poll(Duration::from_millis(FRAME_MS / 2))? {
            continue;
        }
        let ev = event::read()?;
        if !matches!(ev, Event::Mouse(_)) {
            log(&format!(
                "event {ev:?} after_prefix={after_prefix} in_mode={in_mode}"
            ));
        }
        match ev {
            // A viewer sends the pane nothing: only its own keys work.
            Event::Key(k) if k.kind != KeyEventKind::Release && held.is_some() => {
                match viewer_key(keys, &k) {
                    ViewerKey::Close => return Ok(Exit::Close),
                    ViewerKey::Take => {
                        match client_call(
                            &paths::socket_path(),
                            "control.take",
                            json!({"target": "overlord"}),
                        ) {
                            Ok(_) => {
                                held = None;
                                size = (0, 0);
                                error = None;
                            }
                            Err(e) => error = Some(format!("{e:#}")),
                        }
                    }
                    ViewerKey::Switch => {
                        if let Some(agent) = view.bar.as_ref().and_then(SwitchBar::next) {
                            return Ok(Exit::Switch(agent));
                        }
                    }
                    ViewerKey::Ignore => {}
                }
                last = Instant::now() - Duration::from_secs(1);
            }
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                // A prompt open in copy mode takes the keys.
                if let Some(p) = prompt.as_mut() {
                    let step = p.key(&k);
                    last = Instant::now() - Duration::from_secs(1);
                    match step {
                        PromptStep::Typing => continue,
                        // Cancelled: a count it was meant to take goes too.
                        PromptStep::Cancel => {
                            prompt = None;
                            repeat = None;
                            continue;
                        }
                        PromptStep::Run(Action::Copy(cmd), arg) => {
                            prompt = None;
                            // A pending count applies to it (3fx: the 3rd x).
                            if let Err(e) = tmux::copy_command(pane, &cmd, &arg, repeat.take()) {
                                error = Some(format!("{e:#}"));
                            }
                            continue;
                        }
                        PromptStep::Run(Action::Repeat, arg) => {
                            prompt = None;
                            repeat = arg.trim().parse().ok().filter(|n| *n > 0);
                            continue;
                        }
                        // A count ended by a non-digit: the count, then that
                        // key as usual (5j).
                        PromptStep::CountThen(arg) => {
                            prompt = None;
                            repeat = arg.trim().parse().ok().filter(|n| *n > 0);
                        }
                    }
                }
                // Prefix, then `[`: copy mode. Prefix twice sends one prefix
                // to the agent; any other key after it is taken as itself (the
                // prefix is dropped, as tmux drops an unbound one).
                let is_prefix = prefix.is_some_and(|p| {
                    let KeyCode::Char(c) = k.code else {
                        return false;
                    };
                    p == (
                        k.modifiers.contains(KeyModifiers::ALT),
                        k.modifiers.contains(KeyModifiers::CONTROL),
                        c,
                    )
                });
                if after_prefix {
                    after_prefix = false;
                    if let Some((_, up)) =
                        prefixed_copy.iter().find(|(spec, _)| key_matches(spec, &k))
                    {
                        if !in_mode {
                            enter(*up, &mut history_at_entry, &mut error);
                        }
                        last = Instant::now() - Duration::from_secs(1);
                        continue;
                    }
                    if is_prefix {
                        if !in_mode {
                            if let Some(TmuxKey::Named(n)) = tmux_key(&k) {
                                let _ = tmux::send_keys(pane, &[n.as_str()]);
                            }
                        }
                        continue;
                    }
                } else if is_prefix {
                    after_prefix = true;
                    continue;
                } else if !in_mode {
                    // The user's direct key into copy mode (e.g. M-a).
                    if let Some((_, up)) =
                        direct_copy.iter().find(|(spec, _)| key_matches(spec, &k))
                    {
                        enter(*up, &mut history_at_entry, &mut error);
                        last = Instant::now() - Duration::from_secs(1);
                        continue;
                    }
                }
                // Copy mode's prompt keys (the user's own: search, jump, goto
                // line, a count).
                if in_mode {
                    if let Some(p) = mode_keys.prompt_for(&k, pane) {
                        prompt = Some(p);
                        last = Instant::now() - Duration::from_secs(1);
                        continue;
                    }
                }
                // The overlord's key (or the back key) closes the overlay.
                if keys.closes(&k) {
                    return Ok(Exit::Close);
                }
                // The switch key: the next agent's overlord, here.
                // (With one overlord there is nothing to switch to: say
                // how to add one rather than swallow the key silently.)
                if let Some(bar) = view.bar.as_ref().filter(|_| keys.switches(&k)) {
                    match bar.next() {
                        Some(agent) => return Ok(Exit::Switch(agent)),
                        None => {
                            let mut b = bar.clone();
                            b.hint = Some(ONLY_ONE.into());
                            // (The newer word wins over a failed switch's.)
                            b.notice = None;
                            switcher = Some(b.line());
                            hint_until = Some(Instant::now() + HINT_FOR);
                            last = Instant::now() - Duration::from_secs(1);
                            continue;
                        }
                    }
                }
                let r = match (tmux_key(&k), repeat.take().filter(|_| in_mode)) {
                    (Some(TmuxKey::Text(t)), Some(n)) => tmux::send_key_repeat(pane, n, &t, true),
                    (Some(TmuxKey::Named(key)), Some(n)) => {
                        tmux::send_key_repeat(pane, n, &key, false)
                    }
                    (Some(TmuxKey::Text(t)), None) => tmux::send_text(pane, &t),
                    (Some(TmuxKey::Named(key)), None) => tmux::send_keys(pane, &[key.as_str()]),
                    (None, _) => Ok(()),
                };
                if let Err(e) = r {
                    error = Some(format!("{e:#}"));
                }
                last = Instant::now() - Duration::from_secs(1); // show the echo now
            }
            // The wheel scrolls the pane's history (entering copy mode, as
            // tmux's own wheel binding does).
            // (Motion and clicks are ignored: no redraw for them.)
            Event::Mouse(m) => {
                let r = match m.kind {
                    // (A viewer's wheel would scroll another screen's pane.)
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if held.is_some() => {
                        continue
                    }
                    MouseEventKind::ScrollUp => {
                        if !in_mode {
                            history_at_entry = tmux::history_size(pane);
                        }
                        tmux::scroll(pane, true)
                    }
                    MouseEventKind::ScrollDown if in_mode => tmux::scroll(pane, false),
                    // A click on the close button: as the close key.
                    MouseEventKind::Down(MouseButton::Left)
                        if m.row == 0
                            && terminal.size().is_ok_and(|s| {
                                has_top(s.height) && hits_close(s.width, m.column)
                            }) =>
                    {
                        return Ok(Exit::Close);
                    }
                    // A click on an agent in the switcher: its overlord.
                    MouseEventKind::Down(MouseButton::Left) if m.row == 0 => {
                        let picked = switcher.as_ref().zip(view.bar.as_ref()).and_then(
                            |((_, hits), bar)| {
                                let (_, _, agent) =
                                    hits.iter().find(|(a, b, _)| (*a..*b).contains(&m.column))?;
                                // (The active one: already here.)
                                bar.agents
                                    .iter()
                                    .any(|x| &x.0 == agent && !x.2)
                                    .then(|| agent.clone())
                            },
                        );
                        match picked {
                            Some(agent) => return Ok(Exit::Switch(agent)),
                            None => continue,
                        }
                    }
                    _ => continue,
                };
                if let Err(e) = r {
                    error = Some(format!("{e:#}"));
                }
                last = Instant::now() - Duration::from_secs(1);
            }
            Event::Paste(_) if held.is_some() => {}
            Event::Paste(t) => {
                if let Err(e) = tmux::paste(pane, &t) {
                    error = Some(format!("{e:#}"));
                }
                last = Instant::now() - Duration::from_secs(1);
            }
            _ => {}
        }
    }
}

/// What a copy-mode prompt runs when it's answered.
#[derive(Clone)]
enum Action {
    /// `send-keys -X <cmd> -- <answer>` (search, jump, goto line).
    Copy(String),
    /// A count for the next key (`send-keys -N <answer>`).
    Repeat,
}

/// A copy-mode prompt the overlay reads itself: tmux would draw it on the
/// client, under the popup. Built from the user's own binding.
struct Prompt {
    label: String,
    text: String,
    /// One key answers it (`command-prompt -1`: jumps).
    single: bool,
    /// Digits only (`command-prompt -N`: a count); another key ends it.
    numeric: bool,
    action: Action,
}

enum PromptStep {
    Typing,
    Cancel,
    Run(Action, String),
    /// A count prompt ended by another key: keep the count, then handle the
    /// key itself.
    CountThen(String),
}

impl Prompt {
    fn label(&self) -> String {
        format!("{} {}▏", self.label, self.text)
    }

    fn key(&mut self, k: &KeyEvent) -> PromptStep {
        // A count ends at any non-digit, a chord too (5 C-e scrolls 5),
        // except the cancel chords.
        let chord = k
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if self.numeric && chord && !matches!(k.code, KeyCode::Char('c' | 'g')) {
            return PromptStep::CountThen(std::mem::take(&mut self.text));
        }
        // Chords aren't text: C-c / C-g cancel (as tmux's prompt), C-u
        // clears, the rest are ignored.
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return match k.code {
                KeyCode::Char('c' | 'g') => PromptStep::Cancel,
                KeyCode::Char('u') => {
                    self.text.clear();
                    PromptStep::Typing
                }
                _ => PromptStep::Typing,
            };
        }
        match k.code {
            KeyCode::Esc => PromptStep::Cancel,
            KeyCode::Char(c) if self.numeric && c.is_ascii_digit() => {
                self.text.push(c);
                PromptStep::Typing
            }
            KeyCode::Enter if self.numeric => {
                PromptStep::Run(self.action.clone(), std::mem::take(&mut self.text))
            }
            KeyCode::Backspace if self.numeric => {
                if self.text.pop().is_none() {
                    return PromptStep::Cancel;
                }
                PromptStep::Typing
            }
            _ if self.numeric => PromptStep::CountThen(std::mem::take(&mut self.text)),
            KeyCode::Char(c) if self.single => PromptStep::Run(self.action.clone(), c.to_string()),
            KeyCode::Char(c) => {
                self.text.push(c);
                PromptStep::Typing
            }
            KeyCode::Enter => PromptStep::Run(self.action.clone(), std::mem::take(&mut self.text)),
            KeyCode::Backspace => {
                if self.text.pop().is_none() {
                    return PromptStep::Cancel;
                }
                PromptStep::Typing
            }
            _ if self.single => PromptStep::Cancel,
            _ => PromptStep::Typing,
        }
    }
}

/// One `command-prompt` binding of the copy-mode table.
struct PromptBinding {
    key: String,
    label: String,
    single: bool,
    /// `-I` initial text (may be a format: `#{pane_search_string}`).
    initial: String,
    numeric: bool,
    action: Action,
}

/// The user's copy-mode table as the overlay needs it: its prompt keys and
/// a hint line naming their keys for select, copy, search and leave.
struct ModeKeys {
    prompts: Vec<PromptBinding>,
    hints: String,
}

/// The argument after `flag` in a tmux command (`-p "(search up)"`).
fn arg_after(cmd: &str, flag: &str) -> Option<String> {
    let rest = cmd.split_once(&format!(" {flag} "))?.1.trim_start();
    Some(match rest.strip_prefix('"') {
        Some(q) => q.split('"').next()?.to_string(),
        None => rest.split_whitespace().next()?.to_string(),
    })
}

impl ModeKeys {
    fn from_bindings(all: &[(String, String)]) -> ModeKeys {
        let mut prompts = Vec::new();
        for (key, cmd) in all {
            if !cmd.starts_with("command-prompt") {
                continue;
            }
            // The flag cluster(s) before the body: -1 is single-key.
            let head = cmd.split(" { ").next().unwrap_or(cmd);
            let numeric = head
                .split_whitespace()
                .any(|w| w.starts_with('-') && !w.starts_with("--") && w.contains('N'));
            let single = head.split_whitespace().any(|w| {
                w.starts_with('-') && !w.starts_with("--") && w.contains('1') && !w.contains('I')
            });
            let action = if let Some(x) = cmd.split_once("send-keys -X ") {
                let c = x.1.split_whitespace().next().unwrap_or("");
                // Incremental search runs as a plain search on Enter.
                Action::Copy(c.trim_end_matches("-incremental").to_string())
            } else if cmd.contains("send-keys -N") {
                Action::Repeat
            } else {
                continue;
            };
            prompts.push(PromptBinding {
                key: key.clone(),
                label: arg_after(head, "-p").unwrap_or_else(|| "(prompt)".into()),
                single,
                initial: arg_after(head, "-I").unwrap_or_default(),
                numeric,
                action,
            });
        }
        // Hints: the first plain key bound to each.
        let plain =
            |k: &str| !k.starts_with("Mouse") && !k.contains("Click") && !k.starts_with("Wheel");
        let key_for = |want: &dyn Fn(&str) -> bool| {
            all.iter()
                .filter(|(k, c)| plain(k) && want(c))
                .map(|(k, _)| k.as_str())
                // Prefer a single character, then the rest.
                .min_by_key(|k| (k.chars().count() > 1, *k == "Enter"))
                .map(str::to_string)
        };
        let mut hints = Vec::new();
        for (what, f) in [
            (
                "select",
                &(|c: &str| c == "send-keys -X begin-selection") as &dyn Fn(&str) -> bool,
            ),
            // (Not the end-of-line copies: D in vi.)
            ("copy", &|c: &str| {
                (c.contains("-X copy-selection") || c.contains("-X copy-pipe"))
                    && !c.contains("end-of-line")
            }),
            ("search", &|c: &str| c.contains("-X search-")),
            ("leave", &|c: &str| c == "send-keys -X cancel"),
        ] {
            if let Some(k) = key_for(f) {
                // Named keys read better in lower case; a letter keeps its
                // case (D isn't d).
                let k = if k.chars().count() > 1 {
                    k.to_lowercase()
                } else {
                    k
                };
                hints.push(format!("{k} {what}"));
            }
        }
        ModeKeys {
            prompts,
            hints: hints.join(" · "),
        }
    }

    /// The prompt a key opens, if it's one of the table's prompt keys.
    fn prompt_for(&self, k: &KeyEvent, pane: &str) -> Option<Prompt> {
        let b = self.prompts.iter().find(|b| key_matches(&b.key, k))?;
        let text = if b.initial.contains("#{") {
            tmux::format(pane, &b.initial)
        } else {
            b.initial.clone()
        };
        Some(Prompt {
            label: b.label.clone(),
            text,
            single: b.single,
            numeric: b.numeric,
            action: b.action.clone(),
        })
    }
}

/// Put a paste buffer on the clipboard (best effort): through tmux's own
/// `copy-command` if the user set one; else the system's clipboard tool
/// (`pbcopy` on macOS; `wl-copy` under Wayland, else `xclip` or `xsel`);
/// else OSC 52 through tmux (`load-buffer -w`), which reaches the user's
/// terminal even over ssh if it allows clipboard writes.
fn copy_to_clipboard(buffer: &str) {
    let Ok(text) = tmux::buffer_text(buffer) else {
        return;
    };
    copy_text(buffer, &text);
}

/// Put `text` on the clipboard (see `copy_to_clipboard`); `buffer` names
/// the tmux paste buffer used when it has to go through tmux.
pub(crate) fn copy_text(buffer: &str, text: &str) {
    let custom = tmux::server_option("copy-command");
    if !custom.trim().is_empty() {
        pipe_to(
            std::process::Command::new("sh").args(["-c", custom.trim()]),
            text,
        );
        return;
    }
    let has = |v: &str| std::env::var_os(v).is_some_and(|x| !x.is_empty());
    let mut tools: Vec<&[&str]> = Vec::new();
    if cfg!(target_os = "macos") {
        tools.push(&["pbcopy"]);
    } else {
        if has("WAYLAND_DISPLAY") {
            tools.push(&["wl-copy"]);
        }
        if has("DISPLAY") {
            tools.push(&["xclip", "-selection", "clipboard"]);
            tools.push(&["xsel", "-ib"]);
        }
    }
    for t in tools {
        if pipe_to(std::process::Command::new(t[0]).args(&t[1..]), text) {
            return;
        }
    }
    let _ = tmux::buffer_to_clipboard(buffer, text);
}

/// Run `cmd` with `text` on its stdin; whether it ran and succeeded.
fn pipe_to(cmd: &mut std::process::Command, text: &str) -> bool {
    use std::io::Write;
    use std::process::Stdio;
    // The clipboard tools may leave a child behind holding the selection:
    // it must not keep the popup's terminal open.
    let Ok(mut c) = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut i) = c.stdin.take() {
        let _ = i.write_all(text.as_bytes());
    }
    c.wait().is_ok_and(|s| s.success())
}

/// The copy bar: a chip in the overlord's colour naming the mode, then
/// what it's at, then the user's keys, quieter.
fn bar_line(mode: &str, what: String, hints: String) -> ratatui::text::Line<'static> {
    use crate::theme;
    use ratatui::style::Style;
    use ratatui::text::Span;
    let hue = theme::overlord();
    let mut spans = vec![
        Span::styled(
            format!(" {mode} "),
            Style::default().bold().fg(theme::on_accent()).bg(hue),
        ),
        Span::styled(format!(" {what}"), Style::default().fg(hue)),
    ];
    if !hints.trim().is_empty() {
        spans.push(Span::styled(
            format!("   {}", hints.trim()),
            Style::default().fg(theme::muted_c()),
        ));
    }
    ratatui::text::Line::from(spans)
}

/// Draw copy mode's selection (tmux leaves it out of a capture): reversed
/// cells from `a` to `b` (column, row; inclusive, in reading order).
fn highlight(text: &mut Text<'static>, (a, b): ((u16, u16), (u16, u16))) {
    use ratatui::style::Modifier;
    use ratatui::text::{Line, Span};
    use unicode_width::UnicodeWidthChar;
    for (row, line) in text.lines.iter_mut().enumerate() {
        let row = row as u16;
        if row < a.1 || row > b.1 {
            continue;
        }
        let from = if row == a.1 { a.0 } else { 0 };
        let to = if row == b.1 { b.0 } else { u16::MAX };
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut col: u16 = 0;
        for span in line.spans.drain(..) {
            // Split each span at the selection's edges, by display column.
            let mut buf = String::new();
            let mut inside: Option<bool> = None;
            for ch in span.content.chars() {
                let w = ch.width().unwrap_or(0) as u16;
                let sel = col >= from && col <= to;
                if inside.is_some_and(|i| i != sel) {
                    let st = if inside == Some(true) {
                        span.style.add_modifier(Modifier::REVERSED)
                    } else {
                        span.style
                    };
                    spans.push(Span::styled(std::mem::take(&mut buf), st));
                }
                inside = Some(sel);
                buf.push(ch);
                col = col.saturating_add(w);
            }
            if !buf.is_empty() {
                let st = if inside == Some(true) {
                    span.style.add_modifier(Modifier::REVERSED)
                } else {
                    span.style
                };
                spans.push(Span::styled(buf, st));
            }
        }
        // A selected empty line still shows one cell.
        if spans.is_empty() && from == 0 {
            spans.push(Span::styled(
                " ",
                ratatui::style::Style::default().add_modifier(Modifier::REVERSED),
            ));
        }
        *line = Line::from(spans).style(line.style);
    }
}

/// Option-O (the key that opened it) or Option-D (the "back" key) closes it.
/// The overlay's own keys, from the configured tmux keys: the overlord's
/// (Option-O) and back (Option-D); both close it.
/// Inside a popup, keys reach this program, not tmux's key table.
struct OverlayKeys {
    overlord: Option<rlord_core::keys::Key>,
    close: Option<rlord_core::keys::Key>,
    /// The next agent's overlord (`[tmux] overlord_switch`; empty: off).
    switch: Option<rlord_core::keys::Key>,
    /// Take the overlord's pane over from a browser or a phone (`[tmux]
    /// take`; empty: off).
    take: Option<rlord_core::keys::Key>,
    /// An Option character (`∂`) counts as its Alt key (`⌥d`), as tmux's
    /// fallback bindings do outside the popup (`[tmux] option_chars`).
    option_chars: bool,
}

/// Whether a key event is the tmux key `spec` (`M-a`, `a`, `[`, `C-Space`,
/// `PPage`, …).
fn key_matches(spec: &str, k: &KeyEvent) -> bool {
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let named = |rest: &str| match rest {
        "PPage" | "PageUp" => Some(KeyCode::PageUp),
        "NPage" | "PageDown" => Some(KeyCode::PageDown),
        "Enter" => Some(KeyCode::Enter),
        "Escape" => Some(KeyCode::Esc),
        "Home" => Some(KeyCode::Home),
        "End" => Some(KeyCode::End),
        _ => None,
    };
    // Modifiers, then a character or a named key.
    let (mut a, mut c, mut rest) = (false, false, spec);
    loop {
        if let Some(r) = rest.strip_prefix("M-") {
            a = true;
            rest = r;
        } else if let Some(r) = rest.strip_prefix("C-") {
            c = true;
            rest = r;
        } else {
            break;
        }
    }
    if (a, c) != (alt, ctrl) {
        return false;
    }
    if let Some(code) = named(rest) {
        return k.code == code;
    }
    parse_key(rest).is_some_and(|(_, _, ch)| k.code == KeyCode::Char(ch))
}

/// A tmux key spec (`M-o`, `C-g`, `M-C-x`) as (alt, ctrl, char).
fn parse_key(spec: &str) -> Option<(bool, bool, char)> {
    let (mut alt, mut ctrl, mut rest) = (false, false, spec.trim());
    loop {
        if let Some(r) = rest.strip_prefix("M-") {
            alt = true;
            rest = r;
        } else if let Some(r) = rest.strip_prefix("C-") {
            ctrl = true;
            rest = r;
        } else {
            break;
        }
    }
    // `Space` (a common prefix: C-Space) is a space.
    if rest == "Space" {
        return Some((alt, ctrl, ' '));
    }
    let mut chars = rest.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some((alt, ctrl, c))
}

impl OverlayKeys {
    /// `option_chars`: the Option-character fallback is on (`run`).
    fn from_config(cfg: &rlord_core::config::Config, option_chars: bool) -> Self {
        // An empty or unreadable key falls back to the default.
        // The same notation the key screen saves (F-keys and named keys too).
        use rlord_core::keys::Key;
        OverlayKeys {
            overlord: Key::parse(&cfg.tmux.overlord).or_else(|| Key::parse("M-o")),
            // Off is off (the overlord's key still closes it).
            close: Key::parse(&cfg.tmux.back),
            switch: Key::parse(cfg.tmux.switch_key()),
            take: Key::parse(&cfg.tmux.take),
            option_chars,
        }
    }

    /// The key pressed, and the Alt key an Option character stands for.
    fn got(&self, k: &KeyEvent) -> [Option<rlord_core::keys::Key>; 2] {
        let got = crate::keyscreen::key_of(k);
        let alt = got
            .as_ref()
            .filter(|_| self.option_chars)
            .and_then(rlord_core::keys::from_option_char);
        [got, alt]
    }

    /// Whether this key takes the pane over (a viewer's only).
    fn takes(&self, k: &KeyEvent) -> bool {
        self.got(k)
            .into_iter()
            .any(|g| g.is_some() && self.take == g)
    }

    /// Whether this key switches to the next agent's overlord. (Never a
    /// key that closes the overlay: that wins.)
    fn switches(&self, k: &KeyEvent) -> bool {
        self.got(k)
            .into_iter()
            .any(|g| g.is_some() && self.switch == g)
    }

    /// Whether this key closes the overlay.
    fn closes(&self, k: &KeyEvent) -> bool {
        self.got(k)
            .into_iter()
            .any(|g| g.is_some() && (self.overlord == g || self.close == g))
    }
}

enum TmuxKey {
    Text(String),
    Named(String),
}

/// A crossterm key as tmux `send-keys` input.
fn tmux_key(k: &KeyEvent) -> Option<TmuxKey> {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    let prefix = || {
        let mut n = String::new();
        if ctrl {
            n.push_str("C-");
        }
        if alt {
            n.push_str("M-");
        }
        n
    };
    let named = |base: &str| {
        let mut n = prefix();
        if shift {
            n.push_str("S-");
        }
        n.push_str(base);
        Some(TmuxKey::Named(n))
    };
    match k.code {
        KeyCode::Char(c) if ctrl || alt => Some(TmuxKey::Named(format!("{}{c}", prefix()))),
        KeyCode::Char(c) => Some(TmuxKey::Text(c.to_string())),
        KeyCode::Enter => named("Enter"),
        KeyCode::Esc => named("Escape"),
        KeyCode::Backspace => named("BSpace"),
        KeyCode::Tab => named("Tab"),
        KeyCode::BackTab => Some(TmuxKey::Named("BTab".into())),
        KeyCode::Up => named("Up"),
        KeyCode::Down => named("Down"),
        KeyCode::Left => named("Left"),
        KeyCode::Right => named("Right"),
        KeyCode::Home => named("Home"),
        KeyCode::End => named("End"),
        KeyCode::PageUp => named("PPage"),
        KeyCode::PageDown => named("NPage"),
        KeyCode::Delete => named("DC"),
        KeyCode::Insert => named("IC"),
        KeyCode::F(n) => named(&format!("F{n}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {

    /// While a browser or a phone controls the overlord's pane, the overlay
    /// is a viewer: it says who controls it and the take key, and only its
    /// own keys work (close, take, switch); none reach the pane. Free, or
    /// the terminal's: no line, and it types as before.
    #[test]
    fn the_overlay_as_viewer() {
        use super::{viewer_key, viewer_line, OverlayKeys, ViewerKey};
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        use serde_json::json;
        let c = json!({"holder": "device:ab12", "by": "device", "name": "pocket",
                       "away": false, "cols": 54, "rows": 40});
        assert_eq!(
            viewer_line(&c, "⌥t").as_deref(),
            Some("Controlled by pocket · ⌥t to take over")
        );
        let mut away = c.clone();
        away["away"] = json!(true);
        assert_eq!(
            viewer_line(&away, "").as_deref(),
            Some("Controlled by pocket (away)")
        );
        assert_eq!(viewer_line(&json!(null), "⌥t"), None);
        assert_eq!(
            viewer_line(
                &json!({"holder": "terminal", "name": "mac's terminal"}),
                "⌥t"
            ),
            None
        );
        let keys = OverlayKeys::from_config(&rlord_core::config::Config::default(), false);
        let alt = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT);
        assert_eq!(viewer_key(&keys, &alt('t')), ViewerKey::Take);
        assert_eq!(viewer_key(&keys, &alt('o')), ViewerKey::Close);
        assert_eq!(viewer_key(&keys, &alt('d')), ViewerKey::Close);
        assert_eq!(viewer_key(&keys, &alt('s')), ViewerKey::Switch);
        for k in [
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            assert_eq!(viewer_key(&keys, &k), ViewerKey::Ignore, "{k:?}");
        }
    }

    /// Only the daemon's yes closes this overlay for its reopen: a
    /// refusal (another terminal's overlay, a restarted daemon) or a
    /// failed call keeps it open.
    #[test]
    fn only_a_reopen_the_daemon_did_closes_the_overlay() {
        use serde_json::json;
        assert!(super::reopened(Ok(json!({"reopened": true}))));
        assert!(!super::reopened(Ok(json!({"reopened": false}))));
        assert!(!super::reopened(Ok(json!({}))));
        assert!(!super::reopened(Err(anyhow::anyhow!("no daemon"))));
    }

    /// A drag of the window edge reopens once, after the size holds
    /// still; a size that comes back to where the popup opened does
    /// nothing.
    #[test]
    fn the_overlay_reopens_once_its_terminal_size_settles() {
        use super::{ResizeWatch, RESIZE_QUIET};
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut w = ResizeWatch::default();
        assert!(!w.see((100, 30), t0), "the size it opened at");
        assert!(!w.see((100, 30), ms(1000)));
        // A drag: each new size starts the wait again.
        assert!(!w.see((110, 30), ms(1040)));
        assert!(!w.see((120, 32), ms(1080)));
        assert!(!w.see((130, 34), ms(1120)));
        assert!(!w.see(
            (130, 34),
            ms(1120) + RESIZE_QUIET - Duration::from_millis(1)
        ));
        assert!(w.see((130, 34), ms(1120) + RESIZE_QUIET));
        // Back where it opened before settling: nothing.
        let mut w = ResizeWatch::default();
        w.see((100, 30), t0);
        assert!(!w.see((90, 30), ms(40)));
        assert!(!w.see((100, 30), ms(80)));
        assert!(!w.see((100, 30), ms(1000)));
        // Sized for 120x40 (the daemon said), first seen at 100x30: the
        // terminal changed between the popup's open and the first frame.
        let mut w = ResizeWatch {
            opened_at: Some((120, 40)),
            ..Default::default()
        };
        assert!(!w.see((100, 30), t0));
        assert!(w.see((100, 30), t0 + RESIZE_QUIET));
        // The reopen couldn't be asked for: the new size is the measure.
        let mut w = ResizeWatch::default();
        w.see((100, 30), t0);
        w.see((90, 30), ms(40));
        assert!(w.see((90, 30), ms(40) + RESIZE_QUIET));
        w.settle();
        assert!(!w.see((90, 30), ms(2000)));
    }

    /// The top row says what the form did, after the switcher (whose
    /// notice or hint stays), and fits: the hint goes first, then the
    /// text is cut, before the close button.
    #[test]
    fn the_top_row_says_what_the_form_did() {
        use ratatui::text::Line;
        use serde_json::json;
        use unicode_width::UnicodeWidthStr;
        let text = |l: Line| {
            l.spans
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert_eq!(super::notice_of(&serde_json::Value::Null), None);
        let what = "Your new-session form";
        let on = super::notice_of(&json!({"what": what, "state": "sending"})).unwrap();
        assert_eq!(
            on.text,
            "Your new-session form is on its way to the overlord as a message."
        );
        let went = super::notice_of(&json!({"what": what, "state": "delivered"})).unwrap();
        assert_eq!(
            went.text,
            "Your new-session form went to the overlord as a message."
        );
        assert!(went.hint);
        let failed = super::notice_of(&json!({"what": what, "state": "failed",
                                              "error": "no overlord yet"}))
        .unwrap();
        assert!(failed.text.ends_with("wasn't sent: no overlord yet") && !failed.hint);
        let sw = Line::from(format!(" claude  {}", super::ONLY_ONE));
        let wide = text(super::top_line(Some(&sw), Some(&went), 300));
        assert!(wide.starts_with(" claude  only one overlord"), "{wide}");
        assert!(
            wide.contains("went to the overlord as a message."),
            "{wide}"
        );
        assert!(wide.ends_with(super::HINT), "{wide}");
        assert_eq!(
            text(super::top_line(Some(&sw), None, 300)),
            text(sw.clone())
        );
        // Narrower: the hint goes, then the text is cut; never under ✕.
        let w = (" Your new-session form went to the overlord as a message.".width()
            + super::CLOSE_W as usize
            + 2) as u16;
        let mid = text(super::top_line(None, Some(&went), w));
        assert!(
            !mid.contains(super::HINT) && mid.ends_with("message."),
            "{mid}"
        );
        for width in [10u16, 30, 60, 100] {
            let t = text(super::top_line(None, Some(&went), width));
            assert!(
                t.width() + super::CLOSE_W as usize <= width as usize,
                "{width}: {t}"
            );
        }
        assert!(text(super::top_line(None, Some(&went), 30)).ends_with('…'));
    }

    /// The watch keeps on through a failed or slow call; it stops once
    /// the daemon says nothing is on its way (after one was, or the
    /// grace), or at the cap.
    #[test]
    fn the_watch_stops_only_on_a_real_answer() {
        assert_eq!(super::answer_of(Err(anyhow::anyhow!("timed out"))), None);
        assert_eq!(super::answer_of(Ok(serde_json::Value::Null)), Some(None));
        let s = std::time::Duration::from_secs;
        assert!(!super::outbox_done(Some(true), true, s(1)), "on its way");
        assert!(
            !super::outbox_done(Some(false), false, s(1)),
            "not started yet"
        );
        assert!(!super::outbox_done(None, true, s(1)), "a failed call");
        assert!(!super::outbox_done(None, true, s(60)), "failed calls");
        assert!(super::outbox_done(Some(false), true, s(1)), "delivered");
        assert!(
            super::outbox_done(Some(false), false, s(6)),
            "never started"
        );
        assert!(super::outbox_done(None, true, s(151)), "the cap");
    }

    /// The switcher: every agent on the row, clickable where it is drawn;
    /// the key goes round them.
    #[test]
    fn the_switcher_row_says_where_each_agent_is() {
        use unicode_width::UnicodeWidthStr;
        let agent = |n: &str, m: &str, active: bool| (n.to_string(), m.to_string(), active, true);
        let mut bar = super::SwitchBar {
            agents: vec![agent("claude", "✻", true), agent("codex", ">_", false)],
            info: "fresh 2h ago · 14 earlier".into(),
            limited: false,
            key: "⌥s".into(),
            notice: None,
            hint: None,
        };
        let (line, hits) = bar.line();
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(
            text,
            " ✻ claude │ >_ codex   fresh 2h ago · 14 earlier · ⌥s or click to switch"
        );
        // Each hit covers exactly its agent's text.
        for (a, b, name) in &hits {
            let mut col = 0;
            let covered: String = text
                .chars()
                .filter(|c| {
                    let at = col;
                    col += c.to_string().width() as u16;
                    (*a..*b).contains(&at)
                })
                .collect();
            assert!(covered.trim().ends_with(name.as_str()), "{covered:?}");
        }
        assert_eq!(hits.len(), 2);
        assert_eq!(bar.next().as_deref(), Some("codex"));
        bar.agents[0].2 = false;
        bar.agents[1].2 = true;
        assert_eq!(bar.next().as_deref(), Some("claude"), "round again");
        // The key skips agents without an overlord (it never creates one).
        bar.agents
            .push(("opencode".into(), "o".into(), false, false));
        assert_eq!(bar.next().as_deref(), Some("claude"));
        bar.agents[0].3 = false;
        assert_eq!(bar.next(), None);
        let (line, _) = bar.line();
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            text.ends_with("click to switch") && !text.contains("⌥s"),
            "{text}"
        );
        // The switch key with one overlord: a passing hint, the info kept.
        bar.info = "out of usage until 3:00pm: switch to another".into();
        bar.hint = Some(ONLY_ONE.into());
        let (line, _) = bar.line();
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            text.contains("out of usage until 3:00pm") && text.ends_with(ONLY_ONE),
            "{text}"
        );
        bar.hint = None;
        bar.agents[0].3 = true;
        bar.agents.pop();
        // A failed switch says why, in place of the hints.
        bar.notice = Some("codex isn't installed".into());
        let (line, _) = bar.line();
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.ends_with("codex isn't installed"), "{text}");
    }

    fn b(k: &str, c: &str) -> (String, String) {
        (k.to_string(), c.to_string())
    }

    #[test]
    fn copy_mode_table_gives_prompts_and_hints() {
        // vi, as a user might have it.
        let vi = ModeKeys::from_bindings(&[
            b("Enter", "send-keys -X copy-pipe-and-cancel"),
            b("Space", "send-keys -X begin-selection"),
            b(
                "/",
                r#"command-prompt -P -T search -p "(search down)" { send-keys -X search-forward -- "%%" }"#,
            ),
            b(
                "5",
                r#"command-prompt -NP -I 5 -p (repeat) { send-keys -N "%%" }"#,
            ),
            b(
                "f",
                r#"command-prompt -1P -p "(jump forward)" { send-keys -X jump-forward -- "%%" }"#,
            ),
            b("q", "send-keys -X cancel"),
            b("v", "send-keys -X begin-selection"),
            b("y", "send-keys -X copy-pipe-and-cancel pbcopy"),
            b(
                "MouseDragEnd1Pane",
                "send-keys -X copy-pipe-and-cancel pbcopy",
            ),
        ]);
        assert_eq!(vi.hints, "v select · y copy · / search · q leave");
        let ev = |c| {
            let mut k = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
            k.kind = KeyEventKind::Press;
            k
        };
        let p = vi.prompt_for(&ev('f'), "%0").unwrap();
        assert!(p.single && p.label == "(jump forward)");
        assert!(matches!(p.action, Action::Copy(ref c) if c == "jump-forward"));
        let p = vi.prompt_for(&ev('5'), "%0").unwrap();
        assert!(!p.single && p.numeric && p.text == "5" && matches!(p.action, Action::Repeat));
        // 5j: j ends the count.
        let mut p = vi.prompt_for(&ev('5'), "%0").unwrap();
        assert!(matches!(p.key(&ev('2')), PromptStep::Typing));
        assert!(matches!(p.key(&ev('j')), PromptStep::CountThen(ref n) if n == "52"));
        assert!(vi.prompt_for(&ev('j'), "%0").is_none());

        // emacs defaults: incremental search runs as a plain search.
        let emacs = ModeKeys::from_bindings(&[
            b("C-Space", "send-keys -X begin-selection"),
            b("M-w", "send-keys -X copy-pipe-and-cancel"),
            b(
                "C-s",
                r##"command-prompt -Pi -I "#{pane_search_string}" -T search -p "(search down)" { send-keys -X search-forward-incremental -- "%%" }"##,
            ),
            b("q", "send-keys -X cancel"),
        ]);
        assert_eq!(
            emacs.hints,
            "c-space select · m-w copy · c-s search · q leave"
        );
        let p = &emacs.prompts[0];
        assert!(matches!(p.action, Action::Copy(ref c) if c == "search-forward"));
        assert_eq!(p.initial, "#{pane_search_string}");
    }

    use super::*;

    fn ev(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        let mut k = KeyEvent::new(code, m);
        k.kind = KeyEventKind::Press;
        k
    }

    fn name(k: KeyEvent) -> String {
        match tmux_key(&k) {
            Some(TmuxKey::Named(n)) => n,
            Some(TmuxKey::Text(t)) => format!("text:{t}"),
            None => "none".into(),
        }
    }

    #[test]
    fn keys_map_to_tmux_names() {
        assert_eq!(name(ev(KeyCode::Char('a'), KeyModifiers::NONE)), "text:a");
        assert_eq!(name(ev(KeyCode::Char('A'), KeyModifiers::SHIFT)), "text:A");
        assert_eq!(name(ev(KeyCode::Char('c'), KeyModifiers::CONTROL)), "C-c");
        assert_eq!(name(ev(KeyCode::Char('x'), KeyModifiers::ALT)), "M-x");
        assert_eq!(name(ev(KeyCode::Enter, KeyModifiers::NONE)), "Enter");
        assert_eq!(name(ev(KeyCode::Enter, KeyModifiers::SHIFT)), "S-Enter");
        assert_eq!(name(ev(KeyCode::Esc, KeyModifiers::NONE)), "Escape");
        assert_eq!(name(ev(KeyCode::Backspace, KeyModifiers::NONE)), "BSpace");
        assert_eq!(name(ev(KeyCode::BackTab, KeyModifiers::SHIFT)), "BTab");
        assert_eq!(name(ev(KeyCode::PageUp, KeyModifiers::NONE)), "PPage");
        assert_eq!(name(ev(KeyCode::Up, KeyModifiers::CONTROL)), "C-Up");
    }

    #[test]
    fn the_close_button_is_the_top_rows_last_cells() {
        assert!(super::hits_close(80, 79));
        assert!(super::hits_close(80, 77));
        assert!(!super::hits_close(80, 76));
        assert!(!super::has_top(3));
        assert!(super::has_top(4));
    }

    #[test]
    fn option_keys_close_the_overlay() {
        let cfg = rlord_core::config::Config::default();
        let keys = OverlayKeys::from_config(&cfg, false);
        let k = |c, m| keys.closes(&ev(KeyCode::Char(c), m));
        // The fallback characters only when it's on.
        assert!(!k('∂', KeyModifiers::NONE));
        let on = OverlayKeys::from_config(&cfg, true);
        assert!(on.closes(&ev(KeyCode::Char('∂'), KeyModifiers::NONE)));
        assert!(!on.closes(&ev(KeyCode::Char('d'), KeyModifiers::NONE)));
        assert!(k('o', KeyModifiers::ALT));
        assert!(k('d', KeyModifiers::ALT));
        // (Once the overlord's other session's key: now the overlord's own.)
        assert!(!k('m', KeyModifiers::ALT));
        assert!(!k('o', KeyModifiers::NONE));
        assert!(!keys.closes(&ev(KeyCode::Esc, KeyModifiers::NONE)));
        assert_eq!(parse_key("M-C-x"), Some((true, true, 'x')));
        assert_eq!(parse_key("M-xy"), None);
    }
}
