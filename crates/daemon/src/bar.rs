//! Keeps each live agent session's tmux bar current: its display name and
//! the status the list shows (`rlord_core::tmux_bar`). The bar's layout is
//! set when the session is set up (`profile::sync`); this only pushes the
//! two values that change.
//!
//! Off every hot path: a thread of its own, woken by the daemon's change
//! notifications (and a slow fallback), reads the live sessions, and makes
//! one tmux call per session whose bar text differs from what it last
//! pushed. A tmux error is logged and not retried until the value changes
//! again or the session is set up again (`forget`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};

use rlord_core::types::Session;
use rlord_core::{tmux, tmux_bar};

use crate::{overlord, Daemon};

const TICK: Duration = Duration::from_millis(500);
/// With no change notified, a pass every this many ticks.
const IDLE_TICKS: u32 = 20;

/// What was last pushed to each tmux session: (name, status).
static PUSHED: Mutex<Option<HashMap<String, (String, String)>>> = Mutex::new(None);

/// The session's bar was set up again (its options reset): push its
/// name and status on the next pass even if they look unchanged.
pub fn forget(tmux_session: &str) {
    if let Some(m) = PUSHED.lock().expect("bar mutex").as_mut() {
        m.remove(tmux_session);
    }
}

/// Start the thread.
pub fn start(d: &Arc<Daemon>) {
    let d = Arc::clone(d);
    std::thread::spawn(move || {
        let mut changes = d.notify.subscribe();
        let mut quiet = IDLE_TICKS;
        loop {
            let mut changed = false;
            loop {
                use tokio::sync::broadcast::error::TryRecvError;
                match changes.try_recv() {
                    Ok(_) | Err(TryRecvError::Lagged(_)) => changed = true,
                    Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => break,
                }
            }
            quiet += 1;
            if changed || quiet >= IDLE_TICKS {
                quiet = 0;
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pass(&d)));
                match r {
                    Ok(Err(e)) => tracing::debug!(error = %e, "updating agent bars"),
                    Err(_) => tracing::warn!("updating agent bars panicked"),
                    Ok(Ok(())) => {}
                }
            }
            std::thread::sleep(TICK);
        }
    });
}

fn pass(d: &Daemon) -> Result<()> {
    let sessions = d.db().running_sessions()?;
    let mut rows: Vec<Value> = sessions
        .iter()
        .map(|s| json!({"id": s.id, "status": s.status.as_str()}))
        .collect();
    crate::annotate_status(d, &mut rows, false);
    let want = wanted(&sessions, &rows);
    let todo = {
        let mut guard = PUSHED.lock().expect("bar mutex");
        let pushed = guard.get_or_insert_with(HashMap::new);
        pushed.retain(|t, _| want.contains_key(t));
        due(pushed, &want)
    };
    for (t, (name, status)) in todo {
        if let Err(e) = tmux::set_bar_state(&t, &name, &status) {
            tracing::debug!(session = %t, error = %e, "updating an agent bar");
        }
        if let Some(m) = PUSHED.lock().expect("bar mutex").as_mut() {
            m.insert(t, (name, status));
        }
    }
    Ok(())
}

/// Each live agent session's bar text, by tmux session: (name, status).
/// Not the overlord's (it has its own bar). `rows`: the list's rows for
/// `sessions` (`shown_status`, `async_tasks`).
fn wanted(sessions: &[Session], rows: &[Value]) -> HashMap<String, (String, String)> {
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

/// What differs from what was last pushed.
fn due(
    pushed: &HashMap<String, (String, String)>,
    want: &HashMap<String, (String, String)>,
) -> Vec<(String, (String, String))> {
    want.iter()
        .filter(|(t, v)| pushed.get(*t) != Some(v))
        .map(|(t, v)| (t.clone(), v.clone()))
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
        let mut pushed = HashMap::new();
        assert_eq!(due(&pushed, &want).len(), 1);
        pushed.extend(want.clone());
        assert!(due(&pushed, &want).is_empty());
        // Back to your turn: pushed again.
        let want = wanted(&sessions, &[json!({"id": "a", "shown_status": "idle"})]);
        assert_eq!(due(&pushed, &want).len(), 1);
        assert!(want["rlord-a"].1.ends_with("○ your turn"));
    }
}
