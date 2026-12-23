//! Terminal dashboard: a thin client over the daemon API. Owns pixels only —
//! every action is one RPC, and the list refreshes on daemon push events.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ansi_to_tui::IntoText;
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout as RLayout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Cell, ListState, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};

mod autoresume;
mod dividers;
mod forkform;
mod groups;
mod importoffer;
mod keyscreen;
mod launcher;
mod mouse;
mod newform;
mod notice;
mod overlay;
mod overlord;
mod record;
mod setupform;
/// A session's status in words (also `rlord show`).
pub mod statustext;
mod tagsform;
mod theme;
mod timed;
use groups::Tab;
use newform::NewForm;
pub use overlay::run as run_overlay;
use serde_json::{json, Value};

use rlord_core::config::{Config, Keys, Layout};
use rlord_core::db::{SessionQuery, SortMode};
use rlord_core::paths;
use rlord_core::timefmt::{fmt_ts, rel_age};
use rlord_core::tmux;
use rlord_core::usage::{Usage, UsageMetric};
use rlord_daemon::client_call;

/// `notice`: said in the status line at the start (a warning from the
/// start-up checks, e.g. the overlord key is taken).
pub fn run(config: Config, notice: Option<String>) -> Result<()> {
    // Start (or upgrade) the daemon, failing with a readable error before
    // touching the terminal.
    rlord_daemon::autostart::ensure_daemon(&paths::socket_path())?;
    let keys = KeyMap::from_config(&config.keys)?;
    let rx = spawn_subscriber();
    let mut terminal = init_terminal();
    let mut app = App::new(rx, config, keys);
    if let Some(n) = notice {
        app.status_line = n;
    }
    let result = app.run(&mut terminal);
    restore_terminal();
    result
}

/// One step in a list of `n`, stopping at the ends.
pub(crate) fn clamp_step(i: usize, n: usize, down: bool) -> usize {
    if down {
        (i + 1).min(n.saturating_sub(1))
    } else {
        i.saturating_sub(1)
    }
}

/// One step in a list of `n`, wrapping round (0 when empty).
pub(crate) fn wrap_step(i: usize, n: usize, down: bool) -> usize {
    match n {
        0 => 0,
        _ if down => (i + 1) % n,
        _ => (i + n - 1) % n,
    }
}

/// For tests: a terminal to hand the key handlers. Never drawn to: they
/// only take it to hand the screen to an editor or tmux. A fixed viewport
/// asks no tty.
#[cfg(test)]
pub(crate) fn handler_term() -> DefaultTerminal {
    ratatui::Terminal::with_options(
        ratatui::backend::CrosstermBackend::new(std::io::stdout()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(Rect::new(0, 0, 80, 24)),
        },
    )
    .unwrap()
}

/// A move in a picker list (the launcher, menus, form pickers): `Some(true)`
/// down, `Some(false)` up. Arrows, plus Ctrl-J/Ctrl-N and Ctrl-K/Ctrl-P as
/// in fzf. Ctrl-J is LF, but in raw mode (always, here) crossterm reports it
/// as Ctrl+'j', never as Enter, so it can't be mistaken for one.
pub(crate) fn picker_step(k: &KeyEvent) -> Option<bool> {
    // Ctrl, not Alt (Ctrl-Alt-J is some other key).
    let ctrl =
        k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT);
    match k.code {
        KeyCode::Down => Some(true),
        KeyCode::Up => Some(false),
        KeyCode::Char('j' | 'n') if ctrl => Some(true),
        KeyCode::Char('k' | 'p') if ctrl => Some(false),
        _ => None,
    }
}

/// `ratatui::init` plus xterm modifyOtherKeys (mode 1), so modified keys
/// such as Shift-Enter arrive distinct from plain ones (rlord's tmux has
/// `extended-keys on` and passes them through). Terminals that don't support
/// it ignore the request; Shift-Enter then reads as Enter.
fn init_terminal() -> DefaultTerminal {
    let t = ratatui::init();
    // The mouse: clicks and the wheel reach the list (see mouse.rs).
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        ratatui::crossterm::event::EnableMouseCapture
    );
    let _ = write!(std::io::stdout(), "\x1b[>4;1m");
    let _ = std::io::stdout().flush();
    t
}

fn restore_terminal() {
    let _ = ratatui::crossterm::execute!(
        std::io::stdout(),
        ratatui::crossterm::event::DisableMouseCapture
    );
    let _ = write!(std::io::stdout(), "\x1b[>4;0m");
    let _ = std::io::stdout().flush();
    ratatui::restore();
}

/// A daemon push: a coarse "something changed" tick, or a UI command the
/// overlord issued.
enum Push {
    Changed,
    Ui(Value),
    /// The daemon's update check found a new newest release.
    Update,
}

/// Background thread: hold an `events.subscribe` connection (as a TUI, so
/// the daemon knows UI commands have somewhere to land) and forward pushes.
/// Reconnects with backoff if the daemon restarts.
fn spawn_subscriber() -> mpsc::Receiver<Push> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || loop {
        if let Ok(mut stream) = UnixStream::connect(paths::socket_path()) {
            let req = json!({"id": 1, "method": "events.subscribe", "params": {"client": "tui"}});
            if writeln!(stream, "{req}").is_ok() {
                let reader = BufReader::new(stream);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    let push = match v["notify"].as_str() {
                        Some("ui") => Push::Ui(v["cmd"].clone()),
                        Some("update") => Push::Update,
                        _ => Push::Changed,
                    };
                    if tx.send(push).is_err() {
                        return; // app gone
                    }
                }
            }
        }
        if tx.send(Push::Changed).is_err() {
            return; // app gone
        }
        std::thread::sleep(Duration::from_secs(1));
    });
    rx
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Preview {
    Pane,
    Log,
}

enum Mode {
    Normal,
    Filter(String),
    Rename(String),
    Describe(String),
    /// The tags editor (`#`).
    Tags(Box<tagsform::TagEditor>),
    /// Renaming a group (tag) on every session: (from, buffer).
    RenameGroup(String),
    NewSession(Box<NewForm>),
    OverlordSetup(Box<overlord::Setup>),
    /// The code-folder form (first run, `:setup`, the overlord's
    /// `confirm_setup`).
    Setup(Box<setupform::SetupForm>),
    /// The fork form (`f`).
    Fork(Box<forkform::ForkForm>),
    OverlordUpgrade(Box<overlord::Upgrade>),
    RemoteOffer(Box<overlord::RemoteOffer>),
    /// The active overlord is out of usage: switch to another agent's?
    LimitSwitch(Box<overlord::LimitSwitch>),
    /// The one-time `[limits] auto_resume` question (`autoresume`).
    /// (When first drawn: keys right after are dropped.)
    AutoResume(timed::Shown),
    /// Initial setup: import existing sessions? (`importoffer`).
    /// (When first drawn: keys right after are dropped.)
    ImportOffer(timed::Shown),
    /// "Quit rlord?" — quitting is deliberate (y/enter), anything else stays.
    ConfirmQuit,
    /// The cheat sheet (`?`).
    Help,
    /// The command launcher (`:`).
    Command(Box<launcher::Launcher>),
    /// The key screen (`:keys`, or the overlord's `open_keys`).
    Keys(Box<keyscreen::KeyScreen>),
    /// The right-click menu of a row or a group.
    Menu(Box<mouse::Menu>),
    /// "Stop web-fix?", before a click does something hard to undo.
    Confirm(Box<mouse::Confirm>),
    /// The error dialog: something the user asked for didn't happen
    /// (`notice.rs`).
    Notice(Box<notice::Notice>),
    /// The error dialog's `Move…`: which folder to continue in.
    MovePath(Box<notice::MovePath>),
    /// The list dividers' settings (`-`, `dividers.rs`).
    Dividers(Box<dividers::DividerDialog>),
}

struct App {
    rx: mpsc::Receiver<Push>,
    config: Config,
    keys: KeyMap,
    /// What the table shows: everything (sessions tab) or the selected
    /// group's members (groups tab).
    sessions: Vec<Value>,
    /// Every session the filter matches (both tabs' source).
    all: Vec<Value>,
    tab: Tab,
    /// Groups tab: (tag, count) column, its selection, and the selected tag
    /// ("" = untagged), kept by name across refreshes.
    groups: Vec<(String, usize)>,
    /// Favourite groups, in the user's order (daemon `tag.order`).
    group_order: Vec<String>,
    group_state: ListState,
    group_sel: Option<String>,
    /// Groups tab: keys go to the group column (else to the sessions).
    group_focus: bool,
    table: TableState,
    show_archived: bool,
    sort: SortMode,
    reverse: bool,
    /// What the Usage column shows (and the usage sort sorts by).
    usage: UsageMetric,
    filter: String,
    /// The view's own query under what the user searches: the default
    /// view's, or the last one the overlord set (`apply_view`); empty once
    /// the user clears the filter. Entering a session goes back to it
    /// (`entered`).
    base_filter: String,
    /// The description being edited had line breaks: the one-row editor
    /// shows them as spaces (this text). Saved only if edited.
    describe_joined: Option<String>,
    mode: Mode,
    preview: Preview,
    preview_text: String,
    preview_rich: Option<Text<'static>>,
    /// Sub-agents of the selected session (refreshed with the preview).
    agents: Vec<Value>,
    /// Names of the selected session's forks, live or archived (fetched
    /// with the preview, only for a row whose `fork_count` says it has any).
    forks: Vec<String>,
    /// Which row (and fork count) `forks` was loaded for.
    forks_for: Option<(String, u64)>,
    status_line: String,
    dirty: bool,
    last_preview: Instant,
    /// The highlight moved: refresh the preview once keys pause (moving
    /// itself must never wait on tmux or the daemon).
    preview_due: Option<Instant>,
    /// Which session the preview and sub-agents were loaded for: while the
    /// highlight moves they belong to another row and aren't shown.
    preview_for: Option<String>,
    /// The appearance watcher thread is running.
    watching_appearance: bool,
    /// The system's appearance as last applied (theme families follow it).
    dark: bool,
    /// Latest appearance from the watcher thread (asking macOS spawns a
    /// process, which the draw loop must never wait on).
    system_dark: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The overlord's fixed row at the top of the list (1 when shown: not
    /// while filtering): unnumbered, so digits count the fleet below it.
    overlord_rows: usize,
    /// The overlord's conversations (`overlord.conversations`: the current
    /// one and the earlier ones), loaded when its row is selected and again
    /// on each daemon change notice (not on the preview's timer).
    convs: Value,
    /// `convs` needs reloading (something changed since it was loaded).
    convs_stale: bool,
    /// Which of them the preview shows: 0 the live pane, n the nth earlier
    /// conversation (newest first).
    conv_sel: usize,
    /// That conversation's text, by id (read once).
    conv_text: Option<(String, String)>,
    /// Session to select once the next refresh lands (set by the overlord).
    pending_select: Option<String>,
    /// The overlord asked to open the code-folder form while the user was
    /// busy in another one: `:setup` opens it then.
    pending_setup: Option<Value>,
    /// The code-folder form's suggestion, being worked out on another
    /// thread (`App::open_setup`).
    setup_rx: Option<mpsc::Receiver<Value>>,
    /// The first-run code-folder form was put off (Esc) this run: closing
    /// another dialog doesn't reopen it (`check_setup`).
    setup_put_off: bool,
    /// The auto-resume question was asked (or put off) this run.
    auto_resume_asked: bool,
    /// The question is due: it opens once nothing else is (`poll_auto_resume`).
    auto_resume_pending: bool,
    /// Why the last auto-resume answer wasn't saved.
    auto_resume_error: Option<String>,
    /// The import offer was looked for this run (`start_import_offer`).
    import_offer_checked: bool,
    /// The offer applies, waiting for nothing else to be open.
    import_offer_ready: bool,
    /// The session manager the offer names (Agent Deck), when installed.
    import_offer_from: Option<String>,
    /// A `y` on its way to the overlord (`poll_import_offer`).
    import_send: Option<mpsc::Receiver<Result<Value, String>>>,
    /// `setup.import_offer` on its way (None inside: not reached).
    import_offer_rx: Option<mpsc::Receiver<Option<Value>>>,
    /// Why the last `y` wasn't sent, shown when the offer reopens.
    import_offer_error: Option<String>,
    /// The first-run overlay waits for the offer to close.
    import_then_overlord: bool,
    /// The startup sequence (overlord dialog, model upgrade, Remote
    /// Control offer, then the code folder) is still running: a dialog
    /// closing leads to setup once nothing is open (`continue_startup`).
    startup_chain: bool,
    /// The overlord was just created in the startup sequence: its overlay
    /// opens once the code folder is settled.
    overlay_after_startup: bool,
    /// rlord's code-folder suggestion, once worked out this run: reused by
    /// later opens (`load_suggestion`).
    last_suggestion: Option<Value>,
    /// A setup request on its way to the overlord, and the form it came
    /// from (`poll_setup_send`).
    setup_send: Option<setupform::SetupSend>,
    /// That form, to reopen once nothing else is open (the send failed).
    setup_retry: Option<Box<setupform::SetupForm>>,
    /// A fork on its way (`session.fork` off the UI thread), and its form,
    /// reopened with the error if it fails (`poll_fork`).
    fork_send: Option<forkform::ForkSend>,
    /// That form with its error, to reopen once nothing else is open.
    fork_retry: Option<Box<forkform::ForkForm>>,
    /// Error dialogs waiting for the list (`notice.rs`), and how many of
    /// this run of them were shown ("1 of 3").
    notices: notice::Queue,
    notices_shown: usize,
    /// Recoveries on their way (`session.move {how}`), with their
    /// sessions: each answer is handled.
    recover_send: Vec<notice::RecoverSend>,
    /// Errors sent to the overlord, with their notices (back if one fails).
    report_send: Vec<notice::ReportSend>,
    /// Folder notices' options on their way (`session.get {recovery}`).
    options_send: Vec<notice::OptionsSend>,
    /// Folder notices opened so far (each one's `loading` token).
    notice_seq: u64,
    /// Restart and attach these sessions (a recovery done) at the next
    /// turn of the loop: the last one is attached.
    attach_after: Vec<String>,
    /// A manual-form launch on its way (`session.new` may fetch for a few
    /// seconds: never on this thread), and the form it came from
    /// (`poll_launch`).
    launch_send: Option<newform::LaunchSend>,
    /// That form, to reopen with its error once nothing else is open.
    launch_retry: Option<Box<newform::NewForm>>,
    /// An `n` form's request on its way to the overlord (a stopped one
    /// takes a while to start), and the form it came from
    /// (`poll_request`).
    request_send: Option<newform::LaunchSend>,
    /// `n` forms whose request wasn't delivered, oldest first, each to
    /// reopen with its error once nothing else is open.
    request_retry: std::collections::VecDeque<Box<newform::NewForm>>,
    /// The overlay asked for (`show_overlord`, `land_in_overlord`): only
    /// its error is said.
    landing: Option<mpsc::Receiver<std::result::Result<Value, String>>>,
    /// That overlay was asked for from the overlord's row
    /// (`enter_overlord`): once it opens, the search goes as entering a
    /// session clears it (`entered`, with this id).
    landing_entered: Option<Option<String>>,
    /// This list runs inside rlord's tmux, where the overlord's row opens
    /// the overlay (a popup) rather than going full screen. (Tests set it.)
    in_rlord_tmux: bool,
    /// Tests: the daemon calls made, and canned answers (no socket).
    #[cfg(test)]
    rpc: TestRpc,
    /// The sent form's (first run, overlay after), for the overlord's
    /// answer (`open_setup_from`).
    setup_reply_flags: Option<(bool, bool)>,
    /// The selection as last saved with the daemon (kept across restarts).
    saved_sel: Option<String>,
    /// Last view reported to the daemon (so the overlord sees what we show).
    reported_view: Value,
    /// What is where on screen, rebuilt each frame (see mouse.rs).
    hits: mouse::Hits,
    /// The last left click, for telling a double-click.
    last_click: Option<(Instant, String)>,
    /// The last event was pointer motion that changed nothing: no need to
    /// draw again for it (motion arrives in floods).
    idle_motion: bool,
    /// The session whose list row is under the pointer (by id), and where
    /// the pointer is: its status in words shows in a popup there
    /// (`statustext`). Cleared by anything but pointer motion (a key, the
    /// wheel, a click, focus loss) and by a list refresh, which can move
    /// rows under a pointer that stays put.
    hover_row: Option<(String, u16, u16)>,
    /// The list was refreshed since the pointer last moved: drop the
    /// popup if its session is no longer the row under the pointer.
    hover_stale: bool,
    /// Preview: lines scrolled up from the bottom (0: following the end),
    /// how far it can go (set when drawn), and the text's length when last
    /// loaded (so new output doesn't move a scrolled view).
    preview_scroll: usize,
    preview_scroll_max: std::cell::Cell<usize>,
    preview_len: usize,
    /// The newest rlord release the daemon's check found
    /// (`update.status`), and when it was last asked: the header says
    /// when it's newer than this TUI.
    update_latest: Option<String>,
    update_asked: Option<Instant>,
    /// How this copy of rlord is updated (by how it was installed).
    update_command: &'static str,
}

impl App {
    fn new(rx: mpsc::Receiver<Push>, config: Config, keys: KeyMap) -> Self {
        App {
            usage: config.usage,
            rx,
            config,
            keys,
            sessions: Vec::new(),
            all: Vec::new(),
            tab: Tab::Sessions,
            groups: Vec::new(),
            group_order: Vec::new(),
            group_state: ListState::default(),
            group_sel: None,
            group_focus: false,
            table: TableState::default().with_selected(0),
            show_archived: false,
            sort: SortMode::Activity,
            reverse: false,
            filter: String::new(),
            base_filter: String::new(),
            describe_joined: None,
            mode: Mode::Normal,
            preview: Preview::Pane,
            preview_text: String::new(),
            preview_rich: None,
            agents: Vec::new(),
            forks: Vec::new(),
            forks_for: None,
            status_line: String::new(),
            dirty: true,
            last_preview: Instant::now() - Duration::from_secs(10),
            preview_due: None,
            preview_for: None,
            watching_appearance: false,
            dark: true,
            system_dark: Default::default(),
            overlord_rows: 0,
            convs: Value::Null,
            convs_stale: true,
            conv_sel: 0,
            conv_text: None,
            pending_select: None,
            pending_setup: None,
            setup_rx: None,
            launch_send: None,
            launch_retry: None,
            request_send: None,
            request_retry: Default::default(),
            landing: None,
            landing_entered: None,
            in_rlord_tmux: !cfg!(test) && tmux::inside_rlord(),
            #[cfg(test)]
            rpc: TestRpc::default(),
            setup_put_off: false,
            auto_resume_asked: false,
            auto_resume_pending: false,
            auto_resume_error: None,
            import_offer_checked: false,
            import_offer_ready: false,
            import_offer_from: None,
            import_send: None,
            import_offer_rx: None,
            import_offer_error: None,
            import_then_overlord: false,
            startup_chain: false,
            overlay_after_startup: false,
            last_suggestion: None,
            setup_send: None,
            setup_retry: None,
            fork_send: None,
            fork_retry: None,
            notices: Default::default(),
            notices_shown: 0,
            recover_send: Vec::new(),
            report_send: Vec::new(),
            options_send: Vec::new(),
            notice_seq: 0,
            attach_after: Vec::new(),
            setup_reply_flags: None,
            saved_sel: None,
            reported_view: Value::Null,
            hits: Default::default(),
            last_click: None,
            idle_motion: false,
            hover_row: None,
            hover_stale: false,
            preview_scroll: 0,
            preview_scroll_max: Default::default(),
            preview_len: 0,
            update_latest: None,
            update_asked: None,
            update_command: rlord_core::releases::Install::own().command(),
        }
    }

    /// `method` on the daemon, its error handed back (`call_for` makes a
    /// user action's failure a notice).
    fn call_raw(&mut self, method: &str, params: Value) -> Result<Value> {
        #[cfg(not(test))]
        let r = client_call(&paths::socket_path(), method, params);
        // (Tests never reach a daemon: recorded, and answered from
        // `rpc.answers` or as if no daemon ran.)
        #[cfg(test)]
        let r = self.rpc.call(method, params);
        r
    }

