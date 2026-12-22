//! The overlord: a long-running agent session whose job is to drive rlord
//! itself. It is an ordinary session in every respect (tmux, hooks,
//! resume) plus three things: `role = 'overlord'`, a fixed tmux name, and
//! rlord's MCP server wired in with its tools pre-allowed.
//!
//! There can be one overlord per agent (Claude Code, Codex, OpenCode), and
//! exactly one of them is **active**: the one the overlay shows and every
//! request goes to (`n`, `rlord overlord ask`, Remote Control's "you").
//! The others keep running in the background with their own conversation,
//! and get nothing. The user switches by hand (`switch`): an agent's
//! overlord is created the first time it is switched to, with that agent's
//! defaults (`model_effort_for`), and switching back finds it where it
//! was. Nothing switches by itself. In the DB each is a row with the
//! overlord's role, told apart by its agent; kv `overlord_active` names
//! the active one's id (none: the oldest, i.e. the one row an older
//! install has). Each has its own folder and tmux session (`dir_for`,
//! `free_tmux_name`).
//!
//! Each one: a strong model at medium effort. It does light work itself and
//! sends anything heavier to a subagent or a new session (`overlord.md`).
//! It is restarted on a fresh conversation once it has sat idle
//! (`start_fresh_keeper`), and looks its own past up with `recall`
//! (recall.rs) rather than carrying it.
//!
//! It lives in its own folder under the data dir. On every `ensure` that
//! folder's CLAUDE.md / AGENTS.md / GEMINI.md (the same standing instructions,
//! from `overlord.md` plus the user's own), each agent's MCP config and its
//! subagents are regenerated (`write_files`), so upgrades to rlord reach an
//! existing overlord on its next restart. Any agent rlord runs can run it.
//!
//! The overlord used to be two sessions (a fast front desk and a
//! "mastermind" behind it). `migrate` turns such a pair into the one
//! overlord: the mastermind's conversation carries on as the overlord's.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use rlord_core::agents::{codex, opencode, transcript, Agent};
use rlord_core::config::Config;
use rlord_core::db::Db;
use rlord_core::themes;
use rlord_core::types::{Session, Status};
use rlord_core::{models, paths, tmux};

use crate::methods;

/// The overlord's role in the DB, and its display name.
pub const ROLE: &str = "overlord";
/// The first overlord's tmux session name. One added later for another
/// agent is `overlord-rlord-<agent>` (`free_tmux_name`). The overlay embeds
/// the active one's pane.
pub const TMUX_NAME: &str = "overlord-rlord";
/// kv: when an overlord last started a fresh conversation (ms), per
/// overlord (`fresh_at`). On its own (no id): the one overlord of an
/// older install.
pub const FRESH_AT: &str = "overlord_fresh_at";
/// kv: don't offer this default model for the overlord again.
pub const DEFAULT_DECLINED: &str = "default_declined:overlord";

const INSTRUCTIONS: &str = include_str!("overlord.md");
/// Subagents it delegates to, in Claude's format (written to its
/// `.claude/agents/`, and converted for the other agents: `write_files`).
const SUBAGENTS: &[(&str, &str)] = &[
    ("rlord-tidy.md", include_str!("tidy.md")),
    ("rlord-import.md", include_str!("import.md")),
];

/// Where the subagents' instructions are also written as plain files, in
/// the overlord's folder (`overlord.md` points at it).
const SUBAGENT_DIR: &str = "subagents";

/// The second session's role, tmux name and folder, from when the overlord
/// was two (see `migrate`).
const OLD_MASTERMIND: &str = "mastermind";

/// Whether a session role is the overlord's (a fixed row: no rename, tags,
/// notes, archive).
pub fn is_overlord_role(role: &str) -> bool {
    role == ROLE
}

/// The active overlord's session, if one has been set up.
pub fn session(db: &Db) -> Result<Option<Session>> {
    db.overlord()
}

/// Every overlord (one per agent at most), oldest first.
pub fn all(db: &Db) -> Result<Vec<Session>> {
    db.overlords()
}

/// The overlord that runs on `agent`, if it has been started.
pub fn for_agent(db: &Db, agent: Agent) -> Result<Option<Session>> {
    Ok(all(db)?.into_iter().find(|s| s.agent == agent.name()))
}

/// The first overlord's folder.
fn default_dir() -> PathBuf {
    paths::data_dir().join(ROLE)
}

/// The folder an overlord added for `agent` gets when the first one's is
/// taken.
fn agent_dir(agent: Agent) -> PathBuf {
    paths::data_dir().join(format!("{ROLE}-{}", agent.name()))
}

/// The folder a new overlord on `agent` gets: its own. Each agent finds
/// its conversations by folder (Claude resumes and lists them per folder;
/// a Codex thread is bound by where it started), so two overlords in one
/// folder would see each other's. The first overlord gets the plain
/// folder, any later one its agent's.
fn dir_for(db: &Db, agent: Agent) -> Result<PathBuf> {
    // (Not by comparing folders: a session's is stored resolved, and an
    // overlord that began as the mastermind lives in neither.)
    Ok(if all(db)?.is_empty() {
        default_dir()
    } else {
        agent_dir(agent)
    })
}

/// Every folder an overlord has run in or may: its conversations there
/// are its own (full of searches), never search results.
/// An overlord (`role`), or a session that ran in an overlord's folder
/// (the retired front desk): never a worker's related session, never
/// given look-ups. The one test (`search`, `session_tools`).
pub fn overlords_at(role: &str, folder: &str) -> bool {
    is_overlord_role(role) || dirs().iter().any(|d| d.to_string_lossy() == folder)
}

pub fn dirs() -> Vec<PathBuf> {
    let mut v = vec![default_dir(), paths::data_dir().join(OLD_MASTERMIND)];
    v.extend(Agent::ALL.into_iter().map(agent_dir));
    v
}

/// Whether `name` is an overlord's tmux session name.
pub fn is_tmux_name(name: &str) -> bool {
    name == TMUX_NAME
        || name
            .strip_prefix(TMUX_NAME)
            .and_then(|r| r.strip_prefix('-'))
            .is_some_and(|a| Agent::parse(a).is_some())
}

/// The tmux name for an overlord on `agent` that has none of its own yet:
/// the plain one while no other overlord holds it.
pub fn free_tmux_name(db: &Db, agent: &str) -> String {
    if db.tmux_name_taken(TMUX_NAME).unwrap_or(false) {
        format!("{TMUX_NAME}-{}", agent.trim())
    } else {
        TMUX_NAME.to_string()
    }
}

fn fresh_at_key(id: &str) -> String {
    format!("{FRESH_AT}:{id}")
}

