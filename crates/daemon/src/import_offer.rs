//! The first-run offer to import existing work. While rlord has no
//! sessions besides its overlords (initial setup), the TUI explains import
//! and offers it once. `yes` hands the overlord a fixed request that starts
//! its import flow (`overlord.md` "Importing existing work": it checks
//! which agents have conversations, proposes a list, the user approves).
//! Plain code, no AI: a kv row, the session list and, only once those
//! pass, a bounded existence check of the agents' transcripts
//! (`import::has_conversations`: the scan's own checks for Claude Code
//! and Codex, stopping at the first match). When another session manager
//! lists sessions (Agent Deck), the offer names it; the TUI sends back the
//! manager it showed, and the request then starts the overlord's
//! migration workflow instead.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use rlord_core::import::has_conversations;
use rlord_core::import_sources::{self as sources, Source};
use rlord_core::types::now_ms;

use crate::{ask, overlord, Daemon};

/// kv row: the offer was answered (`yes:<ms>` or `no:<ms>`).
pub(crate) const KV: &str = "setup_import_offer";

/// What the overlord gets on `yes`. Short and agent-neutral: the
/// procedure lives in `overlord.md`.
pub(crate) const REQUEST: &str = "[rlord import request] I'm new to rlord. \
    Import my existing agent sessions: check which agents have conversations \
    rlord doesn't track yet, then propose the list for me to approve.";

/// `REQUEST` when the user has another session manager (`from`): the
/// overlord plans the move with them (`overlord.md` "Moving over from
/// another session manager").
pub(crate) fn request(from: Option<Source>) -> String {
    match from {
        None => REQUEST.to_string(),
        Some(s) => format!(
            "[rlord import request] I'm new to rlord and I've been using {}. \
             Help me move over: use the migration workflow to look at my setup \
             there, propose how to lay it out in rlord, and import what I approve.",
            s.label()
        ),
    }
}

/// The request for an answer's `from` (the manager the offer named).
fn request_for(params: &Value) -> String {
    let from = params["from"].as_str().and_then(|f| {
        Source::ALL
            .iter()
            .copied()
            .find(|s| s.label() == f || s.key() == f)
    });
    request(from)
}

/// The first session manager that lists sessions, if any (its read-only
/// listing, outside any lock).
fn source_with_sessions() -> Option<Source> {
    sources::list(&sources::run_listing)
        .listings
        .into_iter()
        .find(|l| !l.rows.is_empty())
        .map(|l| l.source)
}

/// `setup.import_offer`: `{"offer": true, "from": <manager label|null>}`
/// while it hasn't been answered,
/// rlord has no sessions besides its overlords (archived ones count), and
/// there are Claude Code or Codex conversations to import (OpenCode
/// isn't importable).
pub(crate) fn offer(d: &Daemon) -> Result<Value> {
    offer_with(d, &source_with_sessions, &|| {
        // Only once the cheap gate passed.
        let tracked = d.db().agent_session_ids()?;
        // The window the overlord's flow scans first (`scan_agent_sessions`'s
        // default).
        let since = now_ms() - SINCE_DAYS * 24 * 3_600_000;
        Ok(has_conversations(since, &|id| tracked.contains(id)))
    })
}

/// Matches the 30 days `overlord.md` starts the import with.
const SINCE_DAYS: i64 = 30;

fn offer_with(
    d: &Daemon,
    from: &dyn Fn() -> Option<Source>,
    has_conversations: &dyn Fn() -> Result<bool>,
) -> Result<Value> {
    let initial = {
        let db = d.db();
        // (No overlord, nobody to send it to: asked once there is one.)
        db.kv_get(KV)?.is_none()
            && db.overlord()?.is_some()
            && !db
                .list_sessions(true)?
                .iter()
                .any(|s| !overlord::is_overlord_role(&s.role))
    };
    // The file check runs without the DB lock.
    if !(initial && has_conversations()?) {
        return Ok(json!({"offer": false}));
    }
    Ok(json!({"offer": true, "from": from().map(Source::label)}))
}

