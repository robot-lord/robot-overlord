//! Compacting a session's context on the overlord's request: the
//! `compact_session` tool (`session.compact`, `rlord compact`). Agents
//! compact only when told so from their input, or by themselves when
//! full; the overlord never types into a pane. So rlord's plain code does
//! it, the agent's own way (`route`):
//!
//! - **Claude Code**, and **Codex** in its pane: `/compact` typed at the
//!   idle prompt as keys, then Enter (`send::type_checked`, `How::Keys`,
//!   as a person types a slash command; marked `own::Source::Compact`, a
//!   short-lived marker matched only by its text). Checked live on
//!   Claude Code 2.1.348: typed keys run it (so does a paste); no
//!   `UserPromptSubmit` for it; `PreCompact`, then `SessionStart`
//!   `source: "compact"` and `PostCompact`, and the transcript gets
//!   `compact_boundary` and `isCompactSummary` lines.
//! - **Codex on its background server** (`Session::codex_daemon`):
//!   `thread/compact/start` on the daemon's control socket
//!   (`codex_server::compact`), what its TUI's `/compact` asks.
//! - **OpenCode**: `POST /api/session/{id}/compact` to its server
//!   (`Service::compact`), what its TUI's `/compact` asks.
//!
//! Only for a session at "your turn" whose screen is at its input prompt
//! with nothing typed in it, nobody typing in it, and not typed into in
//! the last seconds: `type_into`'s checks, made on every route
//! (`How::Look`, nothing typed), since a draft means the user is at it.
//! Unlike a message, a Claude draft is never stashed for it (no turn
//! follows to restore it). Mid-turn, needing the user, stopped, starting,
//! in error, on a usage limit, archived, the overlord itself: refused.
//!
//! While it runs (kv `KEY`, one entry per session), messages for the
//! session wait as they do for a turn (`send::compaction_hold`, which
//! every path that sends a session anything asks): a direct send is
//! refused or queued (`when_idle`), queued ones aren't delivered,
//! nothing is typed (a resume after a usage limit included), and a Stop
//! hook doesn't carry them. `then`, the work to do once it is done, is
//! queued the same way (`send::queue`, framed as `send_to_session`
//! frames it), before the agent is asked: once it is asked, nothing can
//! lose `then`, and the answer is that it is compacting (with a
//! `warning` if its log failed). If asking fails, the record and the
//! `then` this request queued (by its tag) are taken back.
//!
//! The hold is its own record, not a `Working` status: a status is the
//! agent's, set by its hooks, events and transcript (a Stop, a turn read
//! from the transcript would overwrite it, and the Stop claim, resume
//! jobs, triage and the list's sorts all read it as a turn). So one gate
//! (`send::compaction_hold`) is asked instead.
//!
//! It is over when the agent says so, from what rlord already has:
//!
//! - its `SessionStart` hook with `source: "compact"` (Claude; Codex
//!   lists the same source; `PostCompact` isn't installed for either);
//! - OpenCode's `session.compaction.ended` / `failed` events (only one
//!   on request, `reason: "manual"`: not OpenCode compacting by itself);
//! - the transcript (Claude, Codex): a compaction's line
//!   (`Agent::compaction_marks`) after where it ended at the request,
//!   read in bounded steps on the send tick.
//!
//! Started is seen from Claude's `PreCompact` hook and OpenCode's
//! `session.compaction.started`. Given up, and the messages released
//! (they still pass `type_into`'s screen checks), when there is no sign
//! it started within `START_WAIT_MS` (where there is one to see), it isn't
//! seen over within `UNCONFIRMED_WAIT_MS` (where there is none: Codex) or
//! `DONE_WAIT_MS`; Claude went on without ending it (a later
//! `UserPromptSubmit`, `Stop` or `StopFailure`: Esc, or it failed), or its
//! screen is at its prompt with no compaction showing for
//! `SCREEN_IDLE_MS` after `PreCompact` (`NOT_STARTED_IDLE_MS` before it);
//! or the session stopped, is restarting (`Starting`,
//! another process in its pane, a `SessionStart` of another source), hit
//! a usage limit, went into error, was archived or is gone. A record
//! without a readable `at` is ended. A give-up on time or a limit waits
//! while Claude's screen still shows it compacting (released, a message
//! would be typed into it), up to `HOLD_MAX_MS`. A server route that
//! sent the request but got no answer in time keeps it (it may be
//! compacting): the answer says so in a `warning`, and these give-ups
//! end it. The list shows the hold (`annotate`: `compacting`). The tick
//! acts only on the request
//! it looked at (its `at`). Every request, end and give-up is in the
//! session's log.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use rlord_core::agents::opencode_service::{Posted, Service};
use rlord_core::agents::{codex_server, opencode, Agent};
use rlord_core::db::Db;
use rlord_core::tmux;
use rlord_core::types::{now_ms, Session, Status};

