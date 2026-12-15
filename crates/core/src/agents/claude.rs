//! Claude Code adapter.
//!
//! Identity model (see docs/architecture.md): rlord MINTS the Claude
//! session UUID and launches with `--session-id <uuid>`, so the transcript
//! path is known from second one and `--resume <uuid>` is always attributable.
//! Ids scavenged from disk scans are never allowed to authorize a resume.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use super::transcript::{transcript_stats, Title, Usage};
use super::Effect;
use crate::types::{Status, Subagent};

pub fn mint_session_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// `~/.claude` or `$CLAUDE_CONFIG_DIR`. In a test binary always its
/// scratch one (`paths::test_root`), whatever the environment says.
pub fn config_dir() -> PathBuf {
    if crate::tmux::in_test_binary() {
        return crate::paths::test_root().join("claude");
    }
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(".claude")
        })
}

/// Claude Code's project-directory slug: every non-alphanumeric char of the
/// absolute project path becomes `-` (verified against real `~/.claude/projects`
/// entries; format is internal to Claude Code and pinned by tests).
pub fn project_slug(project_path: &str) -> String {
    project_path
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Where Claude writes conversation `session_uuid` started in
/// `project_path`: under its real path (Claude's own working directory is
/// the resolved one, so a folder reached through a symlink is filed under
/// its target). A folder that can't be resolved (gone) is taken as given.
pub fn transcript_path(project_path: &str, session_uuid: &str) -> PathBuf {
    let real = std::fs::canonicalize(project_path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| project_path.to_string());
    config_dir()
        .join("projects")
        .join(project_slug(&real))
        .join(format!("{session_uuid}.jsonl"))
}

/// `<config>/projects`: one directory per project folder, named by its slug.
pub fn projects_dir() -> PathBuf {
    config_dir().join("projects")
}

/// Every transcript of conversation `id` under `projects` (one per project
/// folder Claude filed it under), with when each was last written. One
/// `read_dir` and one stat per project directory; no file is read.
pub fn transcripts_of_id_in(projects: &Path, id: &str) -> Vec<(std::time::SystemTime, PathBuf)> {
    let Ok(dirs) = std::fs::read_dir(projects) else {
        return Vec::new();
    };
    let name = format!("{id}.jsonl");
    dirs.flatten()
        .filter_map(|d| {
            let p = d.path().join(&name);
            let m = std::fs::metadata(&p).ok().filter(|m| m.is_file())?;
            Some((m.modified().unwrap_or(std::time::UNIX_EPOCH), p))
        })
        .collect()
}

/// The folder Claude files a conversation under, given where its shell is
/// (`cwd`) and the transcript directory's name (`slug`): the nearest
/// ancestor of `cwd` (itself included) whose slug is `slug`. The slug is
/// lossy, so it can't be turned back into a path; `cwd` gives the
/// candidates. None when the shell is outside that folder right now.
pub fn folder_for(cwd: &str, slug: &str) -> Option<String> {
    Path::new(cwd)
        .ancestors()
        .filter_map(|a| a.to_str())
        .filter(|a| !a.is_empty())
        .find(|a| project_slug(a) == slug)
        .map(str::to_string)
}

/// `extra` are adapter flags the session was created with (e.g. the
/// overlord's `--mcp-config`); they ride in launch_spec so resume reuses them.
pub fn launch_argv(
    session_uuid: &str,
    first_prompt: Option<&str>,
    model: Option<&str>,
    extra: &[String],
) -> Vec<String> {
    let mut argv = vec![
        "claude".to_string(),
        "--session-id".to_string(),
        session_uuid.to_string(),
    ];
    if let Some(m) = model.filter(|m| !m.trim().is_empty()) {
        argv.push("--model".to_string());
        argv.push(m.trim().to_string());
    }
    argv.extend(extra.iter().cloned());
    if let Some(p) = first_prompt {
        argv.push(p.to_string());
    }
    argv
}

/// Resume argv. `--resume` only when a transcript actually exists (a resume of
/// a conversation Claude never wrote errors out); otherwise re-declare the id
/// so the *next* restart can resume. Scavenged ids never resume.
pub fn resume_argv(
    session_uuid: &str,
    trust: &str,
    project_path: &str,
    model: Option<&str>,
    extra: &[String],
) -> Result<Vec<String>> {
    if trust == "scavenged" {
        bail!("refusing to resume a scavenged session id (untrusted attribution)");
    }
    let flag = if transcript_path(project_path, session_uuid).exists() {
        "--resume"
    } else {
        "--session-id"
    };
    let mut argv = vec![
        "claude".to_string(),
        flag.to_string(),
        session_uuid.to_string(),
    ];
    if let Some(m) = model.filter(|m| !m.trim().is_empty()) {
        argv.push("--model".to_string());
        argv.push(m.trim().to_string());
    }
    argv.extend(extra.iter().cloned());
    Ok(argv)
}

/// A user fork of conversation `parent` (a new session that starts from a
/// copy of it; the parent is untouched): `claude --resume <parent>
/// --fork-session [--session-id <new>] [--model m] <extra…> [prompt]`.
/// (Not the archive summary's fork: `summary_argv`.)
pub fn fork_argv(
    parent: &str,
    new_id: Option<&str>,
    first_prompt: Option<&str>,
    model: Option<&str>,
    extra: &[String],
) -> Vec<String> {
    let mut argv: Vec<String> = ["claude", "--resume", parent, "--fork-session"]
        .map(String::from)
        .to_vec();
    if let Some(id) = new_id {
        argv.extend(["--session-id".to_string(), id.to_string()]);
    }
    if let Some(m) = model.map(str::trim).filter(|m| !m.is_empty()) {
        argv.extend(["--model".to_string(), m.to_string()]);
    }
    argv.extend(extra.iter().cloned());
    argv.extend(first_prompt.map(str::to_string));
    argv
}

/// Map a Claude hook event to (event kind for our log, what it does to the
/// status).
///
/// "Needs you" (blocked mid-turn on the user) comes from a permission
/// request, a question (`AskUserQuestion`, seen as its PreToolUse), or a
/// notification that says so; it ends when the agent moves on (a tool
/// finished or failed, an elicitation answered). The idle notification
/// Claude sends a minute after a turn ends is not that: the session is
/// already "your turn".
pub fn map_hook_event(event: &str, payload: &Value) -> (&'static str, Effect) {
    use Effect::{Nothing, Resume, Set};
    match event {
        "SessionStart" => ("session_start", Set(Status::Idle)),
        "UserPromptSubmit" => ("prompt_submitted", Set(Status::Working)),
        "Stop" => ("agent_stopped", Set(Status::Idle)),
        // A turn that ended on an API error (a usage limit included) ends
        // here instead of `Stop`.
        "StopFailure" => ("agent_stopped", Set(Status::Idle)),
        "PermissionRequest" => ("permission_request", Set(Status::WaitingInput)),
        "PreToolUse" if payload["tool_name"] == "AskUserQuestion" => {
            ("question_asked", Set(Status::WaitingInput))
        }
        "PreToolUse" => ("tool", Nothing),
        "PostToolUse" | "PostToolUseFailure" => ("tool", Resume),
        "Notification" => ("notification", notification_effect(payload)),
        "SessionEnd" => ("session_end", Set(Status::Stopped)),
        "PreCompact" => ("pre_compact", Nothing),
        "SubagentStart" => ("subagent_started", Nothing),
        "SubagentStop" => ("subagent_stopped", Nothing),
        _ => ("hook_other", Nothing),
    }
}

/// What a notification means, from its `notification_type` (older Claude
/// Code sends none: then from its message).
fn notification_effect(payload: &Value) -> Effect {
    match payload["notification_type"].as_str() {
        // (agent_needs_input: a background session of this one waits on
        // the user.)
        Some(
            "permission_prompt"
            | "elicitation_dialog"
            | "elicitation_url_dialog"
            | "agent_needs_input",
        ) => Effect::Set(Status::WaitingInput),
        Some("elicitation_complete" | "elicitation_response") => Effect::Resume,
        // idle_prompt, auth, quota, agent view, plugins: not this session
        // blocked on the user.
        Some(_) => Effect::Nothing,
        None => {
            let m = payload["message"].as_str().unwrap_or("").to_lowercase();
            if m.contains("permission") || m.contains("approval") {
                Effect::Set(Status::WaitingInput)
            } else {
                Effect::Nothing
            }
        }
    }
}

/// (event, matcher): the events rlord's hook is installed for. The tool
/// events fire on every tool call (the handler does nothing unless the
/// session's status changes); PreToolUse only for the question tool.
pub(crate) const HOOK_EVENTS: &[(&str, Option<&str>)] = &[
    ("SessionStart", None),
    ("UserPromptSubmit", None),
    ("Stop", None),
    ("StopFailure", None),
    ("Notification", None),
    ("PermissionRequest", None),
    ("PreToolUse", Some("AskUserQuestion")),
    ("PostToolUse", None),
    ("PostToolUseFailure", None),
    ("SessionEnd", None),
    ("PreCompact", None),
    ("SubagentStart", None),
    ("SubagentStop", None),
];

/// What a transcript line written by a compaction has in it, as raw JSON
/// (quotes unescaped: never text inside a string): the boundary Claude
/// Code writes (`{"type":"system","subtype":"compact_boundary",…}`) and
/// the summary that follows it.
pub(crate) const COMPACTION_MARKS: &[&str] = &[
    r#""subtype":"compact_boundary""#,
    r#""isCompactSummary":true"#,
];

// ---- reading transcript lines (see `transcript::Line`) ----

/// A prompt the human typed (not tool results, meta, summaries, or command
/// wrappers like `<command-name>`).
pub(crate) fn human_prompt(v: &Value) -> Option<String> {
    if v["type"] != "user"
        || v["isMeta"] == true
        || v["isCompactSummary"] == true
        || v["isVisibleInTranscriptOnly"] == true
    {
        return None;
    }
    let text = match &v["message"]["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter(|x| x["type"] == "text")
            .filter_map(|x| x["text"].as_str())
            .collect::<Vec<_>>()
            .join(" "),
        _ => return None,
    };
    let t = text.trim();
    // (`[Request interrupted by user]`, `… for tool use]`: Claude writes
    // these when the user presses Esc; they're not prompts.)
    (!t.is_empty()
        && !t.starts_with('<')
        && !t.starts_with("Caveat:")
        && !t.starts_with("[Request interrupted by user"))
    .then(|| t.to_string())
}

pub(crate) fn reply_text(v: &Value) -> Option<String> {
    if v["type"] != "assistant" {
        return None;
    }
    let t = v["message"]["content"]
        .as_array()?
        .iter()
        .filter(|x| x["type"] == "text")
        .filter_map(|x| x["text"].as_str())
        .collect::<Vec<_>>()
        .join(" ");
    (!t.trim().is_empty()).then_some(t)
}

/// A message's text and who said it, from one transcript line. None for
/// lines that aren't conversation (titles, snapshots, meta).
pub(crate) fn message(v: &Value) -> Option<(&'static str, String)> {
    if v["isMeta"] == true || v["isVisibleInTranscriptOnly"] == true {
        return None;
    }
    let content = &v["message"]["content"];
    match v["type"].as_str()? {
        "user" => match content {
            Value::String(s) => Some(("you", s.clone())),
            Value::Array(a) => {
                // Tool results come back as user lines.
                let mut text = Vec::new();
                let mut tool = false;
                for x in a {
                    match x["type"].as_str() {
                        Some("text") => text.extend(x["text"].as_str().map(str::to_string)),
                        Some("tool_result") => {
                            tool = true;
                            match &x["content"] {
                                Value::String(s) => text.push(s.clone()),
                                Value::Array(c) => text.extend(
                                    c.iter()
                                        .filter_map(|y| y["text"].as_str())
                                        .map(str::to_string),
                                ),
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
                let t = text.join("\n");
                (!t.trim().is_empty()).then_some((if tool { "tool" } else { "you" }, t))
            }
            _ => None,
        },
        "assistant" => {
            let a = content.as_array()?;
            let mut text = Vec::new();
            for x in a {
                match x["type"].as_str() {
                    Some("text") => text.extend(x["text"].as_str().map(str::to_string)),
                    // What it ran: the tool and its main argument.
                    Some("tool_use") => {
                        let input = &x["input"];
                        let arg = ["command", "file_path", "pattern", "url", "description"]
                            .iter()
                            .find_map(|k| input[*k].as_str())
                            .unwrap_or("");
                        text.push(format!("[{}] {arg}", x["name"].as_str().unwrap_or("tool")));
                    }
                    _ => {}
                }
            }
            let t = text.join("\n");
            (!t.trim().is_empty()).then_some(("agent", t))
        }
        _ => None,
    }
}

pub(crate) fn title(v: &Value) -> Option<Title> {
    match v["type"].as_str()? {
        "custom-title" => v["customTitle"]
            .as_str()
            .map(|t| Title::User(t.to_string())),
        "ai-title" => v["aiTitle"]
            .as_str()
            .map(|t| Title::Generated(t.to_string())),
        _ => None,
    }
}

pub(crate) fn last_prompt(v: &Value) -> Option<&str> {
    (v["type"] == "last-prompt")
        .then(|| v["lastPrompt"].as_str())
        .flatten()
}

/// One request's usage; its context is everything it sent, cached or not.
/// None for messages Claude Code made up itself (`"model":"<synthetic>"`,
/// e.g. an API error shown as a reply) and any that sent no context: their
/// zeros aren't a request, and would drop context % to 0.
pub(crate) fn usage(v: &Value) -> Option<Usage> {
    if v["message"]["model"] == "<synthetic>" {
        return None;
    }
    let u = v["message"]["usage"].as_object()?;
    let n = |k: &str| u.get(k).and_then(Value::as_i64).unwrap_or(0);
    let context: u64 = [
        "input_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ]
    .iter()
    .filter_map(|k| u.get(*k).and_then(Value::as_u64))
    .sum();
    if context == 0 {
        return None;
    }
    Some(Usage {
        input: n("input_tokens"),
        output: n("output_tokens"),
        context,
        fresh: n("input_tokens") + n("cache_creation_input_tokens") + n("output_tokens"),
        window: None,
        cumulative: false,
    })
}

pub(crate) fn model(v: &Value) -> Option<&str> {
    v["message"]["model"]
        .as_str()
        .filter(|m| m.starts_with("claude"))
}

/// Any final stop reason (end_turn, max_tokens, …) ends the turn; not a
/// tool call, nor a partial message without one. A user line (a prompt or
/// a tool result) reopens it.
pub(crate) fn turn_ended(v: &Value) -> Option<bool> {
    match v["type"].as_str()? {
        "assistant" => Some(
            v["message"]["stop_reason"]
                .as_str()
                .is_some_and(|r| r != "tool_use"),
        ),
        "user" => Some(false),
        _ => None,
    }
}

/// A usage limit stopped the turn: Claude Code writes a synthetic
/// assistant line for it (`"You've hit your 5-hour limit · resets 1:30pm
/// (America/Los_Angeles)"`) with `isApiErrorMessage: true`, `apiError:
/// "usage_limit_reached"`, `error: "rate_limit"` and the reset time as
/// epoch seconds in `apiErrorParams.rate_limit_info.resetsAt` (also
/// `quotaLimits.resetsAt`). A plain 429 (`error: "rate_limit"` alone, a
/// throttle the CLI retries) is not one: it needs `apiError:
/// "usage_limit_reached"` or the limit's `status: "rejected"`. Returns (when it resets in ms, which limit:
/// `five_hour`, …). Other API errors (`server_error`, …) and messages that
/// only talk about limits are not this; the text is never parsed.
pub(crate) fn usage_limit(v: &Value) -> Option<(i64, String)> {
    if v["type"] != "assistant" || v["isApiErrorMessage"] != true {
        return None;
    }
    let infos = [&v["apiErrorParams"]["rate_limit_info"], &v["quotaLimits"]];
    let rejected = infos.iter().any(|i| i["status"] == "rejected");
    if v["apiError"] != "usage_limit_reached" && !rejected {
        return None;
    }
    let info = infos
        .into_iter()
        .find(|i| i["resetsAt"].as_i64().is_some())?;
    Some((
        info["resetsAt"].as_i64()? * 1000,
        info["rateLimitType"].as_str().unwrap_or("").to_string(),
    ))
}

// ---- its screen ----

/// A dialog is on Claude Code's screen: a permission prompt ("Do you want
/// to proceed?"), a question (`AskUserQuestion`), plan approval, the
/// folder-trust question. Each lists numbered choices with `❯` at the
/// highlighted one (`❯ 1. Yes`), in place of the input box at the bottom,
/// and Enter picks it.
///
/// Claude draws its input box with the same mark (`❯ ` between two `─`
/// rules), and earlier prompts in the history as `❯ <text>`. So only the
/// lowest `❯` line in the bottom of the screen counts (higher ones are
/// history), and one with a `─` rule directly above it is the input box,
/// whatever is typed there (a draft may start `1.`). A box's `│` border is
/// allowed for.
pub fn dialog_shown(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let Some((i, rest)) = lowest_mark(&lines) else {
        return false;
    };
    !ruled_above(&lines, i) && super::numbered_choice(rest.trim_start())
}

/// The lowest `❯` line among the bottom 25 non-blank ones (`│` borders
/// allowed for), and what follows its `❯`.
fn lowest_mark(lines: &[&str]) -> Option<(usize, String)> {
    let mark = |l: &str| {
        l.trim_start_matches(|c: char| c.is_whitespace() || c == '│')
            .strip_prefix('❯')
            .map(str::to_string)
    };
    lines
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, l)| !l.trim().is_empty())
        .take(25)
        .find_map(|(i, l)| mark(l).map(|r| (i, r)))
}

/// A `─` rule directly above line `i`.
fn ruled_above(lines: &[&str], i: usize) -> bool {
    i.checked_sub(1)
        .is_some_and(|j| lines[j].trim_start().starts_with('─'))
}

/// Claude Code's input box on a plain screen, as line indexes: the top
/// `─` rule, the `❯` line, and the bottom rule. Found as `dialog_shown`
/// finds it (the lowest `❯` line with a rule right above it), so every
/// reader agrees on where it is. None: no input box (a dialog, or a
/// screen not recognised).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputBox {
    pub top: usize,
    pub input: usize,
    pub bottom: usize,
}

impl InputBox {
    /// The box's text lines (from the `❯` line to above the bottom rule).
    pub fn lines<'a>(&self, lines: &[&'a str]) -> Vec<&'a str> {
        lines[self.input..self.bottom].to_vec()
    }
}

