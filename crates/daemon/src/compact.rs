//! Compacting a session's context on the overlord's request: the
//! `compact_session` tool (`session.compact`, `rlord compact`). Agents
//! compact only when told so from their input, or by themselves when
//! full; the overlord never types into a pane. So rlord's plain code does
//! it, the agent's own way (`route`):
//!
//! - **Claude Code**, and **Codex** in its pane: `/compact` typed at the
//!   idle prompt (`send::type_checked`, one paste and Enter, marked as
//!   rlord's prompt: `own::Source::Compact`).
//! - **Codex on its background server** (`Session::codex_daemon`):
//!   `thread/compact/start` on the daemon's control socket
//!   (`codex_server::compact`), what its TUI's `/compact` asks.
//! - **OpenCode**: `POST /api/session/{id}/compact` to its server
//!   (`Service::compact`), what its TUI's `/compact` asks.
//!
//! Only for a session at "your turn" whose screen is at its input prompt
//! with nothing typed in it, nobody typing in it, and not typed into in
//! the last seconds: `type_into`'s checks, made on every route
//! (`send::screen_holds`), since a draft means the user is at it.
//! Unlike a message, a Claude draft is never stashed for it (no turn
//! follows to restore it). Mid-turn, needing the user, stopped, starting,
//! in error, on a usage limit, archived, the overlord itself: refused.
//!
//! While it runs (kv `KEY`, one entry per session), messages for the
//! session wait as they do for a turn: a direct send is refused or queued
//! (`when_idle`), queued ones aren't delivered, and a Stop hook doesn't
//! carry them. `then`, the work to do once it is done, is queued the same
//! way (`send::queue`, framed as `send_to_session` frames it).
//!
//! It is over when the agent says so, from what rlord already has:
//!
//! - its `SessionStart` hook with `source: "compact"` (Claude; Codex
//!   lists the same source), or a `PostCompact` hook (Codex has one;
//!   rlord doesn't install it);
//! - OpenCode's `session.compaction.ended` / `failed` events;
//! - the transcript (Claude, Codex): a compaction's line
//!   (`Agent::compaction_marks`) after where it ended at the request,
//!   read in bounded steps on the send tick.
//!
//! Started is seen from Claude's `PreCompact` hook and OpenCode's
//! `session.compaction.started`. Given up, and the messages released
//! (they still pass `type_into`'s screen checks), when there is no sign
//! it started within `START_WAIT_MS` (where there is one to see), it isn't
//! seen over within `DONE_WAIT_MS`, or the session stopped, went into
//! error, was archived or is gone. Every request, end and give-up is in
//! the session's log.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use rlord_core::agents::opencode_service::Service;
use rlord_core::agents::{codex_server, opencode, Agent};
use rlord_core::db::Db;
use rlord_core::types::{now_ms, Session, Status};

use crate::own::Source;
use crate::send::{self, Typed};
use crate::Daemon;

/// kv key: compactions rlord started and hasn't seen over, `{session id:
/// {"at", "via", "agent", "started", "start_signal", "transcript"?,
/// "offset"?, "then"}}`. `start_signal`: the agent tells when it starts
/// (`started`); `transcript` / `offset`: where its transcript ended at
/// the request (read on from there).
pub const KEY: &str = "compacting";

/// What is typed into the pane (Claude Code's and Codex's command).
pub const COMMAND: &str = "/compact";

/// No sign it started this long after the request (where the agent gives
/// one): given up.
const START_WAIT_MS: i64 = 2 * 60_000;

/// Not seen over this long after the request: given up.
const DONE_WAIT_MS: i64 = 15 * 60_000;

/// The most of a transcript read in one look (from its end).
const READ_MAX: u64 = 1 << 20;

/// How a session is compacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// `COMMAND` typed at its idle prompt.
    Typed,
    /// Codex's background server: `thread/compact/start`.
    CodexServer,
    /// OpenCode's server: `POST /api/session/{id}/compact`.
    OpenCodeServer,
}

impl Route {
    fn name(self) -> &'static str {
        match self {
            Route::Typed => "typed",
            Route::CodexServer => "codex_server",
            Route::OpenCodeServer => "opencode_server",
        }
    }
}