use crate::own::Source;
use crate::send::{self, How, Typed};
use crate::Daemon;

/// kv key: compactions rlord started and hasn't seen over, `{session id:
/// {"at", "via", "agent", "started", "start_signal", "transcript"?,
/// "offset"?, "pane_pid"?, "idle_since"?, "then"}}`. `start_signal`: the
/// agent tells when it starts (`started`); `transcript` / `offset`: where
/// its transcript ended at the request (read on from there); `pane_pid`:
/// the agent pane's process then; `idle_since`: since when its screen
/// shows it at its prompt with no compaction (Claude).
pub const KEY: &str = "compacting";

/// What is typed into the pane (Claude Code's and Codex's command).
pub const COMMAND: &str = "/compact";

/// No sign it started this long after the request (where the agent gives
/// one): given up.
const START_WAIT_MS: i64 = 2 * 60_000;

/// Started (the agent said so) but not seen over this long after the
/// request: given up. A compaction is one summarizing request, which
/// usually ends well inside this; one cancelled (Esc) or failed shows no
/// end. Releasing messages early does little harm if it is still
/// running: they still wait for "your turn" and pass `type_into`'s
/// screen checks.
const DONE_WAIT_MS: i64 = 5 * 60_000;

/// Claude: after `PreCompact`, its screen back at its prompt with no
/// compaction showing (`claude::compacting_shown`) and no end seen, this
/// long: cancelled or failed, given up.
const SCREEN_IDLE_MS: i64 = 30_000;

/// Claude: before `PreCompact`, its screen at its prompt with no
/// compaction showing this long: `/compact` didn't start, given up.
const NOT_STARTED_IDLE_MS: i64 = 20_000;

/// A give-up on time (or a limit) waits while Claude's screen still
/// shows it compacting (released, a message would be typed into it), but
/// not past this after the request.
const HOLD_MAX_MS: i64 = 30 * 60_000;