pub fn input_box(screen: &str) -> Option<InputBox> {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    let (input, _) = lowest_mark(&lines)?;
    if !ruled_above(&lines, input) {
        return None;
    }
    let bottom = input
        + lines[input..]
            .iter()
            .position(|l| l.trim_start().starts_with('─'))?;
    Some(InputBox {
        top: input - 1,
        input,
        bottom,
    })
}

/// How far above its input box Claude Code's status lines are looked for.
const ABOVE_BOX: usize = 40;

/// Whether the screen shows Claude Code compacting: its spinner line
/// (`✶ Compacting conversation… (2s · ↓ 129 tokens)` on 2.1.348), drawn
/// somewhere above the input box (which stays up meanwhile), with other
/// lines (hooks' output, hints) between them. Looked for in the
/// `ABOVE_BOX` lines above the box (no box found: the screen's bottom).
pub fn compacting_shown(screen: &str) -> bool {
    let lines: Vec<&str> = screen.lines().collect();
    let end = input_box(screen).map_or(lines.len(), |b| b.top);
    lines[end.saturating_sub(ABOVE_BOX)..end]
        .iter()
        .any(|l| spinner_line(l, "Compacting conversation…"))
}

/// A spinner line: a glyph (`✶`, `✻`, `·`, …), then `what`, as Claude
/// Code draws its working status.
fn spinner_line(line: &str, what: &str) -> bool {
    let mut c = line.trim_start().chars();
    c.next()
        .is_some_and(|g| !g.is_alphanumeric() && !g.is_whitespace())
        && c.as_str().trim_start().starts_with(what)
}

