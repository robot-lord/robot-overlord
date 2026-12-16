pub mod ask;
pub mod attention;
pub mod attention_report;
pub mod autostart;
pub mod background;
pub mod bar;
pub mod codex_daemon;
pub mod compact;
pub mod context;
pub mod control;
pub mod discover;
pub mod first_prompt;
pub mod fork;
pub mod import;
mod import_offer;
pub mod limits;
pub mod locks;
pub mod mcp;
pub mod methods;
pub mod moves;
pub mod opencode;
pub mod overlord;
pub mod own;
pub mod profile;
pub mod reason;
pub mod recall;
pub mod recheck;
pub mod recover;
pub mod relay;
pub mod remote;
pub mod repo_latest;
mod repo_scan;
pub mod rpc;
pub mod search;
pub mod send;
pub mod session_tools;
pub mod setup;
pub mod stash;
pub mod summary;
pub mod triage;
pub mod ui;
pub mod update_check;
pub mod usage;
pub mod warm;
pub mod web;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use rlord_core::config::Config;
use rlord_core::db::Db;
use rlord_core::{nav_keys, paths, tmux};
use rpc::{Request, Response};

/// `Daemon::nav_problems`' memory.
#[derive(Default)]
struct NavState {
    logged: Vec<String>,
    /// Delivered to a list (not parked).
    said: Vec<String>,
}

/// A config file as last read: its path, and its mtime and size then.
pub(crate) type ConfigStamp = (
    std::path::PathBuf,
    Option<(Option<std::time::SystemTime>, u64)>,
);

pub struct Daemon {
    db: Mutex<Db>,
    /// The user's config; `config.reload` swaps it after the key screen
    /// saves (read it with `config()`).
    config: std::sync::RwLock<Arc<Config>>,
    /// Held across every read-edit-write of config.toml the daemon makes,
    /// with the swap and push after it (`config_lock`), so the config in
    /// memory follows the file. (The file itself is locked across
    /// processes by `config::edit_config_at`.)
    config_write: Mutex<()>,
    /// config.toml as the dividers' reads last loaded it (path, mtime and
    /// size): unchanged, it isn't read again (`ui::dividers_now`).
    pub(crate) config_seen: Mutex<Option<ConfigStamp>>,
    /// The repo finder's background disk scan (`repo_scan.rs`).
    repo_scan: repo_scan::Scanner,
    /// Sessions' look-up calls, rate-limited (`session_tools`).
    pub(crate) session_calls: session_tools::Limiter,
    /// This daemon, for work that outlives a call (a late fetch result).
    pub(crate) me: std::sync::Weak<Daemon>,
    /// `repo_latest`: fetches, per-repo locks (`repo_latest.rs`).
    pub(crate) latest: repo_latest::Latest,
    /// Push stream to subscribers, one JSON line per message:
    /// `{"notify":"changed"}` — coarse tick, refetch what you display
    /// (`{"notify":"changed","relay":true}` when only the plugin's relay
    /// status moved);
    /// `{"notify":"update"}` — a new newest release (`update.status`);
    /// `{"notify":"ui","to":"terminal","cmd":{...}}` — a UI command for
    /// the TUI (set_view, new_session) issued by the overlord;
    /// `{"notify":"ui","to":"web","page":"<id>","cmd":{...}}` — one for a
    /// web page (`web.subscribe` passes these on; the TUI ignores them);
    /// `{"notify":"ui","to":"device","device":"<id>","n"?,"cmd":{...}}` —
    /// one for a paired device (the same; `n` when it is parked);
    /// `{"notify":"remote","id","req"}` — a user's relay command for the
    /// plugin (`relay.rs`; only `web.subscribe` gets these);
    /// `{"notify":"control","sessions"}` — every held pane, for the
    /// plugin (`control.rs`; only `web.subscribe` gets these).
    notify: tokio::sync::broadcast::Sender<String>,
    /// The TUI's current list view, as it last reported it.
    pub(crate) ui_view: Mutex<Value>,
    /// Last UI command for the terminal sent while no TUI was subscribed,
    /// replayed to the next TUI that starts (if fresh; `ui.pending`).
    pending_ui: Mutex<Option<(std::time::Instant, Value)>>,
    /// Last UI command for a web page, and that page's id: handed to the
    /// next page that asks (`page.pending`) when it never reached its own
    /// (that page closed, or the plugin wasn't connected).
    pub(crate) pending_web: Mutex<Option<(std::time::Instant, String, Value)>>,
    /// What `nav_problems` last logged and said in the list about
    /// rlord's keys: each again only when it changes.
    nav_state: Mutex<NavState>,
    /// The tmux side of starting (`spawn_startup_tmux`) still running,
    /// and how `admin.reset` waits for it (`wait_started`).
    starting: (Mutex<bool>, std::sync::Condvar),
    tui_subscribers: AtomicUsize,
    /// The terminal (tmux client) the overlord overlay is open on, and that
    /// overlay's token (so a replaced overlay's late "closed" report can't
    /// clear its successor).
    pub(crate) overlay: Mutex<Option<(String, u64)>>,
    pub(crate) overlay_seq: std::sync::atomic::AtomicU64,
    /// A form's request on its way to the overlord, for the overlay
    /// (`ask::deliver`).
    pub(crate) outbox: ask::Outbox,
    /// Held while text is pasted into the overlord, and while an idle one
    /// is restarted fresh: the two must not overlap. (Taken before
    /// `sessions` and the DB.)
    pub(crate) overlord_send: Mutex<()>,
    /// One session at a time: typing into it vs restarting, stopping or
    /// archiving it (locks.rs, which has the lock order).
    pub(crate) sessions: locks::SessionLocks,
    /// Each Codex thread's fork flag, read once (`discover`).
    pub(crate) fork_flags: Mutex<discover::ForkFlags>,
    /// Background loading of sessions' sub-agent data (see warm.rs).
    pub(crate) warm: warm::Warm,
    /// Remote Control: availability and each session's link (remote.rs).
    pub(crate) remote: remote::Remote,
    /// Remote access through a relay: the plugin's state, and the user's
    /// commands waiting for its answer (relay.rs).
    pub(crate) relay: relay::Relay,
    /// Archive summaries being written (summary.rs).
    pub(crate) summaries: summary::Summaries,
    /// Sessions stopped on a usage limit (limits.rs).
    pub(crate) limits: limits::Limits,
    /// Background work still running at a turn's end (background.rs).
    pub(crate) background: background::Background,
    /// The last `overlord::roster`, keyed by the rows it was built from
    /// (it runs tmux and the install checks; the TUI asks on every
    /// refresh).
    roster: Mutex<Option<(std::time::Instant, String, Value)>>,
    /// Random per daemon start: the first half of `rev`, so a revision
    /// never repeats across a restart.
    boot_id: String,
    /// Bumped by every `changed()`: the second half of `rev`.
    changes: std::sync::atomic::AtomicU64,
    /// The web plugin, when it runs (web.rs).
    web: Arc<web::Web>,
    /// The open web pages and what each shows (web.rs `WebUi`).
    web_ui: Mutex<web::WebUi>,
    /// Which screen holds each pane (control.rs).
    pub(crate) control: control::Shared,
    /// The attention queue's watcher (attention.rs).
    pub(crate) attention: attention::Watch,
    /// Live OpenCode sessions can't be followed (no server reached): their
    /// "needs you" can't be seen (`opencode.rs` keeps it).
    pub(crate) opencode_blind: std::sync::atomic::AtomicBool,
    /// The bars' update notice as last worked out (`update_check::notice`):
    /// None until asked, and again after a check or a config change (which
    /// bump the count).
    pub(crate) update_notice: Mutex<(u64, Option<Option<update_check::Notice>>)>,
}

impl Daemon {
    pub fn new(db: Db, config: Config) -> Arc<Self> {
        let (notify, _) = tokio::sync::broadcast::channel(64);
        Arc::new_cyclic(|me| Daemon {
            me: me.clone(),
            db: Mutex::new(db),
            config: std::sync::RwLock::new(Arc::new(config)),
            config_write: Mutex::new(()),
            config_seen: Mutex::new(None),
            repo_scan: repo_scan::Scanner::default(),
            session_calls: session_tools::Limiter::default(),
            latest: Default::default(),
            notify,
            ui_view: Mutex::new(Value::Null),
            pending_ui: Mutex::new(None),
            pending_web: Mutex::new(None),
            nav_state: Mutex::new(NavState::default()),
            starting: (Mutex::new(false), std::sync::Condvar::new()),
            tui_subscribers: AtomicUsize::new(0),
            overlay: Mutex::new(None),
            overlay_seq: std::sync::atomic::AtomicU64::new(1),
            outbox: Default::default(),
            overlord_send: Mutex::new(()),
            sessions: Default::default(),
            warm: Default::default(),
            remote: Default::default(),
            relay: Default::default(),
            summaries: Default::default(),
            limits: Default::default(),
            background: Default::default(),
            roster: Mutex::new(None),
            fork_flags: Default::default(),
            boot_id: rlord_core::plugin::random_hex(6)
                .unwrap_or_else(|_| format!("{:x}", std::process::id())),
            changes: std::sync::atomic::AtomicU64::new(0),
            web: Default::default(),
            web_ui: Default::default(),
            control: Default::default(),
            attention: Default::default(),
            opencode_blind: Default::default(),
            update_notice: Mutex::new((0, None)),
        })
    }

