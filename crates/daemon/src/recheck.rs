//! Dead agent panes re-checked: a stored status re-verified against the
//! pane. Plain code, no AI. (The rules: "Stale statuses re-checked" in
//! `docs/architecture.md`.)
//!
//! A stored status moves only when an event moves it. An agent that
//! crashed without its `SessionEnd` leaves a live status behind on a dead
//! pane. Once at daemon start and then once a minute, every session that
//! follows hooks (Claude; Codex once its hooks are trusted) is looked at:
//! its tmux session there under its stored name, and its agent pane's
//! program exited, on two answered looks of the same pane in a row:
//! stopped. Nothing else is concluded: a tmux session missing (killed, or
//! renamed outside rlord) is the startup reconcile's, and when tmux can't
//! answer (no server running included) there is no verdict that pass.
//!
//! A start that fails shows fast: every few seconds, while any session is
//! `starting`, a pass looks at those only (the fast lane), so a pane that
//! died while starting is a failed start (`discover::stop_from_pane`)
//! within seconds, with the same two-looks rule.
//!
//! The full pass also looks at each running session's folder: missing on
//! two passes in a row (a removed worktree), it logs `folder_gone` once
//! (kv `folder_gone:<id>`), and `folder_back` when it returns. Nothing is
//! stopped, moved or sent: the list marks the row (`moves::annotate_folders`)
//! and `attention.list` names it. While the folder is there, its branch
//! and commit are kept on the session's folder history
//! (`Db::note_folder_head`): what a recovery starts from once the
//! worktree is gone (it can't be read then). One stat and two quick git
//! reads per running session.
//!
//! Bounded: one `tmux list-panes -a` a pass (a fast pass only while
//! something is starting), and two more for each stop. No tmux call is
//! made under the DB lock; a session is stopped only if it is still as
//! it was read, under its session lock.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use rlord_core::agents::Agent;
use rlord_core::db::Db;
use rlord_core::tmux::{self, AgentPane};
use rlord_core::types::Session;

use crate::Daemon;

/// Time between wakes: a fast pass (starting sessions only) each time.
const WAKE: Duration = Duration::from_secs(3);

/// Every this many wakes, a full pass (about once a minute).
const FULL_EVERY: u32 = 20;

/// Every tmux session's agent pane, by name (`tmux::agent_panes`; tests
/// pass their own).
pub(crate) type Panes<'a> = dyn Fn() -> Result<HashMap<String, AgentPane>> + 'a;

/// What a session's dead pane left, by tmux session name
/// (`tmux::dead_pane_report`; tests pass their own).
pub(crate) type Reports<'a> = dyn Fn(&str) -> crate::discover::Report + 'a;

/// Start the checker: a full pass now (after `Daemon::startup`'s
/// reconcile), then a fast one every `WAKE` and a full one every
/// `FULL_EVERY` wakes.
pub fn start(d: &Arc<Daemon>) {
    let d = Arc::clone(d);
    std::thread::spawn(move || {
        let mut gone = Gone::new();
        let mut missing = Missing::watching();
        let mut wakes: u32 = 0;
        loop {
            let only_starting = !wakes.is_multiple_of(FULL_EVERY);
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                pass(
                    &d,
                    &mut gone,
                    &tmux::agent_panes,
                    &tmux::dead_pane_report,
                    only_starting,
                )
            }));
            match r {
                Ok(Err(e)) => tracing::debug!(error = %e, "re-checking panes"),
                Err(_) => tracing::warn!("re-checking panes panicked"),
                Ok(Ok(_)) => {}
            }
            // The folders after the panes (a slow folder never delays a
            // dead pane's stop). A panic here must not end the checker.
            if !only_starting {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    folders(&d, &mut missing, &look_folder)
                }));
                match r {
                    Ok(Err(e)) => tracing::debug!(error = %e, "looking at session folders"),
                    Err(_) => tracing::warn!("looking at session folders panicked"),
                    Ok(Ok(_)) => {}
                }
            }
            wakes = wakes.wrapping_add(1);
            std::thread::sleep(WAKE);
        }
    });
}

