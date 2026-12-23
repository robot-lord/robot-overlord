//! rlord's MCP tool surface. The protocol itself is spoken by the `rlord mcp`
//! stdio shim; it forwards `tools/list` → `mcp.tools` and `tools/call` →
//! `mcp.call` here. Every tool is a thin mapping onto daemon methods, with
//! parameters whitelisted (internal knobs like `extra_args`/`role` are never
//! reachable from a tool call).

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};

use rlord_core::db::SortMode;
use rlord_core::timefmt::rel_age;
use rlord_core::tmux;

use crate::Daemon;

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
    })
}

fn s(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}
fn b(desc: &str) -> Value {
    json!({"type": "boolean", "description": desc})
}

const SESSION_REF: &str = "Session id, id prefix, or name";
/// A session's `description` field, wherever it is set.
const DESCRIPTION: &str = "A short paragraph, a few sentences: what the session is doing now, \
     where it stands, what's next or what blocks it (not a one-word label)";

/// The tools `rlord mcp` serves without `--overlord`: look-ups that change
/// nothing (no session, tag, view, kv watermark or UI state), start no
/// session, model call or agent CLI. Any session may add this server.
/// Left out though they only read: `get_session_defaults` and
/// `list_agents` (they warm the agent install cache or list models by
/// running agent CLIs), `triage` and `scan_agent_sessions` (overlord
/// upkeep and import prep).
pub const READ_ONLY_TOOLS: &[&str] = &[
    "list_sessions",
    "get_session",
    "read_screen",
    "get_ui_state",
    "search_history",
    "read_history",
    "recall",
    "attention",
    "list_groups",
    "find_repos",
    "keys_list",
];

/// The tools served: all of them for the overlord, else the read-only set.
pub fn tools_for(overlord: bool) -> Value {
    let all = tools();
    if overlord {
        return all;
    }
    Value::Array(
        all.as_array()
            .into_iter()
            .flatten()
            .filter(|t| READ_ONLY_TOOLS.contains(&t["name"].as_str().unwrap_or("")))
            .cloned()
            .collect(),
    )
}

// ---- worker sessions (`session_tools`: `rlord mcp --session`) ----

/// Tools a worker session never sees or calls, each with why. The
/// overlord's versions of `search_history` and `read_history` are here
/// because the session's own (`session_tools::tools`) replace them.
pub const WORKER_HIDDEN: &[(&str, &str)] = &[
    (
        "triage",
        "the overlord's review watermark: a worker moving it hides changes from the overlord",
    ),
    (
        "mark_reviewed",
        "the overlord's review watermark: a worker moving it hides changes from the overlord",
    ),
    ("recall", "searches the overlord's own transcripts"),
    (
        "confirm_setup",
        "answers a form request addressed to the overlord",
    ),
    (
        "confirm_new_session",
        "answers a form request addressed to the overlord",
    ),
    (
        "propose_session",
        "its form's submit is taken as the overlord's proposal",
    ),
    (
        "set_auto_resume",
        "a user setting the overlord changes only on the user's explicit word",
    ),
    (
        "set_list_dividers",
        "the look of the user's own session list, not a session's business",
    ),
    (
        "resume_after_limit",
        "overlord upkeep that fans out to every limited session",
    ),
    (
        "compact_session",
        "throws away detail of another session's context, the overlord's call when it routes work; \
         a worker's own session is mid-turn while it calls, so it can't compact itself",
    ),
    (
        "scan_agent_sessions",
        "the import flow, run by the overlord's import subagent",
    ),
    (
        "import_sessions",
        "the import flow, run by the overlord's import subagent",
    ),
    (
        "search_history",
        "the session's own search_history replaces the overlord's",
    ),
    (
        "read_history",
        "the session's own read_history replaces the overlord's",
    ),
];

/// Worker tools that run without asking (rlord pre-approves them in the
/// agent's flags, `session_tools::wiring_args`): the session's own
/// look-ups, `READ_ONLY_TOOLS` that aren't hidden, two look-ups that
/// run agent CLIs to list models but change nothing the user sees, and
/// the one write in `PREAPPROVED_WRITES`. Every other worker tool goes
/// through the agent's own permission prompt.
pub const WORKER_PREAPPROVED: &[&str] = &[
    "session_brief",
    "note_workspace",
    "related_sessions",
    "session_summary",
    "search_history",
    "read_history",
    "list_sessions",
    "get_session",
    "read_screen",
    "get_ui_state",
    "attention",
    "list_groups",
    "find_repos",
    "keys_list",
    "get_session_defaults",
    "list_agents",
];

/// The pre-approved worker tools that write: `note_workspace` only. It
/// records where the calling session works (its own `session_places`
/// rows, bounded, shown to no one else and touching no other session); a
/// prompt on every worktree change would mean it is never called. A place
/// it notes is used by an automatic restart only inside the session's own
/// repo (`recover`). Not marked read-only to the agent.
pub const PREAPPROVED_WRITES: &[&str] = &["note_workspace"];

/// Descriptions in `tools()` written in the overlord's voice, replaced for
/// workers: (tool, parameter or "" for the tool itself, text).
const WORKER_WORDING: &[(&str, &str, &str)] = &[
    (
        "get_session",
        "",
        "Everything about one session: details, notes, background (notes for its agent and related sessions), recent events, sub-agents, and where it has worked (`places`, newest first).",
    ),
    (
        "get_ui_state",
        "",
        "What the user is looking at: which session their terminal shows, whether the overlord's overlay is open, the list's current and default view.",
    ),
    (
        "goto_session",
        "",
        "Switch the user's terminal to a session. Stopped sessions are resumed first.",
    ),
    ("show_list", "", "Show the user the rlord session list."),
    (
        "open_keys",
        "",
        "Open the key screen on the user's list, optionally at one key. The user presses the new key there: rlord tests it reaches rlord, checks it, and saves it to config.toml when they confirm.",
    ),
    (
        "create_session",
        "",
        "Create and launch a new agent session immediately. It is recorded as started by your session, and linked to it.",
    ),
    (
        "create_session",
        "prompt",
        "What the new session should do, in your words. It is its first prompt, shown as coming from your session, not the user.",
    ),
    (
        "create_session",
        "context",
        "Background from your session, kept apart from the prompt: facts and pointers the new session can't find itself. Shown labelled as your session's, not the user's. At most 8000 characters.",
    ),
    (
        "fork_session",
        "prompt",
        "What the fork should do first, in your words, shown as coming from your session, not the user (optional: without it the fork opens idle at its input)",
    ),
    (
        "fork_session",
        "context",
        "Notes from your session for the fork, as for create_session (optional). The fork already gets the original's background and a note saying what it was forked from.",
    ),
    (
        "send_to_session",
        "",
        "Send a message to another session. rlord frames it as coming from your session, not the user (`context` labelled as your session's), and delivers it the agent's own way: typed in at its idle prompt, or with `when_idle` at the end of its current turn. Answers `sent` (with `via`) or `queued`. A working session, or one that needs the user, is refused unless `when_idle`; stopped, starting, archived and usage-limited ones are refused. rlord never types over a dialog or the user's unsent text: the message is then queued (with `when_idle`) or refused with the reason in `why`.",
    ),
    (
        "send_to_session",
        "text",
        "Your message (no framing: rlord adds it)",
    ),
    (
        "send_to_session",
        "context",
        "Optional: background the session needs to act on this message. Sent with it, labelled as your session's, not the user's",
    ),
    (
        "update_session",
        "add_context",
        "Add a note to the session's background (for its agent, labelled as from your session, not the user's): a fact or pointer it needs. The answer's `background_delivery` says when the agent gets it: next_prompt, next_start, or file_only. At most 8000 characters.",
    ),
];

/// The worker tool list's size cap, in characters of JSON
/// (`the_worker_tool_list_stays_small`).
#[cfg(test)]
const WORKER_LIST_MAX: usize = 32_000;

/// What a worker is told about `session` parameters.
const SELF_NOTE: &str = "; `self` for your own session";

/// Whether worker tool `name` runs without asking.
pub fn worker_preapproved(name: &str) -> bool {
    WORKER_PREAPPROVED.contains(&name)
}

fn hidden_from_workers(name: &str) -> bool {
    WORKER_HIDDEN.iter().any(|(n, _)| *n == name)
}

/// The tools a worker session gets (`sctx.tools`): its own look-ups
/// (`session_tools::tools`), then `tools()` without `WORKER_HIDDEN`, with
/// `WORKER_WORDING` applied, `self` offered on every `session` parameter,
/// and `annotations.readOnlyHint` true exactly for `WORKER_PREAPPROVED`
/// less `PREAPPROVED_WRITES`.
pub fn worker_tools() -> Value {
    // (Built once: every worker's `tools/list` and `rlord context` asks.)
    static TOOLS: std::sync::LazyLock<Value> = std::sync::LazyLock::new(build_worker_tools);
    TOOLS.clone()
}

fn build_worker_tools() -> Value {
    let mut out: Vec<Value> = crate::session_tools::tools()
        .as_array()
        .cloned()
        .unwrap_or_default();
    out.extend(
        tools()
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| !hidden_from_workers(t["name"].as_str().unwrap_or("")))
            .cloned(),
    );
    for t in &mut out {
        let name = t["name"].as_str().unwrap_or("").to_string();
        for (_, param, text) in WORKER_WORDING.iter().filter(|w| w.0 == name) {
            if param.is_empty() {
                t["description"] = json!(text);
            } else {
                t["inputSchema"]["properties"][*param]["description"] = json!(text);
            }
        }
        offer_self(&mut t["inputSchema"]["properties"]);
        let read_only = worker_preapproved(&name) && !PREAPPROVED_WRITES.contains(&name.as_str());
        t["annotations"] = json!({"readOnlyHint": read_only});
    }
    Value::Array(out)
}

/// Append `SELF_NOTE` to every `session` string parameter in `props`
/// (nested ones too: `organize`'s changes).
fn offer_self(props: &mut Value) {
    let Some(m) = props.as_object_mut() else {
        return;
    };
    for (k, v) in m.iter_mut() {
        if k == "session" && v["type"] == "string" {
            let d = v["description"].as_str().unwrap_or("").to_string();
            if !d.contains("`self`") {
                v["description"] = json!(format!("{d}{SELF_NOTE}"));
            }
        }
        if let Some(inner) = v.get_mut("items").and_then(|i| i.get_mut("properties")) {
            offer_self(inner);
        }
    }
}

/// Names of the worker tools (worked out once: every worker call checks
/// them).
pub fn worker_names() -> &'static [String] {
    static NAMES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        worker_tools()
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect()
    });
    &NAMES
}

/// The worker tools that go through the agent's permission prompt.
pub fn worker_prompting() -> Vec<String> {
    worker_names()
        .iter()
        .filter(|n| !worker_preapproved(n))
        .cloned()
        .collect()
}

/// Who is calling a tool: the overlord (`rlord mcp --overlord`), or a
/// worker session through its token (`session_tools::call`). A worker's
/// actions are recorded as that session's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Overlord,
    Session { id: String, name: String },
}

impl Caller {
    /// The session calling, if a worker.
    pub fn session(&self) -> Option<(&str, &str)> {
        match self {
            Caller::Overlord => None,
            Caller::Session { id, name } => Some((id, name)),
        }
    }
}