    pub(crate) fn db(&self) -> MutexGuard<'_, Db> {
        // A panic while it was held (a watcher thread's, caught): the DB
        // itself is fine; carry on rather than fail every call after.
        self.db.lock().unwrap_or_else(|e| {
            tracing::warn!("the DB lock was poisoned by a panic: carrying on");
            // (Once: later takers get it as usual.)
            self.db.clear_poison();
            e.into_inner()
        })
    }

    /// `overlord::roster`, reused while its rows are unchanged and it is
    /// fresher than `ROSTER_TTL` (a tmux session dying, an agent being
    /// installed, shows up within that). Not under the DB guard.
    pub(crate) fn roster(&self, rows: (Vec<rlord_core::types::Session>, Option<String>)) -> Value {
        const ROSTER_TTL: std::time::Duration = std::time::Duration::from_secs(5);
        let key = serde_json::to_string(&json!({
            "active": rows.1,
            "rows": rows.0.iter().map(|s| json!([s.id, s.agent, s.status, s.tmux_session]))
                .collect::<Vec<_>>(),
        }))
        .unwrap_or_default();
        if let Some((at, k, v)) = self.roster.lock().expect("roster mutex").as_ref() {
            if *k == key && at.elapsed() < ROSTER_TTL {
                return v.clone();
            }
        }
        let v = overlord::roster(rows);
        *self.roster.lock().expect("roster mutex") =
            Some((std::time::Instant::now(), key, v.clone()));
        v
    }

    pub(crate) fn changed(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
        let _ = self.notify.send(CHANGED.to_string());
        bar::wake();
    }

    /// The update check found another newest release: a TUI asks for it
    /// now (`update.status`). Older TUIs take it as `changed`.
    pub(crate) fn notify_update(&self) {
        let _ = self.notify.send(r#"{"notify":"update"}"#.to_string());
    }

    /// Only the plugin's relay status moved (`relay.rs`): the local page
    /// and the TUI show it, a device doesn't, so `web.subscribe` marks it
    /// and the plugin wakes no device for it.
    pub(crate) fn changed_relay(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
        let _ = self.notify.send(CHANGED_RELAY.to_string());
    }

    /// The web plugin's supervisor.
    pub fn web(&self) -> &Arc<web::Web> {
        &self.web
    }

    /// A line for the subscribers' streams, as is.
    pub(crate) fn notify_line(&self, line: String) {
        let _ = self.notify.send(line);
    }

    /// How many `web.subscribe` streams are open (the plugin's).
    pub(crate) fn web_subscribers(&self) -> usize {
        self.web.streams()
    }

    /// The open web pages.
    pub(crate) fn web_ui(&self) -> MutexGuard<'_, web::WebUi> {
        self.web_ui.lock().expect("web ui mutex")
    }

    /// The state's revision, `"<boot id>-<n>"`: moves on every change and
    /// never repeats across a restart (the web UI's "anything new?").
    pub fn rev(&self) -> String {
        format!("{}-{}", self.boot_id, self.changes.load(Ordering::SeqCst))
    }

    /// Hold the overlord's session (`sessions`), if there is one: around
    /// a start or restart of it. (Before the DB: see locks.rs.)
    pub(crate) fn lock_overlord(&self) -> Option<locks::SessionGuard<'_>> {
        let id = overlord::session(&self.db()).ok().flatten()?.id;
        Some(self.sessions.lock(&id))
    }

    pub(crate) fn tui_count(&self) -> usize {
        self.tui_subscribers.load(Ordering::SeqCst)
    }

    /// Swap the config for one changed by `f` (a copy: readers holding the
    /// old one keep it).
    pub(crate) fn update_config<T>(&self, f: impl FnOnce(&mut Config) -> T) -> T {
        let mut w = self.config.write().expect("config lock");
        let mut cfg = (**w).clone();
        let r = f(&mut cfg);
        *w = Arc::new(cfg);
        drop(w);
        // (`[update]` may have changed: the bars' notice is worked out
        // again; `reload_config` comes through here too.)
        update_check::forget_notice(self);
        r
    }

    /// The config as last loaded.
    pub fn config(&self) -> Arc<Config> {
        self.config.read().expect("config lock").clone()
    }

    /// Take the config writers' lock: hold it from reading config.toml to
    /// swapping (and pushing) what was written.
    pub(crate) fn config_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.config_write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Re-read config.toml (the key screen saved it) and re-apply what
    /// depends on it: the global keys and each session's key hints.
    pub(crate) fn reload_config(&self) -> Result<Value> {
        {
            // (No writer of ours between the read and the swap.)
            let _write = self.config_lock();
            let mut cfg = Config::load()?;
            // (Not in the file: the `rlord` that opened the list set it. Kept
            // under the same lock as the swap, so a concurrent set isn't lost.)
            self.update_config(|c| {
                cfg.tmux.profile_env = c.tmux.profile_env.take();
                *c = cfg;
            });
        }
        let report = self.bind_nav_keys();
        // (The overlords' bars too: `sync_all` restyles them.)
        profile::sync_all(self, false);
        Ok(json!({
            "reloaded": true,
            "nav_problems": report.messages(),
            "back_blocked": report.blocked,
        }))
    }

    /// Push a UI command to the TUIs that are up now, never parked: a TUI
    /// that starts later reads what it needs itself (config.toml), and a
    /// parked command would take the place of one that matters more.
    pub(crate) fn ui_push(&self, cmd: Value) {
        let _ = self
            .notify
            .send(json!({"notify": "ui", "to": "terminal", "cmd": cmd}).to_string());
    }

    /// Push a UI command to TUIs; park it for the next TUI if none is up.
    pub(crate) fn ui_cmd(&self, cmd: Value) {
        if self.tui_count() == 0 {
            *self.pending_ui.lock().expect("ui mutex") =
                Some((std::time::Instant::now(), cmd.clone()));
        }
        self.ui_push(cmd);
    }

    /// Push a UI command to `to` (`ui::target`): the terminal's TUIs, one
    /// web page, or one paired device. A web command is also parked, for
    /// the next page that asks, in case it never reaches its page
    /// (`page.pending`); a device's is parked for that device until its
    /// live session has it (`web.ui_delivered`) or it asks at its next
    /// hello. Nowhere: nothing is sent.
    pub(crate) fn ui_cmd_to(&self, to: &ui::Target, cmd: Value) {
        match to {
            ui::Target::Terminal(_) => self.ui_cmd(cmd),
            ui::Target::Web(page) => {
                *self.pending_web.lock().expect("ui mutex") =
                    Some((std::time::Instant::now(), page.clone(), cmd.clone()));
                let _ = self.notify.send(
                    json!({"notify": "ui", "to": "web", "page": page, "cmd": cmd}).to_string(),
                );
            }
            ui::Target::Device(device) => {
                let n = self.web_ui().park(device, cmd.clone());
                let _ = self.notify.send(
                    json!({"notify": "ui", "to": "device", "device": device, "n": n, "cmd": cmd})
                        .to_string(),
                );
            }
            ui::Target::None => {}
        }
    }

    /// A one-line notice (never parked) on the surfaces other than `to`
    /// that are there now: the terminal's TUI, or the most recently used
    /// web page. So a command landing on the screen the user isn't
    /// looking at doesn't go unseen. (A phone in a pocket gets none.)
    pub(crate) fn notice_others(&self, to: &ui::Target, text: &str) {
        let cmd = json!({"cmd": "notice", "text": text});
        match to {
            ui::Target::Device(_) => {
                if self.tui_count() > 0 {
                    let _ = self
                        .notify
                        .send(json!({"notify": "ui", "to": "terminal", "cmd": cmd}).to_string());
                } else if let Some(page) = ui::latest_page(self) {
                    let _ = self.notify.send(
                        json!({"notify": "ui", "to": "web", "page": page, "cmd": cmd}).to_string(),
                    );
                }
            }
            ui::Target::Web(_) => {
                if self.tui_count() > 0 {
                    let _ = self
                        .notify
                        .send(json!({"notify": "ui", "to": "terminal", "cmd": cmd}).to_string());
                }
            }
            ui::Target::Terminal(_) => {
                if let Some(page) = ui::latest_page(self) {
                    let _ = self.notify.send(
                        json!({"notify": "ui", "to": "web", "page": page, "cmd": cmd}).to_string(),
                    );
                }
            }
            ui::Target::None => {}
        }
    }

    /// A one-line notice (never parked) on every surface there now: the
    /// terminal's TUIs and every open web page, each in its own words.
    pub(crate) fn notice_all(&self, terminal: &str, web: &str) {
        if self.tui_count() > 0 {
            let cmd = json!({"cmd": "notice", "text": terminal});
            let _ = self
                .notify
                .send(json!({"notify": "ui", "to": "terminal", "cmd": cmd}).to_string());
        }
        let cmd = json!({"cmd": "notice", "text": web});
        let pages: Vec<String> = self.web_ui().pages().iter().map(|p| p.id.clone()).collect();
        for page in pages {
            let _ = self
                .notify
                .send(json!({"notify": "ui", "to": "web", "page": page, "cmd": cmd}).to_string());
        }
    }

    /// A one-line notice on paired devices `ids`, on their live sessions
    /// only (never kept for later, and no signal wakes a device for it).
    pub(crate) fn notice_devices(&self, ids: &[String], text: &str) {
        let cmd = json!({"cmd": "notice", "text": text});
        for id in ids {
            let _ = self.notify.send(
                json!({"notify": "ui", "to": "device", "device": id, "cmd": cmd}).to_string(),
            );
        }
    }

    /// Internal call that maps method errors to anyhow (used by the MCP layer).
    pub(crate) fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        match self.call(method, params) {
            Ok(v) => Ok(v),
            Err(MethodError::NotFound) => anyhow::bail!("no such method: {method}"),
            Err(MethodError::Internal(e)) => Err(e),
        }
    }

    /// The folders the repo finder scans (as written, `~` unexpanded): the
    /// configured roots, or `~` while setup is pending (`finder_roots`).
    pub(crate) fn finder_roots(&self, cfg: &Config) -> Vec<String> {
        let pending = setup::needed(&self.db(), cfg);
        cfg.session.finder_roots(pending)
    }

    /// Git repos under `roots` (the finder's, `finder_roots`: every folder
    /// the user named), the folders the scan stayed out of, and whether the
    /// first scan of them is still running (`repo_scan.rs`: never blocks
    /// for long). No roots: none. Nothing here touches the disk.
    fn scanned_repos(&self, cfg: &Config, roots: &[String]) -> repo_scan::Found {
        if roots.is_empty() {
            return repo_scan::Found::default();
        }
        let key = (roots.to_vec(), cfg.session.repo_scan_depth);
        self.repo_scan
            .get(&key, |k| rlord_core::git::scan_repos(&k.0, k.1))
    }

    /// Install the navigation bindings on the tmux server. Best-effort: no
    /// server yet (nothing running) is normal at daemon start; we retry on
    /// every session launch.
    pub fn bind_nav_keys(&self) -> nav_keys::Report {
        let cfg = self.config();
        // Terminals moving or changing focus tell the attention queue.
        // (Never from tests: they must not touch rlord's own server.)
        let hooks = if cfg!(test) {
            Ok(())
        } else {
            tmux::set_presence_hooks(&methods::rlord_bin())
        };
        if let Err(e) = hooks {
            tracing::debug!(error = %e, "presence hooks not set (no tmux server yet?)");
        }
        // (Never from tests either, nor the user's imported profile.)
        let bin = (!cfg!(test)).then(methods::rlord_bin);
        let profile = if cfg!(test) {
            nav_keys::Profile::Skip
        } else {
            nav_keys::Profile::Read(cfg.tmux.profile_env.as_deref())
        };
        let report = nav_keys::bind_and_check(&cfg, bin.as_deref(), profile);
        let mut other = report.skipped.clone();
        if let Some(verb) = cfg.tmux.switch_overlap() {
            other.push(format!(
                "[tmux] overlord_switch ({}) is also the {verb} key, so the overlay's \
                 switch key is off: change one in config.toml",
                cfg.tmux.overlord_switch
            ));
        }
        self.nav_problems(&report, other);
        report
    }

    /// What stops rlord's back and overlord keys (`nav_keys::Report`):
    /// logged once while it stays the same, and said in the list when it
    /// changes. rlord refuses to start on a back key that doesn't work;
    /// this covers what changes while it runs (config.toml edited and
    /// reloaded, a profile re-imported with that key as its prefix). Once
    /// fixed, the list's stale notice is cleared.
    fn nav_problems(&self, report: &nav_keys::Report, other: Vec<String>) {
        let msgs = report.messages();
        let mut st = self.nav_state.lock().expect("nav mutex");
        let logged: Vec<String> = msgs.iter().chain(&other).cloned().collect();
        if st.logged != logged {
            if let Some(m) = &report.blocked {
                tracing::error!("{m}");
            }
            for m in report.warnings.iter().chain(&other) {
                tracing::warn!("{m}");
            }
            st.logged = logged;
        }
        // Said only to a list that is up (never parked: a list starting
        // later checks for itself), and marked said only then.
        if st.said != msgs && self.tui_count() > 0 {
            let cmd = match msgs.first() {
                Some(first) => json!({"cmd": "notice", "text": first}),
                None => json!({"cmd": "notice", "clear": st.said.first()}),
            };
            let _ = self
                .notify
                .send(json!({"notify": "ui", "cmd": cmd}).to_string());
            st.said.clone_from(&msgs);
        }
    }

    /// `keys.option_char`: whether the one-time Option-as-Meta notice was
    /// shown (kv `option_char_notice`); `mark: true` records that it now
    /// was. The `rlord nav` that saw the character shows it on its
    /// terminal and marks it only once shown.
    fn option_char_seen(&self, params: &Value) -> Result<Value> {
        const SHOWN: &str = "option_char_notice";
        let db = self.db();
        if params["mark"] == true {
            db.kv_set(SHOWN, &rlord_core::types::now_ms().to_string())?;
            return Ok(json!({"shown": true}));
        }
        Ok(json!({"shown": db.kv_get(SHOWN)?.is_some()}))
    }

    /// The daemon's start, before its socket binds: transcript read
    /// positions, the spooled hook events, the overlord's migration. Only
    /// what must come before the first request, and no tmux (a slow or
    /// stuck tmux must never keep the socket from answering): reconciling
    /// with tmux is `startup_tmux`'s, after the socket.
    pub fn startup(&self) -> Result<()> {
        methods::set_claude_tui(&self.config());
        // The server config follows the `RLORD_TMUX_PROFILE` the list
        // reports (`tmux.profile_mode`), never this process's own.
        rlord_core::tmux::use_profile_env(self.config().tmux.profile_env.as_deref());
        // (Said once, here.)
        if let Some(why) = self.config().session.base_problem() {
            tracing::warn!("{why}: change it in config.toml");
        }
        let db = self.db();
        // Read positions saved by the last run: transcripts are read forward
        // from there, not from the start.
        timed("load transcript read positions", || {
            use rlord_core::agents::transcript::{seed_cursors, STATS_CURSOR_SEED};
            if let Err(e) = db.prune_transcript_cursors(5 * STATS_CURSOR_SEED) {
                tracing::warn!(error = %e, "pruning transcript read positions");
            }
            match db.transcript_cursors(STATS_CURSOR_SEED) {
                Ok(saved) => seed_cursors(saved),
                Err(e) => tracing::warn!(error = %e, "loading transcript read positions"),
            }
        });
        // (Before the socket: these come before any hook event that
        // arrives on it.)
        timed("replay spooled hook events", || -> Result<()> {
            for params in drain_spool()? {
                if let Err(e) = methods::hook_replay(&db, &params) {
                    tracing::warn!(error = %e, "spooled hook event failed");
                }
            }
            methods::save_cursors(&db);
            // (Only now: a daemon killed before this replays them again.)
            spool_done();
            Ok(())
        })?;
        // An overlord from when it was two sessions: now one.
        timed("migrate the overlord", || {
            if let Err(e) = overlord::migrate(&db) {
                tracing::warn!(error = %e, "making the overlord one session");
            }
        });
        Ok(())
    }

    /// The tmux side of the daemon's start, run on its own thread once the
    /// socket answers: name and reconcile sessions against tmux, bind the
    /// keys, bring every session's tmux in line. Each step is a few tmux
    /// calls whatever the number of sessions (`tmux::run_batch`); until
    /// they are done the list may show a session as running whose tmux has
    /// gone.
    /// Run `startup_tmux` on its own thread, marked as running until it
    /// ends (however it ends) for `wait_started`.
    pub fn spawn_startup_tmux(self: &Arc<Self>) -> std::io::Result<()> {
        /// Marks the start done when dropped (a panic included).
        struct Done(Arc<Daemon>);
        impl Drop for Done {
            fn drop(&mut self) {
                let (lock, cv) = &self.0.starting;
                *lock.lock().unwrap_or_else(|e| e.into_inner()) = false;
                cv.notify_all();
            }
        }
        *self.starting.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        let done = Done(Arc::clone(self));
        std::thread::Builder::new()
            .name("startup-tmux".into())
            .spawn(move || timed("tmux side of starting", || done.0.startup_tmux()))
            .map(|_| ())
    }

    /// Wait (up to `limit`) for the tmux side of starting to end: what
    /// runs the same passes (`admin.reset`) runs after it, never beside it.
    pub fn wait_started(&self, limit: std::time::Duration) {
        let (lock, cv) = &self.starting;
        let g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = cv.wait_timeout_while(g, limit, |running| *running);
    }

    pub fn startup_tmux(&self) {
        timed("name tmux sessions", || {
            if let Err(e) = methods::sync_tmux_names(&|| self.db()) {
                tracing::warn!(error = %e, "renaming legacy tmux sessions");
            }
        });
        timed("reconcile sessions with tmux", || {
            if let Err(e) = methods::reconcile(&|| self.db()) {
                tracing::warn!(error = %e, "reconciling sessions with tmux");
            }
        });
        timed("bind the nav keys", || self.bind_nav_keys());
        timed("apply tmux profiles and bars", || {
            profile::sync_all(self, false)
        });
        // Who held which pane was the last daemon's: every pane is free.
        timed("let go of held panes", control::sweep);
        self.changed();
    }

    /// Before a restart of session `r`: where its conversation is
    /// (`moves::prepare`: it reads the disk and may run git), never under
    /// the DB lock. None for an overlord or an unknown session.
    pub fn restart_look(&self, r: &str) -> Option<moves::Prepared> {
        let (s, stored) = {
            let db = self.db();
            let s = db.resolve_ref(r).ok()?;
            let stored = db.transcript_source(&s.id).ok().flatten();
            (s, stored)
        };
        if overlord::is_overlord_role(&s.role) {
            return None;
        }
        // (Tests never read the machine's Codex home.)
        #[cfg(not(test))]
        let codex_home = Some(rlord_core::agents::codex::home());
        #[cfg(test)]
        let codex_home: Option<std::path::PathBuf> = None;
        Some(moves::prepare_with(
            &rlord_core::agents::claude::projects_dir(),
            codex_home.as_deref(),
            &s,
            stored.as_deref(),
        ))
    }

    /// Session `r` as a recovery reads it: the row, its transcript path
    /// and its open folder-history row (one short DB hold).
    fn recovery_read(
        &self,
        r: &str,
    ) -> Result<(
        rlord_core::types::Session,
        Option<String>,
        Option<rlord_core::db::FolderRow>,
    )> {
        let db = self.db();
        let s = db.resolve_ref(r)?;
        let stored = db.transcript_source(&s.id)?;
        let open = db.folders_of(&s.id)?.into_iter().next();
        Ok((s, stored, open))
    }

    /// A `session.move {how}` (a session whose folder is gone, put back
    /// or moved on: `recover.rs`), its slow part: git, the copy. Under the
    /// session's lock, never under the DB lock.
    fn plan_recovery(&self, params: &Value) -> Result<recover::Plan> {
        let (s, stored, open) = self.recovery_read(methods::p_str(params, "ref")?)?;
        recover::plan(
            &s,
            stored.as_deref(),
            open.as_ref(),
            params,
            &rlord_core::agents::claude::projects_dir(),
        )
    }

    /// A `session.move {path}` without `how`: a recovery to that folder
    /// (`how: "path"` set) when the session has something to recover and
    /// its conversation isn't already filed there
    /// (`recover::path_is_recovery`); else the plain repoint, as before.
    fn route_move(&self, params: &mut Value) {
        let Some(path) = params["path"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        else {
            return;
        };
        let Some(r) = params["ref"].as_str() else {
            return;
        };
        let Ok((s, stored, open)) = self.recovery_read(r) else {
            return;
        };
        if recover::path_is_recovery(
            &s,
            stored.as_deref(),
            &rlord_core::agents::claude::projects_dir(),
            open.as_ref(),
            path,
        ) {
            params["how"] = json!("path");
        }
    }

    /// `session.get`'s `folder_recovery` for row `row` (when its folder,
    /// or the one its Claude conversation is filed under, is gone): git
    /// and the disk, outside the DB lock.
    fn folder_recovery(&self, row: &Value) -> Option<Value> {
        let (s, stored, open) = self.recovery_read(row["id"].as_str()?).ok()?;
        recover::options(
            &s,
            stored.as_deref(),
            &rlord_core::agents::claude::projects_dir(),
            open.as_ref(),
        )
    }

    /// `session.move`'s checks for `params` (`moves::plan_move`), never
    /// under the DB lock.
    fn plan_move(&self, params: &Value) -> Result<moves::MovePlan> {
        let (s, stored) = {
            let db = self.db();
            let s = db.resolve_ref(methods::p_str(params, "ref")?)?;
            let stored = db.transcript_source(&s.id)?;
            (s, stored)
        };
        moves::plan_move(
            &s,
            stored.as_deref(),
            params,
            &rlord_core::agents::claude::projects_dir(),
        )
    }

    /// For a restart of session `r` (every path that restarts one calls it
    /// before taking the DB lock and passes the answer as the restart's
    /// `hooks_work`): whether rlord's hooks still work for its agent, when
    /// its background goes by hook; None otherwise (nothing to check). It
    /// reads the agent's settings files, so never under the lock.
    /// (Overlords, restarted by `overlord.rs` and `recall.rs`, have no
    /// background: nothing to ask.)
    pub fn restart_hooks(&self, r: &str) -> Option<bool> {
        let agent = {
            let db = self.db();
            let s = db.resolve_ref(r).ok()?;
            if context::mode(&db, &s.id).ok().flatten() != Some(context::Delivery::Hook) {
                return None;
            }
            rlord_core::agents::Agent::parse(&s.agent)?
        };
        Some(context::hooks_work(agent))
    }

    /// For background added to session `r` after launch: whether rlord's
    /// hooks work for its agent, when it has no delivery mode yet (its
    /// first background: `methods::context_store` records one); None
    /// otherwise. Never under the DB lock (it reads settings files).
    pub fn first_background_hooks(&self, r: &str) -> Option<bool> {
        let agent = {
            let db = self.db();
            let s = db.resolve_ref(r).ok()?;
            if context::mode(&db, &s.id).ok()?.is_some() {
                return None;
            }
            rlord_core::agents::Agent::parse(&s.agent)?
        };
        Some(context::hooks_work(agent))
    }

    /// Bind the socket (0700 dir, 0600 socket — the socket IS the auth boundary).
    pub fn bind(socket_path: &Path) -> Result<UnixListener> {
        let dir = socket_path.parent().context("socket path has no parent")?;
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        // A leftover socket from a dead daemon must not block startup; a live
        // daemon is detected by trying to connect first.
        if socket_path.exists() {
            if std::os::unix::net::UnixStream::connect(socket_path).is_ok() {
                anyhow::bail!(
                    "another daemon is already listening on {}",
                    socket_path.display()
                );
            }
            std::fs::remove_file(socket_path)?;
        }
        let listener = UnixListener::bind(socket_path)
            .with_context(|| format!("binding {}", socket_path.display()))?;
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    pub async fn serve(self: Arc<Self>, listener: UnixListener) -> Result<()> {
        tracing::info!("daemon listening");
        loop {
            let (stream, _addr) = listener.accept().await?;
            let daemon = self.clone();
            tokio::spawn(async move {
                if let Err(e) = daemon.handle_conn(stream).await {
                    tracing::debug!(error = %e, "connection ended with error");
                }
            });
        }
    }

    async fn handle_conn(self: Arc<Self>, stream: UnixStream) -> Result<()> {
        let (read_half, mut write_half) = stream.into_split();
        let mut lines = BufReader::new(read_half).lines();
        while let Some(line) = lines.next_line().await? {
            if line.trim().is_empty() {
                continue;
            }
            // A subscription takes over the connection: ack, then push a
            // notify line on every change until the client hangs up.
            if let Ok(req) = serde_json::from_str::<Request>(&line) {
                let kind = match req.method.as_str() {
                    // TUIs identify themselves so the daemon knows whether a
                    // UI command has anyone to land on.
                    "events.subscribe" => Some(Push::Events {
                        tui: req.params.get("client").and_then(Value::as_str) == Some("tui"),
                    }),
                    "web.subscribe" => Some(Push::Web),
                    _ => None,
                };
                if let Some(kind) = kind {
                    let ack = match kind {
                        Push::Web => json!({"subscribed": true, "rev": self.rev()}),
                        Push::Events { .. } => json!({"subscribed": true}),
                    };
                    let mut out = serde_json::to_vec(&Response::ok(req.id, ack))?;
                    out.push(b'\n');
                    // The plugin starts from who holds what now.
                    if let Push::Web = kind {
                        out.extend_from_slice(self.control.notify_line().as_bytes());
                        out.push(b'\n');
                    }
                    write_half.write_all(&out).await?;
                    return self.push_loop(lines, write_half, kind).await;
                }
            }
            let resp = match serde_json::from_str::<Request>(&line) {
                Ok(req) => {
                    let daemon = self.clone();
                    tokio::task::spawn_blocking(move || daemon.dispatch(req))
                        .await
                        .context("dispatch task panicked")?
                }
                Err(e) => Response::err(0, rpc::ERR_BAD_REQUEST, format!("bad request: {e}")),
            };
            let mut out = serde_json::to_vec(&resp)?;
            out.push(b'\n');
            write_half.write_all(&out).await?;
        }
        Ok(())
    }

    /// A subscription's push stream, until the client hangs up (`from`,
    /// its end, reads EOF: a plugin that exited is let go of at once, not
    /// on the next line that fails to write) or the daemon goes.
    /// `events.subscribe` gets every notify line as sent;
    /// `web.subscribe` gets `{"notify":"changed","rev"}`, at most one per
    /// 100 ms (the changes in between folded into it; `"relay": true` when
    /// all of them were `changed_relay`), and the UI commands
    /// addressed to web pages (`{"notify":"ui","page","cmd"}`), never
    /// folded or dropped by the folding. A lagged receiver counts as a
    /// change (and may lose a command: `page.pending` has the last one)
    /// and is sent the control map again.
    async fn push_loop(
        &self,
        mut from: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
        mut w: tokio::net::unix::OwnedWriteHalf,
        kind: Push,
    ) -> Result<()> {
        use tokio::sync::broadcast::error::{RecvError, TryRecvError};
        const WEB_EVERY: std::time::Duration = std::time::Duration::from_millis(100);
        let mut rx = self.notify.subscribe();
        let tui = matches!(kind, Push::Events { tui: true });
        if tui {
            self.tui_subscribers.fetch_add(1, Ordering::SeqCst);
        }
        if let Push::Web = kind {
            self.web.stream_opened();
        }
        let mut last_web: Option<std::time::Instant> = None;
        let r = loop {
            let got = tokio::select! {
                got = rx.recv() => got,
                read = from.next_line() => match read {
                    // (Nothing is expected after the subscribe.)
                    Ok(Some(_)) => continue,
                    Ok(None) | Err(_) => break Ok(()), // client gone
                },
            };
            // (Lagged: lines were lost, a control map perhaps among them.)
            let mut lagged = false;
            let line = match got {
                Ok(line) => line,
                Err(RecvError::Lagged(_)) => {
                    lagged = true;
                    CHANGED.to_string()
                }
                Err(RecvError::Closed) => break Ok(()),
            };
            // (A relay command, and the control map, are for the plugin
            // alone.)
            if matches!(kind, Push::Events { .. })
                && (is_remote_line(&line) || is_control_line(&line))
            {
                continue;
            }
            let mut out = vec![line];
            if let Push::Web = kind {
                if out[0] != CHANGED && out[0] != CHANGED_RELAY {
                    // A UI command (through at once if it is the web's) or
                    // a relay command.
                    match web_line(&out[0]) {
                        Some(l) => out[0] = l,
                        None => continue,
                    }
                } else {
                    if let Some(at) = last_web {
                        let wait = WEB_EVERY.saturating_sub(at.elapsed());
                        if !wait.is_zero() {
                            tokio::time::sleep(wait).await;
                        }
                    }
                    // Whatever came meanwhile: changes are folded into this
                    // one, the web's UI commands kept (in order, after it).
                    let mut relay_only = out[0] == CHANGED_RELAY;
                    out = vec![String::new()];
                    loop {
                        match rx.try_recv() {
                            Ok(l) if l == CHANGED_RELAY => {}
                            Ok(l) if l == CHANGED => relay_only = false,
                            Ok(l) => {
                                if let Some(l) = web_line(&l) {
                                    out.push(l);
                                }
                            }
                            Err(TryRecvError::Lagged(_)) => {
                                relay_only = false;
                                lagged = true;
                            }
                            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                        }
                    }
                    let mut changed = json!({"notify": "changed", "rev": self.rev()});
                    if relay_only {
                        changed["relay"] = json!(true);
                    }
                    out[0] = changed.to_string();
                    last_web = Some(std::time::Instant::now());
                }
                // A lost control map would leave the plugin's stale: it
                // gets who holds what now (the map is whole each time).
                if lagged {
                    out.push(self.control.notify_line());
                }
            }
            let mut buf = String::new();
            for l in out {
                buf.push_str(&l);
                buf.push('\n');
            }
            if w.write_all(buf.as_bytes()).await.is_err() {
                break Ok(()); // client gone
            }
        };
        if tui {
            self.tui_subscribers.fetch_sub(1, Ordering::SeqCst);
        }
        // The plugin is gone, and its pages and relay state with it (unless
        // a restarted plugin's stream is already up: it reports its own).
        if let Push::Web = kind {
            self.web.stream_closed(|| {
                self.web_ui().clear();
                control::plugin_gone(self);
                if self.relay.plugin_gone() {
                    self.changed();
                }
            });
        }
        r
    }

    fn dispatch(&self, req: Request) -> Response {
        let id = req.id;
        // The user's relay commands: from the socket only, never through
        // `rpc` (so no MCP tool or web op reaches them).
        let r = match relay::user_call(self, &req.method, &req.params) {
            Some(r) => r.map_err(MethodError::Internal),
            None => self.call(&req.method, req.params),
        };
        match r {
            Ok(result) => Response::ok(id, result),
            Err(MethodError::NotFound) => Response::err(
                id,
                rpc::ERR_METHOD_NOT_FOUND,
                format!("no such method: {}", req.method),
            ),
            Err(MethodError::Internal(e)) => {
                tracing::warn!(method = %req.method, error = %e, "method failed");
                error_response(id, &e)
            }
        }
    }

    fn call(&self, method: &str, params: Value) -> std::result::Result<Value, MethodError> {
        // (A terminal may move to another session: the attention queue
        // looks at who is looking again.)
        if method.starts_with("ui.") {
            self.attention.poke();
        }
        if method == "ping" {
            return Ok(json!({"pong": true, "version": env!("CARGO_PKG_VERSION"),
                             "build": build_id(), "exe": exe_id()}));
        }
        // Where each agent's command is may mean asking the user's login
        // shell (seconds): done here, before any lock is taken, so the
        // methods below only read the answer.
        if matches!(
            method,
            "session.new"
                | "session.fork"
                | "session.restart"
                // (Enter on a stopped session resumes it.)
                | "ui.goto"
                | "session.defaults"
                | "overlord.ensure"
                | "overlord.switch"
                | "overlord.set_model"
                | "overlord.new_session"
        ) {
            rlord_core::agents::install::warm();
        }
        // The user is about to choose a model, or is looking at their
        // agents: lists that must be asked for (OpenCode's) are, here
        // only. In the background (it can take seconds): this answer has
        // the list as last listed, the next one the fresh list.
        if matches!(method, "session.defaults" | "agents.list") && params["no_listing"] != true {
            refresh_models();
        }
        // A Codex session about to start on Codex's shared background
        // server: the server runs first, started by rlord (codex_daemon.rs).
        if self.starts_on_codex_daemon(method, &params) {
            codex_daemon::ensure_running();
        }
        // Read-only, and nothing to sync after: who waits on the user.
        match method {
            "attention.list" => {
                return attention::list(self, &params).map_err(MethodError::Internal)
            }
            "attention.report" => {
                return attention_report::rpc(self, &params).map_err(MethodError::Internal)
            }
            // A terminal moved or changed focus (tmux's client hooks).
            "attention.poke" => {
                self.attention.poke();
                // (A terminal moved: control looks at who shows what.)
                control::tick(self);
                return Ok(json!({"ok": true}));
            }
            _ => {}
        }
        if let Some(r) = self.call_ui(method, &params) {
            if r.is_ok() {
                codex_daemon::sync_gate(&self.db());
            }
            return r.map_err(MethodError::Internal);
        }
        let mutating = !matches!(
            method,
            "session.list"
                | "session.get"
                | "session.log"
                | "session.context"
                | "repo.list"
                | "repo.find"
                | "session.defaults"
                | "tag.list"
        ) && !(method == "tag.order" && params.get("order").is_none());
        // Restarting, stopping or archiving a session: not while text is
        // being typed into it (locks.rs: this lock before the DB's).
        let session_id = matches!(
            method,
            "session.restart" | "session.stop" | "session.archive" | "session.move"
        )
        .then(|| {
            let r = params["ref"].as_str().unwrap_or("");
            self.db().resolve_ref(r).ok().map(|s| s.id)
        })
        .flatten();
        let _session = session_id.as_deref().map(|id| self.sessions.lock(id));
        // Stopping a session on Codex's daemon: its running turn is
        // interrupted first, with no DB lock held (it can take seconds).
        let mut params = params;
        if matches!(method, "session.stop" | "session.archive") {
            let s = session_id
                .as_deref()
                .and_then(|id| self.db().resolve_ref(id).ok())
                .filter(|s| s.codex_daemon && s.status != rlord_core::types::Status::Stopped);
            if let Some(s) = s {
                params["interrupt"] = codex_daemon::interrupt(&s).to_json();
            }
        }
        // Where a new session's branch starts (it may fetch: seconds):
        // worked out here, never under the DB lock, and never taken from
        // the caller.
        // (A launch that will be refused anyway waits on no fetch; its
        // checks run once, here, and `session_new` takes their result.)
        let mut prechecked = None;
        if method == "session.new" {
            prechecked = Some(
                methods::precheck_new(&self.db(), &self.config(), &params)
                    .map_err(MethodError::Internal)?,
            );
            repo_latest::set_launch_base(self, &mut params).map_err(MethodError::Internal)?;
        }
        // Whether rlord's hooks work for the agent (it reads the agent's
        // settings files): asked here, never under the DB lock.
        match method {
            // (Only a launch with background asks.)
            "session.new" if context::needs_background(&params) => {
                let works =
                    methods::agent_param(&self.config(), &params).is_ok_and(context::hooks_work);
                params["hooks_work"] = json!(works);
            }
            "session.restart" => {
                if let Some(works) = self.restart_hooks(params["ref"].as_str().unwrap_or("")) {
                    params["hooks_work"] = json!(works);
                }
            }
            "session.move" => {}
            "session.context_add" => {
                let r = params["ref"].as_str().unwrap_or("").to_string();
                if let Some(works) = self.first_background_hooks(&r) {
                    params["hooks_work"] = json!(works);
                }
            }
            _ => {}
        }
        // A status filter is matched after annotating
        // (`shown_status_matches`: the overlays and your turn by the status
        // shown, the others by the stored one); `limited` and `background`
        // aren't stored, so with one of them the DB query drops the filter.
        let status_filter = (method == "session.list")
            .then(|| take_status_filter(&mut params))
            .flatten();
        // The repo scan walks the disk: never under the DB lock, or one slow
        // folder stalls every other method.
        // (One config read for both, so the roots reported are the ones
        // scanned.)
        let scanned = (method == "repo.find").then(|| {
            let cfg = self.config();
            let roots = self.finder_roots(&cfg);
            let found = self.scanned_repos(&cfg, &roots);
            (found, roots, cfg)
        });
        // A hook that may wake an idle session: its transcript is read
        // here, not under the DB lock (`methods::turn_open_for`). Only a
        // Claude tool hook can; the session is looked up only for one.
        // A Claude session that moved itself into another folder (its
        // transcript filed under another project folder): where it went is
        // read from git here, not under the DB lock (`moves::from_hook`).
        // (The hook's session is looked up once, only for either.)
        let wakes = method == "hook.emit" && methods::wake_candidate(&params);
        let may_move = method == "hook.emit"
            && params["agent"] == "claude"
            && matches!(
                params["event"].as_str(),
                Some("SessionStart" | "UserPromptSubmit" | "Stop" | "StopFailure")
            );
        let hook_session = (wakes || may_move)
            .then(|| {
                params["instance"]
                    .as_str()
                    .and_then(|i| self.db().resolve_ref(i).ok())
            })
            .flatten();
        let turn_open = hook_session
            .as_ref()
            .filter(|_| wakes)
            .and_then(|s| methods::turn_open_for(s, &params));
        let moved = hook_session.filter(|_| may_move).and_then(|s| {
            let to = moves::from_hook(&s, &params["payload"])?;
            Some(moves::HookMove {
                from: s.project_path,
                to: moves::place_of(&to),
            })
        });
        // A restart's look at where the conversation is, and a move's
        // checks (the disk, git): here, never under the DB lock.
        let restart_look = (method == "session.restart")
            .then(|| self.restart_look(params["ref"].as_str().unwrap_or("")))
            .flatten();
        // (With `how`: a recovery, which makes the folder or copies the
        // conversation here.)
        if method == "session.move" && params.get("how").is_none_or(Value::is_null) {
            self.route_move(&mut params);
        }
        let recovering =
            method == "session.move" && params.get("how").is_some_and(|h| !h.is_null());
        let recovery_plan = match recovering {
            true => Some(self.plan_recovery(&params).map_err(MethodError::Internal)?),
            false => None,
        };
        let move_plan = match method {
            "session.move" if !recovering => {
                Some(self.plan_move(&params).map_err(MethodError::Internal)?)
            }
            _ => None,
        };
        let db = self.db();
        let r = match method {
            "session.list" => methods::session_list(&db, &params),
            "session.new" => {
                methods::session_new_with(&db, &self.config(), &params, prechecked.take())
            }
            "repo.list" => methods::repo_list(&db, &self.config()),
            "repo.find" => {
                let (found, roots, cfg) = scanned.expect("scanned for repo.find");
                methods::repo_find(&db, &cfg, &roots, found)
            }
            "session.defaults" => {
                let cfg = self.config();
                let needed = setup::needed(&db, &cfg);
                methods::session_defaults(&cfg, needed)
            }
            "session.get" => methods::session_get(&db, &params),
            "session.restart" => {
                // An overlord restarts with its folder and flags current.
                let id = params["ref"].as_str().unwrap_or("");
                overlord::refresh_if_overlord(&db, &self.config(), id);
                methods::session_restart_with(&db, &params, restart_look.as_ref())
            }
            "session.stop" => methods::session_stop(&db, &params),
            "session.archive" => methods::session_archive(&db, &params),
            "session.unarchive" => methods::session_unarchive(&db, &params),
            "session.rename" => methods::session_rename(&db, &params),
            "session.move" => match (&move_plan, &recovery_plan) {
                (Some(p), _) => moves::commit_move(&db, p),
                (None, Some(p)) => recover::commit(&db, p),
                (None, None) => unreachable!("planned"),
            },
            "session.tag" => methods::session_tag(&db, &params),
            "tag.list" => methods::tag_list(&db, &params),
            "overlord.mark_reviewed" => triage::mark_reviewed(&db, &params),
            "tag.rename" => methods::tag_rename(&db, &params),
            "tag.order" => methods::tag_order(&db, &params),
            "session.pin" => methods::session_pin(&db, &params),
            "session.describe" => methods::session_describe(&db, &params),
            "session.notes" => methods::session_notes(&db, &params),
            "session.context" => methods::session_context(&db, &params),
            "session.context_add" => methods::session_context_add(&db, &params),
            // The hook client printed an answer: what it carried is handed over.
            "hook.ack" => methods::hook_ack(&db, &params),
            "session.group" => methods::session_group(&db, &params),
            "session.log" => methods::session_log(&db, &params),
            "hook.emit" => {
                let r = methods::hook_emit_turn(&db, &params, turn_open, moved.as_ref());
                methods::save_cursors(&db);
                r
            }
            _ => return Err(MethodError::NotFound),
        };
        drop(db);
        // A recovery that couldn't be recorded: what it made is removed.
        if let (Some(p), Err(_)) = (&recovery_plan, &r) {
            recover::undo(p);
        }
        // Rows the warm-up hasn't loaded yet say so (the list shows it).
        let r = match (method, r) {
            ("session.list", Ok(Value::Array(mut rows))) => {
                let loading = self.warm.loading();
                let summarizing = self.summaries.pending();
                for row in &mut rows {
                    let id = row["id"].as_str().unwrap_or("").to_string();
                    row["loading"] = json!(loading.contains(&id));
                    row["summarizing"] = json!(summarizing.contains(&id));
                    // Which screen holds its pane (null: free, or only
                    // the terminal looks).
                    row["control"] = self.control.entry(&id);
                }
                annotate_status(self, &mut rows, true);
                if let Some((taken, others)) = &status_filter {
                    rows.retain(|r| shown_status_matches(r, taken, others));
                }
                // (`folder:gone`: computed by the annotation, not stored.)
                if params["folder_gone"] == true {
                    rows.retain(|r| r["folder_gone"] == true);
                }
                usage::list(self, &params, &mut rows);
                Ok(Value::Array(rows))
            }
            ("session.get", Ok(row)) => {
                let mut rows = [row];
                annotate_status(self, &mut rows, true);
                usage::annotate(self, &mut rows, true);
                let [mut row] = rows;
                // The ways back, when asked (not on every look):
                // `recovery: true` (after a `folder_gone` refusal), or
                // `"if_gone"` (the overlord's get_session). Either way
                // only when something is gone, by the restart's own test
                // (`recover::target`: its folder, or the folder its Claude
                // conversation is filed under); git only then.
                let asked = params["recovery"] == true || params["recovery"] == "if_gone";
                if asked {
                    if let Some(r) = self.folder_recovery(&row) {
                        row["folder_recovery"] = r;
                    }
                }
                Ok(row)
            }
            (_, r) => r,
        };
        // Stopped: the commit its folder is on, kept for a recovery once
        // it is gone (git, after the DB lock).
        let stopped_by_hook = method == "hook.emit" && r.is_ok() && params["event"] == "SessionEnd";
        if (matches!(method, "session.stop" | "session.archive") && r.is_ok()) || stopped_by_hook {
            let r = params[if stopped_by_hook { "instance" } else { "ref" }]
                .as_str()
                .unwrap_or("");
            recheck::note_head_of(self, r);
        }
        // Archived: write down what it did (once, in the background).
        if method == "session.archive" && r.is_ok() && self.config().archive.summary {
            if let Ok(s) = self.db().resolve_ref(params["ref"].as_str().unwrap_or("")) {
                // Once; again only after more work (summary.rs checks).
                summary::enqueue(self, &s.id, false);
            }
        }
        if method == "session.unarchive" && r.is_ok() {
            if let Some(id) = params["ref"].as_str() {
                warm::enqueue_ref(self, id);
            }
        }
        // (A hook that changed nothing, e.g. one per tool call, isn't a change:
        // no list refetch.)
        let unchanged = method == "hook.emit" && r.as_ref().is_ok_and(|v| v["unchanged"] == true);
        if mutating && r.is_ok() && !unchanged {
            codex_daemon::sync_gate(&self.db());
            self.changed();
            if method == "session.new" {
                self.bind_nav_keys();
            }
            // A new or respawned tmux session starts on rlord's defaults.
            let created = match (method, &r) {
                ("session.new", Ok(v)) => v["id"].as_str().map(str::to_string),
                ("session.restart", _) => params["ref"].as_str().map(str::to_string),
                _ => None,
            };
            if let Some(id) = created {
                profile::sync_ref(self, &id);
            }
        }
        r.map_err(MethodError::Internal)
    }
}

/// A failed method's answer: its message with every cause (`{:#}`, so a
/// `with_context` doesn't hide why), and a typed error's `data`.
fn error_response(id: u64, e: &anyhow::Error) -> Response {
    let data = rpc::Coded::of(e).map(|c| c.data.clone());
    // The web plugin's own errors carry their code (`rlord_core::plugin`).
    let code = if e.downcast_ref::<web::Incompatible>().is_some() {
        rlord_core::plugin::RPC_ERR_INCOMPATIBLE
    } else if e.downcast_ref::<web::NotAllowed>().is_some() {
        rlord_core::plugin::RPC_ERR_NOT_ALLOWED
    } else if e.downcast_ref::<web::BadRequest>().is_some() {
        rlord_core::plugin::RPC_ERR_BAD_REQUEST
    } else {
        rpc::ERR_INTERNAL
    };
    Response::err_with(id, code, format!("{e:#}"), data)
}

impl Daemon {
    /// Whether `method` starts (or restarts) a Codex session that runs on
    /// Codex's shared background server. Asked before any lock is taken.
    fn starts_on_codex_daemon(&self, method: &str, params: &Value) -> bool {
        match method {
            "session.new" => methods::new_params_on_codex_daemon(&self.config(), params),
            "session.restart" | "ui.goto" => params["ref"]
                .as_str()
                .and_then(|r| self.db().resolve_ref(r).ok())
                // (`ui.goto` restarts one that is stopped or whose tmux
                // session is gone, as `ui::goto` does.)
                .is_some_and(|s| {
                    s.codex_daemon
                        && (method != "ui.goto"
                            || s.status == rlord_core::types::Status::Stopped
                            || !s
                                .tmux_session
                                .as_deref()
                                .is_some_and(rlord_core::tmux::has_session))
                }),
            _ => false,
        }
    }

    /// Methods that manage their own locking: the overlord, UI control, and
    /// the MCP bridge (which re-enters `call`). None = not one of these.
    fn call_ui(&self, method: &str, params: &Value) -> Option<Result<Value>> {
        let r = match method {
            "overlord.ensure" => {
                let _session = self.lock_overlord();
                let r = overlord::ensure(&self.db(), &self.config(), params);
                // (ensure syncs its tmux keys itself.)
                if r.is_ok() {
                    self.changed();
                    self.bind_nav_keys();
                }
                r
            }
            // The overlord's session (null: not set up), with when its
            // conversation started and how many came before.
            "overlord.get" => {
                let r = {
                    // One guard for both reads (std's Mutex isn't reentrant).
                    let db = self.db();
                    overlord::session(&db).and_then(|o| {
                        let Some(o) = o else {
                            return Ok((Value::Null, Default::default()));
                        };
                        let mut v = serde_json::to_value(&o)?;
                        v["conversations"] = recall::summary(&db, &o);
                        // What it runs on now (config may since have changed).
                        v["effort"] = json!(overlord::launched_effort(&db, &o));
                        Ok((v, overlord::roster_rows(&db)?))
                    })
                };
                // (The DB guard is gone: `roster` runs tmux and the
                // install checks, `annotate` takes the guard.)
                r.map(|(mut v, rows)| {
                    if v.is_null() {
                        return v;
                    }
                    // The other agents' overlords, for the switchers.
                    v["overlords"] = self.roster(rows);
                    // Which screen holds its pane.
                    v["control"] = self.control.entry(v["id"].as_str().unwrap_or(""));
                    // Stopped on a usage limit: the row and the overlay say
                    // so (the user may switch to another agent's).
                    let mut rows = [v];
                    annotate_status(self, &mut rows, false);
                    let [mut v] = rows;
                    // Out of usage: offer the other agents' overlords (the
                    // list asks; the user decides).
                    if !v["limit"].is_null() {
                        let declined = self
                            .db()
                            .kv_get(overlord::LIMIT_OFFER_ANSWERED)
                            .ok()
                            .flatten()
                            .and_then(|s| s.parse().ok());
                        let o = overlord::limit_offer(
                            &v["overlords"],
                            &v["limit"],
                            &limits::limited(self),
                            declined,
                        );
                        v["limit"]["switch_to"] = o["switch_to"].clone();
                        v["limit"]["offer"] = o["offer"].clone();
                    }
                    v
                })
            }
            // "Not now" to switching away from an overlord out of usage:
            // not asked again for this limit (`resets_at`, ms).
            "overlord.answer_limit_offer" => {
                let Some(at) = params["resets_at"].as_i64() else {
                    return Some(Err(anyhow::anyhow!(
                        "resets_at (ms, an integer) is required"
                    )));
                };
                let r = self
                    .db()
                    .kv_set(overlord::LIMIT_OFFER_ANSWERED, &at.to_string())
                    .map(|_| json!({"declined": true}));
                if r.is_ok() {
                    self.changed();
                }
                r
            }
            // Make another agent's overlord the active one (starting or
            // creating it). Not while something is being pasted into the
            // active one: the paste goes to whichever is active under
            // this lock.
            "overlord.switch" => {
                let _send = self.overlord_send.lock().expect("overlord send lock");
                let target = params["agent"]
                    .as_str()
                    .and_then(rlord_core::agents::Agent::parse)
                    .and_then(|a| overlord::for_agent(&self.db(), a).ok().flatten());
                let _session = target.as_ref().map(|t| self.sessions.lock(&t.id));
                let r = overlord::switch(
                    &self.db(),
                    &self.config(),
                    params["agent"].as_str().unwrap_or(""),
                );
                if r.is_ok() {
                    self.changed();
                    self.bind_nav_keys();
                }
                r
            }
            "overlord.conversations" => recall::conversations_rpc(self),
            "overlord.conversation" => recall::conversation(self, params),
            "overlord.recall" => recall::recall(self, params),
            "overlord.continue" => {
                let r = recall::continue_conversation(self, params);
                if r.is_ok() {
                    self.changed();
                }
                r
            }
            "overlord.status" => {
                // The db guard must drop before offer() locks it again.
                let (st, rows) = {
                    let db = self.db();
                    (
                        overlord::status(&db, &self.config()),
                        overlord::roster_rows(&db),
                    )
                };
                // (Without the guard: `roster` runs tmux and the install
                // checks.)
                st.and_then(|mut v| {
                    v["overlords"] = self.roster(rows?);
                    v["remote"] = remote::offer(self);
                    Ok(v)
                })
            }
            // Don't offer Remote Control for the overlord again.
            "remote.decline_offer" => self
                .db()
                .kv_set("remote_offer_declined", "1")
                .map(|_| json!({"declined": true})),
            // Don't offer the overlord's default model again (the user said no).
            "overlord.decline_default" => {
                let m = params["model"].as_str().unwrap_or("");
                self.db()
                    .kv_set(overlord::DEFAULT_DECLINED, m)
                    .map(|_| json!({"declined": m}))
            }
            "agents.list" => methods::agents_list(),
            "session.subagents" => warm::session_subagents(self, params),
            "history.search" => search::search(self, params),
            "history.read" => search::read(self, params),
            "session.summarize" => search::summarize(self, params),
            "remote.availability" => remote::availability(self, params),
            "remote.status" => remote::status(self, params),
            "remote.set" => remote::set(self, params),
            "overlord.style" => {
                overlord::style(&self.db(), &self.config());
                Ok(json!({"styled": true}))
            }
            // (Fetches and moves a tree: per-repo lock, no DB lock held;
            // locks.rs.)
            "repo.latest" => repo_latest::latest_rpc(self, params.clone()),
            "repo.latest_list" => repo_latest::list_rpc(self),
            "repo.latest_prune" => repo_latest::prune_rpc(self, params.clone()),
            "session.import_scan" => import::scan(self, params),
            // (Its own locking: OpenCode's fork call, the hooks check and
            // `git worktree add` run without the DB lock.)
            "session.fork" => {
                let r = fork::fork(self, params);
                if let Ok(v) = &r {
                    self.changed();
                    self.bind_nav_keys();
                    if let Some(id) = v["id"].as_str() {
                        // A new tmux session starts on rlord's defaults.
                        profile::sync_ref(self, id);
                        // Its copied history: loaded in the background, as
                        // for an import.
                        warm::enqueue_ref(self, id);
                    }
                }
                r
            }
            "session.import" => {
                let r = import::import(self, params);
                if let Ok(v) = &r {
                    self.changed();
                    // Imported with history: load it in the background.
                    if let Some(id) = v["id"].as_str() {
                        warm::enqueue_ref(self, id);
                    }
                }
                r
            }
            "overlord.ask" => ask::ask(self, params),
            "session.send" => send::send(self, params),
            "session.compact" => compact::compact(self, params),
            "session.stash_dismiss" => stash::dismiss(self, params),
            "limits.resume" => limits::resume(self, params),
            "limits.auto_resume" => limits::set_auto_resume(self, params),
            "overlord.triage" => triage::triage(self, params),
            "overlord.new_session" => ask::new_session(self, params),
            "overlord.set_model" => {
                let _session = self.lock_overlord();
                let r = overlord::set_model(&self.db(), &self.config(), params);
                if r.is_ok() {
                    self.changed();
                }
                r
            }
            "ui.state" => ui::state(self),
            "ui.goto" => ui::goto(self, params),
            "ui.overlord" => ui::overlord(self, params),
            "admin.reset" => ui::reset(self, params),
            "tmux.profile" => profile::profile(self, params),
            "tmux.profile_mode" => profile::profile_mode(self, params),
            "tmux.reload" => profile::reload(self).and_then(refuse_blocked),
            "ui.overlay.close_on" => ui::close_overlay_on(self, params),
            "ui.overlay.report" => {
                // The overlay closed itself (Option-O inside it, or exit).
                if params.get("open").and_then(Value::as_bool) == Some(false) {
                    let token = params.get("token").and_then(Value::as_u64);
                    let mut o = self.overlay.lock().expect("ui mutex");
                    if o.as_ref().map(|(_, t)| Some(*t)) == Some(token) {
                        *o = None;
                    }
                }
                // The terminal shows the overlord, or stopped showing it.
                control::tick(self);
                Ok(json!({"ok": true}))
            }
            "ui.show_list" => ui::show_list(self),
            "ui.keys" => ui::keys_open(self, params),
            "setup.status" => setup::status(self),
            "setup.suggest" => setup::suggest(self, params),
            "setup.apply" => setup::apply(self, params),
            "setup.set_code_folder" => setup::set_code_folder(self, params),
            "setup.import_offer" => import_offer::offer(self),
            "setup.import_answer" => import_offer::answer(self, params),
            "overlord.setup_request" => ask::setup_request(self, params),
            // The error dialog's "ask the overlord" (`tui/src/notice.rs`).
            "overlord.report_error" => ask::report_error(self, params),
            // (Cheap, and not `ui.`: the overlay asks twice a second, and
            // a `ui.` call wakes the attention watcher.)
            "overlord.outbox" => Ok(self.outbox.view()),
            "keys.list" => ui::keys_list(self),
            "keys.option_char" => self.option_char_seen(params),
            // `allow_blocked`: a caller reloading for something else (the
            // overlord setup dialog) gets the back-key problem reported
            // in `back_blocked`, not as an error.
            "config.reload" if params["allow_blocked"] == true => self.reload_config(),
            "config.reload" => self.reload_config().and_then(refuse_blocked),
            "ui.view.set" => ui::set_view(self, params),
            "ui.view.default" => ui::default_view(self),
            "ui.usage" => ui::usage(self, params),
            // The list's dividers (`[list.dividers]`): the TUI's dialog and
            // the overlord's `set_list_dividers`.
            "list.dividers" => ui::dividers(self, params),
            "update.status" => update_check::status(self),
            // `rlord update --check`: a check now, in the daemon's environment.
            "update.check" => update_check::check_now(self),
            // The list's selected session: set with `id`, read without.
            "ui.selected" => match params.get("id").and_then(Value::as_str) {
                Some(id) => self
                    .db()
                    .kv_set("ui_selected", id)
                    .map(|_| json!({"id": id})),
                None => self.db().kv_get("ui_selected").map(|v| json!({"id": v})),
            },
            "ui.view.report" => {
                *self.ui_view.lock().expect("ui mutex") =
                    params.get("view").cloned().unwrap_or(Value::Null);
                Ok(json!({"ok": true}))
            }
            "ui.pending" => {
                let p = self.pending_ui.lock().expect("ui mutex").take();
                Ok(
                    p.filter(|(at, _)| at.elapsed() < std::time::Duration::from_secs(30))
                        .map(|(_, cmd)| cmd)
                        .unwrap_or(Value::Null),
                )
            }
            // A worker session's rlord tools (`rlord mcp --session`,
            // `rlord context`): by token only, a dispatch of their own
            // (`session_tools::call`: the worker list, `self`, refusals,
            // limits, attribution).
            "sctx.tools" => {
                session_tools::resolve(&self.db(), params["token"].as_str().unwrap_or(""))
                    .map(|_| mcp::worker_tools())
            }
            "sctx.call" => session_tools::call(
                self,
                params["token"].as_str().unwrap_or(""),
                params["name"].as_str().unwrap_or(""),
                &params.get("arguments").cloned().unwrap_or(json!({})),
            ),
            // Without `overlord: true` (`rlord mcp --overlord`) the server
            // is read-only: only `mcp::READ_ONLY_TOOLS`, listed and callable.
            // The web plugin (web.rs). Never reachable from MCP or from a
            // browser's `web.call`.
            "web.hello" => web::hello(self, params),
            "web.call" => web::call(self, params),
            "web.pane_open" => web::pane_open(self, params),
            "web.pane_size" => control::size(self, params),
            "web.pane_closed" => control::closed(self, params),
            "web.pane_history" => control::history(self, params),
            "web.pages" => web::pages(self, params),
            "web.ui_delivered" => web::ui_delivered(self, params),
            "web.status" => web::status(self),
            "web.start" => web::start(self),
            "web.stop" => web::stop(self),
            "web.rotate" => web::rotate(self),
            // The plugin's relay side (relay.rs).
            "web.remote_reply" => relay::remote_reply(self, params),
            "web.remote_state" => relay::remote_state(self, params),
            // Control of a pane (control.rs): the terminal's take key, and
            // the overlay's look-up.
            "control.take" => {
                control::take(self, control::who(self, control::Surface::Terminal), params)
            }
            "control.get" => control::get(self, params),
            "mcp.tools" => Ok(mcp::tools_for(params["overlord"] == true)),
            "mcp.call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                let overlord = params["overlord"] == true;
                tracing::info!(tool = name, overlord, caller = ?params.get("caller"), "mcp tool call");
                if overlord || mcp::READ_ONLY_TOOLS.contains(&name) {
                    mcp::call(self, name, &args)
                } else {
                    Err(anyhow::anyhow!(
                        "{name}: not available on the read-only rlord MCP server \
                         (only the overlord's `rlord mcp --overlord` serves it)"
                    ))
                }
            }
            _ => return None,
        };
        Some(r)
    }
}