/// How `agent`'s session is compacted. `codex_daemon`: a Codex session on
/// Codex's background server, with its thread bound (`thread`).
pub fn route(agent: Agent, codex_daemon: bool, thread: bool) -> Route {
    match agent {
        Agent::Claude => Route::Typed,
        Agent::Codex if codex_daemon && thread => Route::CodexServer,
        Agent::Codex => Route::Typed,
        Agent::OpenCode => Route::OpenCodeServer,
    }
}

/// Whether the agent says when a compaction it was asked for starts
/// (Claude's `PreCompact` hook, OpenCode's event): without that sign in
/// `START_WAIT_MS`, it didn't.
fn start_signal(agent: Agent) -> bool {
    matches!(agent, Agent::Claude | Agent::OpenCode)
}

/// Whether session `id` is compacting on rlord's request.
pub(crate) fn running(db: &Db, id: &str) -> Result<bool> {
    Ok(db.kv_map(KEY)?.contains_key(id))
}

/// The sessions compacting on rlord's request.
pub(crate) fn running_ids(db: &Db) -> Result<HashSet<String>> {
    Ok(db.kv_map(KEY)?.keys().cloned().collect())
}

/// `session.compact {ref, then?, context?}`.
pub fn compact(d: &Daemon, params: &Value) -> Result<Value> {
    let r = params
        .get("ref")
        .and_then(Value::as_str)
        .context("missing 'ref'")?;
    let then = params
        .get("then")
        .and_then(Value::as_str)
        .map(send::clean_words)
        .filter(|t| !t.is_empty());
    let background = params
        .get("context")
        .and_then(Value::as_str)
        .map(crate::context::clean)
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty());
    let part = then
        .as_ref()
        .map(|t| json!({"text": t, "context": background}));
    if let Some(p) = &part {
        if send::framed(std::slice::from_ref(p)).chars().count() > send::MAX_CHARS {
            bail!(
                "`then` too long ({} characters at most, with its context)",
                send::MAX_CHARS
            );
        }
    }
    let id = d.db().resolve_ref(r)?.id;
    // Its lock, then a fresh look (as `send`): nothing restarts, stops or
    // archives it until the compaction is asked for.
    let _session = d.sessions.lock(&id);
    let limited = crate::limits::limited(d).get(&id).copied();
    let s = d.db().resolve_ref(&id)?;
    if let Some(why) = refusal(&s, limited) {
        bail!("not compacted: {why}");
    }
    let before = context_pct(d, &s);
    let agent = Agent::named(&s.agent)?;
    // Already compacting on rlord's request: `then` joins what waits.
    if running(&d.db(), &s.id)? {
        let queued = queue_then(d, &s, part.as_ref())?;
        return Ok(answer(&s, "already", before, queued));
    }
    if let Some(why) = not_now(d, &s)? {
        bail!("not compacted: {why}");
    }
    // `then` must fit beside what already waits, or it couldn't be queued
    // once the compaction is asked for.
    if let Some(p) = &part {
        let mut parts = send::pending_parts(&d.db(), &s.id)?;
        let waiting = parts.len();
        parts.push(p.clone());
        if send::framed(&parts).chars().count() > send::MAX_CHARS {
            bail!(
                "not compacted: with the {waiting} message(s) waiting for {}, `then` would be \
                 too long ({} characters at most)",
                s.name,
                send::MAX_CHARS
            );
        }
    }
    let route = route(agent, s.codex_daemon, s.agent_session.is_some());
    // The screen, for routes that don't type (typing checks it itself).
    if route != Route::Typed {
        if let Some(why) = send::screen_holds(d, &s)? {
            bail!("not compacted: {}: {why}", s.name);
        }
    }
    // Recorded first: from here on, messages for it wait.
    let now = now_ms();
    let mut entry = json!({"at": now, "via": route.name(), "agent": agent.name(),
                           "started": false, "start_signal": start_signal(agent),
                           "then": part.is_some()});
    if let Some((path, offset)) = transcript_end(&d.db(), &s, agent) {
        entry["transcript"] = json!(path);
        entry["offset"] = json!(offset);
    }
    begin(&d.db(), &s.id, &entry)?;
    if let Err(e) = start(d, &s, route) {
        abandon(&d.db(), &s.id)?;
        d.changed();
        return Err(e.context(format!("not compacted ({} was not asked)", s.name)));
    }
    {
        let db = d.db();
        db.insert_event(
            &s.id,
            now,
            "compact_requested",
            &json!({"via": route.name(), "context_pct": before, "then": part.is_some()})
                .to_string(),
        )?;
    }
    let queued = queue_then(d, &s, part.as_ref())?;
    Ok(answer(&s, route.name(), before, queued))
}

