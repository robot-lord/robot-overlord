//! A worker session's rlord toolset: the overlord's tools (minus a hidden
//! few) and its own look-ups, bound to the session by a token, with only
//! look-ups pre-approved, and `note_workspace` (its own place history,
//! `mcp::PREAPPROVED_WRITES`). Every other tool that changes something
//! goes through the agent's own permission prompt, the same gate a CLI
//! call through its shell gets.
//!
//! - **Token.** Each session (never an overlord) gets a random token at its
//!   start, kept across restarts (kv `session_token:<id>` and the 0600 file
//!   `<data>/sessions/<id>/token`), removed when it is archived. The
//!   daemon maps a token to its session; `sctx.*` takes no session id from
//!   the caller.
//! - **Front ends.** `rlord mcp --session --token-file <p>` (an MCP server
//!   named `rlord_session`, wired into Claude and in-pane Codex at every
//!   start: `wiring`) and `rlord context <tool>` (any agent's shell; the
//!   only way for daemon-mode Codex and OpenCode).
//! - **Three sets** (`mcp.rs`): the session's own look-ups (`tools`,
//!   answered here over its visible set, `visible`), `mcp::WORKER_HIDDEN`
//!   (never listed or callable), `mcp::WORKER_PREAPPROVED` (in the
//!   agent's allow flags); the rest ask. `mcp::worker_tools` is the list.
//! - **Dispatch** (`call`): `self` is the token's session; refusals in
//!   plain code (`refuse`: stopping or messaging itself, acting on an
//!   overlord); the limits (`Limiter`); then `run` or `mcp::call_as` as
//!   this session, so sends, launches, forks, notes and moves are
//!   recorded as its own; a prompting tool leaves a `worker_tool` event.
//! - **Bounds.** Per session 30 calls a minute and 300 an hour; launches
//!   10 an hour per session and 20 for all workers; sends 30 an hour per
//!   session; any answer is at most 16,000 chars.
//!
//! Not a boundary against a process running as the same user (it can read
//! any token file and call the socket): what it gives is attribution, the
//! refusals, and the agent's permission prompt on every action.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use rlord_core::agents::transcript::{clip, transcript_excerpts};
use rlord_core::agents::{codex, Agent};
use rlord_core::db::{ArchivedMode, Db, SessionQuery};
use rlord_core::types::Session;

use crate::overlord::overlords_at;
use crate::Daemon;

/// The MCP server name the session's agent sees.
pub const SERVER: &str = "rlord_session";
/// The pane env var naming the token file (a path, never the token).
pub use rlord_core::agents::TOKEN_ENV;

/// Whether in-pane Codex sessions get the `rlord_session` MCP server
/// (`-c mcp_servers.rlord_session.*`). On since live check V5 passed
/// (Codex 0.169.0, `--no-daemon`: it called `session_brief` with no
/// approval prompt). Daemon-mode sessions still get the CLI line.
pub const CODEX_MCP: bool = true;

/// How in-pane Codex is told which worker tools run unasked
/// (`codex_approvals`). True (the primary form): the server's default is
/// `prompt`, and only the pre-approved tools are named, `approve`, so
/// every other tool, and one added later, asks. False (the
/// fallback, the form checked live on Codex 0.167.2 for the overlord's
/// `confirm_sends`): default `approve`, and `prompt` for each tool that
/// isn't pre-approved. Checked live on Codex 0.169.0: a per-tool `approve`
/// under a `prompt` default runs unasked, and the rest ask.
pub const CODEX_PROMPT_DEFAULT: bool = true;

/// A session's description in look-ups that list many sessions (search,
/// triage, list_sessions): a paragraph, but bounded.
pub(crate) const DESCRIPTION_MAX: usize = 600;
const ANSWER_MAX: usize = 16_000;
const PER_MINUTE: usize = 30;
const PER_HOUR: usize = 300;

fn token_key(id: &str) -> String {
    format!("session_token:{id}")
}

/// `<base>/sessions/<id>/token`.
pub fn token_path(base: &Path, id: &str) -> PathBuf {
    token_in(&crate::context::session_dir(base, id))
}

/// The token file in a session's own folder `dir`.
pub fn token_in(dir: &Path) -> PathBuf {
    dir.join("token")
}

/// Undo what `wiring` made for a session whose launch then failed: its
/// token (file and kv), its MCP config, its recorded look-ups.
pub fn forget(db: &Db, base: &Path, id: &str) {
    let _ = revoke(db, base, id);
    let _ = std::fs::remove_file(mcp_config_path(base, id));
    let _ = db.kv_delete(&kind_key(id));
}

/// `<base>/sessions/<id>/mcp.json` (Claude's `--mcp-config`).
pub fn mcp_config_path(base: &Path, id: &str) -> PathBuf {
    crate::context::session_dir(base, id).join("mcp.json")
}

/// 32 random bytes as hex (two v4 uuids' bytes: the OS's random source).
fn random_hex() -> String {
    [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()]
        .iter()
        .flat_map(|u| *u.as_bytes())
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// The session's token file, made if it has none (or its file is gone):
/// kept across restarts. Returns its path.
pub fn mint(db: &Db, base: &Path, id: &str) -> Result<PathBuf> {
    let path = token_path(base, id);
    let token = match db.kv_get(&token_key(id))? {
        Some(t) if !t.is_empty() => t,
        _ => {
            let t = random_hex();
            db.kv_set(&token_key(id), &t)?;
            t
        }
    };
    let on_disk = std::fs::read_to_string(&path).ok();
    if on_disk.as_deref().map(str::trim) != Some(token.as_str()) {
        rlord_core::private::dir_under(base, &crate::context::session_dir(base, id))?;
        rlord_core::private::write(&path, token.as_bytes())?;
    }
    Ok(path)
}

/// Remove the session's token (archived): its tools stop answering. The
/// next start mints a new one.
pub fn revoke(db: &Db, base: &Path, id: &str) -> Result<()> {
    db.kv_delete(&token_key(id))?;
    match std::fs::remove_file(token_path(base, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Equal, in time that doesn't depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The session a token belongs to. Refused: unknown, archived, overlord.
pub fn resolve(db: &Db, token: &str) -> Result<Session> {
    let token = token.trim();
    if token.len() < 32 {
        bail!("unknown session token");
    }
    let mut found = None;
    for (k, v) in db.kv_prefix("session_token:")? {
        if same(v.as_bytes(), token.as_bytes()) {
            found = Some(k["session_token:".len()..].to_string());
        }
    }
    let id = found.context("unknown session token")?;
    let s = db.resolve_ref(&id).context("unknown session token")?;
    if overlords_at(&s.role, &s.project_path) {
        bail!("not for the overlord");
    }
    if s.archived_at.is_some() {
        bail!("this session is archived");
    }
    Ok(s)
}

fn kind_key(id: &str) -> String {
    format!("session_lookup:{id}")
}

/// How session `s`'s agent can look things up: `mcp` (the
/// `rlord_session` tools: its last start was given them, kv
/// `session_lookup:<id>`), `cli` (`rlord context` only: Codex on its
/// background server, OpenCode, or a start whose wiring failed; not to be
/// relied on inside Codex's sandbox), `none` (an overlord, or no token
/// yet: its next start makes one).
pub fn lookup_kind(db: &Db, base: &Path, s: &Session) -> &'static str {
    if overlords_at(&s.role, &s.project_path) || !token_path(base, &s.id).is_file() {
        return "none";
    }
    match db.kv_get(&kind_key(&s.id)).ok().flatten().as_deref() {
        Some("mcp") => "mcp",
        _ => "cli",
    }
}

/// The flags that give session `id` its tools at a start, and make its
/// token (best effort: a failure is logged and the start has no tools).
/// Claude: `--mcp-config` and `--allowedTools` naming each pre-approved
/// tool (`mcp::WORKER_PREAPPROVED`; in `=` form: both take several
/// values, and the first prompt may follow), so every other tool asks.
/// Codex in its pane: `-c mcp_servers.rlord_session.*` with per-tool
/// approvals (`codex_approvals`). Codex on its background server and
/// OpenCode: none (their background names `rlord context`, gated by their
/// shell's permission). Overlords: none, and no token.
pub fn wiring(
    db: &Db,
    base: &Path,
    id: &str,
    agent: Agent,
    role: &str,
    folder: &str,
    daemon: bool,
) -> Vec<String> {
    if overlords_at(role, folder) {
        return Vec::new();
    }
    let token = match mint(db, base, id) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(session = %id, error = %e, "making the session's token");
            let _ = db.kv_delete(&kind_key(id));
            return Vec::new();
        }
    };
    let bin = crate::methods::rlord_bin();
    let socket = rlord_core::paths::socket_path()
        .to_string_lossy()
        .into_owned();
    let args = match wiring_args(
        agent,
        daemon,
        &bin,
        &socket,
        &token,
        &mcp_config_path(base, id),
    ) {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(session = %id, error = %e, "writing the session's MCP config");
            Vec::new()
        }
    };
    // What this start gives it (`lookup_kind`): tools only if it has flags.
    let kind = if args.is_empty() { "cli" } else { "mcp" };
    if let Err(e) = db.kv_set(&kind_key(id), kind) {
        tracing::warn!(session = %id, error = %e, "recording the session's look-ups");
    }
    args
}