    /// `method` on the daemon; a failure on the status line (look-ups and
    /// background calls; a user action uses `call_for`).
    fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        match self.call_raw(method, params) {
            Ok(v) => Some(v),
            Err(e) => {
                self.status_line = format!("error: {e:#}");
                None
            }
        }
    }

    /// `method` on another thread, so the list never waits on it (the
    /// overlord may be starting): its answer comes on the receiver.
    fn spawn_call(
        &mut self,
        method: &str,
        params: Value,
    ) -> mpsc::Receiver<std::result::Result<Value, String>> {
        let (tx, rx) = mpsc::channel();
        // (Tests: recorded with its sender, for the test to answer.)
        #[cfg(test)]
        self.rpc.spawned.push((method.to_string(), params, tx));
        #[cfg(not(test))]
        {
            let method = method.to_string();
            std::thread::spawn(move || {
                let r = client_call(&paths::socket_path(), &method, params)
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(r);
            });
        }
        rx
    }

    /// Make `agent`'s overlord the active one (the row's menu,
    /// `:overlord <agent>`): started, or created the first time. The one
    /// it replaces keeps running with its conversation.
    pub(crate) fn switch_overlord(&mut self, agent: &str) {
        if let Err(e) = self.try_switch_overlord(agent) {
            // (The overlord is what failed: no "ask the overlord".)
            let mut n = notice::plain("switch the overlord", &notice::error_text(&e), None);
            n.report.can_ask = false;
            self.notify(n);
        }
    }

    /// `switch_overlord`, handing a failure back (the limit offer keeps
    /// its dialog open on one).
    pub(crate) fn try_switch_overlord(&mut self, agent: &str) -> Result<()> {
        {
            let v = client_call(
                &paths::socket_path(),
                "overlord.switch",
                json!({"agent": agent}),
            )?;
            let label = rlord_core::agents::Agent::parse(agent).map_or(agent, |a| a.label());
            self.status_line = match (v["switched"] == true, v["created"] == true) {
                (false, _) => format!("the overlord is already on {label}"),
                (true, true) => format!("the overlord is now on {label} (a new one)"),
                (true, false) => {
                    format!("the overlord is now on {label}, where you left it")
                }
            };
            self.dirty = true;
        }
        Ok(())
    }

    /// Schedule the selected session to carry on once its usage limit
    /// resets (its menu, `:resume after limit`).
    pub(crate) fn resume_after_limit(&mut self) {
        let Some(id) = self.selected_id() else {
            return;
        };
        let tried = "schedule a resume after the limit";
        if let Some(v) = self.call_for(tried, Some(&id), "limits.resume", json!({"sessions": [id]}))
        {
            match (
                v["scheduled"][0]["at"].as_str(),
                v["skipped"][0]["why"].as_str(),
            ) {
                (Some(at), _) => {
                    self.status_line = format!(
                        "it will be sent \"{}\" at {at}, unless you use it first",
                        v["message"].as_str().unwrap_or("continue")
                    )
                }
                (None, why) => self.notify(notice::plain(
                    tried,
                    &format!(
                        "not scheduled: {}",
                        why.unwrap_or("the daemon didn't say why")
                    ),
                    Some(&id),
                )),
            }
            self.dirty = true;
        }
    }

    /// Call off the selected session's scheduled resume (its menu,
    /// `:cancel resume`).
    pub(crate) fn cancel_resume(&mut self) {
        let Some(id) = self.selected_id() else {
            return;
        };
        let tried = "cancel the scheduled resume";
        if let Some(v) = self.call_for(
            tried,
            Some(&id),
            "limits.resume",
            json!({"sessions": [id], "cancel": true}),
        ) {
            match v["skipped"][0]["why"].as_str() {
                Some(why) => self.notify(notice::plain(
                    tried,
                    &format!("not cancelled: {why}"),
                    Some(&id),
                )),
                None => self.status_line = "resume cancelled: it stays stopped".into(),
            }
            self.dirty = true;
        }
    }

    /// Show `m` in the Usage column (the toolbar, its key, `:usage`), saved
    /// with the daemon so it's kept across restarts, over config `usage`;
    /// None forgets the pick (config `usage` again). Only once saved: if
    /// the daemon can't, nothing changes and the status line says why.
    pub(crate) fn set_usage(&mut self, m: Option<UsageMetric>) {
        if self
            .call_for(
                "change the Usage column",
                None,
                "ui.usage",
                json!({"usage": m.map(UsageMetric::label)}),
            )
            .is_none()
        {
            return;
        }
        self.usage = m.unwrap_or(self.config.usage);
        self.dirty = true;
        self.status_line = match m {
            Some(m) => format!("Usage column: {}", m.title()),
            None => format!("Usage column: {} (config.toml)", self.usage.title()),
        };
    }

    fn query(&self) -> Value {
        let mut q = SessionQuery {
            sort: self.sort,
            reverse: self.reverse,
            ..Default::default()
        };
        q.apply_search_text(&self.filter);
        json!({
            "archived": if self.show_archived { "only" } else { "live" },
            "sort": q.sort.label(),
            "reverse": q.reverse,
            "usage": self.usage.label(),
            "status": q.status,
            "tag": q.tag,
            "agent": q.agent,
            "project": q.project,
            "group": q.group,
            "search": q.search,
            "folder_gone": q.folder_gone,
        })
    }

    fn refresh(&mut self) {
        // (A daemon change notice or an action: the overlord's
        // conversations may have changed too.)
        self.convs_stale = true;
        // Rows may move under the pointer: the popup is checked again.
        self.hover_stale = true;
        let q = self.query();
        // The selection follows the session, not the row: a re-sort or the
        // overlord rows appearing must not move it to another session.
        let keep = self.selected_id();
        if let Some(v) = self.call("session.list", q) {
            self.all = v.as_array().cloned().unwrap_or_default();
            self.sessions = self.all.clone();
            // The overlord heads the live list — but not while searching,
            // where it would only steal the top match — and isn't in groups.
            self.overlord_rows = 0;
            if self.tab == Tab::Groups {
                if let Some(o) = self.call("tag.order", json!({})) {
                    self.group_order = o["order"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                }
                self.regroup();
            } else if self.filter.trim().is_empty() && !self.show_archived {
                if let Some(o) = self
                    .call("overlord.get", json!({}))
                    .filter(|o| !o.is_null())
                {
                    // Out of usage: offer another agent's (once a limit).
                    self.offer_limit_switch(&o);
                    self.sessions.insert(0, o);
                    self.overlord_rows = 1;
                }
            }
            // A session is limited and auto-resume isn't chosen: ask once.
            self.offer_auto_resume();
            self.close_answered_auto_resume();
            let n = self.sessions.len();
            let sel = self.table.selected().unwrap_or(0);
            let at = keep
                .as_deref()
                .and_then(|id| self.sessions.iter().position(|s| s["id"] == id));
            self.table.select(if n == 0 {
                None
            } else {
                Some(at.unwrap_or(sel.min(n - 1)))
            });
            if let Some(id) = self.pending_select.take() {
                if let Some(i) = self.sessions.iter().position(|s| s["id"] == id.as_str()) {
                    self.table.select(Some(i));
                }
            }
        }
        self.report_view();
        self.ask_update_status();
        self.dirty = false;
        self.refresh_preview();
    }

    /// The daemon's newest known release (`update.status`): at the first
    /// refresh, then at most every `UPDATE_ASK`, and right after the daemon
    /// says it found a new one (`Push::Update`). Quiet on failure (an
    /// older daemon has no such method).
    fn ask_update_status(&mut self) {
        if self.update_asked.is_some_and(|t| t.elapsed() < UPDATE_ASK) {
            return;
        }
        let r = client_call(&paths::socket_path(), "update.status", json!({}));
        self.took_update_status(r);
    }

    /// `update.status`'s answer: kept, and the next ask waits
    /// `UPDATE_ASK`. A failed call waits for nothing (the next refresh
    /// asks again).
    fn took_update_status(&mut self, r: Result<Value>) {
        if let Ok(v) = r {
            self.update_asked = Some(Instant::now());
            self.update_latest = v["latest"].as_str().map(str::to_string);
        }
    }

    /// Tell the daemon what the list shows (and whether the overlord is up),
    /// when that changed.
    fn report_view(&mut self) {
        let view = self.current_view();
        if view != self.reported_view {
            self.call("ui.view.report", json!({"view": view}));
            self.reported_view = view;
        }
    }

    fn quit_hint(&mut self) {
        self.status_line = format!("to quit rlord press {}", self.keys.label(Action::Quit));
    }

    fn draw_confirm_quit(&self, f: &mut Frame) {
        let area = newform::centered(f.area(), 46, 7);
        f.render_widget(ratatui::widgets::Clear, area);
        let lines = vec![
            Line::from(""),
            Line::from("  Quit rlord? Your sessions keep running.").bold(),
            Line::from(""),
            keys_line(&[
                ("y/enter", "quit", Cap::Context),
                ("any key", "stay", Cap::Global),
            ]),
        ];
        self.modal_hits(f.area(), area, &lines);
        f.render_widget(Paragraph::new(lines).block(theme::modal("Quit")), area);
    }

    /// For the mouse: a modal drawn in `area` over the screen, its text
    /// `lines` starting inside the border and padding. Nothing under it
    /// can be clicked; its keycaps can.
    pub(crate) fn modal_hits(&self, screen: Rect, area: Rect, lines: &[Line]) {
        self.hits.add(screen, mouse::Hit::Outside);
        self.hits.add(area, mouse::Hit::Inside);
        self.hits.keycaps(area.x + 2, area.y + 1, lines);
    }

    fn selected_is_overlord(&self) -> bool {
        self.selected().is_some_and(is_overlord_role)
    }

    fn selected(&self) -> Option<&Value> {
        self.table.selected().and_then(|i| self.sessions.get(i))
    }

    fn selected_id(&self) -> Option<String> {
        self.selected()
            .and_then(|s| s["id"].as_str())
            .map(str::to_string)
    }

    /// The text of the overlord's earlier conversation the preview is on
    /// (read once: it no longer changes).
    fn conversation_text(&mut self) -> String {
        let Some(id) = self
            .earlier_convs()
            .get(self.conv_sel - 1)
            .and_then(|c| c["id"].as_str())
            .map(str::to_string)
        else {
            return String::new();
        };
        if let Some((have, text)) = &self.conv_text {
            if *have == id {
                return text.clone();
            }
        }
        let text = match client_call(
            &paths::socket_path(),
            "overlord.conversation",
            json!({"id": id}),
        ) {
            Ok(v) => v["messages"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|m| {
                            let who = match m["who"].as_str().unwrap_or("") {
                                "you" => "you",
                                "agent" => "overlord",
                                w => w,
                            };
                            format!("{who} ▸ {}\n", m["text"].as_str().unwrap_or(""))
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            Err(e) => format!("(can't show it: {e:#})"),
        };
        self.conv_text = Some((id, text.clone()));
        text
    }

    /// The highlight moved: redraw now, load its preview and details when
    /// the keys pause.
    pub(crate) fn preview_soon(&mut self) {
        self.preview_due = Some(Instant::now() + PREVIEW_SETTLE);
    }

    /// The selected row's fork names, for the details pane: its row carries
    /// only counts (`fork_count`), so the list comes from `session.get`,
    /// with the preview once the highlight settles, and only again when
    /// the row or its count changes. None to fetch for a row with no forks.
    fn load_forks(&mut self, s: &Value) {
        let id = s["id"].as_str().unwrap_or("").to_string();
        let count = s["fork_count"].as_u64().unwrap_or(0);
        if self.forks_for.as_ref() == Some(&(id.clone(), count)) {
            return;
        }
        self.forks = if count == 0 {
            Vec::new()
        } else {
            client_call(&paths::socket_path(), "session.get", json!({"ref": id}))
                .map(|v| fork_names(&v))
                .unwrap_or_default()
        };
        self.forks_for = Some((id, count));
    }

    /// `forks`, if they were loaded for row `s` as it is now.
    fn loaded_forks(&self, s: &Value) -> Option<&[String]> {
        let key = (
            s["id"].as_str().unwrap_or("").to_string(),
            s["fork_count"].as_u64().unwrap_or(0),
        );
        (self.forks_for.as_ref() == Some(&key)).then_some(self.forks.as_slice())
    }

    fn refresh_preview(&mut self) {
        self.last_preview = Instant::now();
        self.preview_due = None;
        // Another session: its preview starts at the end again.
        if self.preview_for != self.selected_id() {
            self.preview_scroll = 0;
            self.convs_stale = true;
        }
        self.preview_for = self.selected_id();
        // Remember where the user is (once the highlight settles), so a
        // restarted list comes back to it.
        if self.preview_for.is_some() && self.preview_for != self.saved_sel {
            self.saved_sel = self.preview_for.clone();
            self.call("ui.selected", json!({"id": self.saved_sel}));
        }
        let Some(s) = self.selected().cloned() else {
            self.preview_text.clear();
            self.agents.clear();
            self.forks.clear();
            self.forks_for = None;
            return;
        };
        // The overlord's conversations, while its row is selected: loaded
        // when it gets selected or something changed, not on every tick.
        if is_overlord_role(&s) {
            if self.convs_stale || self.convs.is_null() {
                self.convs =
                    client_call(&paths::socket_path(), "overlord.conversations", json!({}))
                        .unwrap_or(Value::Null);
                self.convs_stale = false;
            }
            self.conv_sel = self.conv_sel.min(self.earlier_convs().len());
        } else {
            self.convs = Value::Null;
            self.conv_sel = 0;
        }
        self.agents = client_call(
            &paths::socket_path(),
            "session.subagents",
            json!({"ref": s["id"].as_str().unwrap_or("")}),
        )
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
        self.load_forks(&s);
        self.preview_rich = None;
        self.preview_text = match self.preview {
            // One of the overlord's earlier conversations, not its pane.
            Preview::Pane if self.conv_sel > 0 => self.conversation_text(),
            Preview::Pane => {
                let running = s["status"] != "stopped";
                match s["tmux_session"].as_str() {
                    Some(name) if running => match tmux::capture_pane_ansi(name) {
                        Ok(raw) => {
                            // A detached window keeps its last client's size
                            // (often huge), so the pane's tail is blank rows:
                            // drop those and show the last rows with content.
                            let raw = raw.trim_end().to_string();
                            // Also collapse runs of blank rows: TUIs pin a
                            // footer to the bottom of a tall pane, leaving a
                            // void between content and footer.
                            self.preview_rich = raw.as_bytes().into_text().ok().map(|t| {
                                let blank = |l: &Line| {
                                    l.spans.iter().all(|sp| sp.content.trim().is_empty())
                                };
                                let mut out: Vec<Line> = Vec::with_capacity(t.lines.len());
                                for l in t.lines {
                                    if blank(&l) && out.last().is_some_and(blank) {
                                        continue;
                                    }
                                    out.push(l);
                                }
                                while out.last().is_some_and(blank) {
                                    out.pop();
                                }
                                Text::from(out)
                            });
                            raw
                        }
                        Err(e) => format!("(no pane: {e})"),
                    },
                    _ => "(session stopped — press r to restart)".to_string(),
                }
            }
            Preview::Log => {
                let id = s["id"].as_str().unwrap_or("").to_string();
                match client_call(
                    &paths::socket_path(),
                    "session.log",
                    json!({"ref": id, "limit": 40}),
                ) {
                    Ok(v) => v
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|e| {
                                    format!(
                                        "{}  {:<22} {}",
                                        fmt_ts(e["ts"].as_i64().unwrap_or(0)),
                                        e["kind"].as_str().unwrap_or("?"),
                                        e["payload"]
                                            .as_object()
                                            .filter(|m| !m.is_empty())
                                            .map(|_| e["payload"].to_string())
                                            .unwrap_or_default()
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default(),
                    Err(e) => format!("(log unavailable: {e})"),
                }
            }
        };
        // Scrolled up: new output arrives below, the view stays where it is.
        let len = match &self.preview_rich {
            Some(rich) => rich.lines.len(),
            None => self.preview_text.lines().count(),
        };
        if self.preview_scroll > 0 {
            self.preview_scroll += len.saturating_sub(self.preview_len);
        }
        self.preview_len = len;
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        self.startup();
        self.apply_theme();
        loop {
            self.follow_appearance();
            let refreshed = if self.dirty {
                self.refresh();
                true
            } else if self.preview_due.is_some_and(|t| Instant::now() >= t)
                || (self.preview_due.is_none()
                    && self.last_preview.elapsed()
                        > Duration::from_millis(self.config.preview_refresh_ms))
            {
                self.refresh_preview();
                true
            } else {
                false
            };
            // (Pointer motion that changed nothing: the screen is as drawn.)
            if refreshed || !std::mem::take(&mut self.idle_motion) {
                terminal.draw(|f| self.draw(f))?;
                // Refreshed under a pointer that stayed put: keep the popup
                // only if its session is still the row there (the hit
                // map is the one just drawn).
                if std::mem::take(&mut self.hover_stale) {
                    let keep = self.hover_row.as_ref().is_some_and(|(id, x, y)| {
                        hover_still_there(self.hits.under_popup(*x, *y), &self.sessions, id)
                    });
                    if !keep && self.hover_row.take().is_some() {
                        terminal.draw(|f| self.draw(f))?;
                    }
                }
            }

            let mut tick = Duration::from_millis(self.config.preview_refresh_ms.clamp(50, 250));
            if let Some(due) = self.preview_due {
                tick = tick.min(due.saturating_duration_since(Instant::now()));
            }
            if event::poll(tick)? {
                let ev = event::read()?;
                if !matches!(&ev, Event::Mouse(m) if m.kind == event::MouseEventKind::Moved) {
                    self.hover_row = None;
                }
                let quit = match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        self.handle_key(k, terminal)?
                    }
                    Event::Mouse(m) => self.handle_mouse(m, terminal)?,
                    _ => false,
                };
                if quit {
                    return Ok(());
                }
            }
            // Daemon pushes: coalesce everything queued into one refresh.
            let mut pushed = false;
            while let Ok(p) = self.rx.try_recv() {
                pushed = true;
                match p {
                    Push::Ui(cmd) => self.handle_ui_cmd(cmd),
                    // Asked for at the refresh this push brings.
                    Push::Update => self.update_asked = None,
                    Push::Changed => {}
                }
            }
            if pushed {
                self.dirty = true;
            }
            if self.poll_setup()
                || self.poll_setup_send()
                || self.poll_fork()
                || self.poll_request()
                || self.poll_launch()
                || self.poll_landing()
                || self.poll_import_offer()
                || self.poll_auto_resume()
                || self.poll_notices()
            {
                self.dirty = true;
            }
            // A recovery done: restarted and attached, as Enter would have
            // (several at once: the last one; the others restarted), once
            // the list is in front again.
            if let Some(id) = self.take_attach_after() {
                if self.select_recovered(&id) {
                    self.attach(terminal)?;
                }
                self.dirty = true;
            }
            self.continue_startup();
        }
    }

    /// One key press, in whatever mode the list is in (a click on something
    /// that names a key comes through here too). Returns true to quit.
    fn handle_key(&mut self, k: KeyEvent, terminal: &mut DefaultTerminal) -> Result<bool> {
        // Quitting rlord takes the real quit key; the reflexive
        // ones (Ctrl-C, and q in the list) just say what it is.
        let listening = matches!(&self.mode, Mode::Keys(ks) if ks.listening());
        if !listening && k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c')
        {
            self.quit_hint();
            return Ok(false);
        }
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => return self.handle_normal(k, terminal),
            Mode::Filter(buf) => self.handle_input(k, buf, InputKind::Filter, terminal)?,
            Mode::Rename(buf) => self.handle_input(k, buf, InputKind::Rename, terminal)?,
            Mode::Describe(buf) => self.handle_input(k, buf, InputKind::Describe, terminal)?,
            Mode::Tags(ed) => self.handle_tags_form(k, ed),
            Mode::RenameGroup(buf) => {
                self.handle_input(k, buf, InputKind::RenameGroup, terminal)?
            }
            Mode::NewSession(form) => {
                if let Some(form) = self.handle_form(k, form, terminal)? {
                    self.mode = Mode::NewSession(form);
                }
            }
            Mode::OverlordSetup(s) => self.handle_setup(k, s),
            Mode::Setup(f) => self.handle_setup_form(k, f),
            Mode::Fork(f) => self.handle_fork_form(k, f),
            Mode::OverlordUpgrade(u) => self.handle_upgrade(k, u),
            Mode::RemoteOffer(o) => self.handle_remote_offer(k, o),
            Mode::LimitSwitch(l) => self.handle_limit_switch(k, l),
            Mode::AutoResume(t) => self.handle_auto_resume(k, t),
            Mode::ImportOffer(t) => self.handle_import_offer(k, t),
            Mode::Help => {}
            Mode::Command(l) => self.handle_launcher(k, l, terminal)?,
            Mode::Keys(ks) => self.handle_keys(k, ks),
            Mode::Menu(m) => return self.handle_menu(k, m, terminal),
            Mode::Confirm(c) => return self.handle_confirm(k, *c, terminal),
            Mode::Notice(n) => self.handle_notice(k, n),
            Mode::MovePath(m) => self.handle_move_path(k, m)?,
            Mode::Dividers(d) => self.handle_dividers(k, d),
            Mode::ConfirmQuit => {
                if matches!(
                    k.code,
                    KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y')
                ) {
                    return Ok(true);
                }
                self.status_line.clear();
            }
        }
        Ok(false)
    }

    /// Returns true to quit.
    fn handle_normal(
        &mut self,
        k: ratatui::crossterm::event::KeyEvent,
        terminal: &mut DefaultTerminal,
    ) -> Result<bool> {
        let n = self.sessions.len();
        if self.config.jump_digits {
            if let KeyCode::Char(c @ '1'..='9') = k.code {
                if k.modifiers.is_empty() || k.modifiers == KeyModifiers::SHIFT {
                    // Digits count the fleet; the overlord row is unnumbered.
                    let i = c as usize - '1' as usize + self.overlord_rows;
                    if i < n {
                        self.table.select(Some(i));
                        self.attach(terminal)?;
                    }
                    return Ok(false);
                }
            }
        }
        let action = self.keys.action(&k);
        if self.handle_groups_key(&k, action) {
            return Ok(false);
        }
        // On the overlord's row, [ and ] step through its earlier
        // conversations in the preview (unless the user bound them).
        if action.is_none() && k.modifiers.is_empty() && self.selected_is_overlord() {
            match k.code {
                KeyCode::Char('[') => {
                    self.show_conversation(self.conv_sel + 1);
                    return Ok(false);
                }
                KeyCode::Char(']') => {
                    self.show_conversation(self.conv_sel.saturating_sub(1));
                    return Ok(false);
                }
                _ => {}
            }
        }
        let Some(action) = action else {
            if k.code == KeyCode::Char('q') && k.modifiers.is_empty() {
                self.quit_hint();
            }
            return Ok(false);
        };
        self.do_action(action, terminal)
    }

    /// Run one list action (from its key, or the command launcher).
    fn do_action(&mut self, action: Action, terminal: &mut DefaultTerminal) -> Result<bool> {
        let n = self.sessions.len();
        match action {
            Action::Help => self.mode = Mode::Help,
            Action::Command => self.mode = Mode::Command(Box::default()),
            Action::Quit => self.mode = Mode::ConfirmQuit,
            Action::Down => {
                if n > 0 {
                    let i = self.table.selected().unwrap_or(0);
                    self.table.select(Some((i + 1).min(n - 1)));
                    self.preview_soon();
                }
            }
            Action::Up => {
                if n > 0 {
                    let i = self.table.selected().unwrap_or(0);
                    self.table.select(Some(i.saturating_sub(1)));
                    self.preview_soon();
                }
            }
            Action::Top => {
                if n > 0 {
                    self.table.select(Some(0));
                    self.preview_soon();
                }
            }
            Action::Bottom => {
                if n > 0 {
                    self.table.select(Some(n - 1));
                    self.preview_soon();
                }
            }
            // An earlier conversation of the overlord's is in the preview:
            // Enter continues it (asked first).
            Action::Attach if self.selected_is_overlord() && self.conv_sel > 0 => {
                self.confirm_continue()
            }
            Action::Attach => self.attach(terminal)?,
            Action::Restart | Action::Stop
                if self.selected().is_some_and(|s| !s["archived_at"].is_null()) =>
            {
                self.archived_hint()
            }
            Action::Restart => self.action("session.restart", "restarted"),
            Action::Stop => self.action("session.stop", "stopped"),
            // One rule for the overlord's row, mirrored by `context_legend`
            // (which never offers these keys for it) and enforced again by
            // the daemon.
            Action::Archive
            | Action::Rename
            | Action::Pin
            | Action::Describe
            | Action::Notes
            | Action::Tags
                if self.selected_is_overlord() =>
            {
                self.status_line =
                    "the overlord's row is fixed: it can only be attached, restarted or stopped"
                        .into();
            }
            // Too easy to hit by accident: asked first.
            Action::Archive => self.confirm_archive(),
            Action::Overlord => self.show_overlord(),
            Action::Unarchive => self.action("session.unarchive", "unarchived"),
            Action::Pin => {
                if let Some(s) = self.selected().cloned() {
                    let pinned = !s["pinned"].as_bool().unwrap_or(false);
                    let id = s["id"].as_str().unwrap_or("").to_string();
                    let tried = format!(
                        "{} {}",
                        if pinned { "pin" } else { "unpin" },
                        s["name"].as_str().unwrap_or("it")
                    );
                    self.call_for(
                        &tried,
                        Some(&id),
                        "session.pin",
                        json!({"ref": id, "pinned": pinned}),
                    );
                    self.dirty = true;
                }
            }
            Action::ToggleArchived => {
                self.show_archived = !self.show_archived;
                self.table.select(Some(0));
                self.conv_sel = 0;
                self.dirty = true;
            }
            Action::Sort => {
                // A new sort starts in its natural direction (as a header
                // click or the launcher).
                self.sort = self.sort.next();
                self.reverse = false;
                self.dirty = true;
            }
            Action::ReverseSort => {
                self.reverse = !self.reverse;
                self.dirty = true;
            }
            Action::Usage => self.set_usage(Some(self.usage.next())),
            Action::Dividers => self.open_dividers(),
            Action::ToggleLog => {
                self.preview = match self.preview {
                    Preview::Pane => Preview::Log,
                    Preview::Log => Preview::Pane,
                };
                self.refresh_preview();
            }
            Action::Filter => self.mode = Mode::Filter(self.filter.clone()),
            Action::Rename => {
                if let Some(s) = self.selected() {
                    let cur = s["name"].as_str().unwrap_or("").to_string();
                    self.mode = Mode::Rename(cur);
                }
            }
            Action::Describe => {
                if let Some(s) = self.selected() {
                    let (cur, joined) =
                        one_line_description(s["description"].as_str().unwrap_or(""));
                    // (With line breaks, saved only if edited: `describe_joined`.)
                    self.describe_joined = joined.then(|| cur.clone());
                    self.mode = Mode::Describe(cur);
                }
            }
            Action::Notes => self.edit_notes(terminal)?,
            Action::SessionsTab => self.tab_step(-1),
            Action::GroupsTab => self.tab_step(1),
            Action::SwitchTab => self.switch_tab(match self.tab {
                Tab::Sessions => Tab::Groups,
                Tab::Groups => Tab::Sessions,
            }),
            Action::Tags => self.open_tags_form(),
            Action::New => self.open_new_form(newform::FormKind::Overlord),
            Action::NewManual => self.open_new_form(newform::FormKind::Manual),
            Action::Fork => self.open_fork_form(),
            // Esc peels one layer (`esc_target`).
            Action::Cancel => match self.esc_target() {
                groups::EscTarget::Conversation => self.show_conversation(0),
                groups::EscTarget::Filter => {
                    self.clear_filter();
                    self.dirty = true;
                }
                groups::EscTarget::LeaveArchived => {
                    self.clear_filter();
                    self.do_action(Action::ToggleArchived, terminal)?;
                }
                // GroupList: `handle_groups_key` took it already.
                groups::EscTarget::GroupList | groups::EscTarget::Nothing => {}
            },
        }
        Ok(false)
    }

    /// The overlord's earlier conversations, as last loaded.
    fn earlier_convs(&self) -> &[Value] {
        self.convs["earlier"].as_array().map_or(&[], |a| a)
    }

    /// Show the overlord's `n`th earlier conversation in the preview (0:
    /// its live pane again).
    pub(crate) fn show_conversation(&mut self, n: usize) {
        let max = self.earlier_convs().len();
        if max == 0 {
            self.status_line = "the overlord has no earlier conversations yet".into();
        }
        self.conv_sel = n.min(max);
        self.preview_scroll = 0;
        self.refresh_preview();
    }

    /// `session.<what>` (stop, restart, archive, unarchive) on the
    /// selected session; a failure is a notice (`notice.rs`).
    fn action(&mut self, method: &str, verb: &str) {
        if let Some(id) = self.selected_id() {
            let name = self
                .selected()
                .and_then(|s| s["name"].as_str())
                .unwrap_or("")
                .to_string();
            let what = method.strip_prefix("session.").unwrap_or(method);
            let tried = format!("{what} {name}");
            if let Some(v) = self.call_for(&tried, Some(&id), method, json!({"ref": id})) {
                self.status_line = format!("{verb} {name}");
                if let Some(r) = recovered_line(&v) {
                    self.status_line = format!("{}: {r}", self.status_line);
                }
            }
            self.dirty = true;
        }
    }

    fn handle_input(
        &mut self,
        k: ratatui::crossterm::event::KeyEvent,
        mut buf: String,
        kind: InputKind,
        terminal: &mut DefaultTerminal,
    ) -> Result<()> {
        let code = k.code;
        match code {
            KeyCode::Esc => {
                if kind == InputKind::Filter {
                    self.clear_filter();
                    self.dirty = true;
                }
            }
            // Filter mode: Enter is the jump; Tab keeps the filter.
            KeyCode::Enter if kind == InputKind::Filter => {
                self.filter = buf;
                self.refresh();
                self.attach(terminal)?;
            }
            KeyCode::Tab if kind == InputKind::Filter => {
                self.filter = buf;
                self.dirty = true;
            }
            KeyCode::Up | KeyCode::Down if kind == InputKind::Filter => {
                let n = self.sessions.len();
                if n > 0 {
                    let i = self.table.selected().unwrap_or(0);
                    let j = if code == KeyCode::Down {
                        (i + 1).min(n - 1)
                    } else {
                        i.saturating_sub(1)
                    };
                    self.table.select(Some(j));
                    self.preview_soon();
                }
                self.mode = kind.mode(buf);
            }
            KeyCode::Enter => match kind {
                InputKind::Filter => unreachable!(),
                InputKind::Rename => {
                    if let Some(id) = self.selected_id() {
                        if !buf.trim().is_empty()
                            && self
                                .call_for(
                                    "rename the session",
                                    Some(&id),
                                    "session.rename",
                                    json!({"ref": id, "name": buf.trim()}),
                                )
                                .is_some()
                        {
                            self.status_line = format!("renamed to {}", buf.trim());
                        }
                        self.dirty = true;
                    }
                }
                InputKind::RenameGroup => {
                    let to = buf.trim().trim_start_matches('#').to_string();
                    if let Some(from) = self.group_sel.clone().filter(|g| *g != to) {
                        if self
                            .call_for(
                                &format!("rename #{from}"),
                                None,
                                "tag.rename",
                                json!({"from": from, "to": to}),
                            )
                            .is_some()
                        {
                            self.status_line = format!("group #{from} renamed to #{to}");
                            self.group_sel = Some(to);
                        }
                        self.dirty = true;
                    }
                }
                // Its line breaks shown as spaces, and not edited: kept
                // as it was.
                InputKind::Describe if self.describe_unchanged(&buf) => {}
                InputKind::Describe => {
                    if let Some(id) = self.selected_id() {
                        if self
                            .call_for(
                                "save the description",
                                Some(&id),
                                "session.describe",
                                json!({"ref": id, "description": buf.trim()}),
                            )
                            .is_some()
                        {
                            self.status_line = "description saved".into();
                        }
                        self.dirty = true;
                    }
                }
            },
            KeyCode::Backspace => {
                buf.pop();
                if kind == InputKind::Filter {
                    self.filter = buf.clone();
                    self.dirty = true;
                }
                self.mode = kind.mode(buf);
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                buf.push(c);
                if kind == InputKind::Filter {
                    // Live filtering as you type; selection snaps to the top match.
                    self.filter = buf.clone();
                    self.table.select(Some(0));
                    self.dirty = true;
                }
                self.mode = kind.mode(buf);
            }
            _ => self.mode = kind.mode(buf),
        }
        Ok(())
    }

    /// Save the tags editor's result: `new` is the full set, `add` and
    /// `remove` the change from what the session had.
    fn save_tags(
        &mut self,
        id: &str,
        name: &str,
        new: &[String],
        add: &[String],
        remove: &[String],
    ) {
        if self
            .call(
                "session.tag",
                json!({"ref": id, "add": add, "remove": remove}),
            )
            .is_some()
        {
            // On the groups tab, follow the session if it left this group.
            if self.tab == Tab::Groups {
                let here = self.group_sel.clone().unwrap_or_default();
                let stays = if here == groups::UNTAGGED {
                    new.is_empty()
                } else {
                    new.contains(&here)
                };
                if !stays {
                    self.group_sel = Some(
                        new.first()
                            .cloned()
                            .unwrap_or_else(|| groups::UNTAGGED.into()),
                    );
                    self.pending_select = Some(id.to_string());
                }
            }
            self.status_line = if new.is_empty() {
                format!("{name}: untagged")
            } else {
                format!(
                    "{name}: {}",
                    new.iter()
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            };
        }
        self.dirty = true;
    }

    /// Edit the selected session's notes in $EDITOR (vi fallback), then save.
    fn edit_notes(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        let Some(s) = self.selected().cloned() else {
            return Ok(());
        };
        let id = s["id"].as_str().unwrap_or("").to_string();
        let current = s["notes"].as_str().unwrap_or("").to_string();
        match edit_in_editor(terminal, &format!("notes-{id}.md"), &current) {
            Ok(new) => {
                if new.trim_end() != current.trim_end() {
                    if self
                        .call_for(
                            "save the notes",
                            Some(&id),
                            "session.notes",
                            json!({"ref": id, "notes": new}),
                        )
                        .is_some()
                    {
                        self.status_line = "notes saved".into();
                    }
                } else {
                    self.status_line = "notes unchanged".into();
                }
            }
            Err(why) => self.notify(notice::plain(
                "save the notes",
                &format!("{why}; notes not saved"),
                Some(&id),
            )),
        }
        self.dirty = true;
        Ok(())
    }

    /// The recovered session to attach now (the loop attaches it): only
    /// with the list in front (a form or dialog open: they wait), the
    /// last one recovered; the ones before it are restarted, not opened.
    fn take_attach_after(&mut self) -> Option<String> {
        if !matches!(self.mode, Mode::Normal) || self.attach_after.is_empty() {
            return None;
        }
        let mut ids = std::mem::take(&mut self.attach_after);
        let last = ids.pop();
        for id in ids {
            let row = json!({"id": id, "name": id});
            self.resume_for_attach(&row);
        }
        last
    }

    /// A recovered session to open: selected in the list (true: the caller
    /// attaches it). Not in the list as it is filtered (`folder:gone`, a
    /// search): restarted all the same, and said on the status line.
    fn select_recovered(&mut self, id: &str) -> bool {
        self.refresh();
        if self.reselect(&mouse::Target::Session(id.to_string())) {
            return true;
        }
        let row = json!({"id": id, "name": id});
        if let Some(v) = self.resume_for_attach(&row) {
            self.status_line = format!(
                "started {} (not in the list as it is filtered)",
                v["name"].as_str().unwrap_or(id)
            );
        }
        false
    }

    /// Enter on stopped row `s`: restart it (`attach` then opens it). Its
    /// folder gone is answered by the restart itself: it recovers by
    /// itself when it safely can (where its conversation is, where it last
    /// worked, its branch's folder, its worktree put back), and the status
    /// line says where it went; else the refusal (`folder_gone`) opens the
    /// ways back. None: not started.
    fn resume_for_attach(&mut self, s: &Value) -> Option<Value> {
        let id = s["id"].as_str().unwrap_or("").to_string();
        let tried = format!("restart {}", s["name"].as_str().unwrap_or("it"));
        let v = self.call_for(&tried, Some(&id), "session.restart", json!({"ref": id}))?;
        self.status_line = format!("resumed {}", v["name"].as_str().unwrap_or(""));
        if let Some(r) = recovered_line(&v) {
            self.status_line = format!("{}: {r}", self.status_line);
        }
        self.dirty = true;
        Some(v)
    }

    /// A session is being entered from the list (Enter, a digit, a click,
    /// a recovery): the user's search is done with. What they typed with
    /// `/` (still typing, or kept with Tab) goes; the filter is back to the
    /// view's own (`base_filter`: the default view's or the overlord's
    /// query, else none), so coming back shows that list, with the session
    /// entered still selected (`pending_select`, applied at the refresh).
    /// Tab, sort, group and the archived view stay.
    pub(crate) fn entered(&mut self, id: Option<&str>) {
        // A search still being typed (a recovery attaches from the main
        // loop) goes too, so its text can't come back at the next key.
        if matches!(self.mode, Mode::Filter(_)) {
            self.mode = Mode::Normal;
        }
        if self.filter == self.base_filter {
            return;
        }
        self.filter = self.base_filter.clone();
        self.pending_select = id.map(str::to_string);
        self.dirty = true;
    }

    /// Enter in the description editor: whether the text is the one it
    /// opened with, line breaks shown as spaces (`describe_joined`), so
    /// the description is kept as it was rather than saved without them.
    fn describe_unchanged(&mut self, buf: &str) -> bool {
        self.describe_joined.take().is_some_and(|j| j == buf)
    }

    /// The user cleared the filter (`esc`): the view's query goes too.
    fn clear_filter(&mut self) {
        self.filter.clear();
        self.base_filter.clear();
    }

    /// Leave the TUI, hand the terminal to tmux, come back when it detaches.
    fn attach(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        self.attach_as(terminal, false)
    }

    /// Open the selected session. The overlord's row opens the overlay
    /// inside rlord's tmux (`enter_overlord`), unless `full_screen` (its
    /// menu's "Open full screen"); outside tmux there is no popup, so it
    /// goes full screen as any session does.
    pub(crate) fn attach_as(
        &mut self,
        terminal: &mut DefaultTerminal,
        full_screen: bool,
    ) -> Result<()> {
        let Some(mut s) = self.selected().cloned() else {
            return Ok(());
        };
        if !s["archived_at"].is_null() {
            self.archived_hint();
            return Ok(());
        }
        if is_overlord_role(&s) && self.in_rlord_tmux && !full_screen {
            self.enter_overlord(s["id"].as_str());
            return Ok(());
        }
        if is_overlord_role(&s) {
            // Like any session, full screen — started/resumed if needed, and
            // its window handed back from whatever size an overlay set.
            match self.call_raw("overlord.ensure", json!({})) {
                Ok(v) => s = v,
                Err(e) => {
                    // (The overlord is what failed: no "ask the overlord".)
                    let mut n = notice::plain("open the overlord", &notice::error_text(&e), None);
                    n.report.can_ask = false;
                    self.notify(n);
                    return Ok(());
                }
            }
            if let Some(t) = s["tmux_session"].as_str() {
                let _ = tmux::auto_size_window(t);
            }
        } else if s["status"] == "stopped"
            || !s["tmux_session"].as_str().is_some_and(tmux::has_session)
        {
            // Enter on a stopped (or vanished) session resumes it, then attaches.
            match self.resume_for_attach(&s) {
                Some(v) => s = v,
                None => return Ok(()),
            }
        }
        let Some(name) = s["tmux_session"].as_str() else {
            return Ok(());
        };
        let target = format!("={name}");
        if tmux::inside_rlord() {
            // Inside rlord's tmux: switch this client; the TUI keeps running
            // in its own pane, and `nav home` (the back key) returns here.
            if let Some(home) = tmux::current_session() {
                let _ = tmux::set_home(&home);
            }
            let r = tmux::switch_client(name).map_err(|e| format!("{e:#}"));
            self.opened(&s, r);
            return Ok(());
        }
        // Outside tmux there is no home session: the back key must detach.
        let _ = tmux::set_home("");
        restore_terminal();
        let status = tmux::command()
            .args(["attach-session", "-t", &target])
            .status();
        *terminal = init_terminal();
        terminal.clear()?;
        let r = match status {
            // A non-zero exit is no failed open: the client also exits 1
            // when the server goes away while the user is in the session.
            Ok(_) => Ok(()),
            Err(e) => Err(format!("attach failed: {e}")),
        };
        self.opened(&s, r);
        self.dirty = true;
        Ok(())
    }

    /// The switch to (or attach of) session `s` is done: the search goes
    /// (`entered`) only once it worked; a failure is a notice, and the
    /// search stays for another try.
    fn opened(&mut self, s: &Value, r: std::result::Result<(), String>) {
        match r {
            Ok(()) => self.entered(s["id"].as_str()),
            Err(e) => {
                let tried = format!("open {}", s["name"].as_str().unwrap_or("it"));
                self.notify(notice::plain(&tried, &e, s["id"].as_str()));
            }
        }
    }

    /// Pick the palette for config `theme` and the system's appearance.
    fn apply_theme(&mut self) {
        use std::sync::atomic::Ordering;
        self.dark = rlord_core::themes::system_is_dark();
        self.system_dark.store(self.dark, Ordering::Relaxed);
        theme::set(rlord_core::themes::resolve(&self.config.theme, self.dark));
        // Theme families follow the system: a thread re-checks every few
        // seconds; the loop just reads what it found.
        if rlord_core::themes::follows_system(&self.config.theme) && !self.watching_appearance {
            self.watching_appearance = true;
            let flag = self.system_dark.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(3));
                flag.store(rlord_core::themes::system_is_dark(), Ordering::Relaxed);
            });
        }
    }

    /// Switch palettes when the system's appearance flipped (and recolor the
    /// overlord's bar).
    fn follow_appearance(&mut self) {
        let now = self.system_dark.load(std::sync::atomic::Ordering::Relaxed);
        if now != self.dark {
            self.dark = now;
            theme::set(rlord_core::themes::resolve(&self.config.theme, now));
            let _ = self.call("overlord.style", Value::Null);
        }
    }

    /// `H` / `L`: one step left / right along sessions tab ⇄ group list ⇄
    /// inside the highlighted group.
    pub(crate) fn tab_step(&mut self, dir: i8) {
        match (self.tab, self.group_focus, dir) {
            (Tab::Sessions, _, 1) => self.switch_tab(Tab::Groups),
            (Tab::Groups, true, 1) => self.group_focus = self.sessions.is_empty(),
            (Tab::Groups, true, -1) => self.switch_tab(Tab::Sessions),
            (Tab::Groups, false, -1) => self.group_focus = true,
            _ => {}
        }
    }

    fn draw(&mut self, f: &mut Frame) {
        // What is where, for the mouse: rebuilt as the frame is drawn.
        self.hits.clear();
        // Themes with their own background paint it under everything.
        if theme::bg().is_some() {
            f.render_widget(Block::default().style(theme::base()), f.area());
        }
        // A short window gives up the header art first, then the toolbar
        // and the key hints, and only then list rows (`Chrome::for_height`).
        let chrome = Chrome::for_height(f.area().height);
        let [bars_area, main_area, footer_area] = RLayout::vertical([
            // The header: tabs, then the view, beside the 4-row logo (or
            // the toolbar alone, compact).
            Constraint::Length(chrome.header),
            Constraint::Min(1),
            Constraint::Length(chrome.footer),
        ])
        .areas(f.area());
        if chrome.header > 0 {
            self.draw_bars(f, bars_area);
        }
        let (list_area, right) = match self.config.layout {
            Layout::Side => {
                // The list is what this view is for: it gets its width first
                // (configured share, but never below what its columns need);
                // the preview takes the remainder and simply drops out when
                // that remainder is too small to be useful.
                // (Only the sessions list borrows width for its columns.)
                let list_w = side_list_width(
                    main_area.width,
                    self.config.list_width_pct,
                    self.tab == Tab::Sessions,
                );
                let rest = main_area.width - list_w;
                if rest >= 32 {
                    let [l, r] =
                        RLayout::horizontal([Constraint::Length(list_w), Constraint::Min(1)])
                            .areas(main_area);
                    (l, Some(r))
                } else {
                    (main_area, None)
                }
            }
            Layout::Stack => {
                if main_area.height >= 16 {
                    let [l, r] =
                        RLayout::vertical([Constraint::Percentage(50), Constraint::Min(6)])
                            .areas(main_area);
                    (l, Some(r))
                } else {
                    (main_area, None)
                }
            }
        };
        match self.tab {
            Tab::Sessions => self.draw_list(f, list_area),
            Tab::Groups => self.draw_groups(f, list_area),
        }
        if let Some(right) = right {
            match details_split(right.height, self.config.details_height) {
                Some(details_h) => {
                    let [p, d] =
                        RLayout::vertical([Constraint::Min(4), Constraint::Length(details_h)])
                            .areas(right);
                    self.draw_preview(f, p);
                    self.draw_details(f, d);
                }
                None => self.draw_preview(f, right),
            }
        }
        self.draw_footer(f, footer_area);
        if matches!(self.mode, Mode::Normal) {
            self.draw_hover(f, list_area.width);
        }
        match &self.mode {
            Mode::NewSession(form) => self.draw_form(f, form),
            Mode::OverlordSetup(s) => self.draw_setup(f, s),
            Mode::Setup(s) => self.draw_setup_form(f, s),
            Mode::Fork(s) => self.draw_fork_form(f, s),
            Mode::Tags(ed) => self.draw_tags_form(f, ed),
            Mode::OverlordUpgrade(u) => self.draw_upgrade(f, u),
            Mode::RemoteOffer(o) => self.draw_remote_offer(f, o),
            Mode::LimitSwitch(l) => self.draw_limit_switch(f, l),
            Mode::AutoResume(t) => self.draw_auto_resume(f, t),
            Mode::ImportOffer(t) => self.draw_import_offer(f, t),
            Mode::ConfirmQuit => self.draw_confirm_quit(f),
            Mode::Help => self.draw_help(f),
            Mode::Command(l) => self.draw_launcher(f, l),
            Mode::Keys(ks) => self.draw_keys(f, ks),
            Mode::Menu(m) => self.draw_menu(f, m),
            Mode::Confirm(c) => self.draw_confirm(f, c),
            Mode::Notice(n) => self.draw_notice(f, n),
            Mode::MovePath(m) => self.draw_move_path(f, m),
            Mode::Dividers(d) => self.draw_dividers(f, d),
            _ => {}
        }
    }

    /// The popup over the list row under the pointer: its status, and every
    /// symbol on the row, in words.
    fn draw_hover(&self, f: &mut Frame, list_w: u16) {
        let Some((id, x, y)) = &self.hover_row else {
            return;
        };
        let (x, y) = (*x, *y);
        let Some(s) = self.sessions.iter().find(|s| s["id"] == id.as_str()) else {
            return;
        };
        let cols = ListCols::for_width(list_w);
        let lines = statustext::describe(
            s,
            cols.narrow,
            usize::from(cols.status_w),
            rlord_core::types::now_ms(),
        );
        if lines.is_empty() {
            return;
        }
        let plains: Vec<String> = lines.iter().map(statustext::Item::plain).collect();
        let area = f.area();
        // (Border and padding: 2 columns a side; wide characters count
        // two.)
        let w = plains
            .iter()
            .map(|l| Span::raw(l.as_str()).width() as u16 + 4)
            .max()
            .unwrap_or(10)
            .min(64)
            .min(area.width);
        let inner = usize::from(w.saturating_sub(4));
        let rows: u16 = plains
            .iter()
            .map(|l| theme::wrapped_rows(l, inner) as u16)
            .sum();
        let text: Vec<Line> = lines
            .iter()
            .map(|l| l.line(Style::default().fg(theme::text())))
            .collect();
        let p = Paragraph::new(text)
            .wrap(Wrap { trim: true })
            .block(theme::panel(theme::title("status"), false));
        let h = (rows + 2).min(area.height);
        let r = hover_rect(area, x, y, w, h);
        f.render_widget(ratatui::widgets::Clear, r);
        f.render_widget(p, r);
        self.hits.add(r, mouse::Hit::Popup);
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect) {
        // Which columns fit, and how wide: `ListCols::for_width`.
        let ListCols {
            compact,
            narrow,
            status_w,
            time_w,
            name_w,
            usage: show_usage,
            tags_w,
            project: show_project,
        } = ListCols::for_width(area.width);
        let show_tags = tags_w > 0;
        let sel_w = list_cols::sel_w();
        // The sort the list is in (a `sort:` search token's too).
        let list_sort = self.list_sort();

        // The sort shows on its column: an arrow (▲ ascending, ▼
        // descending; `reverse` flips it), and the time column shows the time
        // being sorted by (the last message when the sort isn't a time).
        let arrow_on_name = list_sort == SortMode::Name;
        let arrow_on_usage = list_sort == SortMode::Usage;
        let time_label = match list_sort {
            SortMode::Activity | SortMode::Name | SortMode::Usage if compact => "Message",
            SortMode::User if compact => "Prompt",
            SortMode::State if compact => "Status",
            SortMode::Activity | SortMode::Name | SortMode::Usage => "Last message",
            SortMode::User => "Last prompt",
            SortMode::State => "Status change",
            SortMode::Created => "Created",
        };
        // Names run A→Z (ascending); times newest first, usage most first
        // (descending).
        let ascending = arrow_on_name != self.reverse;
        let arrow = if ascending { " ▲" } else { " ▼" };
        // The sorted column: accent, bold, with its arrow. A column whose
        // content can be switched (the time column follows the sort, Usage
        // its measure) otherwise reads in the quieter accent; fixed ones
        // (Name, Status, Groups) plain.
        let head = |label: &str, sorted: bool, variable: bool| -> Cell<'static> {
            if sorted {
                Cell::from(format!("{label}{arrow}"))
                    .style(Style::default().fg(theme::accent()).bold())
            } else if variable {
                Cell::from(label.to_string()).style(Style::default().fg(theme::accent_dim()))
            } else {
                Cell::from(label.to_string())
            }
        };
        // The header names what the column shows ("Usage" alone says
        // nothing); "Context ▼" wouldn't fit, so sorted it's "Ctx % ▼".
        let usage_label = match self.usage {
            UsageMetric::Turns => "Turns",
            UsageMetric::Tokens => "Tokens",
            UsageMetric::Context if arrow_on_usage => "Ctx %",
            UsageMetric::Context => "Context",
        };
        let mut header = vec![
            Cell::from(""),
            Cell::from(""),
            head("Name", arrow_on_name, false),
            Cell::from(if narrow { "" } else { "Status" }),
            head(
                if narrow { "" } else { time_label },
                !arrow_on_name && !arrow_on_usage,
                true,
            ),
        ];
        let mut widths = vec![
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(name_w),
            Constraint::Length(status_w),
            Constraint::Length(time_w),
        ];
        if show_usage {
            header.push(head(usage_label, arrow_on_usage, true));
            widths.push(Constraint::Length(list_cols::USAGE_W));
        }
        if show_tags {
            // (Squeezed to a count, `#3`, the header too.)
            header.push(Cell::from(if tags_w >= 6 { "Groups" } else { "#" }));
            widths.push(Constraint::Length(tags_w));
        }
        if show_project {
            header.push(Cell::from("Project"));
            widths.push(Constraint::Min(10));
        }
        let header = Row::new(header).style(theme::muted()).bottom_margin(1);
        // The dividers: each in the gap under the row above it.
        let placed = self.placed_dividers();
        let divider_under = |i: usize| placed.iter().find(|p| p.before == i + 1);
        // (The time column shows the time the list is in, as the lines.)
        let sort = list_sort;
        let metric = self.usage;
        let home = std::env::var("HOME").unwrap_or_default();
        let rows: Vec<Row> = self
            .sessions
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let get = |k: &str| s[k].as_str().unwrap_or("-").to_string();
                let is_overlord = is_overlord_role(s);
                let hue = theme::overlord();
                let num = i.saturating_sub(self.overlord_rows);
                let mut cells = vec![
                    if is_overlord {
                        Cell::from("◆").fg(hue)
                    } else {
                        Cell::from(if num < 9 {
                            ((b'1' + num as u8) as char).to_string()
                        } else {
                            String::new()
                        })
                        .fg(theme::faint_c())
                    },
                    if s["pinned"].as_bool().unwrap_or(false) && !is_overlord {
                        Cell::from("★").fg(theme::yellow())
                    } else {
                        Cell::from(" ")
                    },
                    // Which agent runs it (its marker), then its name.
                    Cell::from(Line::from({
                        let mut spans = theme::agent_marker(s["agent"].as_str().unwrap_or(""));
                        // A fork of another session.
                        if s["forked_from"].is_string() {
                            spans.push(Span::styled("⑂ ", theme::faint()));
                        }
                        spans.push(Span::raw(get("name")));
                        // The other agents' overlords that are up (the
                        // row itself is the active one).
                        spans.push(Span::styled(others_up(s), theme::faint()));
                        spans
                    })),
                    // Every mark, as the status popup explains them.
                    Cell::from(Line::from(statustext::column_spans(
                        s,
                        narrow,
                        usize::from(status_w),
                    ))),
                    // The time the list is sorted by (activity otherwise).
                    Cell::from(Span::styled(
                        rel_age(match sort {
                            SortMode::Name | SortMode::Usage => updated_at(s),
                            m => dividers::sort_time(s, m),
                        }),
                        theme::muted(),
                    )),
                ];
                if show_usage {
                    // 4 wide whatever the number, so the column never
                    // shifts.
                    let u = Usage::from_json(&s["usage"]);
                    let text = match &u {
                        Some(u) => u.cell(metric),
                        // (The daemon's warm-up is reading it.)
                        None if s["usage_loading"] == true => format!("{:>4}", "…"),
                        None => rlord_core::usage::cell(None, metric),
                    };
                    cells.push(
                        // (A fixed 5, under whatever label: values never
                        // move when the header changes.)
                        Cell::from(format!(" {text}")).fg(if u.is_some() {
                            theme::text()
                        } else {
                            theme::faint_c()
                        }),
                    );
                }
                if show_tags {
                    let tags = s["tags"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                        .unwrap_or_default();
                    cells.push(if is_overlord {
                        // Its conversation: when it started fresh, and how
                        // many came before (in full under Project, when
                        // that column shows).
                        Cell::from(if show_project {
                            String::new()
                        } else {
                            fresh_short(&s["conversations"], tags_w as usize)
                        })
                        .fg(theme::faint_c())
                    } else {
                        Cell::from(tags_cell(&tags, tags_w as usize))
                    });
                }
                if show_project {
                    cells.push(if is_overlord {
                        Cell::from(format!(
                            "{} · {} to talk{}",
                            s["model"].as_str().unwrap_or("default model"),
                            self.keys.label(Action::Overlord),
                            rlord_daemon::recall::fresh_label(&s["conversations"])
                                .map(|l| format!(" · {l}"))
                                .unwrap_or_default(),
                        ))
                        .fg(theme::faint_c())
                    } else if s["folder_gone"] == true {
                        // Its folder is gone (a removed worktree): said, in
                        // the warning colour; Enter offers the way back.
                        Cell::from(format!(
                            "{} (gone)",
                            get("project_path").replacen(&home, "~", 1)
                        ))
                        .fg(theme::yellow())
                    } else {
                        Cell::from(get("project_path").replacen(&home, "~", 1)).fg(theme::faint_c())
                    });
                }
                // A line of space under the overlord's row: it's a
                // section of its own, not the top of the sorted list.
                let last_seat = self.overlord_rows > 0
                    && i + 1 == self.overlord_rows
                    && self.sessions.len() > self.overlord_rows;
                let row = Row::new(cells)
                    .bottom_margin(u16::from(last_seat || divider_under(i).is_some()));
                if is_overlord {
                    row.style(Style::default().fg(hue).bold())
                } else {
                    row.style(Style::default().fg(theme::text()))
                }
            })
            .collect();
        // The list is the focused pane unless the group column has focus.
        let focused = !(self.tab == Tab::Groups && self.group_focus);
        let block = self.archived_tint(theme::panel(self.list_title(), focused));
        let widths_for_hits = widths.clone();
        let table = Table::new(rows, widths)
            .header(header)
            .block(block)
            .column_spacing(if narrow { 1 } else { 2 })
            .row_highlight_style(theme::selected())
            .highlight_symbol(Span::styled(
                theme::SELECT_BAR,
                Style::default().fg(theme::accent()),
            ))
            .highlight_spacing(ratatui::widgets::HighlightSpacing::Always);
        f.render_stateful_widget(table, area, &mut self.table);
        // For the mouse: the table (wheel), then each visible row. Rows
        // start under the border, the header and its margin.
        self.hits.add(area, mouse::Hit::List);
        let inner = Rect {
            x: area.x + 1,
            width: area.width.saturating_sub(2),
            y: area.y + 3,
            height: area.height.saturating_sub(4),
        };
        // The headers' columns, placed by the same layout the table uses
        // (inside the border and padding, after the highlight symbol, as
        // many cells between columns as it puts).
        let cols_area = Rect::new(
            area.x + 2 + sel_w,
            area.y + 1,
            area.width.saturating_sub(4 + sel_w),
            1,
        );
        let cols = RLayout::horizontal(widths_for_hits.clone())
            .flex(ratatui::layout::Flex::Start)
            .spacing(if narrow { 1 } else { 2 })
            .split(cols_area);
        // A divider's label starts under the names.
        let lead = cols[2].x.saturating_sub(area.x + 3);
        // (On the list's own background: never the highlight that spills
        // into the gap.)
        let gap_bg = Style::default().bg(if self.show_archived {
            theme::archived_bg()
        } else {
            theme::bg().unwrap_or(ratatui::style::Color::Reset)
        });
        let top = self.table.offset();
        let mut y = inner.y;
        // Rows past the bottom edge (all of them when none fit).
        let mut below = self.sessions.len().saturating_sub(top);
        for i in top..self.sessions.len() {
            if y >= inner.y + inner.height {
                break;
            }
            below -= 1;
            self.hits.row(inner, y, mouse::Hit::Row(i));
            // The gap under the last overlord row: a faint rule over it
            // (it also covers the selection highlight that spills into the
            // row's margin).
            if self.overlord_rows > 0
                && i + 1 == self.overlord_rows
                && self.sessions.len() > self.overlord_rows
            {
                y += 1;
                if y < inner.y + inner.height {
                    let rule = Rect::new(area.x + 2, y, area.width.saturating_sub(4), 1);
                    f.render_widget(
                        Paragraph::new("╌".repeat(rule.width as usize))
                            .style(Style::default().fg(theme::border())),
                        rule,
                    );
                }
            }
            // A divider under it: dashes and its label across the list
            // (a right-click opens their settings).
            if let Some(p) = divider_under(i) {
                y += 1;
                if y < inner.y + inner.height {
                    let r = Rect::new(area.x + 2, y, area.width.saturating_sub(4), 1);
                    f.render_widget(
                        Paragraph::new(Self::divider_line(p, r.width, lead)).style(gap_bg),
                        r,
                    );
                    let c = if p.point.is_none() {
                        dividers::Click::PinnedLine
                    } else {
                        dividers::Click::Line
                    };
                    self.hits.add(r, mouse::Hit::Dividers(c));
                }
            }
            y += 1;
        }
        // Rows off screen, counted on the box's border: the user can scroll
        // that way. (The border is there at any height.)
        let more = |n: usize, arrow: &str| {
            Line::from(Span::styled(format!(" {arrow} {n} more "), theme::muted()))
        };
        let more_at = |line: &Line, y: u16| {
            let w = (line.width() as u16).min(area.width.saturating_sub(4));
            Rect::new(area.x + area.width.saturating_sub(w + 2), y, w, 1)
        };
        // A click on a count pages that way: the selection moves a page
        // past the edge, which scrolls the list.
        let n = self.sessions.len();
        let shown = n.saturating_sub(top + below).max(1);
        if top > 0 && area.height >= 2 {
            let l = more(top, "↑");
            let r = more_at(&l, area.y);
            f.render_widget(Paragraph::new(l), r);
            self.hits
                .add(r, mouse::Hit::More(top.saturating_sub(shown)));
        }
        if below > 0 && area.height >= 2 {
            let l = more(below, "↓");
            let r = more_at(&l, area.y + area.height - 1);
            f.render_widget(Paragraph::new(l), r);
            let to = (top + 2 * shown - 1).min(n - 1);
            self.hits.add(r, mouse::Hit::More(to));
        }
        // The headers of the sortable columns: Name and the time column.
        let (name_x, name_w) = (cols[2].x, cols[2].width);
        let (time_x, time_hw) = (cols[4].x, cols[4].width);
        let time_sort = match list_sort {
            SortMode::Name | SortMode::Usage => SortMode::Activity,
            m => m,
        };
        let head_y = area.y + 1;
        self.hits.add(
            Rect::new(name_x, head_y, name_w, 1),
            mouse::Hit::SortBy(SortMode::Name),
        );
        self.hits.add(
            Rect::new(time_x, head_y, time_hw, 1),
            mouse::Hit::SortBy(time_sort),
        );
        if show_usage {
            self.hits.add(
                Rect::new(cols[5].x, head_y, cols[5].width, 1),
                mouse::Hit::SortBy(SortMode::Usage),
            );
        }
    }

    /// Archived sessions are a record: they open again only once unarchived.
    fn archived_hint(&mut self) {
        self.status_line = format!(
            "archived: {} unarchives it, then it can be opened",
            self.keys.label(Action::Unarchive)
        );
    }

    fn draw_preview(&self, f: &mut Frame, area: Rect) {
        // An archived session has no live pane: show its record instead.
        if let Some(s) = self.selected().filter(|s| !s["archived_at"].is_null()) {
            return self.draw_record(f, area, s);
        }
        let name = self
            .selected()
            .and_then(|s| s["name"].as_str())
            .unwrap_or("");
        let log = self.keys.label(Action::ToggleLog);
        let (what, other) = match self.preview {
            Preview::Pane => ("live pane", "log"),
            Preview::Log => ("event log", "pane"),
        };
        let what = if self.preview == Preview::Pane && self.conv_sel > 0 {
            format!(
                "earlier conversation {} of {} · [ ] step · {} continue it · {} back",
                self.conv_sel,
                self.convs["total_earlier"]
                    .as_u64()
                    .unwrap_or(self.conv_sel as u64),
                self.keys.label(Action::Attach),
                self.keys.label(Action::Cancel),
            )
        } else {
            what.to_string()
        };
        let title = Line::from(vec![
            Span::raw(" "),
            Span::styled(name.to_string(), Style::default().fg(theme::text()).bold()),
            Span::styled(format!(" · {what} "), theme::muted()),
        ]);
        let switch = Line::from(vec![
            // Scrolled up with the wheel: say so (it no longer follows).
            Span::styled(
                if self.preview_scroll > 0 {
                    " ↑ scrolled "
                } else {
                    ""
                },
                Style::default().fg(theme::yellow()),
            ),
            Span::styled(format!(" {log} {other} "), theme::faint()),
        ])
        .right_aligned();
        use unicode_width::UnicodeWidthStr;
        // The pane/log switch in the title, and the wheel over the pane.
        self.hits.add(area, mouse::Hit::Preview);
        if let Some(k) = self.keys.event(Action::ToggleLog) {
            let w = (log.width() + other.width() + 3) as u16;
            self.hits.add(
                Rect::new(area.right().saturating_sub(w + 1), area.y, w, 1),
                mouse::Hit::Key(k),
            );
        }
        // Show the tail that fits: the bottom of a pane is what matters
        // (the wheel scrolls back from it).
        let inner_h = area.height.saturating_sub(2) as usize;
        let window = |len: usize| {
            let max = len.saturating_sub(inner_h);
            self.preview_scroll_max.set(max);
            let start = max - self.preview_scroll.min(max);
            start..(start + inner_h).min(len)
        };
        // Loaded for another row (the highlight is moving): show nothing
        // rather than the wrong session's screen.
        let current = self.preview_for == self.selected_id();
        let text: Text = match &self.preview_rich {
            _ if !current => Text::from(Span::styled("…", theme::faint())),
            Some(rich) if self.preview == Preview::Pane && self.conv_sel == 0 => {
                Text::from(rich.lines[window(rich.lines.len())].to_vec())
            }
            _ => {
                let lines: Vec<&str> = self.preview_text.lines().collect();
                Text::from(
                    lines[window(lines.len())]
                        .iter()
                        .map(|l| Line::raw(*l))
                        .collect::<Vec<_>>(),
                )
            }
        };
        let block = self.archived_tint(theme::panel(title, false).title(switch));
        // A conversation is prose: wrapped (a pane is drawn as it is).
        let p = Paragraph::new(text).block(block);
        if self.preview == Preview::Pane && self.conv_sel > 0 {
            f.render_widget(p.wrap(Wrap { trim: false }), area);
        } else {
            f.render_widget(p, area);
        }
    }

    /// The control-layer card: everything we know about the session that
    /// isn't the live pane, plus the human-authored description and notes.
    fn draw_details(&self, f: &mut Frame, area: Rect) {
        let block = self.archived_tint(theme::panel(theme::title("Details"), false));
        let Some(s) = self.selected() else {
            f.render_widget(block, area);
            return;
        };
        if is_overlord_role(s) {
            return self.draw_overlord_details(f, area, s);
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let tilde = |p: &str| p.replacen(&home, "~", 1);
        let get = |k: &str| s[k].as_str().unwrap_or("-").to_string();
        let key = |k: &str| Span::styled(format!("{k:<10}"), theme::faint());
        let tags: Vec<&str> = s["tags"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let sep = || Span::styled("  ·  ", theme::faint());
        let desc = s["description"].as_str().unwrap_or("");
        let mut lines = vec![
            // Headline: name, status, then the description (what it's
            // doing: a short paragraph, wrapped below).
            Line::from(vec![
                Span::styled(get("name"), Style::default().fg(theme::text()).bold()),
                Span::raw("   "),
                state_chip(s, true),
                Span::styled(
                    match updated_at(s) {
                        Some(t) => format!("  ·  updated {} ago", rel_age(Some(t))),
                        None => String::new(),
                    },
                    theme::muted(),
                ),
            ]),
        ];
        if desc.trim().is_empty() {
            lines.push(Line::from(Span::styled(
                format!(
                    "no description — {} to add",
                    self.keys.label(Action::Describe)
                ),
                theme::faint().italic(),
            )));
        } else {
            lines.extend(description_lines(desc));
        }
        // The status in words, and any background shells (the chip is
        // in the headline; remote and agents have their own rows).
        for (label, l) in statustext::describe_status(s, rlord_core::types::now_ms()) {
            lines.push(Line::from(vec![
                key(label),
                Span::styled(l, theme::muted()),
            ]));
        }
        lines.extend([
            Line::raw(""),
            Line::from({
                let mut v = vec![key("groups")];
                if tags.is_empty() {
                    v.push(Span::styled("none", theme::faint()));
                } else {
                    v.extend(theme::tag_spans(tags));
                }
                v
            }),
            Line::from(vec![
                key("repo"),
                Span::styled(
                    s["repo_path"]
                        .as_str()
                        .map(tilde)
                        .unwrap_or_else(|| "none".into()),
                    Style::default().fg(theme::text()),
                ),
                Span::styled(
                    s["branch"]
                        .as_str()
                        .map(|b| format!("  ⎇ {b}"))
                        .unwrap_or_default(),
                    Style::default().fg(theme::cyan()),
                ),
            ]),
            Line::from({
                let mut l = vec![
                    key("folder"),
                    Span::styled(tilde(&get("project_path")), theme::muted()),
                ];
                if s["folder_gone"] == true {
                    let how = if s["status"] == "stopped" || s["status"] == "error" {
                        format!("  gone · {} to recover", self.keys.label(Action::Attach))
                    } else {
                        "  gone · stop it to recover".to_string()
                    };
                    l.push(Span::styled(how, Style::default().fg(theme::yellow())));
                }
                l
            }),
        ]);
        // Where it works now, when that isn't its folder and branch
        // (`place`, from the places it worked in).
        if let Some(p) = s.get("place").filter(|p| p.is_object()) {
            let mut l = vec![
                key("works in"),
                Span::styled(tilde(p["path"].as_str().unwrap_or("?")), theme::muted()),
            ];
            if let Some(b) = p["branch"].as_str().filter(|b| !b.is_empty()) {
                l.push(Span::styled(
                    format!("  ⎇ {b}"),
                    Style::default().fg(theme::cyan()),
                ));
            }
            if let Some(n) = p["more"].as_u64().filter(|n| *n > 0) {
                l.push(sep());
                l.push(Span::styled(format!("{n} earlier"), theme::faint()));
            }
            lines.push(Line::from(l));
        }
        lines.extend([
            Line::from({
                let mut l = vec![key("agent")];
                l.extend(theme::agent_marker(&get("agent")));
                l.extend([
                    Span::styled(get("agent"), Style::default().fg(theme::text())),
                    sep(),
                    Span::styled(
                        s["model"].as_str().unwrap_or("default model").to_string(),
                        Style::default().fg(theme::text()),
                    ),
                    sep(),
                    Span::styled(format!("id {}", get("id")), theme::faint()),
                ]);
                l
            }),
            Line::from(vec![
                key("activity"),
                Span::styled(
                    format!(
                        "you {} · agent {} · status {} · created {}",
                        rel_age(s["last_user_msg_at"].as_i64()),
                        rel_age(s["last_agent_msg_at"].as_i64()),
                        rel_age(s["last_state_change_at"].as_i64()),
                        rel_age(s["created_at"].as_i64()),
                    ),
                    theme::muted(),
                ),
            ]),
            Line::from(vec![
                key("usage"),
                Span::styled(usage_details(&s["usage"]), theme::muted()),
            ]),
        ]);
        // Lineage: what it was forked from, and its forks in the list.
        if s["forked_from"].is_string() {
            lines.push(Line::from(vec![
                key("forked"),
                Span::styled(
                    format!(
                        "from {} · {} ago",
                        s["forked_from_name"]
                            .as_str()
                            .unwrap_or("a session that's gone"),
                        rel_age(s["created_at"].as_i64())
                    ),
                    theme::muted(),
                ),
            ]));
        }
        // Its forks, live or archived, whatever the list shows: their names
        // once loaded for this row (`load_forks`), its count till then.
        if let Some(line) = forks_line(s, self.loaded_forks(s)) {
            lines.push(Line::from(vec![
                key("forks"),
                Span::styled(line, theme::muted()),
            ]));
        }
        // On Codex's shared background server: the turn outlives the pane.
        if s["codex_daemon"] == true {
            lines.push(Line::from(vec![
                key("codex"),
                Span::styled(
                    "shared server · its turn goes on when the pane closes",
                    theme::muted(),
                ),
            ]));
        }
        // Remote Control as the list's ⇄ says it, in its colour (and
        // where to reach it); nothing for a state the list doesn't draw.
        if let Some((style, mut text)) = statustext::remote_parts(&s["remote"]) {
            if let Some(url) = s["remote"]["url"]
                .as_str()
                .filter(|_| s["remote"]["state"] == "on")
            {
                text = format!("{text} {url}");
            }
            lines.push(Line::from(vec![key("remote"), Span::styled(text, style)]));
        }
        if s["loading"] == true {
            lines.push(Line::from(vec![
                key("agents"),
                Span::styled("⋯ loading sub-agents", theme::faint()),
            ]));
        } else if !self.agents.is_empty() && self.preview_for == self.selected_id() {
            let running = self
                .agents
                .iter()
                .filter(|a| a["finished_at"].is_null())
                .count();
            lines.push(Line::from(vec![
                key("agents"),
                Span::styled(
                    format!("{} total · {} running", self.agents.len(), running),
                    Style::default().fg(theme::overlord()),
                ),
            ]));
            // Most recent first; the card has limited rows.
            for a in self.agents.iter().rev().take(4) {
                let started = a["started_at"].as_i64();
                let finished = a["finished_at"].as_i64();
                let (state, style) = match (started, finished) {
                    (Some(st), Some(fi)) => (
                        format!("done {}s", ((fi - st) as f64 / 1000.0).round()),
                        Style::default().fg(theme::faint_c()),
                    ),
                    (Some(st), None) => (
                        format!("running {}", rel_age(Some(st))),
                        Style::default().fg(theme::green()),
                    ),
                    _ => ("?".into(), Style::default()),
                };
                let result = a["result"]
                    .as_str()
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("");
                lines.push(Line::from(vec![
                    Span::styled("        ⚙ ", Style::default().fg(theme::overlord())),
                    Span::styled(
                        a["agent_type"].as_str().unwrap_or("?").to_string(),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!(" {} · ", a["description"].as_str().unwrap_or(""))),
                    Span::styled(state, style),
                    Span::styled(
                        if result.is_empty() {
                            String::new()
                        } else {
                            format!(" ↳ {result}")
                        },
                        Style::default().fg(theme::faint_c()),
                    ),
                ]));
            }
        }
        let notes = s["notes"].as_str().unwrap_or("");
        if !notes.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::from(Span::styled("notes", theme::faint())));
            for l in notes.lines() {
                lines.push(Line::from(Span::styled(l.to_string(), theme::muted())));
            }
        }
        f.render_widget(
            Paragraph::new(lines)
                .block(block)
                .wrap(Wrap { trim: false }),
            area,
        );
    }

    /// The overlord's card: what runs it, then its conversations. It
    /// restarts on a fresh one after sitting idle; the earlier ones are
    /// listed (newest first) and can be looked at in the preview.
    fn draw_overlord_details(&self, f: &mut Frame, area: Rect, s: &Value) {
        f.render_widget(theme::panel(theme::title("Details"), false), area);
        let inner = Rect {
            x: area.x + 2,
            y: area.y + 1,
            width: area.width.saturating_sub(4),
            height: area.height.saturating_sub(2),
        };
        let get = |k: &str| s[k].as_str().unwrap_or("-").to_string();
        let key = |k: &str| Span::styled(format!("{k:<10}"), theme::faint());
        let sep = || Span::styled("  ·  ", theme::faint());
        let c = &s["conversations"];
        let mut lines = vec![
            Line::from(vec![
                Span::styled(get("name"), Style::default().fg(theme::overlord()).bold()),
                Span::raw("   "),
                state_chip(s, true),
                Span::styled(
                    format!("  ·  {} to talk", self.keys.label(Action::Overlord)),
                    theme::muted(),
                ),
            ]),
            Line::from({
                let mut l = vec![key("agent")];
                l.extend(theme::agent_marker(&get("agent")));
                l.extend([
                    Span::styled(get("agent"), Style::default().fg(theme::text())),
                    sep(),
                    Span::styled(
                        s["model"].as_str().unwrap_or("default model").to_string(),
                        Style::default().fg(theme::text()),
                    ),
                    sep(),
                    Span::styled(
                        // What it was launched with, not the config's.
                        match s["effort"].as_str().unwrap_or("").trim() {
                            "" => "default effort".to_string(),
                            e => format!("effort {e}"),
                        },
                        theme::muted(),
                    ),
                ]);
                if let Some(st) = s["remote"]["state"].as_str() {
                    l.push(sep());
                    l.push(Span::styled(format!("remote {st}"), theme::muted()));
                }
                l
            }),
            Line::from(vec![
                key("fresh"),
                Span::styled(
                    match rlord_daemon::recall::fresh_label(c) {
                        Some(l) => format!(
                            "{}  —  {}",
                            l.trim_start_matches("fresh "),
                            c["why"].as_str().unwrap_or("a fresh conversation")
                        ),
                        None => match self.config.overlord.fresh_after_mins {
                            0 => "never restarted (fresh restarts are off)".to_string(),
                            m => format!(
                                "its first conversation (a fresh one starts after {m}m idle)"
                            ),
                        },
                    },
                    theme::muted(),
                ),
            ]),
        ];
        let earlier = self.earlier_convs();
        if !earlier.is_empty() {
            lines.push(Line::from(Span::styled(
                format!(
                    "earlier conversations  ·  [ ] look  ·  {} continues the one shown",
                    self.keys.label(Action::Attach)
                ),
                theme::faint(),
            )));
        }
        let head = lines.len() as u16;
        f.render_widget(
            Paragraph::new(lines),
            Rect {
                height: head.min(inner.height),
                ..inner
            },
        );
        // The list, scrolled so the one in the preview stays in view.
        let list = Rect {
            y: inner.y + head,
            height: inner.height.saturating_sub(head),
            ..inner
        };
        if list.height == 0 {
            return;
        }
        let rows = list.height as usize;
        let sel = self.conv_sel.checked_sub(1);
        let top = sel.map_or(0, |i| i.saturating_sub(rows - 1));
        let mut out = Vec::new();
        for (i, c) in earlier.iter().enumerate().skip(top).take(rows) {
            let on = sel == Some(i);
            let turns = c["turns"].as_u64().unwrap_or(0);
            let ended = match c["ended"].as_str().unwrap_or("") {
                "idle" => "idle",
                "clear" => "/clear",
                "manual" => "restart",
                "continued" => "left",
                _ => "moved on",
            };
            out.push(Line::from(vec![
                Span::styled(
                    if on { "▸ " } else { "  " },
                    Style::default().fg(theme::accent()),
                ),
                Span::styled(
                    format!("{:>4} ago  ", rel_age(c["ended_at"].as_i64())),
                    theme::muted(),
                ),
                Span::styled(
                    format!(
                        "{turns:>3} {:<7}",
                        if turns == 1 { "turn" } else { "turns" }
                    ),
                    theme::faint(),
                ),
                Span::styled(format!("{ended:<9}"), theme::faint()),
                Span::styled(
                    match c["first_prompt"].as_str() {
                        Some(p) => p.to_string(),
                        None if c["on_disk"] == false => "(transcript gone)".to_string(),
                        None => "(nothing said)".to_string(),
                    },
                    if on {
                        Style::default().fg(theme::text()).bold()
                    } else {
                        Style::default().fg(theme::text())
                    },
                ),
            ]));
            self.hits
                .row(list, list.y + (i - top) as u16, mouse::Hit::Conv(i + 1));
        }
        f.render_widget(Paragraph::new(out), list);
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let prompt = match &self.mode {
            Mode::Normal => None,
            Mode::Filter(b) => Some(format!(
                "search: {b}▏   (enter: jump · tab: keep till a session opens · esc: clear · status:needs|turn|bg|working|limited|error · tag: · proj:)"
            )),
            Mode::Rename(b) => Some(format!("rename: {b}▏")),
            Mode::Describe(b) => Some(format!(
                "description: {b}▏   (enter: save{} · esc: cancel)",
                if self.describe_joined.is_some() {
                    ", its line breaks as spaces"
                } else {
                    ""
                }
            )),
            Mode::Tags(_) => Some("tags — see dialog".to_string()),
            Mode::RenameGroup(b) => Some(format!(
                "rename group (on every session): #{b}▏   (enter: save · esc: cancel)"
            )),
            Mode::NewSession(_) => Some("new session — see form".to_string()),
            Mode::ConfirmQuit => {
                Some("quit rlord?  y / enter: quit · any other key: stay".to_string())
            }
            Mode::OverlordSetup(_)
            | Mode::OverlordUpgrade(_)
            | Mode::RemoteOffer(_)
            | Mode::LimitSwitch(_)
            | Mode::ImportOffer(_) => {
                Some("overlord — see dialog".to_string())
            }
            Mode::AutoResume(_) => Some("auto-resume — see dialog".to_string()),
            Mode::Setup(_) => Some("code folder — see form".to_string()),
            Mode::Fork(_) => Some("fork — see form".to_string()),
            Mode::Help => Some("help: any key closes".to_string()),
            Mode::Command(l) => Some(format!(
                "command: {}▏   (enter: run · tab: complete · ↑↓: choose · esc: close)",
                l.buf
            )),
            Mode::Keys(_) => Some("keys — see the key screen".to_string()),
            Mode::Dividers(_) => Some("list dividers — see dialog".to_string()),
            // The menu sits over the list; the footer stays as it is.
            Mode::Menu(_) | Mode::Confirm(_) | Mode::Notice(_) => None,
            Mode::MovePath(m) => Some(format!("move to: {}▏   (enter: move · esc: cancel)", m.buf)),
        };
        let line2 = if self.status_line.is_empty() {
            Line::raw("")
        } else {
            Line::from(vec![
                Span::styled(" › ", Style::default().fg(theme::accent())),
                Span::styled(self.status_line.clone(), theme::muted()),
            ])
        };
        // One row (a short window): what's being typed, else the status
        // line; the key hints are dropped.
        let one_row = area.height < 2;
        if one_row && prompt.is_none() {
            f.render_widget(Paragraph::new(line2), area);
            return;
        }
        let [line1_area, line2_area] = if one_row {
            [area, Rect::default()]
        } else {
            RLayout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area)
        };
        f.render_widget(Paragraph::new(line2), line2_area);
        if let Some(p) = prompt {
            // `label: text   (hints)` → a label chip, the text, dim hints.
            let (label, rest) = p.split_once(": ").unwrap_or(("", p.as_str()));
            let (text, hints) = match rest.find("   (") {
                Some(i) => (&rest[..i], &rest[i..]),
                None => (rest, ""),
            };
            let room = (line1_area.width as usize).saturating_sub(if label.is_empty() {
                0
            } else {
                label.chars().count() + 3
            });
            let (text, hints) = footer_input(text, hints, room);
            let mut spans = Vec::new();
            if !label.is_empty() {
                spans.push(Span::styled(
                    format!(" {label} "),
                    Style::default()
                        .fg(theme::on_accent())
                        .bg(theme::yellow())
                        .bold(),
                ));
                spans.push(Span::raw(" "));
            }
            spans.push(Span::styled(
                text.to_string(),
                Style::default().fg(theme::text()),
            ));
            spans.push(Span::styled(hints.to_string(), theme::faint()));
            f.render_widget(Paragraph::new(Line::from(spans)), line1_area);
            return;
        }
        // Keys that always work sit on the left; keys for what's highlighted
        // sit on the right after a divider, and only the ones that apply.
        // Each keycap, with its label, is also something to click: it
        // presses that key.
        let press = |a: Action| self.keys.event(a).map(mouse::Hit::Key);
        let mut global_hits = Vec::new();
        let global = Line::from(
            self.keys
                .global_legend()
                .into_iter()
                .flat_map(|(a, label)| {
                    let cap = keycap(&self.keys.label(a), label, Cap::Global);
                    global_hits.extend(keycap_hits(&cap, press(a)));
                    cap
                })
                .collect::<Vec<_>>(),
        );
        let mut ctx: Vec<(String, &'static str, Option<mouse::Hit>)> = context_legend(
            self.tab == Tab::Groups && self.group_focus,
            self.group_sel.as_deref(),
            self.selected(),
        )
        .into_iter()
        .map(|(a, label)| (self.keys.label(a), label, press(a)))
        .collect();
        // Inside a group, say how to get back out.
        if self.tab == Tab::Groups && !self.group_focus {
            ctx.insert(
                0,
                (
                    self.keys.label(Action::Cancel),
                    "groups",
                    press(Action::Cancel),
                ),
            );
        }
        // On the group list: favourite it, and reorder favourites.
        if self.tab == Tab::Groups && self.group_focus {
            if let Some(g) = self.group_sel.as_deref().filter(|g| *g != groups::UNTAGGED) {
                let fav = self.is_favourite(g);
                ctx.push((
                    self.keys.label(Action::Pin),
                    if fav { "unfavourite" } else { "favourite" },
                    press(Action::Pin),
                ));
                if fav {
                    ctx.push(("J/K".into(), "reorder", None));
                }
            }
        }
        // The divider sits at a fixed column: the right slot is as wide as
        // the longest row-key set, and row keys fill it from the left, so
        // moving the highlight never shifts it.
        // Too narrow for both: the global keys keep their full width (quit,
        // new and the overlord must stay findable) and row keys get the rest.
        let slot = self.keys.slot_width;
        let global_w = u16::try_from(global.width()).unwrap_or(u16::MAX);
        let constraints = if line1_area.width >= global_w.saturating_add(slot) {
            [Constraint::Min(0), Constraint::Length(slot)]
        } else {
            [Constraint::Length(global_w), Constraint::Min(0)]
        };
        let [left, right] = RLayout::horizontal(constraints).areas(line1_area);
        self.hits.spans(left.x, left.y, global_hits);
        // (After the divider, "│  ".)
        let mut ctx_hits = vec![(3, None)];
        // Too many row keys for the room: keep what fits and end on
        // "? more" (the help lists every key), never a key cut in half.
        let cap_w = |k: &str, l: &str| -> usize {
            keycap(k, l, Cap::Context).iter().map(|s| s.width()).sum()
        };
        let room = usize::from(right.width).saturating_sub(3);
        let total: usize = ctx.iter().map(|(k, l, _)| cap_w(k, l)).sum();
        if total > room {
            let help = self.keys.label(Action::Help);
            let more = cap_w(&help, "more");
            let mut used = more;
            let keep = ctx
                .iter()
                .take_while(|(k, l, _)| {
                    used += cap_w(k, l);
                    used <= room
                })
                .count();
            ctx.truncate(keep);
            // (Not even "more" fits: nothing.)
            if more <= room {
                ctx.push((help, "more", press(Action::Help)));
            }
        }
        let ctx_line = context_line(
            ctx.into_iter()
                .map(|(k, label, hit)| {
                    ctx_hits.extend(keycap_hits(&keycap(&k, label, Cap::Context), hit));
                    (k, label)
                })
                .collect(),
        );
        self.hits.spans(right.x, right.y, ctx_hits);
        f.render_widget(Paragraph::new(global), left);
        f.render_widget(Paragraph::new(ctx_line), right);
    }
}