pub fn tools() -> Value {
    let sort = json!({"type": "string", "enum": ["updated", "user", "state", "created", "name", "usage"],
                      "description": "updated = last message (from the user, the agent, or one you sent it; a resume or status flip alone does not count); user = the user's own last prompt; state = last status change (started, stopped, finished, needs you); shown to the user as last message / last prompt / status change; usage = most used first, by the usage measure (see `usage`)"});
    let usage = json!({"type": "string", "enum": ["turns", "tokens", "context"],
                       "description": "The usage measure: turns (prompts the user typed), tokens (taken in new or written), context (% of the context window in use). Default: the user's configured one."});
    let mut new_session_props = json!({
        "repo": s("Git repo path to work in (see find_repos). Omit to use the configured default repo."),
        "project": s("Plain folder instead of a repo (no worktree)"),
        "name": s("Short display name; also derives the branch"),
        "branch": s("Branch / worktree name (default: derived from name)"),
        "agent": s("Coding agent to run: claude, codex or opencode (default: the configured session agent). Only when the user asks for one."),
        "model": s("Model, one of that agent's (default: the configured model for the agent; see get_session_defaults)"),
        "workspace": b("Give the session its own git worktree (default: configured, normally true)"),
        "prompt": s("The user's words, verbatim: their request as they put it, nothing of yours. It is the session's first prompt. Your notes go in `context`."),
        "context": s("Background from you, kept apart from the user's words: facts and pointers the session can't find itself (answers the user gave you, the right folder or files, a decision). Not new requirements. The session is shown it labelled as yours, not the user's. At most 8000 characters."),
        "related": {"type": "array", "items": {"type": "string"},
                    "description": "Sessions this work builds on (id, id prefix or name; at most 8, and 16 per session in all): listed in its background with their folder, status and description. Not the overlord."},
    });
    new_session_props["prefer"] = json!({"type": "string", "enum": ["local", "remote"],
        "description": "Only with `base`, after a launch refused because that branch's local and remote sides have diverged: the side the user chose"});
    new_session_props["base"] = s("Where a new branch starts. Omit: the user's configured default ([session] base: the latest default branch, or \"head\"). \"latest\": the latest default branch, fetched, whatever the config says. A branch name, or <remote>/<branch> for the remote's: its newest commit, to build on it (refused if the local and remote branch have diverged: ask the user, then pass `prefer`). \"head\": whatever the repo's main checkout has now. Ignored when `branch` already exists or there is no worktree. The answer's `base` says which commit was used.");
    let mut create_props = new_session_props.clone();
    create_props["go"] = b("Switch the user's terminal to the new session (default false)");
    create_props["remote_control"] = b("Turn on Remote Control (continue it from the Claude app) once launched; only when the user asks. Claude Code sessions only.");
    json!([
        tool("list_sessions",
            "List agent sessions with their meta-context (status, model, repo/branch, tags, description, recent activity). Status is one of: working; needs you (blocked mid-turn on the user: a permission prompt or a question); your turn (its turn is over, the next prompt is the user's); background work (its turn is over but background work it started still runs, `async_tasks` subagents, `async_labels` says what: the user is waiting on the agent; it carries on by itself when they finish. Background shells (dev servers, watchers) don't change the status: `async_shells` lists them); stopped; starting; error; limited (the agent stopped on a usage limit: `limited_until` says when it resets, `limit_reset` that the limit just reset and within a minute it can be sent to again (it carries on by itself only if `resume_scheduled`), `resume_scheduled` whether resume_after_limit will pick it up). The overlord itself is not listed.",
            json!({
                "query": s("Search: free words match name/project/tag; status:needs (needs you) status:turn (your turn) status:working status:bg (waiting on background work) status:limited (stopped on a usage limit) folder:gone (its folder is gone) tag:x proj:x agent:x filter"),
                "archived": {"type": "string", "enum": ["live", "only", "all"], "description": "default live"},
                "sort": sort.clone(),
                "usage": usage,
                "reverse": b("Reverse the sort"),
            }), &[]),
        tool("get_session",
            "Everything about one session: details, notes, background (your notes for its agent and related sessions), recent events, sub-agents, the folders it has lived in (`folders`, current first), where it has worked (`places`: checkouts and branches, newest first, `gone` marked), and, when its folder is gone, `folder_recovery` (the ways back for move_session, the default first).",
            json!({"session": s(SESSION_REF)}), &["session"]),
        tool("read_screen",
            "The text currently on a session's terminal (its live pane), last N lines.",
            json!({"session": s(SESSION_REF), "lines": {"type": "integer", "description": "default 60"}}),
            &["session"]),
        tool("get_ui_state",
            "What the user is looking at: which session their terminal shows, whether your overlay is open, the list's current and default view.",
            json!({}), &[]),
        tool("goto_session",
            "Switch the user's terminal to a session (hides your overlay). Stopped sessions are resumed first.",
            json!({"session": s(SESSION_REF)}), &["session"]),
        tool("show_list",
            "Show the user the rlord session list (hides your overlay).",
            json!({}), &[]),
        tool("search_history",
            "Search what sessions said and did: their summaries, descriptions, notes and full transcripts (archived ones too). Returns matching sessions, best first, each with a few short snippets and the transcript line of each. Bounded; plain text search, every word must appear. Not your own conversations: those are `recall`.",
            json!({
                "query": s("Words to find (all must appear in one message)"),
                "session": s("Only this session (id, id prefix, or name): for \"what happened in X?\". The archived overlord-front-desk (the overlord's old front desk) is searched only when named here"),
                "scope": {"type": "string", "enum": ["rlord", "all"], "description": "rlord's sessions (default), or also agent conversations (Claude Code, Codex, OpenCode) started outside rlord"},
                "limit": {"type": "integer", "description": "Sessions to return (default 8)"},
            }), &["query"]),
        tool("read_history",
            "Read a session's conversation around a search_history hit (or its last messages): text only, tool output clipped, about 12k characters at most.",
            json!({
                "session": s(SESSION_REF),
                "transcript": s("A hit's transcript path from search_history: an outside_rlord one (instead of session), or a session's older one (with session)"),
                "line": {"type": "integer", "description": "A hit's line; omit for the last messages"},
                "before": {"type": "integer", "description": "Messages before the line (default 6)"},
                "after": {"type": "integer", "description": "Messages from the line on (default 14)"},
            }), &[]),
        tool("summarize_sessions",
            "Write archive summaries (what each session was for, did, left unfinished) in the background, one cheap model call each. Archiving makes one automatically; use this for sessions archived without one, or to redo one.",
            json!({
                "sessions": {"type": "array", "items": {"type": "string"}, "description": "Session refs (at most 20)"},
                "force": b("Replace an existing summary"),
            }), &["sessions"]),
        tool("keys_list",
            "Every key rlord binds (global keys, the list's keys) as set now, each with what stands in its way: taken (won't work as set) or shadows (rlord takes it from Claude Code, the shell or the user's tmux).",
            json!({}), &[]),
        tool("open_keys",
            "Open the key screen on the user's list (hides your overlay), optionally at one key. The user presses the new key there: rlord tests it reaches rlord, checks it, and saves it to config.toml when they confirm.",
            json!({"key": s("Key id from keys_list (e.g. tmux.back, keys.quit); omit for the whole list")}), &[]),
        tool("set_list_view",
            "Set the session list's tab, filter and sort, optionally save it as the default view, and show it to the user. The list has two tabs: 'sessions' (flat) and 'groups' (sessions by tag: tags are the groups).",
            json!({
                "tab": {"type": "string", "enum": ["sessions", "groups"], "description": "Which tab to show"},
                "group": s("On the groups tab, the group (tag) to open; \"\" = untagged. Implies tab groups."),
                "query": s("Filter text (same syntax as list_sessions query); \"\" clears it"),
                "sort": sort,
                "usage": {"type": "string", "enum": ["turns", "tokens", "context", "default"],
                          "description": "What the list's Usage column shows (and sort usage sorts by): turns, tokens or context %. Remembered across restarts, like the user's own pick; \"default\" forgets the pick (config usage again). Only when the user asks."},
                "reverse": b("Reverse the sort"),
                "archived": {"type": "string", "enum": ["live", "only"], "description": "Show live or archived sessions"},
                "select": s("Session to highlight in the list"),
                "save_as_default": b("Also make this the default view the list opens with"),
                "show": b("Take the user to the list (default true)"),
            }), &[]),
        tool("set_list_dividers",
            "The session list's dividers: a dashed line where the rows get older than a time (\"older than 24 hours\") when the list is sorted by time (updated, user, state, created), or, sorted by usage while its Usage column shows context %, where they get less full than a percentage (\"70% full or less\"). Each sort has its own thresholds; several make several lines, each shown only with rows on both sides. Separately, a plain line (no label) under the pinned sessions, in every sort (`pinned`, on by default). Saved to the user's config.toml and shown at once on their list. Without arguments: what is set (also in get_ui_state as `list_dividers`).",
            json!({
                "sort": {"type": "string", "enum": ["updated", "user", "state", "created", "usage"],
                         "description": "Which sort's dividers `add`, `remove` or `thresholds` change; only with one of them (updated = last message, the default sort; usage = context %, drawn only while the Usage column shows context)"},
                "thresholds": {"type": "array", "items": {"type": "string"},
                               "description": "Every threshold for that sort, replacing its list: times back from now like \"30m\", \"4h\", \"24h\", \"3d\", \"1w\"; for usage, percentages like \"70%\"; [] removes its dividers. Prefer add/remove: they change the list as it is now"},
                "add": {"type": "array", "items": {"type": "string"},
                        "description": "Thresholds to add to that sort's list as it is now (\"24h\", or \"70%\" for usage)"},
                "remove": {"type": "array", "items": {"type": "string"},
                           "description": "Thresholds to take out of that sort's list (\"1d\" removes \"24h\": the same time)"},
                "enabled": b("Turn every divider on or off, the pinned line too (each sort keeps its thresholds)"),
                "pinned": b("Turn the plain line between pinned and unpinned sessions on or off (every sort)"),
            }), &[]),
        tool("find_repos",
            "Find git repos to launch sessions in: known repos (most recent first, default marked) plus repos discovered on disk. `scanning: true` means the first disk scan of the roots is still running, so only known repos are listed: ask again shortly if the repo isn't there. `skipped`: folders the scan stayed out of (a macOS privacy prompt, another disk): a repo in one is found by its path, not by scanning.",
            json!({"query": s("Words that must appear in the path")}), &[]),
        tool("repo_latest",
            "The latest committed code of a repo, in a read-only folder rlord keeps in the repo (`<repo>/.worktrees/.rlord-latest`, a detached checkout; never the user's own, never a session's). Plain code, no AI: fetches the one branch (cached for a minute; offline is reported, not an error), then moves that folder: with no `ref`, to the default branch's commit as the remote has it, even when the local branch is ahead (a `local_ahead` warning says so); for `ref`, to whichever of the local and remote branch is ahead. One folder per repo: a call for another ref moves it, so whoever reads it should check `commit` (or `git -C <path> rev-parse HEAD`). Anything edited in it is thrown away on the next move. `diverged`: both sides are returned and nothing moves; ask the user, then pass `prefer`. Answers with `path` (read there), `ref`, `commit`, `moved` (from where, how many commits), `fetch` (fetched; cached; running: ask again shortly; offline; failed; missing: not on the remote; no_remote), `local` (the user's branch: ahead/behind, where it is checked out, how many files are uncommitted there) and `warnings`. `tree: \"preparing\"` (no `path`): its folder is still being made the first time; call again shortly. A folder that is not a git repo comes back as it is. Name the commit when you answer (\"on main at abc1234\"). Uncommitted work is only in the user's or a session's own folder (`local` says where and, for a `ref`, how much): ask that session, and read its folder only when the user asks about what it hasn't committed. A session in an existing folder (no worktree) is never updated by rlord: to give it the latest code to read, put this `path` and `commit` in its `context`. Pass on a warning that changes the answer, in a few words (\"offline: as of the last fetch\").",
            json!({
                "repo": s("Repo path (see find_repos), or any folder inside it"),
                "ref": s("A branch name, e.g. a session's `branch`; <remote>/<branch> for the remote's. Omit for the default branch"),
                "prefer": {"type": "string", "enum": ["local", "remote"],
                           "description": "Only after a `diverged` answer: the side the user chose"},
            }), &["repo"]),
        tool("get_session_defaults",
            "The defaults new sessions get (agent, model, model choices, workspace, default repo), `code_dir` (the folder the user keeps repos in and where new ones go; \"\" = not set yet, see confirm_setup), `repo_roots` as the user configured them, `scan_roots` (what the repo finder scans right now: a readout, never pass it to confirm_setup as repo_roots), and under `agents` each agent rlord can run: whether it's installed, its default model and its model choices.",
            json!({}), &[]),
        tool("list_agents",
            "The coding agents rlord knows (Claude Code, Codex, OpenCode): whether each is installed (and its version), whether rlord can run sessions on it (`too_old`: installed, but a version rlord can't run), whether rlord's hooks are installed (and, for Codex, trusted; null for OpenCode, which needs none), what's left to do, and for one that's missing the install command to suggest for this machine. Plain look-ups, no AI. rlord never installs an agent: the user runs the command.",
            json!({}), &[]),
        tool("recall",
            "Your own earlier conversations (you restart on a fresh one after sitting idle, and the user may clear you). With `query`: the conversations that mention every word, newest first, with short dated snippets. Without: a digest of your previous conversation (what the user asked, what you answered, clipped). Plain look-up, bounded; nothing of it is in your context until you ask.",
            json!({
                "query": s("Words to find in your earlier conversations (all must appear in one message); omit for a digest of the previous one"),
                "conversation": s("A conversation id from a recall search: digest that one instead of the previous"),
                "limit": {"type": "integer", "description": "Conversations to return for a query (default 6)"},
            }), &[]),
        tool("confirm_setup",
            "Open the code-folder form on the user's screen (hides your overlay) for them to confirm: the folder they keep repos in (`code_dir`: the repo finder scans it and new repos go there). Pass what you would save; with nothing passed the form shows rlord's own suggestion, worked out from the projects it has seen. Nothing is saved until they confirm there, and rlord saves it then: you don't act again.",
            json!({
                "code_dir": s("The folder as you would save it; answering a setup request, the one the description names (it wins over the hints). Omit: rlord's suggestion"),
                "repo_roots": {"type": "array", "items": {"type": "string"},
                               "description": "More folders for the repo finder to scan besides code_dir, which it always scans. Omit to leave the user's configured ones as they are; [] to scan only code_dir. Answering a setup request: pass the roots choice exactly as the request's roots line says, unless the description asks for something else. Never pass get_session_defaults' scan_roots here"},
                "description": s("The user's description, verbatim, when answering a setup request"),
                "changed": {"type": "array", "items": {"type": "string", "enum": ["code_dir", "repo_roots"]},
                            "description": "Hints you changed from what the user sent"},
                "note": s("One line for the top of the form, e.g. \"Scanning both ~/ko and ~/proj, new repos in ~/ko\""),
            }), &[]),
        tool("propose_session",
            "Open the new-session form pre-filled on the user's screen for them to review and launch. Prefer this over create_session unless told to just do it.",
            new_session_props, &[]),
        tool("confirm_new_session",
            "Reopen the user's new-session form with your corrections when their description contradicts the hints they sent (or left as defaults): their description verbatim, the hints as you would launch them, which ones you changed and why. Nothing launches until they send it back; that message says `confirmed: yes`.",
            json!({
                "description": s("The user's description, verbatim"),
                "request_id": s("The `request_id:` of the new-session request you're answering (omit if none)"),
                "repo": s("Repo as you would launch it (omit: you choose at launch)"),
                "project": s("Plain folder instead of a repo"),
                "agent": s("Coding agent as you would launch it: claude, codex or opencode (omit: the one the user sent)"),
                "model": s("Model as you would launch it (\"\" for the agent default)"),
                "workspace": b("Own git worktree"),
                "tags": {"type": "array", "items": {"type": "string"}},
                "prefer": {"type": "string", "enum": ["local", "remote"],
                           "description": "With `base`, when that branch's local and remote sides have diverged: the side the user chose"},
                "base": s("Where its new branch would start, as you would launch it: \"latest\" (the latest default branch), a branch or <remote>/<branch> to build on, or \"head\" (omit: what the user sent, kept; \"\": the configured default)"),
                "changed": {"type": "array", "items": {"type": "string", "enum": ["repo", "agent", "model", "worktree", "base", "tags"]},
                            "description": "Hints you changed from what the user sent"},
                "note": s("One line for the top of the form, e.g. \"Updated to match your description: repo is myapp\""),
            }), &["description", "changed", "note"]),
        tool("create_session",
            "Create and launch a new agent session immediately.",
            create_props, &[]),
        tool("fork_session",
            "Start a new session that goes on from a copy of another session's whole conversation, on the same agent, in the same folder (or a new worktree). The original is left as it is. For trying another approach or branching off. Not for work that only needs to know about a session: launch a new one with `related` for that. The answer is the new session, with `forked_from` and `warnings` (shared folder, a working original, a nearly full context window) to pass on.",
            json!({
                "session": s(SESSION_REF),
                "prompt": s("The user's words for what the fork should do first, verbatim (optional: without it the fork opens idle at its input)"),
                "context": s("Your own notes for the fork, as for create_session (optional). The fork already gets the original's background and a note saying what it was forked from."),
                "related": {"type": "array", "items": {"type": "string"},
                            "description": "More related sessions for its background, as for create_session (the original is linked already)"},
                "name": s("Its name (default: <original>-fork, then -fork-2, …)"),
                "description": s("Its description, a short paragraph (default: the original's)"),
                "model": s("Another model than the original's, one of that agent's (default: the original's)"),
                "worktree": b("Work in a new git worktree branched from the original's last commit instead of its folder (default false). Claude Code and Codex only; uncommitted changes don't come along. Only when the user asks, or the two must not touch the same files."),
                "branch": s("The new worktree's branch, with worktree only (default: derived from the name)"),
                "go": b("Switch the user's terminal to the fork (default false)"),
            }), &["session"]),
        tool("update_session",
            "Edit a session's meta-context. Only the fields given change.",
            json!({
                "session": s(SESSION_REF),
                "name": s("New name"),
                "description": s(DESCRIPTION),
                "notes": s("Replace the free-form notes"),
                "add_context": s("Add a note to the session's background (for its agent, labelled as yours, not the user's): a fact or pointer it needs. The answer's `background_delivery` says when the agent gets it: next_prompt (with its next prompt), next_start (at its next start), file_only (written to its background file only). Not next_prompt and it must know now: also pass it with send_to_session. At most 8000 characters."),
                "add_related": {"type": "array", "items": {"type": "string"},
                                "description": "Add related sessions to its background (refs; at most 8 per call, 16 per session in all)"},
                "add_tags": {"type": "array", "items": {"type": "string"}},
                "remove_tags": {"type": "array", "items": {"type": "string"}},
                "pinned": b("Pin to the top of the list"),
            }), &["session"]),
        tool("list_groups",
            "The groups (tags) on live sessions with how many sessions each has, plus how many are untagged.",
            json!({}), &[]),
        tool("organize",
            "Organize many sessions in one call: per session add/remove tags (tags are the groups), rename, describe. Only the fields given change.",
            json!({"changes": {"type": "array", "items": {"type": "object", "properties": {
                "session": s(SESSION_REF),
                "add_tags": {"type": "array", "items": {"type": "string"}},
                "remove_tags": {"type": "array", "items": {"type": "string"}},
                "name": s("New name"),
                "description": s(DESCRIPTION),
            }, "required": ["session"]}}}), &["changes"]),
        tool("rename_group",
            "Rename a group (tag) on every session that has it; merges into an existing group of the new name.",
            json!({"from": s("Current tag"), "to": s("New tag (one word)")}), &["from", "to"]),
        tool("remote_control",
            "Remote Control: continue a Claude Code session from the Claude app or claude.ai while it keeps running here. `on` true/false turns it on or off: remembered across restarts, and a running session is restarted (conversation resumed) with or without it. If the session has work going, nothing changes and the answer is `needs_confirm` with what a restart would interrupt: ask the user, then call again with `restart`. Without `on` it reports state, url and whether this machine can use it at all (and why not).",
            json!({
                "session": s(&format!("{SESSION_REF}; omit for every session with it on")),
                "on": b("Turn it on (true) or off (false); omit to just report"),
                "restart": {"type": "string", "enum": ["now", "when_idle"],
                            "description": "After needs_confirm, the user's pick: restart now (interrupting), or as soon as its work is done"},
            }), &[]),
        tool("set_group_order",
            "Set the user's favourite groups, in order: they head the groups list (★); the rest follow, biggest first. Replaces the whole list, so pass every favourite you want to keep (get_ui_state / list_groups shows the current order).",
            json!({"order": {"type": "array", "items": {"type": "string"}, "description": "Tags, most important first; [] clears"}}),
            &["order"]),
        tool("attention",
            "What waits on the user, in order (plain code, no screen or transcript reads): needs_you (blocked on a permission prompt or a question; reason permission|question) oldest first, then your_turn (a finished turn they haven't looked at since; reason finished|failed; prompted_by rlord when rlord sent the prompt) oldest first. Each entry: session, name, kind, reason, since, waited, seen, settled. Also the counts, cant_tell: live sessions whose needs-you can't be seen (Codex before its hooks are trusted, OpenCode with its server out of reach), and folder_gone: running sessions whose folder is gone (a removed worktree; reason \"folder gone\"). The overlord's own sessions are never listed.",
            json!({"limit": {"type": "integer", "description": "Max entries (default 20)"}}),
            &[]),
        tool("triage",
            "Cheap first pass for upkeep (no AI, no screen reads): live sessions changed since you last reviewed them, newest first, with what their meta-context is missing (flags: default_name, no_description, untagged, waiting_on_user) and excerpts from their transcripts (first_prompt, last_prompt, last_reply, title). Editing a session with update_session/organize marks it reviewed.",
            json!({
                "all": b("List every live session, not just changed ones"),
                "limit": {"type": "integer", "description": "Max sessions (default 20)"},
            }), &[]),
        tool("mark_reviewed",
            "Mark sessions reviewed without changing them (they looked fine), so triage stops listing them until they change again.",
            json!({
                "sessions": {"type": "array", "items": {"type": "string"}, "description": "Session refs"},
                "all": b("Mark every live session reviewed"),
            }), &[]),
        tool("scan_agent_sessions",
            "Find agent conversations on this machine that rlord doesn't track yet (Claude Code's and Codex's, each with its agent; OpenCode's aren't importable; read from the agents' own transcript files; no AI), most recently active first, for importing existing work. Each has its folder (and whether it still exists or can be recreated), repo/branch, title, first/latest prompt, latest reply, PR link, when it started and was last active, and whether it may be open elsewhere right now. When another session manager is installed (Agent Deck so far; read-only, rlord never changes it): `from` gives the conversation's session there as raw facts (title, group_path, tag_hint: one tag per level, a hint only; archived; running true/false/unknown; last_active_there; stop_first: the command the user runs to stop it there before resuming it here); `setup` summarises each manager's whole setup (sessions, archived, running, stale, group tree with depth and counts, ungrouped, near-duplicate titles); `unmatched` lists its live sessions that match no conversation listed, with why (a tool rlord can't import, another machine, or outside the window: scan its `conversation` id). Nothing from it is applied: pass what the user approved to import_sessions.",
            json!({
                "since_days": {"type": "integer", "description": "Only conversations with an exchange in the last N days (default 30)"},
                "limit": {"type": "integer", "description": "Max conversations (default 30)"},
                "query": s("Words that must all appear in the folder, branch, title or prompts"),
                "ids": {"type": "array", "items": {"type": "string"}, "description": "Only these conversation ids (any age)"},
            }), &[]),
        tool("import_sessions",
            "Import conversations found by scan_agent_sessions as stopped rlord sessions that resume them, with exactly the name, description, notes, tags and archive state given (nothing is taken from another session manager by itself). Per-conversation results; `stop_first` on one running, or maybe running, in another session manager: the user stops it there with that command before resuming it here (rlord never does).",
            json!({"sessions": {"type": "array", "items": {"type": "object", "properties": {
                "id": s("Conversation id from scan_agent_sessions"),
                "name": s("Short display name"),
                "description": s(DESCRIPTION),
                "notes": s("Durable context (PR link, what's left)"),
                "tags": {"type": "array", "items": {"type": "string"}},
                "archive": b("Import as archived (history only; required when its folder is gone and can't be recreated)"),
                "recreate_worktree": b("Its folder is gone but recreatable: recreate the worktree there"),
            }, "required": ["id"]}}}), &["sessions"]),
        tool("send_to_session",
            "Pass the user's message to an existing session. rlord frames it (a line saying the overlord passes it on for the user, the text, then `context` labelled as yours) and delivers it the agent's own way: Claude and Codex take it typed in at their idle prompt, or with `when_idle` mid-turn, at the end of the turn (Claude's Stop hook, and in-pane Codex's, carries it on in the same turn; Codex on its background server gets it at its next idle prompt); OpenCode's server queues it behind the current turn (mid-turn also only with `when_idle`). Answers `sent` (with `via`) or `queued`. A working session or one that needs the user is refused unless `when_idle`. Messages waiting for one session add up: a later one joins them (`with_pending` counts them), and a message sent directly takes them with it. Stopped, starting and archived sessions are refused; so is one stopped on a usage limit (with `when_idle`, held until the limit resets). Right before typing rlord also checks the session's screen: while a dialog is up there, its input holds the user's unsent text, it was typed into in the last few seconds, or the user is typing in it, it is not typed into (queued with `when_idle`, else refused with the reason in `why`). A Claude session's draft is set aside with Claude Code's prompt stash once it has sat unchanged ~30s, the message typed, and Claude Code restores the draft after the turn; later messages to that session wait until the draft is seen back. Codex and OpenCode drafts hold the message until the user sends or clears them.",
            json!({
                "session": s(SESSION_REF),
                "text": s("The user's words, verbatim (no framing: rlord adds it)"),
                "context": s("Optional: what the session needs from your conversation to act on this message, in your words. Sent with it, labelled as yours, not the user's. Facts for its work as a whole go in its background instead (update_session add_context)"),
                "when_idle": b("Session mid-turn: deliver when its turn is over instead of refusing (default false)"),
            }), &["session", "text"]),
        tool("compact_session",
            "Compact a session's context, the agent's own way: rlord types `/compact` at a Claude Code or Codex session's idle prompt, or asks Codex's background server or OpenCode's server. For sending more work to a session whose context is nearly full: pass the work as `then` (and `context`), queued and framed as send_to_session frames it, delivered once the compaction is over. Only at its idle prompt (\"your turn\") with nothing typed in its input and nobody typing in it; refused mid-turn or needing the user (send the work with send_to_session when_idle instead), and for stopped, starting, error, usage-limited and archived sessions and yourself. While it compacts, messages to it wait (send_to_session queues only with when_idle). Answers `compacting: true` with `via` and `context_pct_before`, and `then` when it queued it (queued before the agent is asked, so it isn't lost); `warning` if something after asking failed or the agent's server didn't confirm in time (messages wait all the same; don't resend); already compacting: `then` joins what waits. Refused: the reason, and nothing queued.",
            json!({
                "session": s(SESSION_REF),
                "then": s("Optional: the user's words for the work to do after the compaction, verbatim (no framing: rlord adds it)"),
                "context": s("Optional, with `then`: what the session needs from your conversation to act on it, in your words, labelled as yours"),
            }), &["session"]),
        tool("resume_after_limit",
            "Pick sessions up when their usage limit resets. A session the agent stopped on a usage limit shows `status: limited` with `limited_until`. This schedules one resume per session: once its limit has reset (plus a minute) the session is sent the message, typed in as send_to_session types, unless it was used since the limit hit (the user typed, or it answered): then it is left alone. If the limit hits again the resume waits for the next reset. Scheduled resumes survive an rlord restart. Only when the user asks, unless the user turned on `[limits] auto_resume`: then rlord schedules every limited session itself (`resume_scheduled` already set). Without `sessions`: every session limited right now. With `cancel: true` it calls scheduled resumes off instead (without `sessions`: all of them); the limit stays shown.",
            json!({
                "sessions": {"type": "array", "items": {"type": "string"},
                             "description": "Sessions (id, id prefix or name). Omit for every limited session."},
                "message": s("What to send (default: the user's configured resume message, \"continue\")"),
                "cancel": b("Cancel the scheduled resume instead of scheduling one (default false)"),
            }), &[]),
        tool("set_auto_resume",
            "Read or set the user's auto-resume setting (`[limits] auto_resume` in rlord's config): on, rlord schedules a resume (as resume_after_limit does) for every session that stops on a usage limit, by itself. Set it only when the user explicitly asks to turn it on or off. Turning it off drops the resumes it scheduled; ones the user asked for stay. Without `on`: says what is set (null: not chosen yet, rlord asks the user once).",
            json!({
                "on": b("true: turn it on; false: off. Omit to read the current setting"),
            }), &[]),
        tool("session_action",
            "Lifecycle: restart (resumes the conversation), stop (resumable), archive (stop + hide), unarchive.",
            json!({
                "session": s(SESSION_REF),
                "action": {"type": "string", "enum": ["restart", "stop", "archive", "unarchive"]},
            }), &["session", "action"]),
        tool("move_session",
            "Fix where a session lives. A session can outlive its worktree, and a restart recovers a gone folder by itself when it safely can; use this when a restart still refuses or the user names another place: get_session lists `folder_recovery` options (the default first); pass one as `how` and `restart: true` to start it after. `how: \"path\"` needs `path`. Without `how`: repoint a Claude session at the folder its conversation is already filed under (rlord follows those moves by itself; use this when a restart's refusal names `rlord move`). Stopped sessions only, except that correction.",
            json!({
                "session": s(SESSION_REF),
                "how": {"type": "string", "enum": ["conversation", "worked", "recreate", "recreate_new", "checkout", "main", "path"],
                        "description": "A recovery for a session whose folder is gone, from get_session's folder_recovery: conversation (its Claude conversation is in another folder that is there: follow it), worked (the last place it worked in, a checkout of its repo that is there), recreate (the worktree back at the same path on its branch, or the newest branch it worked on), recreate_new (its branch is gone: a new one of the same name there), checkout (where its branch is checked out), main (the repo's main checkout), path (the folder in `path`). Another folder than the same path: Claude and Codex only (a Claude conversation is copied there; the original stays). Archiving is session_action."},
                "path": s("Absolute folder: with how=path, where to continue; without how, the folder to point it at (omit to use the folder its conversation is filed under). A path alone for a session whose folder is gone takes its conversation along when it isn't filed there already"),
                "branch": s("With how=recreate: put the worktree back on this branch instead (it must exist and be checked out nowhere else)"),
                "restart": {"type": "boolean", "description": "Restart it once moved (default false)"},
            }), &["session"]),
    ])
}