/// When overlord `id` last started a fresh conversation (0: never known).
pub fn fresh_at(db: &Db, id: &str) -> Result<i64> {
    let v = match db.kv_get(&fresh_at_key(id))? {
        Some(v) => Some(v),
        // (From before there could be several.)
        None => db.kv_get(FRESH_AT)?,
    };
    Ok(v.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// Overlord `id` starts a fresh conversation now (`ts`).
pub fn set_fresh_at(db: &Db, id: &str, ts: i64) -> Result<()> {
    db.kv_set(&fresh_at_key(id), &ts.to_string())
}

/// User-authored standing instructions appended to the generated ones.
pub fn user_instructions_path() -> PathBuf {
    paths::config_path()
        .parent()
        .map(|p| p.join("overlord.md"))
        .unwrap_or_else(|| PathBuf::from("overlord.md"))
}

/// The flags that set `effort` on `agent` (none: it has no such setting,
/// or the agent's own default is wanted).
pub fn effort_args(agent: Agent, effort: &str) -> Vec<String> {
    let effort = effort.trim();
    if effort.is_empty() {
        return Vec::new();
    }
    match agent {
        Agent::Claude => vec!["--effort".into(), effort.into()],
        Agent::Codex => vec![
            "-c".into(),
            format!("model_reasoning_effort={}", codex::toml_str(effort)),
        ],
        Agent::OpenCode => Vec::new(),
    }
}

/// The overlord's (model, effort) on `agent`: the configured ones when that
/// is the configured agent (they are meant for it), else that agent's
/// defaults. Codex with no model set: the top of its own catalog
/// (`codex_top_model`). Used where an overlord is set up or created, so the
/// slug is shown in the form and stored on the session then; later starts
/// keep it.
fn model_effort_for(cfg: &Config, agent: Agent) -> (String, String) {
    model_effort_in(cfg, agent, &codex::home())
}

fn model_effort_in(cfg: &Config, agent: Agent, codex_home: &Path) -> (String, String) {
    let (m, e) = if cfg.overlord.agent.trim() == agent.name() {
        (
            cfg.overlord.model.trim().to_string(),
            cfg.overlord.effort.trim().to_string(),
        )
    } else {
        let (m, e) = rlord_core::config::OverlordConfig::defaults_for(agent.name());
        (m.to_string(), e.to_string())
    };
    // (The user's own Codex `model` wins: keep "" so Codex uses it.)
    if agent == Agent::Codex && m.is_empty() && codex::configured_model(codex_home).is_none() {
        return (codex_top_model(codex_home), e);
    }
    (m, e)
}

/// Codex's strongest current model, mirroring Claude's `opus` alias: the
/// best-priority listed catalog model of the "astra" family (Codex's most
/// capable line; its priority-1 entry is the fast everyday one). A slug
/// ending in `-astra` first; a variant (`-astra-mini`) only when there is
/// no plain one. If the family is renamed and nothing matches, "" (Codex's
/// own default), never a pinned slug that may be the fast model.
fn codex_top_model(home: &Path) -> String {
    let listed = codex::models(home);
    let segment = |m: &&String| m.split('-').any(|p| p == "astra");
    listed
        .iter()
        .find(|m| m.ends_with("-astra"))
        .or_else(|| listed.iter().find(segment))
        .cloned()
        .unwrap_or_default()
}

/// The setup form's model choices for `agent`: Codex's catalog with ""
/// (Codex's own default) kept as a choice.
fn models_in(cfg: &Config, agent: Agent, codex_home: &Path) -> Vec<String> {
    let mut m = match agent {
        Agent::Codex => codex::models(codex_home),
        _ => cfg.session.models_for(agent),
    };
    if agent == Agent::Codex && !m.iter().any(String::is_empty) {
        m.push(String::new());
    }
    m
}

/// Each Codex catalog model's efforts, for the form to switch the effort
/// row when the model changes (`efforts_in`). Empty for other agents.
fn efforts_by_model(agent: Agent, codex_home: &Path) -> Value {
    if agent != Agent::Codex {
        return json!({});
    }
    let mut out = serde_json::Map::new();
    for m in codex::models(codex_home) {
        out.insert(m.clone(), json!(efforts_in(agent, &m, codex_home)));
    }
    out.insert(String::new(), json!(efforts_in(agent, "", codex_home)));
    Value::Object(out)
}

/// The efforts the setup form offers for `agent` on `model`: Codex's from
/// its catalog for that model, else the fixed list.
fn efforts_in(agent: Agent, model: &str, codex_home: &Path) -> Vec<String> {
    let fixed = || {
        rlord_core::config::OverlordConfig::efforts_for(agent.name())
            .iter()
            .map(|e| e.to_string())
            .collect()
    };
    if agent != Agent::Codex || model.is_empty() {
        return fixed();
    }
    let e = codex::efforts(codex_home, model);
    if e.is_empty() {
        fixed()
    } else {
        e
    }
}

/// The overlord's effort on `agent` (see `model_effort_for`).
fn effort_for(cfg: &Config, agent: Agent) -> String {
    model_effort_for(cfg, agent).1
}

/// The effort the overlord was launched with, from the adapter flags in
/// its launch spec ("": the agent's default).
pub fn launched_effort(db: &Db, s: &Session) -> String {
    // What its pane was started with; the spec only before that's known.
    if let Some(argv) = db
        .kv_get(&methods::launched_args_key(&s.id))
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
    {
        let args: Vec<&str> = argv.iter().map(String::as_str).collect();
        return effort_in_args(&args);
    }
    let spec: Value = db
        .launch_spec(&s.id)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let args: Vec<&str> = spec["extra_args"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    effort_in_args(&args)
}

/// The effort `effort_args` put in `args`, if any.
fn effort_in_args(args: &[&str]) -> String {
    for w in args.windows(2) {
        match w {
            ["--effort", e] => return e.to_string(),
            ["-c", kv] => {
                if let Some(e) = kv.strip_prefix("model_reasoning_effort=") {
                    return e.trim_matches('"').to_string();
                }
            }
            _ => {}
        }
    }
    String::new()
}

/// A subagent definition (`tidy.md`, `import.md`: Claude's format) taken
/// apart: (name, description, instructions).
fn subagent_parts(text: &str) -> (String, String, String) {
    let (head, body) = text
        .strip_prefix("---\n")
        .and_then(|t| t.split_once("\n---\n"))
        .unwrap_or(("", text));
    let field = |k: &str| {
        head.lines()
            .find_map(|l| l.strip_prefix(k))
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    };
    (
        field("name:"),
        field("description:"),
        body.trim().to_string(),
    )
}

/// The rlord tools a subagent definition's `tools:` line lists
/// (`mcp__rlord__<tool>`), by rlord name.
fn subagent_tools(text: &str) -> Vec<&str> {
    text.strip_prefix("---\n")
        .and_then(|t| t.split_once("\n---\n"))
        .and_then(|(head, _)| head.lines().find_map(|l| l.strip_prefix("tools:")))
        .map(|l| {
            l.split(',')
                .filter_map(|t| t.trim().strip_prefix("mcp__rlord__"))
                .collect()
        })
        .unwrap_or_default()
}

/// Write the overlord's folder (instruction files, each agent's MCP config
/// and subagents); return the adapter flags `agent` must always be
/// launched with. Every agent's files are written, whichever runs it: they
/// don't read each other's.
/// `confirm_sends` (`[overlord] confirm_sends`): `send_to_session` asks the
/// user each time, in each agent's terms; otherwise it runs unasked like
/// rlord's other tools.
fn write_files(d: &Path, agent: Agent, effort: &str, confirm_sends: bool) -> Result<Vec<String>> {
    std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    let bin = methods::rlord_bin();
    // This daemon's socket, as it resolved it: `rlord mcp` is told, so a
    // server started with another environment still reaches this daemon.
    let socket = paths::socket_path().to_string_lossy().into_owned();
    let mcp_path = d.join("mcp.json");
    let mcp = json!({"mcpServers": {"rlord": {
        "type": "stdio",
        "command": bin,
        "args": rlord_core::agents::mcp_args(&socket),
    }}});
    std::fs::write(&mcp_path, serde_json::to_string_pretty(&mcp)?)?;
    // OpenCode: no flags, the folder's config (see `overlord_config`).
    // rlord's sub-agents get only the rlord tools their definition lists.
    let tools: Vec<(&str, Vec<&str>)> = SUBAGENTS
        .iter()
        .map(|(f, text)| (f.trim_end_matches(".md"), subagent_tools(text)))
        .collect();
    let subagents: Vec<(&str, &[&str])> = tools.iter().map(|(n, t)| (*n, t.as_slice())).collect();
    std::fs::write(
        d.join("opencode.json"),
        serde_json::to_string_pretty(&opencode::overlord_config(
            &bin,
            &socket,
            &subagents,
            // (The user's own global agents get the folder's rules too.)
            &opencode::user_agents(),
            confirm_sends,
        ))?,
    )?;

    let mut md = format!("{GENERATED_NOTE}{INSTRUCTIONS}");
    if let Ok(user) = std::fs::read_to_string(user_instructions_path()) {
        if !user.trim().is_empty() {
            md.push_str("\n## Standing instructions from the user\n\n");
            md.push_str(user.trim());
            md.push('\n');
        }
    }
    for name in CONTEXT_FILES {
        std::fs::write(d.join(name), &md)?;
    }
    // Subagents it delegates to, in each agent's own place and format, and
    // as plain instructions (`SUBAGENT_DIR`) for an overlord that can't
    // start one and does the pass itself.
    let dirs = [
        d.join(".claude").join("agents"),
        d.join(".codex").join("agents"),
        d.join(".opencode").join("agents"),
        d.join(SUBAGENT_DIR),
    ];
    for dir in &dirs {
        std::fs::create_dir_all(dir)?;
    }
    for (file, text) in SUBAGENTS {
        let (name, description, body) = subagent_parts(text);
        std::fs::write(dirs[0].join(file), text)?;
        std::fs::write(
            dirs[1].join(format!("{name}.toml")),
            codex::subagent_toml(&name, &description, &body),
        )?;
        std::fs::write(
            dirs[2].join(file),
            opencode::subagent_md(&description, &body),
        )?;
        std::fs::write(dirs[3].join(file), format!("{body}\n"))?;
    }

    // (No wildcard arm: an agent added to `Agent` doesn't build until it
    // says here how it runs the overlord.)
    let mut args = match agent {
        Agent::Claude => vec![
            "--mcp-config".into(),
            mcp_path.to_string_lossy().into_owned(),
            // The whole point is a cheap, prompt-free control surface. Read-only
            // file tools are pre-allowed for groundwork (reading a repo's README
            // or the files a request names); passing work to a session is
            // rlord's own `send_to_session`, as on every agent. Anything that
            // writes or runs commands still asks.
            "--allowedTools".into(),
            claude_allowed_tools(confirm_sends),
        ],
        // The same surface in Codex's terms: rlord's tools without a
        // prompt, reading free, writes ask. (Its folder as Codex sees it:
        // the resolved path.)
        Agent::Codex => {
            let dir = std::fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf());
            codex::overlord_args(&bin, &socket, &dir.to_string_lossy(), confirm_sends)
        }
        Agent::OpenCode => Vec::new(),
    };
    args.extend(effort_args(agent, effort));
    Ok(args)
}

/// Claude's `--allowedTools`: rlord's MCP server (`mcp__rlord`, every tool)
/// and the read-only file tools. With `confirm_sends`, rlord's tools are
/// listed one by one without `SEND_TOOLS`, which then ask.
fn claude_allowed_tools(confirm_sends: bool) -> String {
    let mut tools = vec!["mcp__rlord".to_string()];
    if confirm_sends {
        tools = crate::mcp::tools()
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str())
            .filter(|n| !rlord_core::agents::SEND_TOOLS.contains(n))
            .map(|n| format!("mcp__rlord__{n}"))
            .collect();
    }
    tools.extend(["Read", "Grep", "Glob"].map(String::from));
    tools.join(",")
}

/// Make sure the active overlord exists and is running; returns its
/// session. Creates the first one on first use (with `agent` / `model` /
/// `effort` / `remote_control` from params, else config), restarts it
/// (resuming the conversation) if stopped. An existing overlord's model is
/// its own — changed only via `set_model`.
pub fn ensure(db: &Db, cfg: &Config, params: &Value) -> Result<Value> {
    let cur = session(db)?;
    ensure_one(db, cfg, cur, params)
}

/// `ensure` for overlord `id`, active or not (the Remote Control keeper).
pub fn ensure_session(db: &Db, cfg: &Config, id: &str) -> Result<Value> {
    let s = db.resolve_ref(id)?;
    if !is_overlord_role(&s.role) {
        bail!("{} is not an overlord", s.name);
    }
    ensure_one(db, cfg, Some(s), &json!({}))
}

/// `ensure_session` without its tmux pass (keys, window name, bar): for a
/// caller that has just run `profile::sync_all`, which did that for every
/// overlord (`rlord reset`). Fresh folder and launch flags, and a restart
/// if it isn't running.
pub fn ensure_without_sync(db: &Db, cfg: &Config, id: &str) -> Result<Value> {
    let s = db.resolve_ref(id)?;
    if !is_overlord_role(&s.role) {
        bail!("{} is not an overlord", s.name);
    }
    ensure_running(db, cfg, Some(s), &json!({}))
}

/// `ensure` for one overlord: `cur`, or (None) a new one from `params`.
fn ensure_one(db: &Db, cfg: &Config, cur: Option<Session>, params: &Value) -> Result<Value> {
    let v = ensure_running(db, cfg, cur, params)?;
    // Its bar (`style_cmds`), the user's keys and the window name, on
    // every path that starts it: a tmux call to read and one to write.
    if let Some(s) = v["id"].as_str().and_then(|id| db.resolve_ref(id).ok()) {
        if let Err(e) = crate::profile::sync(db, cfg, &s, false) {
            tracing::debug!(error = %e, "syncing the overlord's tmux");
        }
    }
    Ok(v)
}

/// Make the overlord on `agent` the active one, starting it if it isn't
/// running and creating it the first time (that agent's default model and
/// effort). The one it replaces keeps running, untouched: switching back
/// finds its conversation where it was. Returns the now-active session
/// with `switched` (false: it already was).
pub fn switch(db: &Db, cfg: &Config, agent: &str) -> Result<Value> {
    let agent = Agent::named(agent)?;
    if let Some(why) = rlord_core::agents::install::missing(agent) {
        bail!("{why}");
    }
    let before = session(db)?;
    if before.is_none() {
        // Nothing to switch from: this is setting the overlord up.
        let mut v = ensure(db, cfg, &json!({"agent": agent.name()}))?;
        v["switched"] = json!(true);
        v["created"] = json!(true);
        return Ok(v);
    }
    let target = for_agent(db, agent)?;
    let created = target.is_none();
    let mut v = ensure_one(db, cfg, target, &json!({"agent": agent.name()}))?;
    let id = v["id"].as_str().context("no session id")?.to_string();
    let switched = before.as_ref().is_some_and(|b| b.id != id);
    if switched {
        activate(db, &id, before.map(|b| b.agent), created)?;
    }
    v["switched"] = json!(switched);
    v["created"] = json!(created);
    Ok(v)
}

/// Make overlord `id` the active one, starting nothing (`switch` starts
/// it; `recall::continue_elsewhere` restarts it onto a conversation).
pub fn activate(db: &Db, id: &str, from: Option<String>, created: bool) -> Result<()> {
    db.set_active_overlord(id)?;
    db.insert_event(
        id,
        rlord_core::types::now_ms(),
        "overlord_active",
        &json!({"from": from, "created": created}).to_string(),
    )?;
    tracing::info!(id, created, "switched the active overlord");
    Ok(())
}

/// Whether a session's pane is up: not stopped, and its tmux session
/// still there (a pane can die without a hook saying so). Runs tmux.
pub fn running(s: &Session) -> bool {
    s.status != Status::Stopped && s.tmux_session.as_deref().is_some_and(tmux::has_session)
}

/// The agents an overlord can run on, for the switchers (the overlay's
/// bar, the list's menu and row, `rlord overlord switch`): each with
/// whether it is installed, has an overlord, is the active one, and is up.
/// Starts nothing. Takes `roster_rows`, read under the DB guard and
/// passed in once it is dropped: this runs tmux and the install checks.
pub fn roster((all, active): (Vec<Session>, Option<String>)) -> Value {
    Agent::ALL
        .into_iter()
        .map(|a| {
            let o = all.iter().find(|s| s.agent == a.name());
            let running = o.is_some_and(running);
            json!({
                "agent": a.name(), "label": a.label(),
                "installed": rlord_core::agents::install::missing(a).is_none(),
                "exists": o.is_some(),
                "active": o.is_some_and(|s| Some(&s.id) == active.as_ref()),
                "running": running,
                "id": o.map(|s| s.id.clone()),
                "status": o.map(|s| s.status),
                "tmux_session": o.and_then(|s| s.tmux_session.clone()),
            })
        })
        .collect()
}

/// kv key: the reset time (ms) of the limit whose switch offer the user
/// turned down. One limit, one offer: a later limit (another reset time)
/// is offered again.
pub const LIMIT_OFFER_ANSWERED: &str = "overlord_limit_offer_answered";

/// What the list offers when the active overlord is out of usage (`limit`:
/// its row's `limits::annotate` value): the agents to switch it to, from
/// `roster`. Each is installed, isn't the active one, and has no overlord
/// stopped on a limit itself (`limited`: `limits::limited`'s ids). `offer`
/// says whether to ask now: not once the limit has reset, not with nowhere
/// to go, and not again for a limit the user said no to (`declined`: its
/// reset time). Plain data, no tmux: the caller has the roster already.
/// Only ever an offer: the user switches (`overlord.switch`).
pub fn limit_offer(
    roster: &Value,
    limit: &Value,
    limited: &std::collections::HashMap<String, i64>,
    declined: Option<i64>,
) -> Value {
    let switch_to: Vec<Value> = roster
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["installed"] == true && a["active"] != true)
        .filter(|a| a["id"].as_str().is_none_or(|id| !limited.contains_key(id)))
        .map(|a| json!({"agent": a["agent"], "label": a["label"], "exists": a["exists"]}))
        .collect();
    let resets_at = limit["resets_at"].as_i64();
    let offer = !limit.is_null()
        && limit["reset"] != true
        && !switch_to.is_empty()
        && resets_at.is_some_and(|t| Some(t) != declined);
    json!({"switch_to": switch_to, "offer": offer})
}