/// Where the agent gives no sign it started (Codex: its `PreCompact`
/// hook isn't installed), not seen over this long after the request:
/// given up sooner than `DONE_WAIT_MS`: it may never have run (a typed
/// `/compact` the TUI didn't take shows nothing).
const UNCONFIRMED_WAIT_MS: i64 = 3 * 60_000;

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
    // A first look, before its lock: the cheap refusals, then how full
    // its context is (that reads its transcript: not under the lock, and
    // not for a request refused anyway).
    let first = d.db().resolve_ref(r)?;
    let id = first.id.clone();
    if let Some(why) = send::refusal(&first, crate::limits::limited(d).get(&id).copied(), false) {
        bail!("not compacted: {why}");
    }
    if !running(&d.db(), &id)? {
        if let Some(why) = not_now(d, &first)? {
            bail!("not compacted: {why}");
        }
    }
    let before = json!(crate::usage::context_pct(d, &first));
    // Its lock, then a fresh look (as `send`): nothing restarts, stops or
    // archives it until the compaction is asked for.
    let _session = d.sessions.lock(&id);
    let limited = crate::limits::limited(d).get(&id).copied();
    let s = d.db().resolve_ref(&id)?;
    if let Some(why) = send::refusal(&s, limited, false) {
        bail!("not compacted: {why}");
    }
    let agent = Agent::named(&s.agent)?;
    // Already compacting on rlord's request: `then` joins what waits.
    if running(&d.db(), &s.id)? {
        let queued = queue_then(d, &s, part.as_ref())?;
        return Ok(answer(&s, "already", before, queued, None));
    }
    if let Some(why) = not_now(d, &s)? {
        bail!("not compacted: {why}");
    }
    let route = route(agent, s.codex_daemon, s.agent_session.is_some());
    // The screen, on every route (typing looks again right before the
    // keys): `type_into`'s checks, nothing typed.
    let look = send::type_checked(d, &s, COMMAND, Some(Source::Compact), How::Look)
        .with_context(|| format!("not compacted ({} was not asked)", s.name))?;
    if let Typed::NotNow(why) = look {
        bail!("not compacted: {}: {why}", s.name);
    }
    // Recorded first: from here on, messages for it wait. Then `then` is
    // queued (held by the record), so once the agent is asked it is
    // already there: nothing after that can lose it.
    let now = now_ms();
    let mut entry = json!({"at": now, "via": route.name(), "agent": agent.name(),
                           "started": false, "start_signal": start_signal(agent),
                           "then": part.is_some()});
    if let Some((path, offset)) = transcript_end(&d.db(), &s, agent) {
        entry["transcript"] = json!(path);
        entry["offset"] = json!(offset);
    }
    if let Some(pid) = pane_pid(&s) {
        entry["pane_pid"] = json!(pid);
    }
    begin(&d.db(), &s.id, &entry)?;
    // `then`, tagged as this request's: only it is ever taken back.
    let tag = format!("compact:{now}");
    let part = part.map(|mut p| {
        p["tag"] = json!(tag);
        p
    });
    let mine = part.is_some().then_some(tag.as_str());
    let asked = queue_then(d, &s, part.as_ref())
        .and_then(|queued| start(d, &s, route).map(|unsure| (queued, unsure)));
    let (queued, unsure) = match asked {
        Ok(asked) => asked,
        Err(e) => {
            // Not asked: the record goes, and the `then` this call
            // queued, if it is there (a queue that failed after writing
            // it too).
            let undo = take_back(d, &s.id, mine);
            d.changed();
            return Err(not_asked(e, &s, undo));
        }
    };
    // Asked (or sent without a confirmation: kept, the tick's give-ups
    // end it): whatever fails now, the answer is that it is compacting.
    let logged = d.db().insert_event(
        &s.id,
        now,
        "compact_requested",
        &json!({"via": route.name(), "context_pct": before, "then": part.is_some(),
                "unconfirmed": unsure})
        .to_string(),
    );
    let mut warnings = Vec::new();
    if let Some(why) = unsure {
        warnings.push(format!(
            "the agent didn't confirm in time ({why}): its messages wait until the compaction is \
             seen over or given up"
        ));
    }
    if let Err(e) = logged {
        tracing::warn!(session = %s.id, error = %format!("{e:#}"), "logging a compaction");
        warnings.push(format!("the session's log missed the request ({e:#})"));
    }
    let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
    d.changed();
    Ok(answer(&s, route.name(), before, queued, warning))
}

/// Take back a request whose agent wasn't asked: its record, and the
/// message tagged `tag` (its `then`), if it is there. Both are tried.
fn take_back(d: &Daemon, id: &str, tag: Option<&str>) -> Result<()> {
    let db = d.db();
    let record = abandon(&db, id);
    let then = match tag {
        Some(tag) => send::unqueue(
            &db,
            id,
            tag,
            "the compaction it was to follow wasn't started",
        )
        .map(drop),
        None => Ok(()),
    };
    record.and(then)
}

