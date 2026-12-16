//! Keeps each live agent session's tmux bar current: its display name and
//! the status the list shows (`rlord_core::tmux_bar`). The bar's layout is
//! set when the session is set up (`profile::sync`); this only pushes the
//! two values that change.
//!
//! Off every hot path: a thread of its own sleeps until the daemon says
//! something changed (`wake`, from `Daemon::changed`; a burst is one
//! pass) or a slow fallback, reads the shown status of the sessions on
//! rlord's bar whose tmux session is up (not those on the user's whole
//! profile; stopped ones too: an exited agent's pane stays), and
//! pushes the bar text of each session whose text differs from what it
//! last pushed, all in one batched tmux call (`tmux::run_batch`). A tmux
//! error is logged and not retried until the value
//! changes again or the session is set up again (`forget`).
//!
//! The same pass keeps the update notice current: two global tmux
//! options every bar reads, the overlord's too (`tmux_bar::UPDATE_OPT`;
//! `update_check::notice`). Unset at the first pass (a daemon from before
//! an update may have left one), then pushed only when it changes or may
//! be gone from the server (an agent bar set up again: `forget`; a new
//! tmux server, told by its socket: `tmux::server_identity`), in the same
//! batch as the sessions' text, and counted as pushed only when it went
//! in. This is its only writer: a sync of the overlord's bar
//! (`profile::Work`) only wakes the thread.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};

use rlord_core::config::ProfileMode;
use rlord_core::types::{Session, Status};
use rlord_core::{tmux, tmux_bar, tmux_profile};

use crate::update_check::{self, Notice};
use crate::{overlord, Daemon};

/// With no change, a pass this often.
const IDLE: Duration = Duration::from_secs(10);
/// After a wake, wait this long so a burst of changes is one pass.
const COALESCE: Duration = Duration::from_millis(100);

/// A session's bar text: (name, status).
type Text = (String, String);

/// What was pushed to each tmux session, and how many times each was
/// forgotten (a push that started before a `forget` must not count as
/// done after it).
#[derive(Default)]
struct State {
    pushed: HashMap<String, Text>,
    epoch: HashMap<String, u64>,
    /// The update notice last pushed; None: not known to be on the
    /// server, so the next pass pushes it.
    update: Option<Option<Notice>>,
    /// Bumped whenever `update` is forgotten (as `epoch`).
    update_epoch: u64,
    /// The tmux server last seen (`tmux::server_identity`): another one
    /// starts without the notice.
    server: Option<(u64, u64)>,
}

/// A push to make: its session, its text, and the session's epoch when
/// it was planned.
type Job = (String, Text, u64);

impl State {
    /// What differs from what was pushed (dropping sessions gone).
    fn due(&mut self, want: &HashMap<String, Text>) -> Vec<Job> {
        self.pushed.retain(|t, _| want.contains_key(t));
        self.epoch.retain(|t, _| want.contains_key(t));
        want.iter()
            .filter(|(t, v)| self.pushed.get(*t) != Some(v))
            .map(|(t, v)| (t.clone(), v.clone(), self.epoch_of(t)))
            .collect()
    }

    /// A push was made: recorded, unless the session was set up again
    /// meanwhile.
    fn done(&mut self, (t, v, epoch): Job) {
        if self.epoch_of(&t) == epoch {
            self.pushed.insert(t, v);
        }
    }

    fn forget(&mut self, t: &str) {
        self.pushed.remove(t);
        *self.epoch.entry(t.to_string()).or_default() += 1;
        self.forget_update();
    }

    fn forget_update(&mut self) {
        self.update = None;
        self.update_epoch += 1;
    }

    /// The tmux server running now: a new one (started since, after the
    /// last went away) has no notice yet.
    fn saw_server(&mut self, server: Option<(u64, u64)>) {
        if server.is_some() && server != self.server {
            self.forget_update();
        }
        if server.is_some() {
            self.server = server;
        }
    }

    /// The update notice to push, when it differs from what was pushed:
    /// the epoch it was planned at.
    fn update_due(&self, want: &Option<Notice>) -> Option<u64> {
        (self.update.as_ref() != Some(want)).then_some(self.update_epoch)
    }

    /// The update notice was pushed: recorded, unless forgotten meanwhile.
    fn update_done(&mut self, want: Option<Notice>, epoch: u64) {
        if self.update_epoch == epoch {
            self.update = Some(want);
        }
    }