/// What `roster` needs from the DB: every overlord, and the active one's id.
pub fn roster_rows(db: &Db) -> Result<(Vec<Session>, Option<String>)> {
    Ok((all(db)?, session(db)?.map(|s| s.id)))
}

/// The overlord's color in the current theme (tmux spelling).
pub fn color(cfg: &Config) -> String {
    themes::resolve(&cfg.theme, themes::system_is_dark_cached())
        .overlord
        .tmux()
}

/// Each overlord's tmux bar: viewed full screen it should be unmistakable,
/// otherwise it looks like any session. Re-run when the theme changes
/// (`overlord.style`, after a light/dark flip: the appearance asked
/// fresh, never cached). Two tmux calls, however many overlords.
pub fn style(db: &Db, cfg: &Config) {
    let dark = themes::system_is_dark_fresh();
    let live = tmux::session_names_checked().unwrap_or_default();
    let names: Vec<String> = all(db)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| s.tmux_session)
        .filter(|t| live.contains(t))
        .collect();
    let cmds: Vec<Vec<String>> = names
        .iter()
        .flat_map(|n| style_cmds(cfg, n, dark))
        .collect();
    if let Err(e) = tmux::run_batch(&cmds) {
        tracing::debug!(error = %e, "styling the overlord's session");
    }
}

/// `style` for the overlord on tmux session `name`, as commands for
/// `tmux::run_batch` (`profile::sync` adds them to its own), in the
/// light or dark theme as `dark` says.
pub fn style_cmds(cfg: &Config, name: &str, dark: bool) -> Vec<Vec<String>> {
    let p = themes::resolve(&cfg.theme, dark);
    let back = if cfg.tmux.back.trim().is_empty() {
        "M-d"
    } else {
        &cfg.tmux.back
    };
    let label = format!(
        "#[bold] ◆ OVERLORD #[nobold]· {} list  ",
        rlord_core::tmux::key_label(back)
    );
    let bar = format!("bg={},fg={}", p.overlord.tmux(), p.on_accent.tmux());
    tmux::style_session_cmds(name, &bar, &label)
}

