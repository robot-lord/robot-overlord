//! `session.import_scan`: agent conversations on disk that rlord doesn't
//! track yet (see `rlord_core::import`), each with its session in another
//! session manager the user is moving from, when there is one (names,
//! groups, archive state, whether it runs there now:
//! `rlord_core::import_sources`). Plain code, no AI: the overlord's
//! `rlord-import` subagent decides which are worth importing.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use rlord_core::git;
use rlord_core::import::{add_git_info, explain, scan_all, Candidate, ScanOpts};
use rlord_core::import_sources::{self as sources, Listing};
use rlord_core::types::now_ms;

use crate::methods::{self, p_str, str_list};
use crate::Daemon;

const HOUR_MS: i64 = 3_600_000;

/// Params: `since_days` (default 30; by latest exchange, not start) or
/// `since_hours` (wins when given),
/// `limit` (default 30, max 200), `ids` (only these conversations, any age),
/// `query` (words that must all appear in the folder, branch, title or prompts).
pub fn scan(d: &Daemon, params: &Value) -> Result<Value> {
    // Only the tracked set needs the DB; the file scan runs without the lock.
    let tracked = d.db().agent_session_ids()?;
    // rlord's own Codex sessions still waiting to learn their thread.
    let unbound_codex: Vec<(String, i64)> = d
        .db()
        .list_sessions(false)?
        .into_iter()
        .filter(|s| s.agent == "codex" && s.agent_session.is_none())
        .map(|s| (s.project_path, s.created_at))
        .collect();
    let window_ms = match params["since_hours"].as_i64() {
        Some(h) => h.max(0) * HOUR_MS,
        None => params["since_days"].as_i64().unwrap_or(30).max(0) * 24 * HOUR_MS,
    };
    let limit = params["limit"].as_u64().unwrap_or(30).clamp(1, 200) as usize;
    let words: Vec<String> = params["query"]
        .as_str()
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let only = str_list(params, "ids");
    let opts = ScanOpts {
        since_ms: now_ms() - window_ms,
        // Filter by query before limiting, so the limit counts matches; ids
        // asked for are all looked at.
        limit: if words.is_empty() && only.is_empty() {
            limit
        } else {
            0
        },
        only: only.clone(),
        unbound_codex,
    };
    let mut found = scan_all(&opts, &|id| tracked.contains(id));
    // Asked for by id but not importable at all (judged before query and
    // limit, which only narrow the listing): say why.
    let rejected: Vec<Value> = opts
        .only
        .iter()
        .filter(|id| {
            !found
                .iter()
                .any(|c| c.agent_session.starts_with(id.as_str()))
        })
        .map(|id| {
            let why = explain(id, &|i| tracked.contains(i));
            json!({"id": id, "reason": why})
        })
        .collect();
    if !words.is_empty() {
        found.retain(|c| {
            let hay = [
                Some(c.cwd.as_str()),
                c.branch.as_deref(),
                c.title.as_deref(),
                c.first_prompt.as_deref(),
                c.last_prompt.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        });
    }
    found.truncate(limit);
    found.iter_mut().for_each(add_git_info);
    // Other session managers' listings: run without the DB lock. Not
    // wanted for only resolving an id (`sources: false`).
    let found_in = if params["sources"] == false {
        sources::Found::default()
    } else {
        sources::list(&sources::run_listing)
    };
    let narrow = Narrow {
        only: &only,
        words: &words,
    };
    let mut out = with_sources(
        &found,
        &found_in.listings,
        &|id| tracked.contains(id),
        &narrow,
        now_ms(),
    );
    if !found_in.unreadable.is_empty() {
        out["unreadable"] = found_in
            .unreadable
            .iter()
            .map(|s| json!({"source": s.key(), "label": s.label()}))
            .collect();
    }
    out["rejected"] = json!(rejected);
    Ok(out)
}

/// How many sessions in other managers that match no conversation are
/// listed at most (`unmatched_more` counts the rest).
const UNMATCHED_MAX: usize = 20;

/// A live session with no activity in this many days counts as stale in
/// the setup summary.
const STALE_DAYS: i64 = 30;

/// The scan's own narrowing (`ids`, `query`), applied to the managers'
/// sessions that match no conversation.
struct Narrow<'a> {
    only: &'a [String],
    words: &'a [String],
}