// ---- archive summaries ----

/// `claude -p` flags for a one-shot answer with no tools and nothing saved.
/// `fork`: the conversation to read in full (a fork of it; the session is
/// untouched) with the question as the prompt; without one the prompt
/// arrives on stdin. The answer is JSON on stdout (`result`).
pub fn summary_argv(model: &str, fork: Option<(&str, &str)>) -> Vec<String> {
    let mut a: Vec<String> = ["claude", "-p", "--output-format", "json"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    a.extend(["--no-session-persistence", "--tools", ""].map(String::from));
    if !model.is_empty() {
        a.extend(["--model".to_string(), model.to_string()]);
    }
    if let Some((id, ask)) = fork {
        a.extend(["--resume", id, "--fork-session", ask].map(String::from));
    }
    a
}

// ---- a conversation copied to another folder ----

/// The most files `relocate` copies from a conversation's side directory.
pub const RELOCATE_MAX_FILES: usize = 5_000;
/// The most bytes `relocate` copies (transcript and side files together).
pub const RELOCATE_MAX_BYTES: u64 = 2 << 30;

/// Make conversation transcript `src` resumable from folder `dest`: copy
/// it to `<projects>/<slug of dest, resolved>/<id>.jsonl`, and its side
/// directory (`<id>/`: sub-agent transcripts and Claude's other side
/// files) next to it. Copy only: `src` and everything beside it are never
/// moved, edited or deleted (it is what a failed resume falls back on,
/// and Claude leaves such copies itself). Returns the new transcript.
///
/// A copy already at the destination: kept when it is at least as large
/// and no older (the file only ever grows); replaced when smaller and
/// older (left from an earlier stay); anything else refused. The
/// transcript is written beside its name and renamed into place. A side
/// file already there is replaced only when smaller and no newer, else
/// kept; symlinks are not followed. Past `RELOCATE_MAX_FILES` or `RELOCATE_MAX_BYTES` nothing is
/// copied (refused, never half-copied).
/// What `relocate` left at the destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relocated {
    /// The transcript the conversation resumes from now.
    pub path: PathBuf,
    /// It was copied from the source now (false: a copy already there,
    /// at least as far along, was kept as it is).
    pub copied: bool,
}