/// What the list view keeps around the list at a window height: header
/// rows (4: the logo, name and toolbar; 1: the toolbar alone; 0: none) and
/// footer rows (2: key hints and the status line; 1: the status line or
/// what's being typed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Chrome {
    header: u16,
    footer: u16,
}

impl Chrome {
    /// The full header and footer.
    const HEADER: u16 = 4;
    const FOOTER: u16 = 2;
    /// The list box with about five sessions in view: its borders, the
    /// column header and its margin, the overlord's row and the rule under
    /// it, five rows.
    const LIST_ROOM: u16 = 2 + 2 + 2 + 5;

    /// The most that leaves the list `LIST_ROOM`: first the art goes (the
    /// toolbar keeps a row), then the key hints, then the toolbar. Below
    /// that the list itself shrinks.
    fn for_height(h: u16) -> Chrome {
        [
            (Self::HEADER, Self::FOOTER),
            (1, Self::FOOTER),
            (1, 1),
            (0, 1),
        ]
        .into_iter()
        .map(|(header, footer)| Chrome { header, footer })
        .find(|c| h >= c.header + c.footer + Self::LIST_ROOM)
        .unwrap_or(Chrome {
            header: 0,
            footer: u16::from(h > 2),
        })
    }
}

/// A keycap's two spans as hit parts: the chip and its label press the
/// key; the gap after the label doesn't.
fn keycap_hits(
    cap: &[Span<'static>; 2],
    hit: Option<mouse::Hit>,
) -> [(u16, Option<mouse::Hit>); 3] {
    use unicode_width::UnicodeWidthStr;
    let label = cap[1].content.trim_end().width() as u16;
    [
        (cap[0].width() as u16, hit.clone()),
        (label, hit),
        (cap[1].width() as u16 - label, None),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputKind {
    Filter,
    Rename,
    Describe,
    RenameGroup,
}

impl InputKind {
    fn mode(self, buf: String) -> Mode {
        match self {
            InputKind::Filter => Mode::Filter(buf),
            InputKind::Rename => Mode::Rename(buf),
            InputKind::Describe => Mode::Describe(buf),
            InputKind::RenameGroup => Mode::RenameGroup(buf),
        }
    }
}

/// Keycap colour: neutral for keys that always work, the accent (the
/// active tab's cyan) for keys acting on the highlighted row.
#[derive(Clone, Copy)]
enum Cap {
    Global,
    Context,
}

/// The footer's right slot: divider, then the row keys as accent keycaps.
fn context_line(ctx: Vec<(String, &'static str)>) -> Line<'static> {
    let mut spans = vec![Span::raw("│  ").fg(theme::border())];
    spans.extend(
        ctx.into_iter()
            .flat_map(|(k, label)| keycap(&k, label, Cap::Context)),
    );
    Line::from(spans)
}

/// The list's "Last message" column: the latest message either way,
/// what rlord typed in included (not a resume or a state flip), else when
/// it was created.
fn updated_at(s: &Value) -> Option<i64> {
    [
        "last_agent_msg_at",
        "last_user_msg_at",
        "last_rlord_msg_at",
        "created_at",
    ]
    .iter()
    .filter_map(|k| s[*k].as_i64())
    .max()
}

/// A session's description in the details pane: a short paragraph, one
/// `Line` per line it has (the pane's `Paragraph` wraps each), in the
/// description's colour.
fn description_lines(desc: &str) -> Vec<Line<'static>> {
    let style = Style::default().fg(theme::desc());
    desc.trim()
        .lines()
        .map(|l| Line::from(Span::styled(l.trim_end().to_string(), style)))
        .collect()
}

/// What's typed in a one-row input (a description, a search) as it fits
/// in `room` columns: whole, else its end after a `…` (the cursor is at
/// the end, so that is the part being typed).
fn input_tail(text: &str, room: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let w = |s: &str| s.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>();
    if w(text) <= room {
        return text.to_string();
    }
    if room == 0 {
        return String::new();
    }
    let mut tail: Vec<char> = Vec::new();
    let mut used = 1;
    for c in text.chars().rev() {
        let cw = c.width().unwrap_or(0);
        if used + cw > room {
            break;
        }
        used += cw;
        tail.push(c);
    }
    std::iter::once('…').chain(tail.into_iter().rev()).collect()
}

/// A description as the one-row editor (`D`) holds it: its lines joined
/// with spaces, and whether it had line breaks to join.
fn one_line_description(desc: &str) -> (String, bool) {
    let lines: Vec<&str> = desc
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    (lines.join(" "), desc.trim().contains('\n'))
}

/// A one-row input's text and hints in `room` columns: the hints follow
/// the text and are cut at the edge (the row clips them); only when the
/// text itself needs the room do they go, and the text shows its end
/// (`input_tail`), where the cursor is.
fn footer_input<'a>(text: &str, hints: &'a str, room: usize) -> (String, &'a str) {
    use unicode_width::UnicodeWidthStr;
    if text.width() <= room {
        (text.to_string(), hints)
    } else {
        (input_tail(text, room), "")
    }
}

/// The details pane's forks line for row `s`: the names when loaded for it
/// (`loaded`), else how many it has (`fork_count`); None with none.
fn forks_line(s: &Value, loaded: Option<&[String]>) -> Option<String> {
    let count = s["fork_count"].as_u64().unwrap_or(0);
    if count == 0 {
        return None;
    }
    Some(match loaded {
        Some(names) if !names.is_empty() => names.join(", "),
        _ => format!(
            "{count} ({} live)",
            s["live_fork_count"].as_u64().unwrap_or(0)
        ),
    })
}

/// The names of a session's `forks` (`Session::forks`, from `session.get`).
fn fork_names(v: &Value) -> Vec<String> {
    v["forks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["name"].as_str().map(str::to_string))
        .collect()
}

/// The details pane's usage line: all three, whatever the column shows
/// (`12 turns · 1.2M tokens · 42% of 200k context`).
fn usage_details(u: &Value) -> String {
    use rlord_core::usage::compact;
    let Some(u) = Usage::from_json(u) else {
        return "–".into();
    };
    let context = match (u.context_pct(), u.window) {
        (Some(p), Some(w)) => format!("{p}% of {} context", compact(w)),
        _ => format!("{} context (window unknown)", compact(u.context)),
    };
    format!(
        "{} turns · {} tokens · {context}",
        u.turns,
        compact(u.tokens)
    )
}

/// The status a row shows (the daemon's `shown_status`; the stored one for
/// a row without it).
fn shown(s: &Value) -> &str {
    s["shown_status"]
        .as_str()
        .or(s["status"].as_str())
        .unwrap_or("-")
}

/// Whether the hovered session `id` is still the list row `hit` (what is
/// under the pointer now).
fn hover_still_there(hit: Option<mouse::Hit>, sessions: &[Value], id: &str) -> bool {
    matches!(hit, Some(mouse::Hit::Row(i)) if sessions.get(i).is_some_and(|s| s["id"] == id))
}

/// The details panel's height under the preview, in a right column
/// `right_h` rows tall: the larger of the configured height and three
/// fifths of the column (the preview is a quick glance), leaving the
/// preview at least 6 rows. None: too short for both.
fn details_split(right_h: u16, configured: u16) -> Option<u16> {
    let want = configured.clamp(4, 40).max(right_h * 3 / 5);
    let h = want.min(right_h.saturating_sub(6));
    (h >= 4).then_some(h)
}

/// Where a `w`×`h` popup for the pointer at (`x`, `y`) goes: above its
/// row, right of the pointer, so the rows below stay readable; with no
/// room above, beside the row from its line down, at the right edge.
fn hover_rect(area: Rect, x: u16, y: u16, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    if y >= area.y + h {
        let x = (x + 2).min(area.right().saturating_sub(w)).max(area.x);
        Rect::new(x, y - h, w, h)
    } else {
        let x = area.right().saturating_sub(w).max(area.x);
        let y = y.min(area.bottom().saturating_sub(h));
        Rect::new(x, y, w, h)
    }
}

/// A session's status, or in its place that it is stopped on a usage
/// limit and until when (`limit`, from the daemon's `limits`). `full`:
/// in words (the details pane); otherwise what fits the list's column.
/// `↻`: a resume is scheduled for when it resets. Its turn over while
/// subagents it started still run (`async_tasks`, from the daemon's
/// `background`): that, in place of "your turn".
pub(crate) fn state_chip(s: &Value, full: bool) -> Span<'static> {
    let l = &s["limit"];
    let until = match shown(s) {
        "limited" => l["until"].as_str().unwrap_or("?"),
        "background" => {
            let n = s["async_tasks"].as_u64().unwrap_or(0);
            return theme::background_chip(n, full);
        }
        st => return theme::status_chip(st),
    };
    let resume = if l["resume"] == true { " ↻" } else { "" };
    // Its reset time passed: held a minute more.
    if l["reset"] == true {
        let text = match (full, resume.is_empty()) {
            (true, false) => "◷ limit reset · resuming".to_string(),
            (true, true) => "◷ limit reset just now".to_string(),
            (false, _) => format!("◷ reset{resume}"),
        };
        return Span::styled(text, Style::default().fg(theme::yellow()));
    }
    let text = if full {
        format!(
            "◷ limited until {until}{}",
            if resume.is_empty() {
                ""
            } else {
                " · resumes then"
            }
        )
    } else if until.chars().count() + resume.chars().count() <= 6 {
        format!("◷ till {until}{resume}")
    } else {
        format!("◷ {until}{resume}")
    };
    Span::styled(text, Style::default().fg(theme::yellow()))
}

/// The other overlords that are running, on the overlord's row: each
/// one's agent marker (` +>_`). Empty for any other row.
fn others_up(s: &Value) -> String {
    let marks: Vec<String> = s["overlords"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|o| o["running"] == true && o["active"] != true)
        .filter_map(|o| rlord_core::agents::install::tool(o["agent"].as_str()?))
        .map(|t| t.marker.iter().map(|(text, _)| *text).collect::<String>())
        .collect();
    if marks.is_empty() {
        String::new()
    } else {
        format!(" +{}", marks.join(" "))
    }
}

/// Edit `text` in the user's `$VISUAL` / `$EDITOR` (vi if unset): the TUI
/// hands the terminal over and takes it back after. Ok(new text), or
/// Err(why it wasn't saved) when the editor failed or couldn't start.
fn edit_in_editor(
    terminal: &mut DefaultTerminal,
    file: &str,
    text: &str,
) -> std::result::Result<String, String> {
    // A unique file per edit: several TUIs (clients) may edit at once.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // rlord's own runtime dir (owned by the user), not the shared temp dir.
    let dir = paths::runtime_dir().join("edit");
    let next_path = || {
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        dir.join(format!("{}-{n}-{file}", std::process::id()))
    };
    let mut path = next_path();
    // File errors are the user's to see (the caller keeps its text), not a
    // reason to quit the TUI.
    // Created fresh (never through an existing file or symlink).
    // A stale file left by a crashed TUI with the same pid: take the next name.
    let opened = std::fs::create_dir_all(&dir).and_then(|_| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let mut tries = 0;
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 8 => {
                    tries += 1;
                    path = next_path();
                }
                r => break r,
            }
        }
    });
    let written = match opened {
        Ok(mut f) => {
            use std::io::Write;
            let w = f.write_all(text.as_bytes());
            if w.is_err() {
                let _ = std::fs::remove_file(&path); // ours, partly written
            }
            w
        }
        Err(e) => Err(e), // not ours: leave whatever is there
    };
    if let Err(e) = written {
        return Err(format!("could not prepare {}: {e}", path.display()));
    }
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    restore_terminal();
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("rlord")
        .arg(&path)
        .status();
    *terminal = init_terminal();
    let _ = terminal.clear();
    let r = match status {
        // Unreadable afterwards (deleted, renamed): keep the old text.
        Ok(st) if st.success() => std::fs::read_to_string(&path)
            .map_err(|e| format!("could not read the edited text back: {e}")),
        Ok(_) => Err("editor exited with an error".to_string()),
        Err(e) => Err(format!("could not run editor '{editor}': {e}")),
    };
    let _ = std::fs::remove_file(&path);
    r
}