/// A change (`Daemon::changed`), and one only of the relay status
/// (`Daemon::changed_relay`), on the push stream.
const CHANGED: &str = r#"{"notify":"changed"}"#;
const CHANGED_RELAY: &str = r#"{"notify":"changed","relay":true}"#;

/// A broadcast line as `web.subscribe` passes it on: a UI command for a
/// web page (`{"notify":"ui","page","cmd"}`) or for a paired device
/// (`{"notify":"ui","device","n"?,"cmd"}`), or a relay command or the
/// control map for the plugin (`{"notify":"remote","id","req"}`,
/// `{"notify":"control","sessions"}`, as is).
fn web_line(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v["notify"] == "remote" || v["notify"] == "control" {
        return Some(line.to_string());
    }
    if v["notify"] != "ui" {
        return None;
    }
    match v["to"].as_str() {
        Some("web") => {
            Some(json!({"notify": "ui", "page": v["page"], "cmd": v["cmd"]}).to_string())
        }
        Some("device") => {
            let mut l = json!({"notify": "ui", "device": v["device"], "cmd": v["cmd"]});
            if let Some(n) = v["n"].as_u64() {
                l["n"] = json!(n);
            }
            Some(l.to_string())
        }
        _ => None,
    }
}

/// The control map (`control.rs`), which only the plugin's stream carries.
fn is_control_line(line: &str) -> bool {
    line.starts_with(r#"{"notify":"control""#)
}

/// A relay command (`relay.rs`), which only the plugin's stream carries.
fn is_remote_line(line: &str) -> bool {
    line.contains(r#""notify":"remote""#)
        && serde_json::from_str::<Value>(line).is_ok_and(|v| v["notify"] == "remote")
}

/// What a subscription's push stream carries (`Daemon::push_loop`).
#[derive(Clone, Copy)]
enum Push {
    /// `events.subscribe`: every notify line; a TUI is counted.
    Events { tui: bool },
    /// `web.subscribe`: coalesced `changed` with the `rev`, and the UI
    /// commands addressed to web pages.
    Web,
}

/// Drop `agents::PANE_ENV` from this process's environment (the daemon,
/// at start, before any thread): what it starts inherits none of it.
pub fn scrub_own_env() {
    for k in rlord_core::agents::PANE_ENV {
        std::env::remove_var(k);
    }
}

enum MethodError {
    NotFound,
    Internal(anyhow::Error),
}

/// List OpenCode's models (`install::list_models`) on a thread of its
/// own, one at a time: a request never waits on it.
fn refresh_models() {
    static LISTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if LISTING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let _ = std::panic::catch_unwind(rlord_core::agents::install::list_models);
        LISTING.store(false, Ordering::SeqCst);
    });
}

