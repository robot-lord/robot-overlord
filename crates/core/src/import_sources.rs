//! Other session managers the user may be moving from, so an import keeps
//! the names, groups and archive state they gave their sessions there.
//! Plain code, no AI, and read-only: rlord runs each manager's own listing
//! command (with a time limit) and never stops or changes anything in it.
//!
//! Agent Deck is the first source: `agent-deck list --json -all` lists
//! every profile's sessions with the agent's own conversation id
//! (`claude_session_id`, `codex_session_id`) and transcript path. Each
//! row is matched to a conversation the import scan found (by that id,
//! else by transcript path). A manager that isn't installed, fails or
//! prints something unreadable is quietly left out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::agents::Agent;
use crate::import::Candidate;

/// A session manager rlord can read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    AgentDeck,
}

impl Source {
    pub const ALL: &'static [Source] = &[Source::AgentDeck];

    /// Its key in results (`source`).
    pub fn key(self) -> &'static str {
        match self {
            Source::AgentDeck => "agent-deck",
        }
    }

    /// What to call it when talking to the user.
    pub fn label(self) -> &'static str {
        match self {
            Source::AgentDeck => "Agent Deck",
        }
    }

    /// Its command.
    pub fn bin(self) -> &'static str {
        match self {
            Source::AgentDeck => "agent-deck",
        }
    }

    /// The read-only listing: every profile's sessions, as JSON.
    fn list_args(self) -> &'static [&'static str] {
        match self {
            Source::AgentDeck => &["list", "--json", "-all"],
        }
    }

    /// Its sessions from what `list_args` printed. None: unreadable.
    pub fn parse(self, out: &str) -> Option<Vec<External>> {
        match self {
            Source::AgentDeck => parse_agent_deck(out),
        }
    }
}

/// One session in another manager.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct External {
    /// `Source::key`.
    pub source: &'static str,
    /// The manager's own id for it.
    pub id: String,
    /// Its name there.
    pub title: Option<String>,
    pub path: Option<String>,
    /// Its group there, as rlord's group (a tag): see `group_tag`. None
    /// for the manager's catch-all group.
    pub group: Option<String>,
    /// Its group there, as the manager writes it.
    pub source_group: Option<String>,
    /// The agent it runs there (claude, codex, gemini, shell…).
    pub tool: String,
    /// The agent's own conversation id, when the manager knows it.
    pub conversation: Option<String>,
    pub transcript: Option<String>,
    pub archived: bool,
    /// Running there now: its status says so, or a terminal is attached.
    /// Resuming it in rlord at the same time would fork the conversation.
    pub running: bool,
    pub status: Option<String>,
    /// The machine it runs on, when not this one (Agent Deck's `ssh_host`):
    /// its conversation isn't on this machine to import.
    pub host: Option<String>,
    /// The command that stops it there (for the user to run; rlord never
    /// runs it).
    pub stop_command: String,
}

/// Agent Deck's statuses for a session whose agent is (or is about to be)
/// running: `stopped` and `error` are the rest.
const AGENT_DECK_LIVE: &[&str] = &["running", "waiting", "idle", "starting", "queued"];

/// Agent Deck's catch-all group (`DefaultGroupPath`): no group of its own.
const AGENT_DECK_DEFAULT_GROUP: &str = "my-sessions";