/// A background call's answer (`App::spawn_call`), once it has come:
/// None while it hasn't; a sender gone without one reads as `lost`.
fn try_reply<T>(
    rx: &mpsc::Receiver<std::result::Result<T, String>>,
    lost: &str,
) -> Option<std::result::Result<T, String>> {
    match rx.try_recv() {
        Ok(r) => Some(r),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => Some(Err(lost.into())),
    }
}

/// Tests' stand-in for the daemon socket (`App::call`, `App::spawn_call`).
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestRpc {
    /// Calls made on the UI thread.
    pub calls: Vec<(String, Value)>,
    /// What those calls answer, by method (missing: an error).
    pub answers: std::collections::HashMap<String, Value>,
    /// Methods that fail, with their message and a typed error's data
    /// (over `answers`).
    pub failures: std::collections::HashMap<String, (String, Option<Value>)>,
    /// Calls made on another thread, with the sender to answer each.
    #[allow(clippy::type_complexity)]
    pub spawned: Vec<(
        String,
        Value,
        mpsc::Sender<std::result::Result<Value, String>>,
    )>,
}

#[cfg(test)]
impl TestRpc {
    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.calls.push((method.to_string(), params));
        if let Some((message, data)) = self.failures.get(method) {
            let message = format!("daemon error: {message}");
            return Err(match data {
                Some(d) => rlord_daemon::rpc::Coded::new(message, d.clone()).into(),
                None => anyhow::anyhow!(message),
            });
        }
        self.answers
            .get(method)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("no daemon in tests"))
    }

    /// The methods called on another thread, in order.
    pub fn spawned_methods(&self) -> Vec<&str> {
        self.spawned.iter().map(|(m, ..)| m.as_str()).collect()
    }

    /// The overlay was asked for the way a form's request lands the user
    /// in the overlord: forced open (never the toggle), off the UI thread.
    pub fn landed(&self) -> bool {
        let forced = self
            .spawned
            .iter()
            .any(|(m, p, _)| m == "ui.overlord" && p["show"] == true && p["landing"] == true);
        let waited = self.calls.iter().any(|(m, _)| m == "ui.overlord");
        forced && !waited
    }
}