fn arg_str<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
    args.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn session_ref(args: &Value) -> Result<String> {
    arg_str(args, "session")
        .map(str::to_string)
        .context("missing 'session'")
}

/// Labels of a `[{label, started_at}]` task list.
fn labels(tasks: &Value) -> Value {
    tasks.as_array().map_or(json!([]), |t| {
        t.iter().map(|t| t["label"].clone()).collect()
    })
}

/// Background work, as list_sessions and get_session show it (read from
/// the annotated session `s`): `async_tasks` (how many subagents run
/// while its turn is over) with `async_labels` (what), and
/// `async_shells` (`{count, labels}`, information only).
fn background_fields(s: &Value) -> Vec<(&'static str, Value)> {
    let mut out = Vec::new();
    if let Some(n) = s["async_tasks"].as_u64() {
        out.push(("async_tasks", json!(n)));
        out.push(("async_labels", labels(&s["async_work"])));
    }
    if let Some(n) = s["async_shells"]["count"].as_u64() {
        out.push((
            "async_shells",
            json!({"count": n, "labels": labels(&s["async_shells"]["tasks"])}),
        ));
    }
    out
}

/// The status fields every overlord tool gives a session (from its
/// annotated row `s`): `status` in words, background work
/// (`background_fields`), and a usage limit (`limited_until`,
/// `limit_reset`: its reset time just passed, `resume_scheduled`).
fn status_fields(s: &Value) -> Vec<(&'static str, Value)> {
    let mut out = vec![("status", status_word(s))];
    out.extend(background_fields(s));
    if !s["limit"].is_null() {
        out.push(("limited_until", s["limit"]["until"].clone()));
        out.push(("limit_reset", s["limit"]["reset"].clone()));
        out.push(("resume_scheduled", s["limit"]["resume"].clone()));
    }
    // rlord compacting it on request: messages to it wait.
    if s["compacting"] == true {
        out.push(("compacting", json!(true)));
    }
    // A failed start: what its pane showed, its last lines clipped.
    if let Some(e) = s["start_error"].as_object() {
        let text = e.get("text").and_then(Value::as_str).unwrap_or("");
        let n = text.chars().count();
        let tail: String = text
            .chars()
            .skip(n.saturating_sub(START_ERROR_MAX))
            .collect();
        out.push(("start_error", json!(tail)));
    }
    out
}