/// The error for a request whose agent wasn't asked (`undo`: taking back
/// what was recorded).
fn not_asked(e: anyhow::Error, s: &Session, undo: Result<()>) -> anyhow::Error {
    let e = e.context(format!("not compacted ({} was not asked)", s.name));
    match undo {
        Ok(()) => e,
        Err(x) => e.context(format!(
            "and taking back its record or `then` failed ({x:#}): its messages wait until the \
             compaction is given up"
        )),
    }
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
/// lock, not the DB. Ok(Some(why)): a server was sent it but didn't
/// confirm (no answer in time): it may be compacting. Err: not asked.
fn start(d: &Daemon, s: &Session, route: Route) -> Result<Option<String>> {
    match route {
        Route::Typed => {
            // Typed as keys (as a person types it); a draft holds it.
            match send::type_checked(d, s, COMMAND, Some(Source::Compact), How::Keys)? {
                Typed::Done => Ok(None),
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
            match svc.compact(id) {
                Posted::Sent => Ok(None),
                Posted::Unknown(why) => Ok(Some(why)),
                Posted::Refused(why) => bail!("OpenCode's server didn't take it: {why}"),
            }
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
/// context before, `then` queued, and what went wrong after the agent
/// was asked (`warning`: it is compacting all the same).
fn answer(
    s: &Session,
    via: &str,
    before: Value,
    queued: Option<usize>,
    warning: Option<String>,
) -> Value {
    let mut v = json!({"compacting": true, "session": s.name, "via": via,
                       "context_pct_before": before});
    if via == "already" {
        v["note"] = json!("it was already compacting on an earlier request");
    }
    if let Some(n) = queued {
        v["then"] = json!("queued: it goes once the compaction is done");
        v["with_pending"] = json!(n);
    }
    if let Some(w) = warning {
        v["warning"] = json!(w);
    }
    v
}

/// The process in session `s`'s agent pane (tmux's `pane_pid`), when it
/// has one: another one later means the agent restarted.
fn pane_pid(s: &Session) -> Option<String> {
    let pane = send::agent_pane(s).ok()?;
    Some(tmux::format(&pane, "#{pane_pid}").trim().to_string()).filter(|p| !p.is_empty())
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
    end(db, id, None, "compact_done", json!({"how": how}), now)
}

/// The compaction rlord asked for in session `id` failed, or is given up
/// on (`why`): its messages go anyway. Returns whether there was one.
pub(crate) fn failed(db: &Db, id: &str, why: &str, now: i64) -> Result<bool> {
    end(db, id, None, "compact_failed", json!({"reason": why}), now)
}

/// Claude's session `id` went on (`event`: a prompt, `Stop` or
/// `StopFailure`, after the request) with no sign the compaction it was
/// asked for ended: cancelled (Esc) or failed. Given up, its messages
/// go. (Claude reports no prompt for `/compact` itself; a compaction
/// that finishes says so with `SessionStart` first.) Returns whether there
/// was one.
pub(crate) fn moved_on(db: &Db, id: &str, event: &str, now: i64) -> Result<bool> {
    let why = format!("the session went on ({event}) with no sign the compaction ended");
    end(db, id, None, "compact_failed", json!({"reason": why}), now)
}

/// End session `id`'s compaction; `at`: only the request made then (what
/// the caller looked at), not one made since.
fn end(
    db: &Db,
    id: &str,
    at: Option<i64>,
    kind: &str,
    mut detail: Value,
    now: i64,
) -> Result<bool> {
    let mut m = db.kv_map(KEY)?;
    if at.is_some_and(|at| m.get(id).and_then(|e| e["at"].as_i64()) != Some(at)) {
        return Ok(false);
    }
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

/// What the tick found about one compaction, besides its session's row.
#[derive(Debug, Default, Clone, Copy)]
struct Signs {
    /// Its transcript shows it compacted.
    seen: bool,
    /// Another process is in its agent pane than at the request: the
    /// agent restarted. (Not known: not a restart.)
    restarted: bool,
    /// It is stopped on a usage limit (none was at the request).
    limited: bool,
    /// How long its screen has shown it at its prompt with no compaction
    /// showing (Claude; `idle_since`).
    idle_ms: i64,
    /// Its screen shows it compacting now (Claude's spinner line): a
    /// give-up on time or a limit waits for it to go.
    compacting: bool,
}

/// `entry` (a `KEY` entry) for session `s` at `now`.
fn check(entry: &Value, s: Option<&Session>, now: i64, signs: Signs) -> Check {
    let Some(s) = s else {
        return Check::GiveUp("the session is gone".into());
    };
    if s.archived_at.is_some() {
        return Check::GiveUp("the session was archived".into());
    }
    if matches!(s.status, Status::Stopped | Status::Error | Status::Starting) {
        return Check::GiveUp(format!("the session is {}", s.status.label()));
    }
    if signs.seen {
        return Check::Done("transcript");
    }
    if signs.restarted {
        return Check::GiveUp("the session restarted (another process in its pane)".into());
    }
    let started = entry["started"] == true;
    if started && signs.idle_ms > SCREEN_IDLE_MS {
        return Check::GiveUp(format!(
            "its screen is back at its prompt with no compaction showing ({}s; cancelled?)",
            signs.idle_ms / 1000
        ));
    }
    if !started && signs.idle_ms > NOT_STARTED_IDLE_MS {
        return Check::GiveUp(format!(
            "not started: its screen is at its prompt with no compaction showing ({}s)",
            signs.idle_ms / 1000
        ));
    }
    let age = now - entry["at"].as_i64().unwrap_or(now);
    let why = if signs.limited {
        "the session hit a usage limit".to_string()
    } else if entry["start_signal"] == true && !started && age > START_WAIT_MS {
        format!(
            "no sign it started within {} minutes",
            START_WAIT_MS / 60_000
        )
    } else if entry["start_signal"] != true && age > UNCONFIRMED_WAIT_MS {
        format!(
            "not seen finished within {} minutes (its agent gives no sign it started)",
            UNCONFIRMED_WAIT_MS / 60_000
        )
    } else if age > DONE_WAIT_MS {
        format!(
            "started, but not seen finished within {} minutes",
            DONE_WAIT_MS / 60_000
        )
    } else {
        return Check::Wait;
    };
    // Still compacting on its screen: released now, a message would be
    // typed into it. Held while it shows, up to `HOLD_MAX_MS`.
    if signs.compacting && age <= HOLD_MAX_MS {
        return Check::Wait;
    }
    Check::GiveUp(why)
}

/// Whether `path`, from byte `offset` on, has a line with one of `marks`
/// (raw JSON, so text inside a string never matches), and where to read
/// from next time (after its last whole line). Bounded: at most
/// `READ_MAX`, the newest (more appended since the last look: only its
/// tail is read; a compaction's lines are the last it writes before it
/// waits). Shorter than `offset`: rewritten, so nothing before its new
/// end is this compaction's; read on from there.
fn scan(path: &Path, offset: u64, marks: &[&str]) -> (bool, u64) {
    let Ok(mut f) = std::fs::File::open(path) else {
        return (false, offset);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len <= offset {
        return (false, len);
    }
    let from = offset.max(len - len.min(READ_MAX));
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
/// given up, or still running. Transcripts and panes are read without
/// the DB lock, so each result applies only to the request it looked at
/// (its `at`): one ended and asked again meanwhile is left alone. One
/// compaction's error doesn't stop the others.
pub(crate) fn tick(d: &Daemon) -> Result<()> {
    let m = d.db().kv_map(KEY)?;
    if m.is_empty() {
        return Ok(());
    }
    let limited = crate::limits::limited(d);
    let mut changed = false;
    for (id, entry) in m {
        match look(d, &id, &entry, limited.contains_key(&id)) {
            Ok(c) => changed |= c,
            Err(e) => {
                tracing::warn!(session = %id, error = %format!("{e:#}"), "following a compaction")
            }
        }
    }
    if changed {
        d.changed();
    }
    Ok(())
}

/// One compaction, for `tick`. Returns whether it ended.
fn look(d: &Daemon, id: &str, entry: &Value, limited: bool) -> Result<bool> {
    let Some(at) = entry["at"].as_i64() else {
        // (Unreadable: it could hold messages forever.)
        let why = json!({"reason": "its record is unreadable"});
        return end(&d.db(), id, None, "compact_failed", why, now_ms());
    };
    let s = d.db().session_by_id(id)?;
    let agent = s.as_ref().and_then(|s| Agent::named(&s.agent).ok());
    let marks = agent.map_or(&[][..], Agent::compaction_marks);
    let mut signs = Signs {
        limited,
        ..Signs::default()
    };
    let next = match (entry["transcript"].as_str(), entry["offset"].as_u64()) {
        (Some(path), Some(offset)) if !marks.is_empty() => {
            let (seen, next) = scan(Path::new(path), offset, marks);
            signs.seen = seen;
            (next != offset).then_some(next)
        }
        _ => None,
    };
    if let (Some(was), Some(s)) = (entry["pane_pid"].as_str(), s.as_ref()) {
        signs.restarted = pane_pid(s).is_some_and(|now| now != was);
    }
    let now = now_ms();
    // Claude: is its screen compacting, or at its prompt without that?
    let screen = match (agent, s.as_ref()) {
        (Some(Agent::Claude), Some(s)) if !signs.seen => claude_screen(s),
        _ => None,
    };
    signs.compacting = screen == Some(Screen::Compacting);
    let idle_since = match screen {
        Some(Screen::Idle) => Some(entry["idle_since"].as_i64().unwrap_or(now)),
        _ => None,
    };
    signs.idle_ms = idle_since.map_or(0, |t| now - t);
    let db = d.db();
    match check(entry, s.as_ref(), now, signs) {
        Check::Wait => {
            // Read on from here next time; the screen as seen now.
            let idle_was = entry["idle_since"].as_i64();
            if next.is_some() || idle_since != idle_was {
                let mut m = db.kv_map(KEY)?;
                if let Some(e) = m
                    .get_mut(id)
                    .filter(|e| e["at"].as_i64() == Some(at))
                    .and_then(Value::as_object_mut)
                {
                    if let Some(next) = next {
                        e.insert("offset".into(), json!(next));
                    }
                    match idle_since {
                        Some(t) => e.insert("idle_since".into(), json!(t)),
                        None => e.remove("idle_since"),
                    };
                    db.kv_set_map(KEY, &m)?;
                }
            }
            Ok(false)
        }
        Check::Done(how) => end(&db, id, Some(at), "compact_done", json!({"how": how}), now),
        Check::GiveUp(why) => end(
            &db,
            id,
            Some(at),
            "compact_failed",
            json!({"reason": why}),
            now,
        ),
    }
}

/// What a Claude session's screen shows of a compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    /// Its spinner line (`claude::compacting_shown`).
    Compacting,
    /// At its prompt, no compaction showing.
    Idle,
    /// Something else (a dialog).
    Other,
}

/// Claude session `s`'s screen (None: not known).
fn claude_screen(s: &Session) -> Option<Screen> {
    let pane = send::agent_pane(s).ok()?;
    let screen = rlord_core::agents::strip_ansi(&tmux::capture_pane_id_ansi(&pane).ok()?);
    Some(if rlord_core::agents::claude::compacting_shown(&screen) {
        Screen::Compacting
    } else if Agent::Claude.at_prompt(&screen) {
        Screen::Idle
    } else {
        Screen::Other
    })
}

/// Annotate list rows with `compacting`: true while rlord holds the
/// session's messages for a compaction it asked for, else null.
pub fn annotate(d: &Daemon, rows: &mut [Value]) {
    let ids = running_ids(&d.db()).unwrap_or_default();
    for row in rows {
        let on = row["id"].as_str().is_some_and(|id| ids.contains(id));
        row["compacting"] = if on { json!(true) } else { Value::Null };
    }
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
        send::forget_typed(&id);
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
        // No pane: not while a gated test has `rlord_c1` up.
        let _serial = crate::TMUX_TESTS.lock().unwrap_or_else(|e| e.into_inner());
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
        // Every typing path waits too (a resume after a usage limit types
        // through `type_message`): held before any pane is looked at.
        let r = send::type_message(&d, &s, "continue", Some(Source::Resume)).unwrap();
        assert!(
            matches!(&r, Typed::NotNow(why) if why.text.contains("compacting")),
            "{r:?}"
        );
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
        let none = Signs::default();
        let seen = Signs { seen: true, ..none };
        let entry = |at: i64, start_signal: bool, started: bool| json!({"at": at, "start_signal": start_signal, "started": started});
        let fresh = entry(now - 1_000, true, false);
        assert_eq!(check(&fresh, Some(&s), now, none), Check::Wait);
        assert_eq!(
            check(&fresh, Some(&s), now, seen),
            Check::Done("transcript")
        );
        // No sign it started, where the agent gives one.
        let quiet = entry(now - START_WAIT_MS - 1, true, false);
        assert!(matches!(
            check(&quiet, Some(&s), now, none),
            Check::GiveUp(_)
        ));
        let started = entry(now - START_WAIT_MS - 1, true, true);
        assert_eq!(check(&started, Some(&s), now, none), Check::Wait);
        // No start sign to wait for (Codex): released sooner.
        let codex = entry(now - START_WAIT_MS - 1, false, false);
        assert_eq!(check(&codex, Some(&s), now, none), Check::Wait);
        let codex = entry(now - UNCONFIRMED_WAIT_MS - 1, false, false);
        assert!(
            matches!(check(&codex, Some(&s), now, none), Check::GiveUp(w) if w.contains("3 minutes"))
        );
        // Started, but never seen over.
        let old = entry(now - DONE_WAIT_MS - 1, true, true);
        assert!(matches!(check(&old, Some(&s), now, none), Check::GiveUp(_)));
        // Restarted (another process in its pane), hit a usage limit, or
        // its screen at its prompt a while (Claude: cancelled after
        // `PreCompact`; before it, sooner: not started).
        let going = entry(now - 1_000, true, true);
        let idle = |ms: i64| Signs {
            idle_ms: ms,
            ..none
        };
        assert_eq!(
            check(&going, Some(&s), now, idle(SCREEN_IDLE_MS)),
            Check::Wait
        );
        assert!(matches!(
            check(&going, Some(&s), now, idle(SCREEN_IDLE_MS + 1)),
            Check::GiveUp(_)
        ));
        assert_eq!(
            check(&fresh, Some(&s), now, idle(NOT_STARTED_IDLE_MS)),
            Check::Wait
        );
        assert!(matches!(
            check(&fresh, Some(&s), now, idle(NOT_STARTED_IDLE_MS + 1)),
            Check::GiveUp(w) if w.starts_with("not started")
        ));
        for signs in [
            Signs {
                restarted: true,
                ..none
            },
            Signs {
                limited: true,
                ..none
            },
        ] {
            assert!(matches!(
                check(&fresh, Some(&s), now, signs),
                Check::GiveUp(_)
            ));
        }
        // A give-up on time or a limit waits while Claude's screen still
        // shows it compacting, up to `HOLD_MAX_MS`; a restart doesn't.
        let spinning = Signs {
            compacting: true,
            ..none
        };
        assert_eq!(check(&old, Some(&s), now, spinning), Check::Wait);
        let limited = Signs {
            limited: true,
            ..spinning
        };
        assert_eq!(check(&fresh, Some(&s), now, limited), Check::Wait);
        let ancient = entry(now - HOLD_MAX_MS - 1, true, true);
        assert!(matches!(
            check(&ancient, Some(&s), now, spinning),
            Check::GiveUp(_)
        ));
        let restarted = Signs {
            restarted: true,
            ..spinning
        };
        assert!(matches!(
            check(&fresh, Some(&s), now, restarted),
            Check::GiveUp(_)
        ));
        // The session stopped, errored, is restarting, was archived or is
        // gone.
        for st in [Status::Stopped, Status::Error, Status::Starting] {
            s.status = st;
            assert!(matches!(
                check(&fresh, Some(&s), now, seen),
                Check::GiveUp(_)
            ));
        }
        s.status = Status::Idle;
        s.archived_at = Some(1);
        assert!(matches!(
            check(&fresh, Some(&s), now, none),
            Check::GiveUp(_)
        ));
        assert!(matches!(check(&fresh, None, now, none), Check::GiveUp(_)));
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
        // Shorter than at the last look: rewritten. Its old lines aren't
        // this compaction's: read on from its new end.
        let boundary = "{\"type\":\"system\",\"subtype\":\"compact_boundary\"}\n";
        std::fs::write(&p, boundary).unwrap();
        assert_eq!(scan(&p, 10_000, marks), (false, boundary.len() as u64));
        // More than `READ_MAX` appended since: its tail is read (where the
        // compaction's lines are), and the next look goes on from its end.
        let filler = format!("{{\"pad\":\"{}\"}}\n", "x".repeat(READ_MAX as usize));
        std::fs::write(&p, format!("{filler}{boundary}")).unwrap();
        let len = std::fs::metadata(&p).unwrap().len();
        assert_eq!(scan(&p, 0, marks), (true, len));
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
        hook("SessionStart", json!({"source": "compact"}));
        assert!(!running(&db, &id).unwrap());
        // Another start (a new process, a resume, a clear): given up.
        begin(
            &db,
            &id,
            &json!({"at": now_ms(), "start_signal": true, "started": true}),
        )
        .unwrap();
        hook("SessionStart", json!({"source": "resume"}));
        assert!(!running(&db, &id).unwrap());
        let events = db.list_events(&id, 20).unwrap();
        assert!(
            events.iter().any(|e| e.kind == "compact_failed"),
            "{events:?}"
        );
        // Started, then cancelled (Esc) or failed: the session goes on
        // (a prompt, a Stop, a StopFailure) and that ends it.
        for event in ["UserPromptSubmit", "Stop", "StopFailure"] {
            begin(
                &db,
                &id,
                &json!({"at": now_ms(), "start_signal": true, "started": true}),
            )
            .unwrap();
            hook(event, json!({}));
            assert!(!running(&db, &id).unwrap(), "{event}");
        }
    }

    /// The tick acts only on the request it looked at: one that ended and
    /// was asked again meanwhile is left alone.
    #[test]
    fn the_tick_ends_only_the_request_it_looked_at() {
        let db = Db::open_in_memory().unwrap();
        insert(&db, "claude", "");
        begin(
            &db,
            "c1",
            &json!({"at": 5, "transcript": "/x", "offset": 0}),
        )
        .unwrap();
        // (Looked at `at` 4: a request since.)
        assert!(!end(&db, "c1", Some(4), "compact_failed", json!({}), 10).unwrap());
        assert!(running(&db, "c1").unwrap());
        assert!(end(&db, "c1", Some(5), "compact_failed", json!({}), 10).unwrap());
        assert!(!running(&db, "c1").unwrap());
    }

    /// A record without a readable `at` is ended (it would hold messages
    /// forever), and one session's trouble doesn't stop the others.
    #[test]
    fn the_tick_ends_an_unreadable_record() {
        let d = daemon("claude", "", Status::Idle);
        begin(&d.db(), "c1", &json!({"via": "typed"})).unwrap();
        begin(&d.db(), "gone", &json!({"at": now_ms()})).unwrap();
        tick(&d).unwrap();
        assert!(!running(&d.db(), "c1").unwrap());
        assert!(!running(&d.db(), "gone").unwrap());
        let events = d.db().list_events("c1", 10).unwrap();
        assert!(
            events.iter().any(|e| e.kind == "compact_failed"),
            "{events:?}"
        );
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
        let _serial = crate::TMUX_TESTS.lock().unwrap_or_else(|e| e.into_inner());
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

    /// Asking the agent fails after the record and `then` went in (an
    /// OpenCode session whose own id isn't known yet: refused before any
    /// server is touched): both are taken back, only this request's
    /// `then` (an earlier message with the same words stays), and nothing
    /// hangs on the DB. Gated: `RLORD_TMUX_TESTS=1 cargo test`.
    #[test]
    fn a_start_that_fails_takes_back_its_then() {
        use rlord_core::tmux;
        if std::env::var("RLORD_TMUX_TESTS").as_deref() != Ok("1") {
            return;
        }
        // Safety: test process only; the daemon never sets this.
        let _serial = crate::TMUX_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("RLORD_TMUX_SOCKET", "rlord-test-compact");
        let tx = |args: &[&str]| tmux::command().args(args).output().unwrap();
        tx(&["kill-server"]);
        tmux::new_session("rlord_c1", "/tmp", "stty -echo; exec cat").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let d = daemon("opencode", "", Status::Idle);
        let earlier = json!({"text": "and the footer", "context": null});
        send::queue(&d.db(), "c1", &earlier).unwrap();
        let e = compact(&d, &json!({"ref": "c1", "then": "and the footer"})).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("not compacted") && e.contains("isn't known"),
            "{e}"
        );
        assert!(!running(&d.db(), "c1").unwrap());
        assert_eq!(send::pending_parts(&d.db(), "c1").unwrap(), vec![earlier]);
        let events = d.db().list_events("c1", 20).unwrap();
        assert!(
            events.iter().any(|e| e.kind == "message_dropped"),
            "{events:?}"
        );
        tmux::kill_session("rlord_c1").unwrap();
        tx(&["kill-server"]);
    }
}