/// Canonical path of the binary this process was started from (pinned when
/// first asked). Clients only restart a daemon running their own binary, so
/// two installs (say a worktree's debug build and ~/.local/bin/rlord) don't
/// take turns restarting the shared daemon.
pub fn exe_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    })
    .clone()
}

/// Identity of the binary this process was started from (its mtime when
/// first asked): a daemon whose build differs from the CLI's is stale.
pub fn build_id() -> u64 {
    static ID: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *ID.get_or_init(|| {
        std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .and_then(std::fs::metadata)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0)
    })
}

/// Blocking one-shot client used by the CLI: connect, send one request, read one response.
pub fn client_call(socket_path: &Path, method: &str, params: Value) -> Result<Value> {
    client_call_within(socket_path, method, params, None)
}

/// `client_call`, giving up on a send or an answer after `timeout` (None:
/// waits as long as it takes).
pub fn client_call_within(
    socket_path: &Path,
    method: &str,
    params: Value,
    timeout: Option<std::time::Duration>,
) -> Result<Value> {
    use std::io::{BufRead, BufReader as StdBufReader, Write};
    // A test never reaches the user's daemon (`paths::data_dir` already
    // points a test binary elsewhere; this is the second lock).
    if rlord_core::tmux::in_test_binary() && rlord_core::paths::is_real_path(socket_path) {
        anyhow::bail!(
            "a test tried the user's rlord daemon ({}): refused",
            socket_path.display()
        );
    }
    let mut stream = std::os::unix::net::UnixStream::connect(socket_path).with_context(|| {
        format!(
            "connecting to daemon at {} (is `rlord daemon` running?)",
            socket_path.display()
        )
    })?;
    stream.set_write_timeout(timeout)?;
    stream.set_read_timeout(timeout)?;
    let req = json!({"id": 1, "method": method, "params": params});
    let mut buf = serde_json::to_vec(&req)?;
    buf.push(b'\n');
    stream.write_all(&buf)?;
    let mut line = String::new();
    StdBufReader::new(&mut stream).read_line(&mut line)?;
    let resp: Value = serde_json::from_str(&line).context("parsing daemon response")?;
    if let Some(err) = resp.get("error") {
        let message = format!(
            "daemon error: {}",
            err.get("message").and_then(Value::as_str).unwrap_or("?")
        );
        // (A typed error: handed back as one, for a client that acts on
        // its code; its message as before.)
        if let Some(data) = err.get("data").filter(|d| d.is_object()) {
            return Err(rpc::Coded::new(message, data.clone()).into());
        }
        anyhow::bail!(message);
    }
    Ok(resp.get("result").cloned().unwrap_or(Value::Null))
}

// ---- hooks: the client side (`rlord hook emit`) ----

/// The fields of a hook payload rlord uses. Everything else (a tool's
/// whole input and output, prompts) stays out of the daemon and the spool.
/// Of a prompt, only what identifies its text goes (`prompt_hash`,
/// `prompt_pasted`: how the daemon knows a prompt rlord typed itself,
/// `own.rs`).
const HOOK_FIELDS: &[&str] = &[
    "hook_event_name",
    "session_id",
    "transcript_path",
    "cwd",
    "source",
    "reason",
    "notification_type",
    "message",
    "tool_name",
    "tool_use_id",
    "agent_id",
    "agent_type",
    "agent_transcript_path",
    "last_assistant_message",
];

/// What rlord needs of a hook's stdin: the fields above, long ones cut.
/// Stdin that isn't whole JSON (cut off at the read limit by a huge tool
/// input) still yields the event's name, marked `truncated`.
pub fn slim_hook_payload(raw: &str) -> Value {
    let mut out = serde_json::Map::new();
    match serde_json::from_str::<Value>(raw) {
        Ok(v) => {
            for k in HOOK_FIELDS {
                if let Some(x) = v.get(*k).filter(|x| !x.is_null()) {
                    out.insert((*k).to_string(), x.clone());
                }
            }
            if let Some(prompt) = v.get("prompt").and_then(Value::as_str) {
                // Claude's prompt for a background task that finished.
                if prompt.trim_start().starts_with("<task-notification>") {
                    out.insert("prompt_wake".to_string(), json!(true));
                }
                let mark = rlord_core::types::PromptMark::of(prompt);
                out.insert("prompt_hash".to_string(), json!(mark.hash));
                if mark.pasted {
                    out.insert("prompt_pasted".to_string(), json!(true));
                }
            }
        }
        Err(_) => {
            // Cut off: only the event's name is taken (its first
            // `"hook_event_name":` followed by a JSON string; inside a
            // string value the quotes are escaped, so this is the key).
            // Nothing else: a later key of the same name may be nested in
            // a tool's input, and who the event is about is then unknown
            // (`truncated`), which the daemon treats as such.
            let key = "\"hook_event_name\":";
            if let Some(at) = raw.find(key) {
                let rest = raw[at + key.len()..].trim_start();
                let name = serde_json::Deserializer::from_str(rest)
                    .into_iter::<String>()
                    .next()
                    .and_then(|r| r.ok());
                if let Some(name) = name {
                    out.insert("hook_event_name".to_string(), json!(name));
                    out.insert("truncated".to_string(), json!(true));
                }
            }
        }
    }
    for (k, max) in [("message", 300), ("last_assistant_message", 4000)] {
        if let Some(Value::String(text)) = out.get_mut(k) {
            if text.chars().count() > max {
                *text = text.chars().take(max).collect();
            }
        }
    }
    Value::Object(out)
}

/// What became of a hook event sent to the daemon.
#[derive(Debug, PartialEq, Eq)]
pub enum HookSent {
    Delivered,
    /// The daemon isn't there, or went away before answering (a restart):
    /// keep the event for when it is back.
    Unreachable,
    /// It has the whole event and hasn't answered in time: it will handle
    /// it; keeping a copy too would deliver it twice.
    Slow,
}

/// What the daemon answered a hook with, for the agent: the hook's output
/// (e.g. the session's background at SessionStart), and the id to
/// acknowledge it with once printed (`send_hook_ack`).
#[derive(Debug, Clone, PartialEq)]
pub struct HookReply {
    pub output: Value,
    pub ack: Option<String>,
}

/// Send one hook event, never waiting long: a hook runs inside the agent's
/// tool call, and a stalled daemon must not hold that up. A second to
/// connect, a second to send, two for the answer.
///
/// Only a timeout while waiting for the answer is `Slow`. Anything else
/// short of an answer (no socket, refused, not connected in time, a send
/// that didn't complete, the connection closed or reset) is `Unreachable`:
/// the daemon did not take a whole event and answer, so it is kept.
///
/// Also what the daemon answered the hook with, for the agent, if
/// anything. Only a `Delivered` event has one.
pub fn send_hook_event_for_reply(
    socket_path: &Path,
    params: &Value,
) -> (HookSent, Option<HookReply>) {
    use std::io::{BufRead, BufReader as StdBufReader, ErrorKind, Write};
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;
    // Who decided what happens to the event: the sender (connected in
    // time, it goes ahead) or the caller (gave up on connecting: the sender
    // must not deliver it later, the caller keeps it). Exactly one wins.
    const CONNECTING: u8 = 0;
    const SENDING: u8 = 1;
    const GAVE_UP: u8 = 2;
    let state = Arc::new(AtomicU8::new(CONNECTING));
    let (tx, rx) = mpsc::channel::<(HookSent, Option<HookReply>)>();
    let path = socket_path.to_path_buf();
    let req = json!({"id": 1, "method": "hook.emit", "params": params});
    let sender_state = Arc::clone(&state);
    // On its own thread: connecting to a socket nobody accepts on can block.
    std::thread::spawn(move || {
        let state = sender_state;
        let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&path) else {
            let _ = tx.send((HookSent::Unreachable, None));
            return;
        };
        if state
            .compare_exchange(CONNECTING, SENDING, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return; // the caller gave up and kept the event
        }
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = serde_json::to_vec(&req).unwrap_or_default();
        buf.push(b'\n');
        // (A send that didn't complete left the daemon half a line: it
        // can't act on that.)
        if stream.write_all(&buf).is_err() {
            let _ = tx.send((HookSent::Unreachable, None));
            return;
        }
        let mut line = String::new();
        let _ = tx.send(match StdBufReader::new(&mut stream).read_line(&mut line) {
            Ok(n) if n > 0 => {
                let result = serde_json::from_str::<Value>(&line)
                    .ok()
                    .map(|v| v["result"].clone())
                    .unwrap_or(Value::Null);
                let reply = result
                    .get("reply")
                    .filter(|r| !r.is_null())
                    .map(|r| HookReply {
                        output: r.clone(),
                        ack: result["reply_ack"].as_str().map(str::to_string),
                    });
                (HookSent::Delivered, reply)
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                (HookSent::Slow, None)
            }
            // Closed or reset before an answer: the daemon went away.
            _ => (HookSent::Unreachable, None),
        });
    });
    // Connected within a second, or the event is kept (and the sender,
    // should it connect later, drops it).
    let connect = Duration::from_secs(1);
    let start = std::time::Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(sent) => return sent,
            Err(mpsc::RecvTimeoutError::Disconnected) => return (HookSent::Unreachable, None),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if state.load(Ordering::SeqCst) == SENDING {
            break;
        }
        if start.elapsed() >= connect
            && state
                .compare_exchange(CONNECTING, GAVE_UP, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            return (HookSent::Unreachable, None);
        }
    }
    // Sending: the sender's own timeouts (1s + 2s) end it; a little more
    // than that is waited, so its verdict is the one acted on.
    rx.recv_timeout(Duration::from_millis(3500))
        .unwrap_or((HookSent::Slow, None))
}

/// Tell the daemon a hook's answer was printed for the agent (`ack` from
/// its `HookReply`), so what it carried counts as handed over. Best
/// effort, a second at most each way: if it never arrives, the next
/// prompt gets the same again.
pub fn send_hook_ack(socket_path: &Path, ack: &str) -> bool {
    client_call_within(
        socket_path,
        "hook.ack",
        json!({"ack": ack}),
        Some(std::time::Duration::from_secs(1)),
    )
    .is_ok()
}

// ---- hook spool: hook evidence must never be lost to a down daemon ----

fn spool_path() -> PathBuf {
    paths::data_dir().join("spool/hooks.jsonl")
}