pub fn relocate(projects: &Path, src: &Path, dest: &str) -> Result<Relocated> {
    let name = src
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("{} has no file name", src.display()))?;
    let id = src
        .file_stem()
        .ok_or_else(|| anyhow::anyhow!("{} has no file name", src.display()))?;
    let real = std::fs::canonicalize(dest)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| dest.to_string());
    let dir = projects.join(project_slug(&real));
    let to = dir.join(name);
    if to == src {
        return Ok(Relocated {
            path: to,
            copied: false,
        });
    }
    let meta = std::fs::metadata(src)?;
    let side = src.with_file_name(id);
    let side_files = side_files(&side)?;
    let bytes: u64 = meta.len() + side_files.iter().map(|(_, n)| n).sum::<u64>();
    if side_files.len() > RELOCATE_MAX_FILES || bytes > RELOCATE_MAX_BYTES {
        bail!(
            "its conversation is {} files, {} MB: more than rlord copies \
             ({RELOCATE_MAX_FILES} files, {} MB); nothing copied",
            side_files.len() + 1,
            bytes >> 20,
            RELOCATE_MAX_BYTES >> 20
        );
    }
    let copy_it = match std::fs::metadata(&to) {
        Err(_) => true,
        Ok(there) => {
            let (t_new, s_new) = (there.modified().ok(), meta.modified().ok());
            if there.len() >= meta.len() && t_new >= s_new {
                false
            } else if there.len() < meta.len() && t_new <= s_new {
                true
            } else {
                bail!(
                    "{} is another copy of its conversation and isn't older: not overwritten",
                    to.display()
                );
            }
        }
    };
    // What goes over: side files first, the transcript last (a resume
    // finds it only once its side files are there). A side file there
    // already is kept unless it is smaller and no newer (an earlier copy);
    // never one Claude wrote on since.
    let to_side = dir.join(id);
    let mut plan: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (rel, len) in side_files {
        let (from, into) = (side.join(&rel), to_side.join(&rel));
        if let Ok(there) = std::fs::metadata(&into) {
            let src_t = std::fs::metadata(&from).and_then(|m| m.modified()).ok();
            let older = there.modified().ok() <= src_t;
            if !(there.len() < len && older) {
                continue;
            }
        }
        plan.push((from, into));
    }
    if copy_it {
        plan.push((src.to_path_buf(), to.clone()));
    }
    copy_all(&plan)?;
    Ok(Relocated {
        path: to,
        copied: copy_it,
    })
}