    fn epoch_of(&self, t: &str) -> u64 {
        self.epoch.get(t).copied().unwrap_or(0)
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static WOKEN: Mutex<bool> = Mutex::new(false);
static WAKER: Condvar = Condvar::new();

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

/// Something changed: a pass soon. Cheap; harmless without the thread.
pub fn wake() {
    *WOKEN.lock().unwrap_or_else(|e| e.into_inner()) = true;
    WAKER.notify_one();
}

/// The session's bar was set up again (`profile::sync`): push its name
/// and status now, even if they look unchanged.
pub fn forget(tmux_session: &str) {
    state(|s| s.forget(tmux_session));
    wake();
}

/// Start the thread.
pub fn start(d: &Arc<Daemon>) {
    let d = Arc::clone(d);
    std::thread::spawn(move || {
        // (A first pass at once: bars set up before the thread.)
        wake();
        loop {
            {
                let g = WOKEN.lock().unwrap_or_else(|e| e.into_inner());
                let (mut g, _) = WAKER
                    .wait_timeout_while(g, IDLE, |woken| !*woken)
                    .unwrap_or_else(|e| e.into_inner());
                *g = false;
            }
            std::thread::sleep(COALESCE);
            *WOKEN.lock().unwrap_or_else(|e| e.into_inner()) = false;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pass(&d)));
            match r {
                Ok(Err(e)) => tracing::debug!(error = %e, "updating agent bars"),
                Err(_) => tracing::warn!("updating agent bars panicked"),
                Ok(Ok(())) => {}
            }
        }
    });
}

fn pass(d: &Daemon) -> Result<()> {
    let cfg = d.config();
    // (Looked up once, before the DB lock.)
    let (mode, imported) = (crate::profile::mode(&cfg).0, tmux_profile::exists());
    // Not those on the user's whole profile: their bar is theirs.
    let sessions: Vec<Session> = {
        let db = d.db();
        db.sessions_with_tmux()?
            .into_iter()
            .filter(|s| {
                crate::profile::wanted_in(&db, &cfg, s, mode, imported)
                    .is_ok_and(|m| m != ProfileMode::Full)
            })
            .collect()
    };
    // Stopped ones only while their tmux session is still up (an agent
    // that exited, its pane kept): one tmux call, only when there are any.
    let sessions = if sessions.iter().any(|s| s.status == Status::Stopped) {
        let up = tmux::session_names();
        sessions
            .into_iter()
            .filter(|s| {
                s.status != Status::Stopped
                    || s.tmux_session.as_ref().is_some_and(|t| up.contains(t))
            })
            .collect()
    } else {
        sessions
    };
    let mut rows: Vec<Value> = sessions
        .iter()
        .map(|s| json!({"id": s.id, "status": s.status.as_str()}))
        .collect();
    crate::annotate_shown(d, &mut rows);
    let want = wanted(&sessions, &rows);
    // Every push in one batch (`tmux::run_batch`): the first pass after
    // the daemon starts pushes every session's. With the update notice,
    // when it changed or may be gone (a new tmux server: told by its
    // socket, no spawn). Not while the server is known to be down (its
    // socket gone); with the socket unknown, whenever it is due (a failed
    // push is tried next pass).
    let notice = update_check::notice(d);
    let server = tmux::server_identity();
    let down = server.is_none() && tmux::socket_known();
    let (jobs, update) = state(|s| {
        s.saw_server(server);
        let update = s.update_due(&notice).filter(|_| !down);
        (s.due(&want), update)
    });
    let mut cmds: Vec<Vec<String>> = jobs
        .iter()
        .flat_map(|(t, (name, status), _)| tmux::bar_state_cmds(t, name, status))
        .collect();
    let first_update = cmds.len();
    if update.is_some() {
        cmds.extend(tmux::update_notice_cmds(
            notice.as_ref().map(|n| (n.version.as_str(), n.command)),
        ));
    }
    let failed = tmux::run_batch_report(&cmds);
    if let Some((_, e)) = failed.first() {
        tracing::debug!(error = %e, "updating agent bars");
    }
    for job in jobs {
        state(|s| s.done(job));
    }
    // The notice counts as pushed only when it went in: else next pass.
    if let Some(epoch) = update {
        if notice_went_in(failed.iter().map(|(i, _)| *i), first_update) {
            state(|s| s.update_done(notice, epoch));
        }
    }
    Ok(())
}

/// Whether the update notice's commands (from index `first` of the batch
/// on) all went in, given the indices of the commands that failed.
fn notice_went_in(mut failed: impl Iterator<Item = usize>, first: usize) -> bool {
    failed.all(|i| i < first)
}