/// The sessions checked here: live, on an agent whose hooks report its
/// status, and not followed by another watcher (`discover` and
/// `opencode.rs` watch their own panes; Codex's background server runs
/// the turn without the pane).
fn checked(s: &Session) -> bool {
    !s.codex_daemon
        && match Agent::parse(&s.agent) {
            Some(Agent::Claude) => true,
            Some(Agent::Codex) => !crate::discover::is_unhooked(s),
            Some(Agent::OpenCode) | None => false,
        }
}

/// The folder looks' memory: missing looks in a row per session, where
/// the next pass starts (round robin: a pass cut short by its budget
/// goes on from there next time), and each folder's git stamp when its
/// commit was last read (unchanged: no git, nothing written).
pub(crate) struct Missing {
    missing: HashMap<String, u8>,
    next: usize,
    stamps: HashMap<String, std::time::SystemTime>,
    stamp: fn(&str) -> Option<std::time::SystemTime>,
}

impl Missing {
    /// No git stamps (tests: every look reads).
    pub(crate) fn new() -> Self {
        Missing {
            missing: HashMap::new(),
            next: 0,
            stamps: HashMap::new(),
            stamp: |_| None,
        }
    }

    /// The checker's: stamps from the folder's git (`git_stamp`).
    fn watching() -> Self {
        Missing {
            stamp: git_stamp,
            ..Missing::new()
        }
    }
}

/// When folder `p`'s checkout last moved: its git dir's `logs/HEAD`
/// (appended at every commit, checkout or reset), else `HEAD`. A file
/// read and two stats; None when it can't be told (then git is asked).
pub(crate) fn git_stamp(p: &str) -> Option<std::time::SystemTime> {
    let dot = std::path::Path::new(p).join(".git");
    let dir = if dot.is_dir() {
        dot
    } else {
        let text = std::fs::read_to_string(&dot).ok()?;
        let g = std::path::PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        if g.is_absolute() {
            g
        } else {
            std::path::Path::new(p).join(g)
        }
    };
    let m = |f: &str| {
        std::fs::metadata(dir.join(f))
            .and_then(|m| m.modified())
            .ok()
    };
    m("logs/HEAD").or_else(|| m("HEAD"))
}

/// The kv key set while session `id`'s folder is gone (`folders`).
pub(crate) fn folder_gone_key(id: &str) -> String {
    format!("folder_gone:{id}")
}

/// A look at a session's folder: None when it isn't a directory, else the
/// branch and commit checked out there (each None when git can't say).
pub(crate) type FolderLook = Option<(Option<String>, Option<String>)>;

/// One git read in folder `dir`, bounded (`GIT_LOOK`): a slow disk or a
/// huge repo gives up, never holds the caller. None: it failed or took
/// too long. (`places` reads with it too.)
pub(crate) fn git_read(dir: &str, args: &[&str]) -> Option<String> {
    use rlord_core::latest::{run, GitEnv};
    run(
        &GitEnv::default(),
        std::path::Path::new(dir),
        args,
        GIT_LOOK,
    )
    .ok()
    .filter(|o| o.ok)
    .map(|o| o.text().to_string())
}