/// Copy each `(from, into)`: all to temporary names beside their places
/// first (unique to this call), then renamed into place in order. If any
/// copy fails, what this call made goes (its temporary files, the
/// folders it created, files it had already put in place that weren't
/// there before) and nothing else; the error is returned.
fn copy_all(plan: &[(PathBuf, PathBuf)]) -> Result<()> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tag = format!("rlord-tmp-{}-{nanos}", std::process::id());
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut staged: Vec<(PathBuf, &PathBuf, bool)> = Vec::new();
    let mut placed: Vec<PathBuf> = Vec::new();
    let mut run = || -> Result<()> {
        for (from, into) in plan {
            if let Some(parent) = into.parent() {
                // (The folders this call makes, outermost first.)
                let mut missing: Vec<PathBuf> = parent
                    .ancestors()
                    .take_while(|a| !a.exists())
                    .map(Path::to_path_buf)
                    .collect();
                missing.reverse();
                std::fs::create_dir_all(parent)?;
                dirs.extend(missing);
            }
            let name = into.file_name().unwrap_or_default().to_string_lossy();
            let tmp = into.with_file_name(format!("{name}.{tag}"));
            staged.push((tmp.clone(), into, into.exists()));
            std::fs::copy(from, &tmp).with_context(|| format!("copying {}", from.display()))?;
        }
        for (tmp, into, existed) in &staged {
            std::fs::rename(tmp, into)?;
            if !existed {
                placed.push(into.to_path_buf());
            }
        }
        Ok(())
    };
    let r = run();
    if r.is_err() {
        for (tmp, ..) in &staged {
            let _ = std::fs::remove_file(tmp);
        }
        for p in &placed {
            let _ = std::fs::remove_file(p);
        }
        for d in dirs.iter().rev() {
            let _ = std::fs::remove_dir(d);
        }
    }
    r
}