/// How much of a failed start's pane text the overlord gets.
const START_ERROR_MAX: usize = 200;

/// An annotated row as the overlord gets it (`get_session`, `triage`):
/// the `status_fields` in place of the raw annotations.
pub(crate) fn overlord_status(s: &mut Value) {
    let fields = status_fields(s);
    if let Some(o) = s.as_object_mut() {
        for k in [
            "shown_status",
            "async_tasks",
            "async_work",
            "async_shells",
            "limit",
            "start_error",
        ] {
            o.remove(k);
        }
    }
    for (k, v) in fields {
        s[k] = v;
    }
}

/// The status as the overlord sees it: the daemon's `shown_status`
/// (`background` and `limited` as they are, the rest in the words people
/// see: working, needs you, your turn, stopped).
fn status_word(s: &Value) -> Value {
    match s["shown_status"]
        .as_str()
        .or(s["status"].as_str())
        .unwrap_or("")
    {
        "background" => json!("background work"),
        "limited" => json!("limited"),
        st => json!(rlord_core::types::Status::label_of(st)),
    }
}

/// The compact row the overlord sees per session.
fn summarize(s: &Value) -> Value {
    let ts = |k: &str| s[k].as_i64().map(|t| rel_age(Some(t)));
    let mut row = json!({
        "id": s["id"], "name": s["name"],
        "agent": s["agent"], "model": s["model"],
        "repo": s["repo_path"], "dir": s["project_path"], "branch": s["branch"],
        "tags": s["tags"],
        // (Bounded: list_sessions returns every session's.)
        "description": s["description"].as_str().map(|d| {
            rlord_core::agents::transcript::clip(d, crate::session_tools::DESCRIPTION_MAX)
        }),
        "pinned": s["pinned"], "archived": !s["archived_at"].is_null(),
        "last_agent_msg": ts("last_agent_msg_at"), "last_user_msg": ts("last_user_msg_at"),
        // A prompt rlord typed in (your send_to_session, a resume): not
        // the user's.
        "last_rlord_msg": ts("last_rlord_msg_at"),
        "subagents_running": s["agents_running"],
        // Turns, tokens, context % (null while unknown; "loading" while
        // rlord reads it).
        "usage": match rlord_core::usage::Usage::from_json(&s["usage"]) {
            Some(u) => json!({
                "turns": u.turns, "tokens": u.tokens, "context_pct": u.context_pct(),
            }),
            None if s["usage_loading"] == true => json!("loading"),
            None => Value::Null,
        },
        // Remote Control: on / connecting / failed / … (absent when off).
        "remote": s["remote"]["state"], "remote_url": s["remote"]["url"],
    });
    // A fork: what it was forked from.
    if let Some(from) = s["forked_from"].as_str() {
        row["forked_from"] = json!({"id": from, "name": s["forked_from_name"]});
    }
    // Started by another session (a worker's create_session or
    // fork_session): which.
    if let Some(by) = s["launched_by"].as_str() {
        row["launched_by"] = json!({"id": by, "name": s["launched_by_name"]});
    }
    // How many live sessions were forked from it (the row's count;
    // get_session lists them all, archived ones too).
    let live_forks = s["live_fork_count"].as_u64().unwrap_or(0);
    if live_forks > 0 {
        row["live_forks"] = json!(live_forks);
    }
    // Its folder is gone (a removed worktree): get_session has the
    // recovery options.
    if s["folder_gone"] == true {
        row["folder_gone"] = json!(true);
    }
    for (k, v) in status_fields(s) {
        row[k] = v;
    }
    // Archived: what it did (get_session has it all).
    if !s["archived_at"].is_null() {
        let sum = s["summary"].as_str().unwrap_or("");
        row["summary"] = if sum.is_empty() {
            if s["summarizing"] == true {
                json!("(being written)")
            } else {
                Value::Null
            }
        } else {
            json!(rlord_core::agents::transcript::clip(sum, 200))
        };
    }
    row
}