fn ensure_running(db: &Db, cfg: &Config, cur: Option<Session>, params: &Value) -> Result<Value> {
    let pick = |k: &str| {
        params
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    match cur {
        None => {
            let agent_name = pick("agent").unwrap_or_else(|| cfg.overlord.agent.clone());
            let agent = Agent::named(&agent_name)?;
            let (dflt_model, dflt_effort) = model_effort_for(cfg, agent);
            // ("" given on purpose: the agent's own default.)
            let model = match params.get("model").and_then(Value::as_str) {
                Some(m) => m.trim().to_string(),
                None => dflt_model,
            };
            let effort = match params.get("effort").and_then(Value::as_str) {
                Some(e) => e.trim().to_string(),
                None => dflt_effort,
            };
            if for_agent(db, agent)?.is_some() {
                bail!("there is already an overlord on {}", agent.label());
            }
            let first = all(db)?.is_empty();
            let d = dir_for(db, agent)?;
            let extra_args = write_files(&d, agent, &effort, cfg.overlord.confirm_sends)?;
            // Created now, with a model the user chose (or the default): never
            // "offer the default" back to it.
            if first || cfg.overlord.agent.trim() == agent.name() {
                db.kv_set(DEFAULT_DECLINED, cfg.overlord.model.trim())?;
            }
            let remote =
                params["remote_control"].as_bool().unwrap_or(false) && agent.has_remote_control();
            let v = methods::session_new(
                db,
                cfg,
                &json!({
                    "agent": agent.name(),
                    "project": d.to_string_lossy(),
                    "workspace": false,
                    "name": ROLE,
                    "model": model,
                    "role": ROLE,
                    "tmux_name": free_tmux_name(db, agent.name()),
                    "extra_args": extra_args,
                    "remote_control": remote,
                }),
            )?;
            // Its first conversation starts now.
            if let Some(id) = v["id"].as_str() {
                set_fresh_at(db, id, rlord_core::types::now_ms())?;
                if first {
                    db.set_active_overlord(id)?;
                }
            }
            Ok(v)
        }
        Some(s) => {
            // Fresh instructions and adapter flags (the rlord binary path
            // moved, the effort changed).
            refresh_launch(db, cfg, &s)?;
            if s.archived_at.is_some() {
                db.set_archived(&s.id, None)?;
            }
            let alive = s
                .tmux_session
                .as_deref()
                .map(tmux::has_session)
                .unwrap_or(false);
            if alive && s.status != Status::Stopped {
                return Ok(serde_json::to_value(db.resolve_ref(&s.id)?)?);
            }
            // An agent that assigns the conversation id itself (Codex)
            // stopped before rlord learned it: look in its index once more
            // (the thread started since the last start, as `discover`
            // would have), and resume what it finds. Only when there is
            // nothing to resume, start anew.
            let unbound = s.agent_session.is_none()
                && !Agent::named(&s.agent)?.mints_id()
                && !crate::discover::bind_now(db, &s)?;
            if unbound {
                let v = methods::session_fresh(db, &json!({"ref": s.id, "reason": "unbound"}))?;
                set_fresh_at(db, &s.id, rlord_core::types::now_ms())?;
                return Ok(v);
            }
            methods::session_restart(db, &json!({"ref": s.id}))
        }
    }
}

/// Before a plain restart of session `id` (the list, the CLI, MCP, a
/// Remote Control toggle): if it is a live overlord, rewrite its folder
/// and launch flags (`refresh_launch`), as `ensure` does, so it starts
/// with the current MCP server, instructions and effort. Best effort: a
/// folder that can't be written is logged and never stops the restart.
/// Other sessions: nothing.
pub fn refresh_if_overlord(db: &Db, cfg: &Config, id: &str) {
    let Ok(s) = db.resolve_ref(id) else { return };
    if !is_overlord_role(&s.role) || s.archived_at.is_some() {
        return;
    }
    if let Err(e) = refresh_launch(db, cfg, &s) {
        tracing::warn!(error = %e, id = %s.id, "refreshing the overlord's folder before a restart");
    }
}

/// Rewrite the overlord's folder and put the current adapter flags in its
/// launch spec: its next start (a restart, a fresh conversation) has them.
fn refresh_launch(db: &Db, cfg: &Config, s: &Session) -> Result<()> {
    let agent = Agent::named(&s.agent)?;
    let extra_args = write_files(
        Path::new(&s.project_path),
        agent,
        &effort_for(cfg, agent),
        cfg.overlord.confirm_sends,
    )?;
    let mut spec: Value = serde_json::from_str(&db.launch_spec(&s.id)?).unwrap_or(json!({}));
    spec["extra_args"] = json!(extra_args);
    db.set_launch_spec(&s.id, &spec.to_string())
}

/// Keep the overlord's context from growing without end: once a minute,
/// if it has sat idle past `[overlord] fresh_after_mins` since its last
/// exchange, and nobody is looking at it, restart it on a fresh
/// conversation. Its instructions tell it to keep nothing durable only in
/// its conversation, and to `recall` what it needs from earlier ones.
pub fn start_fresh_keeper(d: &std::sync::Arc<crate::Daemon>) {
    let d = std::sync::Arc::clone(d);
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        // (Read each time: a config reload changes it.)
        let mins = d.config().overlord.fresh_after_mins;
        if mins == 0 {
            continue;
        }
        if let Err(e) = fresh_if_idle(&d, mins) {
            tracing::debug!(error = %e, "overlord fresh start");
        }
    });
}

/// Every overlord is looked at, active or not: each has its own
/// conversation to keep small.
fn fresh_if_idle(d: &crate::Daemon, mins: u64) -> Result<()> {
    let (overlords, active) = {
        let db = d.db();
        (all(&db)?, session(&db)?.map(|s| s.id))
    };
    for s in overlords {
        let is_active = Some(&s.id) == active.as_ref();
        if let Err(e) = fresh_one_if_idle(d, s, is_active, mins) {
            tracing::debug!(error = %e, "overlord fresh start");
        }
    }
    Ok(())
}

fn fresh_one_if_idle(d: &crate::Daemon, s: Session, active: bool, mins: u64) -> Result<()> {
    // Only between turns: idle, or "waiting for input" (Claude flips an idle
    // session to that about a minute after its turn). Whether it actually
    // asked the user something is checked below.
    let between_turns = matches!(s.status, Status::Idle | Status::WaitingInput);
    if !between_turns || !s.tmux_session.as_deref().is_some_and(tmux::has_session) {
        return Ok(());
    }
    let now = rlord_core::types::now_ms();
    let last = [
        s.last_prompt_at(),
        s.last_agent_msg_at,
        s.last_state_change_at,
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(now);
    if now - last < (mins as i64) * 60_000 {
        return Ok(());
    }
    // Nothing new since the last fresh start: nothing to clear.
    let fresh_at = fresh_at(&d.db(), &s.id)?;
    // (Any prompt. `overlord ask` counts as the user's; a message rlord
    // typed in is a prompt to clear all the same.)
    if s.last_prompt_at().is_none_or(|u| u <= fresh_at) {
        return Ok(());
    }
    // Its turn must really be over: the transcript ends in a final reply
    // (not a pending tool call, e.g. a permission prompt mid-turn)...
    let ended = d
        .db()
        .transcript_source(&s.id)?
        .and_then(|p| rlord_core::agents::transcript::transcript_stats(std::path::Path::new(&p)))
        .is_some_and(|st| st.ended);
    if !ended {
        return Ok(());
    }
    // ...and that reply didn't ask the user something: then it's waiting
    // on them, whatever the status says.
    if waiting_on_user(d, &s)? {
        return Ok(());
    }
    // Someone is looking at it: its overlay is open (the active one's), or
    // a terminal (or a browser's view) shows it.
    let overlay_open = active && d.overlay.lock().expect("ui mutex").is_some();
    let attached = s.tmux_session.as_deref().is_some_and(|t| {
        tmux::list_clients().iter().any(|c| c.session == t) || !tmux::view_clients(t).is_empty()
    });
    if overlay_open || attached {
        return Ok(());
    }
    // (Where the agent's command is: asked before any lock is taken.)
    rlord_core::agents::install::warm();
    {
        // Nothing may be pasted into the pane while it's being replaced.
        let _send = d.overlord_send.lock().expect("overlord send lock");
        let _session = d.sessions.lock(&s.id);
        let db = d.db();
        // Re-check under the lock: a request may have just landed.
        let cur = db.resolve_ref(&s.id).context("overlord vanished")?;
        if !matches!(cur.status, Status::Idle | Status::WaitingInput)
            || cur.last_prompt_at() != s.last_prompt_at()
        {
            return Ok(());
        }
        // Current instructions and flags (effort may have changed).
        refresh_launch(&db, &d.config(), &s)?;
        crate::methods::session_fresh(
            &db,
            &json!({"ref": s.id, "reason": "idle", "idle_mins": mins}),
        )?;
        set_fresh_at(&db, &s.id, now)?;
    }
    tracing::info!(agent = %s.agent, "overlord idle: restarted on a fresh conversation");
    d.changed();
    Ok(())
}

/// Whether the overlord's last turn waits on the user: its reply ends in a
/// question (a form request it asks about included).
fn waiting_on_user(d: &crate::Daemon, s: &rlord_core::types::Session) -> Result<bool> {
    let Some(src) = d.db().transcript_source(&s.id)? else {
        return Ok(false);
    };
    let ex = rlord_core::agents::transcript::transcript_excerpts(std::path::Path::new(&src));
    Ok(ex
        .last_reply
        .is_some_and(|r| r.trim_end_matches(['…', ' ', '*', '`']).ends_with('?')))
}

/// Everything the startup check and the setup dialog need: does the
/// overlord exist, what model is it set to, what did it actually run, and
/// is that the latest; before it exists, which agents can run it and what
/// each would default to.
pub fn status(db: &Db, cfg: &Config) -> Result<Value> {
    let catalog = |agent: &str| -> Value {
        models::latest_table(agent)
            .iter()
            .map(|(fam, id)| json!({"family": fam, "latest": id}))
            .collect()
    };
    let mut out = json!({
        "default_agent": cfg.overlord.agent,
        "default_model": cfg.overlord.model,
        "default_effort": cfg.overlord.effort,
    });
    // (`overlords`, which agents have one and which is active, is added
    // by the caller once the DB guard is gone: `roster`.)
    let Some(s) = session(db)? else {
        out["exists"] = json!(false);
        // The agents it can run on (installed ones), each with what the
        // dialog offers: its default model and effort, and the choices.
        let home = codex::home();
        let agents: Vec<Value> = Agent::ALL
            .into_iter()
            .filter(|a| rlord_core::agents::install::missing(*a).is_none())
            .map(|a| {
                let (model, effort) = model_effort_in(cfg, a, &home);
                json!({
                    "name": a.name(), "label": a.label(),
                    "model": model, "effort": effort,
                    "models": models_in(cfg, a, &home),
                    "efforts": efforts_in(a, &model, &home),
                    "efforts_by_model": efforts_by_model(a, &home),
                    "remote_control": a.has_remote_control(),
                    "catalog": catalog(a.name()),
                })
            })
            .collect();
        out["agents"] = json!(agents);
        out["catalog"] = catalog(&cfg.overlord.agent);
        return Ok(out);
    };
    let observed = db
        .transcript_source(&s.id)?
        .and_then(|p| transcript::observed_model(std::path::Path::new(&p)));
    let fresh = models::check(&s.agent, s.model.as_deref(), observed.as_deref());
    let running = running(&s);
    out["exists"] = json!(true);
    out["id"] = json!(s.id);
    out["status"] = json!(s.status);
    out["running"] = json!(running);
    out["agent"] = json!(s.agent);
    out["model"] = json!(s.model);
    out["observed_model"] = json!(observed);
    out["freshness"] = json!(fresh);
    out["catalog"] = catalog(&s.agent);
    // An overlord on another model than the configured default (set up
    // under older defaults, or by hand): offer the default once.
    let (cur, dflt) = (
        s.model.clone().unwrap_or_default(),
        cfg.overlord.model.trim().to_string(),
    );
    let fam = |m: &str| models::parse(m).map(|(f, _)| f);
    let declined = db.kv_get(DEFAULT_DECLINED)?;
    if !dflt.is_empty()
        && s.agent == cfg.overlord.agent.trim()
        && fam(&cur) != fam(&dflt)
        && declined.as_deref() != Some(dflt.as_str())
    {
        out["suggest_default"] = json!(dflt);
    }
    Ok(out)
}

/// Change the overlord's model and restart it onto that model (the
/// conversation resumes).
pub fn set_model(db: &Db, cfg: &Config, params: &Value) -> Result<Value> {
    let model = methods::p_str(params, "model")?.trim().to_string();
    let Some(s) = session(db)? else {
        return ensure(db, cfg, &json!({"model": model}));
    };
    let mut spec: Value = serde_json::from_str(&db.launch_spec(&s.id)?).unwrap_or(json!({}));
    spec["model"] = if model.is_empty() {
        Value::Null
    } else {
        json!(model)
    };
    db.set_launch_spec(&s.id, &spec.to_string())?;
    db.insert_event(
        &s.id,
        rlord_core::types::now_ms(),
        "model_changed",
        &json!({"from": s.model, "to": model}).to_string(),
    )?;
    // Current flags too (an effort change applies with the switch).
    refresh_launch(db, cfg, &s)?;
    methods::session_restart(db, &json!({"ref": s.id}))?;
    ensure(db, cfg, &json!({}))
}

/// What `migrate_rows` retired, for the caller to clean up in tmux.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Migrated {
    /// The old front desk's tmux session: to be killed, so its fixed name
    /// is free for the overlord.
    pub front_tmux: Option<String>,
}