/// Append a hook.emit params object to the spool (used by `rlord hook emit`
/// when the daemon is unreachable).
pub fn spool_hook_event(params: &Value) -> Result<()> {
    let path = spool_path();
    if let Some(dir) = path.parent() {
        rlord_core::private::dir_under(&paths::data_dir(), dir)?;
    }
    use std::io::Write;
    let mut f = rlord_core::private::append(&path)?;
    writeln!(f, "{params}")?;
    Ok(())
}

/// Run one step of the daemon's start and log how long it took: at debug
/// level, or info when it took over a second (`RUST_LOG=rlord_daemon=debug`
/// shows them all).
pub fn timed<T>(step: &str, f: impl FnOnce() -> T) -> T {
    let t = std::time::Instant::now();
    let r = f();
    let ms = t.elapsed().as_millis() as u64;
    if ms > 1000 {
        tracing::info!(step, ms, "start step slow");
    } else {
        tracing::debug!(step, ms, "start step");
    }
    r
}

/// The spool's events, kept on disk until they are applied: the spool is
/// moved aside to `hooks.replaying.jsonl` (new hook events start a fresh
/// spool meanwhile), and `spool_done` removes that once every event is
/// applied. A daemon killed while replaying leaves it, and the next start
/// replays it first (at least once, never lost).
fn drain_spool() -> Result<Vec<Value>> {
    let path = spool_path();
    let replaying = replaying_path();
    if path.exists() {
        // Never fatal: a spool rlord can't move or read is logged and left,
        // so the daemon still starts (it is only replayed hook events).
        let moved = if replaying.exists() {
            // (A replay cut short: this spool's events go after it.)
            use std::io::Write;
            std::fs::read(&path).and_then(|more| {
                let mut f = rlord_core::private::append(&replaying)?;
                f.write_all(&more)?;
                f.sync_all()?;
                std::fs::remove_file(&path)
            })
        } else {
            std::fs::rename(&path, &replaying)
        };
        if let Err(e) = moved {
            tracing::warn!(error = %e, spool = %path.display(), "couldn't move the hook spool for replay; left as is");
        }
    }
    let Ok(raw) = std::fs::read(&replaying) else {
        return Ok(vec![]);
    };
    // (A torn write may hold bytes that aren't UTF-8: those lines are skipped.)
    let content = String::from_utf8_lossy(&raw);
    let events: Vec<Value> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if !events.is_empty() {
        tracing::info!(count = events.len(), "draining spooled hook events");
    }
    Ok(events)
}

/// The spooled events being replayed (`drain_spool`).
fn replaying_path() -> PathBuf {
    spool_path().with_file_name("hooks.replaying.jsonl")
}

/// Every spooled event is applied: the replayed spool goes.
fn spool_done() {
    let _ = std::fs::remove_file(replaying_path());
}

/// A status that isn't stored but laid over rows after the query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Limited,
    Background,
    /// A failed start (stored `stopped`, with `start_error`).
    Error,
}

impl Overlay {
    fn of(s: &str) -> Option<Overlay> {
        match s {
            "limited" => Some(Overlay::Limited),
            "background" => Some(Overlay::Background),
            "error" => Some(Overlay::Error),
            _ => None,
        }
    }
}

/// What every place that shows sessions lays over their rows: Remote
/// Control (`remote`, where it applies), background work, usage limits,
/// then `shown_status` from those. Not under the DB lock (the annotations
/// take it).
pub(crate) fn annotate_status(d: &Daemon, rows: &mut [Value], remote: bool) {
    if remote {
        remote::annotate(d, rows);
    }
    send::annotate(d, rows);
    stash::annotate(d, rows);
    compact::annotate(d, rows);
    moves::annotate_folders(rows);
    annotate_shown(d, rows);
}

/// Only what `shown_status` reads (background work, a usage limit, a
/// failed start), then `shown_status` itself: for the agent bars
/// (`bar.rs`), which need nothing else.
pub(crate) fn annotate_shown(d: &Daemon, rows: &mut [Value]) {
    background::annotate(d, rows);
    limits::annotate(d, rows);
    annotate_start_errors(d, rows);
    set_shown_status(rows);
}

/// `start_error` (`{at, exit, text}`) on the stopped rows whose last start
/// failed (`discover::stop_from_pane`): shown as `error`. One kv read.
fn annotate_start_errors(d: &Daemon, rows: &mut [Value]) {
    let prefix = rlord_core::db::start_failed_key("");
    let failed: std::collections::HashMap<String, Value> = match d.db().kv_prefix(&prefix) {
        Ok(kv) => kv
            .into_iter()
            .filter_map(|(k, v)| {
                let id = k.strip_prefix(&prefix)?.to_string();
                Some((id, serde_json::from_str(&v).ok()?))
            })
            .collect(),
        Err(e) => {
            tracing::debug!(error = %e, "reading failed starts");
            return;
        }
    };
    for r in rows {
        let e = r["id"]
            .as_str()
            .filter(|_| r["status"] == "stopped")
            .and_then(|id| failed.get(id));
        if let Some(e) = e {
            r["start_error"] = e.clone();
        }
    }
}

/// Set each row's `shown_status` once, after the annotations: what the
/// list, `rlord ls`, the overlord and the filters all go by.
fn set_shown_status(rows: &mut [Value]) {
    for r in rows {
        r["shown_status"] = json!(shown_status(r));
    }
}

/// The status a row shows: a failed start first (stored `stopped`), then
/// a usage limit over anything, then background work over your turn,
/// else the stored status. The one place this precedence is decided.
fn shown_status(r: &Value) -> &str {
    if !r["start_error"].is_null() && r["status"] == "stopped" {
        "error"
    } else if !r["limit"].is_null() {
        "limited"
    } else if !r["async_tasks"].is_null() {
        "background"
    } else {
        r["status"].as_str().unwrap_or("")
    }
}

/// Whether a row matches a status filter. The overlays and the status they
/// are drawn over (`idle`: your turn, `background`, `limited`, `error`)
/// match the status the row shows, so `status:turn` leaves out a row shown
/// as background work or limited. The other stored statuses (`stopped`,
/// `working`, …) match the stored status: a limit drawn over a stopped
/// session doesn't change that it is stopped, nor does a failed start.
fn shown_status_matches(r: &Value, taken: &[Overlay], others: &[String]) -> bool {
    let shown = r["shown_status"]
        .as_str()
        .unwrap_or_else(|| shown_status(r));
    let stored = r["status"].as_str().unwrap_or("");
    if Overlay::of(shown).is_some_and(|o| taken.contains(&o)) {
        return true;
    }
    others.iter().any(|o| match o.as_str() {
        "idle" => shown == "idle",
        o => stored == o,
    })
}

/// A `session.list` query's `status` filter, split into the overlay
/// statuses it names (`limited`, `background`) and the stored ones, to be
/// matched after annotating (`shown_status_matches`: overlays and your
/// turn by the shown status, the other stored statuses by the stored one).
/// With an overlay named, the filter is taken out of the DB query (the DB
/// doesn't store them); with stored ones only, it stays there to narrow
/// the rows first. None: no status filter.
fn take_status_filter(params: &mut Value) -> Option<(Vec<Overlay>, Vec<String>)> {
    let st = params.get("status")?.as_array()?;
    let taken: Vec<Overlay> = st.iter().filter_map(|v| Overlay::of(v.as_str()?)).collect();
    // (Any status filter is matched again after annotating: `status:turn`
    // must leave out the rows shown as background or limited.)
    if st.is_empty() {
        return None;
    }
    let others = st
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| Overlay::of(s).is_none())
        .map(str::to_string)
        .collect();
    // Only stored statuses asked for: the DB narrows them first.
    if !taken.is_empty() {
        params["status"] = json!([]);
    }
    Some((taken, others))
}

/// A reload (`config.reload`, `tmux.reload`) after which the back key
/// doesn't work (`back_blocked`): an error for the caller, saying why.
/// The rest of it applied. rlord's earlier back key usually stays bound
/// (`tmux::bind_nav_keys`), but not in every case, so the message doesn't
/// promise it.
fn refuse_blocked(v: Value) -> Result<Value> {
    match v["back_blocked"].as_str() {
        Some(why) => {
            anyhow::bail!("{why}. Fix it before opening an agent session: there may be no key back to the list until then")
        }
        None => Ok(v),
    }
}