/// `setup.import_answer`: `{"answer": "yes"|"no", "from": <the offer's
/// from>}`. Recorded either way, so it isn't asked again; `yes` also sends
/// the overlord `request(from)`: the manager the user was shown, not
/// looked for again. Already answered yes: nothing is sent again.
pub(crate) fn answer(d: &Daemon, params: &Value) -> Result<Value> {
    let a = match params["answer"].as_str() {
        Some(a @ ("yes" | "no")) => a,
        _ => bail!("answer: \"yes\" or \"no\""),
    };
    if d.db().kv_get(KV)?.is_some_and(|v| v.starts_with("yes")) {
        return Ok(json!({"ok": true}));
    }
    // Sent first: if it can't be, nothing is recorded and it's offered
    // again next start.
    if a == "yes" {
        ask::deliver(d, "Your yes to the import offer", &request_for(params))?;
    }
    d.db().kv_set(KV, &format!("{a}:{}", now_ms()))?;
    Ok(json!({"ok": true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlord_core::config::Config;
    use rlord_core::db::Db;

    #[test]
    fn offered_until_answered() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        // No overlord yet: not offered.
        assert_eq!(
            offer_with(&d, &|| None, &|| Ok(true)).unwrap()["offer"],
            false
        );
        // (Nothing to send to: a yes isn't recorded.)
        assert!(answer(&d, &json!({"answer": "yes"})).is_err());
        assert!(d.db().kv_get(KV).unwrap().is_none());
        assert!(answer(&d, &json!({"answer": "maybe"})).is_err());
        // (`no` sends nothing: no overlord, no model call.)
        answer(&d, &json!({"answer": "no"})).unwrap();
        assert_eq!(
            offer_with(&d, &|| None, &|| Ok(true)).unwrap()["offer"],
            false
        );
        assert!(d.db().kv_get(KV).unwrap().unwrap().starts_with("no:"));
    }

    fn row(db: &Db, id: &str, role: &str) {
        db.insert_session(&rlord_core::db::NewSession {
            id,
            name: id,
            agent: "claude",
            agent_session: None,
            project_path: "/p",
            tmux_session: None,
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role,
        })
        .unwrap();
    }

    #[test]
    fn offered_with_only_an_overlord() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        row(&d.db(), "o1", overlord::ROLE);
        assert_eq!(
            offer_with(&d, &|| None, &|| Ok(true)).unwrap()["offer"],
            true
        );
        // Nothing to import: not offered.
        assert_eq!(
            offer_with(&d, &|| None, &|| Ok(false)).unwrap()["offer"],
            false
        );
        // Already answered yes: a second yes sends nothing (no tmux here).
        d.db().kv_set(KV, "yes:1").unwrap();
        answer(&d, &json!({"answer": "yes"})).unwrap();
        d.db().kv_delete(KV).unwrap();
        row(&d.db(), "s1", "");
        assert_eq!(
            offer_with(&d, &|| None, &|| Ok(true)).unwrap()["offer"],
            false
        );
    }

    #[test]
    fn the_request_names_the_overlords_flow() {
        assert!(REQUEST.starts_with("[rlord import request]"));
        assert!(include_str!("overlord.md").contains("[rlord import request]"));
        assert_eq!(request(None), REQUEST);
        let r = request(Some(Source::AgentDeck));
        assert!(r.starts_with("[rlord import request]"), "{r}");
        assert!(
            r.contains("using Agent Deck") && r.contains("migration workflow"),
            "{r}"
        );
        assert!(include_str!("overlord.md").contains("migration workflow"));
        assert!(include_str!("import.md").contains("## Migration workflow"));
    }

    #[test]
    fn the_offer_names_an_installed_session_manager() {
        let d = Daemon::new(Db::open_in_memory().unwrap(), Config::default());
        row(&d.db(), "o1", overlord::ROLE);
        let ad = || Some(Source::AgentDeck);
        let v = offer_with(&d, &ad, &|| Ok(true)).unwrap();
        assert_eq!(v, json!({"offer": true, "from": "Agent Deck"}));
        let v = offer_with(&d, &|| None, &|| Ok(true)).unwrap();
        assert_eq!(v, json!({"offer": true, "from": null}));
        // The answer carries what the user was shown.
        let r = request_for(&json!({"answer": "yes", "from": "Agent Deck"}));
        assert!(r.contains("using Agent Deck"), "{r}");
        assert_eq!(
            request_for(&json!({"answer": "yes", "from": null})),
            REQUEST
        );
        // Not offered: nothing said about it.
        let v = offer_with(&d, &ad, &|| Ok(false)).unwrap();
        assert_eq!(v, json!({"offer": false}));
    }
}