/// `agent-deck list --json` rows. Every field but `id` is optional: older
/// versions leave some out (`status` among them).
pub fn parse_agent_deck(out: &str) -> Option<Vec<External>> {
    // Anything printed before the JSON array (a notice) is skipped.
    let start = out.find('[')?;
    let rows: Vec<Value> = serde_json::from_str(out[start..].trim_end()).ok()?;
    let text = |v: &Value, k: &str| {
        v[k].as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Some(
        rows.iter()
            .filter_map(|r| {
                let id = text(r, "id")?;
                let tool = text(r, "tool").unwrap_or_default();
                let status = text(r, "status");
                let viewers = r["viewers"].as_array().is_some_and(|a| !a.is_empty());
                let running = viewers
                    || match &status {
                        Some(s) => AGENT_DECK_LIVE.contains(&s.as_str()),
                        // No status (older versions): a tmux session it names.
                        None => text(r, "tmux_session").is_some(),
                    };
                let conversation = text(r, "claude_session_id")
                    .filter(|_| tool != "codex")
                    .or_else(|| text(r, "codex_session_id"));
                let profile = text(r, "profile").filter(|p| p != "default");
                let stop_command = match profile {
                    Some(p) => format!("agent-deck -p {p} session stop {id}"),
                    None => format!("agent-deck session stop {id}"),
                };
                let source_group = text(r, "group");
                Some(External {
                    source: Source::AgentDeck.key(),
                    title: text(r, "title"),
                    path: text(r, "path"),
                    group: source_group.as_deref().and_then(group_tag),
                    source_group,
                    tool,
                    conversation,
                    transcript: text(r, "transcript_path"),
                    archived: r["archived"].as_bool().unwrap_or(false),
                    running,
                    status,
                    host: text(r, "ssh_host"),
                    stop_command,
                    id,
                })
            })
            .collect(),
    )
}

/// A manager's group path (`work/API Team`) as rlord's group: one tag,
/// lowercase words joined by dashes (`work-api-team`). rlord's groups are
/// flat tags, so the levels are joined. None for nothing left, and for
/// Agent Deck's catch-all `my-sessions`.
pub fn group_tag(path: &str) -> Option<String> {
    let mut parts = Vec::new();
    for seg in path.split('/') {
        let mut s = String::new();
        for ch in seg.trim().chars().flat_map(char::to_lowercase) {
            if ch.is_alphanumeric() {
                s.push(ch);
            } else if matches!(ch, ' ' | '-' | '_' | '.') && !s.ends_with('-') && !s.is_empty() {
                s.push('-');
            }
        }
        let s = s.trim_end_matches('-');
        if !s.is_empty() {
            parts.push(s.to_string());
        }
    }
    let tag = parts.join("-");
    (!tag.is_empty() && tag != AGENT_DECK_DEFAULT_GROUP).then_some(tag)
}

/// One manager's sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub source: Source,
    pub rows: Vec<External>,
}

/// Runs a manager's listing: what it printed, None when it isn't installed
/// or failed. Injectable so tests never run one.
pub type Lister<'a> = &'a dyn Fn(Source) -> Option<String>;

/// Every installed manager's sessions, through `run`. One that is absent,
/// fails or prints something unreadable is left out, quietly.
pub fn list(run: Lister) -> Vec<Listing> {
    Source::ALL
        .iter()
        .filter_map(|&s| {
            let rows = s.parse(&run(s)?)?;
            Some(Listing { source: s, rows })
        })
        .collect()
}

/// How long a manager's listing may take.
const LIMIT: Duration = Duration::from_secs(8);

/// How long a listing is reused: one import of several conversations runs
/// it once, not once each.
const REUSE: Duration = Duration::from_secs(20);

type Cache = HashMap<Source, (Instant, Option<String>)>;
static CACHE: std::sync::LazyLock<Mutex<Cache>> = std::sync::LazyLock::new(Default::default);

/// The real `Lister`: the manager's own read-only listing command, found on
/// PATH or through the login shell, at most `LIMIT`. Reused for `REUSE`.
/// May start the login shell: never call it holding a lock others wait on.
pub fn run_listing(s: Source) -> Option<String> {
    if let Ok(c) = CACHE.lock() {
        if let Some((_, out)) = c.get(&s).filter(|(at, _)| at.elapsed() < REUSE) {
            return out.clone();
        }
    }
    let out = crate::agents::install::resolve(s.bin()).and_then(|bin| run_bin(&bin, s));
    if let Ok(mut c) = CACHE.lock() {
        c.insert(s, (Instant::now(), out.clone()));
    }
    out
}

fn run_bin(bin: &Path, s: Source) -> Option<String> {
    let mut cmd = Command::new(bin);
    crate::agents::scrub_pane_env(cmd.args(s.list_args()))
        .env_remove("TMUX_PANE")
        .stderr(Stdio::null());
    let (st, out) = crate::process::run_to_file(cmd, &std::env::temp_dir(), LIMIT, None).ok()?;
    st.success().then_some(out)
}

/// Why a manager's session isn't among the scan's conversations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unmatched {
    pub source: &'static str,
    pub id: String,
    pub title: Option<String>,
    pub tool: String,
    /// The agent's conversation id, when known: scan it by id to see it.
    pub conversation: Option<String>,
    pub running: bool,
    pub reason: String,
}