/// The session list's column widths, shared by the list (what to draw) and
/// the side layout (how much width the list needs).
mod list_cols {
    /// The Groups column at its widest; it shrinks to `TAGS_MIN` (room
    /// for a count, `#12`) before a name gives up its readable width.
    pub const TAGS_W: u16 = 15;
    pub const TAGS_MIN: u16 = 4;
    /// The Usage column, headed by its measure: "Tokens ▼" at most (fixed,
    /// so changing the measure moves nothing).
    pub const USAGE_W: u16 = 8;
    /// The narrowest a name gets (its agent marker and a few letters).
    pub const NAME_MIN: u16 = 10;
    /// A readable name: Groups show only while names get this much, and
    /// the side layout lends the list width to reach it.
    pub const NAME_OK: u16 = 18;
    /// The widest a name column gets.
    pub const NAME_MAX: u16 = 26;
    /// The time column: its full header ("Last message ▼"), or the short
    /// one ("Message ▼").
    pub const TIME_W: u16 = 15;
    pub const TIME_W_COMPACT: u16 = 10;
    /// The Status column: its glyph and label (`○ your turn`).
    pub const STATUS_W: u16 = 13;
    /// Under this width (a phone) the list goes narrow: the name gets the
    /// room, Status shows its glyph alone and the time just its value
    /// (`12m`). Usage, Groups and Project are left out.
    pub const NARROW: u16 = 60;
    pub const STATUS_W_NARROW: u16 = 1;
    pub const TIME_W_NARROW: u16 = 4;
    /// The highlight symbol's width (drawn left of every row).
    pub fn sel_w() -> u16 {
        crate::theme::SELECT_BAR.chars().count() as u16
    }
    /// Everything but the name, Usage and the time column: borders and
    /// padding, the highlight symbol, number, pin, status, 4 gaps.
    pub fn base() -> u16 {
        2 + 2 + sel_w() + 1 + 1 + STATUS_W + 2 * 4
    }
    /// What the list needs to show a readable name, Status, the full time
    /// column and Usage: the side layout widens the list to this when its
    /// configured share falls short.
    pub fn core_width() -> u16 {
        base() + TIME_W + NAME_OK + USAGE_W + 2
    }
}