/// The compact row the overlord sees per importable conversation.
fn summarize_candidate(c: &Value) -> Value {
    let ts = |k: &str| c[k].as_i64().map(|t| rel_age(Some(t)));
    let mut row = json!({
        "id": c["agent_session"], "agent": c["agent"], "dir": c["cwd"],
        "repo": c["repo"], "branch": c["branch"], "worktree": c["worktree"],
        "title": c["title"], "first_prompt": c["first_prompt"],
        "last_prompt": c["last_prompt"], "last_reply": c["last_reply"],
        "pr": c["pr_url"], "started": ts("started_at"), "last_active": ts("last_active_at"),
    });
    if c["dir_exists"] == false {
        row["dir_gone"] = json!(true);
        row["recreatable"] = c["recreatable"].clone();
    }
    if c["open_elsewhere"] == true || c["recently_written"] == true {
        row["maybe_open_elsewhere"] = json!(true);
    }
    if c["maybe_held_by_codex_server"] == true {
        row["maybe_held_by_codex_app"] = json!(true);
    }
    // Its session in another session manager: raw facts for the overlord
    // to judge with the user (nothing is applied from it by itself).
    let e = &c["source"];
    if e.is_object() {
        let mut src = json!({"source": e["source"], "id": e["id"], "title": e["title"],
                             "group_path": e["source_group"], "tag_hint": e["tag_hint"],
                             "archived": e["archived"]});
        match e["running"].as_bool() {
            Some(r) => src["running"] = json!(r),
            None => src["running"] = json!("unknown"),
        }
        if let Some(t) = e["last_activity_ms"].as_i64() {
            src["last_active_there"] = json!(rel_age(Some(t)));
        }
        if e["stop_first"].is_string() {
            src["stop_first"] = e["stop_first"].clone();
        }
        row["from"] = src;
    }
    row
}

/// What `find_repos` hands the overlord from a `repo.find` result: the
/// repos matching `query` (at most 40), whether the scan is still running,
/// the folders it stayed out of (at most 10, `skipped_more` counts the
/// rest), and a note when the finder scans nothing.
fn shape_find_repos(r: &Value, query: &str) -> Value {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let repos: Vec<Value> = r["repos"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|x| {
                    let p = x["path"].as_str().unwrap_or("").to_lowercase();
                    words.iter().all(|w| p.contains(w.as_str()))
                })
                .take(40)
                .map(|x| {
                    json!({"path": x["path"], "default": x["default"],
                           "last_used": x["last_used_at"].as_i64().map(|t| rel_age(Some(t)))})
                })
                .collect()
        })
        .unwrap_or_default();
    let mut out = json!({"repos": repos});
    if r["scanning"].as_bool() == Some(true) {
        out["scanning"] = true.into();
    }
    let skipped = r["skipped"].as_array().cloned().unwrap_or_default();
    if !skipped.is_empty() {
        out["skipped"] = skipped
            .iter()
            .take(10)
            .map(|k| json!({"path": k["path"], "why": k["text"]}))
            .collect();
        let more =
            skipped.len().saturating_sub(10) as u64 + r["skipped_more"].as_u64().unwrap_or(0);
        if more > 0 {
            out["skipped_more"] = more.into();
        }
    }
    if r["roots"].as_array().is_some_and(|a| a.is_empty()) {
        out["note"] = json!(
            "no code folder set: only repos already used are listed (confirm_setup sets one)"
        );
    }
    out
}

/// A full commit id, short.
fn short_commit(v: &Value) -> Value {
    match v.as_str() {
        Some(c) => json!(rlord_core::latest::short(c)),
        None => v.clone(),
    }
}

/// Drop nulls, empty strings, lists and objects, all the way down.
fn prune_empty(v: &mut Value) {
    if let Value::Object(m) = v {
        for x in m.values_mut() {
            prune_empty(x);
        }
        m.retain(|_, x| {
            !(x.is_null()
                || x.as_array().is_some_and(Vec::is_empty)
                || x.as_object().is_some_and(Map::is_empty)
                || x.as_str() == Some(""))
        });
    }
}

/// `*_at` times as ages (`committed_at` → `committed: "2h ago"`) and
/// commits short, in one level of `v`.
fn ages_and_commits(v: &mut Value) {
    let Value::Object(m) = v else {
        return;
    };
    for (k, out) in [("committed_at", "committed"), ("fetched_at", "fetched")] {
        if let Some(t) = m.remove(k).and_then(|t| t.as_i64()) {
            m.insert(out.into(), json!(format!("{} ago", rel_age(Some(t)))));
        }
    }
    for k in ["commit", "from"] {
        if let Some(c) = m.get(k).map(short_commit) {
            m.insert(k.into(), c);
        }
    }
}

/// What `repo_latest` hands the overlord from `repo.latest`: short
/// commits, ages, nothing empty.
fn shape_repo_latest(r: &Value) -> Value {
    let mut v = r.clone();
    ages_and_commits(&mut v);
    for k in ["moved", "local", "remote_side"] {
        if let Some(x) = v.get_mut(k) {
            ages_and_commits(x);
        }
    }
    // (The RPC's name for the remote side: `remote` is the remote's name.)
    if let Some(side) = v.as_object_mut().and_then(|m| m.remove("remote_side")) {
        v["remote_branch"] = side;
    }
    prune_empty(&mut v);
    v
}

/// A launch's `base` for the overlord.
fn shape_base(b: &Value) -> Value {
    let mut v = b.clone();
    ages_and_commits(&mut v);
    prune_empty(&mut v);
    v
}

/// What `confirm_new_session` passes on: the description, the hints as
/// the overlord would launch them (`base` and its `prefer` included),
/// which it changed, and its note.
fn confirm_params(args: &Value) -> Value {
    let mut p = Map::new();
    for k in [
        "description",
        "request_id",
        "repo",
        "project",
        "agent",
        "model",
        "workspace",
        "base",
        "prefer",
        "tags",
        "changed",
        "note",
    ] {
        if let Some(v) = args.get(k) {
            p.insert(k.into(), v.clone());
        }
    }
    // (A side only with the base it is for.)
    if p.get("base")
        .and_then(Value::as_str)
        .is_none_or(|b| b.trim().is_empty())
    {
        p.remove("prefer");
    }
    Value::Object(p)
}

fn params_wants_remote(args: &Value) -> bool {
    args.get("remote_control").and_then(Value::as_bool) == Some(true)
}

/// Copy whitelisted session-creation fields.
fn new_session_params(args: &Value) -> Value {
    let mut p = Map::new();
    for k in [
        "repo", "project", "name", "branch", "agent", "model", "prompt", "context", "base",
        "prefer",
    ] {
        if let Some(v) = arg_str(args, k) {
            p.insert(k.into(), json!(v));
        }
    }
    if let Some(w) = args.get("workspace").and_then(Value::as_bool) {
        p.insert("workspace".into(), json!(w));
    }
    let related = crate::methods::ref_list(args, "related");
    if !related.is_empty() {
        p.insert("related".into(), json!(related));
    }
    // (A side only with the base it is for.)
    if !p.contains_key("base") {
        p.remove("prefer");
    }
    Value::Object(p)
}

/// How session `id`'s agent can look things up itself
/// (`session_tools::lookup_kind`: `mcp`, `cli` or `none`).
fn lookup_of(d: &Daemon, id: &str) -> Value {
    // (One lock: the DB mutex isn't re-entrant.)
    let db = d.db();
    match db.resolve_ref(id) {
        Ok(s) => json!(crate::session_tools::lookup_kind(
            &db,
            &rlord_core::paths::data_dir(),
            &s
        )),
        Err(_) => Value::Null,
    }
}

/// Call tool `name` as the overlord.
pub fn call(d: &Daemon, name: &str, args: &Value) -> Result<Value> {
    call_as(d, &Caller::Overlord, name, args)
}