/// `rlord mcp --session …` args.
pub fn server_args(socket: &str, token: &Path) -> Vec<String> {
    vec![
        "mcp".into(),
        "--session".into(),
        "--token-file".into(),
        token.to_string_lossy().into_owned(),
        "--socket".into(),
        socket.into(),
    ]
}

/// `wiring`'s flags (writing Claude's config file).
pub fn wiring_args(
    agent: Agent,
    daemon: bool,
    bin: &str,
    socket: &str,
    token: &Path,
    mcp_json: &Path,
) -> Result<Vec<String>> {
    let args = server_args(socket, token);
    Ok(match agent {
        Agent::Claude => {
            let cfg = json!({"mcpServers": {SERVER: {
                "type": "stdio", "command": bin, "args": args}}});
            rlord_core::private::write(mcp_json, serde_json::to_string_pretty(&cfg)?.as_bytes())?;
            vec![
                format!("--mcp-config={}", mcp_json.display()),
                format!("--allowedTools={}", claude_allowed().join(",")),
            ]
        }
        Agent::Codex if !daemon && CODEX_MCP => {
            let q: Vec<String> = args.iter().map(|a| codex::toml_str(a)).collect();
            [
                format!("mcp_servers.{SERVER}.command={}", codex::toml_str(bin)),
                format!("mcp_servers.{SERVER}.args=[{}]", q.join(",")),
            ]
            .into_iter()
            .chain(codex_approvals())
            .flat_map(|kv| ["-c".to_string(), kv])
            .collect()
        }
        Agent::Codex | Agent::OpenCode => Vec::new(),
    })
}

/// Claude's `--allowedTools` entries: each pre-approved worker tool by
/// name, never the whole server (`mcp__rlord_session` would pre-approve
/// every action too).
pub fn claude_allowed() -> Vec<String> {
    crate::mcp::WORKER_PREAPPROVED
        .iter()
        .map(|t| format!("mcp__{SERVER}__{t}"))
        .collect()
}

/// In-pane Codex's approval settings for the worker tools (`-c` values),
/// in the form `CODEX_PROMPT_DEFAULT` picks.
pub fn codex_approvals() -> Vec<String> {
    let mode = |t: &str| {
        if crate::mcp::worker_preapproved(t) {
            "approve"
        } else {
            "prompt"
        }
    };
    let default = if CODEX_PROMPT_DEFAULT {
        "prompt"
    } else {
        "approve"
    };
    std::iter::once(format!(
        "mcp_servers.{SERVER}.default_tools_approval_mode=\"{default}\""
    ))
    // (Under a `prompt` default only the pre-approved need naming; under
    // `approve`, only the tools that ask.)
    .chain(
        crate::mcp::worker_names()
            .iter()
            .filter(|t| (mode(t) == "approve") == CODEX_PROMPT_DEFAULT)
            .map(|t| {
                format!(
                    "mcp_servers.{SERVER}.tools.{t}.approval_mode=\"{}\"",
                    mode(t)
                )
            }),
    )
    .collect()
}

/// The scoped MCP server's `initialize` instructions (`rlord mcp
/// --session`): Claude and in-pane Codex.
pub const SCOPED_INSTRUCTIONS: &str = "rlord tools for this session. Use them for anything to do with rlord sessions (look up, start, fork, message, stop, tag); don't run the `rlord` CLI for that. Look-ups run unasked. Anything that changes a session or the user's screen shows the user a permission prompt first. `self` names your own session. When you start working in another git worktree or switch branch, call `note_workspace` once with that folder (it runs unasked).";

/// The "rlord tools" section of a session's background: what its tools
/// are for and how to call them (MCP, else `rlord context`). `dir`: its
/// own folder (`context::session_dir`). None when it has no token yet.
pub fn lookup_section(dir: &Path) -> Option<String> {
    let token = token_in(dir);
    if !token.is_file() {
        return None;
    }
    let q = |p: &str| rlord_core::tmux::shell_quote(p);
    Some(format!(
        "\n## rlord tools\n\
         rlord's tools work on rlord sessions: look up your brief, related \
         sessions and any session's history; start, fork, message, stop or \
         tag sessions. Use the `{SERVER}` tools for that, not the `rlord` \
         CLI. Look-ups run unasked; anything that changes a session or the \
         user's screen asks the user first. `self` names your own session. \
         When you start working in another git worktree or switch branch, \
         call `note_workspace` once with that folder (as a `{SERVER}` tool \
         it runs unasked). \
         With no `{SERVER}` tools, run `{} context --token-file {} --socket {} \
         help` (each call asks the user). It needs rlord's socket: in a \
         sandbox, run it outside the sandbox (ask to escalate, or run it \
         unsandboxed).\n",
        q(&crate::methods::rlord_bin()),
        q(&token.to_string_lossy()),
        q(&rlord_core::paths::socket_path().to_string_lossy())
    ))
}

// ---- rate limit ----

/// Launches (`create_session`, `fork_session`) an hour per calling
/// session, and for all workers together: a launched session can launch,
/// so a per-session cap alone doesn't bound a chain.
pub const LAUNCHES_PER_HOUR: usize = 10;
pub const LAUNCHES_ALL_PER_HOUR: usize = 20;
/// Messages (`send_to_session`) an hour per calling session.
/// (`resume_after_limit` is the overlord's: hidden from workers.)
pub const SENDS_PER_HOUR: usize = 30;

const LAUNCH_TOOLS: &[&str] = &["create_session", "fork_session"];
const SEND_TOOLS: &[&str] = &["send_to_session"];

/// Each session's recent tool calls, launches and sends, and all
/// workers' launches (one per `Daemon`; in memory).
#[derive(Default)]
pub struct Limiter(Mutex<HashMap<String, VecDeque<Instant>>>);

/// One count a call goes into: its key, its caps, and what it counts.
struct Bucket {
    key: String,
    per_minute: Option<usize>,
    per_hour: usize,
    refusal: String,
}

impl Limiter {
    /// Count a call for `id`; refused over the limits. Ids with no call in
    /// the last hour are dropped.
    pub fn admit(&self, id: &str, now: Instant) -> Result<()> {
        self.admit_call(id, "", now)
    }

    /// Count a call of `tool` for session `id`: every call, and a launch
    /// or a send in its own bucket too. Refused (and counted nowhere) when
    /// any of them is full.
    pub fn admit_call(&self, id: &str, tool: &str, now: Instant) -> Result<()> {
        let hour = Duration::from_secs(3600);
        let mut g = self.0.lock().expect("rate mutex");
        for q in g.values_mut() {
            while q.front().is_some_and(|t| now.duration_since(*t) > hour) {
                q.pop_front();
            }
        }
        g.retain(|_, q| !q.is_empty());
        let mut buckets = vec![Bucket {
            key: id.to_string(),
            per_minute: Some(PER_MINUTE),
            per_hour: PER_HOUR,
            refusal: format!(
                "too many rlord tool calls: at most {PER_MINUTE} a minute and {PER_HOUR} an hour"
            ),
        }];
        if LAUNCH_TOOLS.contains(&tool) {
            buckets.push(Bucket {
                key: format!("launch:{id}"),
                per_minute: None,
                per_hour: LAUNCHES_PER_HOUR,
                refusal: format!(
                    "too many sessions started: at most {LAUNCHES_PER_HOUR} an hour from one session"
                ),
            });
            buckets.push(Bucket {
                key: "launch:*".into(),
                per_minute: None,
                per_hour: LAUNCHES_ALL_PER_HOUR,
                refusal: format!(
                    "too many sessions started by sessions: at most {LAUNCHES_ALL_PER_HOUR} an \
                     hour from all of them together"
                ),
            });
        }
        if SEND_TOOLS.contains(&tool) {
            buckets.push(Bucket {
                key: format!("send:{id}"),
                per_minute: None,
                per_hour: SENDS_PER_HOUR,
                refusal: format!("too many messages: at most {SENDS_PER_HOUR} an hour"),
            });
        }
        for b in &buckets {
            if let Some(q) = g.get(&b.key) {
                if full(q, b, now) {
                    bail!("{}", b.refusal);
                }
            }
        }
        for b in buckets {
            g.entry(b.key).or_default().push_back(now);
        }
        Ok(())
    }