/// Why session `s` can't be compacted whatever its turn, if it can't.
fn refusal(s: &Session, limited: Option<i64>) -> Option<String> {
    if crate::overlord::is_overlord_role(&s.role) {
        return Some(
            "that is you (the overlord): rlord doesn't compact the overlord's own session".into(),
        );
    }
    send::refusal(s, limited, false)
}

/// Why session `s` can't be compacted now (its turn, what waits for it),
/// if it can't.
fn not_now(d: &Daemon, s: &Session) -> Result<Option<String>> {
    if s.status != Status::Idle {
        return Ok(Some(format!(
            "{} is {} (mid-turn). rlord compacts only at its idle prompt: send the work with \
             send_to_session when_idle instead, or compact once its turn is over",
            s.name,
            s.status.label()
        )));
    }
    if send::first_waiting(&d.db(), &s.id)? {
        return Ok(Some(format!(
            "{}'s first prompt hasn't gone in yet",
            s.name
        )));
    }
    if send::claim_out(&d.db(), &s.id)? {
        return Ok(Some(format!(
            "{} is taking its waiting messages now: try again in a moment",
            s.name
        )));
    }
    // On Codex's daemon another client may have started a turn.
    if let Some(why) = crate::codex_daemon::busy_for_send(s) {
        return Ok(Some(format!("{}: {why}", s.name)));
    }
    Ok(None)
}

/// Ask the agent to compact, by `route`. The caller holds the session's
/// lock, not the DB.
fn start(d: &Daemon, s: &Session, route: Route) -> Result<()> {
    match route {
        Route::Typed => {
            // No stash: no turn follows to restore a draft.
            match send::type_checked(d, s, COMMAND, Some(Source::Compact), false)? {
                Typed::Done => Ok(()),
                Typed::NotNow(why) => bail!("{}: {why}", s.name),
            }
        }
        Route::CodexServer => {
            let thread = s.agent_session.as_deref().context("no Codex thread")?;
            codex_server::compact(&codex_server::default_socket(), thread)
                .context("Codex's background server didn't take it")
        }
        Route::OpenCodeServer => {
            let id = s
                .agent_session
                .as_deref()
                .context("its OpenCode session isn't known yet")?;
            let svc = Service::read(&opencode::service_file())
                .context("OpenCode's server isn't running")?;
            svc.compact(id).context("OpenCode's server didn't take it")
        }
    }
}

/// `then` queued for session `s` (how many messages waited before it),
/// if there is one.
fn queue_then(d: &Daemon, s: &Session, part: Option<&Value>) -> Result<Option<usize>> {
    let Some(p) = part else {
        return Ok(None);
    };
    let earlier = send::queue(&d.db(), &s.id, p)?;
    d.changed();
    Ok(Some(earlier))
}

/// The answer: `compacting` (`via`: how it was asked, or "already"), the
/// context before, and `then` queued.
fn answer(s: &Session, via: &str, before: Value, queued: Option<usize>) -> Value {
    let mut v = json!({"compacting": true, "session": s.name, "via": via,
                       "context_pct_before": before});
    if via == "already" {
        v["note"] = json!("it was already compacting on an earlier request");
    }
    if let Some(n) = queued {
        v["then"] = json!("queued: it goes once the compaction is done");
        v["with_pending"] = json!(n);
    }
    v
}

/// Session `s`'s context window fullness as the list has it (null: not
/// known).
fn context_pct(d: &Daemon, s: &Session) -> Value {
    let Ok(row) = serde_json::to_value(s) else {
        return Value::Null;
    };
    let mut rows = [row];
    crate::usage::annotate(d, &mut rows, false);
    rows[0]["usage"]["context_pct"].clone()
}