/// The name the retired front desk is archived under.
const RETIRED_FRONT: &str = "overlord-front-desk";

/// Turn a two-session overlord (front desk + mastermind) into the one
/// overlord, in the DB. The mastermind's session becomes the overlord: same
/// row, so its conversation, folder, model, Remote Control and history stay;
/// only its role and name change (its tmux session is renamed by
/// `sync_tmux_names`). The old front desk is stopped and archived as an
/// ordinary session. None: there was no mastermind, nothing to do (an
/// overlord that never had one simply stays the overlord). Idempotent.
/// Its writes belong in one transaction (`migrate`).
pub fn migrate_rows(db: &Db) -> Result<Option<Migrated>> {
    // (Renamed whether or not a mastermind ever started.)
    for (old, new) in [
        ("mastermind_fresh_at", FRESH_AT),
        ("default_declined:mastermind", DEFAULT_DECLINED),
    ] {
        if let Some(v) = db.kv_get(old)? {
            // Only the mastermind's row carries these over (below).
            if db.role_session(OLD_MASTERMIND)?.is_some() {
                db.kv_set(new, &v)?;
            }
            db.kv_delete(old)?;
        }
    }
    // The setup dialog's pick for a mastermind not started yet.
    db.kv_delete("mastermind_model")?;
    // Remote Control lived on the mastermind, remembered here for one not
    // started yet: now it is the overlord's own wish, like any session's.
    // (The kv goes once the wish is folded in; the caller commits both
    // together.)
    let remote = db.kv_get("mastermind_remote")?.as_deref() == Some("1");
    let Some(mind) = db.role_session(OLD_MASTERMIND)? else {
        if let Some(front) = db.role_session(ROLE)?.filter(|_| remote) {
            crate::remote::want(db, &front)?;
        }
        db.kv_delete("mastermind_remote")?;
        return Ok(None);
    };
    let now = rlord_core::types::now_ms();
    let mut out = Migrated::default();
    if let Some(front) = db.role_session(ROLE)? {
        out.front_tmux = front.tmux_session.clone();
        db.retire_role(&front.id, RETIRED_FRONT, now)?;
        db.insert_event(
            &front.id,
            now,
            "archived",
            &json!({"why": "the overlord is one session now: the mastermind's conversation is the overlord's"})
                .to_string(),
        )?;
    }
    db.set_role(&mind.id, ROLE, ROLE)?;
    // Shown in the Claude app under the overlord's name from its next start.
    let mut spec: Value = serde_json::from_str(&db.launch_spec(&mind.id)?).unwrap_or(json!({}));
    if spec["remote_control"]
        .as_str()
        .is_some_and(|n| !n.is_empty())
    {
        spec["remote_control"] = json!(crate::remote::remote_name(ROLE, ROLE));
        db.set_launch_spec(&mind.id, &spec.to_string())?;
    } else if remote {
        crate::remote::want(db, &db.resolve_ref(&mind.id)?)?;
    }
    db.kv_delete("mastermind_remote")?;
    db.insert_event(
        &mind.id,
        now,
        "became_overlord",
        &json!({"from": OLD_MASTERMIND}).to_string(),
    )?;
    tracing::info!(session = %mind.id, "the mastermind is now the overlord (one session)");
    Ok(Some(out))
}

/// Make the overlord one session at daemon start: `migrate_rows`, the
/// config's old `mastermind_*` keys folded in, and the overlord's tmux name
/// freed for it (the mastermind's session is renamed onto it by
/// `sync_tmux_names`, which runs next).
pub fn migrate(db: &Db) -> Result<()> {
    migrate_with(db, &tmux::has_session, &tmux::kill_session)?;
    match rlord_core::config::fold_mastermind_keys_in(&paths::config_path()) {
        Ok(moved) if !moved.is_empty() => {
            tracing::info!(keys = ?moved, "config: the mastermind's settings are the overlord's now")
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "moving mastermind_* keys in config.toml"),
    }
    Ok(())
}

/// `migrate`'s DB and tmux part, with tmux passed in (tests).
fn migrate_with(
    db: &Db,
    live: &dyn Fn(&str) -> bool,
    kill: &dyn Fn(&str) -> Result<()>,
) -> Result<()> {
    // The row changes commit only once the old front desk's tmux session is
    // gone: a failed kill (or a crash before it) must not leave a retired,
    // archived row holding a live session under the overlord's name.
    db.atomically(|| {
        if let Some(t) = migrate_rows(db)?.and_then(|m| m.front_tmux) {
            if live(&t) {
                kill(&t).with_context(|| format!("stopping the old front desk ({t})"))?;
            }
        }
        Ok(())
    })?;
    // A session under the overlord's name that no row claims (the front desk
    // of an earlier, interrupted migration): stop it, so the overlord's
    // session can be renamed onto the name.
    if let Some(o) = session(db)? {
        if o.tmux_session.as_deref() != Some(TMUX_NAME)
            && !db.tmux_name_taken(TMUX_NAME)?
            && live(TMUX_NAME)
        {
            tracing::info!("stopping an unclaimed {TMUX_NAME} tmux session");
            kill(TMUX_NAME)?;
        }
    }
    Ok(())
}

/// Every agent's project-instructions file name. The overlord gets the same
/// text under each, so whichever agent runs it reads them, alongside the
/// user's own global file (`~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md`, …).
const CONTEXT_FILES: &[&str] = &["CLAUDE.md", "AGENTS.md", "GEMINI.md"];

/// Header on the generated files so nobody edits a file that gets rewritten.
const GENERATED_NOTE: &str = "<!-- Generated by rlord on every overlord start; edits here are lost.\n     Add your own standing instructions to ~/.config/robot-overlord/overlord.md\n     (appended below). -->\n\n";

#[cfg(test)]
mod tests {
    use super::*;