impl Narrow<'_> {
    fn keeps(&self, e: &sources::External) -> bool {
        let id_ok = self.only.is_empty()
            || e.conversation
                .as_deref()
                .is_some_and(|c| self.only.iter().any(|o| c.starts_with(o.as_str())));
        let hay = [&e.title, &e.path, &e.source_group]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        id_ok && self.words.iter().all(|w| hay.contains(w.as_str()))
    }
}

/// The scan's answer: each candidate with its session in another manager
/// (`source`: raw facts, nothing applied), each manager's setup summary
/// (`setup`), and its live sessions that match no candidate, with why.
fn with_sources(
    found: &[Candidate],
    listings: &[Listing],
    tracked: &dyn Fn(&str) -> bool,
    narrow: &Narrow,
    now: i64,
) -> Value {
    let mut out = json!({"count": found.len(), "candidates": found});
    if listings.is_empty() {
        return out;
    }
    let m = sources::match_rows(found, listings, tracked, &|e| narrow.keeps(e));
    // A session's activity: its conversation's, when the scan found it.
    let found_at: std::collections::HashMap<(&str, &str), i64> = m
        .by_candidate
        .iter()
        .zip(found)
        .filter_map(|(e, c)| {
            e.as_ref()
                .map(|e| ((e.source, e.id.as_str()), c.last_active_at))
        })
        .collect();
    let activity = |e: &sources::External| {
        found_at
            .get(&(e.source, e.id.as_str()))
            .copied()
            .or(e.last_activity_ms)
    };
    for (v, e) in out["candidates"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(&m.by_candidate)
    {
        if let Some(e) = e {
            v["source"] = json!(e);
        }
    }
    let setup: Vec<_> = listings
        .iter()
        .map(|l| sources::setup_summary(l, &activity, now, STALE_DAYS))
        .collect();
    let mut unmatched = m.unmatched;
    let more = unmatched.len().saturating_sub(UNMATCHED_MAX);
    unmatched.truncate(UNMATCHED_MAX);
    out["setup"] = json!(setup);
    out["unmatched"] = json!(unmatched);
    if more > 0 {
        out["unmatched_more"] = json!(more);
    }
    if m.already_in_rlord > 0 {
        out["already_in_rlord"] = json!(m.already_in_rlord);
    }
    out
}

/// The conversation's session in another manager, looked up again for the
/// import itself (the listing is reused for a short while, so a batch runs
/// it once). Without the DB lock.
fn source_of(c: &Candidate) -> (Option<sources::External>, Vec<sources::Source>) {
    let f = sources::list(&sources::run_listing);
    (sources::find(&f.listings, c), f.unreadable)
}

/// `session.import`: import one conversation (`agent_session`: its id) as a
/// stopped session. Scanning and recreating a worktree run without the DB
/// lock; only the insert holds it.
pub fn import(d: &Daemon, params: &Value) -> Result<Value> {
    let sid = p_str(params, "agent_session")?.trim().to_string();
    // Optional: the id alone finds the conversation in any importable agent.
    let agent = match params["agent"].as_str().filter(|a| !a.is_empty()) {
        Some(a) => Some(rlord_core::agents::Agent::named(a)?),
        None => None,
    };
    if let Some(a) = agent.filter(|a| !a.importable()) {
        bail!("importing {} conversations isn't supported yet", a.label());
    }
    if sid.len() != 36 {
        bail!("give the full conversation id");
    }
    if let Some(s) = d.db().session_by_agent_session(&sid)? {
        bail!("already in rlord as '{}'", s.name);
    }
    let opts = ScanOpts {
        only: vec![sid.clone()],
        ..Default::default()
    };
    let mut c = scan_all(&opts, &|_| false)
        .into_iter()
        // An `agent` hint that doesn't match is ignored: the id decides.
        .next()
        .ok_or_else(|| {
            let why = explain(&sid, &|_| false);
            anyhow::anyhow!("can't import conversation {sid}: {why}")
        })?;
    add_git_info(&mut c);
    let (ext, unreadable) = source_of(&c);
    let mut recreated = false;
    if !c.dir_exists && c.recreatable && params["recreate_worktree"].as_bool() == Some(true) {
        if let (Some(repo), Some(branch)) = (&c.repo, &c.branch) {
            git::worktree_add(repo, branch, std::path::Path::new(&c.cwd), None)
                .with_context(|| format!("recreating the worktree at {}", c.cwd))?;
            recreated = true;
        }
    }
    finish(&d.db(), &c, params, recreated, ext.as_ref(), &unreadable)
}

/// Add the conversation with exactly the given params: its session in
/// another manager (`ext`) only decides the warning, never its name, tags
/// or archive state (the overlord plans those with the user). One running
/// there, or that may be (`stop_first`), is imported stopped as always,
/// with the command to stop it there; rlord never runs it. A manager that
/// is installed but couldn't be read (`unreadable`) warns too. Warnings
/// add to the import's own (open elsewhere).
fn finish(
    db: &rlord_core::db::Db,
    c: &Candidate,
    params: &Value,
    recreated: bool,
    ext: Option<&sources::External>,
    unreadable: &[sources::Source],
) -> Result<Value> {
    let mut out = methods::import_candidate(db, c, params, recreated)?;
    let mut warnings: Vec<String> = out["warning"]
        .as_str()
        .map(str::to_string)
        .into_iter()
        .collect();
    if let Some(e) = ext {
        if let Some(w) = sources::running_warning(e) {
            warnings.push(w);
            out["running_in"] = json!({"source": e.source, "id": e.id,
                                       "running": e.running, "stop_command": e.stop_first});
        }
    }
    warnings.extend(unreadable.iter().map(|s| sources::unreadable_warning(*s)));
    if !warnings.is_empty() {
        out["warning"] = json!(warnings.join("; "));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlord_core::db::Db;
    use rlord_core::import_sources::{parse_agent_deck, Source};

    const A: &str = "11111111-1111-4111-8111-111111111111";

    /// Made-up `agent-deck list --json -all` rows.
    fn listings() -> Vec<Listing> {
        let json = format!(
            r#"[{{"id": "ad-1", "title": "auth-fix", "path": "/work/app", "group": "work/api",
                  "tool": "claude", "status": "waiting", "profile": "default", "archived": false,
                  "claude_session_id": "{A}"}},
                {{"id": "ad-2", "title": "gem", "path": "/work/x", "group": "misc",
                  "tool": "gemini", "status": "idle", "profile": "default", "archived": false}},
                {{"id": "ad-3", "title": "billing", "path": "/work/b", "group": "work",
                  "tool": "claude", "status": "stopped", "profile": "default", "archived": false,
                  "claude_session_id": "99999999-9999-4999-8999-999999999999"}}]"#
        );
        vec![Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(&json).unwrap(),
        }]
    }

    fn cand(id: &str) -> Candidate {
        Candidate {
            agent: "claude".into(),
            agent_session: id.into(),
            transcript: format!("/t/{id}.jsonl"),
            cwd: "/".into(),
            dir_exists: true,
            repo: None,
            branch: None,
            worktree: false,
            recreatable: false,
            title: None,
            first_prompt: None,
            last_prompt: None,
            last_reply: None,
            pr_url: None,
            entrypoint: None,
            started_at: None,
            last_active_at: 1,
            last_user_at: None,
            last_agent_at: None,
            open_elsewhere: false,
            maybe_held_by_codex_server: false,
            recently_written: false,
        }
    }

    const ALL: Narrow = Narrow {
        only: &[],
        words: &[],
    };

    #[test]
    fn the_scan_carries_each_conversations_session_in_another_manager() {
        let out = with_sources(&[cand(A)], &listings(), &|_| false, &ALL, 10);
        let src = &out["candidates"][0]["source"];
        assert_eq!(src["source"], "agent-deck");
        assert_eq!(src["title"], "auth-fix");
        assert_eq!(src["tag_hint"], json!(["work", "api"]));
        assert_eq!(src["running"], true);
        let setup = &out["setup"][0];
        assert_eq!(setup["source"], "agent-deck");
        assert_eq!(setup["sessions"], 3);
        assert_eq!(setup["max_depth"], 2);
        let un: Vec<&str> = out["unmatched"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["id"].as_str().unwrap())
            .collect();
        assert_eq!(un, ["ad-2", "ad-3"]);
        // Narrowed like the scan: by query words, by ids.
        let words = ["billing".to_string()];
        let q = Narrow {
            only: &[],
            words: &words,
        };
        let q = with_sources(&[], &listings(), &|_| false, &q, 10);
        assert_eq!(q["unmatched"].as_array().unwrap().len(), 1);
        assert_eq!(q["unmatched"][0]["id"], "ad-3");
        let ids = ["9999".to_string()];
        let i = Narrow {
            only: &ids,
            words: &[],
        };
        let i = with_sources(&[], &listings(), &|_| false, &i, 10);
        assert_eq!(i["unmatched"].as_array().unwrap().len(), 1);
        // No manager found: no source keys at all.
        let none = with_sources(&[cand(A)], &[], &|_| false, &ALL, 10);
        assert!(none["candidates"][0]["source"].is_null());
        assert!(none["setup"].is_null() && none["unmatched"].is_null());
    }

    #[test]
    fn nothing_from_another_manager_is_applied_by_itself() {
        let db = Db::open_in_memory().unwrap();
        let e = sources::find(&listings(), &cand(A)).unwrap();
        let out = finish(&db, &cand(A), &json!({}), false, Some(&e), &[]).unwrap();
        let s = db.resolve_ref(out["id"].as_str().unwrap()).unwrap();
        // Not Agent Deck's title, group or archive state: only what's given.
        assert_ne!(s.name, "auth-fix");
        assert!(s.tags.is_empty() && s.archived_at.is_none());
        // Running there: imported stopped, with the command to stop it.
        assert!(out["warning"]
            .as_str()
            .unwrap()
            .contains("still running in Agent Deck"));
        assert_eq!(
            out["running_in"]["stop_command"],
            "agent-deck -p default session stop ad-1"
        );
        // What the overlord passes is applied as given.
        let b = cand("22222222-2222-4222-8222-222222222222");
        let p = json!({"name": "api-auth", "tags": ["work"], "archive": true});
        let out = finish(&db, &b, &p, false, None, &[]).unwrap();
        let s = db.resolve_ref(out["id"].as_str().unwrap()).unwrap();
        assert_eq!(
            (s.name.as_str(), s.tags.as_slice()),
            ("api-auth", &["work".to_string()][..])
        );
        assert!(s.archived_at.is_some() && out["running_in"].is_null());
    }

    #[test]
    fn every_warning_is_kept() {
        let db = Db::open_in_memory().unwrap();
        let e = sources::find(&listings(), &cand(A)).unwrap();
        // Open elsewhere (by its process list) and running in Agent Deck.
        let mut c = cand(A);
        c.open_elsewhere = true;
        let out = finish(&db, &c, &json!({}), false, Some(&e), &[]).unwrap();
        let w = out["warning"].as_str().unwrap();
        assert!(w.contains("may be open elsewhere"), "{w}");
        assert!(w.contains("still running in Agent Deck"), "{w}");
        // Agent Deck installed but unreadable: warned all the same.
        let b = cand("22222222-2222-4222-8222-222222222222");
        let out = finish(&db, &b, &json!({}), false, None, &[Source::AgentDeck]).unwrap();
        assert_eq!(
            out["warning"],
            "Agent Deck couldn't be read: if this conversation runs there, stop it there first"
        );
    }
}