/// The scan's conversations matched to the managers' sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matches {
    /// Per candidate (same order): its session in a manager, if any.
    pub by_candidate: Vec<Option<External>>,
    /// Live (not archived) sessions in a manager that match none of them.
    pub unmatched: Vec<Unmatched>,
    /// Sessions whose conversation rlord already has: not listed.
    pub already_in_rlord: usize,
}

/// Match each candidate to a manager's session: by the agent's
/// conversation id, else by transcript path (as written, or both resolved
/// to the same file). Several sessions on one conversation (a fork, a
/// recovered row): a live one first, then a running one. `tracked`: rlord
/// already has that conversation.
pub fn match_rows(
    cands: &[Candidate],
    listings: &[Listing],
    tracked: &dyn Fn(&str) -> bool,
) -> Matches {
    let canon = |p: &str| std::fs::canonicalize(p).ok();
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
    for (i, c) in cands.iter().enumerate() {
        by_id.insert(c.agent_session.as_str(), i);
        by_path.insert(PathBuf::from(&c.transcript), i);
        if let Some(p) = canon(&c.transcript) {
            by_path.insert(p, i);
        }
    }
    let mut out = Matches {
        by_candidate: vec![None; cands.len()],
        ..Default::default()
    };
    let rank = |e: &External| (!e.archived, e.running);
    for l in listings {
        for row in &l.rows {
            let hit = row
                .conversation
                .as_deref()
                .and_then(|id| by_id.get(id))
                .or_else(|| {
                    let t = row.transcript.as_deref()?;
                    by_path
                        .get(Path::new(t))
                        .or_else(|| by_path.get(&canon(t)?))
                })
                .copied();
            if let Some(i) = hit {
                let slot = &mut out.by_candidate[i];
                if slot.as_ref().is_none_or(|e| rank(row) > rank(e)) {
                    *slot = Some(row.clone());
                }
                continue;
            }
            if row.conversation.as_deref().is_some_and(tracked) {
                out.already_in_rlord += 1;
                continue;
            }
            if row.archived {
                continue;
            }
            out.unmatched.push(Unmatched {
                source: row.source,
                id: row.id.clone(),
                title: row.title.clone(),
                tool: row.tool.clone(),
                conversation: row.conversation.clone(),
                running: row.running,
                reason: unmatched_reason(l.source, row),
            });
        }
    }
    out
}

fn unmatched_reason(s: Source, row: &External) -> String {
    if let Some(h) = &row.host {
        return format!("runs on {h}; only this machine's conversations can be imported");
    }
    match Agent::parse(&row.tool) {
        Some(a) if !a.importable() => {
            format!(
                "runs {}; rlord can't import its conversations yet",
                a.label()
            )
        }
        None => format!(
            "runs '{}' in {}; rlord imports only Claude Code and Codex conversations",
            row.tool,
            s.label()
        ),
        Some(_) if row.conversation.is_none() && row.transcript.is_none() => format!(
            "{} doesn't know its conversation id yet (it may never have started)",
            s.label()
        ),
        Some(_) => "not among the scanned conversations: older than the window, past the \
                    limit, or its transcript is gone; scan its conversation id to check"
            .to_string(),
    }
}

/// The manager's session on conversation `agent_session` (or transcript
/// `transcript`), if any: for the import itself, which looks again.
pub fn find(listings: &[Listing], c: &Candidate) -> Option<External> {
    match_rows(std::slice::from_ref(c), listings, &|_| false)
        .by_candidate
        .pop()
        .flatten()
}