/// Which list columns show at a width, and how wide. Usage comes first
/// after the fixed columns, then a readable name, then Groups, then the
/// rest of the name, then Project. As the list narrows the least
/// essential go first: Project, then the name back to readable, then
/// Groups shrinks (full tags, then `#N`) and goes, then the name shrinks
/// to its minimum (the time header shortens on the way), and Usage goes
/// last, only once a name would get less than its minimum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ListCols {
    compact: bool,
    /// Under `NARROW`: Status as its glyph, the time without a header
    /// label (see `list_cols::NARROW`).
    narrow: bool,
    status_w: u16,
    time_w: u16,
    name_w: u16,
    usage: bool,
    /// The Groups column's width (0: not shown).
    tags_w: u16,
    project: bool,
}

impl ListCols {
    fn for_width(width: u16) -> Self {
        use list_cols::*;
        if width < NARROW {
            // (Its columns 1 apart, not 2.)
            let fixed = base() - STATUS_W + STATUS_W_NARROW + TIME_W_NARROW - 4;
            return ListCols {
                compact: true,
                narrow: true,
                status_w: STATUS_W_NARROW,
                time_w: TIME_W_NARROW,
                name_w: width.saturating_sub(fixed).max(NAME_MIN),
                usage: false,
                tags_w: 0,
                project: false,
            };
        }
        let base = base();
        // The time column's header names its sort; where a readable name
        // wouldn't fit beside it and Usage (under `core_width`), the short
        // form.
        let compact = width < core_width();
        let time_w = if compact { TIME_W_COMPACT } else { TIME_W };
        let room = width.saturating_sub(base + time_w);
        let usage = room >= USAGE_W + 2 + NAME_MIN;
        let room = if usage { room - USAGE_W - 2 } else { room };
        let tags_w = if room >= NAME_OK + 2 + TAGS_MIN {
            (room - NAME_OK - 2).min(TAGS_W)
        } else {
            0
        };
        let room = if tags_w > 0 { room - tags_w - 2 } else { room };
        // A name never narrows as the list widens: it stays at the minimum
        // until Usage is in, at a readable width until Groups is full,
        // and only then takes the rest (the spare cells stay blank).
        let name_w = if !usage {
            NAME_MIN
        } else if tags_w < TAGS_W {
            room.clamp(NAME_MIN, NAME_OK)
        } else {
            room.clamp(NAME_MIN, NAME_MAX)
        };
        let project = room >= NAME_MAX + 2 + 12;
        ListCols {
            compact,
            narrow: false,
            status_w: STATUS_W,
            time_w,
            name_w,
            usage,
            tags_w,
            project,
        }
    }
}