/// Each live agent session's bar text, by tmux session: (name, status).
/// Not the overlord's (it has its own bar). `rows`: the list's rows for
/// `sessions` (`shown_status`, `async_tasks`).
fn wanted(sessions: &[Session], rows: &[Value]) -> HashMap<String, Text> {
    let rows: HashMap<&str, &Value> = rows
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?, r)))
        .collect();
    sessions
        .iter()
        .filter(|s| !overlord::is_overlord_role(&s.role))
        .filter_map(|s| {
            let t = s.tmux_session.clone()?;
            let row = rows.get(s.id.as_str());
            let shown = row
                .and_then(|r| r["shown_status"].as_str())
                .unwrap_or(s.status.as_str());
            let bg = row.and_then(|r| r["async_tasks"].as_u64()).unwrap_or(0);
            Some((t, (s.name.clone(), tmux_bar::status_value(shown, bg))))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlord_core::db::Db;
    use rlord_core::types::Status;

    /// The update notice goes to the server at the first pass (unset,
    /// clearing one an older daemon left), then only when it changes or a
    /// bar was set up again (maybe on a new server): never per session.
    #[test]
    fn the_update_notice_is_pushed_once_per_change() {
        let mut st = State::default();
        let none: Option<Notice> = None;
        let e = st.update_due(&none).expect("first pass: pushed");
        st.update_done(none.clone(), e);
        assert_eq!(st.update_due(&none), None, "unchanged: not again");
        let found = Some(Notice {
            version: "1.29.0".into(),
            command: "rlord update",
        });
        let e = st.update_due(&found).expect("a new release: pushed");
        // A bar set up again while that push ran: pushed once more.
        st.forget("rlord-a");
        st.update_done(found.clone(), e);
        let e = st.update_due(&found).expect("forgotten meanwhile");
        st.update_done(found.clone(), e);
        assert_eq!(st.update_due(&found), None);
        // Updated to it (or the check turned off): cleared.
        assert!(st.update_due(&none).is_some());
        // A new tmux server (another socket): pushed again; the same one
        // seen again, or none running: not.
        st.saw_server(Some((1, 10)));
        let e = st.update_due(&found).expect("first server seen");
        st.update_done(found.clone(), e);
        st.saw_server(Some((1, 10)));
        st.saw_server(None);
        assert_eq!(st.update_due(&found), None, "same server");
        st.saw_server(Some((1, 11)));
        assert!(st.update_due(&found).is_some(), "a new server");
        // Marked pushed only when its commands went in: a failure among
        // them (no server, a refused option) is retried next pass.
        assert!(notice_went_in([].into_iter(), 4));
        assert!(notice_went_in([1, 3].into_iter(), 4), "a session's failed");
        assert!(!notice_went_in([1, 4].into_iter(), 4));
        assert!(!notice_went_in([5].into_iter(), 4));
        // The commands: set both, or unset both.
        let set = tmux::update_notice_cmds(Some(("1.29.0", "rlord update")));
        assert_eq!(set.len(), 2);
        assert!(set.iter().all(|c| c[..2] == ["set-option", "-g"]));
        let unset = tmux::update_notice_cmds(None);
        assert!(unset.iter().all(|c| c[..2] == ["set-option", "-gu"]));
    }

    /// Only what changed is pushed; the overlord's bar is left alone; the
    /// status is the one the list shows.
    #[test]
    fn pushes_only_changed_bars() {
        let db = Db::open_in_memory().unwrap();
        for (id, role) in [("a", ""), ("b", "overlord")] {
            db.insert_session(&rlord_core::db::NewSession {
                id,
                name: &format!("session {id}"),
                agent: "claude",
                agent_session: None,
                project_path: "/tmp",
                tmux_session: Some(&format!("rlord-{id}")),
                launch_spec: "{}",
                created_at: 1,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role,
            })
            .unwrap();
            db.set_status(id, Status::Idle, 2).unwrap();
        }
        let sessions = db.running_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
        let rows = vec![
            json!({"id": "a", "status": "idle", "shown_status": "background", "async_tasks": 2}),
        ];
        let want = wanted(&sessions, &rows);
        assert_eq!(want.len(), 1, "{want:?}");
        let (name, status) = &want["rlord-a"];
        assert_eq!(name, &sessions[0].name);
        assert!(
            status.ends_with("waiting on 2 background tasks"),
            "{status}"
        );
        let mut st = State::default();
        let jobs = st.due(&want);
        assert_eq!(jobs.len(), 1);
        for j in jobs {
            st.done(j);
        }
        assert!(st.due(&want).is_empty());
        // Back to your turn: pushed again.
        let want = wanted(&sessions, &[json!({"id": "a", "shown_status": "idle"})]);
        assert!(want["rlord-a"].1.ends_with("○ your turn"));
        let jobs = st.due(&want);
        assert_eq!(jobs.len(), 1);
        // Set up again while that push ran: not recorded as done, so the
        // next pass pushes it again.
        st.forget("rlord-a");
        for j in jobs {
            st.done(j);
        }
        assert_eq!(st.due(&want).len(), 1);
        for j in st.due(&want) {
            st.done(j);
        }
        // Its agent exited (the tmux session may stay): still read, and
        // the bar says stopped. Renamed: pushed again.
        db.set_status("a", Status::Stopped, 3).unwrap();
        let sessions = db.sessions_with_tmux().unwrap();
        assert_eq!(sessions.len(), 2);
        let want = wanted(&sessions, &[]);
        assert!(want["rlord-a"].1.ends_with("■ stopped"), "{want:?}");
        assert_eq!(st.due(&want).len(), 1);
        for j in st.due(&want) {
            st.done(j);
        }
        let mut renamed = sessions.clone();
        for s in renamed.iter_mut().filter(|s| s.id == "a") {
            s.name = "new name".into();
        }
        assert_eq!(st.due(&wanted(&renamed, &[])).len(), 1);
    }
}