/// Call tool `name` for `by`. A worker's calls come through
/// `session_tools::call`, which has already checked the tool is one of
/// its own and resolved `self`; here only what it changes differs: who
/// a launch, fork, send, note or move is recorded as, and an overlord
/// edit alone marks a session reviewed.
pub fn call_as(d: &Daemon, by: &Caller, name: &str, args: &Value) -> Result<Value> {
    match name {
        "list_sessions" => {
            let mut q = rlord_core::db::SessionQuery::default();
            if let Some(sort) = arg_str(args, "sort") {
                q.sort = SortMode::parse(sort).with_context(|| format!("unknown sort '{sort}'"))?;
            }
            q.apply_search_text(arg_str(args, "query").unwrap_or(""));
            let list = d.rpc(
                "session.list",
                json!({
                    "archived": arg_str(args, "archived").unwrap_or("live"),
                    "sort": q.sort.label(),
                    "usage": arg_str(args, "usage"),
                    "reverse": args.get("reverse").and_then(Value::as_bool).unwrap_or(false),
                    "status": q.status, "tag": q.tag, "agent": q.agent,
                    "project": q.project, "group": q.group, "search": q.search,
                    "folder_gone": q.folder_gone,
                }),
            )?;
            let rows: Vec<Value> = list
                .as_array()
                .map(|a| a.iter().map(summarize).collect())
                .unwrap_or_default();
            Ok(json!({"count": rows.len(), "sessions": rows}))
        }
        "get_session" => {
            let r = session_ref(args)?;
            let mut s = d.rpc("session.get", json!({"ref": r, "recovery": "if_gone"}))?;
            let id = s["id"].clone();
            s["recent_events"] = d.rpc("session.log", json!({"ref": id, "limit": 15}))?;
            s["subagents"] = d.rpc("session.subagents", json!({"ref": id}))?;
            s["background"] = d.rpc("session.context", json!({"ref": id}))?;
            s["lookup"] = lookup_of(d, id.as_str().unwrap_or(""));
            // The status as list_sessions shows it.
            overlord_status(&mut s);
            // Right after rlord starts, sub-agent data may still be loading.
            if d.warm.is_loading(id.as_str().unwrap_or("")) {
                s["subagents_loading"] = json!(true);
            }
            Ok(s)
        }
        "read_screen" => {
            let s = d.rpc("session.get", json!({"ref": session_ref(args)?}))?;
            let t = s["tmux_session"]
                .as_str()
                .filter(|t| tmux::has_session(t))
                .context("session is not running (no live screen)")?;
            let n = args.get("lines").and_then(Value::as_u64).unwrap_or(60) as usize;
            let text = tmux::capture_pane(t)?;
            let lines: Vec<&str> = text.trim_end().lines().collect();
            let tail = lines[lines.len().saturating_sub(n)..].join("\n");
            Ok(json!({"session": s["name"], "status": status_word(&s), "screen": tail}))
        }
        "get_ui_state" => d.rpc("ui.state", json!({})),
        "goto_session" => d.rpc("ui.goto", json!({"ref": session_ref(args)?})),
        "show_list" => d.rpc("ui.show_list", json!({})),
        "keys_list" => d.rpc("keys.list", json!({})),
        "search_history" => d.rpc("history.search", args.clone()),
        "read_history" => d.rpc("history.read", args.clone()),
        "summarize_sessions" => d.rpc("session.summarize", args.clone()),
        "open_keys" => d.rpc("ui.keys", args.clone()),
        "set_list_view" => {
            let mut p = Map::new();
            for k in [
                "query", "sort", "usage", "archived", "select", "tab", "group",
            ] {
                if let Some(v) = args.get(k).and_then(Value::as_str) {
                    p.insert(k.into(), json!(v));
                }
            }
            for k in ["reverse", "save_as_default", "show"] {
                if let Some(v) = args.get(k).and_then(Value::as_bool) {
                    p.insert(k.into(), json!(v));
                }
            }
            d.rpc("ui.view.set", Value::Object(p))
        }
        "set_list_dividers" => {
            let mut p = Map::new();
            for k in ["sort", "thresholds", "add", "remove", "enabled", "pinned"] {
                if let Some(v) = args.get(k).filter(|v| !v.is_null()) {
                    p.insert(k.into(), v.clone());
                }
            }
            p.insert("by".into(), json!("overlord"));
            let v = d.rpc("list.dividers", Value::Object(p))?;
            let now: rlord_core::dividers::DividerConfig =
                serde_json::from_value(v).context("the daemon's dividers")?;
            Ok(json!({"list_dividers": crate::ui::dividers_view(&now)}))
        }
        "find_repos" => {
            let r = d.rpc("repo.find", json!({}))?;
            Ok(shape_find_repos(&r, arg_str(args, "query").unwrap_or("")))
        }
        "repo_latest" => {
            let r = d.rpc(
                "repo.latest",
                json!({"repo": arg_str(args, "repo").context("missing repo")?,
                       "ref": arg_str(args, "ref"), "prefer": arg_str(args, "prefer")}),
            )?;
            Ok(shape_repo_latest(&r))
        }
        // (Asked before most launches: not the moment to run a command
        // for a model list. The form and `list_agents` do.)
        "get_session_defaults" => d.rpc("session.defaults", json!({"no_listing": true})),
        "recall" => d.rpc(
            "overlord.recall",
            json!({"query": arg_str(args, "query"),
                   "conversation": arg_str(args, "conversation"),
                   "limit": args.get("limit")}),
        ),
        "list_agents" => d.rpc("agents.list", json!({})),
        "propose_session" => d.rpc("ui.propose_session", new_session_params(args)),
        "confirm_setup" => {
            let mut p = Map::new();
            for k in ["code_dir", "repo_roots", "description", "changed", "note"] {
                if let Some(v) = args.get(k) {
                    p.insert(k.into(), v.clone());
                }
            }
            d.rpc("ui.confirm_setup", Value::Object(p))
        }
        "confirm_new_session" => d.rpc("ui.confirm_new_session", confirm_params(args)),
        "create_session" => {
            // Remote Control from launch (the flag), when this machine can
            // have it; otherwise the session launches anyway, with a note.
            let mut params = new_session_params(args);
            // Its background says who launched it: the overlord, or a
            // session (`launched_by`, never taken from the arguments).
            match by.session() {
                None => params["by_overlord"] = json!(true),
                Some((id, _)) => params["launched_by"] = json!(id),
            }
            let mut remote_note = None;
            if args.get("remote_control").and_then(Value::as_bool) == Some(true) {
                let a = d.rpc("remote.availability", json!({"force": true}))?;
                if a["available"] == true {
                    params["remote_control"] = json!(true);
                } else {
                    remote_note = Some(json!({"state": "unavailable", "reason": a["reason"]}));
                }
            }
            let s = d.rpc("session.new", params)?;
            let mut out = summarize(&s);
            out["lookup"] = lookup_of(d, s["id"].as_str().unwrap_or(""));
            if !s["base"].is_null() {
                out["base"] = shape_base(&s["base"]);
            }
            if let Some(n) = remote_note {
                out["remote"] = n;
            } else if params_wants_remote(args) {
                out["remote"] = json!("connects as it starts");
            }
            if args.get("go").and_then(Value::as_bool) == Some(true) {
                // The session exists either way; a failed switch is a note,
                // not a failed launch.
                match d.rpc("ui.goto", json!({"ref": s["id"]})) {
                    Ok(_) => out["user_switched_to_it"] = json!(true),
                    Err(e) => out["switch_failed"] = json!(format!("{e:#}")),
                }
            }
            Ok(out)
        }
        "fork_session" => {
            let mut params = json!({"ref": session_ref(args)?});
            for k in [
                "prompt",
                "context",
                "related",
                "name",
                "description",
                "model",
                "branch",
            ] {
                if let Some(v) = args.get(k) {
                    params[k] = v.clone();
                }
            }
            if args.get("worktree").and_then(Value::as_bool) == Some(true) {
                params["workspace"] = json!(true);
            }
            if let Some((id, _)) = by.session() {
                params["launched_by"] = json!(id);
            }
            let s = d.rpc("session.fork", params)?;
            let mut out = summarize(&s);
            out["lookup"] = lookup_of(d, s["id"].as_str().unwrap_or(""));
            out["warnings"] = s["warnings"].clone();
            if args.get("go").and_then(Value::as_bool) == Some(true) {
                // The fork exists either way; a failed switch is a note.
                match d.rpc("ui.goto", json!({"ref": s["id"]})) {
                    Ok(_) => out["user_switched_to_it"] = json!(true),
                    Err(e) => out["switch_failed"] = json!(format!("{e:#}")),
                }
            }
            Ok(out)
        }
        "update_session" => {
            let r = session_ref(args)?;
            let id = d.rpc("session.get", json!({"ref": r}))?["id"].clone();
            // Background checked first (once): a refused one leaves the
            // session as it was. Added last, after the other edits.
            let related = crate::methods::ref_list(args, "add_related");
            let checked = if arg_str(args, "add_context").is_some() || !related.is_empty() {
                let db = d.db();
                let s = db.resolve_ref(id.as_str().unwrap_or(""))?;
                crate::methods::refuse_overlord(&s, "given background")?;
                let (note, links) = crate::context::check(
                    &db,
                    arg_str(args, "add_context"),
                    &related,
                    Some(s.id.as_str()),
                )?;
                // A worker's note is stored with its name first: the cap
                // holds for that, checked before any edit.
                if let (Some((_, name)), Some(n)) = (by.session(), &note) {
                    crate::context::session_note(name, n)?;
                }
                Some((note, links))
            } else {
                None
            };
            if let Some(n) = arg_str(args, "name") {
                d.rpc("session.rename", json!({"ref": id, "name": n}))?;
            }
            if let Some(v) = args.get("description").and_then(Value::as_str) {
                d.rpc("session.describe", json!({"ref": id, "description": v}))?;
            }
            if let Some(v) = args.get("notes").and_then(Value::as_str) {
                d.rpc("session.notes", json!({"ref": id, "notes": v}))?;
            }
            let mut delivery = None;
            if let Some((note, links)) = checked {
                // (In-process: the checked values never travel over RPC.)
                let hooks = d.first_background_hooks(id.as_str().unwrap_or(""));
                let r = {
                    let db = d.db();
                    let s = db.resolve_ref(id.as_str().unwrap_or(""))?;
                    crate::methods::context_store_by(
                        &db,
                        &s,
                        note,
                        &links,
                        &rlord_core::paths::data_dir(),
                        hooks,
                        by.session().map(|(_, n)| n),
                    )?
                };
                d.changed();
                delivery = Some(r["delivery"].clone());
            }
            let add = args.get("add_tags").cloned().unwrap_or(json!([]));
            let remove = args.get("remove_tags").cloned().unwrap_or(json!([]));
            if add.as_array().is_some_and(|a| !a.is_empty())
                || remove.as_array().is_some_and(|a| !a.is_empty())
            {
                d.rpc(
                    "session.tag",
                    json!({"ref": id, "add": add, "remove": remove}),
                )?;
            }
            if let Some(p) = args.get("pinned").and_then(Value::as_bool) {
                d.rpc("session.pin", json!({"ref": id, "pinned": p}))?;
            }
            // An overlord edit is a review: triage stops listing it until it
            // changes again. A worker's is not (the overlord still has to
            // see the change).
            if *by == Caller::Overlord {
                d.rpc("overlord.mark_reviewed", json!({"sessions": [id]}))?;
            }
            let mut out = summarize(&d.rpc("session.get", json!({"ref": id}))?);
            // When the background added reaches the agent.
            if let Some(v) = delivery {
                out["background_delivery"] = v;
            }
            Ok(out)
        }
        "list_groups" => d.rpc("tag.list", json!({})),
        "remote_control" => match (
            arg_str(args, "session"),
            args.get("on").and_then(Value::as_bool),
        ) {
            (Some(r), Some(on)) => d.rpc(
                "remote.set",
                json!({"ref": r, "on": on, "restart": arg_str(args, "restart")}),
            ),
            (r, None) => d.rpc("remote.status", json!({"ref": r})),
            (None, Some(_)) => bail!("which session? (pass `session`)"),
        },
        "set_group_order" => d.rpc(
            "tag.order",
            json!({"order": args.get("order").cloned().unwrap_or(json!([]))}),
        ),
        "rename_group" => d.rpc(
            "tag.rename",
            json!({"from": arg_str(args, "from").context("missing 'from'")?,
                   "to": arg_str(args, "to").context("missing 'to'")?}),
        ),
        "organize" => {
            let changes = args
                .get("changes")
                .and_then(Value::as_array)
                .context("missing 'changes'")?;
            let mut done = Vec::new();
            for c in changes {
                // Each change is an update_session; report per session.
                match call_as(d, by, "update_session", c) {
                    Ok(s) => done.push(json!({"session": s["name"], "tags": s["tags"]})),
                    Err(e) => {
                        done.push(json!({"session": c["session"], "error": format!("{e:#}")}))
                    }
                }
            }
            Ok(json!({"results": done}))
        }
        "attention" => d.rpc(
            "attention.list",
            json!({"limit": args.get("limit").and_then(Value::as_u64)}),
        ),
        "triage" => {
            let mut p = Map::new();
            if let Some(v) = args.get("all").and_then(Value::as_bool) {
                p.insert("all".into(), json!(v));
            }
            if let Some(v) = args.get("limit").and_then(Value::as_u64) {
                p.insert("limit".into(), json!(v));
            }
            d.rpc("overlord.triage", Value::Object(p))
        }
        "mark_reviewed" => d.rpc(
            "overlord.mark_reviewed",
            json!({"sessions": args.get("sessions").cloned().unwrap_or(json!([])),
                   "all": args.get("all").and_then(Value::as_bool).unwrap_or(false)}),
        ),
        "scan_agent_sessions" => {
            let mut p = Map::new();
            for k in ["since_days", "limit", "query", "ids"] {
                if let Some(v) = args.get(k) {
                    p.insert(k.into(), v.clone());
                }
            }
            let r = d.rpc("session.import_scan", Value::Object(p))?;
            let rows: Vec<Value> = r["candidates"]
                .as_array()
                .map(|a| a.iter().map(summarize_candidate).collect())
                .unwrap_or_default();
            let mut out = json!({"count": rows.len(), "conversations": rows});
            if r["rejected"].as_array().is_some_and(|a| !a.is_empty()) {
                out["not_importable"] = r["rejected"].clone();
            }
            for k in [
                "setup",
                "unmatched",
                "unmatched_more",
                "already_in_rlord",
                "unreadable",
            ] {
                if !r[k].is_null() {
                    out[k] = r[k].clone();
                }
            }
            Ok(out)
        }
        "import_sessions" => {
            let items = args
                .get("sessions")
                .and_then(Value::as_array)
                .context("missing 'sessions'")?;
            let mut results = Vec::new();
            for it in items {
                let id = it["id"].as_str().unwrap_or("").trim();
                let mut p = Map::new();
                p.insert("agent_session".into(), json!(id));
                for k in [
                    "name",
                    "description",
                    "notes",
                    "tags",
                    "archive",
                    "recreate_worktree",
                ] {
                    if let Some(v) = it.get(k) {
                        p.insert(k.into(), v.clone());
                    }
                }
                match d.rpc("session.import", Value::Object(p)) {
                    Ok(s) => {
                        // Imported with its meta-context set: already reviewed.
                        // Best effort: the import itself succeeded either way.
                        let _ = d.rpc("overlord.mark_reviewed", json!({"sessions": [s["id"]]}));
                        let mut row = json!({"id": id, "session": s["name"],
                                             "archived": !s["archived_at"].is_null()});
                        if !s["warning"].is_null() {
                            row["warning"] = s["warning"].clone();
                        }
                        if let Some(c) = s["running_in"]["stop_command"].as_str() {
                            row["stop_first"] = json!(c);
                        }
                        results.push(row);
                    }
                    Err(e) => results.push(json!({"id": id, "error": format!("{e:#}")})),
                }
            }
            Ok(json!({"results": results}))
        }
        "send_to_session" => {
            let mut p = json!({"ref": session_ref(args)?,
                   "text": args.get("text").and_then(Value::as_str).context("missing 'text'")?,
                   "context": arg_str(args, "context"),
                   "when_idle": args.get("when_idle").and_then(Value::as_bool).unwrap_or(false)});
            // A worker's message is framed and logged as its session's.
            if let Some((id, name)) = by.session() {
                p["from"] = json!({"session": id, "name": name});
            }
            d.rpc("session.send", p)
        }
        // (Hidden from workers: `WORKER_HIDDEN`.)
        "compact_session" => d.rpc(
            "session.compact",
            json!({"ref": session_ref(args)?, "then": arg_str(args, "then"),
                   "context": arg_str(args, "context")}),
        ),
        "resume_after_limit" => {
            let mut p = Map::new();
            for k in ["sessions", "message", "cancel"] {
                if let Some(v) = args.get(k).filter(|v| !v.is_null()) {
                    p.insert(k.into(), v.clone());
                }
            }
            d.rpc("limits.resume", Value::Object(p))
        }
        "set_auto_resume" => {
            let on = match args.get("on") {
                None | Some(Value::Null) => Value::Null,
                Some(Value::Bool(on)) => json!(on),
                Some(other) => bail!("on: true or false, not {other}"),
            };
            d.rpc("limits.auto_resume", json!({"on": on}))
        }
        "session_action" => {
            let r = session_ref(args)?;
            let method = match arg_str(args, "action") {
                Some("restart") => "session.restart",
                Some("stop") => "session.stop",
                Some("archive") => "session.archive",
                Some("unarchive") => "session.unarchive",
                other => bail!("unknown action {other:?}"),
            };
            let s = d.rpc("session.get", json!({"ref": r}))?;
            if crate::overlord::is_overlord_role(s["role"].as_str().unwrap_or(""))
                && method != "session.restart"
            {
                bail!("the overlord can't stop or archive itself");
            }
            d.rpc(method, json!({"ref": s["id"]}))
        }
        "move_session" => {
            let r = session_ref(args)?;
            let mut params = json!({"ref": r, "path": arg_str(args, "path"),
                   "by": if by.session().is_some() { "session" } else { "overlord" }});
            if let Some(how) = arg_str(args, "how") {
                params["how"] = json!(how);
            }
            if let Some(b) = arg_str(args, "branch") {
                params["branch"] = json!(b);
            }
            let mut v = d.rpc("session.move", params)?;
            // (Restarted only once moved; a failed restart is its own
            // error, with the folder already fixed.)
            if args.get("restart").and_then(Value::as_bool) == Some(true) {
                let id = v["moved"].as_str().unwrap_or(&r).to_string();
                v["restarted"] = match d.rpc("session.restart", json!({"ref": id})) {
                    Ok(_) => json!(true),
                    Err(e) => json!({"error": format!("{e:#}")}),
                };
            }
            Ok(v)
        }
        other => bail!("unknown tool '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scanned conversation with a session in another manager hands the
    /// subagent its raw facts there, and the command to stop it there
    /// while it runs or may.
    #[test]
    fn a_candidate_carries_its_session_in_another_manager() {
        let c = json!({"agent_session": "a1", "agent": "claude", "cwd": "/w",
                       "dir_exists": true, "last_active_at": 1,
                       "source": {"source": "agent-deck", "id": "ad-1", "title": "auth-fix",
                                  "tag_hint": ["work", "api"], "source_group": "work/api",
                                  "archived": false, "running": true,
                                  "stop_command": "agent-deck session stop ad-1",
                                  "stop_first": "agent-deck session stop ad-1"}});
        let row = summarize_candidate(&c);
        let f = &row["from"];
        assert_eq!(f["source"], "agent-deck");
        assert_eq!(f["title"], "auth-fix");
        assert_eq!(f["tag_hint"], json!(["work", "api"]));
        assert_eq!(f["group_path"], "work/api");
        assert_eq!(f["running"], true);
        assert_eq!(f["stop_first"], "agent-deck session stop ad-1");
        // Not known whether it runs: it may, so stop_first still.
        let mut c = c;
        c["source"]["running"] = Value::Null;
        let f = summarize_candidate(&c)["from"].clone();
        assert_eq!(f["running"], "unknown");
        assert_eq!(f["stop_first"], "agent-deck session stop ad-1");
        // No stop_first from the scan (stopped there): none here.
        c["source"]["running"] = json!(false);
        c["source"]["stop_first"] = Value::Null;
        assert!(summarize_candidate(&c)["from"]["stop_first"].is_null());
        c["source"] = Value::Null;
        assert!(summarize_candidate(&c)["from"].is_null());
    }

    /// A list row says what it was forked from and how many live forks it
    /// has; `get_session` has the whole list.
    #[test]
    fn a_row_counts_its_live_forks() {
        let s = json!({"id": "01p", "name": "api", "status": "idle", "archived_at": null,
                       "forked_from": "01g", "forked_from_name": "base",
                       "fork_count": 2, "live_fork_count": 1});
        let row = summarize(&s);
        assert_eq!(row["live_forks"], 1);
        assert!(row.get("forks").is_none());
        assert_eq!(row["forked_from"], json!({"id": "01g", "name": "base"}));
        assert!(
            summarize(&json!({"id": "x", "fork_count": 1, "live_fork_count": 0}))
                .get("live_forks")
                .is_none()
        );
    }

    /// list_sessions' rows bound each description (a paragraph, not a
    /// page).
    #[test]
    fn a_row_bounds_its_description() {
        let long = "word ".repeat(400);
        let row = summarize(&json!({"id": "x", "description": long}));
        let d = row["description"].as_str().unwrap();
        assert_eq!(d.chars().count(), crate::session_tools::DESCRIPTION_MAX + 1);
        let row = summarize(&json!({"id": "x", "description": "Fixing it. Next: CI."}));
        assert_eq!(row["description"], "Fixing it. Next: CI.");
    }

    /// A failed start reaches the overlord as `error` with what its pane
    /// showed, clipped.
    #[test]
    fn a_failed_start_says_why_to_the_overlord() {
        let long = format!("{}boom", "x".repeat(500));
        let row = json!({"id": "s", "status": "stopped", "shown_status": "error",
                         "start_error": {"at": 1, "exit": 1, "text": long}});
        let f: std::collections::HashMap<_, _> = status_fields(&row).into_iter().collect();
        assert_eq!(f["status"], "error");
        let e = f["start_error"].as_str().unwrap();
        assert!(e.ends_with("boom") && e.chars().count() == START_ERROR_MAX);
        let mut got = row.clone();
        overlord_status(&mut got);
        assert!(got["start_error"].is_string());
    }

    /// Every tool, classified. A new tool must be placed here: read-only
    /// only if it changes nothing and starts nothing.
    const MUTATING: &[&str] = &[
        "goto_session",
        "show_list",
        "summarize_sessions",
        "open_keys",
        "set_list_view",
        "set_list_dividers",
        "get_session_defaults",
        "list_agents",
        "propose_session",
        "confirm_new_session",
        "confirm_setup",
        "create_session",
        "fork_session",
        "update_session",
        "remote_control",
        "set_group_order",
        "rename_group",
        "organize",
        "triage",
        "mark_reviewed",
        "scan_agent_sessions",
        "import_sessions",
        "send_to_session",
        "compact_session",
        "resume_after_limit",
        "set_auto_resume",
        "session_action",
        "move_session",
        // (Fetches, and moves rlord's tree in the repo.)
        "repo_latest",
    ];

    fn names_of(v: &Value) -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    /// Every tool is placed for workers: hidden, pre-approved, or (the
    /// rest) asking. A new tool in `tools()` lands among those that ask
    /// unless it is put elsewhere here.
    #[test]
    fn every_tool_is_classified_for_workers() {
        let all = names_of(&tools());
        let own = crate::session_tools::names();
        let prompting = worker_prompting();
        for name in &all {
            let hidden = hidden_from_workers(name);
            let pre = worker_preapproved(name);
            let asks = prompting.contains(name);
            // (search_history / read_history: the overlord's are hidden,
            // the session's own are pre-approved.)
            let n = [hidden, pre && !own.contains(name), asks]
                .iter()
                .filter(|b| **b)
                .count();
            assert_eq!(
                n, 1,
                "{name}: hidden {hidden}, pre-approved {pre}, asks {asks}"
            );
        }
        for (name, why) in WORKER_HIDDEN {
            assert!(all.contains(&name.to_string()), "{name} is no tool");
            assert!(!why.trim().is_empty(), "{name}: say why it is hidden");
        }
        for name in WORKER_PREAPPROVED {
            assert!(
                all.contains(&name.to_string()) || own.contains(&name.to_string()),
                "{name} is no tool"
            );
        }
    }

    #[test]
    fn worker_preapproved_is_read_only() {
        let own = crate::session_tools::names();
        for name in WORKER_PREAPPROVED {
            if PREAPPROVED_WRITES.contains(name) {
                // (The one write, with its reason: `PREAPPROVED_WRITES`.)
                assert!(own.contains(&name.to_string()), "{name}: only its own");
                continue;
            }
            assert!(
                own.contains(&name.to_string())
                    || READ_ONLY_TOOLS.contains(name)
                    || ["get_session_defaults", "list_agents"].contains(name),
                "{name} changes something: it can't run unasked"
            );
            assert!(!rlord_core::agents::SEND_TOOLS.contains(name), "{name}");
        }
    }

    #[test]
    fn worker_tools_hide_overlord_only_tools() {
        let w = worker_tools();
        let names = names_of(&w);
        for (h, _) in WORKER_HIDDEN {
            if *h == "search_history" || *h == "read_history" {
                continue;
            }
            assert!(!names.contains(&h.to_string()), "{h}");
        }
        for one in ["search_history", "read_history"] {
            assert_eq!(names.iter().filter(|n| *n == one).count(), 1, "{one}");
        }
        let search = w
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "search_history")
            .unwrap();
        assert_eq!(
            search["inputSchema"]["properties"]["scope"]["enum"],
            json!(["related", "all"])
        );
        for t in [
            "create_session",
            "fork_session",
            "send_to_session",
            "session_action",
        ] {
            assert!(names.contains(&t.to_string()), "{t}");
        }
    }

    #[test]
    fn worker_wording_names_real_tools_and_parameters() {
        let w = worker_tools();
        let by_name = |n: &str| {
            w.as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == n)
                .cloned()
        };
        for (tool, param, text) in WORKER_WORDING {
            let t = by_name(tool).unwrap_or_else(|| panic!("{tool} is no worker tool"));
            if param.is_empty() {
                assert_eq!(t["description"], *text, "{tool}");
            } else {
                assert!(
                    tools()
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|o| o["name"] == *tool
                            && o["inputSchema"]["properties"].get(*param).is_some()),
                    "{tool}.{param} is no parameter"
                );
                assert_eq!(t["inputSchema"]["properties"][*param]["description"], *text);
            }
        }
        let text = w.to_string();
        for overlord_voice in [
            "your overlay",
            "Passed on by the overlord",
            "The user's words",
        ] {
            assert!(!text.contains(overlord_voice), "{overlord_voice}");
        }
        // Every session parameter offers `self`.
        let send = by_name("send_to_session").unwrap();
        assert!(send["inputSchema"]["properties"]["session"]["description"]
            .as_str()
            .unwrap()
            .contains("`self`"));
        let organize = by_name("organize").unwrap();
        assert!(
            organize["inputSchema"]["properties"]["changes"]["items"]["properties"]["session"]
                ["description"]
                .as_str()
                .unwrap()
                .contains("`self`")
        );
        // The overlord's list is untouched.
        assert!(!tools().to_string().contains("`self`"));
    }

    #[test]
    fn worker_tools_carry_read_only_hints() {
        for t in worker_tools().as_array().unwrap() {
            let name = t["name"].as_str().unwrap();
            assert_eq!(
                t["annotations"]["readOnlyHint"],
                json!(worker_preapproved(name) && !PREAPPROVED_WRITES.contains(&name)),
                "{name}"
            );
        }
    }

    /// The worker list costs every worker session context: it can't grow
    /// unnoticed. (Measured at 27,319 characters; raise the cap only on
    /// purpose.)
    #[test]
    fn the_worker_tool_list_stays_small() {
        let n = worker_tools().to_string().chars().count();
        assert!(
            n < WORKER_LIST_MAX,
            "the worker tool list is {n} characters"
        );
    }

    /// An overlord edit marks the session reviewed (triage stops listing
    /// it); a worker's doesn't (the overlord still has to see it).
    #[test]
    fn a_worker_edit_does_not_mark_reviewed() {
        use rlord_core::config::Config;
        use rlord_core::db::{Db, NewSession};
        let db = Db::open_in_memory().unwrap();
        for id in ["01T", "01W"] {
            db.insert_session(&NewSession {
                id,
                name: id,
                agent: "claude",
                agent_session: None,
                project_path: &format!("/tmp/rlord-mcp-test/{id}"),
                tmux_session: None,
                launch_spec: "{}",
                created_at: 1,
                repo_path: None,
                workspace_path: None,
                branch: None,
                role: "",
            })
            .unwrap();
        }
        let d = crate::Daemon::new(db, Config::default());
        let listed = |d: &crate::Daemon| -> Vec<String> {
            let t = d.rpc("overlord.triage", json!({})).unwrap();
            t["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["id"].as_str().unwrap().to_string())
                .collect()
        };
        assert!(listed(&d).contains(&"01T".to_string()));
        let worker = Caller::Session {
            id: "01W".into(),
            name: "w".into(),
        };
        let edit = json!({"session": "01T", "description": "the login fix"});
        call_as(&d, &worker, "update_session", &edit).unwrap();
        assert!(listed(&d).contains(&"01T".to_string()));
        call_as(&d, &Caller::Overlord, "update_session", &edit).unwrap();
        assert!(!listed(&d).contains(&"01T".to_string()));
    }

    /// A worker's note over the cap once its name is put first is refused
    /// before any edit: the session is left as it was.
    #[test]
    fn a_refused_worker_note_leaves_the_session_unchanged() {
        use rlord_core::config::Config;
        use rlord_core::db::{Db, NewSession};
        let db = Db::open_in_memory().unwrap();
        db.insert_session(&NewSession {
            id: "01T",
            name: "01T",
            agent: "claude",
            agent_session: None,
            project_path: "/tmp/rlord-mcp-test/01T",
            tmux_session: None,
            launch_spec: "{}",
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: "",
        })
        .unwrap();
        let d = crate::Daemon::new(db, Config::default());
        let worker = Caller::Session {
            id: "01W".into(),
            name: "w".into(),
        };
        let note = "x".repeat(crate::context::NOTE_MAX);
        let e = call_as(
            &d,
            &worker,
            "update_session",
            &json!({"session": "01T", "name": "renamed", "description": "d", "add_context": note}),
        )
        .unwrap_err();
        assert!(e.to_string().contains("at most"), "{e}");
        let s = d.db().resolve_ref("01T").unwrap();
        assert_eq!((s.name.as_str(), s.description.as_str()), ("01T", ""));
    }

    #[test]
    fn repo_latest_is_shaped_for_the_overlord() {
        let now = rlord_core::types::now_ms();
        let r = json!({
            "repo": "/r", "git": true, "path": "/r/.worktrees/.rlord-latest", "ref": "main",
            "default_branch": true, "remote": "origin", "commit": "abcdef1234567890",
            "subject": "Fix", "committed_at": now - 7_200_000, "source": "remote",
            "fetch": "fetched", "fetched_at": now,
            "moved": {"from": "9f8e7d6c5b4a", "commits": 14},
            "local": {"ahead": 0, "behind": 3, "checked_out_at": "/r", "uncommitted": null},
            "warnings": [],
        });
        let v = shape_repo_latest(&r);
        assert_eq!(v["commit"], "abcdef1");
        assert_eq!(v["committed"], "2h ago");
        assert_eq!(v["fetched"], "0s ago");
        assert_eq!(v["moved"], json!({"from": "9f8e7d6", "commits": 14}));
        assert!(v.get("warnings").is_none() && v.get("committed_at").is_none());
        assert!(v["local"].get("uncommitted").is_none());
        // Diverged: both sides, short.
        let r = json!({"git": true, "ref": "x", "remote": "origin", "diverged": true,
                       "local": {"commit": "1111111111", "ahead": 2},
                       "remote_side": {"commit": "2222222222", "ahead": 5}, "hint": "ask"});
        let v = shape_repo_latest(&r);
        assert_eq!(v["local"]["commit"], "1111111");
        assert_eq!(v["remote_branch"], json!({"commit": "2222222", "ahead": 5}));
        assert_eq!(v["remote"], "origin");
        assert_eq!(
            shape_base(&json!({"commit": "abcdef1234", "label": "origin/main", "warnings": []})),
            json!({"commit": "abcdef1", "label": "origin/main"})
        );
    }

    #[test]
    fn find_repos_reports_skipped_folders_and_no_roots() {
        let skipped: Vec<Value> = (0..12)
            .map(|i| json!({"path": format!("/x/{i}"), "why": "privacy", "text": "macOS asks permission"}))
            .collect();
        let r = json!({
            "repos": [{"path": "/h/ko/a", "default": false, "last_used_at": null},
                      {"path": "/h/b", "default": false, "last_used_at": null}],
            "roots": ["/h"], "skipped": skipped, "skipped_more": 3,
        });
        let out = shape_find_repos(&r, "ko");
        assert_eq!(out["repos"].as_array().unwrap().len(), 1);
        assert_eq!(out["skipped"].as_array().unwrap().len(), 10);
        assert_eq!(out["skipped"][0]["why"], "macOS asks permission");
        assert_eq!(out["skipped_more"], 5);
        assert!(out.get("note").is_none());
        let out = shape_find_repos(&json!({"repos": [], "roots": []}), "");
        assert!(out["note"].as_str().unwrap().contains("no code folder"));
        assert!(out.get("skipped").is_none());
    }

    /// `prefer` without a `base` goes nowhere (create, propose, confirm).
    #[test]
    fn prefer_goes_only_with_a_base() {
        let a = json!({"prompt": "x", "prefer": "local"});
        assert!(new_session_params(&a).get("prefer").is_none());
        assert!(
            confirm_params(&json!({"description": "d", "prefer": "local"}))
                .get("prefer")
                .is_none()
        );
        let b = json!({"prompt": "x", "base": "feat", "prefer": "local"});
        assert_eq!(new_session_params(&b)["prefer"], "local");
    }

    /// `confirm_new_session` passes `base` and `prefer` on to the form,
    /// and nothing it doesn't know.
    #[test]
    fn confirm_new_session_forwards_base_and_prefer() {
        let p = confirm_params(&json!({
            "description": "d", "base": "feat", "prefer": "local",
            "changed": ["base"], "note": "n", "extra_args": ["x"],
        }));
        assert_eq!(
            p,
            json!({"description": "d", "base": "feat", "prefer": "local",
                   "changed": ["base"], "note": "n"})
        );
    }

    #[test]
    fn new_session_fields_are_whitelisted() {
        let p = new_session_params(&json!({
            "prompt": "fix it", "context": "repo is /r", "related": ["auth", 3, " "],
            "extra_args": ["--dangerously-skip-permissions"], "role": "overlord",
            "tmux_name": "x", "by_overlord": false,
            // (`base_resolved` only from the daemon.)
            "base": "feat", "base_resolved": {"commit": "x"},
            "location_resolved": {"repo": "/x", "project": "/x"},
        }));
        assert_eq!(
            p,
            json!({"prompt": "fix it", "context": "repo is /r", "related": ["auth"], "base": "feat"})
        );
    }

    /// `set_list_dividers` without arguments reads them, by the sort names
    /// the tools use (as `get_ui_state` has them); a sort without dividers
    /// is refused. (Saving: `ui::divider_tests`.)
    #[test]
    fn list_dividers_read_by_sort_name() {
        let db = rlord_core::db::Db::open_in_memory().unwrap();
        let d = crate::Daemon::new(db, Default::default());
        let want = json!({"enabled": true, "pinned": true, "updated": ["24h", "1w"],
                          "user": ["24h", "1w"], "state": [], "created": [], "usage": []});
        let v = call(&d, "set_list_dividers", &json!({})).unwrap();
        assert_eq!(v["list_dividers"], want);
        assert_eq!(crate::ui::dividers_view(&d.config().list.dividers), want);
        let e = call(
            &d,
            "set_list_dividers",
            &json!({"sort": "name", "thresholds": ["1h"]}),
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("no dividers"), "{e:#}");
        // add/remove are offered (preferred over the whole list).
        let tool = tools()
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "set_list_dividers")
            .cloned()
            .unwrap();
        for k in ["sort", "thresholds", "add", "remove", "enabled", "pinned"] {
            assert!(tool["inputSchema"]["properties"][k].is_object(), "{k}");
        }
        // A sort with nothing to set is refused, not read.
        let e = call(&d, "set_list_dividers", &json!({"sort": "user"})).unwrap_err();
        assert!(format!("{e:#}").contains("changes nothing"), "{e:#}");
        // Hidden from workers: the user's own list.
        assert!(hidden_from_workers("set_list_dividers"));
    }

    #[test]
    fn read_only_tools_are_an_explicit_allow_list() {
        let all: Vec<String> = tools()
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for name in &all {
            let ro = READ_ONLY_TOOLS.contains(&name.as_str());
            let rw = MUTATING.contains(&name.as_str());
            assert!(
                ro != rw,
                "{name}: classify it in READ_ONLY_TOOLS or MUTATING"
            );
        }
        for name in READ_ONLY_TOOLS.iter().chain(MUTATING) {
            assert!(all.iter().any(|n| n == name), "{name} is no tool");
        }
        for t in rlord_core::agents::SEND_TOOLS {
            assert!(!READ_ONLY_TOOLS.contains(t));
        }
        let served = tools_for(false);
        assert_eq!(served.as_array().unwrap().len(), READ_ONLY_TOOLS.len());
        assert_eq!(tools_for(true), tools());
    }
}