    /// A Codex overlord set up with no model gets the catalog's astra model,
    /// else Codex's own default
    /// (a fixture, never `~/.codex`) and that model's efforts; without a
    /// catalog, Codex's own default and the fixed efforts. Claude and a
    /// configured Codex model are left alone.
    #[test]
    fn codex_overlord_defaults_to_the_catalogs_top_model() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("models_cache.json"),
            r#"{"models": [
              {"slug": "gpt-old", "priority": 5, "visibility": "list",
               "supported_reasoning_levels": [{"effort": "low"}]},
              {"slug": "gpt-hidden", "priority": 0, "visibility": "hide"},
              {"slug": "gpt-new", "priority": 1, "visibility": "list",
               "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"},
                 {"effort": "high"}, {"effort": "xhigh"}]}]}"#,
        )
        .unwrap();
        let cfg = Config::default();
        let (m, e) = model_effort_in(&cfg, Agent::Codex, tmp.path());
        // No astra here: Codex's own default, not the priority-1 slug.
        assert_eq!((m.as_str(), e.as_str()), ("", "medium"));
        assert_eq!(
            efforts_in(Agent::Codex, "gpt-new", tmp.path()),
            ["low", "medium", "high", "xhigh"]
        );
        let (m, _) = model_effort_in(&cfg, Agent::Claude, tmp.path());
        assert_eq!(m, "opus");
        let mut set = Config::default();
        set.overlord.agent = "codex".into();
        set.overlord.model = "gpt-old".into();
        assert_eq!(model_effort_in(&set, Agent::Codex, tmp.path()).0, "gpt-old");
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(model_effort_in(&cfg, Agent::Codex, empty.path()).0, "");
        // The astra family wins over priority 1; its newest sorts first.
        let astra = tempfile::tempdir().unwrap();
        std::fs::write(
            astra.path().join("models_cache.json"),
            r#"{"models": [
              {"slug": "gpt-6.2-sol", "priority": 1, "visibility": "list"},
              {"slug": "gpt-6.3-astra-mini", "priority": 2, "visibility": "list"},
              {"slug": "gpt-6.2-astrality", "priority": 2, "visibility": "list"},
              {"slug": "gpt-6.1-astra", "priority": 4, "visibility": "list"},
              {"slug": "gpt-6.2-astra", "priority": 3, "visibility": "list"}]}"#,
        )
        .unwrap();
        assert_eq!(
            model_effort_in(&cfg, Agent::Codex, astra.path()).0,
            "gpt-6.2-astra"
        );
        // Every model's efforts, and "" kept as a model choice.
        let by = efforts_by_model(Agent::Codex, tmp.path());
        assert_eq!(by["gpt-new"], json!(["low", "medium", "high", "xhigh"]));
        assert_eq!(by[""], json!(["low", "medium", "high"]));
        assert_eq!(
            models_in(&cfg, Agent::Codex, tmp.path()),
            ["gpt-new", "gpt-old", ""]
        );
        // The user's own Codex model wins: "" so Codex uses it.
        std::fs::write(astra.path().join("config.toml"), "model = \"gpt-mine\"\n").unwrap();
        assert_eq!(model_effort_in(&cfg, Agent::Codex, astra.path()).0, "");
        // Only a variant: that, over the fast model.
        let mini = tempfile::tempdir().unwrap();
        std::fs::write(
            mini.path().join("models_cache.json"),
            r#"{"models": [
              {"slug": "gpt-6.2-sol", "priority": 1, "visibility": "list"},
              {"slug": "gpt-6.3-astra-mini", "priority": 2, "visibility": "list"}]}"#,
        )
        .unwrap();
        assert_eq!(
            model_effort_in(&cfg, Agent::Codex, mini.path()).0,
            "gpt-6.3-astra-mini"
        );
        assert_eq!(
            efforts_in(Agent::Codex, "gpt-new", empty.path()),
            ["low", "medium", "high"]
        );
    }

    /// Out of usage: the other installed agents are offered, never one
    /// whose overlord is limited too, and a declined or reset limit asks
    /// nothing.
    #[test]
    fn a_limited_overlord_offers_the_other_agents() {
        let roster = json!([
            {"agent": "claude", "label": "Claude Code", "installed": true, "active": true, "exists": true, "id": "a"},
            {"agent": "codex", "label": "Codex", "installed": true, "active": false, "exists": true, "id": "b"},
            {"agent": "opencode", "label": "OpenCode", "installed": true, "active": false, "exists": false, "id": null},
        ]);
        let limit = json!({"resets_at": 1000, "reset": false});
        let none = std::collections::HashMap::new();
        let o = limit_offer(&roster, &limit, &none, None);
        assert_eq!(o["offer"], true);
        let agents: Vec<_> = o["switch_to"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["agent"].as_str().unwrap())
            .collect();
        assert_eq!(agents, ["codex", "opencode"]);

        // Codex's overlord is out of usage too: only OpenCode.
        let limited = std::collections::HashMap::from([("b".to_string(), 2000)]);
        let o = limit_offer(&roster, &limit, &limited, None);
        assert_eq!(o["switch_to"].as_array().unwrap().len(), 1);
        assert_eq!(o["switch_to"][0]["agent"], "opencode");

        // Said no to this limit: listed, not asked. A later limit asks again.
        assert_eq!(
            limit_offer(&roster, &limit, &none, Some(1000))["offer"],
            false
        );
        assert_eq!(
            limit_offer(&roster, &limit, &none, Some(500))["offer"],
            true
        );
        // Reset already, or not limited: nothing to ask.
        let reset = json!({"resets_at": 1000, "reset": true});
        assert_eq!(limit_offer(&roster, &reset, &none, None)["offer"], false);
        assert_eq!(
            limit_offer(&roster, &Value::Null, &none, None)["offer"],
            false
        );
        // Nothing else installed: nowhere to go.
        let alone = json!([roster[0].clone(),
            {"agent": "codex", "label": "Codex", "installed": false, "active": false, "exists": false, "id": null}]);
        let o = limit_offer(&alone, &limit, &none, None);
        assert_eq!(o["offer"], false);
        assert!(o["switch_to"].as_array().unwrap().is_empty());
    }

    /// Every MCP tool must be explained in the overlord's instructions or its
    /// subagents' (see the repo's CLAUDE.md): a tool it isn't told about goes
    /// unused.
    #[test]
    fn instructions_mention_every_tool() {
        let tools = crate::mcp::tools();
        let missing: Vec<&str> = tools
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .filter(|n| {
                let q = format!("`{n}`");
                !INSTRUCTIONS.contains(&q) && !SUBAGENTS.iter().any(|(_, t)| t.contains(&q))
            })
            .collect();
        assert!(
            missing.is_empty(),
            "add to crates/daemon/src/overlord.md: {missing:?}"
        );
    }

    /// Repo questions go through `repo_latest` (the routing table and its
    /// own section); the metadata subagents never read a repo.
    #[test]
    fn repo_reading_goes_through_repo_latest() {
        let table = INSTRUCTIONS
            .split("## How to route a request")
            .nth(1)
            .and_then(|s| s.split("\n## ").next())
            .unwrap();
        assert!(table.contains("| A question about a repo's code | `repo_latest`"));
        assert!(INSTRUCTIONS.contains("\n## Reading a repo\n"));
        for (name, text) in SUBAGENTS {
            assert!(!text.contains("repo_latest"), "{name} lists repo_latest");
        }
    }

    /// Both form requests' headers are explained, with the rule their
    /// hints line points at: ask before overriding a picked hint.
    #[test]
    fn form_requests_are_explained() {
        let section = INSTRUCTIONS
            .split("## Requests from a form")
            .nth(1)
            .and_then(|s| s.split("\n## ").next())
            .expect("a section for form requests");
        for header in ["[rlord new-session request]", "[rlord setup request]"] {
            assert!(section.contains(header), "{header}");
        }
        assert!(section.contains("Never silently override what the user picked"));
        assert!(crate::ask::HINTS_LINE.contains("ask before overriding one the user picked"));
        assert!(INSTRUCTIONS.contains("`create` or `allow_home` only after their yes"));
    }

    /// The instructions name no tool that doesn't exist (a removed tool
    /// left behind makes the overlord call it), and nothing of the old
    /// two-session overlord.
    #[test]
    fn instructions_name_only_tools_that_exist() {
        let names: Vec<String> = crate::mcp::tools()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        for gone in [
            "hand_off",
            "mastermind",
            "front desk",
            "Alt-M",
            "Option-M",
            // Claude's peer tools: `send_to_session` on every agent instead.
            "ListAgents",
            "SendMessage",
            // Forms hand off to the overlord; none is reopened.
            "confirm_setup",
            "confirm_new_session",
            "propose_session",
            "confirmed: yes",
        ] {
            assert!(
                !INSTRUCTIONS.contains(gone),
                "overlord.md still mentions {gone}"
            );
        }
        // Every `snake_case` word in backticks under "What the tools do" is
        // a tool.
        let section = INSTRUCTIONS
            .split("## What the tools do")
            .nth(1)
            .and_then(|s| s.split("\n## ").next())
            .expect("a tools section");
        for line in section.lines().filter(|l| l.starts_with("- `")) {
            let head = line.split('—').next().unwrap_or(line);
            for name in head.split('`').skip(1).step_by(2) {
                assert!(
                    names.iter().any(|n| n == name),
                    "overlord.md lists a tool that doesn't exist: {name}"
                );
            }
        }
    }

    /// The user's words and the overlord's notes go to a session apart
    /// (`prompt`, `context`): no longer one prompt with a heading between
    /// them, and the "you are the session" line is rlord's (`context.rs`).
    #[test]
    fn instructions_keep_the_users_words_apart() {
        assert!(!INSTRUCTIONS.contains("## Context from the overlord"));
        assert!(!INSTRUCTIONS.contains("always ends with"));
        for field in ["`prompt`", "`context`", "`related`", "`add_context`"] {
            assert!(INSTRUCTIONS.contains(field), "overlord.md: {field}");
        }
    }

    /// A fork is routed (a row in the table) and its tool described.
    #[test]
    fn instructions_route_forks() {
        let table = INSTRUCTIONS
            .split("## How to route a request")
            .nth(1)
            .and_then(|t| t.split("\n## ").next())
            .unwrap();
        assert!(
            table
                .lines()
                .any(|l| l.starts_with('|') && l.contains("`fork_session`")),
            "no routing row for forks"
        );
        assert!(INSTRUCTIONS.contains("- `fork_session` —"));
        assert!(INSTRUCTIONS.contains("`forked_from`"));
    }

    /// Subagents may only use rlord tools that exist.
    #[test]
    fn subagent_tools_exist() {
        let names: Vec<String> = crate::mcp::tools()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str().map(|n| format!("mcp__rlord__{n}")))
            .collect();
        for (file, text) in SUBAGENTS {
            let line = text
                .lines()
                .find_map(|l| l.strip_prefix("tools:"))
                .unwrap_or_else(|| panic!("no tools line in {file}"));
            for t in line.split(',').map(str::trim) {
                assert!(names.iter().any(|n| n == t), "unknown tool in {file}: {t}");
            }
        }
    }

    /// `[overlord] confirm_sends`: Claude lists rlord's tools one by one,
    /// without `send_to_session` (which then asks); Codex and OpenCode ask
    /// for that one tool (their own tests).
    #[test]
    fn sends_can_be_confirmed() {
        assert_eq!(claude_allowed_tools(false), "mcp__rlord,Read,Grep,Glob");
        let on = claude_allowed_tools(true);
        let tools: Vec<&str> = on.split(',').collect();
        assert!(!tools.contains(&"mcp__rlord") && !on.contains("send_to_session"));
        assert!(!on.contains("resume_after_limit"));
        assert!(!on.contains("set_auto_resume"));
        assert!(tools.contains(&"mcp__rlord__list_sessions") && tools.contains(&"Read"));
        assert_eq!(
            tools.len(),
            crate::mcp::tools().as_array().unwrap().len() - rlord_core::agents::SEND_TOOLS.len()
                + 3
        );
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("overlord");
        let codex = write_files(&d, Agent::Codex, "", true).unwrap();
        assert!(codex
            .iter()
            .any(|a| a == "mcp_servers.rlord.tools.send_to_session.approval_mode=\"prompt\""));
        write_files(&d, Agent::OpenCode, "", true).unwrap();
        let cfg: Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("opencode.json")).unwrap())
                .unwrap();
        let rules = cfg["permissions"].as_array().unwrap();
        assert_eq!(rules.last().unwrap()["action"], "rlord_set_auto_resume");
    }

    /// Each agent gets rlord's MCP server with its tools pre-allowed, in
    /// its own terms, and its subagents in its own place.
    #[test]
    fn the_folder_is_written_for_every_agent() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("overlord");
        let claude = write_files(&d, Agent::Claude, "low", false).unwrap();
        assert_eq!(claude[0], "--mcp-config");
        assert!(claude.contains(&"--allowedTools".to_string()));
        assert_eq!(
            effort_in_args(&claude.iter().map(String::as_str).collect::<Vec<_>>()),
            "low"
        );

        let codex = write_files(&d, Agent::Codex, "low", false).unwrap();
        let has = |needle: &str| codex.iter().any(|a| a.contains(needle));
        assert!(has("mcp_servers.rlord.command="));
        assert!(has(
            "mcp_servers.rlord.default_tools_approval_mode=\"approve\""
        ));
        assert!(has("sandbox_mode=\"read-only\""));
        assert!(has("approval_policy=\"on-request\""));
        assert!(has(&format!(
            "mcp_servers.rlord.args=[\"mcp\",\"--overlord\",\"--socket\",\"{}\"]",
            paths::socket_path().display()
        )));
        assert!(has("model_reasoning_effort=\"low\""));
        // Never the flags that skip approvals or hook trust.
        assert!(!has("dangerously") && !has("never") && !has("--mcp-config"));
        // Its folder, as Codex sees it (resolved), is trusted for the run.
        let real = std::fs::canonicalize(&d).unwrap();
        assert!(has(&format!("projects={{\"{}\"=", real.display())));

        // OpenCode: no flags at all; the folder's config.
        assert!(write_files(&d, Agent::OpenCode, "", false)
            .unwrap()
            .is_empty());
        let cfg: Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("opencode.json")).unwrap())
                .unwrap();
        assert_eq!(cfg["mcp"]["servers"]["rlord"]["command"][1], "mcp");
        assert_eq!(cfg["mcp"]["servers"]["rlord"]["command"][2], "--overlord");
        assert_eq!(cfg["mcp"]["servers"]["rlord"]["command"][3], "--socket");
        // rlord-tidy's OpenCode rules allow its own tools only.
        let tidy = cfg["agents"]["rlord-tidy"]["permissions"]
            .as_array()
            .unwrap();
        assert_eq!(tidy[0]["effect"], "ask");
        assert!(tidy.iter().any(|r| r["action"] == "rlord_triage"));
        assert!(!tidy.iter().any(|r| r["action"] == "rlord_*"
            || r["action"] == "rlord_send_to_session"
            || r["action"] == "read"));
        let mcp: Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["rlord"]["args"][1], "--overlord");
        assert_eq!(mcp["mcpServers"]["rlord"]["args"][2], "--socket");

        for f in [
            "CLAUDE.md",
            "AGENTS.md",
            "GEMINI.md",
            "mcp.json",
            ".claude/agents/rlord-tidy.md",
            ".codex/agents/rlord-tidy.toml",
            ".codex/agents/rlord-import.toml",
            ".opencode/agents/rlord-tidy.md",
            "subagents/rlord-tidy.md",
            "subagents/rlord-import.md",
        ] {
            assert!(d.join(f).is_file(), "{f}");
        }
        // The plain copy is instructions only; the instructions point at it.
        let plain = std::fs::read_to_string(d.join("subagents/rlord-tidy.md")).unwrap();
        assert!(!plain.starts_with("---") && plain.contains("triage"));
        assert!(INSTRUCTIONS.contains("`subagents/rlord-tidy.md`"));
        assert!(INSTRUCTIONS.contains("`subagents/rlord-import.md`"));
        let toml = std::fs::read_to_string(d.join(".codex/agents/rlord-tidy.toml")).unwrap();
        assert!(toml.starts_with("name = \"rlord-tidy\"\n"));
    }

    #[test]
    fn a_subagent_file_comes_apart() {
        let (name, description, body) = subagent_parts(SUBAGENTS[0].1);
        assert_eq!(name, "rlord-tidy");
        assert!(description.starts_with("Tidy rlord's session list"));
        assert!(body.starts_with("You keep the user's rlord session list tidy"));
        assert!(!body.contains("omitClaudeMd"));
    }

    #[test]
    fn effort_flags_per_agent() {
        assert_eq!(effort_args(Agent::Claude, "low"), ["--effort", "low"]);
        // And read back from a launch spec's flags.
        for (agent, e) in [(Agent::Claude, "high"), (Agent::Codex, "low")] {
            let args = effort_args(agent, e);
            let mut all = vec!["--mcp-config", "/x/mcp.json"];
            all.extend(args.iter().map(String::as_str));
            assert_eq!(effort_in_args(&all), e);
        }
        assert_eq!(effort_in_args(&["--mcp-config", "/x"]), "");
        assert_eq!(
            effort_args(Agent::Codex, " low "),
            ["-c", "model_reasoning_effort=\"low\""]
        );
        assert!(effort_args(Agent::OpenCode, "low").is_empty());
        assert!(effort_args(Agent::Claude, "").is_empty());
    }

    fn row(db: &Db, id: &str, role: &str, tmux: &str, dir: &str) {
        db.insert_session(&rlord_core::db::NewSession {
            id,
            name: role,
            agent: "claude",
            agent_session: Some(&format!("conv-{id}")),
            project_path: dir,
            tmux_session: Some(tmux),
            launch_spec: r#"{"model":"opus","remote_control":"rlord mastermind"}"#,
            created_at: 1,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role,
        })
        .unwrap();
    }

    fn overlord_row(db: &Db, id: &str, agent: &str, tmux: &str, dir: &str, created_at: i64) {
        db.insert_session(&rlord_core::db::NewSession {
            id,
            name: ROLE,
            agent,
            agent_session: None,
            project_path: dir,
            tmux_session: Some(tmux),
            launch_spec: "{}",
            created_at,
            repo_path: None,
            workspace_path: None,
            branch: None,
            role: ROLE,
        })
        .unwrap();
    }

    /// A restart from outside `ensure` (the list, the CLI, a Remote Control
    /// toggle) still starts an overlord with its folder rewritten: a stale
    /// `mcp.json` without `--overlord` would leave it read-only.
    #[test]
    fn a_restart_refreshes_an_overlords_folder_only() {
        let db = Db::open_in_memory().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let od = tmp.path().join("o");
        let wd = tmp.path().join("w");
        std::fs::create_dir_all(&od).unwrap();
        std::fs::create_dir_all(&wd).unwrap();
        let stale = r#"{"mcpServers":{"rlord":{"command":"rlord","args":["mcp"]}}}"#;
        std::fs::write(od.join("mcp.json"), stale).unwrap();
        std::fs::write(wd.join("mcp.json"), stale).unwrap();
        overlord_row(&db, "01o", "claude", TMUX_NAME, &od.to_string_lossy(), 10);
        row(&db, "01w", "worker", "w", &wd.to_string_lossy());
        let cfg = Config::default();
        refresh_if_overlord(&db, &cfg, "01o");
        refresh_if_overlord(&db, &cfg, "01w");
        let mcp: Value =
            serde_json::from_str(&std::fs::read_to_string(od.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["rlord"]["args"][1], "--overlord");
        let spec: Value = serde_json::from_str(&db.launch_spec("01o").unwrap()).unwrap();
        assert!(spec["extra_args"].is_array());
        assert_eq!(std::fs::read_to_string(wd.join("mcp.json")).unwrap(), stale);
    }

    /// One overlord per agent, exactly one active: the one row of an older
    /// install without being told, then whichever was switched to.
    #[test]
    fn one_overlord_per_agent_and_one_is_active() {
        let db = Db::open_in_memory().unwrap();
        let first = default_dir().to_string_lossy().into_owned();
        // Nothing yet: the first gets the plain folder and tmux name.
        assert_eq!(dir_for(&db, Agent::Codex).unwrap(), default_dir());
        assert_eq!(free_tmux_name(&db, "codex"), TMUX_NAME);
        // An install from before: one row, no kv. It is the active one.
        overlord_row(&db, "01a", "claude", TMUX_NAME, &first, 10);
        db.kv_set(FRESH_AT, "42").unwrap();
        assert_eq!(session(&db).unwrap().unwrap().id, "01a");
        assert_eq!(fresh_at(&db, "01a").unwrap(), 42);
        // A second agent's gets its own folder and tmux name.
        assert_eq!(dir_for(&db, Agent::Codex).unwrap(), agent_dir(Agent::Codex));
        let name = free_tmux_name(&db, "codex");
        assert_eq!(name, "overlord-rlord-codex");
        let dir = agent_dir(Agent::Codex).to_string_lossy().into_owned();
        overlord_row(&db, "01b", "codex", &name, &dir, 20);
        // Still the first, until the user switches.
        assert_eq!(session(&db).unwrap().unwrap().id, "01a");
        assert_eq!(all(&db).unwrap().len(), 2);
        db.set_active_overlord("01b").unwrap();
        assert_eq!(session(&db).unwrap().unwrap().agent, "codex");
        // "overlord" (every one's name) means the active one.
        assert_eq!(db.resolve_ref("overlord").unwrap().id, "01b");
        assert_eq!(for_agent(&db, Agent::Claude).unwrap().unwrap().id, "01a");
        assert!(for_agent(&db, Agent::OpenCode).unwrap().is_none());
        // Each keeps its own "fresh" clock.
        set_fresh_at(&db, "01b", 99).unwrap();
        assert_eq!(fresh_at(&db, "01b").unwrap(), 99);
        assert_eq!(fresh_at(&db, "01a").unwrap(), 42);
        // Both are fixed rows, and neither is in the session list.
        assert!(all(&db).unwrap().iter().all(|s| is_overlord_role(&s.role)));
        assert!(db.list_sessions(true).unwrap().is_empty());
        // The active one gone (never in practice): back to the oldest.
        db.set_active_overlord("nope").unwrap();
        assert_eq!(session(&db).unwrap().unwrap().id, "01a");

        let roster = roster(roster_rows(&db).unwrap());
        let of = |a: &str| {
            roster
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["agent"] == a)
                .cloned()
                .unwrap()
        };
        assert_eq!(of("claude")["active"], true);
        assert_eq!(of("codex")["exists"], true);
        assert_eq!(of("codex")["active"], false);
        assert_eq!(of("opencode")["exists"], false);
    }

    #[test]
    fn overlord_tmux_names() {
        assert!(is_tmux_name("overlord-rlord"));
        assert!(is_tmux_name("overlord-rlord-codex"));
        assert!(is_tmux_name("overlord-rlord-opencode"));
        assert!(!is_tmux_name("overlord-rlord-2"));
        assert!(!is_tmux_name("overlord-rlordx"));
        assert!(!is_tmux_name("web-rlord"));
        // Every folder an overlord may run in is known to search.
        assert!(dirs().contains(&agent_dir(Agent::Codex)));
        assert!(dirs().contains(&default_dir()));
    }

    #[test]
    fn the_mastermind_becomes_the_overlord() {
        let db = Db::open_in_memory().unwrap();
        row(&db, "01FRONT", "overlord", "overlord-rlord", "/d/overlord");
        row(
            &db,
            "01MIND",
            "mastermind",
            "mastermind-rlord",
            "/d/mastermind",
        );
        db.kv_set("mastermind_fresh_at", "42").unwrap();
        db.kv_set("default_declined:mastermind", "opus").unwrap();
        db.kv_set("mastermind_model", "fable").unwrap();
        db.insert_event(
            "01MIND",
            5,
            "fresh_conversation",
            r#"{"from":"old","to":"conv-01MIND"}"#,
        )
        .unwrap();

        let m = migrate_rows(&db).unwrap().expect("migrated");
        assert_eq!(m.front_tmux.as_deref(), Some("overlord-rlord"));
        // The mastermind's row is the overlord: its conversation, folder,
        // model and Remote Control wish are untouched.
        let o = db.overlord().unwrap().expect("an overlord");
        assert_eq!(o.id, "01MIND");
        assert_eq!(o.name, "overlord");
        assert_eq!(o.agent_session.as_deref(), Some("conv-01MIND"));
        assert_eq!(o.project_path, "/d/mastermind");
        assert!(db
            .launch_spec("01MIND")
            .unwrap()
            .contains(r#""remote_control":"rlord overlord""#));
        assert_eq!(db.past_agent_sessions("01MIND").unwrap(), ["old"]);
        assert!(db.role_session("mastermind").unwrap().is_none());
        // The front desk: an ordinary archived, stopped session.
        let f = db.resolve_ref("01FRONT").unwrap();
        assert_eq!(f.role, "");
        assert_eq!(f.name, RETIRED_FRONT);
        assert_eq!(f.status, Status::Stopped);
        assert!(f.archived_at.is_some() && f.tmux_session.is_none());
        // kv renamed.
        assert_eq!(db.kv_get(FRESH_AT).unwrap().as_deref(), Some("42"));
        assert_eq!(
            db.kv_get(DEFAULT_DECLINED).unwrap().as_deref(),
            Some("opus")
        );
        for gone in [
            "mastermind_fresh_at",
            "default_declined:mastermind",
            "mastermind_model",
        ] {
            assert_eq!(db.kv_get(gone).unwrap(), None, "{gone}");
        }
        // Again: nothing to do.
        assert_eq!(migrate_rows(&db).unwrap(), None);
        assert_eq!(db.overlord().unwrap().unwrap().id, "01MIND");
    }

    /// The front desk's tmux session is stopped before the rows commit: a
    /// failed kill leaves everything as it was, to retry on the next start.
    #[test]
    fn a_failed_kill_rolls_the_migration_back() {
        use std::cell::RefCell;
        let db = Db::open_in_memory().unwrap();
        row(&db, "01FRONT", "overlord", "overlord-rlord", "/d/overlord");
        row(&db, "01MIND", "mastermind", "mastermind-rlord", "/d/mm");
        db.kv_set("mastermind_remote", "1").unwrap();
        let fail = |_: &str| -> Result<()> { anyhow::bail!("tmux said no") };
        assert!(migrate_with(&db, &|_| true, &fail).is_err());
        assert_eq!(db.overlord().unwrap().unwrap().id, "01FRONT");
        assert!(db.role_session("mastermind").unwrap().is_some());
        let f = db.resolve_ref("01FRONT").unwrap();
        assert_eq!(f.tmux_session.as_deref(), Some("overlord-rlord"));
        assert_eq!(
            db.kv_get("mastermind_remote").unwrap().as_deref(),
            Some("1")
        );
        // It works next time: killed, then committed.
        let killed = RefCell::new(Vec::new());
        let kill = |t: &str| -> Result<()> {
            killed.borrow_mut().push(t.to_string());
            Ok(())
        };
        let live = |t: &str| t == "overlord-rlord" && !killed.borrow().iter().any(|k| k == t);
        migrate_with(&db, &live, &kill).unwrap();
        assert_eq!(*killed.borrow(), ["overlord-rlord"]);
        assert_eq!(db.overlord().unwrap().unwrap().id, "01MIND");
        assert_eq!(db.kv_get("mastermind_remote").unwrap(), None);
    }

    /// An interrupted migration left a live session under the overlord's
    /// name that no row claims: it is stopped so the overlord's can take
    /// the name. One a row claims is left alone.
    #[test]
    fn an_unclaimed_overlord_tmux_session_is_stopped() {
        use std::cell::RefCell;
        let db = Db::open_in_memory().unwrap();
        row(&db, "01MIND", "overlord", "mastermind-rlord", "/d/mm");
        let killed = RefCell::new(Vec::new());
        let kill = |t: &str| -> Result<()> {
            killed.borrow_mut().push(t.to_string());
            Ok(())
        };
        migrate_with(&db, &|_| true, &kill).unwrap();
        assert_eq!(*killed.borrow(), [TMUX_NAME]);
        // Claimed by a row: kept.
        killed.borrow_mut().clear();
        row(&db, "01OTHER", "", TMUX_NAME, "/d/x");
        migrate_with(&db, &|_| true, &kill).unwrap();
        assert!(killed.borrow().is_empty());
        // The overlord already has the name: nothing to do.
        let db = Db::open_in_memory().unwrap();
        row(&db, "01O", "overlord", TMUX_NAME, "/d/o");
        migrate_with(&db, &|_| true, &kill).unwrap();
        assert!(killed.borrow().is_empty());
    }

    #[test]
    fn an_overlord_without_a_mastermind_stays() {
        let db = Db::open_in_memory().unwrap();
        row(&db, "01FRONT", "overlord", "overlord-rlord", "/d/overlord");
        db.set_launch_spec("01FRONT", r#"{"model":"sonnet"}"#)
            .unwrap();
        db.kv_set(DEFAULT_DECLINED, "sonnet").unwrap();
        db.kv_set("mastermind_fresh_at", "42").unwrap();
        db.kv_set("mastermind_remote", "1").unwrap();
        assert_eq!(migrate_rows(&db).unwrap(), None);
        // Remote Control chosen for a mastermind that never started: the
        // overlord's own now.
        assert!(db
            .launch_spec("01FRONT")
            .unwrap()
            .contains(r#""remote_control":"rlord overlord""#));
        assert_eq!(db.kv_get("mastermind_remote").unwrap(), None);
        let o = db.overlord().unwrap().unwrap();
        assert_eq!((o.id.as_str(), o.archived_at), ("01FRONT", None));
        // Its own "declined" stays; the unused mastermind's keys go.
        assert_eq!(
            db.kv_get(DEFAULT_DECLINED).unwrap().as_deref(),
            Some("sonnet")
        );
        assert_eq!(db.kv_get("mastermind_fresh_at").unwrap(), None);
        assert_eq!(db.kv_get(FRESH_AT).unwrap(), None);
        // No overlord at all: nothing happens either.
        assert_eq!(migrate_rows(&Db::open_in_memory().unwrap()).unwrap(), None);
    }
}