/// What to tell the user about importing a conversation that runs in
/// another manager right now.
pub fn running_warning(e: &External) -> String {
    let label = Source::ALL
        .iter()
        .find(|s| s.key() == e.source)
        .map_or(e.source, |s| s.label());
    format!(
        "still running in {label}{}: stop it there first (`{}`), then resume it here; \
         running in both forks the conversation",
        e.title
            .as_deref()
            .map(|t| format!(" as '{t}'"))
            .unwrap_or_default(),
        e.stop_command
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";
    const C: &str = "33333333-3333-4333-8333-333333333333";

    /// Made-up `agent-deck list --json -all` output, in its shape.
    const FIXTURE: &str = r#"[
      {"id": "ad-1", "title": "auth-fix", "path": "/work/app", "group": "work/API Team",
       "tool": "claude", "account": "", "command": "claude", "status": "waiting",
       "status_source": "live", "tmux_session": "agentdeck_auth-fix_1", "profile": "default",
       "created_at": "2026-11-09T16:32:34-08:00", "archived": false,
       "claude_session_id": "11111111-1111-4111-8111-111111111111",
       "transcript_path": "/home/u/.claude/projects/-work-app/11111111-1111-4111-8111-111111111111.jsonl",
       "last_activity_at": "2026-11-10T09:00:00-08:00", "viewers": []},
      {"id": "ad-2", "title": "old-spike", "path": "/work/app", "group": "my-sessions",
       "tool": "claude", "status": "stopped", "profile": "side", "archived": true,
       "transcript_path": "/home/u/.claude/projects/-work-app/22222222-2222-4222-8222-222222222222.jsonl"},
      {"id": "ad-3", "title": "gem", "path": "/work/x", "group": "misc", "tool": "gemini",
       "status": "idle", "profile": "default", "archived": false},
      {"id": "ad-4", "title": "cx", "path": "/work/y", "group": "", "tool": "codex",
       "status": "stopped", "profile": "default", "archived": false,
       "codex_session_id": "33333333-3333-4333-8333-333333333333",
       "viewers": [{"name": "/dev/ttys001", "tty": "/dev/ttys001"}]},
      {"id": "ad-5", "title": "fresh", "path": "/work/z", "tool": "claude",
       "status": "stopped", "profile": "default", "archived": false},
      {"id": "ad-6", "title": "far", "path": "/srv/q", "tool": "claude", "status": "stopped",
       "ssh_host": "devbox", "claude_session_id": "55555555-5555-4555-8555-555555555555"},
      {"title": "no id"}
    ]"#;

    fn cand(id: &str, transcript: &str) -> Candidate {
        Candidate {
            agent: "claude".into(),
            agent_session: id.into(),
            transcript: transcript.into(),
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

    fn listings() -> Vec<Listing> {
        list(&|s| (s == Source::AgentDeck).then(|| FIXTURE.to_string()))
    }

    #[test]
    fn parses_agent_deck_rows() {
        let rows = parse_agent_deck(FIXTURE).unwrap();
        // The row without an id is dropped.
        assert_eq!(rows.len(), 6);
        let r = &rows[0];
        assert_eq!(r.source, "agent-deck");
        assert_eq!(r.title.as_deref(), Some("auth-fix"));
        assert_eq!(r.conversation.as_deref(), Some(A));
        assert_eq!(r.group.as_deref(), Some("work-api-team"));
        assert_eq!(r.source_group.as_deref(), Some("work/API Team"));
        assert!(!r.archived);
        assert_eq!(r.stop_command, "agent-deck session stop ad-1");
        // Another profile: the stop command names it.
        assert_eq!(rows[1].stop_command, "agent-deck -p side session stop ad-2");
        assert!(rows[1].archived);
        // Codex: its own id field.
        assert_eq!(rows[3].conversation.as_deref(), Some(C));
        // A notice before the JSON is skipped; junk is None.
        assert_eq!(
            parse_agent_deck(&format!("update available\n{FIXTURE}"))
                .unwrap()
                .len(),
            6
        );
        assert!(parse_agent_deck("not json").is_none());
        assert!(parse_agent_deck("[{").is_none());
    }

    #[test]
    fn running_there_comes_from_status_viewers_or_tmux() {
        let rows = parse_agent_deck(FIXTURE).unwrap();
        // waiting: running; stopped: not; stopped but someone attached: running.
        assert!(rows[0].running);
        assert!(!rows[1].running);
        assert!(rows[2].running);
        assert!(rows[3].running);
        assert!(!rows[4].running);
        // No status (older Agent Deck): a tmux session says it runs.
        let old = parse_agent_deck(
            r#"[{"id": "o1", "tool": "claude", "tmux_session": "agentdeck_x"},
                {"id": "o2", "tool": "claude"}]"#,
        )
        .unwrap();
        assert!(old[0].running && !old[1].running);
        let w = running_warning(&rows[0]);
        assert!(w.contains("Agent Deck as 'auth-fix'"), "{w}");
        assert!(w.contains("`agent-deck session stop ad-1`"), "{w}");
    }

    #[test]
    fn maps_groups_to_tags() {
        assert_eq!(group_tag("work/API Team").as_deref(), Some("work-api-team"));
        assert_eq!(
            group_tag("clients/acme_corp").as_deref(),
            Some("clients-acme-corp")
        );
        assert_eq!(group_tag("  Infra  ").as_deref(), Some("infra"));
        assert_eq!(group_tag("a//b/").as_deref(), Some("a-b"));
        assert_eq!(group_tag("ops & tools").as_deref(), Some("ops-tools"));
        // Agent Deck's catch-all, and nothing at all: no group.
        assert_eq!(group_tag("my-sessions"), None);
        assert_eq!(group_tag(""), None);
        assert_eq!(group_tag("/ /"), None);
    }

    #[test]
    fn matches_by_conversation_id_and_by_transcript_path() {
        let cands = [
            // Matched by claude_session_id (its transcript path differs).
            cand(A, "/elsewhere/a.jsonl"),
            // ad-2 has no session id: matched by its transcript path.
            cand(B, &format!("/home/u/.claude/projects/-work-app/{B}.jsonl")),
            // In no manager.
            cand("44444444-4444-4444-8444-444444444444", "/x.jsonl"),
        ];
        let m = match_rows(&cands, &listings(), &|_| false);
        assert_eq!(m.by_candidate[0].as_ref().unwrap().id, "ad-1");
        assert_eq!(m.by_candidate[1].as_ref().unwrap().id, "ad-2");
        assert!(m.by_candidate[2].is_none());
        assert_eq!(find(&listings(), &cands[0]).unwrap().id, "ad-1");
        assert!(find(&listings(), &cands[2]).is_none());
    }

    #[test]
    fn matches_a_transcript_path_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let file = real.join(format!("{B}.jsonl"));
        std::fs::write(&file, "").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // The scan saw it through the link; the manager names the real path.
        let c = cand(B, &link.join(format!("{B}.jsonl")).to_string_lossy());
        let l = vec![Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(&format!(
                r#"[{{"id": "ad-9", "tool": "claude", "transcript_path": "{}"}}]"#,
                file.display()
            ))
            .unwrap(),
        }];
        assert_eq!(find(&l, &c).unwrap().id, "ad-9");
    }

    #[test]
    fn a_live_session_wins_over_an_archived_one_on_the_same_conversation() {
        let json = format!(
            r#"[{{"id": "old", "tool": "claude", "archived": true, "claude_session_id": "{A}"}},
               {{"id": "new", "tool": "claude", "archived": false, "claude_session_id": "{A}"}},
               {{"id": "older", "tool": "claude", "archived": true, "claude_session_id": "{A}"}}]"#
        );
        let l = vec![Listing {
            source: Source::AgentDeck,
            rows: parse_agent_deck(&json).unwrap(),
        }];
        let m = match_rows(&[cand(A, "/a.jsonl")], &l, &|_| false);
        assert_eq!(m.by_candidate[0].as_ref().unwrap().id, "new");
    }

    #[test]
    fn unmatched_rows_say_why() {
        // Nothing scanned: every live row is unmatched; archived ones aren't
        // listed; one rlord already tracks is only counted.
        let m = match_rows(&[], &listings(), &|id| id == C);
        let why: Vec<(&str, &str)> = m
            .unmatched
            .iter()
            .map(|u| (u.id.as_str(), u.reason.as_str()))
            .collect();
        assert_eq!(m.already_in_rlord, 1);
        assert_eq!(why.len(), 4, "{why:?}");
        assert_eq!(why[0].0, "ad-1");
        assert!(why[0].1.contains("scan its conversation id"), "{why:?}");
        assert_eq!(why[1].0, "ad-3");
        assert!(why[1].1.contains("'gemini'"), "{why:?}");
        assert_eq!(why[2].0, "ad-5");
        assert!(
            why[2].1.contains("doesn't know its conversation id"),
            "{why:?}"
        );
        assert_eq!(why[3].0, "ad-6");
        assert!(why[3].1.contains("runs on devbox"), "{why:?}");
        assert_eq!(m.unmatched[0].conversation.as_deref(), Some(A));
        assert!(m.unmatched[1].running);
    }

    #[test]
    fn an_absent_or_failing_manager_is_quiet() {
        assert!(list(&|_| None).is_empty());
        assert!(list(&|_| Some("agent-deck: command failed".into())).is_empty());
        assert!(list(&|_| Some(String::new())).is_empty());
        assert!(list(&|_| Some("[{\"id\": \"x\"".into())).is_empty());
        let m = match_rows(&[cand(A, "/a.jsonl")], &list(&|_| None), &|_| false);
        assert_eq!(m.by_candidate, vec![None]);
        assert!(m.unmatched.is_empty());
    }
}
