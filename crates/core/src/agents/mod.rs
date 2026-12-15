//! The coding agents rlord runs, behind one interface.
//!
//! `Agent` is what the rest of rlord asks: how to launch, resume and start
//! fresh, where the conversation id comes from, how hooks are installed and
//! what each hook event means, where transcripts live, and what the agent
//! can't do (Remote Control, sub-agents, running the overlord). Each agent's
//! own facts live in its module (`claude`, `codex`, `opencode`);
//! transcripts are read through `transcript`, whichever agent wrote them.
//!
//! Adding an agent: a module with its argv and its own facts, a variant
//! here, and a `transcript::Format`.
//!
//! Two things are deliberately not part of this interface, because agents
//! differ in them:
//!
//! - **Where status comes from.** Command hooks (`map_hook_event`) are one
//!   source; the daemon's `discover` (the agent's own files) is another. A
//!   source turns what the agent says into a `Status` and writes it the
//!   same way. OpenCode has no hooks: its source is its server's event
//!   stream (`opencode_service`, followed by the daemon's `opencode`).
//! - **How a conversation is stored.** Consumers ask `transcript` for
//!   common shapes (excerpts, messages, stats, context size, model, turn
//!   state), never for lines. Claude and Codex both keep JSON lines, so
//!   both are read through `transcript::Line`; OpenCode keeps a database,
//!   and answers those same functions from it.

pub mod background;
pub mod claude;
pub mod codex;
pub mod codex_gate;
pub mod codex_server;
pub mod install;
pub mod opencode;
pub mod opencode_service;
pub mod remote;
pub mod transcript;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::types::Status;
use transcript::Format;

/// What `rlord mcp` (the overlord's MCP server) reads from its
/// environment: which session is calling (only logged). Where the daemon
/// is never comes from the environment: every overlord config passes
/// `rlord mcp --overlord --socket <path>`. Each agent's wiring is derived from this
/// one list: Codex, which starts the server with a short environment of
/// its own, passes these on (`codex::overlord_args`); OpenCode, whose
/// shared server would hand on whichever pane started it, blanks them
/// (`opencode::overlord_config`).
pub const MCP_ENV: &[&str] = &["RLORD_SESSION_ID"];

/// What marks a process as one rlord session's: its id and its look-up
/// token file. Scrubbed from anything shared between sessions (the
/// daemon, agent servers, commands rlord runs), wherever one is.
pub const PANE_ENV: &[&str] = &["RLORD_SESSION_ID", TOKEN_ENV];

/// The pane env var naming a session's look-up token file (a path, never
/// the token). Its name has no `KEY`, `SECRET` or `TOKEN` in it: Codex's
/// default `shell_environment_policy` drops such variables from the
/// commands it runs, which would hide it from `rlord context`.
pub const TOKEN_ENV: &str = "RLORD_SESSION_LOOKUP_FILE";

/// `cmd` without `PANE_ENV`.
pub fn scrub_pane_env(cmd: &mut std::process::Command) -> &mut std::process::Command {
    for k in PANE_ENV {
        cmd.env_remove(k);
    }
    cmd
}

/// rlord's MCP tools that type into sessions (now or later): with
/// `[overlord] confirm_sends` each asks the user first, on every agent.
pub const SEND_TOOLS: &[&str] = &[
    "send_to_session",
    "compact_session",
    "resume_after_limit",
    "set_auto_resume",
];

/// The arguments for the overlord's `rlord mcp`: the full toolset
/// (`--overlord`; without it the server is read-only), talking to the
/// daemon at `socket`.
pub fn mcp_args(socket: &str) -> Vec<String> {
    vec![
        "mcp".into(),
        "--overlord".into(),
        "--socket".into(),
        socket.into(),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    OpenCode,
}

/// What a hook event does to a session's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Nothing,
    /// The session is now in this status.
    Set(Status),
    /// The agent moved on from being blocked on the user: `waiting_input`
    /// becomes `working`; any other status stays.
    Resume,
}

impl Effect {
    /// The status a session in `current` goes to, if it changes.
    pub fn apply(self, current: Status) -> Option<Status> {
        match self {
            Effect::Set(s) if s != current => Some(s),
            Effect::Resume if current == Status::WaitingInput => Some(Status::Working),
            _ => None,
        }
    }
}

