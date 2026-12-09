//! Keeps each live agent session's tmux bar current: its display name and
//! the status the list shows (`rlord_core::tmux_bar`). The bar's layout is
//! set when the session is set up (`profile::sync`); this only pushes the
//! two values that change.
//!
//! Off every hot path: a thread of its own sleeps until the daemon says
//! something changed (`wake`, from `Daemon::changed`; a burst is one
//! pass) or a slow fallback, reads the shown status of the live sessions
//! on rlord's bar (not those on the user's whole profile), and
//! makes one tmux call per session whose bar text differs from what it
//! last pushed. A tmux error is logged and not retried until the value
//! changes again or the session is set up again (`forget`).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};

use rlord_core::config::ProfileMode;
use rlord_core::types::Session;
use rlord_core::{tmux, tmux_bar};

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
    // Not those on the user's whole profile: their bar is theirs.
    let sessions: Vec<Session> = {
        let db = d.db();
        let cfg = d.config();
        db.running_sessions()?
            .into_iter()
            .filter(|s| crate::profile::wanted(&db, &cfg, s).is_ok_and(|m| m != ProfileMode::Full))
            .collect()
    };
    let mut rows: Vec<Value> = sessions
        .iter()
        .map(|s| json!({"id": s.id, "status": s.status.as_str()}))
        .collect();
    crate::annotate_shown(d, &mut rows);
    let want = wanted(&sessions, &rows);
    for job in state(|s| s.due(&want)) {
        let (t, (name, status), _) = &job;
        if let Err(e) = tmux::set_bar_state(t, name, status) {
            tracing::debug!(session = %t, error = %e, "updating an agent bar");
        }
        state(|s| s.done(job));
    }
    Ok(())
}

/// Each live agent session's bar text, by tmux session: (name, status).
/// Not the overlord's (it has its own bar). `rows`: the list's rows for
/// `sessions` (`shown_status`, `async_tasks`).
fn wanted(sessions: &[Session], rows: &[Value]) -> HashMap<String, Text> {
    sessions
        .iter()
        .filter(|s| !overlord::is_overlord_role(&s.role))
        .filter_map(|s| {
            let t = s.tmux_session.clone()?;
            let row = rows.iter().find(|r| r["id"] == s.id.as_str());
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
    }
}