    /// Take back the launch or send `admit_call` counted at `at` for
    /// `tool` (it failed). Every call still counts against the call caps.
    pub fn refund(&self, id: &str, tool: &str, at: Instant) {
        let mut keys = Vec::new();
        if LAUNCH_TOOLS.contains(&tool) {
            keys.push(format!("launch:{id}"));
            keys.push("launch:*".to_string());
        }
        if SEND_TOOLS.contains(&tool) {
            keys.push(format!("send:{id}"));
        }
        let mut g = self.0.lock().expect("rate mutex");
        for k in keys {
            if let Some(q) = g.get_mut(&k) {
                if let Some(i) = q.iter().rposition(|t| *t == at) {
                    q.remove(i);
                }
            }
        }
    }

    #[cfg(test)]
    fn ids(&self) -> usize {
        self.0.lock().expect("rate mutex").len()
    }
}

fn full(q: &VecDeque<Instant>, b: &Bucket, now: Instant) -> bool {
    let last_minute = q
        .iter()
        .filter(|t| now.duration_since(**t) <= Duration::from_secs(60))
        .count();
    b.per_minute.is_some_and(|m| last_minute >= m) || q.len() >= b.per_hour
}

// ---- tools ----

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description,
           "inputSchema": {"type": "object", "properties": properties, "required": required}})
}

/// The session's own look-ups (answered here, `run`). The whole worker
/// list, these first, is `mcp::worker_tools`.
pub fn tools() -> Value {
    let s = |d: &str| json!({"type": "string", "description": d});
    let n = |d: &str| json!({"type": "integer", "description": d});
    let session = "One of your related sessions: its id, id prefix or name (see related_sessions)";
    json!([
        tool("session_brief",
             "Your own session as rlord knows it: name, description, notes, tags, folder, branch, the user's first prompt, the overlord's background notes, and your related sessions. Read it again after a compaction.",
             json!({}), &[]),
        tool("related_sessions",
             "Sessions related to yours (linked by the overlord, a fork, the same repo, or a shared tag), best first, each with what it is about and why it's related.",
             json!({"query": s("Words that must all appear in its name, description, notes, summary, tags or branch"),
                    "limit": n("How many (default 6, at most 10)")}), &[]),
        tool("session_summary",
             "One related session in more detail: description, notes, summary, the user's first and last prompts, and its last reply.",
             json!({"session": s(session)}), &["session"]),
        tool("search_history",
             "Search what sessions said and did: your related sessions (and yours) by default, or every rlord session with `scope: all`. Each hit has a line to pass to read_history.",
             json!({"query": s("Words to look for"),
                    "session": s("Only this session: its id, id prefix or name (with scope related, one of your related sessions); omit to search them all"),
                    "scope": {"type": "string", "enum": ["related", "all"],
                              "description": "related (default): your related sessions and yours; all: every rlord session (never conversations outside rlord)"},
                    "limit": n("How many sessions (default 5, at most 8)")}), &["query"]),
        tool("note_workspace",
             "Tell rlord the folder you are working in now, when you start working in another git worktree or switch branch. rlord uses it to bring this session back in the right place after a restart. Not for files or subfolders: rlord keeps the checkout's top folder. Runs unasked.",
             json!({"path": s("The folder: absolute, or starting with ~"),
                    "branch": s("Optional: the branch you expect there; refused unless it is the one checked out (check it out first)"),
                    "why": s("Optional: one line on what you do there")}), &["path"]),
        tool("read_history",
             "Read a session's conversation: its end, or around a line from search_history. Any rlord session; `transcript` only for a related one.",
             json!({"session": s("The session: its id, id prefix or name"),
                    "line": n("A hit's line; omit for the end of the conversation"),
                    "transcript": s("A hit's transcript, when search_history names one (an older conversation of a related session)"),
                    "before": n("Messages before the line (default 6)"),
                    "after": n("Messages after it (default 14)")}), &["session"]),
    ])
}

/// Names of the tools.
pub fn names() -> Vec<String> {
    tools()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect()
}

/// A visible session and why.
pub struct Seen {
    pub session: Session,
    pub why: &'static str,
    rank: u8,
}