/// What an agent's index of its conversations says about one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indexed {
    /// There is no index to ask.
    NoIndex,
    /// The index doesn't list it (yet).
    NotListed,
    /// A conversation the user drives.
    User,
    /// A sub-agent's own thread.
    SubAgent,
}

/// A new conversation's command, and what is known about it before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub argv: Vec<String>,
    /// The conversation id, when rlord chose it (`Agent::mints_id`). None:
    /// the agent assigns one, bound later from its hooks or its own index.
    pub session_id: Option<String>,
    /// Where its transcript will be written, when that follows from the id.
    pub transcript: Option<PathBuf>,
    /// What should be checked once the conversation exists (see `Deferred`).
    pub deferred: Option<Deferred>,
}

/// How a user fork of a conversation starts (a new session that goes on
/// from a copy of it; see `Agent::fork`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fork {
    /// The agent's own command forks it. `Launch::session_id` is None when
    /// the agent assigns the new id (bound later, as for a launch).
    Native(Launch),
    /// The agent's server makes the fork first (the daemon calls it,
    /// outside the DB lock), then `Agent::open_fork` opens it.
    Server,
}

/// What a launch asked for that the agent's own command line can't carry,
/// to be confirmed once its conversation exists by whatever follows that
/// agent. OpenCode's TUI has no model flag: the launch creates the session
/// with its model through OpenCode's server first; if that step didn't
/// take (no server could be reached), the model is set afterwards, and the
/// session's log says when it couldn't be.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Deferred {
    pub model: String,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::OpenCode];

    pub fn parse(name: &str) -> Option<Agent> {
        Agent::ALL.into_iter().find(|a| a.name() == name.trim())
    }

    /// `parse`, or an error naming the agents there are.
    pub fn named(name: &str) -> Result<Agent> {
        Agent::parse(name).with_context(|| {
            let known: Vec<&str> = Agent::ALL.iter().map(|a| a.name()).collect();
            format!("agent '{name}' isn't supported ({})", known.join(", "))
        })
    }

    /// The name stored on sessions and used in config; also its command.
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::OpenCode => "opencode",
        }
    }

    /// What to call it when talking to the user.
    pub fn label(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::OpenCode => "OpenCode",
        }
    }

    /// Its command can be found (PATH, or the user's login shell).
    pub fn installed(self) -> bool {
        install::resolve(self.name()).is_some()
    }

    pub fn format(self) -> Format {
        match self {
            Agent::Claude => Format::Claude,
            Agent::Codex => Format::Codex,
            Agent::OpenCode => Format::OpenCode,
        }
    }

    // ---- identity ----

    /// rlord chooses the conversation id at launch (so the transcript path
    /// is known from the first second). Otherwise the agent assigns it and
    /// rlord learns it afterwards.
    pub fn mints_id(self) -> bool {
        matches!(self, Agent::Claude | Agent::OpenCode)
    }

    /// Whether a hook event may move a session to another conversation id.
    /// Claude reports the conversation it is writing on every event. Codex
    /// runs sub-agent threads in the same pane, so only a `SessionStart`
    /// (a new or resumed thread) does.
    pub fn adopts_new_id_on(self, event: &str) -> bool {
        match self {
            Agent::Claude => true,
            Agent::Codex => event == "SessionStart",
            // (No hooks: nothing ever reports another id.)
            Agent::OpenCode => false,
        }
    }

    // ---- commands ----

    /// A new conversation in `project`. `extra`: adapter flags that ride in
    /// the session's launch spec.
    pub fn launch(
        self,
        project: &str,
        prompt: Option<&str>,
        model: Option<&str>,
        extra: &[String],
    ) -> Launch {
        match self {
            Agent::Claude => {
                let id = claude::mint_session_id();
                Launch {
                    argv: claude::launch_argv(&id, prompt, model, extra),
                    transcript: Some(claude::transcript_path(project, &id)),
                    session_id: Some(id),
                    deferred: None,
                }
            }
            Agent::Codex => Launch {
                argv: codex::launch_argv(prompt, model, extra),
                session_id: None,
                transcript: None,
                deferred: None,
            },
            Agent::OpenCode => {
                let id = opencode::mint_session_id();
                Launch {
                    argv: opencode::launch_argv(&id, project, model, prompt, extra),
                    transcript: Some(opencode::transcript_path(&id)),
                    session_id: Some(id),
                    deferred: self.deferred(model),
                }
            }
        }
    }

    /// A user fork of conversation `parent`, started in `project` (the
    /// folder the fork's conversation runs in). `model`: only when the
    /// fork should change it (a fork keeps its parent's otherwise).
    pub fn fork(
        self,
        parent: &str,
        project: &str,
        prompt: Option<&str>,
        model: Option<&str>,
        extra: &[String],
    ) -> Fork {
        match self {
            Agent::Claude => {
                // rlord picks the fork's id: `--resume <parent>
                // --fork-session --session-id <new>` starts it on `<new>`,
                // its hooks report `<new>`, and its transcript is written
                // under `<new>` from its first message on (not before:
                // until then a restart forks again, `daemon::fork::pending`).
                // Live check F1, Claude Code 2.1.326.
                let id = Some(claude::mint_session_id());
                Fork::Native(Launch {
                    argv: claude::fork_argv(parent, id.as_deref(), prompt, model, extra),
                    transcript: id.as_deref().map(|i| claude::transcript_path(project, i)),
                    session_id: id,
                    deferred: None,
                })
            }
            Agent::Codex => Fork::Native(Launch {
                argv: codex::fork_argv(parent, prompt, model, extra),
                session_id: None,
                transcript: None,
                deferred: None,
            }),
            Agent::OpenCode => Fork::Server,
        }
    }

    /// Open a fork the agent's server already made (`Fork::Server`): the
    /// conversation `id` exists, with its parent's model unless `model`
    /// asks for another (set once it is open: `Deferred`). None for an
    /// agent whose forks aren't made by a server.
    pub fn open_fork(
        self,
        id: &str,
        prompt: Option<&str>,
        model: Option<&str>,
        extra: &[String],
    ) -> Option<Launch> {
        match self {
            Agent::OpenCode => Some(Launch {
                argv: opencode::open_argv(id, prompt, extra),
                session_id: Some(id.to_string()),
                transcript: Some(opencode::transcript_path(id)),
                deferred: self.deferred(model),
            }),
            Agent::Claude | Agent::Codex => None,
        }
    }

    /// Whether a user fork can start in another folder than its parent's
    /// (a new worktree). OpenCode's server gives a fork its parent's
    /// folder; Claude finds the parent's transcript from another worktree
    /// of the same repo (live check F2).
    pub fn forks_elsewhere(self) -> bool {
        match self {
            // `--resume <parent>` from another worktree (its top, or the
            // parent's subfolder of it) still finds the parent's
            // conversation; the fork's transcript goes under the new
            // folder, and a new worktree of a repo Claude already trusted
            // starts without its folder-trust question (live checks F2,
            // F2b, Claude Code 2.1.326).
            Agent::Claude => true,
            Agent::Codex => true,
            Agent::OpenCode => false,
        }
    }

    /// Add a first prompt to a start's command that has none: the last
    /// argument, as `launch` puts it (OpenCode: `--prompt <text>`).
    pub fn add_first_prompt(self, argv: &mut Vec<String>, prompt: &str) {
        if self == Agent::OpenCode {
            argv.push("--prompt".to_string());
        }
        argv.push(prompt.to_string());
    }

    /// What must be confirmed after a start with `model` (see `Deferred`).
    pub fn deferred(self, model: Option<&str>) -> Option<Deferred> {
        let model = model.map(str::trim).filter(|m| !m.is_empty())?;
        (self == Agent::OpenCode).then(|| Deferred {
            model: model.to_string(),
        })
    }

    /// Continue conversation `id`: the command, and whether it resumes
    /// (false: the conversation was never written, so it starts under the
    /// same id). A session without a bound id can't be resumed.
    pub fn resume(
        self,
        id: Option<&str>,
        trust: &str,
        project: &str,
        model: Option<&str>,
        extra: &[String],
    ) -> Result<(Vec<String>, bool)> {
        match self {
            Agent::Claude => {
                let id = id.context("session has no agent session id; cannot resume")?;
                let argv = claude::resume_argv(id, trust, project, model, extra)?;
                let resumed = argv.iter().any(|a| a == "--resume");
                Ok((argv, resumed))
            }
            Agent::Codex => {
                let Some(id) = id else {
                    bail!(
                        "rlord never learned this session's Codex conversation id, so it can't \
                         resume it (trust rlord's hooks in Codex with /hooks; see `rlord codex \
                         install-hooks`). Start it fresh, or resume it yourself with `codex resume`"
                    );
                };
                if trust == "scavenged" {
                    bail!("refusing to resume a scavenged session id (untrusted attribution)");
                }
                Ok((codex::resume_argv(id, model, extra), true))
            }
            Agent::OpenCode => {
                let id = id.context("session has no agent session id; cannot resume")?;
                if trust == "scavenged" || !opencode::is_session_id(id) {
                    bail!("refusing to resume a session id rlord didn't choose ({id})");
                }
                // Opened as it is, or created anew (see `resume_argv`).
                // Opened, nothing is held to confirm afterwards.
                let has = opencode::exists(&opencode::db_path(), id);
                Ok(opencode::resume_argv(id, has, project, model, extra))
            }
        }
    }

    // ---- hooks ----

    /// (event kind for rlord's log, what it does to the status).
    pub fn map_hook_event(self, event: &str, payload: &Value) -> (&'static str, Effect) {
        match self {
            Agent::Claude => claude::map_hook_event(event, payload),
            Agent::Codex => codex::map_hook_event(event),
            // (No hooks; an event sent by hand changes nothing.)
            Agent::OpenCode => ("hook_other", Effect::Nothing),
        }
    }

    /// rlord follows it through command hooks it installs. False: the
    /// agent has none, and its status comes from another source (OpenCode:
    /// its server's events), with nothing to install.
    pub fn uses_hooks(self) -> bool {
        !self.hook_events().is_empty()
    }

    /// The file the agent reads its hooks from.
    pub fn hooks_file(self) -> PathBuf {
        match self {
            Agent::Claude => claude::config_dir().join("settings.json"),
            Agent::Codex => codex::home().join("hooks.json"),
            // (None are installed there: see `uses_hooks`.)
            Agent::OpenCode => opencode::db_path().with_file_name("hooks.json"),
        }
    }

    /// The hook command rlord installs: `<rlord> hook emit <agent>`.
    pub fn hook_command(self, rlord_bin: &str) -> String {
        format!("{rlord_bin} hook emit {}", self.name())
    }

    /// Merge rlord's hook command into the agent's hooks file (see
    /// `merge_hooks`). Returns whether the file changed.
    pub fn install_hooks(self, rlord_bin: &str) -> Result<bool> {
        self.install_hooks_in(&self.hooks_file(), rlord_bin)
    }

    pub fn install_hooks_in(self, file: &Path, rlord_bin: &str) -> Result<bool> {
        if !self.uses_hooks() {
            return Ok(false);
        }
        merge_hooks(file, &self.hook_command(rlord_bin), self.hook_events())
    }

    /// (event, matcher): every event rlord's hook is installed for.
    pub fn hook_events(self) -> &'static [(&'static str, Option<&'static str>)] {
        match self {
            Agent::Claude => claude::HOOK_EVENTS,
            Agent::Codex => codex::HOOK_EVENTS,
            Agent::OpenCode => &[],
        }
    }

    /// What a compaction writes to this agent's transcript, as raw JSON
    /// (any one is enough). None for OpenCode: its transcript is a
    /// database; its events say.
    pub fn compaction_marks(self) -> &'static [&'static str] {
        match self {
            Agent::Claude => claude::COMPACTION_MARKS,
            Agent::Codex => codex::COMPACTION_MARKS,
            Agent::OpenCode => &[],
        }
    }

    /// What the agent's own index says about conversation `id`: one the
    /// user drives, or a sub-agent's own thread in the same pane. (Claude
    /// keeps no such index: its sub-agents report under the session's id.)
    pub fn indexed(self, id: &str) -> Indexed {
        match self {
            Agent::Claude => Indexed::NoIndex,
            Agent::Codex => codex::thread_kind(&codex::home(), id),
            Agent::OpenCode => Indexed::NoIndex,
        }
    }

    /// What the user must still do after the hooks are installed, if anything.
    pub fn hooks_next_step(self) -> Option<&'static str> {
        match self {
            Agent::Claude | Agent::OpenCode => None,
            Agent::Codex => Some(
                "Codex runs a hook only once you've trusted it. Trust rlord's once:\n\
                 \x20 1. start Codex (any folder): `codex`\n\
                 \x20 2. type `/hooks`\n\
                 \x20 3. review the `rlord hook emit codex` entries and trust them\n\
                 Until then rlord still runs Codex sessions: it finds each conversation in \
                 Codex's own index and reads working / your turn from its transcript (a \
                 little later, and without \"needs you\").",
            ),
        }
    }

    // ---- transcripts ----

    /// Where conversation `id` (started in `project`) is written, if it can
    /// be told. Claude's follows from the two; Codex's is looked up.
    pub fn transcript_path(self, project: &str, id: &str) -> Option<PathBuf> {
        match self {
            Agent::Claude => Some(claude::transcript_path(project, id)),
            Agent::Codex => codex::rollout_of(&codex::home(), id),
            Agent::OpenCode => opencode::is_session_id(id).then(|| opencode::transcript_path(id)),
        }
    }

    /// The directory all of this agent's transcripts live under (OpenCode:
    /// its database, which a conversation's path names as its parent).
    pub fn transcripts_root(self) -> PathBuf {
        match self {
            Agent::Claude => claude::config_dir().join("projects"),
            Agent::Codex => codex::sessions_dir(),
            Agent::OpenCode => opencode::db_path(),
        }
    }

    /// Every transcript of this agent on the machine, with when it was
    /// last written (for searching outside rlord's own sessions too).
    pub fn all_transcripts(self) -> Vec<(SystemTime, PathBuf)> {
        match self {
            Agent::Claude => {
                let mut v = Vec::new();
                for d in std::fs::read_dir(self.transcripts_root())
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                        let p = f.path();
                        if p.extension().is_some_and(|x| x == "jsonl") {
                            let t = f
                                .metadata()
                                .and_then(|m| m.modified())
                                .unwrap_or(SystemTime::UNIX_EPOCH);
                            v.push((t, p));
                        }
                    }
                }
                v
            }
            Agent::Codex => codex::rollouts_in(&self.transcripts_root()),
            Agent::OpenCode => {
                let db = self.transcripts_root();
                opencode::sessions(&db)
                    .into_iter()
                    .map(|(t, id)| (t, db.join(id)))
                    .collect()
            }
        }
    }

    /// The folder a transcript's conversation ran in, as well as it can be
    /// told (Claude: its project directory's name, the path with `/` as
    /// `-`; Codex and OpenCode: the folder itself).
    pub fn transcript_folder(self, transcript: &Path) -> String {
        match self {
            Agent::Claude => transcript
                .parent()
                .and_then(|d| d.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            Agent::Codex => codex::rollout_cwd(transcript).unwrap_or_default(),
            Agent::OpenCode => opencode::locate(transcript)
                .and_then(|(db, id)| opencode::directory(db, id))
                .unwrap_or_default(),
        }
    }

    // ---- what it can't do ----

    /// Remote Control (continuing a session from the agent's app).
    pub fn has_remote_control(self) -> bool {
        matches!(self, Agent::Claude)
    }

    /// rlord tracks its sub-agents.
    pub fn tracks_subagents(self) -> bool {
        matches!(self, Agent::Claude)
    }

    /// Can rlord import its conversations started outside rlord.
    pub fn importable(self) -> bool {
        matches!(self, Agent::Claude | Agent::Codex)
    }

    // ---- its screen ----

    /// Its pane (`screen`, as `capture-pane` gives it) is at its input
    /// prompt: text pasted now, then Enter, becomes a prompt, and doesn't
    /// answer a dialog. A dialog takes Enter as its highlighted choice
    /// (Claude's "Yes, proceed", Codex's "Yes, proceed", OpenCode's "Allow
    /// once"), and the status may not say one is up (a Codex session
    /// without hooks reads as working while it asks).
    ///
    /// - Codex: its composer is the bottom input line (`codex::composer_shown`).
    /// - Claude, OpenCode: no dialog is on screen
    ///   (`claude::dialog_shown`, `opencode::dialog_shown`).
    pub fn at_prompt(self, screen: &str) -> bool {
        match self {
            Agent::Claude => !claude::dialog_shown(screen),
            Agent::Codex => codex::composer_shown(screen),
            Agent::OpenCode => !opencode::dialog_shown(screen),
        }
    }
}