/// The list's width in the side layout. Its configured share
/// (`list_width_pct`) first, never under 60; where that's too narrow for
/// the core columns (`list_cols::core_width`), it borrows from the
/// preview up to that, leaving the preview at least 40 columns or 30%.
/// It never takes less than the configured share gives. `borrow` false
/// (the groups tab): the share alone.
fn side_list_width(total: u16, list_width_pct: u16, borrow: bool) -> u16 {
    let pct = list_width_pct.clamp(20, 80) as u32;
    let want = ((total as u32 * pct / 100) as u16).max(60).min(total);
    if !borrow {
        return want;
    }
    let right_min = 40u16.max((total as u32 * 30 / 100) as u16);
    let cap = total.saturating_sub(right_min);
    want.max(list_cols::core_width().min(cap))
}

/// The Groups column of a row: its tags when they fit in `width`, else how
/// many groups it is in, dimmed as a tag would read (`#3`), or "…" when not
/// even that fits; never a tag cut mid-word. All of them show in the
/// details pane and the groups tab.
fn tags_cell(tags: &[&str], width: usize) -> Line<'static> {
    use unicode_width::UnicodeWidthStr;
    // `#a #b`: a `#` each, a space between.
    let need: usize =
        tags.iter().map(|t| t.width() + 1).sum::<usize>() + tags.len().saturating_sub(1);
    if need <= width {
        return Line::from(theme::tag_spans(tags.iter().copied()));
    }
    // Too many to list: how many, as a tag would read (`#3`), dim so it
    // isn't taken for a tag of its own.
    let text = [format!("#{}", tags.len()), "…".to_string()]
        .into_iter()
        .find(|t| t.width() <= width)
        .unwrap_or_default();
    Line::from(Span::styled(text, theme::muted()))
}