/// `FolderLook` from the disk and git.
fn look_folder(p: &str) -> FolderLook {
    if !std::path::Path::new(p).is_dir() {
        return None;
    }
    let git = |args: &[&str]| git_read(p, args).filter(|t| !t.is_empty());
    Some((
        git(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
        git(&["rev-parse", "--verify", "HEAD"]),
    ))
}

/// The longest one git read of a folder look may take.
const GIT_LOOK: Duration = Duration::from_secs(2);

/// How long one pass's folder looks may take in all: past it, the rest
/// wait for the next pass (their counts unchanged).
const FOLDERS_BUDGET: Duration = Duration::from_secs(15);

/// Session `s` just stopped (any way: the user, its hooks, a dead pane):
/// queued for `places`, and the branch and commit its folder is on, kept for a later recovery
/// while the folder is still there to read (the checker's last look may
/// be a minute old). Git outside the DB lock; best effort.
pub(crate) fn note_head(d: &Daemon, s: &Session) {
    if crate::overlord::is_overlord_role(&s.role) {
        return;
    }
    // One last look at where it worked (`places`, its own worker).
    d.places.stopped(&s.id, &s.project_path);
    let Some((branch, head)) = look_folder(&s.project_path) else {
        return;
    };
    if let Err(e) =
        d.db()
            .note_folder_head(&s.id, &s.project_path, branch.as_deref(), head.as_deref())
    {
        tracing::debug!(session = %s.id, error = %e, "noting a stopped session's commit");
    }
}

/// `note_head` for session `r` (a ref), on a thread of its own: a stop's
/// answer never waits on git. Best effort (no daemon handle: skipped).
pub(crate) fn note_head_of(d: &Daemon, r: &str) {
    let Some(s) = d.db().resolve_ref(r).ok() else {
        return;
    };
    let Some(d) = d.me.upgrade() else {
        return;
    };
    std::thread::spawn(move || note_head(&d, &s));
}

/// One look at every running session's folder (not an overlord's; its
/// folder is rlord's). `look`: the folder's `FolderLook` (tests pass
/// their own). Missing on two looks in a row: `folder_gone` logged once;
/// there again after that: `folder_back`; there: its branch and commit
/// noted. Only the folder history, events and the kv key are written.
/// Returns how many events were logged.
pub(crate) fn folders(
    d: &Daemon,
    watch: &mut Missing,
    look: &dyn Fn(&str) -> FolderLook,
) -> Result<usize> {
    let running: Vec<Session> = d
        .db()
        .running_sessions()?
        .into_iter()
        .filter(|s| !crate::overlord::is_overlord_role(&s.role))
        .collect();
    watch
        .missing
        .retain(|id, _| running.iter().any(|s| &s.id == id));
    watch
        .stamps
        .retain(|id, _| running.iter().any(|s| &s.id == id));
    // (The stats and git outside the DB lock; round robin from where the
    // last pass stopped, within the budget.)
    let n = running.len();
    let start = if n == 0 { 0 } else { watch.next % n };
    let started = std::time::Instant::now();
    let mut looks: Vec<(&Session, Look)> = Vec::new();
    for s in running.iter().cycle().skip(start).take(n) {
        if started.elapsed() >= FOLDERS_BUDGET {
            break;
        }
        let stamp = (watch.stamp)(&s.project_path);
        let l = match stamp {
            Some(t) if watch.stamps.get(&s.id) == Some(&t) => Look::Unchanged,
            _ => match look(&s.project_path) {
                None => Look::Gone,
                Some((b, h)) => {
                    if let Some(t) = stamp {
                        watch.stamps.insert(s.id.clone(), t);
                    }
                    Look::Here(b, h)
                }
            },
        };
        looks.push((s, l));
    }
    watch.next = if n == 0 { 0 } else { (start + looks.len()) % n };
    let now = rlord_core::types::now_ms();
    let mut logged = 0;
    let db = d.db();
    for (s, here) in looks {
        let key = folder_gone_key(&s.id);
        let noted = db.kv_get(&key)?.is_some();
        if !matches!(here, Look::Gone) {
            watch.missing.remove(&s.id);
            if let Look::Here(branch, head) = &here {
                db.note_folder_head(&s.id, &s.project_path, branch.as_deref(), head.as_deref())?;
            }
            if noted {
                db.atomically(|| {
                    db.kv_delete(&key)?;
                    let p = serde_json::json!({"folder": s.project_path});
                    db.insert_event(&s.id, now, "folder_back", &p.to_string())
                })?;
                logged += 1;
            }
            continue;
        }
        let c = watch.missing.entry(s.id.clone()).or_insert(0);
        *c = c.saturating_add(1);
        if *c >= 2 && !noted {
            db.atomically(|| {
                db.kv_set(&key, &s.project_path)?;
                let p = serde_json::json!({"folder": s.project_path});
                db.insert_event(&s.id, now, "folder_gone", &p.to_string())
            })?;
            tracing::info!(session = %s.id, folder = %s.project_path, "session folder gone");
            logged += 1;
        }
    }
    drop(db);
    // (The list shows the mark: clients refetch.)
    if logged > 0 {
        d.changed();
    }
    Ok(logged)
}

/// One folder look's outcome.
enum Look {
    Gone,
    /// There, its git unchanged since the last read: nothing to note.
    Unchanged,
    Here(Option<String>, Option<String>),
}

/// Dead looks in a row at one session's agent pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Looks {
    count: u8,
    /// The pane seen dead.
    pane: String,
    /// The session's `last_state_change_at` at the first dead look.
    since: Option<i64>,
}