/// The last `n` non-blank lines of a screen, bottom first, without
/// trailing spaces: where an agent draws its input area and its dialogs.
pub fn bottom_lines(screen: &str, n: usize) -> impl Iterator<Item = &str> {
    screen
        .lines()
        .rev()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .take(n)
}

/// The text of `s` drawn without the dim attribute (SGR 2, cleared by 0
/// or 22), however the codes are combined.
pub fn undimmed(s: &str) -> String {
    let mut out = String::new();
    let mut dim = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            let mut params = String::new();
            let mut fin = ' ';
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    fin = c;
                    break;
                }
                params.push(c);
            }
            if fin == 'm' {
                let ps: Vec<&str> = params.split(';').collect();
                let mut i = 0;
                while i < ps.len() {
                    match ps[i] {
                        "" | "0" | "22" => dim = false,
                        "2" => dim = true,
                        // Extended colours carry their own numbers (a 2 or
                        // 0 in an RGB triple isn't an attribute): skip them.
                        "38" | "48" | "58" => {
                            i += match ps.get(i + 1) {
                                Some(&"5") => 2,
                                Some(&"2") => 4,
                                _ => 0,
                            };
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
        } else if !dim {
            out.push(c);
        }
    }
    out
}

/// Drop ANSI escape sequences (CSI: ESC [ … final byte).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` starts with a numbered choice: digits, then `.` (`1. Yes`).
pub fn numbered_choice(text: &str) -> bool {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && text[digits..].starts_with('.')
}

/// The agent a transcript file belongs to (see `Format::of`).
pub fn agent_of(transcript: &Path) -> Agent {
    match Format::of(transcript) {
        Format::Claude => Agent::Claude,
        Format::Codex => Agent::Codex,
        Format::OpenCode => Agent::OpenCode,
    }
}

/// Merge a hook command into an agent's hooks file for each of `events`,
/// preserving everything already there (including other tools' hooks).
/// Claude Code's `settings.json` and Codex's `hooks.json` share the shape:
/// `{"hooks": {"<Event>": [{"matcher"?, "hooks": [{"type": "command", "command": …}]}]}}`.
/// Idempotent; the file as it was is kept once as `<name>.pre-rlord.bak`.
/// Returns true if the file was modified.
pub fn merge_hooks(file: &Path, hook_cmd: &str, events: &[(&str, Option<&str>)]) -> Result<bool> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut root: Value = match std::fs::read_to_string(file) {
        Ok(s) if !s.trim().is_empty() => {
            serde_json::from_str(&s).with_context(|| format!("parsing existing {name}"))?
        }
        _ => json!({}),
    };
    if !root.is_object() {
        bail!("{name} is not a JSON object; refusing to modify");
    }
    let hooks = root
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !hooks.is_object() {
        bail!("{name} 'hooks' is not an object; refusing to modify");
    }
    let mut changed = false;
    for (event, matcher) in events {
        let arr = hooks
            .as_object_mut()
            .unwrap()
            .entry(*event)
            .or_insert_with(|| json!([]));
        if !arr.is_array() {
            bail!("{name} hooks.{event} is not an array; refusing to modify");
        }
        // Our entry is any command of the form `<path> hook emit ...` from a
        // current or former binary name. If it exists with a stale path
        // (moved/renamed binary), fix it in place; otherwise append.
        // ("overlord", the pre-rename binary, also contains "rlord".)
        let is_ours = |h: &Value| {
            h["command"]
                .as_str()
                .is_some_and(|c| c.contains("hook emit") && c.contains("rlord"))
        };
        let mut found = false;
        for entry in arr.as_array_mut().unwrap().iter_mut() {
            if let Some(hs) = entry["hooks"].as_array_mut() {
                for h in hs.iter_mut() {
                    if is_ours(h) {
                        found = true;
                        if h["command"].as_str() != Some(hook_cmd) {
                            h["command"] = json!(hook_cmd);
                            changed = true;
                        }
                    }
                }
            }
        }
        if !found {
            let mut group = json!({"hooks": [{"type": "command", "command": hook_cmd}]});
            // Only for what the matcher names (a tool, a notification type).
            if let Some(m) = matcher {
                group["matcher"] = json!(m);
            }
            arr.as_array_mut().unwrap().push(group);
            changed = true;
        }
    }
    if changed {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let backup = file.with_extension("json.pre-rlord.bak");
        if file.exists() && !backup.exists() {
            std::fs::copy(file, &backup)?;
        }
        let tmp = file.with_extension("json.rlord-tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "\n")?;
        std::fs::rename(&tmp, file)?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_prompt_added_to_a_start_is_where_a_launch_puts_it() {
        let (mut argv, resumed) =
            opencode::resume_argv("ses_x", Some(false), "/r", None, &["--x".into()]);
        assert!(!resumed);
        Agent::OpenCode.add_first_prompt(&mut argv, "read it");
        assert_eq!(
            argv,
            opencode::launch_argv("ses_x", "/r", None, Some("read it"), &["--x".into()])
        );
        let mut argv = codex::launch_argv(None, None, &[]);
        Agent::Codex.add_first_prompt(&mut argv, "read it");
        assert_eq!(argv, codex::launch_argv(Some("read it"), None, &[]));
    }

    #[test]
    fn pane_env_survives_codexs_default_filter() {
        for k in PANE_ENV {
            for word in ["KEY", "SECRET", "TOKEN"] {
                assert!(!k.to_uppercase().contains(word), "{k}");
            }
        }
    }

    #[test]
    fn moving_on_clears_only_needs_you() {
        use Status::*;
        assert_eq!(Effect::Resume.apply(WaitingInput), Some(Working));
        for s in [Working, Idle, Stopped, Starting] {
            assert_eq!(Effect::Resume.apply(s), None);
        }
        assert_eq!(Effect::Set(Idle).apply(Working), Some(Idle));
        assert_eq!(Effect::Set(Idle).apply(Idle), None);
        assert_eq!(Effect::Nothing.apply(WaitingInput), None);
    }

    #[test]
    fn names_round_trip() {
        for a in Agent::ALL {
            assert_eq!(Agent::parse(a.name()), Some(a));
        }
        assert_eq!(Agent::parse("gemini"), None);
        let e = Agent::named("gemini").unwrap_err().to_string();
        assert!(e.contains("claude, codex, opencode"), "{e}");
    }

    #[test]
    fn claude_mints_its_id_and_codex_is_bound_later() {
        let l = Agent::Claude.launch("/src/app", Some("hi"), Some("opus"), &[]);
        let id = l.session_id.clone().expect("minted");
        assert_eq!(
            l.argv,
            ["claude", "--session-id", &id, "--model", "opus", "hi"]
        );
        assert!(l.transcript.unwrap().ends_with(format!("{id}.jsonl")));
        let l = Agent::Codex.launch("/src/app", Some("hi"), None, &[]);
        assert_eq!(l.argv, ["codex", "--no-alt-screen", "hi"]);
        assert_eq!((l.session_id, l.transcript), (None, None));
        assert!(Agent::Claude.mints_id() && !Agent::Codex.mints_id());
    }

    #[test]
    fn opencode_mints_its_id_and_creates_the_session_with_its_model() {
        assert!(Agent::OpenCode.mints_id() && !Agent::OpenCode.uses_hooks());
        let l = Agent::OpenCode.launch("/src/app", Some("hi"), None, &[]);
        let id = l.session_id.clone().expect("minted");
        assert!(opencode::is_session_id(&id));
        // Created through OpenCode's server first, then opened.
        assert_eq!(l.argv[..2], ["sh", "-c"]);
        assert_eq!(l.argv[3], "opencode");
        assert_eq!(l.argv[5..], ["-s", id.as_str(), "--prompt", "hi"]);
        assert_eq!(l.deferred, None);
        // Its transcript is that conversation in OpenCode's database.
        let t = l.transcript.unwrap();
        assert_eq!(opencode::locate(&t).map(|(_, i)| i), Some(id.as_str()));
        assert_eq!(agent_of(&t), Agent::OpenCode);
        assert_eq!(Agent::OpenCode.transcript_path("/src/app", &id), Some(t));
        // With a model: created with it (the prompt still rides along),
        // and noted for a check afterwards.
        let l = Agent::OpenCode.launch("/src/app", Some("hi"), Some("opencode/x-free"), &[]);
        let body: Value = serde_json::from_str(&l.argv[4]).unwrap();
        assert_eq!(
            body["model"],
            json!({"providerID": "opencode", "id": "x-free"})
        );
        assert_eq!(l.argv.last().map(String::as_str), Some("hi"));
        assert_eq!(
            l.deferred,
            Some(Deferred {
                model: "opencode/x-free".into()
            })
        );
        assert_eq!(Agent::Claude.deferred(Some("opus")), None);
        // Resuming a session OpenCode doesn't have starts it under the
        // same id, created with the launch's model; one it has, or one it
        // can't tell about, is opened as it is.
        let m = Some("opencode/x-free");
        let (argv, resumed) = opencode::resume_argv(&id, Some(false), "/src/app", m, &[]);
        assert!(!resumed);
        assert_eq!(argv[..2], ["sh", "-c"]);
        assert_eq!(argv[5..], ["-s", id.as_str()]);
        assert!(argv[4].contains("x-free"));
        for has in [Some(true), None] {
            let (argv, resumed) = opencode::resume_argv(&id, has, "/src/app", m, &[]);
            assert!(resumed);
            assert_eq!(argv, ["opencode", "-s", id.as_str()]);
        }
        // An id rlord didn't mint is refused.
        assert!(Agent::OpenCode
            .resume(Some("--standalone"), "minted", "/src/app", None, &[])
            .is_err());
        assert!(Agent::OpenCode
            .resume(None, "minted", "/src/app", None, &[])
            .is_err());
        // No hooks to install, and no hook event means anything.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hooks.json");
        assert!(!Agent::OpenCode
            .install_hooks_in(&file, "/bin/rlord")
            .unwrap());
        assert!(!file.exists());
        assert_eq!(
            Agent::OpenCode.map_hook_event("Stop", &json!({})),
            ("hook_other", Effect::Nothing)
        );
    }

    #[test]
    fn resume_needs_a_bound_id() {
        let (argv, resumed) = Agent::Codex
            .resume(Some("t-1"), "hook", "/src/app", Some("gpt-6-luna"), &[])
            .unwrap();
        assert_eq!(
            argv,
            [
                "codex",
                "resume",
                "t-1",
                "--no-alt-screen",
                "--model",
                "gpt-6-luna"
            ]
        );
        assert!(resumed);
        let e = Agent::Codex
            .resume(None, "minted", "/src/app", None, &[])
            .unwrap_err()
            .to_string();
        assert!(e.contains("can't") && e.contains("/hooks"), "{e}");
        assert!(Agent::Claude
            .resume(None, "minted", "/src/app", None, &[])
            .is_err());
        // No transcript for this id: Claude starts it under the same id.
        let (argv, resumed) = Agent::Claude
            .resume(Some("u-1"), "minted", "/nonexistent", None, &[])
            .unwrap();
        assert_eq!((argv[1].as_str(), resumed), ("--session-id", false));
    }

    #[test]
    fn only_a_session_start_moves_a_codex_session_to_another_thread() {
        assert!(Agent::Claude.adopts_new_id_on("Stop"));
        assert!(Agent::Codex.adopts_new_id_on("SessionStart"));
        assert!(!Agent::Codex.adopts_new_id_on("Stop"));
    }

    #[test]
    fn hook_install_is_idempotent_and_preserving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"other-tool hook-handler"}]}]}}"#,
        )
        .unwrap();
        assert!(Agent::Claude.install_hooks_in(&path, "/bin/rlord").unwrap());
        assert!(!Agent::Claude.install_hooks_in(&path, "/bin/rlord").unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["model"], "opus"); // untouched
        let stop = v["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2); // the other tool's entry preserved, ours appended
        assert_eq!(
            stop[1]["hooks"][0]["command"],
            "/bin/rlord hook emit claude"
        );
        assert!(v["hooks"]["UserPromptSubmit"].as_array().unwrap().len() == 1);
        // Every tool finishing is heard; a tool starting only when it's the
        // question tool.
        assert!(v["hooks"]["PostToolUse"][0]["matcher"].is_null());
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "AskUserQuestion");
        assert!(path.with_extension("json.pre-rlord.bak").exists());
    }

    #[test]
    fn codex_hooks_go_in_hooks_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hooks.json");
        // No file yet: created, nothing to back up.
        assert!(Agent::Codex.install_hooks_in(&path, "/bin/rlord").unwrap());
        assert!(!path.with_extension("json.pre-rlord.bak").exists());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut events: Vec<&String> = v["hooks"].as_object().unwrap().keys().collect();
        events.sort();
        assert_eq!(
            events,
            [
                "PermissionRequest",
                "PostToolUse",
                "SessionEnd",
                "SessionStart",
                "Stop",
                "UserPromptSubmit"
            ]
        );
        assert_eq!(
            v["hooks"]["SessionStart"][0]["hooks"][0],
            json!({"type": "command", "command": "/bin/rlord hook emit codex"})
        );
        // The binary moved: its entries follow, nothing is added twice.
        assert!(Agent::Codex.install_hooks_in(&path, "/opt/rlord").unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["hooks"]["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(
            v["hooks"]["Stop"][0]["hooks"][0]["command"],
            "/opt/rlord hook emit codex"
        );
        assert!(path.with_extension("json.pre-rlord.bak").exists());
    }
}