/// The overlord's conversation in a narrow column: "fresh 2h · 14" (when
/// it started, how many came before), or as short as the column needs
/// (`↻2h · 14`, `↻2h`); empty when it has never restarted. The details
/// card has it in full.
fn fresh_short(c: &Value, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    match c["earlier"].as_u64() {
        Some(n) if n > 0 => {
            let age = rel_age(c["fresh_at"].as_i64());
            [
                format!("fresh {age} · {n}"),
                format!("↻{age} · {n}"),
                format!("↻{age}"),
            ]
            .into_iter()
            .find(|t| t.width() <= width)
            .unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// The overlord's row: fixed, special.
fn is_overlord_role(s: &Value) -> bool {
    rlord_daemon::overlord::is_overlord_role(s["role"].as_str().unwrap_or(""))
}

/// Between two asks for the newest release (the daemon checks every four
/// hours).
const UPDATE_ASK: Duration = Duration::from_secs(10 * 60);

/// How long the highlight must rest before its preview loads.
const PREVIEW_SETTLE: Duration = Duration::from_millis(80);

/// A dialog's row of key hints, indented to match its text.
fn keys_line(items: &[(&str, &str, Cap)]) -> Line<'static> {
    let mut spans = vec![Span::raw("  ")];
    for &(k, label, cap) in items {
        spans.extend(keycap(k, label, cap));
    }
    Line::from(spans)
}

/// A key hint as a padded keycap chip, then its label: ` n  new   `.
fn keycap(k: &str, label: &str, cap: Cap) -> [Span<'static>; 2] {
    let chip = match cap {
        Cap::Global => Style::default().fg(theme::text()).bg(theme::chip()),
        Cap::Context => Style::default().fg(theme::on_accent()).bg(theme::accent()),
    };
    [
        Span::styled(format!(" {k} "), chip.bold()),
        Span::styled(format!(" {label}  "), theme::muted()),
    ]
}

// ---- configurable keys ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Quit,
    Up,
    Down,
    Top,
    Bottom,
    Attach,
    New,
    NewManual,
    Fork,
    Restart,
    Stop,
    Archive,
    Unarchive,
    Rename,
    Pin,
    ToggleArchived,
    Sort,
    ReverseSort,
    /// Cycle the Usage column's measure (turns → tokens → context).
    Usage,
    /// The list dividers' settings.
    Dividers,
    Filter,
    ToggleLog,
    Describe,
    Notes,
    Overlord,
    SwitchTab,
    SessionsTab,
    GroupsTab,
    Tags,
    Cancel,
    Help,
    Command,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct KeyBinding {
    code: KeyCode,
    ctrl: bool,
    alt: bool,
}

impl KeyBinding {
    /// Parse `ctrl-q`, `alt-x`, `enter`, `f5`, `R` (uppercase = shift).
    fn parse(spec: &str) -> Result<Self> {
        let mut ctrl = false;
        let mut alt = false;
        let mut rest = spec.trim();
        loop {
            let lower = rest.to_ascii_lowercase();
            if let Some(r) = lower.strip_prefix("ctrl-").or(lower.strip_prefix("c-")) {
                ctrl = true;
                rest = &rest[rest.len() - r.len()..];
            } else if let Some(r) = lower.strip_prefix("alt-").or(lower.strip_prefix("m-")) {
                alt = true;
                rest = &rest[rest.len() - r.len()..];
            } else {
                break;
            }
        }
        let code = match rest.to_ascii_lowercase().as_str() {
            "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "backspace" => KeyCode::Backspace,
            "space" => KeyCode::Char(' '),
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" => KeyCode::PageUp,
            "pagedown" => KeyCode::PageDown,
            "delete" | "del" => KeyCode::Delete,
            f if f.starts_with('f')
                && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
            {
                KeyCode::F(f[1..].parse().unwrap())
            }
            _ => {
                let mut chars = rest.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => KeyCode::Char(if ctrl { c.to_ascii_lowercase() } else { c }),
                    _ => anyhow::bail!("unrecognised key '{spec}'"),
                }
            }
        };
        Ok(KeyBinding { code, ctrl, alt })
    }

    fn matches(&self, k: &ratatui::crossterm::event::KeyEvent) -> bool {
        if k.modifiers.contains(KeyModifiers::CONTROL) != self.ctrl
            || k.modifiers.contains(KeyModifiers::ALT) != self.alt
        {
            return false;
        }
        match (self.code, k.code) {
            // With Ctrl, terminals report Ctrl-Shift-Q as Ctrl-Q (or Ctrl-'Q'):
            // treat Ctrl+letter case-insensitively.
            (KeyCode::Char(a), KeyCode::Char(b)) if self.ctrl => a.eq_ignore_ascii_case(&b),
            // Otherwise shift on letters shows up as the uppercase char; exact.
            (KeyCode::Char(a), KeyCode::Char(b)) => a == b,
            (a, b) => a == b,
        }
    }

    /// The key press this binding answers to.
    fn event(&self) -> KeyEvent {
        let mut mods = KeyModifiers::NONE;
        if self.ctrl {
            mods |= KeyModifiers::CONTROL;
        }
        if self.alt {
            mods |= KeyModifiers::ALT;
        }
        KeyEvent::new(self.code, mods)
    }

    fn label(&self) -> String {
        let name = match self.code {
            KeyCode::Char(' ') => "space".to_string(),
            KeyCode::Char(c) => c.to_string(),
            KeyCode::Enter => "enter".into(),
            KeyCode::Esc => "esc".into(),
            KeyCode::Tab => "tab".into(),
            KeyCode::F(n) => format!("f{n}"),
            other => format!("{other:?}").to_lowercase(),
        };
        // The same labels as the key screen and tmux hints.
        format!(
            "{}{name}",
            rlord_core::keys::mods_label(self.ctrl, self.alt)
        )
    }
}

struct KeyMap {
    bindings: Vec<(Action, KeyBinding)>,
    /// Width of the footer's right slot (see `context_slot_width`).
    slot_width: u16,
}

impl KeyMap {
    fn from_config(k: &Keys) -> Result<Self> {
        let specs = [
            (Action::Quit, &k.quit),
            (Action::Up, &k.up),
            (Action::Down, &k.down),
            (Action::Top, &k.top),
            (Action::Bottom, &k.bottom),
            (Action::Attach, &k.attach),
            (Action::New, &k.new),
            (Action::NewManual, &k.new_manual),
            (Action::Fork, &k.fork),
            (Action::Restart, &k.restart),
            (Action::Stop, &k.stop),
            (Action::Archive, &k.archive),
            (Action::Unarchive, &k.unarchive),
            (Action::Rename, &k.rename),
            (Action::Pin, &k.pin),
            (Action::ToggleArchived, &k.toggle_archived),
            (Action::Sort, &k.sort),
            (Action::ReverseSort, &k.reverse_sort),
            (Action::Usage, &k.usage),
            (Action::Dividers, &k.dividers),
            (Action::Filter, &k.filter),
            (Action::ToggleLog, &k.toggle_log),
            (Action::Describe, &k.describe),
            (Action::Notes, &k.notes),
            (Action::Overlord, &k.overlord),
            (Action::SwitchTab, &k.switch_tab),
            (Action::SessionsTab, &k.sessions_tab),
            (Action::GroupsTab, &k.groups_tab),
            (Action::Tags, &k.tags),
            (Action::Cancel, &k.cancel),
            (Action::Help, &k.help),
            (Action::Command, &k.command),
        ];
        let mut bindings: Vec<(Action, KeyBinding)> = Vec::with_capacity(specs.len());
        for (a, spec) in specs {
            bindings.push((a, KeyBinding::parse(spec)?));
        }
        // H / L (the tab steps) are newer defaults: a user binding of the
        // same key to anything else wins, and the step key is dropped.
        let taken = |b: &KeyBinding, me: Action, all: &[(Action, KeyBinding)]| {
            all.iter()
                .any(|(a, o)| *a != me && o.code == b.code && o.ctrl == b.ctrl && o.alt == b.alt)
        };
        let snapshot = bindings.clone();
        // So do `?` and `:` (help, commands) and `U` (usage), newer still.
        let default_step = |a: &Action| {
            (*a == Action::SessionsTab && k.sessions_tab == "H")
                || (*a == Action::GroupsTab && k.groups_tab == "L")
                || (*a == Action::Help && k.help == "?")
                || (*a == Action::Command && k.command == ":")
                || (*a == Action::Usage && k.usage == "U")
                || (*a == Action::Dividers && k.dividers == "-")
                || (*a == Action::Fork && k.fork == "f")
        };
        // Only the defaults give way; a step key the user set is theirs.
        bindings.retain(|(a, b)| !default_step(a) || !taken(b, *a, &snapshot));
        // Arrow keys always work for movement, alongside whatever is configured.
        bindings.push((Action::Up, KeyBinding::parse("up")?));
        bindings.push((Action::Down, KeyBinding::parse("down")?));
        let mut km = KeyMap {
            bindings,
            slot_width: 0,
        };
        km.slot_width = km.context_slot_width();
        Ok(km)
    }

    fn action(&self, k: &ratatui::crossterm::event::KeyEvent) -> Option<Action> {
        self.bindings
            .iter()
            .find(|(_, b)| b.matches(k))
            .map(|(a, _)| *a)
    }

    fn label(&self, a: Action) -> String {
        self.bindings
            .iter()
            .find(|(x, _)| *x == a)
            .map(|(_, b)| b.label())
            .unwrap_or_default()
    }

    /// The key press that runs an action (a click on its keycap sends
    /// it); None when the action has no key.
    fn event(&self, a: Action) -> Option<KeyEvent> {
        self.bindings
            .iter()
            .find(|(x, _)| *x == a)
            .map(|(_, b)| b.event())
    }

    /// Keys that work whatever is highlighted.
    fn global_legend(&self) -> Vec<(Action, &'static str)> {
        // The everyday keys only: the rest are on the cheat sheet (`?`)
        // and in the launcher (`:`).
        vec![
            (Action::Overlord, "overlord"),
            (Action::SwitchTab, "sessions/groups"),
            (Action::New, "new"),
            (Action::Command, "commands"),
            (Action::Help, "help"),
            (Action::Quit, "quit"),
        ]
    }

    /// Width of the footer's right slot: the widest row-key set any row can
    /// produce. Measured over every row shape (configured keys can make
    /// either of archive/unarchive or pin/unpin the wider one), once.
    fn context_slot_width(&self) -> u16 {
        let mut w = 0;
        for status in ["working", "stopped"] {
            for archived in [Value::Null, json!(1)] {
                for pinned in [false, true] {
                    let s = json!({"status": status, "agent": "claude", "agent_session": "x",
                                   "archived_at": archived, "pinned": pinned, "role": ""});
                    let line = context_line(self.labelled(&context_legend(false, None, Some(&s))));
                    w = w.max(line.width());
                }
            }
        }
        // Inside a group the footer also leads with "esc groups".
        let back: usize = keycap(&self.label(Action::Cancel), "groups", Cap::Context)
            .iter()
            .map(|s| s.width())
            .sum();
        u16::try_from(w + back).unwrap_or(u16::MAX)
    }

    fn labelled(&self, actions: &[(Action, &'static str)]) -> Vec<(String, &'static str)> {
        actions.iter().map(|&(a, l)| (self.label(a), l)).collect()
    }
}

/// Keys that apply to what's highlighted, in footer order: a group (groups
/// tab, group column focused) or a session row. Only what the handler would
/// actually do for that row is listed: archive xor unarchive, stop only
/// while running, nothing the overlord refuses.
fn context_legend(
    group_focus: bool,
    group: Option<&str>,
    session: Option<&Value>,
) -> Vec<(Action, &'static str)> {
    if group_focus {
        let mut v = Vec::new();
        if let Some(g) = group {
            v.push((Action::Attach, "open"));
            if g != groups::UNTAGGED {
                v.push((Action::Rename, "rename group"));
            }
        }
        return v;
    }
    let Some(s) = session else {
        return Vec::new();
    };
    let overlord = is_overlord_role(s);
    let stopped = s["status"] == "stopped" || s["status"].is_null();
    let archived = !s["archived_at"].is_null();
    // Archived: a record. Unarchive first; its notes can still be kept up.
    if archived {
        let mut v = vec![
            (Action::Unarchive, "unarchive"),
            (Action::Rename, "rename"),
            (Action::Tags, "tags"),
            (Action::Describe, "describe"),
            (Action::Notes, "notes"),
        ];
        // (Forked while its folder is there: the daemon says if it isn't.)
        if !s["agent_session"].is_null() && !overlord {
            v.push((Action::Fork, "fork"));
        }
        return v;
    }
    // Resuming (Enter on a stopped row) and restarting both need a
    // conversation the agent can resume.
    // (A Codex session gets its conversation id only once Codex reports
    // it; until then there is nothing to resume.)
    let known = s["agent"]
        .as_str()
        .is_some_and(|a| rlord_core::agents::Agent::parse(a).is_some());
    let resumable = known && !s["agent_session"].is_null();
    let mut v = Vec::new();
    if overlord {
        // Its overlay (inside rlord's tmux; full screen outside), started
        // if needed: whether or not it has a conversation to resume.
        v.push((Action::Attach, "open"));
        if !stopped {
            if resumable {
                v.push((Action::Restart, "restart"));
            }
            v.push((Action::Stop, "stop"));
        }
    } else if !stopped {
        v.push((Action::Attach, "attach"));
        if resumable {
            v.push((Action::Restart, "restart"));
        }
        v.push((Action::Stop, "stop"));
    } else if resumable {
        v.push((Action::Attach, "resume"));
    }
    if overlord {
        // Its row is fixed: no name, pin, tags, description, notes, archive.
        return v;
    }
    // (A conversation to copy.) Early: a narrow footer drops the last keys.
    if resumable {
        v.push((Action::Fork, "fork"));
    }
    if archived {
        v.push((Action::Unarchive, "unarchive"));
    } else {
        v.push((Action::Archive, "archive"));
    }
    v.push((Action::Rename, "rename"));
    v.push((
        Action::Pin,
        if s["pinned"].as_bool().unwrap_or(false) {
            "unpin"
        } else {
            "pin"
        },
    ));
    v.push((Action::Tags, "tags"));
    v.push((Action::Describe, "describe"));
    v.push((Action::Notes, "notes"));
    v
}

/// A restart that recovered a gone folder on the way (`recovered` in its
/// answer): where it went, for the status line.
pub fn recovered_line(v: &Value) -> Option<String> {
    let r = v.get("recovered")?;
    let to = rlord_core::config::contract_tilde(r["to"].as_str()?);
    let on = r["branch"]
        .as_str()
        .filter(|b| !b.is_empty())
        .map(|b| format!(" on {b}"))
        .unwrap_or_default();
    Some(format!("its folder was gone, so it continues in {to}{on}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_layout_and_popup_place() {
        // The details take most of a tall column; the preview keeps 6+.
        assert_eq!(details_split(40, 12), Some(24));
        assert_eq!(details_split(20, 12), Some(12));
        assert_eq!(details_split(12, 12), Some(6));
        assert_eq!(details_split(9, 12), None);
        let area = Rect::new(0, 0, 80, 24);
        // Above the row, right of the pointer.
        assert_eq!(hover_rect(area, 10, 5, 30, 4), Rect::new(12, 1, 30, 4));
        // Near the right edge: kept inside.
        assert_eq!(hover_rect(area, 70, 22, 30, 4), Rect::new(50, 18, 30, 4));
        // No room above: beside the row, at the right edge.
        assert_eq!(hover_rect(area, 10, 2, 30, 4), Rect::new(50, 2, 30, 4));
    }

    #[test]
    fn key_specs_parse() {
        assert_eq!(KeyBinding::parse("q").unwrap().code, KeyCode::Char('q'));
        let b = KeyBinding::parse("ctrl-Q").unwrap();
        assert!(b.ctrl && b.code == KeyCode::Char('q'));
        assert_eq!(KeyBinding::parse("R").unwrap().code, KeyCode::Char('R'));
        assert_eq!(KeyBinding::parse("enter").unwrap().code, KeyCode::Enter);
        assert_eq!(KeyBinding::parse("f5").unwrap().code, KeyCode::F(5));
        assert!(KeyBinding::parse("alt-tab").unwrap().alt);
        assert!(KeyBinding::parse("bogus-key").is_err());
        assert!(KeyMap::from_config(&Keys::default()).is_ok());
    }

    fn labels(v: &[(Action, &str)]) -> Vec<String> {
        v.iter().map(|(_, l)| l.to_string()).collect()
    }

    /// A list row carries only fork counts; the details' forks line shows
    /// the names `session.get` gave for that very row (archived forks too,
    /// whatever the list shows), its count till then, and nothing (no
    /// fetch) for a row with none.
    #[test]
    fn the_forks_line_names_them_once_loaded_for_the_row() {
        let full = json!({"forks": [{"id": "01a", "name": "api-fork"},
                                    {"id": "01b", "name": "api-fork-2"}]});
        assert_eq!(fork_names(&full), ["api-fork", "api-fork-2"]);
        assert!(fork_names(&json!({})).is_empty());
        let row = json!({"id": "01p", "fork_count": 2, "live_fork_count": 1});
        assert_eq!(forks_line(&row, None).as_deref(), Some("2 (1 live)"));
        let names = fork_names(&full);
        assert_eq!(
            forks_line(&row, Some(&names)).as_deref(),
            Some("api-fork, api-fork-2")
        );
        assert_eq!(forks_line(&json!({"id": "x"}), None), None);

        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        // Loaded for this row and count: shown; another row, or a new
        // count (a fork made since): not, till loaded again.
        app.forks = names.clone();
        app.forks_for = Some(("01p".into(), 2));
        assert_eq!(app.loaded_forks(&row), Some(names.as_slice()));
        let more = json!({"id": "01p", "fork_count": 3, "live_fork_count": 2});
        assert_eq!(app.loaded_forks(&more), None);
        assert_eq!(
            app.loaded_forks(&json!({"id": "01q", "fork_count": 2})),
            None
        );
        // A row with none: nothing asked of the daemon.
        let none = json!({"id": "01q", "fork_count": 0});
        app.load_forks(&none);
        assert!(app.forks.is_empty());
        assert_eq!(app.forks_for, Some(("01q".into(), 0)));
    }

    #[test]
    fn context_legend_lists_only_what_applies() {
        let running = json!({"status": "working", "agent": "claude", "agent_session": "x",
                             "archived_at": null, "pinned": false, "role": ""});
        assert_eq!(
            labels(&context_legend(false, None, Some(&running))),
            [
                "attach", "restart", "stop", "fork", "archive", "rename", "pin", "tags",
                "describe", "notes"
            ]
        );
        let archived = json!({"status": "stopped", "agent": "claude", "agent_session": "x",
                              "archived_at": 1, "pinned": true, "role": ""});
        assert_eq!(
            labels(&context_legend(false, None, Some(&archived))),
            // A record: unarchive first, no resume.
            ["unarchive", "rename", "tags", "describe", "notes", "fork"]
        );
        let overlord = json!({"status": "idle", "agent": "claude", "agent_session": "x",
                              "archived_at": null, "pinned": false, "role": "overlord"});
        assert_eq!(
            labels(&context_legend(false, None, Some(&overlord))),
            ["open", "restart", "stop"]
        );
        // Stopped, even without a conversation: Enter starts and opens it.
        let stopped = json!({"status": "stopped", "agent": "claude", "archived_at": null,
                             "pinned": false, "role": "overlord"});
        assert_eq!(
            labels(&context_legend(false, None, Some(&stopped))),
            ["open"]
        );
        // No conversation to resume: Enter and restart would only error.
        let fresh = json!({"status": "stopped", "agent": "codex", "archived_at": null,
                           "pinned": false, "role": ""});
        assert_eq!(
            labels(&context_legend(false, None, Some(&fresh)))[0],
            "archive"
        );
        assert!(context_legend(false, None, None).is_empty());
        assert_eq!(
            labels(&context_legend(true, Some("wip"), Some(&running))),
            ["open", "rename group"]
        );
        assert_eq!(
            labels(&context_legend(true, Some(groups::UNTAGGED), None)),
            ["open"]
        );
    }

    fn footer_row(app: &App, width: u16) -> String {
        use ratatui::backend::TestBackend;
        let mut term = ratatui::Terminal::new(TestBackend::new(width, 2)).unwrap();
        term.draw(|f| app.draw_footer(f, f.area())).unwrap();
        (0..width)
            .map(|x| term.backend().buffer()[(x, 0)].symbol().to_string())
            .collect()
    }

    /// Renders the whole screen; `SHOW_SCREEN=1 cargo test -p rlord-tui
    /// whole_screen -- --nocapture` prints it, for eyeballing layout changes.
    #[test]
    fn whole_screen_renders() {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.sessions = vec![
            json!({"name": "overlord", "role": "overlord", "status": "idle", "agent": "claude",
                   "model": "opus", "agent_session": "o", "pinned": true, "archived_at": null}),
            json!({"name": "login-flake", "status": "working", "agent": "claude",
                   "agent_session": "a", "tags": ["web", "wip"], "pinned": true,
                   "project_path": "/home/alice/src/web/.worktrees/login-flake", "repo_path": "/home/alice/src/web",
                   "branch": "login-flake", "description": "fixing the flaky login test",
                   "archived_at": null, "agents_running": 2}),
            json!({"name": "myapp", "status": "waiting_input", "agent": "claude",
                   "agent_session": "b", "tags": ["myapp"], "project_path": "/home/alice/src/myapp",
                   "archived_at": null}),
            json!({"name": "infra-bump", "status": "stopped", "agent": "claude",
                   "agent_session": "c", "tags": [], "project_path": "/home/alice/src/infra",
                   "archived_at": null}),
        ];
        app.all = app.sessions.clone();
        app.overlord_rows = 1;
        app.table.select(Some(1));
        app.status_line = "launched login-flake".into();
        let (w, h) = (150, 34);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let out: Vec<String> = (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        if std::env::var_os("SHOW_SCREEN").is_some() {
            println!("{}", out.join("\n"));
        }
        let all = out.join("\n");
        assert!(all.contains("╔▲▲▲╗") && all.contains("● working") && all.contains("#wip"));

        // The groups tab: group column focused.
        app.tab = Tab::Groups;
        app.groups = vec![
            ("web".into(), 1),
            ("wip".into(), 1),
            (groups::UNTAGGED.into(), 1),
        ];
        app.group_sel = Some("web".into());
        app.group_focus = true;
        app.group_state.select(Some(0));
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let out: Vec<String> = (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        if std::env::var_os("SHOW_SCREEN").is_some() {
            println!("{}", out[..12].join("\n"));
        }
        assert!(out.join("\n").contains("Groups"));

        // Every theme renders; themes with a background paint all of it.
        let _pin = theme::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for p in rlord_core::themes::THEMES {
            theme::set(p);
            term.draw(|f| app.draw(f)).unwrap();
            if let Some(bg) = p.bg {
                let corner = &term.backend().buffer()[(w - 1, h - 1)];
                assert_eq!(corner.bg, theme::color(bg), "{}", p.name);
            }
        }
        theme::set(rlord_core::themes::by_name("rlord-dark").unwrap());
    }

    #[test]
    fn groups_column_never_cuts_a_tag() {
        let text = |tags: &[&str]| -> String {
            tags_cell(tags, 15)
                .spans
                .iter()
                .map(|s| s.content.to_string())
                .collect()
        };
        assert_eq!(text(&[]), "");
        assert_eq!(text(&["web", "wip"]), "#web #wip");
        // Exactly the column's width still fits.
        assert_eq!(text(&["release", "tools"]), "#release #tools");
        // Too wide: how many, as a tag reads (`#2`), not "#release #tooli".
        assert_eq!(text(&["release", "tooling"]), "#2");
        assert_eq!(text(&["release", "tooling", "wip"]), "#3");
        assert_eq!(text(&["a-very-long-group-name"]), "#1");
        // The count is dim, not a tag's colour.
        let _pin = theme::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cell = tags_cell(&["release", "tooling"], 15);
        assert_eq!(cell.spans[0].style, theme::muted());
        // Squeezed: the count fits 3 cells (4 for 10 or more), then "…".
        let narrow = |tags: &[&str], w| -> String {
            tags_cell(tags, w)
                .spans
                .iter()
                .map(|s| s.content.to_string())
                .collect()
        };
        assert_eq!(narrow(&["release", "tooling"], 3), "#2");
        assert_eq!(narrow(&["a"; 12], 4), "#12");
        assert_eq!(narrow(&["a"; 12], 1), "…");
        assert_eq!(narrow(&["release"], 0), "");
        // The overlord's conversation: in full where it fits, then short.
        assert_eq!(fresh_short(&json!({"earlier": 0}), 15), "");
        let c = json!({"earlier": 3, "fresh_at": rlord_core::types::now_ms() - 7_200_000});
        assert_eq!(fresh_short(&c, 15), "fresh 2h · 3");
        assert_eq!(fresh_short(&c, 8), "↻2h · 3");
        assert_eq!(fresh_short(&c, 4), "↻2h");
        assert_eq!(fresh_short(&c, 2), "");
    }

    /// `x` (and so the menu and the launcher, which run the same action)
    /// asks before archiving: y / Enter archive, anything else doesn't.
    #[test]
    fn archive_asks_first() {
        use ratatui::backend::TestBackend;
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.sessions = vec![json!({"id": "01a", "name": "web-fix", "status": "idle",
            "archived_at": null, "pinned": false, "role": "", "agent": "claude"})];
        app.table.select(Some(0));
        let mut term = ratatui::Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut real = handler_term();
        let x = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
        app.handle_key(x, &mut real).unwrap();
        assert!(matches!(app.mode, Mode::Confirm(_)), "x opens the confirm");
        term.draw(|f| app.draw(f)).unwrap();
        let buf = term.backend().buffer();
        let out: String = (0..24)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(out.contains("Archive web-fix?"), "{out}");
        // n / Esc: nothing happens.
        for no in [KeyCode::Char('n'), KeyCode::Esc] {
            app.mode = Mode::Normal;
            app.handle_key(x, &mut real).unwrap();
            app.handle_key(KeyEvent::new(no, KeyModifiers::NONE), &mut real)
                .unwrap();
            assert!(matches!(app.mode, Mode::Normal));
            assert_eq!(app.status_line, "cancelled");
        }
        // The overlord's row has nothing to archive.
        app.sessions[0]["role"] = json!("overlord");
        app.handle_key(x, &mut real).unwrap();
        assert!(matches!(app.mode, Mode::Normal));
    }

    #[test]
    fn footer_divider_is_fixed_and_lists_only_applicable_keys() {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.sessions = vec![
            json!({"status": "stopped", "archived_at": 1, "pinned": false, "role": "",
                   "agent": "claude", "agent_session": "y"}),
            json!({"status": "working", "archived_at": null, "pinned": false, "role": "",
                   "agent": "claude", "agent_session": "x"}),
        ];
        let col = |row: &str| row.chars().position(|c| c == '│').expect("divider");
        app.table.select(Some(0));
        let archived = footer_row(&app, 240);
        app.table.select(Some(1));
        let running = footer_row(&app, 240);
        app.table.select(None);
        let none = footer_row(&app, 240);
        assert_eq!(col(&archived), col(&running), "\n{archived}\n{running}");
        assert_eq!(col(&archived), col(&none));

        let (left, right) = archived.split_once('│').unwrap();
        assert!(
            left.contains(" new ") && left.contains(" quit "),
            "{archived}"
        );
        assert!(
            right.contains(" unarchive ") && !right.contains(" resume "),
            "{archived}"
        );
        assert!(
            !right.contains(" stop ") && !right.contains(" archive "),
            "{archived}"
        );
        let (_, right) = running.split_once('│').unwrap();
        assert!(
            right.contains(" stop ") && right.contains(" archive "),
            "{running}"
        );
        assert!(!right.contains("unarchive"), "{running}");

        // A normal width: fork shows, and keys that don't fit end on
        // "more" (the help), never a cut-off label.
        app.table.select(Some(1));
        let mid = footer_row(&app, 160);
        assert!(mid.contains(" fork "), "{mid}");
        let (_, right) = mid.split_once('│').unwrap();
        assert!(right.trim_end().ends_with("more"), "{mid}");
        let wide = footer_row(&app, 200);
        assert!(wide.contains(" fork "), "{wide}");

        // Narrower than both halves: the global keys stay whole.
        let narrow = footer_row(&app, 120);
        assert!(
            narrow.contains(" new ") && narrow.contains(" quit ") && narrow.contains(" overlord "),
            "{narrow}"
        );
    }

    /// Where it works now, under its folder, only when the row has a
    /// `place` (another checkout or branch than its own).
    #[test]
    fn the_details_say_where_it_works_now() {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        let rows = |app: &App| -> Vec<String> {
            let mut term =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
            term.draw(|f| app.draw_details(f, f.area())).unwrap();
            let buf = term.backend().buffer().clone();
            (0..30)
                .map(|y| (0..80).map(|x| buf[(x, y)].symbol().to_string()).collect())
                .collect()
        };
        app.sessions = vec![json!({"id": "01a", "name": "login", "status": "idle",
                                   "agent": "claude", "project_path": "/r/.worktrees/x",
                                   "place": {"path": "/r/.worktrees/y", "branch": "feat/y",
                                             "more": 3}})];
        app.table.select(Some(0));
        let got = rows(&app);
        let folder = got.iter().position(|r| r.contains("folder")).unwrap();
        let line = &got[folder + 1];
        assert!(line.contains("works in "), "{got:#?}");
        assert!(
            line.contains("/r/.worktrees/y") && line.contains("⎇ feat/y"),
            "{line}"
        );
        assert!(line.contains("3 earlier"), "{line}");
        app.sessions[0].as_object_mut().unwrap().remove("place");
        assert!(!rows(&app).iter().any(|r| r.contains("works in")));
    }

    /// A paragraph of description wraps over the details pane's rows, in
    /// the description's blue; the one-row input shows its end.
    #[test]
    fn a_long_description_wraps_and_the_input_clips() {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        let desc = "Moving checkout onto the new design system components. \
                    The cart and payment steps are done and tested. \
                    Next: the address form, then the confirmation page; \
                    blocked on the copy for the error states.";
        app.sessions = vec![json!({"id": "01a", "name": "checkout", "status": "idle",
                                   "agent": "claude", "description": desc})];
        app.table.select(Some(0));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 30)).unwrap();
        term.draw(|f| app.draw_details(f, f.area())).unwrap();
        let buf = term.backend().buffer();
        let rows: Vec<String> = (0..30)
            .map(|y| (0..60).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        let with = |w: &str| rows.iter().position(|r| r.contains(w));
        let (first, last) = (with("Moving").unwrap(), with("error states.").unwrap());
        assert!(last >= first + 3, "wrapped over rows: {rows:#?}");
        // Nothing of it clipped, and the rest of the card below it.
        assert!(with("blocked on").is_some() && with("groups").unwrap() > last);
        let x = rows[first].find("Moving").unwrap();
        let x = rows[first][..x].chars().count() as u16;
        assert_eq!(buf[(x, first as u16)].fg, theme::desc());
        assert_ne!(theme::desc(), theme::yellow());
        assert_ne!(theme::desc(), theme::cyan());
        // Several lines of it: each its own row.
        assert_eq!(description_lines("one\ntwo\n").len(), 2);

        assert_eq!(input_tail("short", 10), "short");
        assert_eq!(input_tail("a long description", 8), "…ription");
        assert_eq!(input_tail("abc", 0), "");
        // Wide characters count double.
        assert_eq!(input_tail("日本語の説明", 5), "…説明");
    }

    /// Entering a session from a search clears the search (typed filters
    /// too: one string) and keeps the session entered selected for when
    /// the user comes back; the tab, sort and archived view stay.
    #[test]
    fn entering_a_session_clears_the_search() {
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.filter = "auth tag:web".into();
        app.sort = SortMode::Name;
        app.tab = Tab::Groups;
        app.dirty = false;
        // The switch (or attach) failed: the search stays, and it says so.
        let row = json!({"id": "01b", "name": "b"});
        app.opened(&row, Err("can't find session: =rlord-b".into()));
        assert_eq!(app.filter, "auth tag:web");
        assert_eq!(app.pending_select, None);
        assert_eq!(app.notices.len(), 1, "a notice");
        assert!(app.status_line.contains("can't find session"));
        // It worked: the search goes.
        app.opened(&row, Ok(()));
        assert!(app.filter.is_empty());
        assert_eq!(app.query()["search"], Value::Null, "{}", app.query());
        assert_eq!(app.query()["tag"], Value::Null);
        assert_eq!(app.pending_select.as_deref(), Some("01b"));
        assert!(app.dirty, "the list is reloaded unfiltered");
        assert_eq!(app.sort, SortMode::Name);
        assert_eq!(app.tab, Tab::Groups);
        // No search: entering changes nothing.
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app2 = App::new(mpsc::channel().1, Config::default(), keys);
        app2.entered(Some("01b"));
        assert_eq!(app2.pending_select, None);
        assert!(app2.filter.is_empty());

        // A view (the default one, or one the overlord set): entering a
        // session goes back to its query, not to nothing; only what the
        // user typed on top goes.
        app2.apply_view(&json!({"query": "tag:infra"}));
        assert_eq!(app2.filter, "tag:infra");
        app2.entered(Some("01b"));
        assert_eq!(app2.filter, "tag:infra", "the view stays");
        assert_eq!(app2.pending_select, None, "nothing to undo");
        app2.filter = "tag:infra terraform".into();
        app2.entered(Some("01c"));
        assert_eq!(app2.filter, "tag:infra");
        assert_eq!(app2.pending_select.as_deref(), Some("01c"));
        // The user cleared the filter (esc): the view's query is gone too.
        app2.clear_filter();
        app2.filter = "billing".into();
        app2.entered(Some("01d"));
        assert!(app2.filter.is_empty());
        // A search still being typed when a recovery attaches goes too.
        app2.filter = "auth".into();
        app2.mode = Mode::Filter("auth".into());
        app2.entered(Some("01e"));
        assert!(app2.filter.is_empty());
        assert!(matches!(app2.mode, Mode::Normal));
    }

    /// The one-row description editor shows line breaks as spaces, says
    /// so, and keeps the original when the user saves it unedited.
    #[test]
    fn a_multi_line_description_in_the_one_row_editor() {
        assert_eq!(
            one_line_description("Fixing it.\n\nNext: CI.\n"),
            ("Fixing it. Next: CI.".to_string(), true)
        );
        assert_eq!(
            one_line_description("One line."),
            ("One line.".to_string(), false)
        );
        let (_tx, rx) = mpsc::channel();
        let keys = KeyMap::from_config(&rlord_core::config::Keys::default()).unwrap();
        let mut app = App::new(rx, Config::default(), keys);
        app.describe_joined = Some("Fixing it. Next: CI.".into());
        app.mode = Mode::Describe("Fixing it. Next: CI.".into());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 4)).unwrap();
        term.draw(|f| app.draw_footer(f, f.area())).unwrap();
        let buf = term.backend().buffer();
        let row: String = (0..140).map(|x| buf[(x, 0)].symbol().to_string()).collect();
        assert!(row.contains("its line breaks as spaces"), "{row}");
        // Saved unedited: kept as it was (not sent).
        assert!(app.describe_unchanged("Fixing it. Next: CI."));
        assert!(app.describe_joined.is_none(), "used once");
        app.describe_joined = Some("Fixing it. Next: CI.".into());
        assert!(!app.describe_unchanged("Fixing it. Next: CI and docs."));
        // A one-line description is saved as typed.
        assert!(!app.describe_unchanged("Fixing it."));
    }

    /// A one-row input keeps its hints after the text (the row cuts them
    /// at the edge); only text that needs the room pushes them out.
    #[test]
    fn footer_hints_stay_until_the_text_needs_the_room() {
        let hints = "   (enter: jump · tab: keep till a session opens · esc: clear)";
        let (t, h) = footer_input("auth▏", hints, 30);
        assert_eq!(
            (t.as_str(), h),
            ("auth▏", hints),
            "hints kept, cut by the row"
        );
        let long = "x".repeat(40) + "▏";
        let (t, h) = footer_input(&long, hints, 30);
        assert_eq!(h, "");
        assert!(t.starts_with('…') && t.ends_with('▏') && t.chars().count() == 30);
    }
}

#[cfg(test)]
mod ansi_tests {
    use ansi_to_tui::IntoText;
    use ratatui::style::Color;

    #[test]
    fn captured_ansi_parses_to_styled_spans() {
        let raw = b"\x1b[38;5;174m \xe2\x96\x90\x1b[48;5;16m\xe2\x96\x9b\x1b[39m\x1b[49m   \x1b[1mClaude Code\x1b[0m v2\n\x1b[2mdim line\x1b[0m\n";
        let text = raw.as_slice().into_text().expect("parse");
        assert_eq!(text.lines.len(), 2);
        let first = &text.lines[0];
        assert!(first
            .spans
            .iter()
            .any(|s| s.style.fg == Some(Color::Indexed(174))));
        assert!(first.spans.iter().any(|s| s
            .style
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD)));
    }
}

#[cfg(test)]
mod tmux_socket_tests {
    /// This test binary's tmux is a scratch server, never the user's.
    #[test]
    fn tests_never_reach_the_users_tmux() {
        assert!(rlord_core::tmux::in_test_binary());
        assert_ne!(rlord_core::tmux::socket_name(), "rlord");
    }
}

#[cfg(test)]
mod recovered_tests {
    use super::*;

    #[test]
    fn a_restart_that_recovered_says_where_it_went() {
        let v = json!({"name": "a", "recovered": {"how": "worked", "to": "/r/.worktrees/y",
                                                  "branch": "feat/y"}});
        assert_eq!(
            recovered_line(&v).as_deref(),
            Some("its folder was gone, so it continues in /r/.worktrees/y on feat/y")
        );
        assert_eq!(recovered_line(&json!({"name": "a"})), None);
    }
}