/// Per session id.
pub(crate) type Gone = HashMap<String, Looks>;

/// Session `s`'s dead agent pane in a snapshot: its pane id when its tmux
/// session is there under the stored name and the pane's program exited.
/// None otherwise: alive, or missing (not this checker's to judge).
fn dead_pane(s: &Session, panes: &HashMap<String, AgentPane>) -> Option<String> {
    let p = panes.get(s.tmux_session.as_deref()?)?;
    p.dead.then(|| p.pane.clone())
}

/// Count one look at session `s` (`dead`: the dead pane seen, if any).
/// Two dead looks in a row count only for the same pane id with the
/// status time unchanged. (`respawn-pane -k` keeps the pane id: a restart
/// is caught by the pane being live again, by `last_state_change_at` when
/// the status moves, and by the session lock `stop` holds.) Returns the
/// dead looks in a row.
fn count_look(s: &Session, gone: &mut Gone, dead: Option<String>) -> u8 {
    let Some(pane) = dead else {
        gone.remove(&s.id);
        return 0;
    };
    let since = s.last_state_change_at;
    match gone.get_mut(&s.id) {
        Some(l) if l.pane == pane && l.since == since => {
            l.count = l.count.saturating_add(1);
            l.count
        }
        _ => {
            gone.insert(
                s.id.clone(),
                Looks {
                    count: 1,
                    pane,
                    since,
                },
            );
            1
        }
    }
}

/// One pass (`only_starting`: a fast pass, over the sessions still
/// starting; the others' counts are left as they are). When tmux can't
/// say, no verdict this pass, and the counts of the sessions looked at
/// start again (two looks in a row means two answered ones). One
/// session's failure is logged and the pass goes on. Returns how many
/// sessions were stopped.
pub(crate) fn pass(
    d: &Daemon,
    gone: &mut Gone,
    panes: &Panes<'_>,
    reports: &Reports<'_>,
    only_starting: bool,
) -> Result<usize> {
    let running: Vec<Session> = d
        .db()
        .running_sessions()?
        .into_iter()
        .filter(checked)
        .collect();
    gone.retain(|id, _| running.iter().any(|s| &s.id == id));
    // (A fast pass: only sessions that have just started. One still
    // `starting` long after is no failed start, and no reason to look.)
    let now = rlord_core::types::now_ms();
    let sessions: Vec<&Session> = running
        .iter()
        .filter(|s| !only_starting || crate::discover::just_started(s, now))
        .collect();
    // (Nothing to look at: no tmux call.)
    if sessions.is_empty() {
        return Ok(0);
    }
    let snapshot = match panes() {
        Ok(p) => p,
        Err(e) => {
            tracing::debug!(error = %e, "tmux couldn't say: no verdict this pass");
            for s in &sessions {
                gone.remove(&s.id);
            }
            return Ok(0);
        }
    };
    let mut stopped = 0;
    for s in &sessions {
        let dead = dead_pane(s, &snapshot);
        let seen = dead.clone();
        if count_look(s, gone, dead) < 2 {
            continue;
        }
        let Some(seen) = seen else {
            continue;
        };
        match stop(d, s, &seen, panes, reports) {
            Ok(true) => stopped += 1,
            Ok(false) => {}
            Err(e) => {
                tracing::debug!(session = %s.id, error = %e, "stopping a dead pane's session")
            }
        }
    }
    if stopped > 0 {
        d.changed();
    }
    Ok(stopped)
}

