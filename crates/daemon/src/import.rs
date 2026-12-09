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
    // Other session managers' listings: run without the DB lock.
    let listings = sources::list(&sources::run_listing);
    let mut out = with_sources(&found, &listings, &|id| tracked.contains(id), &only, &words);
    out["rejected"] = json!(rejected);
    Ok(out)
}

/// How many sessions in other managers that match no conversation are
/// listed at most (`unmatched_more` counts the rest).
const UNMATCHED_MAX: usize = 20;

/// The scan's answer: each candidate with its session in another manager
/// (`source`), which managers were found, and their live sessions that
/// match no candidate, with why. `only` / `words` narrow those as they
/// narrowed the scan.
fn with_sources(
    found: &[Candidate],
    listings: &[Listing],
    tracked: &dyn Fn(&str) -> bool,
    only: &[String],
    words: &[String],
) -> Value {
    let m = sources::match_rows(found, listings, tracked);
    let candidates: Vec<Value> = found
        .iter()
        .zip(&m.by_candidate)
        .map(|(c, e)| {
            let mut v = json!(c);
            if let Some(e) = e {
                v["source"] = json!(e);
            }
            v
        })
        .collect();
    let mut unmatched: Vec<_> = m
        .unmatched
        .into_iter()
        .filter(|u| {
            only.is_empty()
                || u.conversation
                    .as_deref()
                    .is_some_and(|c| only.iter().any(|o| c.starts_with(o.as_str())))
        })
        .filter(|u| {
            let row = listings
                .iter()
                .flat_map(|l| &l.rows)
                .find(|r| r.source == u.source && r.id == u.id);
            let hay = row
                .map(|r| {
                    [&r.title, &r.path, &r.source_group]
                        .into_iter()
                        .flatten()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase()
                })
                .unwrap_or_default();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect();
    let more = unmatched.len().saturating_sub(UNMATCHED_MAX);
    unmatched.truncate(UNMATCHED_MAX);
    let found_sources: Vec<Value> = listings
        .iter()
        .map(|l| json!({"source": l.source.key(), "label": l.source.label(), "sessions": l.rows.len()}))
        .collect();
    let mut out = json!({"count": candidates.len(), "candidates": candidates});
    if !found_sources.is_empty() {
        out["sources"] = json!(found_sources);
        out["unmatched"] = json!(unmatched);
        if more > 0 {
            out["unmatched_more"] = json!(more);
        }
        if m.already_in_rlord > 0 {
            out["already_in_rlord"] = json!(m.already_in_rlord);
        }
    }
    out
}

/// The conversation's session in another manager, looked up again for the
/// import itself (the listing is reused for a short while, so a batch runs
/// it once). Without the DB lock.
fn source_of(c: &Candidate) -> Option<sources::External> {
    let listings = sources::list(&sources::run_listing);
    sources::find(&listings, c)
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
    let ext = source_of(&c);
    let mut recreated = false;
    if !c.dir_exists && c.recreatable && params["recreate_worktree"].as_bool() == Some(true) {
        if let (Some(repo), Some(branch)) = (&c.repo, &c.branch) {
            git::worktree_add(repo, branch, std::path::Path::new(&c.cwd), None)
                .with_context(|| format!("recreating the worktree at {}", c.cwd))?;
            recreated = true;
        }
    }
    let params = with_source_defaults(params, ext.as_ref());
    let mut out = methods::import_candidate(&d.db(), &c, &params, recreated)?;
    if let Some(e) = ext.filter(|e| e.running) {
        // Imported stopped, as always: rlord never stops it there.
        out["warning"] = json!(sources::running_warning(&e));
        out["running_in"] = json!({"source": e.source, "id": e.id, "stop_command": e.stop_command});
    }
    Ok(out)
}

/// The import's params with the other manager's name and group filled in
/// where none were given (`rlord import <id>` by hand). The overlord's
/// subagent passes its own.
fn with_source_defaults(params: &Value, ext: Option<&sources::External>) -> Value {
    let mut p = params.clone();
    let Some(e) = ext else { return p };
    let given = |k: &str| match &params[k] {
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => false,
    };
    if !given("name") {
        if let Some(t) = &e.title {
            p["name"] = json!(t);
        }
    }
    if !given("tags") && !given("group") {
        if let Some(g) = &e.group {
            p["group"] = json!(g);
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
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
            cwd: "/work/app".into(),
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

    #[test]
    fn the_scan_carries_each_conversations_session_in_another_manager() {
        let out = with_sources(&[cand(A)], &listings(), &|_| false, &[], &[]);
        let src = &out["candidates"][0]["source"];
        assert_eq!(src["source"], "agent-deck");
        assert_eq!(src["title"], "auth-fix");
        assert_eq!(src["group"], "work-api");
        assert_eq!(src["running"], true);
        assert_eq!(out["sources"][0]["source"], "agent-deck");
        let un: Vec<&str> = out["unmatched"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["id"].as_str().unwrap())
            .collect();
        assert_eq!(un, ["ad-2", "ad-3"]);
        // Narrowed like the scan: by query words, by ids.
        let q = with_sources(&[], &listings(), &|_| false, &[], &["billing".into()]);
        assert_eq!(q["unmatched"].as_array().unwrap().len(), 1);
        assert_eq!(q["unmatched"][0]["id"], "ad-3");
        let i = with_sources(&[], &listings(), &|_| false, &["9999".into()], &[]);
        assert_eq!(i["unmatched"].as_array().unwrap().len(), 1);
        // No manager found: no source keys at all.
        let none = with_sources(&[cand(A)], &[], &|_| false, &[], &[]);
        assert!(none["candidates"][0]["source"].is_null());
        assert!(none["sources"].is_null() && none["unmatched"].is_null());
    }

    #[test]
    fn a_hand_import_takes_the_managers_name_and_group_unless_given() {
        let e = sources::find(&listings(), &cand(A)).unwrap();
        let p = with_source_defaults(&json!({"agent_session": A}), Some(&e));
        assert_eq!(
            (&p["name"], &p["group"]),
            (&json!("auth-fix"), &json!("work-api"))
        );
        let p = with_source_defaults(&json!({"name": "mine", "tags": ["web"]}), Some(&e));
        assert_eq!(p["name"], "mine");
        assert!(p["group"].is_null());
        let p = with_source_defaults(&json!({}), None);
        assert!(p["name"].is_null() && p["group"].is_null());
    }
}