/// Where session `s`'s transcript ends now, for an agent whose
/// compactions are read there.
fn transcript_end(db: &Db, s: &Session, agent: Agent) -> Option<(String, u64)> {
    if agent.compaction_marks().is_empty() {
        return None;
    }
    let path = db.transcript_source(&s.id).ok().flatten()?;
    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Some((path, len))
}

fn begin(db: &Db, id: &str, entry: &Value) -> Result<()> {
    let mut m = db.kv_map(KEY)?;
    m.insert(id.to_string(), entry.clone());
    db.kv_set_map(KEY, &m)
}

/// Taken back: the agent wasn't asked.
fn abandon(db: &Db, id: &str) -> Result<()> {
    let mut m = db.kv_map(KEY)?;
    if m.remove(id).is_some() {
        db.kv_set_map(KEY, &m)?;
    }
    Ok(())
}

/// The agent says a compaction of session `id` started (Claude's
/// `PreCompact`, OpenCode's event). Nothing unless rlord asked for one.
pub(crate) fn started(db: &Db, id: &str) -> Result<()> {
    let mut m = db.kv_map(KEY)?;
    match m.get_mut(id).and_then(Value::as_object_mut) {
        Some(e) if e.get("started") != Some(&json!(true)) => {
            e.insert("started".into(), json!(true));
            db.kv_set_map(KEY, &m)
        }
        _ => Ok(()),
    }
}

/// The compaction rlord asked for in session `id` is over (`how`: what
/// said so): its messages go. Returns whether there was one.
pub(crate) fn finished(db: &Db, id: &str, how: &str, now: i64) -> Result<bool> {
    end(db, id, "compact_done", json!({"how": how}), now)
}

/// The compaction rlord asked for in session `id` failed, or is given up
/// on (`why`): its messages go anyway. Returns whether there was one.
pub(crate) fn failed(db: &Db, id: &str, why: &str, now: i64) -> Result<bool> {
    end(db, id, "compact_failed", json!({"reason": why}), now)
}

fn end(db: &Db, id: &str, kind: &str, mut detail: Value, now: i64) -> Result<bool> {
    let mut m = db.kv_map(KEY)?;
    let Some(entry) = m.remove(id) else {
        return Ok(false);
    };
    db.kv_set_map(KEY, &m)?;
    if let Some(at) = entry["at"].as_i64() {
        detail["took_ms"] = json!(now - at);
    }
    // (A session that is gone has no log.)
    if db.session_by_id(id)?.is_some() {
        db.insert_event(id, now, kind, &detail.to_string())?;
    }
    Ok(true)
}