/// Stop session `s` (its agent pane `seen` found dead twice), through
/// `discover`'s stop. Under the session's lock (a restart through rlord
/// holds it), tmux is asked again: the same pane still dead, else
/// nothing. Then, under the DB lock with no tmux call, only if the
/// session is still as it was read: its status, when that last changed,
/// and its message times. Returns whether it was stopped.
fn stop(
    d: &Daemon,
    s: &Session,
    seen: &str,
    panes: &Panes<'_>,
    reports: &Reports<'_>,
) -> Result<bool> {
    let _session = d.sessions.lock(&s.id);
    if dead_pane(s, &panes()?).as_deref() != Some(seen) {
        return Ok(false);
    }
    // A failed start: what the pane said, read before the DB lock.
    let report = match s.tmux_session.as_deref() {
        Some(t) if crate::discover::just_started(s, rlord_core::types::now_ms()) => reports(t),
        _ => None,
    };
    let db = d.db();
    if !unchanged(&db, s) {
        return Ok(false);
    }
    let stopped = crate::discover::stop_from_pane(&db, s, report)?;
    drop(db);
    if stopped {
        note_head(d, s);
    }
    Ok(stopped)
}

/// Whether session `s` is still as it was read: its status, when that
/// last changed, and its message times (a hook that kept the status but
/// moved a message is news too).
fn unchanged(db: &Db, s: &Session) -> bool {
    db.resolve_ref(&s.id).is_ok_and(|cur| {
        cur.status == s.status
            && cur.last_state_change_at == s.last_state_change_at
            && cur.last_user_msg_at == s.last_user_msg_at
            && cur.last_agent_msg_at == s.last_agent_msg_at
            && cur.last_rlord_msg_at == s.last_rlord_msg_at
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlord_core::config::Config;
    use rlord_core::types::Status;
    use serde_json::json;
    use std::cell::RefCell;

    fn add(db: &Db, id: &str, agent: &str, status: Status, at: i64) {
        db.insert_session(&rlord_core::db::NewSession {
            id,
            name: id,
            agent,
            agent_session: Some(id),
            project_path: "/tmp",
            tmux_session: Some(id),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        // (Through another status first, so `at` is when it took this one.)
        let before = if status == Status::Starting {
            Status::Stopped
        } else {
            Status::Starting
        };
        db.set_status(id, before, 1).unwrap();
        db.set_status(id, status, at).unwrap();
    }

    /// A running session's folder missing on two full passes in a row is
    /// logged once, and its return once; an overlord's and a stopped
    /// session's folders aren't looked at.
    #[test]
    fn a_gone_folder_is_logged_once_and_its_return_too() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        add(&d.db(), "s", "codex", Status::Idle, 5);
        add(&d.db(), "off", "claude", Status::Idle, 5);
        d.db().set_status("off", Status::Stopped, 6).unwrap();
        add(&d.db(), "o", "claude", Status::Idle, 5);
        d.db()
            .set_role("o", crate::overlord::ROLE, "overlord")
            .unwrap();
        let there = std::cell::Cell::new(false);
        let is_dir = |_: &str| {
            there
                .get()
                .then(|| (Some("feat/x".to_string()), Some("abc123".to_string())))
        };
        let mut missing = Missing::new();
        let kinds = |id: &str| -> Vec<String> {
            d.db()
                .list_events(id, 10)
                .unwrap()
                .into_iter()
                .map(|e| e.kind)
                .filter(|k| k.starts_with("folder_"))
                .collect()
        };
        // One look: not yet.
        assert_eq!(folders(&d, &mut missing, &is_dir).unwrap(), 0);
        assert!(kinds("s").is_empty());
        // Two: logged, once.
        assert_eq!(folders(&d, &mut missing, &is_dir).unwrap(), 1);
        assert_eq!(folders(&d, &mut missing, &is_dir).unwrap(), 0);
        assert_eq!(kinds("s"), ["folder_gone"]);
        assert_eq!(
            d.db().kv_get(&folder_gone_key("s")).unwrap().as_deref(),
            Some("/tmp")
        );
        assert!(kinds("off").is_empty() && kinds("o").is_empty());
        // Back: logged once, the key cleared.
        there.set(true);
        assert_eq!(folders(&d, &mut missing, &is_dir).unwrap(), 1);
        assert_eq!(folders(&d, &mut missing, &is_dir).unwrap(), 0);
        let mut k = kinds("s");
        k.sort();
        assert_eq!(k, ["folder_back", "folder_gone"]);
        assert_eq!(d.db().kv_get(&folder_gone_key("s")).unwrap(), None);
        // While there: its branch and commit kept for a later recovery.
        let f = d.db().folders_of("s").unwrap();
        assert_eq!(
            (f[0].branch.as_deref(), f[0].head.as_deref()),
            (Some("feat/x"), Some("abc123"))
        );
        // A look with the folder there in between starts the count again.
        there.set(false);
        folders(&d, &mut missing, &is_dir).unwrap();
        there.set(true);
        folders(&d, &mut missing, &is_dir).unwrap();
        there.set(false);
        assert_eq!(folders(&d, &mut missing, &is_dir).unwrap(), 0);
    }

    /// A folder whose git hasn't moved since its last read isn't read
    /// again; a pass goes on round robin from where the last one stopped.
    #[test]
    fn an_unchanged_folder_is_not_read_again() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        add(&d.db(), "a", "claude", Status::Idle, 5);
        add(&d.db(), "b", "claude", Status::Idle, 5);
        let reads = std::cell::Cell::new(0);
        let look = |_: &str| {
            reads.set(reads.get() + 1);
            Some((Some("x".to_string()), Some("abc".to_string())))
        };
        let mut w = Missing {
            stamp: |_| Some(std::time::UNIX_EPOCH),
            ..Missing::new()
        };
        folders(&d, &mut w, &look).unwrap();
        assert_eq!(reads.get(), 2);
        folders(&d, &mut w, &look).unwrap();
        assert_eq!(reads.get(), 2, "unchanged: no git");
        // No stamp (git can't be told): read every time.
        let mut w = Missing::new();
        folders(&d, &mut w, &look).unwrap();
        folders(&d, &mut w, &look).unwrap();
        assert_eq!(reads.get(), 6);
        assert_eq!(w.next, 0, "all looked: back to the start");
    }

    /// No dead pane's report (tests never ask tmux).
    fn no_report(_: &str) -> crate::discover::Report {
        None
    }

    /// A fast pass looks only at the sessions still starting: a pane that
    /// died while starting is a failed start on two fast looks, with what
    /// it said; another session's dead pane isn't counted.
    #[test]
    fn the_fast_lane_looks_only_at_starting_sessions() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let now = rlord_core::types::now_ms();
        add(&d.db(), "st", "claude", Status::Starting, now);
        add(&d.db(), "id", "claude", Status::Idle, 5);
        // Starting for long: its hooks never came. Not looked at.
        add(&d.db(), "old", "claude", Status::Starting, 5);
        let t = Fake::default();
        t.set("st", "%1", true);
        t.set("id", "%2", true);
        t.set("old", "%3", true);
        let panes = || t.look();
        let said = |name: &str| Some((Some(127), format!("{name}: command not found")));
        let mut gone = Gone::new();
        assert_eq!(pass(&d, &mut gone, &panes, &said, true).unwrap(), 0);
        assert_eq!(gone.get("st").map(|l| l.count), Some(1));
        assert!(!gone.contains_key("id"), "not looked at");
        assert!(!gone.contains_key("old"), "not looked at");
        assert_eq!(pass(&d, &mut gone, &panes, &said, true).unwrap(), 1);
        let db = d.db();
        assert_eq!(db.resolve_ref("st").unwrap().status, Status::Stopped);
        assert_eq!(db.resolve_ref("id").unwrap().status, Status::Idle);
        let ev = &db.list_events("st", 1).unwrap()[0];
        assert_eq!(ev.kind, "start_failed");
        assert_eq!(ev.payload["text"], "st: command not found");
        // (Nothing starting: no tmux call.)
        drop(db);
        let asked = RefCell::new(false);
        let look = || -> Result<HashMap<String, AgentPane>> {
            *asked.borrow_mut() = true;
            Ok(HashMap::new())
        };
        pass(&d, &mut gone, &look, &said, true).unwrap();
        assert!(!*asked.borrow());
    }

    /// tmux as a table: session name to its agent pane; `down`: no server.
    #[derive(Default)]
    struct Fake {
        panes: RefCell<HashMap<String, AgentPane>>,
        down: RefCell<bool>,
    }

    impl Fake {
        fn set(&self, name: &str, pane: &str, dead: bool) {
            self.panes.borrow_mut().insert(
                name.into(),
                AgentPane {
                    pane: pane.into(),
                    dead,
                },
            );
        }
        fn look(&self) -> Result<HashMap<String, AgentPane>> {
            if *self.down.borrow() {
                anyhow::bail!("no server running");
            }
            Ok(self.panes.borrow().clone())
        }
    }

    #[test]
    fn a_dead_pane_stops_its_session_on_two_answered_looks() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        {
            let db = d.db();
            add(&db, "alive", "claude", Status::Working, 5);
            add(&db, "dead", "claude", Status::WaitingInput, 5);
            db.kv_set(&crate::methods::needs_you_key("dead"), r#"[""]"#)
                .unwrap();
            // Its tmux session missing: never here (the reconcile's).
            add(&db, "missing", "claude", Status::Working, 5);
            // Other watchers' sessions: never here.
            add(&db, "oc", "opencode", Status::Idle, 5);
            add(&db, "cx", "codex", Status::Idle, 5);
        }
        let t = Fake::default();
        t.set("alive", "%1", false);
        t.set("dead", "%2", true);
        t.set("oc", "%3", true);
        t.set("cx", "%4", true);
        let panes = || t.look();
        let status = |id: &str| d.db().resolve_ref(id).unwrap().status;
        let mut gone = Gone::new();
        assert_eq!(
            pass(&d, &mut gone, &panes, &no_report, false).unwrap(),
            0,
            "one look isn't proof"
        );
        // A failed look in between: no verdict, and the count starts again.
        *t.down.borrow_mut() = true;
        assert_eq!(pass(&d, &mut gone, &panes, &no_report, false).unwrap(), 0);
        assert!(gone.is_empty());
        *t.down.borrow_mut() = false;
        assert_eq!(pass(&d, &mut gone, &panes, &no_report, false).unwrap(), 0);
        assert_eq!(pass(&d, &mut gone, &panes, &no_report, false).unwrap(), 1);
        for _ in 0..3 {
            pass(&d, &mut gone, &panes, &no_report, false).unwrap();
        }
        assert_eq!(status("dead"), Status::Stopped);
        assert_eq!(status("alive"), Status::Working);
        assert_eq!(status("missing"), Status::Working, "missing: no verdict");
        assert_eq!(status("oc"), Status::Idle);
        assert_eq!(status("cx"), Status::Idle);
        // Stopped through `discover`'s stop: logged as the pane's end, and
        // nobody waits in it any more.
        let db = d.db();
        let last = db.list_events("dead", 1).unwrap();
        assert_eq!(
            (last[0].kind.as_str(), &last[0].payload["from"]),
            ("session_end", &json!("pane"))
        );
        assert_eq!(
            db.kv_get(&crate::methods::needs_you_key("dead")).unwrap(),
            None
        );
    }

    /// No session to look at: tmux isn't asked.
    #[test]
    fn no_sessions_no_tmux_call() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        let asked = RefCell::new(false);
        let panes = || -> Result<HashMap<String, AgentPane>> {
            *asked.borrow_mut() = true;
            Ok(HashMap::new())
        };
        assert_eq!(
            pass(&d, &mut Gone::new(), &panes, &no_report, false).unwrap(),
            0
        );
        assert!(!*asked.borrow());
    }

    /// Renamed outside rlord: its stored name isn't there, so nothing is
    /// concluded, however many looks.
    #[test]
    fn a_rename_is_never_an_end() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        add(&d.db(), "s", "claude", Status::Working, 5);
        let t = Fake::default();
        t.set("my-work", "%1", true);
        let panes = || t.look();
        let mut gone = Gone::new();
        for _ in 0..4 {
            assert_eq!(pass(&d, &mut gone, &panes, &no_report, false).unwrap(), 0);
        }
        assert_eq!(d.db().resolve_ref("s").unwrap().status, Status::Working);
    }

    /// A different pane id between the looks starts the count again; the
    /// stop asks tmux again under the session's lock: a pane that changed,
    /// or is live again (a respawn keeps the id), stops nothing.
    #[test]
    fn the_same_pane_must_be_dead_twice() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        add(&d.db(), "s", "claude", Status::Starting, 5);
        let t = Fake::default();
        t.set("s", "%1", true);
        let panes = || t.look();
        let mut gone = Gone::new();
        pass(&d, &mut gone, &panes, &no_report, false).unwrap();
        t.set("s", "%7", true);
        assert_eq!(
            pass(&d, &mut gone, &panes, &no_report, false).unwrap(),
            0,
            "not the pane seen dead"
        );
        assert_eq!(gone["s"].count, 1);
        let s = d.db().resolve_ref("s").unwrap();
        t.set("s", "%7", false);
        assert!(!stop(&d, &s, "%7", &panes, &no_report).unwrap());
        t.set("s", "%9", true);
        assert!(!stop(&d, &s, "%7", &panes, &no_report).unwrap());
        assert!(stop(&d, &s, "%9", &panes, &no_report).unwrap());
    }

    /// The count starts again when the status changed since the first dead
    /// look.
    #[test]
    fn a_status_change_between_looks_starts_the_count_again() {
        let db = Db::open_in_memory().unwrap();
        add(&db, "s", "claude", Status::Idle, 5);
        let mut gone = Gone::new();
        let s1 = db.resolve_ref("s").unwrap();
        assert_eq!(count_look(&s1, &mut gone, Some("%1".into())), 1);
        db.set_status("s", Status::Starting, 9).unwrap();
        db.set_status("s", Status::Idle, 10).unwrap();
        let s2 = db.resolve_ref("s").unwrap();
        assert_eq!(count_look(&s2, &mut gone, Some("%1".into())), 1);
        assert_eq!(count_look(&s2, &mut gone, Some("%1".into())), 2);
        assert_eq!(count_look(&s2, &mut gone, None), 0);
    }

    /// A message moved since the session was read (the status kept):
    /// nothing is stopped.
    #[test]
    fn a_stop_checks_what_was_read() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        add(&d.db(), "s", "claude", Status::Working, 5);
        let t = Fake::default();
        t.set("s", "%1", true);
        let panes = || t.look();
        let seen = d.db().resolve_ref("s").unwrap();
        d.db().touch_last_user_msg("s", 7).unwrap();
        assert!(!stop(&d, &seen, "%1", &panes, &no_report).unwrap());
        assert_eq!(d.db().resolve_ref("s").unwrap().status, Status::Working);
        let fresh = d.db().resolve_ref("s").unwrap();
        assert!(stop(&d, &fresh, "%1", &panes, &no_report).unwrap());
        assert_eq!(d.db().resolve_ref("s").unwrap().status, Status::Stopped);
    }
}