/// `me`'s visible set, best first (linked, same repo, shared tag; then
/// most recently active), itself not included.
pub fn visible(db: &Db, me: &Session) -> Result<Vec<Seen>> {
    let mut linked: HashSet<String> = db.context_links(&me.id)?.into_iter().collect();
    linked.extend(db.context_linkers(&me.id)?);
    linked.extend(me.forked_from.clone());
    let all = db.sessions(&SessionQuery {
        archived: ArchivedMode::All,
        ..Default::default()
    })?;
    let mut out: Vec<Seen> = all
        .into_iter()
        .filter(|s| s.id != me.id)
        .filter(|s| !overlords_at(&s.role, &s.project_path))
        .filter_map(|s| {
            let (rank, why) = if linked.contains(&s.id) || s.forked_from.as_deref() == Some(&me.id)
            {
                (0, "linked")
            } else if me.repo_path.is_some() && s.repo_path == me.repo_path {
                (1, "same repo")
            } else if s.tags.iter().any(|t| me.tags.contains(t)) {
                (2, "same group")
            } else {
                return None;
            };
            Some(Seen {
                session: s,
                why,
                rank,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then(crate::triage::updated_at(&b.session).cmp(&crate::triage::updated_at(&a.session)))
    });
    Ok(out)
}

/// A session `me` can see, by ref (itself included), resolved only among
/// them: its id, else its exact name, else a unique name prefix.
fn pick<'a>(me: &'a Session, seen: &'a [Seen], r: &str) -> Result<&'a Session> {
    let r = r.trim();
    let all: Vec<&Session> = std::iter::once(me)
        .chain(seen.iter().map(|v| &v.session))
        .collect();
    if let Some(s) = all.iter().find(|s| s.id == r) {
        return Ok(s);
    }
    if let Some(s) = all.iter().find(|s| s.name == r) {
        return Ok(s);
    }
    if !r.is_empty() {
        let ids: Vec<&&Session> = all.iter().filter(|s| s.id.starts_with(r)).collect();
        if let [s] = ids.as_slice() {
            return Ok(s);
        }
    }
    let pre: Vec<&&Session> = all
        .iter()
        .filter(|s| !r.is_empty() && s.name.starts_with(r))
        .collect();
    match pre.as_slice() {
        [s] => Ok(s),
        [] => bail!("no such session among those this one can see"),
        many => bail!(
            "'{r}' could be any of {}: give more of the name",
            many.iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn arg<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
    args.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn status_of(s: &Session) -> String {
    if s.archived_at.is_some() {
        "archived".into()
    } else {
        s.status.label().to_string()
    }
}

/// The user's first prompt as rlord stored it: the launch spec's words,
/// else the launch's binding copy (for Codex only the line pointing at
/// its prompt file), else the transcript.
fn first_prompt(d: &Daemon, s: &Session) -> Option<String> {
    let stored = {
        let db = d.db();
        crate::first_prompt::launch_words(&db, &s.id).or_else(|| {
            db.kv_get(&crate::methods::bind_prompt_key(&s.id))
                .ok()
                .flatten()
                .filter(|p| !p.trim().is_empty())
        })
    };
    stored.or_else(|| {
        crate::summary::transcript_of(d, s).and_then(|p| {
            crate::first_prompt::task(&s.id, transcript_excerpts(&p).first_prompt, None)
        })
    })
}

/// Call tool `name` for the session holding `token`: one of
/// `mcp::worker_tools` (else refused), `self` resolved to the token's
/// session, the worker refusals (`refuse`), the limits, then its own
/// look-up (`run`) or the overlord's tool as this session
/// (`mcp::call_as`). A tool that isn't pre-approved leaves a
/// `worker_tool` event once it succeeds. Every answer is `capped`.
pub fn call(d: &Daemon, token: &str, name: &str, args: &Value) -> Result<Value> {
    let me = resolve(&d.db(), token)?;
    if !crate::mcp::worker_names().iter().any(|n| n == name) {
        bail!("{name}: not one of this session's tools");
    }
    let args = with_self(args, &me.id);
    refuse(d, &me, name, &args)?;
    let at = Instant::now();
    d.session_calls.admit_call(&me.id, name, at)?;
    tracing::info!(session = %me.id, tool = name, "session tool call");
    let r = if names().iter().any(|n| n == name) {
        // (Worked out once per call; the DB lock let go before `run`.)
        let seen = visible(&d.db(), &me);
        seen.and_then(|seen| run(d, &me, &seen, name, &args))
    } else {
        let by = crate::mcp::Caller::Session {
            id: me.id.clone(),
            name: me.name.clone(),
        };
        crate::mcp::call_as(d, &by, name, &args)
    };
    // A launch or send that failed doesn't count against its cap.
    let v = r.inspect_err(|_| d.session_calls.refund(&me.id, name, at))?;
    if !crate::mcp::worker_preapproved(name) {
        log_action(d, &me, name, &args, &v);
    }
    Ok(capped(v))
}

/// The keys of `args` that name sessions: `session`, `sessions`,
/// `related`, `add_related`, and `changes[].session`.
const REF_KEYS: &[&str] = &["session", "sessions", "related", "add_related"];

/// `args` with every `self` among its session refs replaced by `me`'s id.
/// (The caller is the token's session: no id is ever taken from the
/// arguments to say who is calling.)
fn with_self(args: &Value, me: &str) -> Value {
    fn swap(v: &mut Value, me: &str) {
        match v {
            Value::String(s) if s.trim() == "self" => *s = me.to_string(),
            Value::Array(a) => a.iter_mut().for_each(|x| swap(x, me)),
            _ => {}
        }
    }
    let mut out = args.clone();
    for k in REF_KEYS {
        if let Some(v) = out.get_mut(*k) {
            swap(v, me);
        }
    }
    if let Some(changes) = out.get_mut("changes").and_then(Value::as_array_mut) {
        for c in changes {
            if let Some(v) = c.get_mut("session") {
                swap(v, me);
            }
        }
    }
    out
}

/// The sessions a call acts on (`session`, `sessions`, `changes[].session`),
/// as given.
fn targets(args: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: &Value| {
        if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            out.push(s.to_string());
        }
    };
    push(&args["session"]);
    for v in args["sessions"].as_array().into_iter().flatten() {
        push(v);
    }
    for c in args["changes"].as_array().into_iter().flatten() {
        push(&c["session"]);
    }
    out
}

/// What a worker may not do, refused in plain code before anything runs:
/// stop, archive or restart itself (`session_action`, or `remote_control`
/// on or off, which restarts it: either would end the turn making the
/// call), message itself, or name an overlord (or a session in an
/// overlord's folder) with any tool, look-ups included.
fn refuse(d: &Daemon, me: &Session, name: &str, args: &Value) -> Result<()> {
    let resolved: Vec<Session> = {
        let db = d.db();
        targets(args)
            .iter()
            .filter_map(|r| db.resolve_ref(r).ok())
            .collect()
    };
    // (Related sessions too: never an overlord's.)
    let related: Vec<Session> = {
        let db = d.db();
        ["related", "add_related"]
            .iter()
            .flat_map(|k| crate::methods::ref_list(args, k))
            .filter_map(|r| db.resolve_ref(&r).ok())
            .collect()
    };
    for s in resolved.iter().chain(&related) {
        if overlords_at(&s.role, &s.project_path) {
            bail!("{name}: not on the overlord's sessions");
        }
    }
    let on_me = resolved.iter().any(|s| s.id == me.id);
    if on_me
        && name == "session_action"
        && matches!(
            args["action"].as_str(),
            Some("stop" | "archive" | "restart")
        )
    {
        bail!(
            "you can't stop, archive or restart your own session (it would end this turn): \
             ask the user"
        );
    }
    // (Turning Remote Control on or off restarts a running session.)
    if on_me && name == "remote_control" && args["on"].is_boolean() {
        bail!(
            "you can't turn Remote Control on or off for your own session (it restarts it \
             and would end this turn): ask the user"
        );
    }
    if on_me && name == "send_to_session" {
        bail!("that is your own session: nothing to send");
    }
    Ok(())
}

/// A worker's action, in the log: a `worker_tool` event on the session it
/// acted on (the new one for `create_session`), else on the caller. Best
/// effort: the action is done either way.
fn log_action(d: &Daemon, me: &Session, name: &str, args: &Value, answer: &Value) {
    let db = d.db();
    let new = answer["id"].as_str().map(str::to_string);
    let named = match targets(args).as_slice() {
        [one] => db.resolve_ref(one).ok().map(|s| s.id),
        _ => None,
    };
    // A fork is logged on its parent and on the fork itself.
    let targets: Vec<Option<String>> = match name {
        "create_session" => vec![new],
        "fork_session" => vec![named, new],
        _ => vec![named],
    };
    for target in targets {
        let on = target.clone().unwrap_or_else(|| me.id.clone());
        let payload = json!({"tool": name, "by": me.id, "by_name": me.name, "target": target});
        if let Err(e) = db.insert_event(
            &on,
            rlord_core::types::now_ms(),
            "worker_tool",
            &payload.to_string(),
        ) {
            tracing::warn!(session = %me.id, error = %e, "logging a session's tool call");
        }
    }
}

/// Any rlord session by ref (`scope: all`), never an overlord's.
fn any_session(d: &Daemon, r: &str) -> Result<Session> {
    let s = d.db().resolve_ref(r)?;
    if overlords_at(&s.role, &s.project_path) {
        bail!("not the overlord's sessions");
    }
    Ok(s)
}

/// An answer at most `ANSWER_MAX` chars (as JSON); a longer one comes
/// back clipped as text.
fn capped(v: Value) -> Value {
    let size = |v: &Value| serde_json::to_string(v).map_or(0, |t| t.chars().count());
    if size(&v) <= ANSWER_MAX {
        return v;
    }
    // Long strings (notes, prompts, snippets) clipped shorter and shorter,
    // then long lists halved: always valid JSON, never cut text.
    let mut max = 4_000;
    let mut out = v;
    loop {
        clip_strings(&mut out, max);
        if size(&out) <= ANSWER_MAX - 20 {
            break;
        }
        if max > 50 {
            max /= 2;
        } else if !halve_lists(&mut out) {
            out = json!({});
            break;
        }
    }
    if let Value::Object(m) = &mut out {
        m.insert("clipped".into(), json!(true));
    }
    out
}

fn clip_strings(v: &mut Value, max: usize) {
    match v {
        Value::String(s) if s.chars().count() > max => *s = clip(s, max),
        Value::Array(a) => a.iter_mut().for_each(|x| clip_strings(x, max)),
        Value::Object(m) => m.values_mut().for_each(|x| clip_strings(x, max)),
        _ => {}
    }
}

/// Halve every list longer than one; false when there was none.
fn halve_lists(v: &mut Value) -> bool {
    match v {
        Value::Array(a) => {
            let mut any = a.len() > 1;
            a.truncate(a.len().div_ceil(2));
            for x in a.iter_mut() {
                any |= halve_lists(x);
            }
            any
        }
        Value::Object(m) => {
            let mut any = false;
            for x in m.values_mut() {
                any |= halve_lists(x);
            }
            any
        }
        _ => false,
    }
}

fn run(d: &Daemon, me: &Session, seen: &[Seen], name: &str, args: &Value) -> Result<Value> {
    match name {
        "session_brief" => {
            let rows = d.db().context_rows(&me.id)?;
            // Where it has worked, newest first (`places`).
            let places: Vec<Value> = d
                .db()
                .places_of(&me.id)?
                .iter()
                .take(4)
                .map(|p| json!({"path": p.path, "branch": p.branch}))
                .collect();
            let related: Vec<Value> = seen
                .iter()
                .filter(|v| v.rank == 0)
                .map(|v| {
                    json!({"name": v.session.name, "id": v.session.id,
                           "status": status_of(&v.session)})
                })
                .collect();
            let notes: Vec<String> = rows
                .iter()
                .filter(|r| r.kind == "note")
                .map(|r| crate::context::clean(r.body.trim()))
                .collect();
            Ok(json!({
                "name": me.name, "id": me.id, "agent": me.agent,
                "description": me.description,
                "notes": clip(&me.notes, 8_000),
                "tags": me.tags,
                "folder": me.project_path, "repo": me.repo_path, "branch": me.branch,
                "places": places,
                "forked_from": me.forked_from_name,
                "first_prompt": first_prompt(d, me).map(|p| clip(&p, 4_000)),
                "background_notes": clip(&notes.join("\n\n"), 8_000),
                "related": related,
            }))
        }
        "note_workspace" => crate::places::note_workspace(d, me, args),
        "related_sessions" => {
            let limit = args["limit"].as_u64().unwrap_or(6).clamp(1, 10) as usize;
            let words: Vec<String> = arg(args, "query")
                .unwrap_or("")
                .split_whitespace()
                .map(str::to_lowercase)
                .collect();
            let rows: Vec<Value> = seen
                .iter()
                .filter(|v| {
                    let s = &v.session;
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        s.name,
                        s.description,
                        s.notes,
                        s.summary,
                        s.tags.join(" "),
                        s.branch.as_deref().unwrap_or("")
                    )
                    .to_lowercase();
                    words.iter().all(|w| hay.contains(w.as_str()))
                })
                .take(limit)
                .map(|v| {
                    let s = &v.session;
                    json!({"name": s.name, "id": s.id, "agent": s.agent,
                           "status": status_of(s), "branch": s.branch, "folder": s.project_path,
                           "description": clip(&s.description, DESCRIPTION_MAX),
                           "notes": clip(&s.notes, 300),
                           "summary": clip(&s.summary, 500),
                           "why": v.why})
                })
                .collect();
            Ok(json!({"count": rows.len(), "sessions": rows}))
        }
        "session_summary" => {
            let r = arg(args, "session").context("session is required")?;
            let s = pick(me, seen, r)?;
            let ex = crate::summary::transcript_of(d, s)
                .map(|p| transcript_excerpts(&p))
                .unwrap_or_default();
            let c = |t: Option<String>| t.map(|t| clip(&t, 500));
            Ok(json!({
                "name": s.name, "id": s.id, "agent": s.agent, "status": status_of(s),
                "folder": s.project_path, "branch": s.branch,
                "description": s.description,
                "notes": clip(&s.notes, 2_000),
                "summary": clip(&s.summary, 3_000),
                "first_prompt": c(first_prompt(d, s)),
                "last_prompt": c(ex.last_prompt),
                "last_reply": c(ex.last_reply),
            }))
        }
        "search_history" => {
            let query = arg(args, "query").context("query is required")?;
            let limit = args["limit"].as_u64().unwrap_or(5).clamp(1, 8);
            // (Never conversations outside rlord: scope `rlord`.)
            let mut p = json!({"query": query, "limit": limit, "scope": "rlord"});
            let mut v = match arg(args, "scope").unwrap_or("related") {
                "related" => {
                    let only: HashSet<String> = seen.iter().map(|v| v.session.id.clone()).collect();
                    // (Not itself: it has its own conversation.)
                    if let Some(r) = arg(args, "session") {
                        p["session"] = json!(pick(me, seen, r)?.id);
                    }
                    crate::search::search_in(d, &p, Some(&only))?
                }
                "all" => {
                    if let Some(r) = arg(args, "session") {
                        p["session"] = json!(any_session(d, r)?.id);
                    }
                    crate::search::search_in(d, &p, None)?
                }
                other => bail!("scope: related or all, not {other}"),
            };
            v["note"] = json!(
                "read_history with a session and a hit's line (and its transcript, when it names one) reads the conversation around it"
            );
            Ok(v)
        }
        "read_history" => {
            let r = arg(args, "session").context("session is required")?;
            // A related session (or itself), else any rlord session, but
            // then only its current conversation.
            let s = match pick(me, seen, r) {
                Ok(s) => s.clone(),
                Err(_) => {
                    if arg(args, "transcript").is_some() {
                        bail!(
                            "a transcript is read only for a session related to yours: \
                             leave it out to read this session's current conversation"
                        );
                    }
                    any_session(d, r)?
                }
            };
            // A hit in an older transcript (before a `/clear`) names it:
            // `read_with` takes only one of that session's own.
            let mut p = json!({"session": s.id});
            if let Some(t) = arg(args, "transcript") {
                p["transcript"] = json!(t);
            }
            for k in ["line", "before", "after"] {
                if let Some(n) = args.get(k).and_then(Value::as_u64) {
                    p[k] = json!(n);
                }
            }
            crate::search::read_with(d, &p, 8_000)
        }
        _ => bail!("{name}: not one of this session's tools"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rlord_core::config::Config;
    use rlord_core::db::NewSession;

    fn add(db: &Db, id: &str, repo: Option<&str>, role: &str) {
        db.insert_session(&NewSession {
            id,
            name: id,
            agent: "claude",
            agent_session: None,
            project_path: &format!("/tmp/rlord-sctx-test/{id}"),
            tmux_session: None,
            launch_spec: "{}",
            created_at: 1,
            repo_path: repo,
            workspace_path: None,
            branch: None,
            role,
        })
        .unwrap();
    }

    fn base(tag: &str) -> PathBuf {
        let b = std::env::temp_dir().join(format!("rlord-sctx-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        b
    }

    fn daemon(tag: &str) -> (std::sync::Arc<Daemon>, PathBuf, String) {
        let db = Db::open_in_memory().unwrap();
        add(&db, "01ME", Some("/r/one"), "");
        add(&db, "01SAMEREPO", Some("/r/one"), "");
        add(&db, "01LINKED", Some("/r/two"), "");
        add(&db, "01TAGGED", Some("/r/three"), "");
        add(&db, "01STRANGER", Some("/r/four"), "");
        add(&db, "01OVER", Some("/r/one"), "overlord");
        db.context_add("01ME", 1, "link", "01LINKED", "overlord")
            .unwrap();
        db.add_tag("01ME", "web").unwrap();
        db.add_tag("01TAGGED", "web").unwrap();
        db.set_notes("01STRANGER", "secret plans").unwrap();
        let b = base(tag);
        let path = mint(&db, &b, "01ME").unwrap();
        let token = std::fs::read_to_string(path).unwrap();
        (Daemon::new(db, Config::default()), b, token)
    }

    #[test]
    fn the_token_is_private_kept_and_revoked() {
        let db = Db::open_in_memory().unwrap();
        add(&db, "01A", None, "");
        let b = base("tok");
        let p = mint(&db, &b, "01A").unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let t = std::fs::read_to_string(&p).unwrap();
        assert_eq!(t.len(), 64);
        // Kept across starts; its file rewritten when gone.
        std::fs::remove_file(&p).unwrap();
        mint(&db, &b, "01A").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), t);
        assert_eq!(resolve(&db, &t).unwrap().id, "01A");
        revoke(&db, &b, "01A").unwrap();
        assert!(!p.exists());
        assert!(resolve(&db, &t).is_err());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn unknown_short_archived_and_overlord_tokens_are_refused() {
        let db = Db::open_in_memory().unwrap();
        add(&db, "01A", None, "");
        add(&db, "01O", None, "overlord");
        let b = base("ref");
        assert!(resolve(&db, "").is_err());
        assert!(resolve(&db, &"0".repeat(64)).is_err());
        let o = std::fs::read_to_string(mint(&db, &b, "01O").unwrap()).unwrap();
        assert!(resolve(&db, &o)
            .unwrap_err()
            .to_string()
            .contains("overlord"));
        let a = std::fs::read_to_string(mint(&db, &b, "01A").unwrap()).unwrap();
        db.set_archived("01A", Some(5)).unwrap();
        assert!(resolve(&db, &a).is_err());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn the_visible_set_is_linked_same_repo_and_same_group_never_overlords() {
        let (d, b, _) = daemon("d1");
        let me = d.db().resolve_ref("01ME").unwrap();
        let seen: Vec<(String, &str)> = visible(&d.db(), &me)
            .unwrap()
            .into_iter()
            .map(|v| (v.session.id, v.why))
            .collect();
        assert_eq!(
            seen,
            [
                ("01LINKED".to_string(), "linked"),
                ("01SAMEREPO".to_string(), "same repo"),
                ("01TAGGED".to_string(), "same group"),
            ]
        );
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn a_session_cannot_read_an_unrelated_one() {
        let (d, b, token) = daemon("d2");
        for (tool, args) in [
            ("session_summary", json!({"session": "01STRANGER"})),
            (
                "search_history",
                json!({"query": "x", "session": "01STRANGER"}),
            ),
            ("session_summary", json!({"session": "01OVER"})),
        ] {
            let e = call(&d, &token, tool, &args).unwrap_err().to_string();
            // (An overlord is refused before its look-up runs.)
            assert!(
                e.contains("can see") || e.contains("overlord's sessions"),
                "{tool}: {e}"
            );
        }
        let r = call(&d, &token, "related_sessions", &json!({})).unwrap();
        assert!(!r.to_string().contains("secret plans"), "{r}");
        assert!(!r.to_string().contains("01OVER"), "{r}");
        let ok = call(
            &d,
            &token,
            "session_summary",
            &json!({"session": "01LINKED"}),
        )
        .unwrap();
        assert_eq!(ok["id"], "01LINKED");
        let brief = call(&d, &token, "session_brief", &json!({})).unwrap();
        assert_eq!(brief["id"], "01ME");
        assert_eq!(brief["related"][0]["id"], "01LINKED");
        assert_eq!(brief["places"], json!([]), "none recorded yet");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// `note_workspace` records a place for the caller only, unasked, and
    /// never for an overlord.
    #[test]
    fn note_workspace_records_its_own_place() {
        let (d, b, token) = daemon("nw");
        let dir = tempfile::tempdir().unwrap();
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        let v = call(
            &d,
            &token,
            "note_workspace",
            &json!({"path": folder, "why": "trying a fix\nsecond line"}),
        )
        .unwrap();
        assert_eq!(v["noted"]["path"], folder.as_str());
        let p = d.db().places_of("01ME").unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(
            (p[0].source.as_str(), p[0].why.as_deref()),
            ("tool", Some("trying a fix"))
        );
        assert!(d.db().places_of("01SAMEREPO").unwrap().is_empty());
        // Refused: not a folder.
        assert!(call(
            &d,
            &token,
            "note_workspace",
            &json!({"path": "/nonexistent/rlord"})
        )
        .is_err());
        // Pre-approved, and not marked read-only.
        assert!(crate::mcp::worker_preapproved("note_workspace"));
        assert!(claude_allowed().contains(&format!("mcp__{SERVER}__note_workspace")));
        // An overlord: refused.
        let over = d.db().resolve_ref("01OVER").unwrap();
        assert!(crate::places::note_workspace(&d, &over, &json!({"path": folder})).is_err());
        // Both instructions name it.
        assert!(SCOPED_INSTRUCTIONS.contains("`note_workspace`"));
        let mine = crate::context::session_dir(&b, "01ME");
        assert!(lookup_section(&mine).unwrap().contains("`note_workspace`"));
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Every hidden tool is neither listed nor callable through a token.
    #[test]
    fn hidden_tools_are_not_listed_or_callable() {
        let (d, b, token) = daemon("d3");
        let listed: Vec<String> = d
            .rpc("sctx.tools", json!({"token": token}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for (name, _) in crate::mcp::WORKER_HIDDEN {
            if !names().iter().any(|n| n == name) {
                assert!(!listed.iter().any(|n| n == name), "{name} is listed");
                let e = call(&d, &token, name, &json!({})).unwrap_err();
                assert!(
                    e.to_string().contains("not one of this session's tools"),
                    "{name}: {e}"
                );
            }
        }
        // The worker's own search_history, once.
        assert_eq!(listed.iter().filter(|n| *n == "search_history").count(), 1);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// A transcript path that isn't the session's own is refused.
    #[test]
    fn a_transcript_must_be_the_sessions_own() {
        let (d, b, token) = daemon("d3t");
        let e = call(
            &d,
            &token,
            "read_history",
            &json!({"session": "01LINKED", "transcript": "/etc/passwd"}),
        )
        .unwrap_err();
        assert!(e.to_string().contains("isn't this session's"), "{e}");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Outside the visible set read_history reads only a session's current
    /// conversation: a transcript is refused.
    #[test]
    fn read_history_outside_the_visible_set_takes_no_transcript() {
        let (d, b, token) = daemon("d3o");
        let e = call(
            &d,
            &token,
            "read_history",
            &json!({"session": "01STRANGER", "transcript": "/etc/passwd"}),
        )
        .unwrap_err();
        assert!(e.to_string().contains("only for a session related"), "{e}");
        // Without one it reaches the session (which has no transcript).
        let e = call(
            &d,
            &token,
            "read_history",
            &json!({"session": "01STRANGER"}),
        )
        .unwrap_err();
        assert!(e.to_string().contains("no transcript on disk"), "{e}");
        // Never an overlord's.
        let e = call(&d, &token, "read_history", &json!({"session": "01OVER"})).unwrap_err();
        assert!(e.to_string().contains("overlord"), "{e}");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// `scope: all` searches every rlord session; the default only the
    /// related ones.
    #[test]
    fn search_history_scope_all_reaches_beyond_the_visible_set() {
        let (d, b, token) = daemon("d3s");
        std::fs::create_dir_all(&b).unwrap();
        let t = b.join("stranger.jsonl");
        let line = json!({"type": "user", "timestamp": "2026-01-01T00:00:00Z",
                          "message": {"role": "user", "content": "the quokkaplan"}});
        std::fs::write(&t, format!("{line}\n")).unwrap();
        d.db()
            .upsert_transcript_source("01STRANGER", &t.to_string_lossy())
            .unwrap();
        let hit = |v: &Value| v.to_string().contains("01STRANGER");
        let related = call(
            &d,
            &token,
            "search_history",
            &json!({"query": "quokkaplan"}),
        )
        .unwrap();
        assert!(!hit(&related), "{related}");
        let all = call(
            &d,
            &token,
            "search_history",
            &json!({"query": "quokkaplan", "scope": "all"}),
        )
        .unwrap();
        assert!(hit(&all), "{all}");
        assert!(all.get("outside_rlord").is_none(), "{all}");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// `self` is the token's session, whoever the arguments say.
    #[test]
    fn self_is_the_tokens_session() {
        let (d, b, token) = daemon("d8");
        let other = {
            let db = d.db();
            std::fs::read_to_string(mint(&db, &b, "01LINKED").unwrap()).unwrap()
        };
        let me = call(&d, &token, "get_session", &json!({"session": "self"})).unwrap();
        assert_eq!(me["id"], "01ME");
        let them = call(&d, &other, "get_session", &json!({"session": "self"})).unwrap();
        assert_eq!(them["id"], "01LINKED");
        // An id in the arguments never says who is calling.
        let brief = call(&d, &other, "session_brief", &json!({"id": "01ME"})).unwrap();
        assert_eq!(brief["id"], "01LINKED");
        let _ = std::fs::remove_dir_all(&b);
    }

    fn events(d: &Daemon, id: &str, kind: &str) -> Vec<Value> {
        d.rpc("session.log", json!({"ref": id, "limit": 100}))
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == kind)
            .cloned()
            .collect()
    }

    #[test]
    fn a_worker_cannot_stop_or_message_itself_or_the_overlord() {
        let (d, b, token) = daemon("d9");
        for (tool, args, why) in [
            (
                "session_action",
                json!({"session": "self", "action": "stop"}),
                "your own",
            ),
            (
                "session_action",
                json!({"session": "01ME", "action": "archive"}),
                "your own",
            ),
            (
                "session_action",
                json!({"session": "self", "action": "restart"}),
                "your own",
            ),
            (
                "send_to_session",
                json!({"session": "self", "text": "hi"}),
                "your own",
            ),
            (
                "send_to_session",
                json!({"session": "01OVER", "text": "hi"}),
                "overlord",
            ),
            (
                "update_session",
                json!({"session": "01OVER", "name": "x"}),
                "overlord",
            ),
            (
                "session_action",
                json!({"session": "01OVER", "action": "stop"}),
                "overlord",
            ),
            (
                "organize",
                json!({"changes": [{"session": "01OVER", "name": "x"}]}),
                "overlord",
            ),
        ] {
            let e = call(&d, &token, tool, &args).unwrap_err().to_string();
            assert!(e.contains(why), "{tool} {args}: {e}");
        }
        for id in ["01ME", "01OVER"] {
            assert!(events(&d, id, "worker_tool").is_empty(), "{id}");
        }
        let _ = std::fs::remove_dir_all(&b);
    }

    /// A launch or send that failed is taken back from its cap.
    #[test]
    fn a_failed_launch_or_send_does_not_count() {
        let l = Limiter::default();
        let mut t = Instant::now();
        for _ in 0..LAUNCHES_PER_HOUR + 2 {
            t += Duration::from_secs(61);
            l.admit_call("01A", "create_session", t).unwrap();
            l.refund("01A", "create_session", t);
        }
        for _ in 0..SENDS_PER_HOUR + 2 {
            t += Duration::from_secs(61);
            l.admit_call("01A", "send_to_session", t).unwrap();
            l.refund("01A", "send_to_session", t);
        }
        // Through a token: a fork that fails (no such session) isn't counted.
        let (d, b, token) = daemon("d14");
        for _ in 0..LAUNCHES_PER_HOUR + 1 {
            let e = call(&d, &token, "fork_session", &json!({"session": "nope"})).unwrap_err();
            assert!(!e.to_string().contains("too many"), "{e}");
        }
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Related sessions never name an overlord's either.
    #[test]
    fn related_refs_never_name_the_overlord() {
        let (d, b, token) = daemon("d15");
        let e = call(
            &d,
            &token,
            "update_session",
            &json!({"session": "01LINKED", "add_related": ["01OVER"]}),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("overlord's sessions"), "{e}");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Turning Remote Control on or off restarts a session: not on itself.
    #[test]
    fn a_worker_cannot_restart_itself_through_remote_control() {
        let (d, b, token) = daemon("d12");
        for on in [true, false] {
            for who in ["self", "01ME"] {
                let e = call(
                    &d,
                    &token,
                    "remote_control",
                    &json!({"session": who, "on": on}),
                )
                .unwrap_err()
                .to_string();
                assert!(e.contains("your own session"), "{who} {on}: {e}");
            }
        }
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Look-ups never name the overlord either.
    #[test]
    fn look_ups_never_name_the_overlord() {
        let (d, b, token) = daemon("d13");
        for tool in ["get_session", "read_screen"] {
            let e = call(&d, &token, tool, &json!({"session": "01OVER"}))
                .unwrap_err()
                .to_string();
            assert!(e.contains("overlord's sessions"), "{tool}: {e}");
        }
        assert!(call(&d, &token, "get_session", &json!({"session": "01LINKED"})).is_ok());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// A worker's action is logged on its target as that session's; a
    /// look-up isn't logged.
    #[test]
    fn worker_actions_are_logged_by_session() {
        let (d, b, token) = daemon("d10");
        call(
            &d,
            &token,
            "update_session",
            &json!({"session": "01LINKED", "description": "the API half"}),
        )
        .unwrap();
        let ev = events(&d, "01LINKED", "worker_tool");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["payload"]["by"], "01ME");
        assert_eq!(ev[0]["payload"]["tool"], "update_session");
        assert_eq!(ev[0]["payload"]["target"], "01LINKED");
        call(&d, &token, "list_sessions", &json!({})).unwrap();
        call(&d, &token, "get_session", &json!({"session": "01LINKED"})).unwrap();
        assert_eq!(events(&d, "01LINKED", "worker_tool").len(), 1);
        assert!(events(&d, "01ME", "worker_tool").is_empty());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Launches: per session, and for all workers together; sends per
    /// session. A refused call is counted nowhere.
    #[test]
    fn launch_and_send_limits_hold() {
        let l = Limiter::default();
        let mut t = Instant::now();
        // (Spread out: the per-minute cap on all calls stays clear.)
        let mut tick = || {
            t += Duration::from_secs(61);
            t
        };
        for _ in 0..LAUNCHES_PER_HOUR {
            l.admit_call("01A", "create_session", tick()).unwrap();
        }
        let e = l.admit_call("01A", "fork_session", tick()).unwrap_err();
        assert!(e.to_string().contains("from one session"), "{e}");
        // Others still can, up to the cap for all of them.
        for _ in 0..LAUNCHES_ALL_PER_HOUR - LAUNCHES_PER_HOUR {
            l.admit_call("01B", "fork_session", tick()).unwrap();
        }
        let e = l.admit_call("01D", "create_session", tick()).unwrap_err();
        assert!(e.to_string().contains("all of them together"), "{e}");
        // Look-ups and other actions are not launches.
        l.admit_call("01D", "update_session", tick()).unwrap();
        let s = Limiter::default();
        let mut t = Instant::now();
        for _ in 0..SENDS_PER_HOUR {
            t += Duration::from_secs(61);
            s.admit_call("01A", "send_to_session", t).unwrap();
        }
        let e = s
            .admit_call("01A", "send_to_session", t + Duration::from_secs(61))
            .unwrap_err();
        assert!(e.to_string().contains("messages"), "{e}");
        s.admit_call("01B", "send_to_session", t).unwrap();
    }

    #[test]
    fn the_rate_limit_holds() {
        let l = Limiter::default();
        let t0 = Instant::now();
        for _ in 0..PER_MINUTE {
            l.admit("01RATE", t0).unwrap();
        }
        assert!(l.admit("01RATE", t0).is_err());
        // A minute on: room again, until the hour's cap.
        let t1 = t0 + Duration::from_secs(61);
        l.admit("01RATE", t1).unwrap();
        // An id idle for an hour is dropped.
        l.admit("01OTHER", t1 + Duration::from_secs(3_700)).unwrap();
        assert_eq!(l.ids(), 1);
    }

    #[test]
    fn answers_are_capped() {
        let v = capped(json!({"notes": "y".repeat(40_000), "name": "s"}));
        assert_eq!(v["clipped"], true);
        assert_eq!(v["name"], "s");
        assert!(v["notes"].as_str().unwrap().len() < 16_000);
        let hits: Vec<Value> = (0..2_000)
            .map(|i| json!({"line": i, "text": "z".repeat(60)}))
            .collect();
        let v = capped(json!({"sessions": [{"hits": hits}]}));
        assert!(serde_json::to_string(&v).unwrap().chars().count() <= ANSWER_MAX);
        assert!(v["sessions"][0]["hits"].as_array().unwrap().len() > 10);
        assert_eq!(capped(json!({"a": 1})), json!({"a": 1}));
    }

    /// A forwarded tool's answer is capped too.
    #[test]
    fn a_forwarded_answer_is_capped() {
        let (d, b, token) = daemon("d11");
        {
            let db = d.db();
            for i in 0..80 {
                let id = format!("01MANY{i:02}");
                add(&db, &id, None, "");
                db.set_description(&id, &"d".repeat(400)).unwrap();
            }
        }
        let v = call(&d, &token, "list_sessions", &json!({})).unwrap();
        assert!(serde_json::to_string(&v).unwrap().chars().count() <= ANSWER_MAX);
        assert_eq!(v["clipped"], true);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn the_background_ends_with_how_to_use_rlord_tools_within_budget() {
        let b = base("look");
        let db = Db::open_in_memory().unwrap();
        add(&db, "01L", None, "");
        let dir = crate::context::session_dir(&b, "01L");
        assert!(lookup_section(&dir).is_none());
        mint(&db, &b, "01L").unwrap();
        let tail = lookup_section(&dir).unwrap();
        assert!(tail.contains("rlord_session") && tail.contains("context --token-file"));
        assert!(tail.contains(" --socket "));
        // Use the tools, not the CLI; actions ask the user.
        assert!(tail.contains("not the `rlord`"), "{tail}");
        assert!(tail.contains("asks the user"), "{tail}");
        // A sandboxed agent (daemon-mode Codex) runs the CLI outside its
        // sandbox: the socket is refused inside.
        assert!(tail.contains("outside the sandbox"), "{tail}");
        let rows: Vec<rlord_core::db::ContextRow> = (0..50)
            .map(|i| rlord_core::db::ContextRow {
                id: i + 1,
                at: 1,
                kind: "note".into(),
                body: "n".repeat(300),
                source: "overlord".into(),
                seen_at: None,
            })
            .collect();
        // The content first; the section if it still fits.
        let text = crate::context::render_as(
            "s",
            crate::context::Header::Worker,
            &rows[..2],
            &[],
            None,
            6_000,
            Some(&tail),
        );
        assert!(text.ends_with(&tail));
        let text = crate::context::render_as(
            "s",
            crate::context::Header::Worker,
            &rows,
            &[],
            None,
            6_000,
            Some(&tail),
        );
        assert!(!text.contains("## rlord tools"));
        assert!(text.chars().count() <= 6_000, "{}", text.chars().count());
        // A budget too small for the section too: it is left out, never
        // over budget.
        let header = crate::context::render_as(
            "s",
            crate::context::Header::Worker,
            &[],
            &[],
            None,
            100_000,
            None,
        )
        .chars()
        .count();
        let t = tail.chars().count();
        let few = &rows[..1];
        let one = crate::context::render_as(
            "s",
            crate::context::Header::Worker,
            few,
            &[],
            None,
            100_000,
            None,
        )
        .chars()
        .count();
        for (budget, fits) in [(one + t - 1, false), (one + t, true)] {
            let text = crate::context::render_as(
                "s",
                crate::context::Header::Worker,
                few,
                &[],
                None,
                budget,
                Some(&tail),
            );
            assert_eq!(text.contains("## rlord tools"), fits, "{budget}");
            assert!(text.chars().count() <= budget, "{budget}");
        }
        // Tight slack: every budget from the header alone up, never over.
        for budget in header..header + t + 300 {
            let text = crate::context::render_as(
                "s",
                crate::context::Header::Worker,
                &rows,
                &[],
                None,
                budget,
                Some(&tail),
            );
            assert!(text.chars().count() <= budget, "{budget}");
        }
        let _ = std::fs::remove_dir_all(&b);
    }

    /// `lookup` reaches the overlord through `mcp::call` without taking
    /// the DB lock twice (it isn't re-entrant: a second lock hangs).
    /// `create_session` and `fork_session` add it through the same
    /// `lookup_of` after their launch (which needs tmux and an agent, so
    /// isn't run here).
    #[test]
    fn get_session_shows_lookup_without_deadlock() {
        let (d, b, _) = daemon("d6");
        let (tx, rx) = std::sync::mpsc::channel();
        let d2 = d.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::mcp::call(
                &d2,
                "get_session",
                &json!({"session": "01ME"}),
            ));
        });
        let r = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("get_session hung (DB lock taken twice?)")
            .unwrap();
        // (Its token is in the test's own folder, not the data dir.)
        assert!(r["lookup"].is_string(), "{r}");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn search_history_leaves_out_the_caller() {
        let (d, b, token) = daemon("d7");
        let e = call(
            &d,
            &token,
            "search_history",
            &json!({"query": "x", "session": "01ME"}),
        )
        .unwrap_err();
        assert!(e.to_string().contains("can see"), "{e}");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn a_failed_launch_forgets_its_token() {
        let b = base("forget");
        let db = Db::open_in_memory().unwrap();
        let folder = "/tmp/rlord-sctx-test/01G";
        assert!(!wiring(&db, &b, "01G", Agent::Claude, "", folder, false).is_empty());
        forget(&db, &b, "01G");
        assert!(!token_path(&b, "01G").exists());
        assert!(!mcp_config_path(&b, "01G").exists());
        assert!(db.kv_get("session_token:01G").unwrap().is_none());
        assert!(db.kv_get("session_lookup:01G").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn the_cli_line_quotes_its_paths() {
        let b = base("quote it");
        let db = Db::open_in_memory().unwrap();
        mint(&db, &b, "01Q").unwrap();
        let tail = lookup_section(&crate::context::session_dir(&b, "01Q")).unwrap();
        let tok = token_path(&b, "01Q").to_string_lossy().into_owned();
        assert!(
            tail.contains(&rlord_core::tmux::shell_quote(&tok)),
            "{tail}"
        );
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn wiring_per_agent() {
        use std::collections::BTreeSet;
        let b = base("wire");
        std::fs::create_dir_all(&b).unwrap();
        let tok = b.join("token");
        let cfg = b.join("mcp.json");
        let pre: BTreeSet<String> = crate::mcp::WORKER_PREAPPROVED
            .iter()
            .map(|t| t.to_string())
            .collect();
        let claude = wiring_args(Agent::Claude, false, "/bin/rlord", "/s", &tok, &cfg).unwrap();
        assert_eq!(claude[0], format!("--mcp-config={}", cfg.display()));
        // Exactly the pre-approved tools, by name; never the whole server.
        let allowed: BTreeSet<String> = claude[1]
            .strip_prefix("--allowedTools=")
            .unwrap()
            .split(',')
            .map(|t| t.strip_prefix("mcp__rlord_session__").unwrap().to_string())
            .collect();
        assert_eq!(allowed, pre);
        assert!(!claude[1]
            .split(',')
            .any(|t| t.ends_with("mcp__rlord_session")));
        let written: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(
            written["mcpServers"]["rlord_session"]["args"][1],
            "--session"
        );
        let codex = wiring_args(Agent::Codex, false, "/bin/rlord", "/s", &tok, &cfg).unwrap();
        if CODEX_MCP {
            assert_eq!(codex[0], "-c");
            assert!(codex[1].starts_with("mcp_servers.rlord_session.command="));
            let values: Vec<&String> = codex.iter().skip(1).step_by(2).collect();
            let mode_of = |tool: &str| {
                let k = format!("mcp_servers.rlord_session.tools.{tool}.approval_mode=");
                values
                    .iter()
                    .find_map(|v| v.strip_prefix(&k).map(str::to_string))
            };
            let default = if CODEX_PROMPT_DEFAULT {
                "\"prompt\""
            } else {
                "\"approve\""
            };
            assert!(values.contains(&&format!(
                "mcp_servers.rlord_session.default_tools_approval_mode={default}"
            )));
            for t in crate::mcp::worker_names() {
                let want = if pre.contains(t) {
                    "\"approve\""
                } else {
                    "\"prompt\""
                };
                match mode_of(t) {
                    Some(m) => assert_eq!(m, want, "{t}"),
                    // (Each form names only the tools that differ from its
                    // default.)
                    None => assert_eq!(pre.contains(t), !CODEX_PROMPT_DEFAULT, "{t}"),
                }
            }
            // The tools that run unasked are exactly the pre-approved.
            let approved: BTreeSet<String> = crate::mcp::worker_names()
                .iter()
                .filter(|t| mode_of(t).map_or(!CODEX_PROMPT_DEFAULT, |m| m == "\"approve\""))
                .cloned()
                .collect();
            assert_eq!(approved, pre);
            for (h, _) in crate::mcp::WORKER_HIDDEN {
                if !names().iter().any(|n| n == h) {
                    assert!(mode_of(h).is_none(), "{h}");
                }
            }
        } else {
            assert!(codex.is_empty());
        }
        assert!(wiring_args(Agent::Codex, true, "/b", "/s", &tok, &cfg)
            .unwrap()
            .is_empty());
        assert!(wiring_args(Agent::OpenCode, false, "/b", "/s", &tok, &cfg)
            .unwrap()
            .is_empty());
        // Overlords: nothing, and no token.
        let db = Db::open_in_memory().unwrap();
        assert!(wiring(&db, &b, "01O", Agent::Claude, "overlord", "/x", false).is_empty());
        assert!(!token_path(&b, "01O").exists());
        // A session in an overlord's folder: the same.
        let folder = crate::overlord::dirs()[0].to_string_lossy().into_owned();
        assert!(wiring(&db, &b, "01F", Agent::Claude, "", &folder, false).is_empty());
        assert!(!token_path(&b, "01F").exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn lookup_kind_says_mcp_cli_or_none() {
        let b = base("kind");
        let db = Db::open_in_memory().unwrap();
        add(&db, "01K", None, "");
        let s = db.resolve_ref("01K").unwrap();
        let folder = s.project_path.clone();
        assert_eq!(lookup_kind(&db, &b, &s), "none");
        // What the last start's wiring gave it.
        let start = |agent, daemon| wiring(&db, &b, "01K", agent, "", &folder, daemon);
        assert!(!start(Agent::Claude, false).is_empty());
        assert_eq!(lookup_kind(&db, &b, &s), "mcp");
        assert!(start(Agent::Codex, true).is_empty());
        assert_eq!(lookup_kind(&db, &b, &s), "cli");
        assert_eq!(!start(Agent::Codex, false).is_empty(), CODEX_MCP);
        let want = if CODEX_MCP { "mcp" } else { "cli" };
        assert_eq!(lookup_kind(&db, &b, &s), want);
        assert!(start(Agent::OpenCode, false).is_empty());
        assert_eq!(lookup_kind(&db, &b, &s), "cli");
        // A token but no recorded start (before 1.3.0's wiring): cli.
        db.kv_delete("session_lookup:01K").unwrap();
        assert_eq!(lookup_kind(&db, &b, &s), "cli");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn refs_resolve_only_among_the_visible() {
        let (d, b, _) = daemon("d4");
        let me = d.db().resolve_ref("01ME").unwrap();
        let seen = visible(&d.db(), &me).unwrap();
        assert_eq!(pick(&me, &seen, "01LINKED").unwrap().id, "01LINKED");
        assert_eq!(pick(&me, &seen, "01ME").unwrap().id, "01ME");
        // A unique prefix of a visible name; one that is ambiguous, or
        // names only sessions outside the set, is refused.
        assert_eq!(pick(&me, &seen, "01LIN").unwrap().id, "01LINKED");
        // A unique id prefix that is no name's prefix.
        {
            let db = d.db();
            db.rename("01LINKED", "web-app").unwrap();
        }
        let seen = visible(&d.db(), &me).unwrap();
        assert_eq!(pick(&me, &seen, "01LINK").unwrap().id, "01LINKED");
        assert_eq!(pick(&me, &seen, "web").unwrap().id, "01LINKED");
        // (01STRANGER is not visible: no clash.)
        assert_eq!(pick(&me, &seen, "01S").unwrap().id, "01SAMEREPO");
        assert_eq!(pick(&me, &seen, "01SA").unwrap().id, "01SAMEREPO");
        assert!(pick(&me, &seen, "01ST").is_err());
        assert!(pick(&me, &seen, "01OV").is_err());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// A hit in a session's older conversation (before a `/clear`) names
    /// its transcript: read_history reads it; a file that isn't one of
    /// that session's is refused.
    #[test]
    fn read_history_reads_a_hit_before_a_clear() {
        let (d, b, token) = daemon("d5");
        let dir = b.join("projects");
        std::fs::create_dir_all(&dir).unwrap();
        let line = |text: &str| {
            json!({"type": "user", "timestamp": "2026-01-01T00:00:00Z",
                   "message": {"role": "user", "content": text}})
            .to_string()
                + "\n"
        };
        let old = dir.join("conv-old.jsonl");
        let new = dir.join("conv-new.jsonl");
        std::fs::write(&old, line("the zebracorn plan")).unwrap();
        std::fs::write(&new, line("after the clear")).unwrap();
        {
            let db = d.db();
            db.upsert_transcript_source("01LINKED", &new.to_string_lossy())
                .unwrap();
            db.insert_event(
                "01LINKED",
                5,
                "fresh_conversation",
                &json!({"from": "conv-old", "to": "conv-new", "reason": "clear"}).to_string(),
            )
            .unwrap();
        }
        let hits = call(&d, &token, "search_history", &json!({"query": "zebracorn"})).unwrap();
        let hit = &hits["sessions"][0]["hits"][0];
        let t = hit["transcript"]
            .as_str()
            .expect("names the older transcript");
        let r = call(
            &d,
            &token,
            "read_history",
            &json!({"session": "01LINKED", "transcript": t, "line": hit["line"]}),
        )
        .unwrap();
        assert!(r.to_string().contains("zebracorn"), "{r}");
        let e = call(
            &d,
            &token,
            "read_history",
            &json!({"session": "01LINKED", "transcript": "/etc/passwd"}),
        )
        .unwrap_err();
        assert!(e.to_string().contains("isn't this session's"), "{e}");
        let _ = std::fs::remove_dir_all(&b);
    }
}