/// What to do about one compaction now.
#[derive(Debug, PartialEq, Eq)]
enum Check {
    Wait,
    Done(&'static str),
    GiveUp(String),
}

/// `entry` (a `KEY` entry) for session `s` at `now`; `seen`: its
/// transcript shows it compacted.
fn check(entry: &Value, s: Option<&Session>, now: i64, seen: bool) -> Check {
    let Some(s) = s else {
        return Check::GiveUp("the session is gone".into());
    };
    if s.archived_at.is_some() {
        return Check::GiveUp("the session was archived".into());
    }
    if matches!(s.status, Status::Stopped | Status::Error) {
        return Check::GiveUp(format!("the session is {}", s.status.label()));
    }
    if seen {
        return Check::Done("transcript");
    }
    let age = now - entry["at"].as_i64().unwrap_or(now);
    if entry["start_signal"] == true && entry["started"] != true && age > START_WAIT_MS {
        return Check::GiveUp(format!(
            "no sign it started within {} minutes",
            START_WAIT_MS / 60_000
        ));
    }
    if age > DONE_WAIT_MS {
        return Check::GiveUp(format!(
            "not seen finished within {} minutes",
            DONE_WAIT_MS / 60_000
        ));
    }
    Check::Wait
}

/// Whether `path`, from byte `offset` on, has a line with one of `marks`
/// (raw JSON, so text inside a string never matches), and where to read
/// from next time (after its last whole line). Bounded: at most
/// `READ_MAX` from its end.
fn scan(path: &Path, offset: u64, marks: &[&str]) -> (bool, u64) {
    let Ok(mut f) = std::fs::File::open(path) else {
        return (false, offset);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    // (Shorter than at the request: rewritten; read it all, bounded.)
    let offset = if len < offset { 0 } else { offset };
    if len == offset {
        return (false, offset);
    }
    let from = offset.max(len.saturating_sub(READ_MAX));
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(from)).is_err() || f.take(len - from).read_to_end(&mut buf).is_err() {
        return (false, offset);
    }
    let whole = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let text = String::from_utf8_lossy(&buf[..whole]);
    let seen = marks.iter().any(|m| text.contains(m));
    (seen, from + whole as u64)
}

/// Look over the compactions rlord asked for (on the send tick): over,
/// given up, or still running. Transcripts are read without the DB lock.
pub(crate) fn tick(d: &Daemon) -> Result<()> {
    let m = d.db().kv_map(KEY)?;
    if m.is_empty() {
        return Ok(());
    }
    let mut changed = false;
    for (id, entry) in m {
        let s = d.db().session_by_id(&id)?;
        let marks = s
            .as_ref()
            .and_then(|s| Agent::named(&s.agent).ok())
            .map_or(&[][..], Agent::compaction_marks);
        let (seen, next) = match (entry["transcript"].as_str(), entry["offset"].as_u64()) {
            (Some(path), Some(offset)) if !marks.is_empty() => {
                let (seen, next) = scan(Path::new(path), offset, marks);
                (seen, Some((offset, next)))
            }
            _ => (false, None),
        };
        let now = now_ms();
        let db = d.db();
        match check(&entry, s.as_ref(), now, seen) {
            Check::Wait => {
                // Read on from here next time.
                if let Some((_, next)) = next.filter(|(was, next)| was != next) {
                    let mut m = db.kv_map(KEY)?;
                    if let Some(e) = m.get_mut(&id).and_then(Value::as_object_mut) {
                        e.insert("offset".into(), json!(next));
                        db.kv_set_map(KEY, &m)?;
                    }
                }
            }
            Check::Done(how) => changed |= finished(&db, &id, how, now)?,
            Check::GiveUp(why) => changed |= failed(&db, &id, &why, now)?,
        }
    }
    if changed {
        d.changed();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn insert(db: &Db, agent: &str, role: &str) -> String {
        db.insert_session(&rlord_core::db::NewSession {
            id: "c1",
            name: "fix-login",
            agent,
            agent_session: None,
            project_path: "/tmp",
            tmux_session: Some("rlord_c1"),
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role,
        })
        .unwrap();
        "c1".into()
    }

    fn daemon(agent: &str, role: &str, status: Status) -> Arc<Daemon> {
        let db = Db::open_in_memory().unwrap();
        let id = insert(&db, agent, role);
        db.set_status(&id, status, 1).unwrap();
        Daemon::new(db, rlord_core::config::Config::default())
    }

    #[test]
    fn each_agent_compacts_its_own_way() {
        assert_eq!(route(Agent::Claude, false, true), Route::Typed);
        assert_eq!(route(Agent::Codex, false, true), Route::Typed);
        assert_eq!(route(Agent::Codex, true, true), Route::CodexServer);
        // On the daemon but no thread bound yet: its TUI is typed into.
        assert_eq!(route(Agent::Codex, true, false), Route::Typed);
        assert_eq!(route(Agent::OpenCode, false, true), Route::OpenCodeServer);
        assert!(start_signal(Agent::Claude) && start_signal(Agent::OpenCode));
        assert!(!start_signal(Agent::Codex));
        assert!(!Agent::Claude.compaction_marks().is_empty());
        assert!(!Agent::Codex.compaction_marks().is_empty());
        assert!(Agent::OpenCode.compaction_marks().is_empty());
    }

    /// Refused: the overlord, a stopped, starting, errored or archived
    /// session (and a limited one, by `send::refusal`, tested there), and
    /// one mid-turn or needing the user; nothing is recorded or queued.
    #[test]
    fn who_can_be_compacted() {
        let cases = [
            ("claude", "overlord", Status::Idle, "overlord"),
            ("claude", "", Status::Stopped, "stopped"),
            ("claude", "", Status::Starting, "starting"),
            ("claude", "", Status::Error, "error"),
            ("codex", "", Status::Working, "mid-turn"),
            ("opencode", "", Status::WaitingInput, "mid-turn"),
        ];
        for (agent, role, status, want) in cases {
            let d = daemon(agent, role, status);
            let e = compact(&d, &json!({"ref": "c1", "then": "next"}))
                .unwrap_err()
                .to_string();
            assert!(e.contains(want), "{agent} {status:?}: {e}");
            assert!(!running(&d.db(), "c1").unwrap());
            assert!(d.db().kv_map(send::PENDING_KEY).unwrap().is_empty());
        }
        let d = daemon("claude", "", Status::Idle);
        d.db().set_archived("c1", Some(5)).unwrap();
        let e = compact(&d, &json!({"ref": "c1"})).unwrap_err().to_string();
        assert!(e.contains("archived"), "{e}");
    }

    /// Idle, but no pane to look at: refused, and the record taken back.
    #[test]
    fn a_failed_start_leaves_nothing_behind() {
        let d = daemon("claude", "", Status::Idle);
        let e = compact(&d, &json!({"ref": "c1", "then": "next"})).unwrap_err();
        assert!(format!("{e:#}").contains("not compacted"), "{e:#}");
        assert!(!running(&d.db(), "c1").unwrap());
        assert!(d.db().kv_map(send::PENDING_KEY).unwrap().is_empty());
    }

    /// While a compaction runs, messages wait: a direct send is refused
    /// (queued with `when_idle`), another request queues its `then`, and
    /// a Stop hook carries nothing. Once over, they go as usual.
    #[test]
    fn messages_wait_for_the_compaction() {
        let d = daemon("claude", "", Status::Idle);
        begin(
            &d.db(),
            "c1",
            &json!({"at": now_ms(), "via": "typed", "started": false, "start_signal": true}),
        )
        .unwrap();
        let e = send::send(&d, &json!({"ref": "c1", "text": "hi"})).unwrap_err();
        assert!(e.to_string().contains("compacting"), "{e}");
        let q = send::send(&d, &json!({"ref": "c1", "text": "hi", "when_idle": true})).unwrap();
        assert_eq!(q["queued"], true, "{q}");
        let v = compact(
            &d,
            &json!({"ref": "c1", "then": "and the footer",
                                     "context": "from the review"}),
        )
        .unwrap();
        assert_eq!(v["via"], "already", "{v}");
        assert_eq!(v["with_pending"], 1, "{v}");
        let text = d.db().kv_map(send::PENDING_KEY).unwrap()["c1"]["text"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            text.contains("hi") && text.contains("and the footer"),
            "{text}"
        );
        assert!(text.contains("from the review"), "{text}");
        let s = d.db().resolve_ref("c1").unwrap();
        let claim = send::stop_claim(&d.db(), &s, Agent::Claude, now_ms()).unwrap();
        assert!(claim.is_none(), "no Stop claim while compacting");
        // The tick leaves them (delivered now, with no pane to type into,
        // they would be dropped).
        send::tick(&d).unwrap();
        assert!(running(&d.db(), "c1").unwrap());
        let parts = send::pending_parts(&d.db(), "c1").unwrap();
        assert_eq!(parts.len(), 2);
        // Over: the claim carries them again.
        assert!(finished(&d.db(), "c1", "hook", now_ms()).unwrap());
        assert!(!finished(&d.db(), "c1", "hook", now_ms()).unwrap());
        let claim = send::stop_claim(&d.db(), &s, Agent::Claude, now_ms()).unwrap();
        assert!(claim.is_some());
    }

    #[test]
    fn when_a_compaction_is_over_or_given_up() {
        let now = 10_000_000;
        let db = Db::open_in_memory().unwrap();
        insert(&db, "claude", "");
        let mut s = db.resolve_ref("c1").unwrap();
        s.status = Status::Idle;
        let entry = |at: i64, start_signal: bool, started: bool| json!({"at": at, "start_signal": start_signal, "started": started});
        let fresh = entry(now - 1_000, true, false);
        assert_eq!(check(&fresh, Some(&s), now, false), Check::Wait);
        assert_eq!(
            check(&fresh, Some(&s), now, true),
            Check::Done("transcript")
        );
        // No sign it started, where the agent gives one.
        let quiet = entry(now - START_WAIT_MS - 1, true, false);
        assert!(matches!(
            check(&quiet, Some(&s), now, false),
            Check::GiveUp(_)
        ));
        assert_eq!(
            check(
                &entry(now - START_WAIT_MS - 1, true, true),
                Some(&s),
                now,
                false
            ),
            Check::Wait
        );
        assert_eq!(
            check(
                &entry(now - START_WAIT_MS - 1, false, false),
                Some(&s),
                now,
                false
            ),
            Check::Wait
        );
        // Never seen over.
        let old = entry(now - DONE_WAIT_MS - 1, false, true);
        assert!(matches!(
            check(&old, Some(&s), now, false),
            Check::GiveUp(_)
        ));
        // The session stopped, errored, was archived or is gone.
        for st in [Status::Stopped, Status::Error] {
            s.status = st;
            assert!(matches!(
                check(&fresh, Some(&s), now, true),
                Check::GiveUp(_)
            ));
        }
        s.status = Status::Idle;
        s.archived_at = Some(1);
        assert!(matches!(
            check(&fresh, Some(&s), now, false),
            Check::GiveUp(_)
        ));
        assert!(matches!(check(&fresh, None, now, false), Check::GiveUp(_)));
    }

    /// A compaction's line in the transcript, after where it ended at the
    /// request: raw JSON only (the same words inside a string don't
    /// count), whole lines only, read on from where the last look ended.
    #[test]
    fn a_compaction_is_read_from_the_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.jsonl");
        let marks = Agent::Claude.compaction_marks();
        let before = "{\"type\":\"system\",\"subtype\":\"compact_boundary\"}\n";
        std::fs::write(&p, before).unwrap();
        let offset = before.len() as u64;
        // (An earlier compaction, before the request: not this one.)
        assert_eq!(scan(&p, offset, marks), (false, offset));
        let quoted =
            "{\"type\":\"user\",\"message\":{\"content\":\"\\\"subtype\\\":\\\"compact_boundary\\\"\"}}\n";
        let half = "{\"type\":\"system\",\"subtype\":\"compact_bou";
        std::fs::write(&p, format!("{before}{quoted}{half}")).unwrap();
        let (seen, next) = scan(&p, offset, marks);
        assert!(!seen);
        assert_eq!(next, (before.len() + quoted.len()) as u64);
        std::fs::write(&p, format!("{before}{quoted}{half}ndary\"}}\n")).unwrap();
        assert!(scan(&p, next, marks).0);
        // Codex's rollout.
        let codex = Agent::Codex.compaction_marks();
        let line = "{\"timestamp\":\"x\",\"type\":\"event_msg\",\"payload\":{\"type\":\"context_compacted\"}}\n";
        std::fs::write(&p, line).unwrap();
        assert!(scan(&p, 0, codex).0);
        let line = "{\"timestamp\":\"x\",\"type\":\"compacted\",\"payload\":{\"message\":\"s\"}}\n";
        std::fs::write(&p, line).unwrap();
        assert!(scan(&p, 0, codex).0);
        // No file: nothing seen, nothing moved.
        assert_eq!(scan(&dir.path().join("none"), 5, marks), (false, 5));
    }

    /// The tick ends a compaction its transcript shows, and logs it.
    #[test]
    fn the_tick_reads_the_transcript() {
        let d = daemon("codex", "", Status::Idle);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("rollout.jsonl");
        std::fs::write(&p, "{\"type\":\"session_meta\"}\n").unwrap();
        let entry = json!({"at": now_ms(), "start_signal": false, "started": false,
                           "transcript": p.to_str().unwrap(), "offset": 0});
        begin(&d.db(), "c1", &entry).unwrap();
        tick(&d).unwrap();
        assert!(running(&d.db(), "c1").unwrap());
        assert_eq!(d.db().kv_map(KEY).unwrap()["c1"]["offset"], 24);
        let line = "{\"timestamp\":\"x\",\"type\":\"compacted\",\"payload\":{}}\n";
        std::fs::write(&p, format!("{{\"type\":\"session_meta\"}}\n{line}")).unwrap();
        tick(&d).unwrap();
        assert!(!running(&d.db(), "c1").unwrap());
        let events = d.db().list_events("c1", 10).unwrap();
        assert!(
            events.iter().any(|e| e.kind == "compact_done"),
            "{events:?}"
        );
    }

    /// Claude's hooks: `PreCompact` marks it started, `SessionStart` with
    /// `source: compact` ends it.
    #[test]
    fn claudes_hooks_start_and_end_it() {
        let db = Db::open_in_memory().unwrap();
        let id = insert(&db, "claude", "");
        db.set_status(&id, Status::Idle, 1).unwrap();
        begin(
            &db,
            &id,
            &json!({"at": now_ms(), "start_signal": true, "started": false}),
        )
        .unwrap();
        let hook = |event: &str, payload: Value| {
            crate::methods::hook_emit(
                &db,
                &json!({"instance": id, "agent": "claude", "event": event,
                        "payload": payload}),
            )
            .unwrap();
        };
        hook("PreCompact", json!({"trigger": "manual"}));
        assert_eq!(db.kv_map(KEY).unwrap()[&id]["started"], true);
        // Another start (a resume) isn't the end of it.
        hook("SessionStart", json!({"source": "resume"}));
        assert!(running(&db, &id).unwrap());
        hook("SessionStart", json!({"source": "compact"}));
        assert!(!running(&db, &id).unwrap());
    }

    /// The typed route on a scratch tmux server (a Codex-like composer):
    /// a draft refuses it; at an empty prompt `/compact` is typed and
    /// marked as rlord's, `then` queued and held until it is over.
    /// Gated: `RLORD_TMUX_TESTS=1 cargo test`.
    #[test]
    fn compacts_on_a_private_tmux_server() {
        use rlord_core::tmux;
        if std::env::var("RLORD_TMUX_TESTS").as_deref() != Ok("1") {
            return;
        }
        // Safety: test process only; the daemon never sets this.
        std::env::set_var("RLORD_TMUX_SOCKET", "rlord-test-compact");
        let tx = |args: &[&str]| tmux::command().args(args).output().unwrap();
        tx(&["kill-server"]);
        let composer = |text: &str| format!("printf '› {text}\\n'; stty -echo; exec cat");
        tmux::new_session("rlord_c1", "/tmp", &composer("half a draft")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let d = daemon("codex", "", Status::Idle);
        let screen = || tmux::capture_pane("rlord_c1").unwrap();

        // A draft: refused, nothing typed, recorded or queued.
        let e = compact(&d, &json!({"ref": "c1", "then": "next"})).unwrap_err();
        assert!(format!("{e:#}").contains("unsent text"), "{e:#}");
        assert!(!running(&d.db(), "c1").unwrap());
        assert!(d.db().kv_map(send::PENDING_KEY).unwrap().is_empty());
        assert!(!screen().contains(COMMAND));

        // At its prompt (the placeholder is dim): typed.
        let placeholder = composer("\\033[2mAsk Codex to do anything\\033[0m");
        tmux::respawn_pane("rlord_c1", "/tmp", &placeholder).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let v = compact(&d, &json!({"ref": "c1", "then": "and the footer"})).unwrap();
        assert_eq!(v["compacting"], true, "{v}");
        assert_eq!(v["via"], "typed", "{v}");
        assert!(v["then"].is_string(), "{v}");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(screen().contains(COMMAND), "{}", screen());
        assert!(running(&d.db(), "c1").unwrap());
        let marked = d.db().kv_get(crate::own::KEY).unwrap().unwrap_or_default();
        assert!(marked.contains("compact"), "{marked}");
        // Held while it runs (the tick's look): not typed.
        send::tick(&d).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!screen().contains("and the footer"));
        assert!(!d.db().kv_map(send::PENDING_KEY).unwrap().is_empty());

        tmux::kill_session("rlord_c1").unwrap();
        tx(&["kill-server"]);
    }
}