/// The regular files under `dir` (relative paths, sizes), symlinks not
/// followed; empty when there is no such directory. Stops counting past
/// `RELOCATE_MAX_FILES` (the caller refuses then).
fn side_files(dir: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let mut out = Vec::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(dir.join(&rel)) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            let r = rel.join(e.file_name());
            if m.is_dir() {
                todo.push(r);
            } else if m.is_file() {
                out.push((r, m.len()));
                if out.len() > RELOCATE_MAX_FILES {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

// ---- sub-agents on disk ----

/// `<project dir>/<session uuid>/subagents/` for a session transcript path.
pub fn subagents_dir(transcript_path: &str) -> PathBuf {
    let p = Path::new(transcript_path);
    let stem = p.file_stem().map(|s| s.to_os_string()).unwrap_or_default();
    p.with_file_name(stem).join("subagents")
}

/// A sub-agent's own transcript in a `subagents_dir`.
pub fn subagent_transcript(dir: &Path, agent_id: &str) -> PathBuf {
    dir.join(format!("agent-{agent_id}.jsonl"))
}

/// A sub-agent whose transcript hasn't been written for this long has
/// stopped, whatever its meta file says.
const AGENT_QUIET: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Every sub-agent described by a `*.meta.json` in the session's subagents
/// dir (the Agent tool writes one per real sub-agent; Claude's internal
/// helper agents have none and are deliberately excluded).
pub fn scan_subagents(session_id: &str, transcript_path: &str) -> Vec<Subagent> {
    scan_subagents_where(session_id, transcript_path, true, &|_| true)
}

/// `scan_subagents` for only the agent ids `want` accepts. Reading a
/// sub-agent means reading its whole transcript (token totals), so callers
/// skip the ones they already know are finished: on a long-lived session
/// that is dozens of multi-MB files, and this runs as the user navigates.
/// `parent_running`: false when the session has stopped; then none of its
/// sub-agents can still be running.
pub fn scan_subagents_where(
    session_id: &str,
    transcript_path: &str,
    parent_running: bool,
    want: &dyn Fn(&str) -> bool,
) -> Vec<Subagent> {
    scan_subagents_read(session_id, transcript_path, parent_running, want)
        .into_iter()
        .map(|(a, _)| a)
        .collect()
}

/// `scan_subagents_where`, saying for each agent whether its transcript
/// was read (its token totals are a count from it; false: they're zeros
/// because it couldn't be, and mustn't replace anything).
pub fn scan_subagents_read(
    session_id: &str,
    transcript_path: &str,
    parent_running: bool,
    want: &dyn Fn(&str) -> bool,
) -> Vec<(Subagent, bool)> {
    let dir = subagents_dir(transcript_path);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return vec![];
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(id) = name
            .strip_prefix("agent-")
            .and_then(|n| n.strip_suffix(".meta.json"))
        else {
            continue;
        };
        if !want(id) {
            continue;
        }
        let Ok(meta) = std::fs::read_to_string(e.path())
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .ok_or(())
        else {
            continue;
        };
        let jsonl = subagent_transcript(&dir, id);
        let read = transcript_stats(&jsonl);
        let counted = read.is_some();
        let stats = read.unwrap_or_default();
        // Claude doesn't always mark an agent finished (older versions,
        // agents cut off when the session ended), so also: its last turn is
        // a final reply, or its transcript has gone quiet.
        let quiet = stats
            .modified
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d > AGENT_QUIET);
        let finished =
            meta["finished"].as_bool().unwrap_or(false) || stats.ended || quiet || !parent_running;
        out.push((
            Subagent {
                agent_id: id.to_string(),
                session_id: session_id.to_string(),
                agent_type: meta["agentType"].as_str().unwrap_or("").to_string(),
                description: meta["description"].as_str().unwrap_or("").to_string(),
                tool_use_id: meta["toolUseId"].as_str().map(str::to_string),
                spawn_depth: meta["spawnDepth"].as_i64().unwrap_or(1),
                background: meta["requestShape"].as_str() == Some("background"),
                started_at: stats.first,
                finished_at: if finished {
                    stats.last.or(stats.first)
                } else {
                    None
                },
                transcript_path: jsonl.exists().then(|| jsonl.to_string_lossy().into_owned()),
                result: String::new(),
                input_tokens: stats.input_tokens,
                output_tokens: stats.output_tokens,
            },
            counted,
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_compaction_shows_above_the_input_box() {
        // (As Claude Code 2.1.348 drew it.)
        let rule = "─".repeat(40);
        let screen = format!(
            "⏺ Hi.\n\n❯ /compact\n\n✶ Compacting conversation… (2s · ↓ 129 tokens)\n\n{rule}\n❯ \n{rule}\n  Opus 5.5 | Context 14.0%\n"
        );
        assert!(compacting_shown(&screen));
        assert!(!dialog_shown(&screen));
        // Hooks' output between the spinner and the box: still seen.
        let hooks = "     PreCompact [rlord hook emit claude] completed successfully\n".repeat(15);
        let screen = format!(
            "⏺ Hi.\n✶ Compacting conversation… (9s)\n{hooks}\n{rule}\n❯ \n{rule}\n  Opus 5.5\n"
        );
        assert!(compacting_shown(&screen));
        // Only the spinner's shape: the words in a reply aren't it.
        let said =
            format!("⏺ Compacting conversation is what /compact does.\n\n{rule}\n❯ \n{rule}\n");
        assert!(!compacting_shown(&said));
        let quoted = format!("  Compacting conversation… was shown\n\n{rule}\n❯ \n{rule}\n");
        assert!(!compacting_shown(&quoted));
        // Only above the box: the same words typed in it aren't it.
        let typed = format!("⏺ Hi.\n\n{rule}\n❯ Compacting conversation\n{rule}\n  Opus 5.5\n");
        assert!(!compacting_shown(&typed));
        let done = format!("⏺ Hi.\n\n{rule}\n❯ \n{rule}\n  Opus 5.5\n");
        assert!(!compacting_shown(&done));
    }

    #[test]
    fn a_dialog_is_told_from_the_input_box() {
        // Claude's input box, as drawn: `❯ ` between two rules.
        let idle = "● Done: the tests pass.\n\n\
            ────────────────────────────────────────\n\
            ❯ \n\
            ────────────────────────────────────────\n\
              ? for shortcuts\n";
        assert!(!dialog_shown(idle));
        // Earlier prompts in the history are `❯ <text>`, one of them
        // numbered: the input box under them is the lowest `❯`.
        let history = "❯ 1. do x\n\n● Done.\n\n❯ 2. then y\n\n● Done too.\n\n\
            ────────────────────────────────────────\n\
            ❯ \n\
            ────────────────────────────────────────\n\
              ? for shortcuts\n";
        assert!(!dialog_shown(history));
        // A numbered draft in the input box isn't a dialog either.
        let draft = "❯ earlier prompt\n\n● Done.\n\n\
            ────────────────────────────────────────\n\
            ❯ 1. fix the login\n\
            ────────────────────────────────────────\n\
              ? for shortcuts\n";
        assert!(!dialog_shown(draft));
        assert!(crate::agents::Agent::Claude.at_prompt(history));
        // A reply that ends in a list isn't a dialog (no `❯`).
        let list = "● Two options:\n  1. Retry\n  2. Skip\n\n> \n  ? for shortcuts\n";
        assert!(!dialog_shown(list));
        let permission = " Bash command\n\n   touch probe.txt\n   Create a probe file\n\n\
             Do you want to proceed?\n\
             ❯ 1. Yes\n\
               2. Yes, and don't ask again for touch commands in /tmp/x\n\
               3. No, and tell Claude what to do differently (esc)\n";
        assert!(dialog_shown(permission));
        // A dialog under a numbered prompt in the history: still one.
        assert!(dialog_shown(&format!("❯ 1. do x\n\n● Ok.\n\n{permission}")));
        // Older versions draw it in a box; the user moved to option 2.
        let boxed = "╭──────────────────────╮\n│ Do you want to proceed? │\n│   1. Yes │\n│ ❯ 2. No  │\n╰──────────────────────╯\n";
        assert!(dialog_shown(boxed));
    }

    #[test]
    fn interruptions_are_not_prompts() {
        let user = |c: Value| json!({"type": "user", "message": {"role": "user", "content": c}});
        assert_eq!(
            human_prompt(&user(json!("fix it"))).as_deref(),
            Some("fix it")
        );
        assert_eq!(
            human_prompt(&user(json!("[Request interrupted by user]"))),
            None
        );
        assert_eq!(
            human_prompt(&user(json!([
                {"type": "text", "text": "[Request interrupted by user for tool use]"}
            ]))),
            None
        );
    }

    #[test]
    fn synthetic_and_empty_messages_carry_no_usage() {
        let msg = |model: &str, input: u64, cached: u64| {
            json!({"type": "assistant", "message": {"id": "m", "model": model,
                "usage": {"input_tokens": input, "cache_read_input_tokens": cached,
                          "output_tokens": 0}}})
        };
        assert_eq!(usage(&msg("claude-opus-5-5", 1, 500)).unwrap().context, 501);
        // An API error Claude Code shows as a reply: zeros, not a request.
        assert!(usage(&msg("<synthetic>", 0, 0)).is_none());
        assert!(usage(&msg("claude-opus-5-5", 0, 0)).is_none());
    }

    #[test]
    fn slug_matches_observed_claude_encoding() {
        assert_eq!(
            project_slug("/home/alice/src/myapp"),
            "-home-alice-src-myapp"
        );
        assert_eq!(
            project_slug("/home/alice/src/myapp/.worktrees/feature/x"),
            "-home-alice-src-myapp--worktrees-feature-x"
        );
    }

    #[test]
    fn launch_and_resume_argv() {
        let argv = launch_argv("u-1", Some("hello"), None, &[]);
        assert_eq!(argv, ["claude", "--session-id", "u-1", "hello"]);
        let argv = launch_argv("u-1", None, Some("opus"), &[]);
        assert_eq!(argv, ["claude", "--session-id", "u-1", "--model", "opus"]);
        // No transcript on disk for this fake id → re-declare, don't resume.
        let argv = resume_argv(
            "00000000-0000-0000-0000-000000000000",
            "minted",
            "/nonexistent",
            None,
            &["--strict-mcp-config".to_string()],
        )
        .unwrap();
        assert_eq!(argv[1], "--session-id");
        assert_eq!(argv.last().unwrap(), "--strict-mcp-config");
        assert!(resume_argv("u-1", "scavenged", "/tmp", None, &[]).is_err());
    }

    #[test]
    fn needs_you_is_a_block_mid_turn_not_an_idle_reminder() {
        let note = |ty: &str| map_hook_event("Notification", &json!({"notification_type": ty})).1;
        assert_eq!(note("permission_prompt"), Effect::Set(Status::WaitingInput));
        assert_eq!(
            note("elicitation_dialog"),
            Effect::Set(Status::WaitingInput)
        );
        assert_eq!(note("agent_needs_input"), Effect::Set(Status::WaitingInput));
        // A minute after the turn ended: still "your turn".
        assert_eq!(note("idle_prompt"), Effect::Nothing);
        assert_eq!(note("auth_success"), Effect::Nothing);
        assert_eq!(note("elicitation_response"), Effect::Resume);
        // Older Claude Code: no type, only the text.
        let old = |m: &str| map_hook_event("Notification", &json!({"message": m})).1;
        assert_eq!(
            old("Claude needs your permission to use Bash"),
            Effect::Set(Status::WaitingInput)
        );
        assert_eq!(old("Claude is waiting for your input"), Effect::Nothing);
        // A question mid-turn blocks; any other tool starting doesn't.
        let pre = |tool: &str| map_hook_event("PreToolUse", &json!({"tool_name": tool}));
        assert_eq!(
            pre("AskUserQuestion"),
            ("question_asked", Effect::Set(Status::WaitingInput))
        );
        assert_eq!(pre("Bash").1, Effect::Nothing);
        assert_eq!(
            map_hook_event("PermissionRequest", &json!({})).1,
            Effect::Set(Status::WaitingInput)
        );
        // A turn that ended on an API error (a usage limit) is a turn end.
        assert_eq!(
            map_hook_event("StopFailure", &json!({})),
            ("agent_stopped", Effect::Set(Status::Idle))
        );
        assert!(HOOK_EVENTS.iter().any(|(e, _)| *e == "StopFailure"));
        // The agent moved on.
        for e in ["PostToolUse", "PostToolUseFailure"] {
            assert_eq!(map_hook_event(e, &json!({})), ("tool", Effect::Resume));
        }
    }

    #[test]
    fn dir_layout_and_scan() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("abc.jsonl");
        let sub = subagents_dir(transcript.to_str().unwrap());
        assert!(sub.ends_with("abc/subagents"));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(
            sub.join("agent-a1.meta.json"),
            r#"{"agentType":"Explore","description":"Find X","toolUseId":"toolu_1","spawnDepth":1,"requestShape":"background","finished":true}"#,
        )
        .unwrap();
        std::fs::write(
            sub.join("agent-a1.jsonl"),
            "{\"type\":\"user\",\"timestamp\":\"2026-10-27T17:03:44.000Z\"}\n\
             {\"type\":\"assistant\",\"timestamp\":\"2026-10-27T17:03:48.000Z\",\"message\":{\"usage\":{\"input_tokens\":6,\"output_tokens\":260}}}\n",
        )
        .unwrap();
        std::fs::write(sub.join("junk.txt"), "x").unwrap();
        // Callers skip agents they already know (finished ones).
        let t = transcript.to_str().unwrap();
        assert!(scan_subagents_where("s1", t, true, &|id| id != "a1").is_empty());
        let v = scan_subagents("s1", transcript.to_str().unwrap());
        assert_eq!(v.len(), 1);
        let a = &v[0];
        assert_eq!(a.agent_id, "a1");
        assert_eq!(a.description, "Find X");
        assert!(a.background);
        assert_eq!(a.output_tokens, 260);
        assert_eq!(a.finished_at.unwrap() - a.started_at.unwrap(), 4000);
    }
}

#[cfg(test)]
mod relocate_tests {
    use super::*;

    fn at(p: &Path, secs: u64) {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    struct T {
        _tmp: tempfile::TempDir,
        projects: PathBuf,
        src: PathBuf,
        dest: String,
        to: PathBuf,
    }

    fn setup() -> T {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let projects = root.join("projects");
        let old = projects.join(project_slug("/w/old"));
        std::fs::create_dir_all(old.join("c-1/subagents")).unwrap();
        let src = old.join("c-1.jsonl");
        std::fs::write(&src, "line one\nline two\n").unwrap();
        std::fs::write(old.join("c-1/subagents/agent-a.jsonl"), "a\n").unwrap();
        std::fs::write(old.join("c-1/subagents/agent-a.meta.json"), "{}").unwrap();
        let dest = root.join("new");
        std::fs::create_dir_all(&dest).unwrap();
        let dest = dest.to_string_lossy().into_owned();
        let to = projects.join(project_slug(&dest)).join("c-1.jsonl");
        T {
            _tmp: tmp,
            projects,
            src,
            dest,
            to,
        }
    }

    #[test]
    fn a_copy_leaves_the_source_as_it_was_and_takes_its_side_files() {
        let t = setup();
        let before = std::fs::read(&t.src).unwrap();
        let src_time = std::fs::metadata(&t.src).unwrap().modified().unwrap();
        assert_eq!(
            relocate(&t.projects, &t.src, &t.dest).unwrap(),
            Relocated {
                path: t.to.clone(),
                copied: true
            }
        );
        assert_eq!(std::fs::read(&t.to).unwrap(), before);
        assert_eq!(std::fs::read(&t.src).unwrap(), before);
        assert_eq!(
            std::fs::metadata(&t.src).unwrap().modified().unwrap(),
            src_time
        );
        let side = t.to.with_file_name("c-1/subagents");
        assert!(side.join("agent-a.jsonl").is_file());
        assert!(side.join("agent-a.meta.json").is_file());
        assert!(!t.to.with_file_name("c-1.jsonl.rlord-tmp").exists());
        // Again: the copy there is the same, kept.
        relocate(&t.projects, &t.src, &t.dest).unwrap();
    }

    #[test]
    fn a_copy_already_there_is_kept_replaced_or_refused() {
        let t = setup();
        std::fs::create_dir_all(t.to.parent().unwrap()).unwrap();
        // Older and smaller: an earlier stay's copy, replaced.
        std::fs::write(&t.to, "line one\n").unwrap();
        at(&t.to, 1_000);
        at(&t.src, 2_000);
        relocate(&t.projects, &t.src, &t.dest).unwrap();
        assert_eq!(
            std::fs::read(&t.to).unwrap(),
            std::fs::read(&t.src).unwrap()
        );
        // Larger and newer: Claude went on there; kept as it is.
        std::fs::write(&t.to, "line one\nline two\nline three\n").unwrap();
        at(&t.to, 3_000);
        assert!(!relocate(&t.projects, &t.src, &t.dest).unwrap().copied);
        assert!(std::fs::read_to_string(&t.to).unwrap().contains("three"));
        // Smaller but newer: another conversation's history, refused.
        std::fs::write(&t.to, "x\n").unwrap();
        at(&t.to, 4_000);
        let e = relocate(&t.projects, &t.src, &t.dest)
            .unwrap_err()
            .to_string();
        assert!(e.contains("isn't older: not overwritten"), "{e}");
        assert_eq!(std::fs::read_to_string(&t.to).unwrap(), "x\n");
    }

    /// A side file already at the destination is never overwritten when it
    /// is newer or larger (Claude wrote on there); an older, smaller one
    /// (an earlier copy) is replaced.
    #[test]
    fn side_files_there_already_are_kept_unless_older_and_smaller() {
        let t = setup();
        let side = t.to.with_file_name("c-1/subagents");
        std::fs::create_dir_all(&side).unwrap();
        let src_a = t.src.with_file_name("c-1/subagents/agent-a.jsonl");
        at(&src_a, 2_000);
        let src_m = t.src.with_file_name("c-1/subagents/agent-a.meta.json");
        at(&src_m, 2_000);
        // Newer and larger: kept.
        let a = side.join("agent-a.jsonl");
        std::fs::write(&a, "a\nmore\n").unwrap();
        at(&a, 3_000);
        // Newer but smaller: kept too.
        let m = side.join("agent-a.meta.json");
        std::fs::write(&m, "").unwrap();
        at(&m, 3_000);
        relocate(&t.projects, &t.src, &t.dest).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "a\nmore\n");
        assert_eq!(std::fs::read_to_string(&m).unwrap(), "");
        // Older and smaller: replaced.
        std::fs::write(&m, "").unwrap();
        at(&m, 1_000);
        relocate(&t.projects, &t.src, &t.dest).unwrap();
        assert_eq!(std::fs::read_to_string(&m).unwrap(), "{}");
    }

    /// A side file that can't be copied: nothing of the conversation is
    /// left at the destination (no transcript, no side files, no
    /// temporary files, no folders this call made); the source is as it
    /// was.
    #[test]
    fn a_failed_copy_leaves_nothing_behind() {
        use std::os::unix::fs::PermissionsExt;
        let t = setup();
        let bad = t.src.with_file_name("c-1/subagents/agent-a.meta.json");
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).unwrap();
        // (Root reads anything: nothing to test then.)
        if std::fs::read(&bad).is_ok() {
            return;
        }
        let before = std::fs::read(&t.src).unwrap();
        assert!(relocate(&t.projects, &t.src, &t.dest).is_err());
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!t.to.exists(), "no half conversation");
        assert!(
            !t.to.parent().unwrap().exists(),
            "the folders it made are gone"
        );
        assert_eq!(std::fs::read(&t.src).unwrap(), before);
    }

    #[test]
    fn symlinks_in_the_side_directory_are_not_followed() {
        let t = setup();
        let outside = t.projects.parent().unwrap().join("secret");
        std::fs::write(&outside, "s").unwrap();
        let side = t.src.with_file_name("c-1");
        std::os::unix::fs::symlink(&outside, side.join("link")).unwrap();
        relocate(&t.projects, &t.src, &t.dest).unwrap();
        assert!(!t.to.with_file_name("c-1/link").exists());
    }
}

#[cfg(test)]
mod fork_tests {
    use super::*;

    /// A folder reached through a symlink is filed under its real path,
    /// as Claude (whose working directory is the resolved one) files it.
    #[test]
    fn a_transcript_is_found_under_the_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let via_link = transcript_path(link.to_str().unwrap(), "c-1");
        let resolved = std::fs::canonicalize(&real).unwrap();
        assert_eq!(via_link, transcript_path(resolved.to_str().unwrap(), "c-1"));
        assert!(via_link
            .to_string_lossy()
            .contains(&project_slug(resolved.to_str().unwrap())));
        // A folder that is gone: as given.
        assert!(transcript_path("/nonexistent/rlord-x", "c-1")
            .to_string_lossy()
            .contains("-nonexistent-rlord-x"));
    }

    /// The same conversation filed under two project folders: both are
    /// found, with when each was written; another id's file is not.
    #[test]
    fn a_transcript_is_found_under_any_project_folder() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path();
        for slug in ["-r-a", "-r-b"] {
            std::fs::create_dir_all(projects.join(slug)).unwrap();
            std::fs::write(projects.join(slug).join("c-1.jsonl"), "{}\n").unwrap();
        }
        std::fs::write(projects.join("-r-a").join("c-2.jsonl"), "{}\n").unwrap();
        std::fs::write(projects.join("stray.txt"), "x").unwrap();
        let mut found: Vec<PathBuf> = transcripts_of_id_in(projects, "c-1")
            .into_iter()
            .map(|(t, p)| {
                assert!(t > std::time::UNIX_EPOCH);
                p
            })
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                projects.join("-r-a").join("c-1.jsonl"),
                projects.join("-r-b").join("c-1.jsonl")
            ]
        );
        assert!(transcripts_of_id_in(projects, "c-3").is_empty());
        assert!(transcripts_of_id_in(&projects.join("none"), "c-1").is_empty());
    }

    /// The folder is the nearest ancestor of the shell's folder whose slug
    /// is the transcript directory's name.
    #[test]
    fn the_folder_is_the_ancestor_whose_slug_matches() {
        let slug = project_slug("/r/.worktrees/b");
        assert_eq!(
            folder_for("/r/.worktrees/b/src", &slug).as_deref(),
            Some("/r/.worktrees/b")
        );
        assert_eq!(
            folder_for("/r/.worktrees/b", &slug).as_deref(),
            Some("/r/.worktrees/b")
        );
        assert_eq!(folder_for("/elsewhere/src", &slug), None);
        assert_eq!(folder_for("/r", &slug), None);
    }

    #[test]
    fn a_user_fork_resumes_the_parent_into_a_new_id() {
        let extra = vec!["--settings".to_string(), "{}".to_string()];
        assert_eq!(
            fork_argv(
                "p-1",
                Some("n-2"),
                Some("try it with a queue"),
                Some(" opus "),
                &extra
            ),
            [
                "claude",
                "--resume",
                "p-1",
                "--fork-session",
                "--session-id",
                "n-2",
                "--model",
                "opus",
                "--settings",
                "{}",
                "try it with a queue"
            ]
        );
        // No id of rlord's choosing, no model, no prompt: opens idle.
        assert_eq!(
            fork_argv("p-1", None, None, Some(""), &[]),
            ["claude", "--resume", "p-1", "--fork-session"]
        );
        // Never the summary's one-shot flags.
        let a = fork_argv("p-1", Some("n"), Some("x"), None, &[]);
        assert!(!a
            .iter()
            .any(|x| x == "-p" || x == "--no-session-persistence"));
    }
}