/// The gated tmux tests (`RLORD_TMUX_TESTS=1`) share the process-wide
/// `RLORD_TMUX_SOCKET` and kill their scratch server: run them one at a time.
#[cfg(test)]
pub(crate) static TMUX_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    /// A `web.subscribe` stream over a socket pair: the daemon's end runs
    /// `push_loop`, the lines come out of the other.
    fn web_stream(
        d: &Arc<Daemon>,
        rt: &tokio::runtime::Runtime,
    ) -> tokio::io::Lines<BufReader<UnixStream>> {
        rt.block_on(async {
            let (a, b) = UnixStream::pair().unwrap();
            let (r, w) = a.into_split();
            let d = Arc::clone(d);
            tokio::spawn(async move {
                let _ = d.push_loop(BufReader::new(r).lines(), w, Push::Web).await;
            });
            // (Subscribed once the loop runs. `b` stays whole: a closed
            // end is a client gone.)
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            BufReader::new(b).lines()
        })
    }

    /// The web's UI commands go through the folding of changes: a burst of
    /// changes with a command in it delivers the command once, after a
    /// `changed`, and a command for the terminal isn't passed on.
    #[test]
    fn web_commands_survive_the_folding() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        d.web_ui().set_pages(&["p1-aa".to_string()]);
        let mut lines = web_stream(&d, &rt);
        // (Under the channel's 64, so the stream doesn't lag.)
        for round in 0..3 {
            for _ in 0..8 {
                d.changed();
            }
            d.ui_cmd(json!({"cmd": "set_view"}));
            d.ui_cmd_to(
                &ui::Target::Web("p1-aa".into()),
                json!({"cmd": "goto", "n": round}),
            );
            for _ in 0..8 {
                d.changed();
            }
        }
        let last = d.rev();
        let mut got = vec![];
        let mut seen_last = false;
        rt.block_on(async {
            loop {
                let l = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
                    .await
                    .unwrap_or_else(|_| panic!("in time: {got:?}"))
                    .unwrap()
                    .expect("open");
                let v: Value = serde_json::from_str(&l).unwrap();
                seen_last |= v["rev"] == last.as_str();
                got.push(v);
                // (The commands sent last come after the last `changed`.)
                if seen_last && got.iter().filter(|v| v["notify"] == "ui").count() == 3 {
                    break;
                }
            }
        });
        let cmds: Vec<&Value> = got.iter().filter(|v| v["notify"] == "ui").collect();
        assert_eq!(cmds.len(), 3, "{got:?}");
        for (i, c) in cmds.iter().enumerate() {
            assert_eq!(c["cmd"], json!({"cmd": "goto", "n": i}));
            assert_eq!(c["page"], "p1-aa");
            assert!(c.get("to").is_none(), "{c}");
        }
        assert_eq!(got[0]["notify"], "changed");
    }

    /// A stream that lags may have lost a control map: it gets the
    /// current one again, so the plugin's isn't left stale.
    #[test]
    fn a_lagged_web_stream_gets_the_control_map_again() {
        // (One thread: the loop doesn't read until the test waits, so the
        // burst below overruns the channel's 64.)
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let mut lines = web_stream(&d, &rt);
        for _ in 0..200 {
            d.changed();
        }
        let mut got = vec![];
        rt.block_on(async {
            while let Ok(Ok(Some(l))) =
                tokio::time::timeout(std::time::Duration::from_millis(500), lines.next_line()).await
            {
                got.push(serde_json::from_str::<Value>(&l).unwrap());
            }
        });
        assert_eq!(got[0]["notify"], "changed", "{got:?}");
        assert!(
            got.iter()
                .any(|v| v == &json!({"notify": "control", "sessions": {}})),
            "{got:?}"
        );
    }

    /// The user's relay commands are reached only from the socket: never
    /// through `rpc`, which the MCP tools and the web ops call methods by.
    #[test]
    fn relay_commands_are_not_reachable_through_rpc() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        for m in [
            "relay.status",
            "relay.setup",
            "relay.pair",
            "relay.pair_cancel",
            "relay.confirm",
            "relay.reject",
            "relay.devices",
            "relay.revoke",
            "relay.disable",
        ] {
            let e = d.rpc(m, json!({})).unwrap_err().to_string();
            assert!(e.contains("no such method"), "{m}: {e}");
        }
        assert!(relay::user_call(&d, "relay.other", &json!({})).is_none());
        // The dispatcher answers them.
        let r = d.dispatch(Request {
            id: 1,
            method: "relay.status".into(),
            params: json!({}),
        });
        assert_eq!(
            serde_json::to_value(&r).unwrap()["result"]["enabled"],
            false
        );
    }

    /// A relay command reaches the plugin's stream only.
    #[test]
    fn remote_lines_are_the_plugins() {
        let line = json!({"notify": "remote", "id": "r1", "req": {"cmd": "pair"}}).to_string();
        assert!(is_remote_line(&line));
        assert_eq!(web_line(&line), Some(line.clone()));
        assert!(!is_remote_line(r#"{"notify":"changed"}"#));
        assert!(!is_remote_line(
            r#"{"notify":"ui","to":"web","page":"p","cmd":{"cmd":"notice","text":"\"notify\":\"remote\""}}"#
        ));
    }

    /// A device's UI command reaches the plugin's stream with its device
    /// and number (and no `to`); the TUI's never.
    #[test]
    fn device_lines_are_the_plugins() {
        let line = json!({"notify": "ui", "to": "device", "device": "ab12", "n": 4,
                          "cmd": {"cmd": "show_list"}})
        .to_string();
        let got: Value = serde_json::from_str(&web_line(&line).unwrap()).unwrap();
        assert_eq!(
            got,
            json!({"notify": "ui", "device": "ab12", "n": 4, "cmd": {"cmd": "show_list"}})
        );
        let term = json!({"notify": "ui", "to": "terminal", "cmd": {"cmd": "show_list"}});
        assert_eq!(web_line(&term.to_string()), None);
    }

    /// A command for a page that closed before it arrived is handed to the
    /// next page that asks, once; the terminal's slot is separate.
    #[test]
    fn a_lost_web_command_is_parked() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let pending = |d: &Daemon| {
            d.rpc("web.call", json!({"op": "page.pending", "via": "local"}))
                .unwrap()
        };
        d.web_ui().set_pages(&["p1-aa".to_string()]);
        d.ui_cmd_to(
            &ui::Target::Web("p1-aa".into()),
            json!({"cmd": "show_list"}),
        );
        // Its page is still open (it got it): nothing to hand on.
        assert_eq!(pending(&d), Value::Null);
        // The page reloads: the new one gets it, once.
        d.web_ui().set_pages(&["p2-bb".to_string()]);
        assert_eq!(d.rpc("ui.pending", json!({})).unwrap(), Value::Null);
        assert_eq!(pending(&d), json!({"cmd": "show_list"}));
        assert_eq!(pending(&d), Value::Null);
        // A page that said something after it had it: not handed on when
        // it closes.
        d.ui_cmd_to(&ui::Target::Web("p2-bb".into()), json!({"cmd": "goto"}));
        d.rpc(
            "web.call",
            json!({"op": "page.report", "via": "local", "page": "p2-bb", "args": {}}),
        )
        .unwrap();
        d.web_ui().set_pages(&["p3-cc".to_string()]);
        assert_eq!(pending(&d), Value::Null);
        // The terminal's parked command stays the terminal's.
        d.ui_cmd(json!({"cmd": "keys"}));
        assert_eq!(pending(&d), Value::Null);
        assert_eq!(
            d.rpc("ui.pending", json!({})).unwrap(),
            json!({"cmd": "keys"})
        );
    }

    /// This test binary's tmux is a scratch server, never the user's.
    #[test]
    fn tests_never_reach_the_users_tmux() {
        assert!(tmux::in_test_binary());
        let name = tmux::socket_name();
        assert_ne!(name, "rlord");
        // What the tests spawn inherits it.
        assert_eq!(std::env::var("RLORD_TMUX_SOCKET").ok(), Some(name));
    }

    /// A failed start shows as `error` (first in precedence) while it is
    /// stored stopped, and `status:error` finds it; `status:stopped` still
    /// does too.
    #[test]
    fn a_failed_start_shows_as_error() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        {
            let db = d.db();
            for id in ["f", "ok"] {
                db.insert_session(&rlord_core::db::NewSession {
                    id,
                    name: id,
                    agent: "claude",
                    agent_session: None,
                    project_path: "/tmp",
                    tmux_session: None,
                    launch_spec: "{}",
                    created_at: 1,
                    repo_path: None,
                    workspace_path: None,
                    branch: None,
                    role: "",
                })
                .unwrap();
                db.set_status(id, rlord_core::types::Status::Stopped, 2)
                    .unwrap();
            }
            db.kv_set(
                &rlord_core::db::start_failed_key("f"),
                r#"{"at":3,"exit":1,"text":"boom"}"#,
            )
            .unwrap();
        }
        let mut rows = vec![
            json!({"id": "f", "status": "stopped", "limit": {"until": "3pm"}}),
            json!({"id": "ok", "status": "stopped"}),
        ];
        annotate_status(&d, &mut rows, false);
        assert_eq!(rows[0]["shown_status"], "error");
        assert_eq!(rows[0]["start_error"]["text"], "boom");
        assert_eq!(rows[1]["shown_status"], "stopped");
        assert!(rows[1].get("start_error").is_none());
        let mut p = json!({"status": ["error"]});
        let (taken, others) = take_status_filter(&mut p).unwrap();
        assert_eq!(p["status"], json!([]), "not a stored status");
        assert!(shown_status_matches(&rows[0], &taken, &others));
        assert!(!shown_status_matches(&rows[1], &taken, &others));
        let stopped = ["stopped".to_string()];
        assert!(shown_status_matches(&rows[0], &[], &stopped));
        // Started again: no longer shown as an error.
        let mut row = json!({"id": "f", "status": "starting"});
        annotate_status(&d, std::slice::from_mut(&mut row), false);
        assert_eq!(row["shown_status"], "starting");
    }

    #[test]
    fn filters_match_the_status_shown() {
        let idle = json!({"status": "idle"});
        let bg = json!({"status": "idle", "async_tasks": 2});
        let limited_bg = json!({"status": "idle", "async_tasks": 2, "limit": {"until": "3pm"}});
        let turn = (vec![], vec!["idle".to_string()]);
        let bgf = (vec![Overlay::Background], vec![]);
        let lim = (vec![Overlay::Limited], vec![]);
        let m = |r: &Value, f: &(Vec<Overlay>, Vec<String>)| shown_status_matches(r, &f.0, &f.1);
        assert!(m(&idle, &turn));
        // status:turn leaves out the rows shown as background or limited.
        assert!(!m(&bg, &turn));
        assert!(!m(&limited_bg, &turn));
        // status:bg: not when a limit is drawn over it.
        assert!(m(&bg, &bgf));
        assert!(!m(&limited_bg, &bgf));
        assert!(m(&limited_bg, &lim));
        // status:stopped still finds a stopped session a limit is drawn over.
        let limited_stopped = json!({"status": "stopped", "limit": {"until": "3pm"}});
        let stopped = (vec![], vec!["stopped".to_string()]);
        assert!(m(&limited_stopped, &stopped));
        assert!(m(&limited_stopped, &lim));
        assert!(!m(&idle, &stopped));
    }

    #[test]
    fn status_limited_is_taken_out_of_the_db_query() {
        let mut p = json!({"status": ["limited", "waiting_input"]});
        assert_eq!(
            take_status_filter(&mut p),
            Some((vec![Overlay::Limited], vec!["waiting_input".to_string()]))
        );
        assert_eq!(p["status"], json!([]));
        let mut p = json!({"status": ["background", "limited"]});
        assert_eq!(
            take_status_filter(&mut p),
            Some((vec![Overlay::Background, Overlay::Limited], vec![]))
        );
        let mut p = json!({"status": ["idle"]});
        assert_eq!(
            take_status_filter(&mut p),
            Some((vec![], vec!["idle".to_string()]))
        );
        assert_eq!(p["status"], json!(["idle"]));
        let mut p = json!({});
        assert_eq!(take_status_filter(&mut p), None);
        // Nothing limited: the list is empty, not every session.
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        d.db()
            .insert_session(&rlord_core::db::NewSession {
                id: "s1",
                name: "a",
                agent: "claude",
                agent_session: None,
                project_path: "/tmp/p",
                tmux_session: None,
                launch_spec: "{}",
                created_at: 1000,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role: "",
            })
            .unwrap();
        assert_eq!(
            d.rpc("session.list", json!({}))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let rows = d
            .rpc("session.list", json!({"status": ["limited"]}))
            .unwrap();
        assert_eq!(rows, json!([]));
    }

    /// `update_session` checks the background it adds before writing
    /// anything: a refused one leaves the rest of the session as it was.
    #[test]
    fn a_refused_background_changes_nothing_else() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        d.db()
            .insert_session(&rlord_core::db::NewSession {
                id: "s1",
                name: "a",
                agent: "claude",
                agent_session: None,
                project_path: "/tmp/p",
                tmux_session: None,
                launch_spec: "{}",
                created_at: 1000,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role: "",
            })
            .unwrap();
        let long = "x".repeat(context::NOTE_MAX + 1);
        for bad in [
            json!({"session": "a", "name": "renamed", "description": "d", "add_context": long}),
            json!({"session": "a", "name": "renamed", "add_related": ["nope"]}),
        ] {
            assert!(mcp::call(&d, "update_session", &bad).is_err());
            let s = d.db().resolve_ref("s1").unwrap();
            assert_eq!((s.name.as_str(), s.description.as_str()), ("a", ""));
            assert!(d.db().context_rows("s1").unwrap().is_empty());
        }
        // The overlord's own row gets no background.
        d.db()
            .insert_session(&rlord_core::db::NewSession {
                id: "o1",
                name: "overlord",
                agent: "claude",
                agent_session: None,
                project_path: "/tmp/o",
                tmux_session: None,
                launch_spec: "{}",
                created_at: 1000,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role: "overlord",
            })
            .unwrap();
        let e = mcp::call(
            &d,
            "update_session",
            &json!({"session": "o1", "add_context": "x"}),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("the overlord can't be given background"), "{e}");
        assert!(d.db().context_rows("o1").unwrap().is_empty());
    }

    #[test]
    fn the_read_only_mcp_server_refuses_mutating_tools() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let names = |overlord: bool| -> Vec<String> {
            d.rpc("mcp.tools", json!({"overlord": overlord}))
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_string())
                .collect()
        };
        let mut ro = names(false);
        ro.sort();
        let mut want: Vec<String> = mcp::READ_ONLY_TOOLS.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(ro, want);
        assert!(names(true).len() > ro.len());
        // No flag at all means read-only too.
        assert_eq!(
            d.rpc("mcp.tools", json!({}))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            ro.len()
        );
        let call = |name: &str, overlord: Value| {
            d.rpc(
                "mcp.call",
                json!({"name": name, "arguments": {"session": "nope", "name": "x"}, "overlord": overlord}),
            )
        };
        for tool in [
            "update_session",
            "send_to_session",
            "session_action",
            "set_list_view",
        ] {
            let e = format!("{:#}", call(tool, Value::Null).unwrap_err());
            assert!(e.contains("read-only"), "{tool}: {e}");
        }
        // The overlord's call gets past the gate (and fails on the ref).
        let e = format!("{:#}", call("update_session", json!(true)).unwrap_err());
        assert!(!e.contains("read-only"), "{e}");
        // A read tool works read-only.
        assert!(call("list_groups", Value::Null).is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ping_and_list_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let daemon = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let listener = Daemon::bind(&sock).unwrap();
        let server = tokio::spawn(daemon.serve(listener));

        let sock2 = sock.clone();
        let pong =
            tokio::task::spawn_blocking(move || client_call(&sock2, "ping", Value::Null).unwrap())
                .await
                .unwrap();
        assert_eq!(pong["pong"], json!(true));

        let list = tokio::task::spawn_blocking(move || {
            client_call(&sock, "session.list", json!({})).unwrap()
        })
        .await
        .unwrap();
        assert_eq!(list, json!([]));

        server.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_list_carries_usage_and_sorts_by_it() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let daemon = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        // a: 3 prompts, little output; b: 1 prompt, a lot; c: no transcript.
        let transcript = |name: &str, prompts: usize, output: u64| {
            let p = dir.path().join(format!("{name}.jsonl"));
            let mut text = String::new();
            for i in 0..prompts {
                text += &format!(
                    "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"p{i}\"}}}}\n\
                     {{\"type\":\"assistant\",\"message\":{{\"id\":\"{name}{i}\",\
                     \"model\":\"claude-opus-5-5\",\"content\":[],\"usage\":{{\"input_tokens\":1,\
                     \"cache_read_input_tokens\":1000,\"output_tokens\":{output}}}}}}}\n"
                );
            }
            std::fs::write(&p, text).unwrap();
            p
        };
        {
            let db = daemon.db.lock().unwrap();
            for (id, t) in [
                ("01a", Some(transcript("a", 3, 10))),
                ("01b", Some(transcript("b", 1, 50_000))),
                ("01c", None),
            ] {
                db.insert_session(&rlord_core::db::NewSession {
                    id,
                    name: id,
                    agent: "claude",
                    agent_session: Some(id),
                    project_path: "/tmp",
                    tmux_session: None,
                    launch_spec: "{}",
                    created_at: 1,
                    repo_path: None,
                    workspace_path: None,
                    branch: None,
                    role: "",
                })
                .unwrap();
                if let Some(t) = t {
                    db.upsert_transcript_source(id, &t.to_string_lossy())
                        .unwrap();
                }
            }
        }
        let listener = Daemon::bind(&sock).unwrap();
        let server = tokio::spawn(daemon.clone().serve(listener));
        let list = |params: Value| {
            let sock = sock.clone();
            tokio::task::spawn_blocking(move || client_call(&sock, "session.list", params).unwrap())
        };
        let ids = |v: &Value| -> Vec<String> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect()
        };
        // Unread transcripts: the warm-up reads them, not the list (here
        // there's no worker yet: nothing is read at all).
        let v = list(json!({"sort": "usage"})).await.unwrap();
        assert!(
            v.as_array().unwrap().iter().all(|r| r["usage"].is_null()),
            "{v}"
        );
        crate::warm::start(&daemon);
        let mut v = Value::Null;
        for _ in 0..200 {
            v = list(json!({"sort": "usage"})).await.unwrap();
            if v[0]["usage"].is_object() && v[1]["usage"].is_object() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(ids(&v), ["01a", "01b", "01c"], "most turns first: {v}");
        assert_eq!(v[0]["usage"]["turns"], 3);
        assert_eq!(v[0]["usage"]["context_pct"], 1);
        assert!(v[2]["usage"].is_null(), "no transcript: unknown");
        let v = list(json!({"sort": "usage", "usage": "tokens"}))
            .await
            .unwrap();
        assert_eq!(ids(&v), ["01b", "01a", "01c"], "most tokens first: {v}");
        assert_eq!(v[0]["usage"]["tokens"], 50_001);
        let v = list(json!({"sort": "usage", "usage": "tokens", "reverse": true}))
            .await
            .unwrap();
        assert_eq!(ids(&v), ["01a", "01b", "01c"], "unknown stays last: {v}");
        // Each row says which measure the list used: asked for, else the
        // list's saved pick (as `rlord ls` without --usage).
        assert_eq!(v[0]["usage_metric"], "tokens");
        assert_eq!(
            list(json!({"sort": "usage"})).await.unwrap()[0]["usage_metric"],
            "turns"
        );
        daemon.db().kv_set("ui_usage", "tokens").unwrap();
        let v = list(json!({"sort": "usage"})).await.unwrap();
        assert_eq!(v[0]["usage_metric"], "tokens");
        assert_eq!(
            ids(&v),
            ["01b", "01a", "01c"],
            "sorted by the saved pick: {v}"
        );
        server.abort();
    }

    /// Tests that plant made-up saved read positions (to tell a forward
    /// read from a full re-read) and tests that fill the shared in-memory
    /// positions past their cap must not run at once.
    static CURSOR_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn add_session(db: &Db, id: &str, transcript: &std::path::Path) {
        db.insert_session(&rlord_core::db::NewSession {
            id,
            name: id,
            agent: "claude",
            agent_session: Some(id),
            project_path: "/tmp",
            tmux_session: None,
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        db.upsert_transcript_source(id, &transcript.to_string_lossy())
            .unwrap();
    }

    /// A transcript of `prompts` prompts, and a saved read position at its
    /// end that claims `turns` (so a forward read gives `turns`, a full
    /// re-read `prompts`).
    fn planted(
        dir: &std::path::Path,
        name: &str,
        prompts: usize,
        turns: u64,
    ) -> (
        std::path::PathBuf,
        rlord_core::agents::transcript::CursorState,
    ) {
        use std::os::unix::fs::MetadataExt;
        let p = dir.join(format!("{name}.jsonl"));
        let text: String = (0..prompts)
            .map(|i| {
                format!(
                    "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"p{i}\"}}}}\n"
                )
            })
            .collect();
        std::fs::write(&p, text).unwrap();
        let meta = std::fs::metadata(&p).unwrap();
        let c = rlord_core::agents::transcript::CursorState {
            ino: meta.ino(),
            offset: meta.len(),
            turns,
            ..Default::default()
        };
        (p, c)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn session_subagents_never_reads_a_whole_main_transcript() {
        use rlord_core::agents::transcript;
        let _lock = CURSOR_TESTS.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let daemon = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        // a: never read; b: read before, its position saved.
        let (a, _) = planted(dir.path(), "a", 2, 0);
        let (b, saved) = planted(dir.path(), "b", 3, 7);
        {
            let db = daemon.db.lock().unwrap();
            add_session(&db, "01a", &a);
            add_session(&db, "01b", &b);
            db.save_transcript_cursors(&[(b.clone(), saved)]).unwrap();
        }
        let listener = Daemon::bind(&sock).unwrap();
        let server = tokio::spawn(daemon.clone().serve(listener));
        for id in ["01a", "01b"] {
            let sock = sock.clone();
            tokio::task::spawn_blocking(move || {
                client_call(&sock, "session.subagents", json!({"ref": id})).unwrap()
            })
            .await
            .unwrap();
        }
        assert_eq!(transcript::unread_bytes(&a), None, "read on the request");
        // b went forward from its saved position, not from the start.
        assert_eq!(transcript::transcript_stats(&b).unwrap().turns, 7);
        server.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_list_past_the_position_cap_reads_nothing_again() {
        use rlord_core::agents::transcript::STATS_CURSOR_SEED;
        let _lock = CURSOR_TESTS.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let daemon = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let n = STATS_CURSOR_SEED + 50;
        {
            let db = daemon.db.lock().unwrap();
            let mut saved = Vec::new();
            for i in 0..n {
                let (p, c) = planted(dir.path(), &format!("t{i}"), 1, 7);
                add_session(&db, &format!("01s{i:05}"), &p);
                saved.push((p, c));
            }
            db.save_transcript_cursors(&saved).unwrap();
        }
        let listener = Daemon::bind(&sock).unwrap();
        let server = tokio::spawn(daemon.clone().serve(listener));
        let sock2 = sock.clone();
        let v = tokio::task::spawn_blocking(move || {
            client_call(&sock2, "session.list", json!({})).unwrap()
        })
        .await
        .unwrap();
        let rows = v.as_array().unwrap();
        assert_eq!(rows.len(), n);
        // Every row from its saved position (7), none re-read (1) or left
        // unknown (evicted before its turn).
        let off: Vec<&Value> = rows.iter().filter(|r| r["usage"]["turns"] != 7).collect();
        assert!(off.is_empty(), "{} rows off, e.g. {}", off.len(), off[0]);
        server.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn requests_never_read_a_whole_unread_transcript() {
        use rlord_core::agents::transcript::{self, CursorState};
        let _lock = CURSOR_TESTS.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let daemon = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let line = |i: usize| {
            format!(
                "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"p{i}\"}}}}\n"
            )
        };
        let write = |name: &str, prompts: usize| {
            let p = dir.path().join(format!("{name}.jsonl"));
            std::fs::write(&p, (0..prompts).map(line).collect::<String>()).unwrap();
            p
        };
        // a: never read. b: read before (a saved position, no longer in
        // memory) up to its end; its saved totals say 7 turns.
        let (a, b) = (write("a", 2), write("b", 3));
        {
            use std::os::unix::fs::MetadataExt;
            let db = daemon.db.lock().unwrap();
            for (id, t) in [("01a", &a), ("01b", &b)] {
                db.insert_session(&rlord_core::db::NewSession {
                    id,
                    name: id,
                    agent: "claude",
                    agent_session: Some(id),
                    project_path: "/tmp",
                    tmux_session: None,
                    launch_spec: "{}",
                    created_at: 1,
                    repo_path: None,
                    workspace_path: None,
                    branch: None,
                    role: "",
                })
                .unwrap();
                db.upsert_transcript_source(id, &t.to_string_lossy())
                    .unwrap();
            }
            let meta = std::fs::metadata(&b).unwrap();
            let saved = CursorState {
                ino: meta.ino(),
                offset: meta.len(),
                turns: 7,
                ..Default::default()
            };
            db.save_transcript_cursors(&[(b.clone(), saved)]).unwrap();
        }
        let listener = Daemon::bind(&sock).unwrap();
        let server = tokio::spawn(daemon.clone().serve(listener));
        let call = |method: &'static str, params: Value| {
            let sock = sock.clone();
            tokio::task::spawn_blocking(move || client_call(&sock, method, params).unwrap())
        };
        let v = call("session.list", json!({})).await.unwrap();
        let row = |id: &str| {
            v.as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id)
                .unwrap()
                .clone()
        };
        // Never read: not read by the list (no worker here to queue it on).
        assert!(row("01a")["usage"].is_null(), "{v}");
        assert_eq!(transcript::unread_bytes(&a), None, "the list read it");
        // Read before: its saved totals, without reading it again.
        assert_eq!(row("01b")["usage"]["turns"], 7, "{v}");
        // One session's details may read a small unread transcript.
        let one = call("session.get", json!({"ref": "01a"})).await.unwrap();
        assert_eq!(one["usage"]["turns"], 2, "{one}");
        // Its folders, the current one first; not on the list's rows.
        assert_eq!(one["folders"][0]["to"], Value::Null, "{one}");
        assert!(row("01a").get("folders").is_none(), "{v}");
        server.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hook_emit_updates_status_and_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let daemon = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        {
            let db = daemon.db.lock().unwrap();
            db.insert_session(&rlord_core::db::NewSession {
                id: "01test",
                name: "t",
                agent: "claude",
                agent_session: Some("uuid-1"),
                project_path: "/tmp",
                tmux_session: Some("rlord_01test"),
                launch_spec: "{}",
                created_at: 1,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role: "",
            })
            .unwrap();
        }
        let listener = Daemon::bind(&sock).unwrap();
        let server = tokio::spawn(daemon.clone().serve(listener));

        let call = |method: &'static str, params: Value| {
            let sock = sock.clone();
            tokio::task::spawn_blocking(move || client_call(&sock, method, params).unwrap())
        };
        call(
            "hook.emit",
            json!({"instance": "01test", "agent": "claude", "event": "UserPromptSubmit",
                   "payload": {"session_id": "uuid-1", "transcript_path": "/tmp/t.jsonl"}}),
        )
        .await
        .unwrap();
        let s = call("session.get", json!({"ref": "01test"})).await.unwrap();
        assert_eq!(s["status"], "working");
        assert!(s["last_user_msg_at"].is_i64());
        assert_eq!(s["agent_session_trust"], "hook"); // minted id confirmed

        call(
            "hook.emit",
            json!({"instance": "01test", "agent": "claude", "event": "Stop",
                   "payload": {"session_id": "uuid-1"}}),
        )
        .await
        .unwrap();
        let s = call("session.get", json!({"ref": "01test"})).await.unwrap();
        assert_eq!(s["status"], "idle");
        assert!(s["last_agent_msg_at"].is_i64());

        let log = call("session.log", json!({"ref": "01test"})).await.unwrap();
        let kinds: Vec<&str> = log
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["prompt_submitted", "agent_stopped"]);

        // A prompt rlord typed itself (marked right before its paste) is
        // logged as rlord's and is not the user's; the user's next one,
        // moments later with other text, is theirs.
        let user_at = s["last_user_msg_at"].as_i64().unwrap();
        own::mark(
            &daemon.db(),
            "01test",
            "continue",
            own::Source::Resume,
            rlord_core::types::now_ms(),
        )
        .unwrap();
        let prompt = |text: &str| {
            let raw = json!({"hook_event_name": "UserPromptSubmit", "session_id": "uuid-1",
                             "prompt": text})
            .to_string();
            let payload = slim_hook_payload(&raw);
            assert!(payload.get("prompt").is_none(), "only its hash is sent");
            call(
                "hook.emit",
                json!({"instance": "01test", "agent": "claude", "event": "UserPromptSubmit",
                       "payload": payload}),
            )
        };
        prompt("continue\n").await.unwrap();
        let s = call("session.get", json!({"ref": "01test"})).await.unwrap();
        assert_eq!(s["status"], "working");
        assert_eq!(s["last_user_msg_at"], user_at);
        assert!(s["last_rlord_msg_at"].as_i64().unwrap() >= user_at);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        prompt("no, stop").await.unwrap();
        let s = call("session.get", json!({"ref": "01test"})).await.unwrap();
        assert!(s["last_user_msg_at"].as_i64().unwrap() > user_at);
        let log = call("session.log", json!({"ref": "01test"})).await.unwrap();
        let last: Vec<(&str, &str)> = log
            .as_array()
            .unwrap()
            .iter()
            .skip(2)
            .map(|e| {
                (
                    e["kind"].as_str().unwrap(),
                    e["payload"]["source"].as_str().unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(last, [("rlord_prompt", "resume"), ("prompt_submitted", "")]);

        server.abort();
    }

    #[test]
    fn hook_payloads_are_cut_to_what_rlord_uses() {
        let big = "x".repeat(50_000);
        let raw = json!({"hook_event_name": "PostToolUse", "session_id": "s-1",
            "transcript_path": "/t.jsonl", "tool_name": "Bash", "agent_id": "a-1",
            "tool_input": {"command": big}, "tool_response": {"stdout": big},
            "message": "m".repeat(1000)})
        .to_string();
        let v = slim_hook_payload(&raw);
        assert_eq!(v["hook_event_name"], "PostToolUse");
        assert_eq!(v["tool_name"], "Bash");
        assert_eq!(v["agent_id"], "a-1");
        assert!(v.get("tool_input").is_none() && v.get("tool_response").is_none());
        assert_eq!(v["message"].as_str().unwrap().len(), 300);
        assert!(v.to_string().len() < 1000);
        // Cut off mid-way (a tool input past the read limit): the event and
        // the conversation are still known.
        let cut = &raw[..raw.len() / 2];
        assert!(serde_json::from_str::<Value>(cut).is_err());
        // ...only the event is known: who it is about is not taken from
        // text that may be part of a tool's input.
        let v = slim_hook_payload(cut);
        assert_eq!(
            v,
            json!({"hook_event_name": "PostToolUse", "truncated": true})
        );
        let nested = r#"{"hook_event_name": "PostToolUse", "tool_input": {"agent_id": "evil", "session_id": "other", "x": ""#;
        assert_eq!(
            slim_hook_payload(nested),
            json!({"hook_event_name": "PostToolUse", "truncated": true})
        );
        // A key named inside a string value isn't the field.
        let tricky = r#"{"tool_input": {"command": "echo \"hook_event_name\": \"Stop\""}, "hook_event_name": "PreToolUse", "#;
        assert_eq!(slim_hook_payload(tricky)["hook_event_name"], "PreToolUse");
        assert_eq!(slim_hook_payload("not json"), json!({}));
    }

    #[test]
    fn a_hook_never_waits_long_for_the_daemon() {
        let dir = tempfile::tempdir().unwrap();
        // No daemon: unreachable (so the event is spooled).
        assert_eq!(
            send_hook_event_for_reply(&dir.path().join("absent.sock"), &json!({})),
            (HookSent::Unreachable, None)
        );
        // A daemon that takes the event and never answers: the hook gives
        // up after its read timeout, and doesn't spool a second copy.
        let sock = dir.path().join("stalled.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let hold = std::thread::spawn(move || {
            let conn = listener.accept().map(|(c, _)| c);
            std::thread::sleep(std::time::Duration::from_secs(3));
            drop(conn);
        });
        let start = std::time::Instant::now();
        assert_eq!(
            send_hook_event_for_reply(&sock, &json!({"event": "Stop"})),
            (HookSent::Slow, None)
        );
        assert!(start.elapsed() < std::time::Duration::from_millis(3400));
        hold.join().unwrap();
        // A daemon that goes away before answering (a restart): the event
        // is kept, not lost.
        let sock = dir.path().join("restarting.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let close = std::thread::spawn(move || drop(listener.accept()));
        assert_eq!(
            send_hook_event_for_reply(&sock, &json!({"event": "Stop"})),
            (HookSent::Unreachable, None)
        );
        close.join().unwrap();
        // And one that answers.
        let sock = dir.path().join("up.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let answer = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let (mut c, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&c).read_line(&mut line).unwrap();
            c.write_all(b"{\"id\":1,\"result\":{}}\n").unwrap();
        });
        assert_eq!(
            send_hook_event_for_reply(&sock, &json!({"event": "Stop"})),
            (HookSent::Delivered, None)
        );
        answer.join().unwrap();
        // One that answers with something for the agent: handed back.
        let sock = dir.path().join("reply.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let answer = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let (mut c, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&c).read_line(&mut line).unwrap();
            c.write_all(
                b"{\"id\":1,\"result\":{\"ok\":true,\"reply\":{\"x\":1},\"reply_ack\":\"a1\"}}\n",
            )
            .unwrap();
        });
        assert_eq!(
            send_hook_event_for_reply(&sock, &json!({"event": "SessionStart"})),
            (
                HookSent::Delivered,
                Some(HookReply {
                    output: json!({"x": 1}),
                    ack: Some("a1".into())
                })
            )
        );
        answer.join().unwrap();
        // The acknowledgement names the answer.
        let sock = dir.path().join("ack.sock");
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let answer = std::thread::spawn(move || {
            use std::io::{BufRead, Write};
            let (mut c, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&c).read_line(&mut line).unwrap();
            c.write_all(b"{\"id\":1,\"result\":{\"acked\":true}}\n")
                .unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        });
        assert!(send_hook_ack(&sock, "a1"));
        let req = answer.join().unwrap();
        assert_eq!(req["method"], "hook.ack");
        assert_eq!(req["params"]["ack"], "a1");
        assert!(!send_hook_ack(&dir.path().join("absent.sock"), "a1"));
        // Nobody there: no reply (the hook prints nothing).
        assert_eq!(
            send_hook_event_for_reply(&dir.path().join("absent.sock"), &json!({})),
            (HookSent::Unreachable, None)
        );
    }

    /// A test binary can't reach the user's daemon: its socket path is a
    /// scratch one, and `client_call` refuses the real one outright.
    #[test]
    fn a_test_never_calls_the_users_daemon() {
        let ours = rlord_core::paths::socket_path();
        assert!(
            !rlord_core::paths::is_real_path(&ours),
            "{}",
            ours.display()
        );
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let real = std::path::Path::new(&home).join(".local/share/robot-overlord/run/daemon.sock");
        let e = client_call(&real, "ping", json!({}))
            .unwrap_err()
            .to_string();
        assert!(e.contains("refused"), "{e}");
    }

    /// The overlord's `get_session` (`recovery: "if_gone"`) gets the ways
    /// back also for a Claude session whose own folder is there but whose
    /// conversation is filed under a folder that is gone (what a restart
    /// refuses with `folder_gone`); none when nothing is gone.
    #[test]
    fn if_gone_covers_a_conversation_filed_under_a_gone_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let here = std::fs::canonicalize(tmp.path()).unwrap();
        let here_s = here.to_string_lossy().into_owned();
        let gone = here.join("gone").to_string_lossy().into_owned();
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let id = format!("ifgone-{}", std::process::id());
        d.db()
            .insert_session(&rlord_core::db::NewSession {
                id: "01ig",
                name: "ig",
                agent: "claude",
                agent_session: Some(&id),
                project_path: &here_s,
                tmux_session: None,
                launch_spec: "{}",
                created_at: 1,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role: "",
            })
            .unwrap();
        let ask = || {
            d.rpc("session.get", json!({"ref": "01ig", "recovery": "if_gone"}))
                .unwrap()
        };
        assert!(ask()["folder_recovery"].is_null(), "nothing gone");
        // (The test binary's own scratch Claude folder: never the user's.)
        let projects = rlord_core::agents::claude::projects_dir();
        if let Some(h) = std::env::var_os("HOME") {
            assert!(!projects.starts_with(std::path::Path::new(&h).join(".claude")));
        }
        let dir = projects.join(rlord_core::agents::claude::project_slug(&gone));
        std::fs::create_dir_all(&dir).unwrap();
        let line = json!({"type": "user", "cwd": gone});
        std::fs::write(dir.join(format!("{id}.jsonl")), format!("{line}\n")).unwrap();
        let v = ask();
        assert_eq!(v["folder_recovery"]["folder"], gone.as_str(), "{v}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A typed error crosses the socket with its data: the client gets a
    /// `Coded` back (a plain error stays plain), and its message reads as
    /// any daemon error does (what the CLI prints).
    #[test]
    fn a_typed_error_round_trips() {
        let coded: anyhow::Error = rpc::Coded::new(
            "s's folder /w/s is gone",
            json!({"code": "folder_gone", "session": "01s"}),
        )
        .into();
        let wire = |r: Response| {
            let mut b = serde_json::to_vec(&r).unwrap();
            b.push(b'\n');
            b
        };
        let typed = wire(error_response(1, &coded));
        let plain = wire(error_response(1, &anyhow::anyhow!("no")));
        let dir = tempfile::tempdir().unwrap();
        let ask = |answer: Vec<u8>| {
            let sock = dir.path().join("d.sock");
            let _ = std::fs::remove_file(&sock);
            let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
            let t = std::thread::spawn(move || {
                use std::io::{BufRead, Write};
                let (mut c, _) = listener.accept().unwrap();
                let mut line = String::new();
                std::io::BufReader::new(&c).read_line(&mut line).unwrap();
                c.write_all(&answer).unwrap();
            });
            let r = client_call(&sock, "session.restart", json!({"ref": "s"}));
            t.join().unwrap();
            r.unwrap_err()
        };
        let e = ask(typed);
        let c = rpc::Coded::of(&e).expect("typed");
        assert_eq!(c.code(), Some("folder_gone"));
        assert_eq!(c.data["session"], "01s");
        assert_eq!(e.to_string(), "daemon error: s's folder /w/s is gone");
        let e = ask(plain);
        assert!(rpc::Coded::of(&e).is_none());
        assert_eq!(e.to_string(), "daemon error: no");
    }

    /// A session's own hook gets its background back; a hook from outside
    /// its pane, or a session without background, gets nothing.
    #[test]
    fn a_sessions_own_hook_gets_its_background() {
        let db = Db::open_in_memory().unwrap();
        db.insert_session(&rlord_core::db::NewSession {
            id: "01bg",
            name: "web-footer",
            agent: "claude",
            agent_session: Some("u-1"),
            project_path: "/tmp",
            tmux_session: Some("rlord_01bg_absent"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        let emit = |event: &str, extra: Value| {
            let mut params = json!({"instance": "01bg", "agent": "claude", "event": event,
                                    "payload": {"session_id": "u-1", "hook_event_name": event}});
            for (k, v) in extra.as_object().unwrap() {
                params[k] = v.clone();
            }
            methods::hook_emit(&db, &params).unwrap()
        };
        assert!(
            emit("SessionStart", json!({}))["reply"].is_null(),
            "no background"
        );
        context::store(&db, "01bg", &["use the staging DB".into()], &[], 5).unwrap();
        // From outside rlord's tmux (a forked copy): nothing.
        let r = emit("SessionStart", json!({"pane": null}));
        assert!(r["ignored"].is_string() && r["reply"].is_null());
        // Replayed from the spool (its client is gone): no answer, nothing
        // marked.
        let replayed = methods::hook_replay(
            &db,
            &json!({"instance": "01bg", "agent": "claude", "event": "SessionStart",
                    "payload": {"session_id": "u-1", "hook_event_name": "SessionStart"}}),
        )
        .unwrap();
        assert!(replayed["reply"].is_null());
        assert_eq!(db.context_unseen("01bg").unwrap().len(), 1);
        let r = emit("SessionStart", json!({}));
        let out = &r["reply"]["hookSpecificOutput"];
        assert_eq!(out["hookEventName"], "SessionStart");
        assert!(out["additionalContext"]
            .as_str()
            .unwrap()
            .contains("use the staging DB"));
        // The client acknowledges it once printed (`hook.ack`): logged
        // then, once.
        let sent = || {
            db.list_events("01bg", 100)
                .unwrap()
                .iter()
                .filter(|e| e.kind == "context_sent")
                .count()
        };
        assert_eq!(sent(), 0);
        let ack = r["reply_ack"].as_str().unwrap();
        assert_eq!(
            methods::hook_ack(&db, &json!({"ack": ack})).unwrap(),
            json!({"acked": true})
        );
        assert_eq!(sent(), 1);
        // Already given: the next prompt gets nothing more, and the status
        // still follows the hook.
        let r = emit("UserPromptSubmit", json!({}));
        assert!(r["reply"].is_null());
        assert_eq!(
            db.resolve_ref("01bg").unwrap().status,
            rlord_core::types::Status::Working
        );
        context::store(&db, "01bg", &["PR is #12".into()], &[], 6).unwrap();
        let r = emit("UserPromptSubmit", json!({}));
        assert!(r["reply"]["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("PR is #12"));
    }

    /// A session's own Stop hook carries a held message on: its answer
    /// blocks the stop with the framed text; the ack sets it working again
    /// and takes the message off the queue.
    #[test]
    fn a_stop_hook_carries_a_held_message_on() {
        use rlord_core::types::Status;
        let db = Db::open_in_memory().unwrap();
        db.insert_session(&rlord_core::db::NewSession {
            id: "01st",
            name: "web-footer",
            agent: "claude",
            agent_session: Some("u-1"),
            project_path: "/tmp",
            tmux_session: Some("rlord_01st_absent"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        let emit = |event: &str| {
            methods::hook_emit(
                &db,
                &json!({"instance": "01st", "agent": "claude", "event": event,
                        "payload": {"session_id": "u-1", "hook_event_name": event}}),
            )
            .unwrap()
        };
        emit("UserPromptSubmit");
        // Nothing held: the turn ends as usual.
        assert!(emit("Stop")["reply"].is_null());
        assert_eq!(db.resolve_ref("01st").unwrap().status, Status::Idle);
        emit("UserPromptSubmit");
        crate::send::queue(&db, "01st", &json!({"text": "also the footer"})).unwrap();
        let r = emit("Stop");
        assert_eq!(r["reply"]["decision"], "block", "{r}");
        assert!(r["reply"]["reason"]
            .as_str()
            .unwrap()
            .contains("also the footer"));
        // Idle as usual until the ack: a lost one leaves nothing stuck.
        assert_eq!(db.resolve_ref("01st").unwrap().status, Status::Idle);
        let ack = r["reply_ack"].as_str().unwrap();
        assert_eq!(
            methods::hook_ack(&db, &json!({"ack": ack})).unwrap(),
            json!({"acked": true})
        );
        assert_eq!(db.resolve_ref("01st").unwrap().status, Status::Working);
        assert!(db
            .kv_map(crate::send::PENDING_KEY)
            .unwrap()
            .get("01st")
            .is_none());
        // Its next Stop ends the turn.
        assert!(emit("Stop")["reply"].is_null());
        assert_eq!(db.resolve_ref("01st").unwrap().status, Status::Idle);
    }

    /// "Needs you" is a block mid-turn, cleared when the agent moves on;
    /// Claude's idle reminder leaves a finished session "your turn".
    #[test]
    fn claude_needs_you_and_your_turn_mean_one_thing_each() {
        use rlord_core::types::Status;
        let db = Db::open_in_memory().unwrap();
        db.insert_session(&rlord_core::db::NewSession {
            id: "01cl",
            name: "c",
            agent: "claude",
            agent_session: Some("u-1"),
            project_path: "/tmp",
            tmux_session: Some("rlord_01cl_absent"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        db.set_status("01cl", Status::Starting, 1).unwrap();
        let emit = |event: &str, extra: Value| {
            let mut payload = json!({"session_id": "u-1", "hook_event_name": event});
            for (k, v) in extra.as_object().unwrap() {
                payload[k] = v.clone();
            }
            methods::hook_emit(
                &db,
                &json!({"instance": "01cl", "agent": "claude", "event": event, "payload": payload}),
            )
            .unwrap()
        };
        let status = || db.resolve_ref("01cl").unwrap().status;
        emit("UserPromptSubmit", json!({}));
        emit("PreToolUse", json!({"tool_name": "AskUserQuestion"}));
        assert_eq!(status(), Status::WaitingInput, "a question mid-turn");
        emit("PostToolUse", json!({"tool_name": "AskUserQuestion"}));
        assert_eq!(status(), Status::Working, "answered");
        emit("PermissionRequest", json!({"tool_name": "Bash"}));
        assert_eq!(status(), Status::WaitingInput);
        emit(
            "Notification",
            json!({"notification_type": "permission_prompt"}),
        );
        assert_eq!(status(), Status::WaitingInput);
        emit("PostToolUseFailure", json!({"tool_name": "Bash"}));
        assert_eq!(status(), Status::Working, "denied: the agent carries on");
        emit("Stop", json!({}));
        assert_eq!(status(), Status::Idle);
        // A sub-agent's tool finishing doesn't answer the main agent's
        // prompt; a prompt for a sub-agent's tool is cleared by that tool.
        emit("UserPromptSubmit", json!({}));
        emit("PermissionRequest", json!({"tool_name": "Bash"}));
        let r = emit(
            "PostToolUse",
            json!({"tool_name": "Read", "agent_id": "agent-7"}),
        );
        assert_eq!(r["unchanged"], true);
        assert_eq!(status(), Status::WaitingInput);
        emit("PostToolUse", json!({"tool_name": "Bash"}));
        assert_eq!(status(), Status::Working);
        emit(
            "PermissionRequest",
            json!({"tool_name": "Bash", "agent_id": "agent-7"}),
        );
        assert_eq!(
            emit("PostToolUse", json!({"tool_name": "Edit"}))["unchanged"],
            true
        );
        emit(
            "PostToolUse",
            json!({"tool_name": "Bash", "agent_id": "agent-7"}),
        );
        assert_eq!(status(), Status::Working);
        // The sub-agent is blocked, then stops without running the tool
        // (denied, or cut off): nobody is blocked any more.
        emit(
            "PermissionRequest",
            json!({"tool_name": "Bash", "agent_id": "agent-7"}),
        );
        emit(
            "SubagentStop",
            json!({"agent_id": "agent-7", "agent_type": "Explore"}),
        );
        assert_eq!(status(), Status::Working);
        // Both blocked: needs you until the main prompt is answered too.
        emit("PermissionRequest", json!({"tool_name": "Bash"}));
        emit(
            "PermissionRequest",
            json!({"tool_name": "Edit", "agent_id": "agent-8"}),
        );
        emit(
            "PostToolUse",
            json!({"tool_name": "Edit", "agent_id": "agent-8"}),
        );
        assert_eq!(status(), Status::WaitingInput);
        // A permission notification names nobody (it has no agent id, and
        // comes before or after the request): it doesn't claim the wait
        // for the main agent, so the sub-agent's tool still clears it.
        emit("PostToolUse", json!({"tool_name": "Bash"}));
        emit(
            "PermissionRequest",
            json!({"tool_name": "Edit", "agent_id": "agent-9"}),
        );
        emit(
            "Notification",
            json!({"notification_type": "permission_prompt"}),
        );
        emit(
            "PostToolUse",
            json!({"tool_name": "Edit", "agent_id": "agent-9"}),
        );
        assert_eq!(status(), Status::Working);
        emit("PermissionRequest", json!({"tool_name": "Bash"}));
        // A cut-off payload names nobody: it can't clear the wait.
        emit("PostToolUse", json!({"truncated": true}));
        assert_eq!(status(), Status::WaitingInput);
        emit("PostToolUse", json!({"tool_name": "Bash"}));
        assert_eq!(status(), Status::Working);
        emit("Stop", json!({}));
        assert_eq!(db.kv_get("needs_you_by:01cl").unwrap(), None);
        let s = db.resolve_ref("01cl").unwrap();
        // A minute later Claude says it's idle: still "your turn", nothing logged.
        let events = db.list_events("01cl", 100).unwrap().len();
        let r = emit("Notification", json!({"notification_type": "idle_prompt"}));
        assert_eq!(r["unchanged"], true);
        let after = db.resolve_ref("01cl").unwrap();
        assert_eq!(after.status, Status::Idle);
        assert_eq!(after.last_state_change_at, s.last_state_change_at);
        assert_eq!(db.list_events("01cl", 100).unwrap().len(), events);
        // A sub-agent's tool finishing while it's your turn (background
        // work) changes nothing either.
        assert_eq!(
            emit("PostToolUse", json!({"agent_id": "agent-bg"}))["unchanged"],
            true
        );
        assert_eq!(status(), Status::Idle);
        // Replayed from the spool: old news.
        methods::hook_replay(
            &db,
            &json!({"instance": "01cl", "agent": "claude", "event": "PostToolUse",
                    "payload": {"session_id": "u-1", "hook_event_name": "PostToolUse"}}),
        )
        .unwrap();
        assert_eq!(status(), Status::Idle);
        // The main agent's own tool call while it's your turn: it works
        // again with no prompt hook (a queued prompt, after a `!` command)
        // — when the hook ran after the turn's end, not before it (a slow
        // one from the turn that ended), and when the client says when.
        // (The session's transcript: its last turn ended.)
        let dir = tempfile::tempdir().unwrap();
        let tp = dir.path().join("u-1.jsonl");
        let line = |v: Value| format!("{v}\n");
        std::fs::write(
            &tp,
            line(
                json!({"type": "assistant", "timestamp": "2000-01-01T00:00:00Z",
                        "message": {"stop_reason": "end_turn", "content": []}}),
            ),
        )
        .unwrap();
        let tool = |at: Option<i64>| {
            let mut p = json!({"instance": "01cl", "agent": "claude", "event": "PostToolUse",
                               "payload": {"session_id": "u-1", "hook_event_name": "PostToolUse",
                                           "tool_name": "Bash",
                                           "transcript_path": tp.to_string_lossy()}});
            if let Some(at) = at {
                p["at"] = json!(at);
            }
            // (As `Daemon::call` does before the DB lock: the transcript
            // read, only past the cheap checks.)
            let s = db.resolve_ref("01cl").unwrap();
            let open = methods::turn_open_for(&s, &p);
            methods::hook_emit_turn(&db, &p, open, None).unwrap()
        };
        let stopped_at = db.resolve_ref("01cl").unwrap().last_agent_msg_at.unwrap();
        // A client can't claim a turn open: only the typed argument counts.
        let claimed = json!({"instance": "01cl", "agent": "claude", "event": "PostToolUse",
                             "at": stopped_at + 1, "turn_open": true,
                             "payload": {"session_id": "u-1", "hook_event_name": "PostToolUse",
                                         "transcript_path": tp.to_string_lossy()}});
        assert_eq!(
            methods::hook_emit(&db, &claimed).unwrap()["unchanged"],
            true
        );
        assert_eq!(status(), Status::Idle);
        assert_eq!(tool(None)["unchanged"], true);
        assert_eq!(tool(Some(stopped_at - 5))["unchanged"], true);
        assert_eq!(status(), Status::Idle);
        // A stray tool hook with no turn begun since (the transcript ends
        // on the last turn's reply): stays idle.
        assert_eq!(tool(Some(stopped_at + 1))["unchanged"], true);
        assert_eq!(status(), Status::Idle);
        // A queued prompt's turn: begun after the Stop, a tool call open.
        let mut f = std::fs::OpenOptions::new().append(true).open(&tp).unwrap();
        use std::io::Write;
        f.write_all(
            (line(json!({"type": "user", "timestamp": "2099-01-01T00:00:00Z",
                         "message": {"role": "user", "content": "and then this"}}))
                + &line(
                    json!({"type": "assistant", "timestamp": "2099-01-01T00:00:01Z",
                               "message": {"stop_reason": "tool_use", "content": []}}),
                ))
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            db.resolve_ref("01cl").unwrap().attention_reason.as_deref(),
            Some("finished")
        );
        tool(Some(stopped_at + 2));
        assert_eq!(status(), Status::Working);
        // A turn began: the last turn's end is no longer why it waits.
        assert_eq!(db.resolve_ref("01cl").unwrap().attention_reason, None);
        let woke = db.list_events("01cl", 1).unwrap();
        assert_eq!(
            (woke[0].kind.as_str(), &woke[0].payload["woke"]),
            ("tool", &json!(true))
        );
        emit("Stop", json!({}));
        assert_eq!(status(), Status::Idle);
    }

    /// Why a session waits, kept for the attention queue: a question wins
    /// over the permission request fired with it; a turn's end says
    /// whether it failed; a prompt clears it.
    #[test]
    fn the_reason_a_session_waits_is_kept() {
        use rlord_core::types::Status;
        let db = Db::open_in_memory().unwrap();
        db.insert_session(&rlord_core::db::NewSession {
            id: "01rs",
            name: "r",
            agent: "claude",
            agent_session: Some("u-2"),
            project_path: "/tmp",
            tmux_session: Some("rlord_01rs_absent"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        db.set_status("01rs", Status::Starting, 1).unwrap();
        let emit = |event: &str, extra: Value| {
            let mut payload = json!({"session_id": "u-2", "hook_event_name": event});
            for (k, v) in extra.as_object().unwrap() {
                payload[k] = v.clone();
            }
            methods::hook_emit(
                &db,
                &json!({"instance": "01rs", "agent": "claude", "event": event, "payload": payload}),
            )
            .unwrap();
        };
        let reason = || db.resolve_ref("01rs").unwrap().attention_reason;
        emit("UserPromptSubmit", json!({}));
        assert_eq!(reason(), None);
        // Both fire for one question, in either order.
        emit("PermissionRequest", json!({"tool_name": "AskUserQuestion"}));
        assert_eq!(reason().as_deref(), Some("question"));
        emit("PreToolUse", json!({"tool_name": "AskUserQuestion"}));
        emit(
            "Notification",
            json!({"notification_type": "permission_prompt"}),
        );
        assert_eq!(reason().as_deref(), Some("question"));
        emit("PostToolUse", json!({"tool_name": "AskUserQuestion"}));
        emit("PermissionRequest", json!({"tool_name": "Bash"}));
        assert_eq!(reason().as_deref(), Some("permission"));
        emit("PostToolUse", json!({"tool_name": "Bash"}));
        emit(
            "Notification",
            json!({"notification_type": "elicitation_dialog"}),
        );
        assert_eq!(reason().as_deref(), Some("question"));
        emit("Stop", json!({}));
        assert_eq!(reason().as_deref(), Some("finished"));
        emit("UserPromptSubmit", json!({}));
        assert_eq!(reason(), None);
        emit("StopFailure", json!({}));
        assert_eq!(reason().as_deref(), Some("failed"));
        // A background task's finish arrives as a prompt: marked so.
        let p = slim_hook_payload(
            r#"{"hook_event_name":"UserPromptSubmit","prompt":"<task-notification>\n<task-id>b1</task-id>"}"#,
        );
        assert_eq!(p["prompt_wake"], true);
        assert!(slim_hook_payload(r#"{"prompt":"fix it"}"#)
            .get("prompt_wake")
            .is_none());
    }

    /// A user's `/clear` in the overlord: recorded as a fresh conversation
    /// with its reason, like an idle restart, so the list of its earlier
    /// conversations is complete. A resume is an ordinary switch.
    #[test]
    fn a_clear_is_a_fresh_conversation() {
        let db = Db::open_in_memory().unwrap();
        db.insert_session(&rlord_core::db::NewSession {
            id: "01over",
            name: "overlord",
            agent: "claude",
            agent_session: Some("conv-1"),
            project_path: "/tmp/o",
            tmux_session: Some("rlord_01over_absent"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "overlord",
        })
        .unwrap();
        db.set_status("01over", rlord_core::types::Status::Idle, 1)
            .unwrap();
        let emit = |sid: &str, source: &str| {
            methods::hook_emit_with(
                &db,
                &json!({"instance": "01over", "agent": "claude", "event": "SessionStart",
                        "payload": {"session_id": sid, "hook_event_name": "SessionStart",
                                    "source": source}}),
                &|_, _| rlord_core::agents::Indexed::NoIndex,
            )
            .unwrap()
        };
        emit("conv-2", "clear");
        emit("conv-3", "resume");
        let o = db.overlord().unwrap().unwrap();
        assert_eq!(o.agent_session.as_deref(), Some("conv-3"));
        let changes = db.conversation_changes("01over").unwrap();
        let got: Vec<(&str, &str, Option<&str>)> = changes
            .iter()
            .map(|(_, k, p)| (k.as_str(), p["to"].as_str().unwrap(), p["reason"].as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("fresh_conversation", "conv-2", Some("clear")),
                ("agent_session_changed", "conv-3", None),
            ]
        );
        // The overlord's "fresh" clock restarts with a clear.
        assert!(overlord::fresh_at(&db, &o.id).unwrap() > 0);
        let (cur, earlier) = recall::list(&db, &o).unwrap();
        assert_eq!(cur.unwrap().id, "conv-3");
        assert_eq!(recall::why(&earlier[1]), "you cleared it with /clear");
        assert_eq!(recall::summary(&db, &o)["earlier"], 2);
        assert_eq!(db.past_agent_sessions("01over").unwrap().len(), 2);
        // The list's row for it: the session, with that summary (one db
        // guard for both reads: a second lock would never return).
        let d = Daemon::new(db, Config::default());
        let o = d.rpc("overlord.get", json!({})).unwrap();
        assert_eq!(o["role"], "overlord");
        assert_eq!(o["conversations"]["earlier"], 2);
        assert_eq!(o["conversations"]["reason"], "switched");
    }

    /// A session in the test DB for the hook-move tests, idle at `/r/a`.
    fn mover(db: &Db, id: &str, agent: &str, conv: &str) {
        db.insert_session(&rlord_core::db::NewSession {
            id,
            name: id,
            agent,
            agent_session: Some(conv),
            project_path: "/r/a",
            tmux_session: Some("rlord_mover_absent"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: Some("/r"),
            workspace_path: None,
            branch: Some("main"),
            role: "",
        })
        .unwrap();
        db.set_status(id, rlord_core::types::Status::Idle, 1)
            .unwrap();
    }

    fn to_b() -> moves::HookMove {
        moves::HookMove {
            from: "/r/a".into(),
            to: moves::Place {
                project_path: "/r/.worktrees/b".into(),
                repo_path: Some("/r".into()),
                workspace_path: Some("/r/.worktrees/b".into()),
                branch: Some("feat/b".into()),
            },
        }
    }

    /// A Claude session that moved itself into another worktree: its next
    /// hook repoints the row there (folder, worktree, branch) and logs it.
    /// Not when the row changed since the move was worked out.
    #[test]
    fn a_hook_from_a_new_worktree_repoints_the_session() {
        let db = Db::open_in_memory().unwrap();
        mover(&db, "m1", "claude", "c-1");
        let stop = json!({"instance": "m1", "agent": "claude", "event": "Stop",
                          "payload": {"session_id": "c-1", "hook_event_name": "Stop",
                                      "cwd": "/r/.worktrees/b",
                                      "transcript_path": "/p/-r--worktrees-b/c-1.jsonl"}});
        let none = |_: rlord_core::agents::Agent, _: &str| rlord_core::agents::Indexed::NoIndex;
        let r = methods::hook_emit_moved(&db, &stop, &none, &to_b()).unwrap();
        // (A change: the list is told.)
        assert_eq!(r["moved"], "/r/.worktrees/b");
        assert!(r.get("unchanged").is_none());
        let s = db.resolve_ref("m1").unwrap();
        assert_eq!(
            (
                s.project_path.as_str(),
                s.workspace_path.as_deref(),
                s.branch.as_deref(),
                s.repo_path.as_deref()
            ),
            (
                "/r/.worktrees/b",
                Some("/r/.worktrees/b"),
                Some("feat/b"),
                Some("/r")
            )
        );
        let ev = db
            .list_events("m1", 10)
            .unwrap()
            .into_iter()
            .find(|e| e.kind == "moved")
            .unwrap();
        assert_eq!(
            ev.payload,
            json!({"from": "/r/a", "to": "/r/.worktrees/b", "by": "hook", "why": "moved"})
        );
        // Worked out from a row that has moved on since: not applied.
        let mut stale = to_b();
        stale.from = "/r/a".into();
        stale.to.project_path = "/elsewhere".into();
        methods::hook_emit_moved(&db, &stop, &none, &stale).unwrap();
        assert_eq!(
            db.resolve_ref("m1").unwrap().project_path,
            "/r/.worktrees/b"
        );
    }

    /// Another conversation's hook in the pane (a sub-agent's thread)
    /// never repoints the session.
    #[test]
    fn another_conversations_hook_never_repoints() {
        let db = Db::open_in_memory().unwrap();
        mover(&db, "m2", "codex", "t-1");
        let stop = json!({"instance": "m2", "agent": "codex", "event": "Stop",
                          "payload": {"session_id": "t-2", "hook_event_name": "Stop",
                                      "cwd": "/r/.worktrees/b"}});
        let sub = |_: rlord_core::agents::Agent, _: &str| rlord_core::agents::Indexed::SubAgent;
        methods::hook_emit_moved(&db, &stop, &sub, &to_b()).unwrap();
        let s = db.resolve_ref("m2").unwrap();
        assert_eq!(s.project_path, "/r/a");
        assert!(db
            .list_events("m2", 10)
            .unwrap()
            .iter()
            .all(|e| e.kind != "moved"));
    }

    /// A hook replayed from the spool (the daemon was down) is old news:
    /// it never repoints the session, whatever its transcript path says.
    #[test]
    fn a_replayed_hook_never_repoints() {
        let db = Db::open_in_memory().unwrap();
        mover(&db, "m3", "claude", "c-1");
        let stop = json!({"instance": "m3", "agent": "claude", "event": "Stop",
                          "payload": {"session_id": "c-1", "hook_event_name": "Stop",
                                      "cwd": "/r/.worktrees/b",
                                      "transcript_path": "/p/-r--worktrees-b/c-1.jsonl"}});
        methods::hook_replay(&db, &stop).unwrap();
        assert_eq!(db.resolve_ref("m3").unwrap().project_path, "/r/a");
    }

    /// A session on Codex's daemon: its hooks arrive with no session named
    /// (`by: "thread"`), bind by folder, then go by thread.
    #[test]
    fn codex_daemon_hooks_go_by_thread() {
        use rlord_core::types::Status;
        let db = Db::open_in_memory().unwrap();
        for (id, folder) in [("01dmn", "/src/app"), ("01dmn2", "/src/web")] {
            db.insert_session(&rlord_core::db::NewSession {
                id,
                name: id,
                agent: "codex",
                agent_session: None,
                project_path: folder,
                tmux_session: Some("rlord_01dmn_absent"),
                launch_spec: r#"{"agent":"codex","codex_host":"daemon"}"#,
                created_at: 1,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role: "",
            })
            .unwrap();
            db.set_status(id, Status::Starting, 1).unwrap();
        }
        let index = |_: rlord_core::agents::Agent, _: &str| rlord_core::agents::Indexed::User;
        let emit = |event: &str, sid: &str, cwd: &str| {
            methods::hook_emit_with(
                &db,
                &json!({"instance": null, "by": "thread", "agent": "codex", "event": event,
                        "payload": {"session_id": sid, "hook_event_name": event, "cwd": cwd,
                                    "transcript_path": format!("/c/rollout-x-{sid}.jsonl")}}),
                &index,
            )
            .unwrap()
        };
        let get = |id: &str| db.resolve_ref(id).unwrap();
        // Not a first SessionStart: nothing to bind it to.
        assert!(emit("UserPromptSubmit", "t-1", "/src/app")["ignored"].is_string());
        // The first SessionStart in its folder binds it, confirmed by hook.
        emit("SessionStart", "t-1", "/src/app");
        let s = get("01dmn");
        assert!(s.codex_daemon);
        assert_eq!(s.agent_session.as_deref(), Some("t-1"));
        assert_eq!(s.agent_session_trust, "hook");
        assert_eq!(get("01dmn2").agent_session, None);
        // Then by thread, from wherever it was sent.
        emit("UserPromptSubmit", "t-1", "/elsewhere");
        assert_eq!(get("01dmn").status, Status::Working);
        emit("Stop", "t-1", "/src/app");
        assert_eq!(get("01dmn").status, Status::Idle);
        // Someone else's thread in the same folder: not this session's.
        assert!(emit("UserPromptSubmit", "t-9", "/src/app")["ignored"].is_string());
        assert_eq!(get("01dmn").status, Status::Idle);
        // A stopped one's thread never brings it back.
        db.set_status("01dmn", Status::Stopped, 2).unwrap();
        assert!(emit("UserPromptSubmit", "t-1", "/src/app")["ignored"].is_string());
        assert_eq!(get("01dmn").status, Status::Stopped);
    }

    /// Codex assigns its own conversation id: the first hook binds it.
    #[test]
    fn codex_hooks_bind_the_conversation_and_set_status() {
        let db = Db::open_in_memory().unwrap();
        db.insert_session(&rlord_core::db::NewSession {
            id: "01codex",
            name: "c",
            agent: "codex",
            agent_session: None,
            project_path: "/tmp",
            tmux_session: Some("rlord_01codex_absent"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        db.set_status("01codex", rlord_core::types::Status::Starting, 1)
            .unwrap();
        // Codex's index, as the test has it: `thread-sub…` are sub-agents'
        // threads, `thread-new…` aren't indexed yet, the rest are the user's.
        use rlord_core::agents::Indexed;
        let index = |_: rlord_core::agents::Agent, id: &str| {
            if id.starts_with("thread-sub") {
                Indexed::SubAgent
            } else if id.starts_with("thread-new") {
                Indexed::NotListed
            } else {
                Indexed::User
            }
        };
        let emit = |event: &str, sid: &str| {
            methods::hook_emit_with(
                &db,
                &json!({"instance": "01codex", "agent": "codex", "event": event,
                        "payload": {"session_id": sid, "hook_event_name": event,
                                    "transcript_path": format!("/c/rollout-x-{sid}.jsonl")}}),
                &index,
            )
            .unwrap()
        };
        let get = || db.resolve_ref("01codex").unwrap();
        db.kv_set("bind_since:01codex", "1").unwrap();
        emit("SessionStart", "thread-1");
        assert_eq!(db.kv_get("bind_since:01codex").unwrap(), None);
        let s = get();
        assert_eq!(s.agent_session.as_deref(), Some("thread-1"));
        assert_eq!(s.agent_session_trust, "hook");
        assert_eq!(s.status, rlord_core::types::Status::Idle);
        assert_eq!(
            db.transcript_source("01codex").unwrap().as_deref(),
            Some("/c/rollout-x-thread-1.jsonl")
        );
        emit("UserPromptSubmit", "thread-1");
        assert_eq!(get().status, rlord_core::types::Status::Working);
        emit("PermissionRequest", "thread-1");
        assert_eq!(get().status, rlord_core::types::Status::WaitingInput);
        // The user approved and the tool ran: working again, and neither
        // "updated" time moved.
        let before = get();
        let r = emit("PostToolUse", "thread-1");
        assert!(r["unchanged"].is_null());
        let s = get();
        assert_eq!(s.status, rlord_core::types::Status::Working);
        assert_eq!(s.last_user_msg_at, before.last_user_msg_at);
        assert_eq!(s.last_agent_msg_at, before.last_agent_msg_at);
        // Every other tool call changes nothing and logs nothing.
        let events = db.list_events("01codex", 100).unwrap().len();
        assert_eq!(emit("PostToolUse", "thread-1")["unchanged"], true);
        assert_eq!(db.list_events("01codex", 100).unwrap().len(), events);
        emit("PermissionRequest", "thread-1");
        // A sub-agent's thread in the same pane: not this session's events.
        let r = emit("Stop", "thread-sub");
        assert_eq!(r["unchanged"], true);
        let s = get();
        assert_eq!(s.agent_session.as_deref(), Some("thread-1"));
        assert_eq!(s.status, rlord_core::types::Status::WaitingInput);
        emit("Stop", "thread-1");
        assert_eq!(get().status, rlord_core::types::Status::Idle);
        // A new thread in the pane (/new): the session follows it.
        emit("SessionStart", "thread-2");
        assert_eq!(get().agent_session.as_deref(), Some("thread-2"));
        assert_eq!(db.past_agent_sessions("01codex").unwrap(), ["thread-1"]);
        // A sub-agent's thread is blocked on a prompt: the session needs
        // you, and only that thread moving on clears it.
        emit("UserPromptSubmit", "thread-2");
        emit("PermissionRequest", "thread-sub");
        let s = get();
        assert_eq!(s.status, rlord_core::types::Status::WaitingInput);
        assert_eq!(s.agent_session.as_deref(), Some("thread-2"), "not rebound");
        assert_eq!(emit("PostToolUse", "thread-2")["unchanged"], true);
        assert_eq!(get().status, rlord_core::types::Status::WaitingInput);
        emit("PostToolUse", "thread-sub");
        assert_eq!(get().status, rlord_core::types::Status::Working);
        assert_eq!(
            db.kv_get("needs_you_by:01codex").unwrap(),
            None,
            "kept only while waiting"
        );
        // Two are blocked: it needs you until both have moved on. A
        // sub-agent that ends without running its tool counts as moved on.
        emit("PermissionRequest", "thread-2");
        emit("PermissionRequest", "thread-sub");
        emit("PostToolUse", "thread-2");
        assert_eq!(get().status, rlord_core::types::Status::WaitingInput);
        assert!(emit("Stop", "thread-sub")["ignored"].is_null());
        let s = get();
        assert_eq!(s.status, rlord_core::types::Status::Working);
        assert_eq!(s.agent_session.as_deref(), Some("thread-2"));
        // A thread the index doesn't know yet: the session waits for one
        // it does, rather than moving to what may be a sub-agent's.
        assert_eq!(emit("SessionStart", "thread-new")["unchanged"], true);
        assert_eq!(get().agent_session.as_deref(), Some("thread-2"));
        emit("Stop", "thread-2");
        // A fresh conversation: until its SessionStart, late events from
        // the process just replaced neither bind its thread nor stop it.
        db.clear_agent_session("01codex").unwrap();
        db.set_status("01codex", rlord_core::types::Status::Starting, 2)
            .unwrap();
        assert!(emit("SessionEnd", "thread-2")["ignored"].is_string());
        let s = get();
        assert_eq!(s.agent_session, None);
        assert_eq!(s.status, rlord_core::types::Status::Starting);
        // Bound from Codex's index (rlord's guess), and the hooks then name
        // another thread: theirs is the one.
        db.set_agent_session("01codex", "thread-guess", "minted")
            .unwrap();
        emit("UserPromptSubmit", "thread-3");
        let s = get();
        assert_eq!(s.agent_session.as_deref(), Some("thread-3"));
        assert_eq!(s.agent_session_trust, "hook");
        assert_eq!(s.status, rlord_core::types::Status::Working);
        // A thread that asked for permission before the index listed it
        // (so as "another conversation"), then became the session's: its
        // own tool running clears the wait.
        emit("PermissionRequest", "thread-new-4");
        assert_eq!(get().status, rlord_core::types::Status::WaitingInput);
        db.set_agent_session("01codex", "thread-new-4", "hook")
            .unwrap();
        assert_eq!(emit("PostToolUse", "thread-new-4")["unchanged"], true);
        db.set_agent_session("01codex", "thread-3", "hook").unwrap();
        db.kv_set("needs_you_by:01codex", r#"["thread-5"]"#)
            .unwrap();
        emit("PostToolUse", "thread-5"); // listed now: adopted, and it moved on
        let s = get();
        assert_eq!(s.agent_session.as_deref(), Some("thread-5"));
        assert_eq!(s.status, rlord_core::types::Status::Working);
        emit("Stop", "thread-5");
        db.set_agent_session("01codex", "thread-3", "hook").unwrap();
        // Claude's hooks from a Codex session's pane are only logged.
        methods::hook_emit(
            &db,
            &json!({"instance": "01codex", "agent": "claude", "event": "SessionEnd",
                    "payload": {"session_id": "other"}}),
        )
        .unwrap();
        let s = get();
        assert_eq!(s.agent_session.as_deref(), Some("thread-3"));
        assert_eq!(s.status, rlord_core::types::Status::Idle);
    }

    /// A reload leaving the back key blocked is an error for the caller,
    /// saying why; otherwise its result passes through.
    #[test]
    fn a_reload_that_blocks_the_back_key_is_refused() {
        let ok = json!({"reloaded": true, "back_blocked": null});
        assert_eq!(super::refuse_blocked(ok.clone()).unwrap(), ok);
        let e = super::refuse_blocked(json!({"back_blocked": "back is off"})).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.starts_with("back is off.") && e.contains("no key back to the list"),
            "{e}"
        );
    }
}
