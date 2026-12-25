use std::io::Read;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};

use rlord_core::agents::{transcript, Agent};
use rlord_core::config::Config;
use rlord_core::nav_keys::{self, Profile};
use rlord_core::timefmt::{fmt_ts, rel_age};
use rlord_core::{paths, tmux};
use rlord_daemon::{autostart, client_call, methods, spool_hook_event, Daemon};

mod app_install;
mod relay_cmd;
mod web_install;

#[derive(Parser)]
#[command(
    name = "rlord",
    version,
    about = "Robot Overlord — session management for AI coding agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Interactive session dashboard (the default when no subcommand is given)
    Tui,
    /// Run the daemon in the foreground (normally started on demand, or by launchd)
    Daemon,
    /// Check daemon liveness (never starts one)
    Ping,
    /// Search what sessions said and did: summaries, descriptions, notes and
    /// transcripts (archived sessions too). Every word must appear.
    Search {
        #[arg(required = true)]
        words: Vec<String>,
        /// Also agent conversations (Claude Code, Codex, OpenCode) started outside rlord
        #[arg(long)]
        everywhere: bool,
        /// Sessions to show
        #[arg(long, default_value_t = 8)]
        limit: u64,
        #[arg(long)]
        json: bool,
    },
    /// Read a session's conversation (around a `rlord search` hit's line, or
    /// its last messages): text only, tool output clipped.
    History {
        /// Session (id, prefix or name), or an outside transcript's path
        session: String,
        /// The hit's line (`rlord search` shows it as `:<line>`)
        #[arg(long)]
        around: Option<u64>,
        #[arg(long)]
        json: bool,
    },
    /// List sessions. QUERY uses the search syntax: free words match
    /// name/project/group/tag; `status:needs` (needs you) `status:turn` (your
    /// turn) `status:bg` (waiting on background work) `tag:wip` `proj:x` `agent:x`
    /// `group:x` `sort:user` set filters.
    Ls {
        query: Vec<String>,
        /// Show only archived sessions
        #[arg(long, conflicts_with = "all")]
        archived: bool,
        /// Show live and archived sessions
        #[arg(long)]
        all: bool,
        /// Filter by status (comma-separated: working, needs-you, your-turn,
        /// bg (waiting on background work), limited (stopped on a usage
        /// limit), stopped, error, starting; the stored names waiting_input
        /// and idle work too)
        #[arg(long, value_delimiter = ',')]
        status: Vec<String>,
        /// Filter by tag
        #[arg(long)]
        tag: Option<String>,
        /// Filter by project path substring
        #[arg(long)]
        project: Option<String>,
        /// Filter by name substring
        #[arg(long)]
        name: Option<String>,
        /// Sort: activity (default), user, state, created, name, usage
        #[arg(long, default_value = "updated")]
        sort: String,
        /// Reverse the sort order
        #[arg(long)]
        reverse: bool,
        /// What the USAGE column shows (and `--sort usage` sorts by): turns,
        /// tokens or context (%); default: the list's (the measure last
        /// picked there, else `usage` in config.toml)
        #[arg(long)]
        usage: Option<String>,
        /// Raw JSON output
        #[arg(long)]
        json: bool,
    },
    /// Create and launch a new agent session (defaults from [session] in config)
    New {
        /// First prompt to hand the agent (optional)
        prompt: Vec<String>,
        /// Git repo to work in (default: the repo containing the current
        /// directory, else the configured default_repo)
        #[arg(long, conflicts_with = "project")]
        repo: Option<String>,
        /// Plain folder, no repo/workspace
        #[arg(long)]
        project: Option<String>,
        /// Don't create a dedicated worktree (work directly in the repo)
        #[arg(long)]
        no_workspace: bool,
        /// Branch / workspace name (default: derived from the session name)
        #[arg(long)]
        branch: Option<String>,
        /// Model passed to the agent (default: [session].model, or
        /// codex_model for Codex, opencode_model for OpenCode: provider/model)
        #[arg(long)]
        model: Option<String>,
        /// Coding agent to run: claude, codex or opencode (default: [session].agent)
        #[arg(long)]
        agent: Option<String>,
        /// Display name (default: <repo>-<id suffix>)
        #[arg(long)]
        name: Option<String>,
        /// Attach immediately after launch
        #[arg(long, short = 'a')]
        attach: bool,
    },
    /// Fork a session: a new session that goes on from a copy of its whole
    /// conversation, on the same agent, in the same folder (or a new
    /// worktree). The original is left as it is
    Fork {
        /// The session to fork (id, id prefix, name or name prefix)
        r#ref: String,
        /// What the fork should do first (optional: it opens idle)
        prompt: Vec<String>,
        /// Display name (default: <original>-fork)
        #[arg(long)]
        name: Option<String>,
        /// Another model than the original's (default: the original's)
        #[arg(long)]
        model: Option<String>,
        /// Work in a new worktree branched from the original's last commit
        /// (Claude Code and Codex; uncommitted changes don't come along)
        #[arg(long)]
        worktree: bool,
        /// The new worktree's branch (default: derived from the name)
        #[arg(long, requires = "worktree")]
        branch: Option<String>,
        /// Attach immediately after it starts
        #[arg(long, short = 'a')]
        attach: bool,
        #[arg(long)]
        json: bool,
    },
    /// List git repos rlord has used, most recent first
    Repos,
    /// The latest committed code of a repo, in rlord's read-only tree
    /// (`<repo>/.worktrees/.rlord-latest`): fetches the branch, moves the
    /// tree to its newest commit, prints the path and commit. Anything
    /// edited in the tree is thrown away when it moves.
    Latest {
        /// The repo, or any folder in it (default: the current folder)
        repo: Option<String>,
        /// A branch (default: the default branch); <remote>/<branch> for the remote's
        #[arg(long = "ref")]
        git_ref: Option<String>,
        /// After a "diverged" answer: the side to use (local or remote)
        #[arg(long)]
        prefer: Option<String>,
        /// List the trees rlord keeps
        #[arg(long, conflicts_with_all = ["git_ref", "prefer", "prune"])]
        list: bool,
        /// Remove the tree and rlord's private refs of REPO (default: the
        /// current folder's repo)
        #[arg(long, conflicts_with_all = ["git_ref", "prefer"])]
        prune: bool,
        /// With --prune: every repo rlord keeps a tree or refs for
        #[arg(long, requires = "prune", conflicts_with = "repo")]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Set your code folder (where your repos live and new ones go; the
    /// repo finder scans it) through the overlord: sends it the request,
    /// which it checks and settles with you. Nothing is saved here.
    Setup {
        /// The folder you want (else the current one, or the overlord asks)
        path: Option<String>,
        /// What you want, in your own words ("my code is in ~/ko, also
        /// scan ~/work"); wins over PATH if they disagree
        #[arg(long, short = 'd')]
        describe: Option<String>,
    },
    /// Attach the terminal to a session (ref = id, id prefix, or name)
    Attach {
        r#ref: String,
    },
    /// Restart one agent session, resuming its conversation
    /// (to restart rlord itself: `rlord reset`)
    Restart {
        /// The session (id, id prefix, or name)
        r#ref: Option<String>,
    },
    /// Stop a session (keeps it resumable)
    Stop {
        r#ref: String,
    },
    /// Archive a session (stops it and hides it from the default list)
    Archive {
        r#ref: String,
    },
    /// Bring an archived session back to the live list (stopped, resumable)
    Unarchive {
        r#ref: String,
    },
    /// Rename a session (locks the name against agent-side renames)
    Rename {
        r#ref: String,
        name: String,
    },
    /// Fix where a session lives. Its folder gone (a removed worktree):
    /// `--recreate` puts the worktree back at the same path, `--main`
    /// continues in the repo's main checkout, a path continues there (a
    /// Claude conversation is copied; OpenCode only recreates). Otherwise:
    /// point a Claude session at the folder its conversation lives in
    /// (rlord's record only; without a path, rlord finds it on disk)
    Move {
        r#ref: String,
        path: Option<std::path::PathBuf>,
        /// Put the removed worktree back at the same path (a new branch of
        /// the same name when the branch is gone too)
        #[arg(long, conflicts_with_all = ["path", "main"])]
        recreate: bool,
        /// Continue in the repo's main checkout
        #[arg(long, conflicts_with = "path")]
        main: bool,
        /// Restart it after
        #[arg(long)]
        restart: bool,
    },
    /// Add tags to a session
    Tag {
        r#ref: String,
        tags: Vec<String>,
    },
    /// Remove tags from a session
    Untag {
        r#ref: String,
        tags: Vec<String>,
    },
    /// Pin a session to the top of every list
    Pin {
        r#ref: String,
    },
    Unpin {
        r#ref: String,
    },
    /// Set a session's group path (e.g. `work/backend`)
    Group {
        r#ref: String,
        group: String,
    },
    /// Set a session's description (a short paragraph: what it's doing, where it stands, what's next)
    Describe {
        r#ref: String,
        text: Vec<String>,
    },
    /// Edit a session's notes in $EDITOR (or set them with --set / --file)
    Notes {
        r#ref: String,
        #[arg(long, conflicts_with = "file")]
        set: Option<String>,
        #[arg(long)]
        file: Option<String>,
    },
    /// Remote Control: continue a Claude Code session from the Claude app or
    /// claude.ai. `rlord remote` lists what's connected (and whether this
    /// machine can use it); `rlord remote <session> on|off` turns it on or
    /// off (remembered across restarts).
    Remote {
        r#ref: Option<String>,
        /// on / off
        state: Option<String>,
        /// Restart now even if the session has work going
        #[arg(long, conflicts_with = "when_idle")]
        now: bool,
        /// Restart as soon as its work is done
        #[arg(long)]
        when_idle: bool,
    },
    /// Show everything known about a session
    Show {
        r#ref: String,
    },
    /// The coding agents on this machine (Claude Code, Codex, OpenCode):
    /// installed? rlord's hooks in place? and how to install one that's
    /// missing
    Agents {
        /// (Moved: `rlord subagents <session>`.)
        #[arg(hide = true)]
        r#ref: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the sub-agents a session has spawned
    Subagents {
        r#ref: String,
        #[arg(long)]
        json: bool,
    },
    /// What waits on you, in order: sessions that need you (a permission
    /// prompt or a question), then finished turns you haven't looked at.
    /// The same list the overlord's `attention` tool gives.
    Attention {
        #[command(subcommand)]
        cmd: Option<AttentionCmd>,
        /// At most this many
        #[arg(long, short = 'n', default_value = "20")]
        limit: u64,
        #[arg(long)]
        json: bool,
    },
    /// Show a session's event log
    Log {
        r#ref: String,
        #[arg(long, short = 'n', default_value = "50")]
        limit: i64,
    },
    /// Import agent conversations started outside rlord (found in the
    /// agents' own files). With no IDs, list what could be imported; with
    /// IDs (or unique prefixes), import them as stopped sessions that resume
    /// them. To have the overlord pick, name and group them, ask it to
    /// "import my existing sessions".
    Import {
        /// Conversation ids (or unique prefixes) to import
        ids: Vec<String>,
        /// Only list conversations active within this window (30d, 2w, 12h)
        #[arg(long, default_value = "30d")]
        since: String,
        /// Max conversations to list
        #[arg(long, default_value_t = 50)]
        limit: u64,
        /// Session name (importing a single conversation)
        #[arg(long)]
        name: Option<String>,
        /// Import as archived (history only)
        #[arg(long)]
        archive: bool,
        /// Recreate a removed worktree in its old place (its branch must exist)
        #[arg(long)]
        recreate_worktree: bool,
        /// Raw JSON output
        #[arg(long)]
        json: bool,
    },
    /// Configuration file management
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Manage the tmux navigation key bindings rlord installs
    #[command(subcommand)]
    Tmux(TmuxCmd),
    /// Navigation target of the tmux bindings (invoked by tmux run-shell)
    #[command(hide = true)]
    Nav(NavArgs),
    /// Plumbing invoked by agent hook systems (fast path; never fails loudly)
    #[command(subcommand, hide = true)]
    Hook(HookCmd),
    /// Claude Code integration management
    #[command(subcommand)]
    Claude(AgentCmd),
    /// Codex integration management
    #[command(subcommand)]
    Codex(AgentCmd),
    /// Install rlord's hook handler for every agent that is installed
    /// (Claude Code, Codex): how rlord sees what each session is doing.
    /// (OpenCode needs none: rlord follows its background server.)
    InstallHooks,
    /// The overlord: the session you talk to in order to drive rlord
    #[command(subcommand)]
    Overlord(OverlordCmd),
    /// Pick sessions up when their usage limit resets: each session that
    /// stopped on a usage limit is sent a message ("continue") once the
    /// limit has reset, unless you used it meanwhile. Without sessions:
    /// every limited one. `--cancel` calls scheduled resumes off.
    ResumeAfterLimit {
        /// Sessions (id, prefix or name)
        sessions: Vec<String>,
        /// What to send (default: `[limits] resume_message`)
        #[arg(long, short)]
        message: Option<String>,
        /// Cancel the scheduled resume instead (without sessions: all)
        #[arg(long, conflicts_with = "message")]
        cancel: bool,
        #[arg(long)]
        json: bool,
    },
    /// Compact a session's context, the agent's own way (Claude Code and
    /// Codex: `/compact` typed at its idle prompt; Codex's and OpenCode's
    /// servers: asked there). Only at "your turn" with an empty input.
    Compact {
        /// Session (id, prefix or name)
        session: String,
        /// Work to send once the compaction is done (queued, framed as
        /// the overlord's `send_to_session`)
        #[arg(long)]
        then: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// A Claude session's draft that rlord stashed and couldn't put back
    /// (`⎘` on its row) is dealt with: forget it, so rlord may stash
    /// drafts in that session again. (Seeing the draft back in its box
    /// does the same.)
    StashDismiss {
        /// Session (id, prefix or name)
        session: String,
    },
    /// Install the newest release from GitHub (no compiling), then reset a
    /// running rlord onto it. Same as scripts/update.sh.
    Update {
        /// Release tag to install, e.g. v0.18.0 (default: the newest on the
        /// channel)
        tag: Option<String>,
        /// Reinstall even if already on that version; replace a dev symlink
        #[arg(long)]
        force: bool,
        /// `stable`, or `dev` to include development builds (default:
        /// `[update] channel` in config.toml)
        #[arg(long)]
        channel: Option<String>,
        /// Install nothing: check for a new release now (through the
        /// daemon, with its environment) and say what it found, when, how,
        /// or why it failed. Exits non-zero when the check failed
        #[arg(long, conflicts_with_all = ["tag", "force", "channel"])]
        check: bool,
    },
    /// Unstick rlord: restart the daemon, close overlays, resync session
    /// state, reload rlord's tmux config and key bindings, restart the list.
    /// Agent sessions keep running.
    Reset {
        /// Also kill rlord's whole tmux server and start clean. Every session
        /// stops — none are lost: Enter in the list resumes each one.
        #[arg(long)]
        hard: bool,
        /// Don't ask for confirmation (--hard)
        #[arg(long, short = 'y')]
        yes: bool,
        /// Also re-read every sub-agent transcript from the start (saved read
        /// positions and token totals are recounted)
        #[arg(long)]
        rescan: bool,
    },
    /// MCP server over stdio: read-only look-ups any agent session can
    /// add (`claude mcp add rlord -- rlord mcp`); `--overlord` serves the
    /// full toolset
    Mcp {
        /// Serve every tool (sending to sessions, stopping, renaming, UI
        /// control). Only rlord's overlord config passes it.
        #[arg(long, conflicts_with = "session")]
        overlord: bool,
        /// A worker session's rlord tools (server `rlord_session`),
        /// bound to the session whose token `--token-file` holds. rlord
        /// wires it into the sessions it starts, look-ups pre-approved.
        #[arg(long, requires = "token_file")]
        session: bool,
        /// The session's token file (with `--session`).
        #[arg(long, requires = "session")]
        token_file: Option<std::path::PathBuf>,
        /// The daemon's socket, as the daemon resolved it. The overlord's
        /// MCP config always passes it: an agent may start this server with
        /// another environment (OpenCode's shared server), where the XDG
        /// dirs would name another socket. Given, no daemon is autostarted.
        #[arg(long)]
        socket: Option<std::path::PathBuf>,
    },
    /// The web UI (an opt-in plugin, on 127.0.0.1 only): with no
    /// subcommand, start it and open it in the browser
    Web {
        #[command(subcommand)]
        cmd: Option<WebCmd>,
    },
    /// The Mac app (rlord.app): this Mac's rlord, or a paired computer's,
    /// in a window of its own
    App {
        #[command(subcommand)]
        cmd: AppCmd,
    },
    /// Remote access: your devices reach this machine through one relay,
    /// end to end encrypted (needs the web plugin)
    Relay {
        #[command(subcommand)]
        cmd: relay_cmd::RelayCmd,
    },
    /// Which screen controls a session's pane (this terminal, a browser, a
    /// phone)
    Control {
        #[command(subcommand)]
        cmd: ControlCmd,
    },
    /// A worker session's rlord tools from its shell (agents without
    /// rlord's MCP server): `rlord context help` lists them; `rlord
    /// context <tool> key=value… [--json '{…}']` calls one.
    Context {
        /// The session's token file (default: $RLORD_SESSION_LOOKUP_FILE)
        #[arg(long)]
        token_file: Option<std::path::PathBuf>,
        /// The daemon's socket
        #[arg(long)]
        socket: Option<std::path::PathBuf>,
        /// `help`, or a tool name
        tool: String,
        /// The tool's arguments as a JSON object (for lists and
        /// booleans); key=value pairs are added to it
        #[arg(long)]
        json: Option<String>,
        /// The tool's arguments, as key=value
        args: Vec<String>,
    },
    /// The overlord overlay itself (runs inside the tmux popup)
    #[command(hide = true)]
    Overlay {
        #[arg(long)]
        token: Option<u64>,
        /// A form's request is on its way: show it until delivered.
        #[arg(long)]
        outbox: bool,
        /// The Option-character fallback is on (the daemon works it out)
        #[arg(long)]
        option_chars: bool,
        /// The system's light or dark appearance (the daemon knows it,
        /// sparing the overlay asking on every open)
        #[arg(long, value_parser = ["light", "dark"])]
        appearance: Option<String>,
        /// The terminal (tmux client) it is open on: when that changes
        /// size, the overlay asks to be opened again at it
        #[arg(long)]
        client: Option<String>,
        /// That terminal's size when the popup opened (`WxH`), which tmux
        /// sized it from (default: the first size seen)
        #[arg(long)]
        size: Option<String>,
    },
}

#[derive(Subcommand)]
enum WebCmd {
    /// Start it if needed and print its URL (with the token: keep it private)
    Url {
        /// One JSON object: `{"url", "port", "version"}`, or `{"error",
        /// "installed"}` and a failing exit (the Mac app reads this)
        #[arg(long)]
        json: bool,
    },
    /// Installed or not, running or not, its port, why not
    Status,
    /// Start it (for this daemon run; `[web] enabled = true` starts it
    /// with the daemon)
    Start,
    /// Stop it (open pages lose their connection)
    Stop,
    /// A new token: the old URL stops working and open pages disconnect
    NewToken,
    /// Download and install the plugin for this rlord's version (asks
    /// first); checked against the hash built into rlord
    Install {
        /// Don't ask
        #[arg(long)]
        yes: bool,
        /// Only update a plugin that is already installed; silent
        /// otherwise (update.sh runs this)
        #[arg(long)]
        if_installed: bool,
        /// Take the release files (the tarball and SHA256SUMS) from this
        /// folder instead of downloading them; still checked
        #[arg(long, value_name = "DIR")]
        from: Option<std::path::PathBuf>,
    },
    /// Stop the plugin, delete it and its token, and turn `[web] enabled`
    /// and `[remote] enabled` off; asks before deleting remote access's
    /// keys and paired devices
    Remove,
}

#[derive(Subcommand)]
enum AppCmd {
    /// Download and install the Mac app for this rlord's version into
    /// /Applications (asks first); checked against the release's
    /// SHA256SUMS and the app's Developer ID signature. Homebrew installs
    /// it with `brew install --cask robot-lord/tap/rlord-app` instead
    Install {
        /// Don't ask
        #[arg(long)]
        yes: bool,
        /// Only update an app that is already installed (not Homebrew's);
        /// silent otherwise (update.sh runs this)
        #[arg(long)]
        if_installed: bool,
        /// Take the release files (the .dmg and SHA256SUMS) from this
        /// folder instead of downloading them; still checked
        #[arg(long, value_name = "DIR")]
        from: Option<std::path::PathBuf>,
        /// Install into this folder (default: where it is, else
        /// /Applications; ~/Applications for you alone)
        #[arg(long, value_name = "DIR")]
        dir: Option<std::path::PathBuf>,
    },
}

#[derive(Subcommand)]
enum OverlordCmd {
    /// Open rlord with the overlord shown (starts it if needed)
    Open,
    /// Show the overlord's state and whether its model is the latest
    Status,
    /// Switch the overlord to another model (restarts it; the conversation resumes)
    Model { model: String },
    /// Restart the overlord (resumes its conversation)
    Restart,
    /// Send the overlord a message, as if typed into it (text, or stdin)
    Ask { text: Vec<String> },
    /// Make another agent's overlord the active one: `rlord overlord switch
    /// codex`. Each agent has its own overlord and conversation; the first
    /// switch to one starts it. Without an agent: list them.
    Switch {
        /// claude, codex or opencode
        agent: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Write a commented default config (refuses to overwrite an existing one)
    Init,
    /// Print the config file path
    Path,
    /// Print the effective configuration
    Show,
}

#[derive(Subcommand)]
enum TmuxCmd {
    /// (Re)install the navigation bindings on the current tmux server
    Bind,
    /// Remove the navigation bindings
    Unbind,
    /// Import your tmux config as a profile agent sessions can use (your
    /// prefix, bindings and status bar, per session; the list and the
    /// overlord keep rlord's tmux). Re-run after changing your config.
    Import {
        /// Show what would be imported; change nothing
        #[arg(long)]
        dry_run: bool,
        /// Delete the imported profile
        #[arg(long, conflicts_with = "dry_run")]
        remove: bool,
    },
    /// Show or set whether a session uses your tmux profile
    Profile {
        /// on | off | toggle | default (follow `[tmux] profile`); omit to show
        state: Option<String>,
        /// Session (default: the one you're in)
        #[arg(name = "REF")]
        r#ref: Option<String>,
    },
}

#[derive(clap::Args)]
struct NavArgs {
    /// Pressed as the character Option types (`∂` for ⌥d): the terminal
    /// doesn't send Option as Meta (`tmux::bind_nav_keys`)
    #[arg(long, global = true, hide = true)]
    option_char: bool,
    #[command(subcommand)]
    cmd: NavCmd,
}

#[derive(Subcommand)]
enum NavCmd {
    /// Back to the rlord TUI, or detach when attached from outside tmux
    Home,
    Next,
    Prev,
    /// Toggle the overlord overlay (Alt-O; Option-O on a Mac)
    Overlord,
    /// The overlord, for a key still bound from when it had a second
    /// session (the mastermind): the overlord is one session now
    #[command(hide = true)]
    Mastermind,
}

#[derive(Subcommand)]
enum ControlCmd {
    /// Take over a session a browser or a phone controls: its window
    /// follows this terminal again, and your keys reach it (the take key,
    /// `[tmux] take`, runs this in the session)
    Take {
        /// The session (id, name, or its tmux session; `overlord`)
        session: String,
    },
}

#[derive(Subcommand)]
enum AttentionCmd {
    /// Tell the daemon a terminal moved or changed focus (run by tmux's
    /// client hooks; never starts a daemon)
    #[command(hide = true)]
    Poke,
    /// The shadow run so far against the go/no-go numbers for turning
    /// announcements on (read from rlord's log; changes nothing)
    Report {
        /// Over the last N days
        #[arg(long, default_value = "7")]
        days: i64,
    },
}

#[derive(Subcommand)]
enum HookCmd {
    /// Forward a hook payload from stdin to the daemon
    Emit { agent: String },
}

#[derive(Subcommand)]
enum AgentCmd {
    /// Install rlord's hook handler into the agent's hooks (Claude Code's
    /// settings.json, Codex's hooks.json): how rlord sees what its
    /// sessions are doing
    InstallHooks,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    match Cli::parse().command.unwrap_or(Command::Tui) {
        Command::Tui => {
            let cfg = Config::load()?;
            // The TUI always lives in rlord's own tmux server: that is what
            // lets rlord (and the overlord) move the user between it and
            // agent sessions. From a plain terminal (or the user's own tmux,
            // where this nests) open — or rejoin — its home session.
            if !tmux::inside_rlord() {
                use std::os::unix::process::CommandExt;
                // No way back from a session: refuse here, in the plain
                // terminal, where the message stays readable (what tmux
                // holds is checked inside, once it runs).
                let env = std::env::var("RLORD_TMUX_PROFILE").ok();
                let checked = nav_keys::bind_and_check(&cfg, None, Profile::Read(env.as_deref()));
                if let Some(why) = checked.blocked {
                    anyhow::bail!(why);
                }
                ensure_daemon_current();
                // This run's tmux setup: `RLORD_TMUX_PROFILE=default` shows
                // rlord's own, as a new user gets it; `keys` the user's keys
                // on rlord's look; `imported` all of it (unset: back to
                // config).
                let env = std::env::var("RLORD_TMUX_PROFILE").ok();
                if let Err(e) = call("tmux.profile_mode", json!({"set": true, "env": env})) {
                    eprintln!("rlord: {e:#}");
                }
                tmux::write_conf()?;
                let cmd = format!("exec {} tui", tmux::shell_quote(&methods::rlord_bin()));
                let err = tmux::command()
                    .args(["new-session", "-A", "-s", "rlord", &cmd])
                    .exec();
                return Err(err).context("exec tmux failed");
            }
            let env = std::env::var("RLORD_TMUX_PROFILE").ok();
            let bin = methods::rlord_bin();
            let checked = nav_keys::bind_and_check(&cfg, Some(&bin), Profile::Read(env.as_deref()));
            if let Some(why) = checked.blocked {
                // Before the list takes the screen: the user reads it here,
                // in rlord's tmux, then this session ends.
                eprintln!("rlord: {why}\n\nPress Enter to close rlord.");
                let _ = std::io::stdin().read_line(&mut String::new());
                anyhow::bail!(why);
            }
            rlord_tui::run(cfg, checked.warnings.into_iter().next())
        }
        Command::Config(ConfigCmd::Init) => {
            let path = paths::config_path();
            // (Under the writers' lock, as every config.toml write.)
            Config::init_at(&path)?;
            println!("wrote {}", path.display());
            Ok(())
        }
        Command::Import {
            ids,
            since,
            limit,
            name,
            archive,
            recreate_worktree,
            json,
        } => import_cmd(ids, &since, limit, name, archive, recreate_worktree, json),
        Command::Config(ConfigCmd::Path) => {
            println!("{}", paths::config_path().display());
            Ok(())
        }
        Command::Config(ConfigCmd::Show) => {
            print!("{}", toml::to_string_pretty(&Config::load()?)?);
            Ok(())
        }
        Command::Tmux(TmuxCmd::Bind) => {
            let cfg = Config::load()?;
            let env = std::env::var("RLORD_TMUX_PROFILE").ok();
            let bin = methods::rlord_bin();
            let checked = nav_keys::bind_and_check(&cfg, Some(&bin), Profile::Read(env.as_deref()));
            if checked.no_server {
                anyhow::bail!(
                    "rlord's tmux server isn't running: nothing to bind on (start rlord first)"
                );
            }
            for (k, v) in cfg.tmux.bindings() {
                match checked.conflicts.iter().find(|c| c.key == k) {
                    Some(c) if c.rejected => {
                        println!("{k:<6} REJECTED by tmux: {}", c.bound_to)
                    }
                    Some(c) => println!("{k:<6} SKIPPED — already bound to: {}", c.bound_to),
                    None => println!("{k:<6} → rlord nav {v}"),
                }
            }
            // (Including a back key that is off or held: say why.)
            for m in checked.messages() {
                println!("{m}");
            }
            if checked.blocked.is_some() {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Tmux(TmuxCmd::Import { dry_run, remove }) => tmux_import(dry_run, remove),
        Command::Tmux(TmuxCmd::Profile { state, r#ref }) => tmux_profile_cmd(state, r#ref),
        Command::Tmux(TmuxCmd::Unbind) => {
            let cfg = Config::load()?;
            tmux::unbind_nav_keys(&cfg.tmux.bindings())?;
            println!("navigation bindings removed");
            Ok(())
        }
        Command::Nav(nav) => {
            // The terminal the key was pressed on, before the nav moves it.
            let client = nav.option_char.then(tmux::current_client).flatten();
            let r = match nav.cmd {
                NavCmd::Home => nav_home(),
                NavCmd::Next => nav_step(1),
                NavCmd::Prev => nav_step(-1),
                NavCmd::Overlord | NavCmd::Mastermind => {
                    if let Err(e) = nav_overlord() {
                        let _ = tmux::display_message(&format!("rlord: {e:#}"));
                    }
                    Ok(())
                }
            };
            if let Some(client) = client {
                option_char_notice(&client);
            }
            r
        }
        Command::Mcp {
            overlord,
            session,
            token_file,
            socket,
        } => {
            let mode = match (session, token_file) {
                (true, Some(t)) => McpMode::Session(t),
                _ if overlord => McpMode::Overlord,
                _ => McpMode::ReadOnly,
            };
            mcp_stdio(mode, socket)
        }
        Command::Context {
            token_file,
            socket,
            tool,
            json,
            args,
        } => context_cli(token_file, socket, &tool, json.as_deref(), &args),
        Command::Update { check: true, .. } => update_check(),
        Command::Update {
            tag,
            force,
            channel,
            check: false,
        } => update(tag, force, channel),
        Command::Reset { hard, yes, rescan } => reset(hard, yes, rescan),
        Command::Overlay {
            token,
            outbox,
            option_chars,
            appearance,
            client,
            size,
        } => rlord_tui::run_overlay(
            token,
            outbox,
            option_chars,
            appearance.map(|a| a == "dark"),
            client,
            size.as_deref().and_then(tmux::parse_size),
        ),
        Command::Web { cmd } => web_cmd(cmd),
        Command::App {
            cmd:
                AppCmd::Install {
                    yes,
                    if_installed,
                    from,
                    dir,
                },
        } => {
            let abs = |d: Option<std::path::PathBuf>| d.map(std::path::absolute).transpose();
            app_install::install(&app_install::Install {
                yes,
                if_installed,
                from: abs(from)?,
                dir: abs(dir)?,
            })
        }
        Command::Relay { cmd } => relay_cmd::run(cmd, call),
        Command::Control {
            cmd: ControlCmd::Take { session },
        } => {
            let r = call("control.take", json!({"target": session}));
            // From the take key (tmux's run-shell, no terminal of its
            // own): said on the status line, never printed into the pane.
            if tmux::inside_rlord() && !std::io::IsTerminal::is_terminal(&std::io::stdout()) {
                if let Err(e) = r {
                    let _ = tmux::display_message(&format!("rlord: {e:#}"));
                }
                return Ok(());
            }
            r?;
            println!("this terminal controls {session} now");
            Ok(())
        }
        Command::Overlord(OverlordCmd::Open) => {
            if tmux::inside_rlord() {
                nav_overlord()
            } else {
                // Not in tmux: the overlay needs a tmux terminal to pop up
                // over, so start (or rejoin) rlord there first.
                eprintln!(
                    "rlord: run `rlord`, then press {}-O (or c)",
                    rlord_core::keys::alt_name()
                );
                Ok(())
            }
        }
        Command::Overlord(OverlordCmd::Status) => {
            let st = call("overlord.status", json!({}))?;
            if st["exists"] != true {
                println!(
                    "no overlord yet — `rlord overlord open` (or start `rlord`) creates one ({} / {})",
                    st["default_agent"].as_str().unwrap_or("?"),
                    st["default_model"].as_str().unwrap_or("?")
                );
                return Ok(());
            }
            let f = &st["freshness"];
            println!(
                "overlord {} · {} · model {} (running: {})",
                st["status"].as_str().unwrap_or("?"),
                st["agent"].as_str().unwrap_or("?"),
                st["model"].as_str().unwrap_or("(agent default)"),
                st["observed_model"].as_str().unwrap_or("not yet observed"),
            );
            if f["outdated"] == true {
                println!(
                    "  OUTDATED: {} — `rlord overlord model {}`",
                    f["note"].as_str().unwrap_or(""),
                    f["suggest"].as_str().unwrap_or("?")
                );
            } else if let Some(n) = f["note"].as_str() {
                println!("  note: {n}");
            } else if let Some(l) = f["latest"].as_str() {
                println!(
                    "  up to date (latest {} is {l})",
                    f["family"].as_str().unwrap_or("")
                );
            }
            Ok(())
        }
        Command::Overlord(OverlordCmd::Model { model }) => {
            let s = call("overlord.set_model", json!({"model": model}))?;
            println!(
                "overlord now on {} (restarted; conversation resumed)",
                s["model"].as_str().unwrap_or("the agent default")
            );
            Ok(())
        }
        Command::Overlord(OverlordCmd::Restart) => {
            let s = call("overlord.ensure", json!({}))?;
            call("session.restart", json!({"ref": s["id"]}))?;
            println!("overlord restarted");
            Ok(())
        }
        Command::Overlord(OverlordCmd::Ask { text }) => {
            let text = if text.is_empty() {
                let mut buf = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut buf)?;
                buf
            } else {
                text.join(" ")
            };
            call("overlord.ask", json!({"text": text}))?;
            println!(
                "sent to the overlord ({}-O to see it)",
                rlord_core::keys::alt_name()
            );
            Ok(())
        }
        Command::Overlord(OverlordCmd::Switch { agent }) => {
            let Some(agent) = agent else {
                let st = call("overlord.status", json!({}))?;
                for o in st["overlords"].as_array().into_iter().flatten() {
                    let state = match (
                        o["installed"] == true,
                        o["exists"] == true,
                        o["running"] == true,
                    ) {
                        (false, _, _) => "not installed",
                        (_, false, _) => "not started yet",
                        (_, _, true) => "running",
                        _ => "stopped",
                    };
                    println!(
                        "{} {:<9} {state}",
                        if o["active"] == true { "*" } else { " " },
                        o["agent"].as_str().unwrap_or("?"),
                    );
                }
                println!("switch with `rlord overlord switch <agent>` (* is the active one)");
                return Ok(());
            };
            let s = call("overlord.switch", json!({"agent": agent}))?;
            let agent = s["agent"].as_str().unwrap_or(&agent);
            println!(
                "{}",
                match (s["switched"] == true, s["created"] == true) {
                    (false, _) => format!("the overlord is already on {agent}"),
                    (true, true) => format!("the overlord is now on {agent} (a new one, started)"),
                    (true, false) =>
                        format!("the overlord is now on {agent} (its conversation as you left it)"),
                }
            );
            Ok(())
        }
        Command::Compact {
            session,
            then,
            json,
        } => {
            let r = call("session.compact", json!({"ref": session, "then": then}))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
                return Ok(());
            }
            let name = r["session"].as_str().unwrap_or("?");
            let pct = match r["context_pct_before"].as_u64() {
                Some(p) => format!(" (context {p}% full)"),
                None => String::new(),
            };
            match r["via"].as_str() {
                Some("already") => println!("{name}: already compacting"),
                _ => println!("{name}: compacting{pct}"),
            }
            if r["then"].is_string() {
                println!("{name}: the work goes once it is done");
            }
            if let Some(w) = r["warning"].as_str() {
                eprintln!("{name}: warning: {w}");
            }
            Ok(())
        }
        Command::StashDismiss { session } => {
            let r = call("session.stash_dismiss", json!({"ref": session}))?;
            let name = r["session"].as_str().unwrap_or("?");
            if r["dismissed"] == true {
                println!("{name}: stashed draft dismissed");
            } else {
                println!("{name}: no stashed draft of rlord's");
            }
            Ok(())
        }
        Command::ResumeAfterLimit {
            sessions,
            message,
            cancel,
            json,
        } => {
            let mut p = json!({});
            if cancel {
                p["cancel"] = json!(true);
            }
            if !sessions.is_empty() {
                p["sessions"] = json!(sessions);
            }
            if let Some(m) = message {
                p["message"] = json!(m);
            }
            let r = call("limits.resume", p)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
                return Ok(());
            }
            for s in r["cancelled"].as_array().into_iter().flatten() {
                println!("{}: resume cancelled", s.as_str().unwrap_or("?"));
            }
            for s in r["scheduled"].as_array().into_iter().flatten() {
                println!(
                    "{}: \"{}\" at {}",
                    s["session"].as_str().unwrap_or("?"),
                    r["message"].as_str().unwrap_or(""),
                    s["at"].as_str().unwrap_or("?")
                );
            }
            for s in r["skipped"].as_array().into_iter().flatten() {
                println!(
                    "{}: skipped ({})",
                    s["session"].as_str().unwrap_or("?"),
                    s["why"].as_str().unwrap_or("")
                );
            }
            if let Some(n) = r["note"].as_str() {
                println!("{n}");
            }
            Ok(())
        }
        Command::Daemon => run_daemon(),
        Command::Ping => {
            let r = client_call(&paths::socket_path(), "ping", Value::Null)?;
            println!(
                "pong (daemon v{})",
                r.get("version").and_then(Value::as_str).unwrap_or("?")
            );
            Ok(())
        }
        Command::Search {
            words,
            everywhere,
            limit,
            json,
        } => {
            let v = call(
                "history.search",
                json!({"query": words.join(" "), "scope": if everywhere { "all" } else { "rlord" },
                       "limit": limit}),
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            print_search(&v);
            Ok(())
        }
        Command::History {
            session,
            around,
            json,
        } => {
            let mut p = if session.ends_with(".jsonl") {
                json!({"transcript": session})
            } else {
                json!({"session": session})
            };
            if let Some(l) = around {
                p["line"] = json!(l);
            }
            let v = call("history.read", p)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            for m in v["messages"].as_array().into_iter().flatten() {
                println!(
                    "── {} :{}  {}",
                    m["who"].as_str().unwrap_or(""),
                    m["line"],
                    m["at"].as_str().unwrap_or("")
                );
                println!("{}\n", m["text"].as_str().unwrap_or(""));
            }
            Ok(())
        }
        Command::Ls {
            query,
            archived,
            all,
            status,
            tag,
            project,
            name,
            sort,
            reverse,
            usage,
            json,
        } => {
            // Unasked, the daemon picks (the list's saved measure, else
            // config) and says which it used.
            let usage = usage
                .map(|u| {
                    rlord_core::usage::UsageMetric::parse(&u)
                        .with_context(|| format!("unknown usage '{u}' (turns|tokens|context)"))
                })
                .transpose()?;
            let archived_mode = if archived {
                "only"
            } else if all {
                "all"
            } else {
                "live"
            };
            let mut q = rlord_core::db::SessionQuery {
                status: status
                    .iter()
                    .map(|s| rlord_core::db::normalize_status(s))
                    .collect(),
                tag,
                project,
                name,
                sort: rlord_core::db::SortMode::parse(&sort)
                    .with_context(|| format!("unknown sort '{sort}'"))?,
                reverse,
                ..Default::default()
            };
            q.apply_search_text(&query.join(" "));
            let mut params = json!({
                "archived": archived_mode, "status": q.status, "tag": q.tag,
                "agent": q.agent, "project": q.project, "name": q.name,
                "group": q.group, "search": q.search, "sort": q.sort.label(),
                "reverse": q.reverse, "folder_gone": q.folder_gone,
            });
            if let Some(u) = usage {
                params["usage"] = json!(u.label());
            }
            let r = call("session.list", params)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                // The measure the daemon used (an empty list: any).
                let used = r[0]["usage_metric"]
                    .as_str()
                    .and_then(rlord_core::usage::UsageMetric::parse)
                    .or(usage)
                    .unwrap_or_default();
                print_session_table(&r, used);
            }
            Ok(())
        }
        Command::New {
            prompt,
            repo,
            project,
            no_workspace,
            branch,
            model,
            agent,
            name,
            attach,
        } => {
            let prompt = if prompt.is_empty() {
                None
            } else {
                Some(prompt.join(" "))
            };
            // No location given: the repo around cwd, else a plain cwd folder
            // when no default_repo is configured (the daemon applies that).
            let (repo, project) = match (repo, project) {
                (None, None) => {
                    let cwd = std::env::current_dir()?.to_string_lossy().into_owned();
                    match rlord_core::git::main_repo_root(&cwd) {
                        Some(root) => (Some(root), None),
                        None if Config::load()?.session.default_repo_path().is_some() => {
                            (None, None)
                        }
                        None => (None, Some(cwd)),
                    }
                }
                other => other,
            };
            let r = call(
                "session.new",
                json!({
                    "repo": repo, "project": project, "name": name, "prompt": prompt,
                    "branch": branch, "model": model, "agent": agent,
                    "workspace": if no_workspace { Some(false) } else { None },
                }),
            )?;
            let id = r["id"].as_str().unwrap_or("?");
            match r["workspace_path"].as_str() {
                Some(ws) => println!(
                    "launched {} ({}) in workspace {} [{}]",
                    r["name"].as_str().unwrap_or("?"),
                    id,
                    ws,
                    r["branch"].as_str().unwrap_or("?")
                ),
                None => println!("launched {} ({})", r["name"].as_str().unwrap_or("?"), id),
            }
            if attach {
                attach_tmux(r["tmux_session"].as_str().context("no tmux session")?)?;
            }
            Ok(())
        }
        Command::Fork {
            r#ref,
            prompt,
            name,
            model,
            worktree,
            branch,
            attach,
            json,
        } => {
            let prompt = (!prompt.is_empty()).then(|| prompt.join(" "));
            let r = call(
                "session.fork",
                json!({"ref": r#ref, "prompt": prompt, "name": name, "model": model,
                       "workspace": worktree, "branch": branch}),
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print!("{}", fork_lines(&r));
            }
            if attach {
                attach_tmux(r["tmux_session"].as_str().context("no tmux session")?)?;
            }
            Ok(())
        }
        Command::Setup { path, describe } => setup_cmd(path, describe),
        Command::Repos => {
            let r = call("repo.list", Value::Null)?;
            for repo in r.as_array().map(|v| v.as_slice()).unwrap_or_default() {
                println!(
                    "{} {:<6} {}",
                    if repo["default"].as_bool().unwrap_or(false) {
                        "*"
                    } else {
                        " "
                    },
                    rel_age(repo["last_used_at"].as_i64()),
                    repo["path"].as_str().unwrap_or("?")
                );
            }
            Ok(())
        }
        Command::Latest {
            repo,
            git_ref,
            prefer,
            list,
            prune,
            all,
            json,
        } => {
            let prune = prune.then_some(all);
            latest_cmd(repo, git_ref, prefer, list, prune, json).map(drop)
        }
        Command::Attach { r#ref } => {
            let s = call("session.get", json!({"ref": r#ref}))?;
            let tmux_name = s["tmux_session"]
                .as_str()
                .context("session has no tmux session")?;
            if s["status"] == "stopped" {
                anyhow::bail!(
                    "session is stopped; `rlord restart {}` first",
                    s["id"].as_str().unwrap_or("?")
                );
            }
            attach_tmux(tmux_name)
        }
        Command::Restart { r#ref } => {
            let Some(r#ref) = r#ref else {
                anyhow::bail!(
                    "`rlord restart <session>` restarts one agent session; \
                     to restart rlord itself use `rlord reset` (or `rlord reset --hard`)"
                );
            };
            let r = match call("session.restart", json!({"ref": r#ref})) {
                Ok(r) => r,
                Err(e) => return Err(with_recovery_lines(e)),
            };
            println!(
                "restarted {} ({}) — status {}",
                r["name"].as_str().unwrap_or("?"),
                r["id"].as_str().unwrap_or("?"),
                r["status"].as_str().unwrap_or("?")
            );
            Ok(())
        }
        Command::Stop { r#ref } => {
            let r = call("session.stop", json!({"ref": r#ref}))?;
            println!("stopped {}", r["stopped"].as_str().unwrap_or("?"));
            print_turn(&r);
            Ok(())
        }
        Command::Archive { r#ref } => {
            let r = call("session.archive", json!({"ref": r#ref}))?;
            println!("archived {}", r["archived"].as_str().unwrap_or("?"));
            print_turn(&r);
            Ok(())
        }
        Command::Unarchive { r#ref } => {
            let r = call("session.unarchive", json!({"ref": r#ref}))?;
            println!("unarchived {}", r["unarchived"].as_str().unwrap_or("?"));
            Ok(())
        }
        Command::Rename { r#ref, name } => {
            let r = call("session.rename", json!({"ref": r#ref, "name": name}))?;
            println!(
                "renamed {} → {}",
                r["renamed"].as_str().unwrap_or("?"),
                name
            );
            Ok(())
        }
        Command::Move {
            r#ref,
            path,
            recreate,
            main,
            restart,
        } => {
            let path = path
                .map(std::path::absolute)
                .transpose()?
                .map(|p| p.to_string_lossy().into_owned());
            let how = match (recreate, main) {
                (_, true) => Some("main"),
                (true, _) => {
                    let s = call("session.get", json!({"ref": r#ref, "recovery": true}))?;
                    Some(recreate_how(&r#ref, &s)?)
                }
                _ => None,
            };
            let r = call("session.move", move_params(&r#ref, path.as_deref(), how))?;
            let g = |k: &str| r[k].as_str().unwrap_or("-").to_string();
            let restart_ref = restart_after_move(restart, &r#ref, &r);
            if r["already"] == true {
                println!("{} is already at {}: nothing changed", g("name"), g("to"));
            } else {
                println!(
                    "moved {}: {} → {} (branch {})",
                    g("name"),
                    g("from"),
                    g("to"),
                    g("branch")
                );
                match r["conversation"].as_str() {
                    Some("none") => {
                        println!("no conversation of it there yet: its next start begins a new one")
                    }
                    Some("copied") => println!(
                    "its conversation was copied there (the original stays): a restart resumes it"
                ),
                    _ => println!("its conversation is there: a restart resumes it"),
                }
            }
            if let Some(r) = restart_ref {
                let r = call("session.restart", json!({"ref": r})).map_err(with_recovery_lines)?;
                println!("restarted {}", r["name"].as_str().unwrap_or("?"));
            }
            Ok(())
        }
        Command::Tag { r#ref, tags } => {
            let r = call("session.tag", json!({"ref": r#ref, "add": tags}))?;
            println!("tags: {}", tags_of(&r));
            Ok(())
        }
        Command::Untag { r#ref, tags } => {
            let r = call("session.tag", json!({"ref": r#ref, "remove": tags}))?;
            println!("tags: {}", tags_of(&r));
            Ok(())
        }
        Command::Pin { r#ref } => {
            call("session.pin", json!({"ref": r#ref, "pinned": true}))?;
            println!("pinned");
            Ok(())
        }
        Command::Unpin { r#ref } => {
            call("session.pin", json!({"ref": r#ref, "pinned": false}))?;
            println!("unpinned");
            Ok(())
        }
        Command::Group { r#ref, group } => {
            call("session.group", json!({"ref": r#ref, "group": group}))?;
            println!("group set to {group}");
            Ok(())
        }
        Command::Describe { r#ref, text } => {
            let text = text.join(" ");
            call(
                "session.describe",
                json!({"ref": r#ref, "description": text}),
            )?;
            println!("description set");
            Ok(())
        }
        Command::Notes { r#ref, set, file } => {
            let s = call("session.get", json!({"ref": r#ref}))?;
            let id = s["id"].as_str().unwrap_or("").to_string();
            let notes = match (set, file) {
                (Some(t), _) => t,
                (None, Some(f)) => std::fs::read_to_string(f)?,
                (None, None) => {
                    let current = s["notes"].as_str().unwrap_or("").to_string();
                    let path = std::env::temp_dir().join(format!("rlord-notes-{id}.md"));
                    std::fs::write(&path, &current)?;
                    let editor = std::env::var("VISUAL")
                        .or_else(|_| std::env::var("EDITOR"))
                        .unwrap_or_else(|_| "vi".into());
                    let st = std::process::Command::new("sh")
                        .arg("-c")
                        .arg(format!("{editor} \"$1\""))
                        .arg("rlord")
                        .arg(&path)
                        .status()?;
                    if !st.success() {
                        anyhow::bail!("editor exited with {st}; notes not saved");
                    }
                    let new = std::fs::read_to_string(&path)?;
                    let _ = std::fs::remove_file(&path);
                    new
                }
            };
            call("session.notes", json!({"ref": id, "notes": notes}))?;
            println!("notes saved");
            Ok(())
        }
        Command::Agents {
            r#ref: Some(r),
            json,
        }
        | Command::Subagents { r#ref: r, json } => {
            // (`rlord agents <session>` was this before `rlord agents`
            // listed the coding agents.)
            if std::env::args().nth(1).as_deref() == Some("agents") {
                eprintln!("note: sub-agents moved to `rlord subagents {r}`");
            }
            let r = call("session.subagents", json!({"ref": r}))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print_agents(&r);
            }
            Ok(())
        }
        Command::Agents { r#ref: None, json } => {
            // Asked of the daemon: its PATH is the one sessions launch with.
            let r = call("agents.list", json!({}))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print_coding_agents(&r);
            }
            Ok(())
        }
        Command::Remote {
            r#ref,
            state,
            now,
            when_idle,
        } => {
            let print = |name: &str, r: &Value| {
                let st = r["state"].as_str().unwrap_or("off");
                let extra = r["url"]
                    .as_str()
                    .or(r["reason"].as_str())
                    .map(|x| format!("  {x}"))
                    .unwrap_or_default();
                println!("{name:<28} {st}{extra}");
            };
            let avail = |a: &Value| {
                if a["available"] == false {
                    println!(
                        "Remote Control isn't available here: {}",
                        a["reason"].as_str().unwrap_or("unknown")
                    );
                } else if let Some(n) = a["note"].as_str() {
                    println!("note: {n}");
                }
            };
            match (r#ref, state.as_deref()) {
                (Some(r), Some(s @ ("on" | "off"))) => {
                    let restart = if now {
                        json!("now")
                    } else if when_idle {
                        json!("when_idle")
                    } else {
                        Value::Null
                    };
                    let v = call(
                        "remote.set",
                        json!({"ref": r, "on": s == "on", "restart": restart}),
                    )?;
                    if v["needs_confirm"] == true {
                        let why: Vec<&str> = v["work_going"]
                            .as_array()
                            .map(|a| a.iter().filter_map(Value::as_str).collect())
                            .unwrap_or_default();
                        println!(
                            "{} has work going: {}. Restarting it would interrupt that.",
                            v["name"].as_str().unwrap_or("it"),
                            why.join("; ")
                        );
                        println!("Run again with --now, or --when-idle to restart once it's done.");
                        return Ok(());
                    }
                    print(v["name"].as_str().unwrap_or("?"), &v["remote"]);
                    if let Some(n) = v["note"].as_str().filter(|n| !n.is_empty()) {
                        println!("{n}");
                    }
                }
                (_, Some(other)) => {
                    anyhow::bail!("usage: rlord remote [session] [on|off] (got '{other}')")
                }
                (r, None) => {
                    let v = call("remote.status", json!({"ref": r, "force": true}))?;
                    avail(&v["availability"]);
                    match v["sessions"].as_array() {
                        Some(list) if list.is_empty() => {
                            println!("no session has Remote Control on")
                        }
                        Some(list) => {
                            for x in list {
                                print(x["name"].as_str().unwrap_or("?"), &x["remote"]);
                            }
                        }
                        None => print(v["name"].as_str().unwrap_or("?"), &v["remote"]),
                    }
                }
            }
            Ok(())
        }
        Command::Show { r#ref } => {
            let s = call("session.get", json!({"ref": r#ref}))?;
            let g = |k: &str| s[k].as_str().unwrap_or("-").to_string();
            let t = |k: &str| {
                s[k].as_i64()
                    .map(|v| format!("{} ({})", fmt_ts(v), rel_age(Some(v))))
                    .unwrap_or_else(|| "-".into())
            };
            println!("{} ({})", g("name"), g("id"));
            println!("  agent      {} · model {}", g("agent"), g("model"));
            // The status as the list shows it, every symbol in words.
            let lines =
                rlord_tui::statustext::describe(&s, false, usize::MAX, rlord_core::types::now_ms());
            for l in &lines {
                println!("  {:<10} {}", l.label, l.plain());
            }
            println!("  repo       {}  branch {}", g("repo_path"), g("branch"));
            println!("  dir        {}", g("project_path"));
            println!("  created    {}", t("created_at"));
            println!("  user msg   {}", t("last_user_msg_at"));
            println!("  rlord msg  {}", t("last_rlord_msg_at"));
            println!("  agent msg  {}", t("last_agent_msg_at"));
            println!("  state      {}", t("last_state_change_at"));
            println!("  tags       {}   group {}", tags_of(&s), g("group_path"));
            println!("  desc       {}", g("description"));
            print!("{}", lineage_lines(&s));
            let notes = s["notes"].as_str().unwrap_or("");
            if !notes.is_empty() {
                println!("  notes");
                for l in notes.lines() {
                    println!("    {l}");
                }
            }
            let agents = call("session.subagents", json!({"ref": g("id")}))?;
            if agents.as_array().is_some_and(|a| !a.is_empty()) {
                println!("  agents");
                print_agents(&agents);
            }
            Ok(())
        }
        Command::Attention {
            cmd: Some(AttentionCmd::Poke),
            ..
        } => {
            // (Best effort: no daemon, nobody to tell.)
            let _ = call_running("attention.poke", json!({}));
            Ok(())
        }
        Command::Attention {
            cmd: Some(AttentionCmd::Report { days }),
            ..
        } => {
            let r = call("attention.report", json!({"days": days}))?;
            print!("{}", r["text"].as_str().unwrap_or(""));
            Ok(())
        }
        Command::Attention {
            cmd: None,
            limit,
            json,
        } => {
            let r = call("attention.list", json!({"limit": limit}))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print!("{}", attention_text(&r));
            }
            Ok(())
        }
        Command::Log { r#ref, limit } => {
            let r = call("session.log", json!({"ref": r#ref, "limit": limit}))?;
            for e in r.as_array().map(|v| v.as_slice()).unwrap_or_default() {
                println!(
                    "{}  {:<22} {}",
                    fmt_ts(e["ts"].as_i64().unwrap_or(0)),
                    e["kind"].as_str().unwrap_or("?"),
                    compact(&e["payload"])
                );
            }
            Ok(())
        }
        Command::Hook(HookCmd::Emit { agent }) => hook_emit(&agent),
        Command::Claude(AgentCmd::InstallHooks) => install_hooks(&[Agent::Claude]),
        Command::Codex(AgentCmd::InstallHooks) => install_hooks(&[Agent::Codex]),
        Command::InstallHooks => {
            // (OpenCode has no hooks: rlord follows its server's events.)
            let found: Vec<Agent> = Agent::ALL
                .into_iter()
                .filter(|a| a.uses_hooks() && a.installed())
                .collect();
            if found.is_empty() {
                anyhow::bail!("neither `claude` nor `codex` is on PATH: `rlord agents` shows how to install one");
            }
            install_hooks(&found)
        }
    }
}

/// Merge rlord's hook command into each agent's hooks file, and say what
/// the user still has to do (Codex: trust them).
fn install_hooks(agents: &[Agent]) -> Result<()> {
    let bin = methods::rlord_bin();
    for (i, agent) in agents.iter().enumerate() {
        let changed = agent.install_hooks(&bin)?;
        if agents.len() > 1 {
            if i > 0 {
                println!();
            }
            println!("{}:", agent.label());
        }
        println!(
            "{} ({})",
            if changed {
                "hooks installed"
            } else {
                "hooks already installed"
            },
            agent.hooks_file().display()
        );
        match agent {
            Agent::Codex => {
                let trusted = rlord_core::agents::install::codex_hooks_trusted(
                    &rlord_core::agents::codex::home(),
                );
                if trusted == Some(true) && !changed {
                    println!("trusted in Codex: yes");
                } else {
                    if changed {
                        println!(
                            "\nrlord's hooks are new or changed: Codex needs you to trust them \
                             (again, if you had before)."
                        );
                    }
                    if let Some(next) = agent.hooks_next_step() {
                        println!("\n{next}");
                    }
                }
            }
            Agent::Claude | Agent::OpenCode => {}
        }
    }
    Ok(())
}

fn tmux_import(dry_run: bool, remove: bool) -> Result<()> {
    use rlord_core::tmux_profile;
    if remove {
        tmux_profile::remove()?;
        tmux::write_conf()?;
        println!("tmux profile removed");
    } else {
        let cfg = Config::load()?;
        let reserved: Vec<&str> = cfg.tmux.bindings().iter().map(|(k, _)| *k).collect();
        eprintln!("reading your tmux config on a scratch server…");
        let p = tmux_profile::import(&reserved)?;
        print!("{}", p.report.render());
        if dry_run {
            println!("(dry run: nothing written)");
            return Ok(());
        }
        tmux_profile::write(&p)?;
        println!(
            "wrote {} (report: {})",
            tmux_profile::keys_path().display(),
            tmux_profile::report_path().display()
        );
    }
    // No autostart: a daemon that starts later applies the profile itself.
    match call_running("tmux.reload", json!({})) {
        Ok(v) => {
            println!("rlord's tmux reloaded; sessions updated");
            // (Its prefix may now hold rlord's back key.)
            for m in v["nav_problems"].as_array().into_iter().flatten() {
                println!("{}", m.as_str().unwrap_or_default());
            }
        }
        // The daemon answered: applied, but the back key no longer works
        // (the profile's prefix took it).
        Err(e) if format!("{e:#}").starts_with("daemon error:") => {
            anyhow::bail!("rlord's tmux reloaded, but: {e:#}")
        }
        Err(e) => println!("not applied yet ({e:#}): it applies when rlord's daemon starts"),
    }
    Ok(())
}

fn tmux_profile_cmd(state: Option<String>, r: Option<String>) -> Result<()> {
    // One argument that isn't a state is the session: `rlord tmux profile beta`.
    let (state, r) = match (state, r) {
        (Some(s), None) if !matches!(s.as_str(), "on" | "off" | "toggle" | "default") => {
            (None, Some(s))
        }
        x => x,
    };
    // Which setup agent sessions get, and why.
    let m = call("tmux.profile_mode", json!({}))?;
    println!(
        "tmux profile: {} ({})",
        match m["mode"].as_str().unwrap_or("?") {
            "keys" => "keys (your keys, rlord's look)",
            other => other,
        },
        m["why"].as_str().unwrap_or("?")
    );
    if m["why"] == "RLORD_TMUX_PROFILE" {
        println!("RLORD_TMUX_PROFILE overrides per-session choices");
    }
    let current = tmux::current_session()
        // rlord's tmux sessions: `<name>-rlord` (older: `rlord-…`).
        .filter(|s| s.ends_with("-rlord") || s.starts_with("rlord-"));
    let r = match (r, current) {
        (Some(r), _) => r,
        // resolve_ref accepts the tmux session name too.
        (None, Some(c)) => c,
        (None, None) if state.is_none() => return Ok(()),
        (None, None) => anyhow::bail!("not in an rlord session: give a session REF"),
    };
    let mut params = json!({"ref": r});
    if let Some(s) = &state {
        params["set"] = json!(s);
    }
    let v = call("tmux.profile", params)?;
    let on = v["on"].as_bool().unwrap_or(false);
    println!(
        "{}: your tmux profile {}{}",
        v["name"].as_str().unwrap_or("?"),
        match (on, v["keys_only"] == true) {
            (false, _) => "off",
            (true, true) => "on (keys only)",
            (true, false) => "on",
        },
        if v["explicit"] == true {
            ""
        } else {
            " (default)"
        }
    );
    if v["imported"] != true {
        println!("no profile imported yet — run `rlord tmux import`");
    }
    Ok(())
}

/// RPC to the daemon, starting it (or replacing an older-version one) on the
/// first call of this process.
/// `30d` / `2w` / `12h` / `45` (days) to hours.
fn parse_since_hours(s: &str) -> Result<i64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num
        .parse()
        .with_context(|| format!("bad --since '{s}' (try 30d, 2w, 12h)"))?;
    Ok(match unit {
        "h" => n,
        "" | "d" => n * 24,
        "w" => n * 24 * 7,
        _ => anyhow::bail!("bad --since '{s}' (try 30d, 2w, 12h)"),
    })
}

fn import_cmd(
    ids: Vec<String>,
    since: &str,
    limit: u64,
    name: Option<String>,
    archive: bool,
    recreate_worktree: bool,
    json_out: bool,
) -> Result<()> {
    if ids.is_empty() {
        let r = call(
            "session.import_scan",
            json!({"since_hours": parse_since_hours(since)?, "limit": limit}),
        )?;
        if json_out {
            println!("{}", serde_json::to_string_pretty(&r["candidates"])?);
            return Ok(());
        }
        let list = r["candidates"].as_array().cloned().unwrap_or_default();
        if list.is_empty() {
            println!("nothing to import: no untracked conversations active in the last {since}");
            return Ok(());
        }
        let home = std::env::var("HOME").unwrap_or_default();
        for c in &list {
            let dir = c["cwd"].as_str().unwrap_or("");
            let dir = match dir.strip_prefix(&home) {
                Some(rest) if !home.is_empty() => format!("~{rest}"),
                _ => dir.to_string(),
            };
            let what = c["title"]
                .as_str()
                .or(c["first_prompt"].as_str())
                .unwrap_or("");
            let mut flags = Vec::new();
            if c["dir_exists"] == false {
                flags.push(if c["recreatable"] == true {
                    "folder gone, recreatable"
                } else {
                    "folder gone"
                });
            }
            if c["open_elsewhere"] == true || c["recently_written"] == true {
                flags.push("maybe open elsewhere");
            }
            if c["maybe_held_by_codex_server"] == true {
                flags.push("may be held by Codex's app/server");
            }
            let flags = if flags.is_empty() {
                String::new()
            } else {
                format!("  [{}]", flags.join(", "))
            };
            println!(
                "{}  {:<6}  {:>9}  {}{}\n    {}",
                c["agent_session"].as_str().unwrap_or(""),
                c["agent"].as_str().unwrap_or("?"),
                rel_age(c["last_active_at"].as_i64()),
                dir,
                flags,
                transcript::clip(what, 100),
            );
            if let Some(line) = source_line(&c["source"]) {
                println!("    {line}");
            }
        }
        let unmatched = r["unmatched"].as_array().cloned().unwrap_or_default();
        if !unmatched.is_empty() {
            println!("\nIn {}, not listed above:", source_labels(&r["setup"]));
            for u in &unmatched {
                let conv = u["conversation"]
                    .as_str()
                    .map(|c| format!(" {c}"))
                    .unwrap_or_default();
                println!(
                    "  {} ({}{conv}): {}",
                    u["title"].as_str().unwrap_or("?"),
                    u["tool"].as_str().unwrap_or("?"),
                    u["reason"].as_str().unwrap_or("")
                );
            }
            if let Some(n) = r["unmatched_more"].as_u64() {
                println!("  … and {n} more");
            }
        }
        println!(
            "\n{} conversation(s). Import with `rlord import <id>...`, or ask the overlord to pick and organize them.",
            list.len()
        );
        if r["setup"].as_array().is_some_and(|a| !a.is_empty()) {
            println!(
                "Names and groups from {} aren't applied by `rlord import <id>`: ask the \
                 overlord to plan the move with you.",
                source_labels(&r["setup"])
            );
        }
        return Ok(());
    }
    if name.is_some() && ids.len() > 1 {
        anyhow::bail!("--name needs a single conversation id");
    }
    let mut failed = 0;
    for id in &ids {
        let full = resolve_conversation(id)?;
        let mut p = json!({"agent_session": full, "archive": archive,
                           "recreate_worktree": recreate_worktree});
        if let Some(n) = &name {
            p["name"] = json!(n);
        }
        match call("session.import", p) {
            Ok(s) => {
                println!(
                    "imported {} as {}{}",
                    full,
                    s["name"].as_str().unwrap_or("?"),
                    if archive { " (archived)" } else { "" }
                );
                if let Some(w) = s["warning"].as_str() {
                    eprintln!("  warning: {w}");
                }
            }
            Err(e) => {
                failed += 1;
                eprintln!("{}: {e:#}", full);
            }
        }
    }
    if failed > 0 {
        anyhow::bail!("{failed} of {} not imported", ids.len());
    }
    Ok(())
}

/// The `rlord import` line for a conversation's session in another
/// session manager: its title and group path there, archived, and the
/// command that stops it there while it runs (or may). Shown only:
/// `rlord import <id>` applies none of it.
fn source_line(e: &Value) -> Option<String> {
    let src = e["source"].as_str()?;
    let label = rlord_core::import_sources::Source::from_key(src).map_or(src, |s| s.label());
    let mut line = format!("in {label}:");
    if let Some(t) = e["title"].as_str() {
        line += &format!(" {t}");
    }
    if let Some(g) = e["source_group"].as_str() {
        line += &format!("  group {g}");
    }
    if e["archived"] == true {
        line += "  (archived there)";
    }
    if let Some(cmd) = e["stop_first"].as_str() {
        if e["running"] == true {
            line += &format!("  [running there: stop it first with `{cmd}`]");
        } else {
            line += &format!("  [if it's running there, stop it first with `{cmd}`]");
        }
    }
    Some(line)
}

/// "Agent Deck" (or several, joined) from `session.import_scan`'s `setup`.
fn source_labels(sources: &Value) -> String {
    let names: Vec<&str> = sources
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["label"].as_str())
        .collect();
    if names.is_empty() {
        "another session manager".into()
    } else {
        names.join(", ")
    }
}

/// A full conversation id from an id or unique prefix.
fn resolve_conversation(id: &str) -> Result<String> {
    if id.len() == 36 {
        return Ok(id.to_string());
    }
    // Matched by prefix in the daemon, at any age: the listing's window and
    // limit shouldn't decide what a prefix finds.
    // Only the id matters here: no other session manager is read.
    let r = call(
        "session.import_scan",
        json!({"ids": [id], "limit": 200, "sources": false}),
    )?;
    let hits: Vec<String> = r["candidates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["agent_session"].as_str())
        .map(str::to_string)
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.clone()),
        [] if r["rejected"][0]["reason"]
            .as_str()
            .is_some_and(|w| !w.starts_with("rlord already tracks")) =>
        {
            anyhow::bail!(
                "'{id}' can't be imported: {}",
                r["rejected"][0]["reason"].as_str().unwrap_or("")
            )
        }
        [] => {
            let all = call("session.list", json!({"archived": "all"}))?;
            let owner = all.as_array().into_iter().flatten().find(|s| {
                s["agent_session"]
                    .as_str()
                    .is_some_and(|a| a.starts_with(id))
            });
            match owner {
                Some(s) => anyhow::bail!(
                    "'{id}' is already in rlord as '{}'",
                    s["name"].as_str().unwrap_or("?")
                ),
                None => anyhow::bail!("no conversation starts with '{id}'"),
            }
        }
        _ => anyhow::bail!(
            "'{id}' matches {} conversations; use more of the id",
            hits.len()
        ),
    }
}

/// `rlord update --check`: the daemon checks now (`update.check`), in its
/// own environment (under launchd or systemd, not this shell's); with no
/// daemon answering, this process checks instead (and says so). Never
/// starts a daemon. Exits 1 when the check failed.
fn update_check() -> Result<()> {
    let asked = rlord_daemon::client_call_within(
        &paths::socket_path(),
        "update.check",
        json!({}),
        // (gh, then curl: each cut off after 10 s.)
        Some(std::time::Duration::from_secs(45)),
    );
    let v = match asked {
        Ok(v) => v,
        // A daemon that answered with an error (an older one without
        // `update.check`, a DB error): say so rather than check here, which
        // would hide what its environment does.
        Err(e) if std::os::unix::net::UnixStream::connect(paths::socket_path()).is_ok() => {
            println!("the daemon is running but its check failed: {e:#}");
            use std::io::Write;
            let _ = std::io::stdout().flush();
            std::process::exit(1);
        }
        Err(e) => {
            println!(
                "the daemon didn't check ({e:#}): checking here, with this shell's environment"
            );
            rlord_daemon::update_check::check_here(&Config::load()?)
        }
    };
    let (text, ok) = rlord_daemon::update_check::check_text(&v, rlord_core::types::now_ms());
    print!("{text}");
    if !ok {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(1);
    }
    Ok(())
}

/// scripts/update.sh, compiled in so updating needs no checkout.
const UPDATE_SH: &str = include_str!("../update.sh");

fn update(tag: Option<String>, force: bool, channel: Option<String>) -> Result<()> {
    // update.sh installs into ~/.local/bin: over a package's or Homebrew's
    // copy that would leave two, the older one shadowing or shadowed.
    if std::env::var_os("RLORD_INSTALL_DIR").is_none() {
        let exe = std::env::current_exe().and_then(|e| e.canonicalize());
        if let Some(how) = exe
            .as_deref()
            .ok()
            .and_then(|e| rlord_core::releases::Install::of(e).how())
        {
            anyhow::bail!(
                "this rlord ({}) came from {how}; `rlord update` only updates the copy \
                 get.sh installs in ~/.local/bin",
                exe.as_deref()
                    .map(|e| e.display().to_string())
                    .unwrap_or_default()
            );
        }
    }
    let channel = channel.unwrap_or_else(|| {
        Config::load()
            .map(|c| c.update.channel)
            .unwrap_or_else(|_| "stable".into())
    });
    let mut cmd = std::process::Command::new("bash");
    cmd.arg("-c")
        .arg(UPDATE_SH)
        .arg("rlord-update")
        .env("RLORD_CHANNEL", channel.trim());
    if force {
        cmd.arg("--force");
    }
    cmd.args(tag);
    let st = cmd.status().context("running bash")?;
    if !st.success() {
        anyhow::bail!("update failed");
    }
    Ok(())
}

/// `rlord search`, for a terminal.
fn print_search(v: &Value) {
    let rows = v["sessions"].as_array().cloned().unwrap_or_default();
    let outside = v["outside_rlord"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() && outside.is_empty() {
        println!("nothing found");
        return;
    }
    let hits = |h: &Value| {
        for x in h.as_array().into_iter().flatten() {
            println!(
                "    :{:<6} {:<5} {}",
                x["line"].as_u64().unwrap_or(0),
                x["who"].as_str().unwrap_or(""),
                x["snippet"].as_str().unwrap_or("")
            );
            // A hit in an older (pre-/clear) transcript: read it by path.
            if let Some(t) = x["transcript"].as_str() {
                println!("           in {t}");
            }
        }
    };
    for r in &rows {
        let fields: Vec<&str> = r["matched_in"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        println!(
            "{}{}  ({} in transcript{})",
            r["session"].as_str().unwrap_or("?"),
            if r["archived"] == true {
                " [archived]"
            } else {
                ""
            },
            r["transcript_hits"],
            if fields.is_empty() {
                String::new()
            } else {
                format!("; matches its {}", fields.join(", "))
            }
        );
        if let Some(a) = r["about"].as_str().filter(|a| !a.is_empty()) {
            println!("    {a}");
        }
        hits(&r["hits"]);
    }
    if v["more_sessions"].as_u64().unwrap_or(0) > 0 {
        println!("… {} more (--limit)", v["more_sessions"]);
    }
    for r in &outside {
        println!(
            "outside rlord: {}  ({} hits)\n    {}",
            r["folder"].as_str().unwrap_or(""),
            r["transcript_hits"],
            r["transcript"].as_str().unwrap_or("")
        );
        hits(&r["hits"]);
    }
    println!("\nread around a hit: rlord history <session or transcript path> --around <line>");
}

/// `rlord setup [PATH] [--describe TEXT]`: the code folder goes through
/// the overlord, like the code-folder form (the user's call, 2026-12-09):
/// the request is delivered (`overlord.setup_request`, which starts a
/// stopped overlord) and the user carries on with the overlord. Nothing is
/// saved here.
fn setup_cmd(path: Option<String>, describe: Option<String>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let path = path.map(|p| absolute_folder(&p, &cwd)).transpose()?;
    let st = call("overlord.status", json!({}))?;
    if st["exists"] != true {
        anyhow::bail!(
            "no overlord yet: run `rlord` to set one up (it asks on first start), then run \
             `rlord setup` again"
        );
    }
    let status = call("setup.status", json!({}))?;
    let params = setup_request_params(path.as_deref(), describe.as_deref(), &status);
    eprintln!("sending to the overlord…");
    call("overlord.setup_request", params)?;
    if tmux::inside_rlord() {
        // As the forms do: land in the overlord, where it answers.
        return nav_overlord();
    }
    println!(
        "sent to the overlord: it checks the folder and saves it, asking you there first if it \
         needs your yes. Carry on with it: \
         run `rlord` and press {}-O, or open the web UI (`rlord web`).",
        rlord_core::keys::alt_name()
    );
    Ok(())
}

/// The `overlord.setup_request` params for `rlord setup`: PATH as the
/// user's pick (else the current setting, if any), the configured
/// `repo_roots` as they are unless the daemon says saving follows the
/// default (`roots_default`, as the forms use it), and the description.
/// `status`: `setup.status`.
fn setup_request_params(path: Option<&str>, describe: Option<&str>, status: &Value) -> Value {
    let current = status["code_dir"].as_str().unwrap_or("").trim();
    let (code_dir, source) = match path {
        Some(p) => (p, "picked by the user"),
        None if !current.is_empty() => (current, "current setting"),
        None => ("", "not set"),
    };
    let roots: Vec<&str> = status["repo_roots"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let (roots, roots_source) = if roots.is_empty() || status["roots_default"] == "follow" {
        (json!("follow"), "default")
    } else {
        (json!(roots), "config")
    };
    json!({
        "description": describe.map(str::trim).unwrap_or(""),
        "code_dir": code_dir,
        "code_dir_source": source,
        "roots": roots,
        "roots_source": roots_source,
    })
}

/// A folder as typed, made absolute: `~` expanded, a relative path taken
/// from `cwd`, then checked as every folder rlord saves is
/// (`config::absolute_dir`: not `/`, trailing `/` trimmed).
fn absolute_folder(p: &str, cwd: &std::path::Path) -> Result<String> {
    let e = rlord_core::config::expand_tilde(p.trim());
    let abs = if std::path::Path::new(&e).is_absolute() {
        e
    } else {
        cwd.join(e).to_string_lossy().into_owned()
    };
    rlord_core::config::absolute_dir(&abs)
}

/// `rlord web …`: the plugin runs under the daemon; this only asks it.
fn web_cmd(cmd: Option<WebCmd>) -> Result<()> {
    match cmd {
        None => {
            web_install::ensure_installed()?;
            let url = web_url()?;
            if !rlord_core::plugin::open_in_browser(&url) {
                println!("{url}");
            }
            Ok(())
        }
        Some(WebCmd::Url { json: false }) => {
            println!("{}", web_url()?);
            Ok(())
        }
        Some(WebCmd::Url { json: true }) => {
            let (answer, ok) = web_url_json();
            println!("{answer}");
            if !ok {
                std::process::exit(1);
            }
            Ok(())
        }
        Some(WebCmd::Status) => {
            print_web_status(&call("web.status", json!({}))?);
            Ok(())
        }
        Some(WebCmd::Start) => {
            let st = call("web.start", json!({}))?;
            print_web_status(&st);
            Ok(())
        }
        Some(WebCmd::Stop) => {
            call("web.stop", json!({}))?;
            println!("rlord web: stopped");
            Ok(())
        }
        Some(WebCmd::NewToken) => {
            call("web.rotate", json!({}))?;
            println!("rlord web: new token; open pages were disconnected");
            println!("{}", web_url()?);
            Ok(())
        }
        Some(WebCmd::Install {
            yes,
            if_installed,
            from,
        }) => {
            let from = match from {
                Some(d) => Some(std::path::absolute(&d)?),
                None => None,
            };
            web_install::install(&web_install::Install {
                yes,
                if_installed,
                from,
            })
        }
        Some(WebCmd::Remove) => web_install::remove(),
    }
}

/// Start the plugin if needed; its URL with the token (in the fragment,
/// which the browser never sends anywhere).
fn web_url() -> Result<String> {
    Ok(web_url_port()?.0)
}

/// `rlord web url --json`'s answer, and whether it is a URL. The Mac app's
/// local mode reads it (docs/working/mac-app.md, "Local mode"): it tells
/// "the plugin isn't installed" (`installed: false`) from other failures.
fn web_url_json() -> (Value, bool) {
    let installed = call("web.status", json!({}))
        .ok()
        .map(|st| st["installed"] == true || st["state"] == "running");
    match web_url_port() {
        Ok((url, port)) => {
            // (A config that doesn't load leaves the app its default.)
            let hotkey = Config::load().ok().map(|c| c.mac.hotkey);
            (url_answer(&url, port, hotkey.as_deref()), true)
        }
        Err(e) => (
            json!({"error": format!("{e:#}"), "installed": installed}),
            false,
        ),
    }
}

/// `{"url", "port", "version", "hotkey"}` (this rlord's version: the
/// plugin is always the same one; `[mac] hotkey`, null when the config
/// doesn't load).
fn url_answer(url: &str, port: u64, hotkey: Option<&str>) -> Value {
    json!({"url": url, "port": port, "version": env!("CARGO_PKG_VERSION"), "hotkey": hotkey})
}

/// The URL and its port.
fn web_url_port() -> Result<(String, u64)> {
    let st = call("web.status", json!({}))?;
    let st = if st["state"] == "running" {
        st
    } else {
        if st["installed"] != true {
            anyhow::bail!(
                "{}",
                st["problem"]
                    .as_str()
                    .unwrap_or("the web plugin is not installed")
            );
        }
        call("web.start", json!({}))?
    };
    let port = st["port"]
        .as_u64()
        .context("the web plugin is running but reported no port")?;
    Ok((rlord_core::plugin::page_url(port)?, port))
}

fn print_web_status(st: &Value) {
    let s = |k: &str| st[k].as_str().unwrap_or("").to_string();
    if st["installed"] == true {
        let checked = if st["verified"] == true {
            "verified"
        } else {
            "unverified: a build without a plugin hash"
        };
        println!("plugin:  {} ({checked})", s("path"));
    } else {
        println!("plugin:  not usable: {}", s("problem"));
    }
    let mut state = s("state");
    if let Some(pid) = st["pid"].as_u64() {
        state += &format!(" (pid {pid})");
    }
    println!("state:   {state}");
    if let Some(port) = st["port"].as_u64() {
        println!("address: http://127.0.0.1:{port}/  (`rlord web url` for the link)");
    }
    println!(
        "enabled: {}",
        if st["enabled"] == true {
            "yes (starts with the daemon)"
        } else {
            "no (`rlord web` starts it for this daemon run)"
        }
    );
    if !s("why").is_empty() {
        println!("why:     {}", s("why"));
    }
    if !s("last_error").is_empty() {
        println!("last:    {}", s("last_error"));
    }
}

/// `repo.latest_prune`'s params for `rlord latest --prune [REPO] [--all]`:
/// REPO (made absolute against `cwd`, `absolute_folder`), else the
/// current folder's repo; every repo only with `--all`.
fn prune_params(repo: Option<String>, all: bool, cwd: &std::path::Path) -> Result<Value> {
    if all {
        return Ok(json!({"all": true}));
    }
    let p = absolute_folder(repo.as_deref().unwrap_or("."), cwd)?;
    Ok(json!({"repo": p}))
}

/// `rlord latest`: one RPC each (`repo.latest`, `_list`, `_prune`).
/// `prune`: Some(all) for `--prune`.
fn latest_cmd(
    repo: Option<String>,
    git_ref: Option<String>,
    prefer: Option<String>,
    list: bool,
    prune: Option<bool>,
    json: bool,
) -> Result<Value> {
    let cwd = std::env::current_dir()?;
    let v = if list {
        call("repo.latest_list", json!({}))?
    } else if let Some(all) = prune {
        call("repo.latest_prune", prune_params(repo.clone(), all, &cwd)?)?
    } else {
        let repo = absolute_folder(repo.as_deref().unwrap_or("."), &cwd)?;
        call(
            "repo.latest",
            json!({"repo": repo, "ref": git_ref, "prefer": prefer}),
        )?
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(v);
    }
    let short = |c: &Value| {
        c.as_str()
            .map(rlord_core::latest::short)
            .unwrap_or("-")
            .to_string()
    };
    if list {
        for t in v["trees"].as_array().map(Vec::as_slice).unwrap_or_default() {
            println!(
                "{:<6} {:<20} {}  {}",
                rel_age(t["used_at"].as_i64()),
                t["ref"].as_str().unwrap_or("-"),
                short(&t["commit"]),
                t["path"].as_str().or(t["repo"].as_str()).unwrap_or("?")
            );
        }
    } else if prune.is_some() {
        for r in v["removed"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            println!("removed {}", r.as_str().unwrap_or("?"));
        }
        for l in v["left"].as_array().map(Vec::as_slice).unwrap_or_default() {
            println!(
                "left {} ({})",
                l["path"].as_str().unwrap_or("?"),
                l["why"].as_str().unwrap_or("")
            );
        }
        for f in v["failed"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            eprintln!(
                "{}: {}",
                f["repo"].as_str().unwrap_or("?"),
                f["error"].as_str().unwrap_or("")
            );
        }
        if v["failed"].as_array().is_some_and(|f| !f.is_empty()) {
            anyhow::bail!("some trees could not be removed");
        }
    } else if v["git"] == false {
        println!("{} (not a git repo)", v["path"].as_str().unwrap_or("?"));
    } else if v["tree"] == "preparing" {
        eprintln!(
            "rlord's tree for {} is still being made: run this again shortly",
            v["repo"].as_str().unwrap_or("the repo")
        );
        anyhow::bail!("the tree isn't ready yet");
    } else if v["diverged"] == true {
        let side = |s: &Value| {
            format!(
                "{} {} ({} ahead)",
                short(&s["commit"]),
                s["subject"].as_str().unwrap_or(""),
                s["ahead"]
                    .as_u64()
                    .map(|n| n.to_string())
                    .unwrap_or("?".into())
            )
        };
        println!("{} has diverged:", v["ref"].as_str().unwrap_or("?"));
        println!("  local:  {}", side(&v["local"]));
        println!("  remote: {}", side(&v["remote_side"]));
        println!("pass --prefer local or --prefer remote");
    } else {
        println!("{}", v["path"].as_str().unwrap_or("?"));
        println!(
            "{} at {} ({}) {}; fetch: {}",
            v["ref"].as_str().unwrap_or("?"),
            short(&v["commit"]),
            v["source"].as_str().unwrap_or("?"),
            v["subject"].as_str().unwrap_or(""),
            v["fetch"].as_str().unwrap_or("?")
        );
    }
    for w in v["warnings"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        eprintln!("warning: {}", w.as_str().unwrap_or(""));
    }
    Ok(v)
}

/// `rlord move`'s request. A path alone sets no `how`: the daemon tells
/// a plain repoint (its conversation already filed there) from a recovery
/// to that folder (`recover::path_is_recovery`), the same way for the
/// overlord's `move_session`.
fn move_params(r: &str, path: Option<&str>, how: Option<&str>) -> Value {
    let mut params = json!({"ref": r, "path": path});
    if let Some(h) = how {
        params["how"] = json!(h);
    }
    params
}

/// `--recreate`'s `how` from session `s` (`session.get {recovery: true}`):
/// `recreate`, or `recreate_new` when its branch is gone too.
fn recreate_how(r: &str, s: &Value) -> Result<&'static str> {
    let offered = |h: &str| {
        s["folder_recovery"]["options"]
            .as_array()
            .is_some_and(|a| a.iter().any(|o| o["how"] == h))
    };
    match (offered("recreate"), offered("recreate_new")) {
        (true, _) => Ok("recreate"),
        (false, true) => Ok("recreate_new"),
        _ if s["folder_recovery"].is_null() => {
            anyhow::bail!("{r}'s folder is there: nothing to recreate")
        }
        _ => {
            let names: Vec<&str> = s["folder_recovery"]["options"]
                .as_array()
                .map(|a| a.iter().filter_map(|o| o["how"].as_str()).collect())
                .unwrap_or_default();
            anyhow::bail!(
                "{r}'s worktree can't be put back ({}); what can be done: {}",
                s["folder_recovery"]["folder"].as_str().unwrap_or("?"),
                names.join(", ")
            )
        }
    }
}

/// `--restart`: the session to restart after `session.move` answered
/// `answer` (asked for `r`), also when it was where it should be already.
fn restart_after_move(restart: bool, r: &str, answer: &Value) -> Option<String> {
    restart.then(|| answer["moved"].as_str().unwrap_or(r).to_string())
}

/// A refused restart because its folder is gone (`folder_gone`): the
/// commands that recover it, after the message.
fn with_recovery_lines(e: anyhow::Error) -> anyhow::Error {
    let Some(c) = rlord_daemon::rpc::Coded::of(&e).filter(|c| c.code() == Some("folder_gone"))
    else {
        return e;
    };
    let name = c.data["name"].as_str().unwrap_or("<session>");
    let mut lines = vec![format!(
        "  rlord move {name} --recreate   put its worktree back"
    )];
    if c.data["agent"] != "opencode" {
        lines.push(format!(
            "  rlord move {name} <path>       continue in another folder"
        ));
    }
    lines.push(format!(
        "  rlord archive {name}           keep it, out of the list"
    ));
    anyhow::anyhow!("{}\n{}", c.message, lines.join("\n"))
}

fn call(method: &str, params: Value) -> Result<Value> {
    static ENSURED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    let socket = paths::socket_path();
    if ENSURED.get().is_none() {
        autostart::ensure_daemon(&socket)?;
        ENSURED.set(()).ok();
    }
    client_call(&socket, method, params)
}

/// RPC to an already-running daemon only (never starts one), for callers
/// that tolerate a missing daemon and mustn't block on starting it.
fn call_running(method: &str, params: Value) -> Result<Value> {
    client_call(&paths::socket_path(), method, params)
}

fn tags_of(session: &Value) -> String {
    let t: Vec<&str> = session["tags"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if t.is_empty() {
        "(none)".to_string()
    } else {
        t.join(", ")
    }
}

/// Start the daemon, or restart it if it runs an older build than this
/// binary (after a rebuild/upgrade a stale daemon and a new UI disagree
/// about everything). Not fatal: the TUI retries and reports errors itself.
fn ensure_daemon_current() {
    if let Err(e) = autostart::ensure_daemon(&paths::socket_path()) {
        eprintln!("rlord: {e:#}");
    }
}

fn run_daemon() -> Result<()> {
    // Nothing it starts (tmux's server, agents' shared servers) may carry
    // the session identity of a pane it was started from.
    rlord_daemon::scrub_own_env();
    // Pin both at startup, before any rebuild or reinstall.
    rlord_daemon::build_id();
    rlord_daemon::exe_id();
    // How this binary was installed (the update notice's command).
    rlord_core::releases::Install::own();
    // One daemon per user: a second one (a lost autostart race, or launchd
    // starting its job while an autostarted daemon runs) exits 0 quietly, so
    // launchd's KeepAlive doesn't respawn it in a loop. Checked before the
    // runtime exists, so a loser doesn't spin up worker threads to exit.
    let Some(_lock) = autostart::acquire_instance_lock()? else {
        eprintln!("rlord: another daemon is already running");
        return Ok(());
    };
    let rt = tokio::runtime::Runtime::new()?;
    let r = rt.block_on(async {
        use rlord_daemon::timed;
        let db = timed("open the database", || {
            rlord_core::db::Db::open(&paths::db_path())
        })?;
        let daemon = Daemon::new(db, Config::load()?);
        daemon.startup()?;
        // The socket answers as soon as the lock is ours and the DB open:
        // the tmux side of starting runs after it (`startup_tmux`), so a
        // client (`rlord reset` waiting for this daemon) never waits on
        // tmux.
        let listener = Daemon::bind(&paths::socket_path())?;
        let pidfile = paths::pid_path();
        std::fs::write(&pidfile, std::process::id().to_string())?;
        tracing::info!(socket = %paths::socket_path().display(), db = %paths::db_path().display(), pid = std::process::id(), "rlordd starting");
        daemon.spawn_startup_tmux()?;
        // Load every live session's sub-agent data in the background.
        rlord_daemon::warm::start(&daemon);
        rlord_daemon::summary::start(&daemon);
        // Restart an idle overlord on a fresh conversation (context hygiene).
        rlord_daemon::overlord::start_fresh_keeper(&daemon);
        // Remove rlord's read-only trees of repos that are gone or unused.
        rlord_daemon::repo_latest::start_sweeper(&daemon);
        rlord_daemon::remote::start(&daemon);
        // Sessions whose agent isn't reporting through hooks (Codex, untrusted).
        rlord_daemon::discover::start(&daemon);
        // Messages for sessions, held until their turn is over.
        rlord_daemon::send::start(&daemon);
        rlord_daemon::limits::start(&daemon);
        // Turns over while background work still runs (background.rs).
        rlord_daemon::background::start(&daemon);
        // OpenCode sessions: status from its background server's events.
        rlord_daemon::opencode::start(&daemon);
        // Sessions whose agent pane died without a SessionEnd: stopped.
        rlord_daemon::recheck::start(&daemon);
        // Who waits on the user: the queue, in shadow (attention.rs).
        rlord_daemon::attention::start(&daemon);
        // Each agent session's bar: its name and status (bar.rs).
        rlord_daemon::bar::start(&daemon);
        // A new rlord release out? Asked of GitHub every four hours.
        rlord_daemon::update_check::start(&daemon);
        // Where each agent's command is (may ask the login shell): known
        // before the first launch needs it.
        std::thread::spawn(rlord_core::agents::install::warm);
        // The web plugin, with `[web] enabled` (it says hello on the socket
        // bound above).
        rlord_daemon::web::start_if_enabled(&daemon);
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let r = tokio::select! {
            r = daemon.clone().serve(listener) => r,
            _ = tokio::signal::ctrl_c() => Ok(()),
            _ = term.recv() => Ok(()),
        };
        tracing::info!("shutting down");
        // (Blocking: SIGTERM, then SIGKILL after 2 s.)
        daemon.web().stop();
        let _ = std::fs::remove_file(&pidfile);
        r
    });
    // Exit now: don't wait on in-flight blocking work (a stuck tmux call
    // would otherwise hold a restart hostage).
    rt.shutdown_timeout(std::time::Duration::from_millis(300));
    r
}

/// `rlord attention`'s text: one line per entry, then the sessions whose
/// state can't be told.
fn attention_text(r: &Value) -> String {
    let mut out = String::new();
    let entries = r["queue"].as_array().map(Vec::as_slice).unwrap_or_default();
    if entries.is_empty() {
        out.push_str("nothing waiting\n");
    }
    for e in entries {
        let kind = match e["kind"].as_str() {
            Some("needs_you") => "needs you",
            _ => "your turn",
        };
        let by = match e["prompted_by"].as_str() {
            Some(who) => format!(" (prompted by {who})"),
            None => String::new(),
        };
        out.push_str(&format!(
            "{kind:<10} {:<24} {:<10} {:>4}{by}\n",
            e["name"].as_str().unwrap_or("?"),
            e["reason"].as_str().unwrap_or(""),
            e["waited"].as_str().unwrap_or(""),
        ));
    }
    if let Some(n) = r["more"].as_u64().filter(|n| *n > 0) {
        out.push_str(&format!("… and {n} more\n"));
    }
    for g in r["folder_gone"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        out.push_str(&format!(
            "folder gone {}: {} (stop it, then rlord move {} --recreate)\n",
            g["name"].as_str().unwrap_or("?"),
            g["folder"].as_str().unwrap_or(""),
            g["name"].as_str().unwrap_or("?"),
        ));
    }
    for c in r["cant_tell"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        out.push_str(&format!(
            "can't tell {}: {}\n",
            c["name"].as_str().unwrap_or("?"),
            c["why"].as_str().unwrap_or("")
        ));
    }
    out
}

/// Fast path for agent hooks: read payload from stdin, forward to the daemon,
/// spool on failure. Exits 0 in all cases — a hook must never break the agent.
fn hook_emit(agent: &str) -> Result<()> {
    let instance = std::env::var("RLORD_SESSION_ID")
        .ok()
        .filter(|v| !v.is_empty());
    // No session named: an agent rlord doesn't run, unless it is a thread
    // on Codex's background server, whose hooks run there without the
    // pane's environment. Only threads the gate lists go on (one small
    // read; nothing for every other Codex thread on the machine).
    let gate = match &instance {
        Some(_) => None,
        None if agent == rlord_core::agents::Agent::Codex.name() => {
            match rlord_core::agents::codex_gate::read_from(&rlord_core::agents::codex_gate::path())
            {
                Some(g) if !g.is_empty() => Some(g),
                _ => return Ok(()),
            }
        }
        None => return Ok(()), // not an rlord-managed session
    };
    // Only what rlord uses goes on (not a tool's whole input and output);
    // stdin cut off at the limit still yields the event's name.
    let mut raw = Vec::new();
    std::io::stdin().take(1 << 20).read_to_end(&mut raw).ok();
    let payload = rlord_daemon::slim_hook_payload(&String::from_utf8_lossy(&raw));
    let event = payload
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let params = match gate {
        // (The daemon's TMUX_PANE is whichever pane started it: not sent.)
        Some(g) => {
            if !g.admits(&event, &payload) {
                return Ok(());
            }
            json!({"instance": null, "by": "thread", "agent": agent, "event": event,
                   "payload": payload})
        }
        None => {
            // Which pane this agent runs in: the daemon accepts a session's
            // hooks only from its own pane (a forked or background copy of
            // the agent inherits RLORD_SESSION_ID but isn't in it).
            let pane = std::env::var("TMUX_PANE").ok().filter(|p| !p.is_empty());
            let socket = std::env::var("TMUX")
                .ok()
                .and_then(|t| t.split(',').next().map(str::to_string));
            // When the hook ran: the daemon may get it late (a slow
            // answer, a replay), and order matters (`wakes_idle`).
            json!({"instance": instance, "agent": agent, "event": event,
                   "payload": payload, "pane": pane, "tmux": socket,
                   "at": rlord_core::types::now_ms()})
        }
    };
    // Bounded: a stalled daemon never holds up the agent's tool call.
    let (sent, reply) = rlord_daemon::send_hook_event_for_reply(&paths::socket_path(), &params);
    if sent == rlord_daemon::HookSent::Unreachable {
        spool_hook_event(&params).ok();
    }
    // The daemon's answer for the agent (the session's background at
    // SessionStart / UserPromptSubmit): printed as the hook's output. Slow
    // or unreachable: nothing, as before.
    // Acknowledged only once printed: the daemon then counts it handed
    // over (unacknowledged, the next prompt gets it again).
    if let Some(r) = reply {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{}", r.output)
            .and_then(|_| out.flush())
            .is_ok()
        {
            if let Some(ack) = &r.ack {
                rlord_daemon::send_hook_ack(&paths::socket_path(), ack);
            }
        }
    }
    Ok(())
}

/// `nav home`: switch this client to the TUI's session, or detach when the
/// TUI isn't inside tmux (no home recorded / home gone).
fn nav_home() -> Result<()> {
    // Overlay up on this terminal → Option-D just closes it.
    if let Some(client) = tmux::current_client() {
        // No autostart: with no daemon there's no overlay, and a key press
        // must not stall while one starts.
        if call_running("ui.overlay.close_on", json!({"client": client}))
            .is_ok_and(|r| r["closed"] == true)
        {
            return Ok(());
        }
    }
    match tmux::home() {
        Some(h) if tmux::has_session(&h) => tmux::switch_client(&h),
        _ => tmux::detach_client(),
    }
}

/// A nav key arrived as its Option character (`∂`): the first time ever,
/// say on the pressing terminal how to make Option send Meta. Cheap once
/// said: a flag on rlord's tmux server, then the daemon's record (kv
/// `option_char_notice`), marked only once the message was shown on
/// `client` (taken before the nav moved it; none: nothing said or
/// marked). No daemon: said next time.
fn option_char_notice(client: &str) {
    const SAID: &str = "@rlord-option-notice";
    if tmux::server_flag(SAID) {
        return;
    }
    let Ok(v) = call_running("keys.option_char", json!({})) else {
        return;
    };
    if v["shown"] != true {
        let fix = rlord_core::keys::option_as_meta_fix(&tmux::client_termtype_of(client));
        let text = format!(
            "rlord: your terminal sends ⌥ as characters. rlord's keys still work; \
             for every ⌥ shortcut: {fix}"
        );
        if tmux::display_message_for(client, &text, 15_000).is_err() {
            return;
        }
        let _ = call_running("keys.option_char", json!({"mark": true}));
    }
    let _ = tmux::set_server_flag(SAID);
}

/// `nav overlord` (Option-O): in the TUI, toggle the overlord overlay;
/// anywhere else, bring the user to the TUI with it open.
fn nav_overlord() -> Result<()> {
    // Say where the key was pressed (run-shell runs in that client's
    // context), rather than making the daemon guess which terminal it was.
    let (client, from) = tmux::current_client_session();
    let r = call("ui.overlord", json!({"client": client, "from": from}))?;
    if r["overlord"] == "already here" {
        let back = Config::load().map(|c| c.tmux.back).unwrap_or_default();
        let back = tmux::key_label(if back.trim().is_empty() { "M-d" } else { &back });
        let _ = tmux::display_message(&format!(
            "you're in the overlord · {back}: back to the list"
        ));
    }
    Ok(())
}

/// `rlord reset [--hard]`.
fn reset(hard: bool, yes: bool, rescan: bool) -> Result<()> {
    if hard {
        let running = call("session.list", json!({"archived": "live"}))
            .ok()
            .and_then(|v| v.as_array().cloned())
            .map(|a| a.iter().filter(|s| s["status"] != "stopped").count());
        if !yes {
            use std::io::Write;
            print!(
                "This stops {} running session(s) — conversations are kept; Enter in the list \
                 resumes each. Continue? [y/N] ",
                running
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "all".into())
            );
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                println!("aborted");
                return Ok(());
            }
        }
        tmux::kill_server()?;
        println!("killed rlord's tmux server");
        let legacy = tmux::cleanup_default_server();
        if !legacy.is_empty() {
            println!(
                "removed {} old rlord session(s) from your default tmux server",
                legacy.len()
            );
        }
    }
    restart_daemon()?;
    let r = call("admin.reset", json!({"rescan": rescan}))?;
    println!(
        "daemon restarted · {} session(s) running, {} stopped (resumable)",
        r["running"], r["stopped"]
    );
    if hard && !tmux::inside_rlord() {
        println!("run `rlord` to open it");
    }
    Ok(())
}

/// Restart the daemon (via launchd when its agent owns it), stopping one
/// that holds the lock but is stuck (`autostart::reset_daemon`).
fn restart_daemon() -> Result<()> {
    autostart::reset_daemon(&paths::socket_path())
}

/// `rlord mcp`: a minimal MCP server over stdio (JSON-RPC, one message per
/// line). Protocol handling lives here; tools live in the daemon
/// (`mcp.tools` / `mcp.call`, or `sctx.tools` / `sctx.call` for a
/// session), so this stays a thin, stateless bridge. Plain `rlord mcp` is
/// read-only (the daemon serves and accepts only `mcp::READ_ONLY_TOOLS`);
/// `--session` serves a worker its tools by its token
/// (`mcp::worker_tools`). Neither starts a daemon.
fn mcp_stdio(mode: McpMode, socket: Option<std::path::PathBuf>) -> Result<()> {
    use std::io::{BufRead, Write};
    let overlord = matches!(mode, McpMode::Overlord);
    let scoped = matches!(mode, McpMode::Session(_));
    // A session's own tools: by its token, read fresh from its file on
    // each call (never the token on argv).
    let token = |p: &std::path::Path| {
        std::fs::read_to_string(p)
            .map(|t| t.trim().to_string())
            .with_context(|| format!("reading the session token {}", p.display()))
    };
    let caller = std::env::var("RLORD_SESSION_ID")
        .ok()
        .filter(|v| !v.is_empty());
    // The daemon that wrote the overlord's config: only that one, never one
    // started here from whatever environment this process has.
    let call = |method: &str, params: Value| match &socket {
        Some(s) => client_call(s, method, params),
        None if overlord => call(method, params),
        None => call_running(method, params),
    };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id").cloned() else {
            continue; // notification (e.g. notifications/initialized)
        };
        let method = msg["method"].as_str().unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let result: std::result::Result<Value, (i64, String)> = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": if scoped { rlord_daemon::session_tools::SERVER } else { "rlord" },
                               "version": env!("CARGO_PKG_VERSION")},
                "instructions": if scoped {
                    "rlord tools for this session. Use them for anything to do with rlord sessions (look up, start, fork, message, stop, tag); don't run the `rlord` CLI for that. Look-ups run unasked. Anything that changes a session or the user's screen shows the user a permission prompt first. `self` names your own session. Never run `rlord relay pair`, `confirm`, `input` or `setup`: pairing devices is the user's alone."
                } else if overlord {
                    "Robot Overlord control surface: inspect agent sessions and drive the rlord UI (navigate, set the list view, create and fork sessions)."
                } else {
                    "Robot Overlord look-ups (read-only): list rlord's agent sessions, read their screens, search and read their history."
                },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => match &mode {
                McpMode::Session(p) => {
                    token(p).and_then(|t| call("sctx.tools", json!({"token": t})))
                }
                _ => call("mcp.tools", json!({"overlord": overlord})),
            }
            .map(|t| json!({"tools": t}))
            .map_err(|e| (-32603, format!("{e:#}"))),
            "tools/call" => {
                let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
                let r = match &mode {
                    McpMode::Session(p) => token(p).and_then(|t| {
                        call(
                            "sctx.call",
                            json!({"token": t, "name": params["name"], "arguments": arguments}),
                        )
                    }),
                    _ => call(
                        "mcp.call",
                        json!({"name": params["name"], "arguments": arguments,
                               "caller": caller, "overlord": overlord}),
                    ),
                };
                Ok(match r {
                    Ok(v) => json!({"content": [{"type": "text",
                        "text": serde_json::to_string_pretty(&v).unwrap_or_default()}]}),
                    Err(e) => json!({"content": [{"type": "text", "text": format!("{e:#}")}],
                                     "isError": true}),
                })
            }
            other => Err((-32601, format!("method not found: {other}"))),
        };
        let resp = match result {
            Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Err((code, message)) => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
            }
        };
        writeln!(out, "{resp}")?;
        out.flush()?;
    }
    Ok(())
}

/// Which tools `rlord mcp` serves.
enum McpMode {
    /// Every tool (`--overlord`).
    Overlord,
    /// `mcp::READ_ONLY_TOOLS`.
    ReadOnly,
    /// A worker session's rlord tools, bound to it by its token
    /// (`--session --token-file`).
    Session(std::path::PathBuf),
}

/// `rlord context`: a worker session's rlord tools from its shell (the
/// same `sctx.call` as its MCP server). Never starts a daemon.
fn context_cli(
    token_file: Option<std::path::PathBuf>,
    socket: Option<std::path::PathBuf>,
    tool: &str,
    json_args: Option<&str>,
    args: &[String],
) -> Result<()> {
    let file = token_file
        .or_else(|| {
            std::env::var_os(rlord_core::agents::TOKEN_ENV)
                .filter(|v| !v.is_empty())
                .map(std::path::PathBuf::from)
        })
        .context(
            "no session token: pass --token-file (rlord sets RLORD_SESSION_LOOKUP_FILE in its sessions)",
        )?;
    let token = std::fs::read_to_string(&file)
        .with_context(|| format!("reading {}", file.display()))?
        .trim()
        .to_string();
    let socket = socket.unwrap_or_else(paths::socket_path);
    if matches!(tool, "help" | "--help" | "-h") {
        let tools = client_call(&socket, "sctx.tools", json!({"token": token}))?;
        print!("{}", context_help(&tools));
        return Ok(());
    }
    // The tool's schema types its key=value pairs (lists, booleans,
    // numbers); a tool not listed is refused by the daemon anyway.
    let tools = client_call(&socket, "sctx.tools", json!({"token": token}))?;
    let props = tools
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t["name"] == tool)
        .map(|t| t["inputSchema"]["properties"].clone());
    let r = client_call(
        &socket,
        "sctx.call",
        json!({"token": token, "name": tool,
               "arguments": context_args(json_args, args, props.as_ref())?}),
    )?;
    println!("{}", serde_json::to_string_pretty(&r)?);
    Ok(())
}

/// A tool's arguments: the `--json` object, if given, then `key=value`
/// pairs on top, each typed by the tool's schema (`props`, its
/// `inputSchema.properties`): `boolean` takes true/false, `integer` and
/// `number` a number, `array` a comma list; a string stays a string (a
/// session named `2024`). A key the schema doesn't name: true/false are
/// booleans, the count arguments (`line`, `before`, `after`, `limit`,
/// `lines`) numbers, anything else a string.
fn context_args(json_args: Option<&str>, args: &[String], props: Option<&Value>) -> Result<Value> {
    let mut m = match json_args {
        None => serde_json::Map::new(),
        Some(j) => match serde_json::from_str::<Value>(j).context("--json: not valid JSON")? {
            Value::Object(m) => m,
            _ => anyhow::bail!("--json: a JSON object, like '{{\"session\": \"self\"}}'"),
        },
    };
    for a in args {
        let (k, v) = a
            .split_once('=')
            .with_context(|| format!("'{a}': arguments are key=value"))?;
        let k = k.trim();
        let kind = props
            .and_then(|p| p[k]["type"].as_str())
            .unwrap_or(match v.trim() {
                "true" | "false" => "boolean",
                _ if matches!(k, "line" | "before" | "after" | "limit" | "lines") => "integer",
                _ => "string",
            });
        m.insert(k.to_string(), typed_arg(k, v, kind)?);
    }
    Ok(Value::Object(m))
}

/// One `key=value` value as the schema's `kind` says.
fn typed_arg(k: &str, v: &str, kind: &str) -> Result<Value> {
    Ok(match kind {
        "boolean" => match v.trim() {
            "true" => json!(true),
            "false" => json!(false),
            _ => anyhow::bail!("{k}: true or false"),
        },
        "integer" => json!(v
            .trim()
            .parse::<i64>()
            .with_context(|| format!("{k}: a whole number"))?),
        "number" => json!(v
            .trim()
            .parse::<f64>()
            .with_context(|| format!("{k}: a number"))?),
        "array" => json!(v
            .split(',')
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()),
        _ => json!(v),
    })
}

/// The tool list as `rlord context help` prints it.
fn context_help(tools: &Value) -> String {
    let mut out = String::from(
        "rlord context <tool> [key=value ...] [--json '{...}']  (rlord tools for this session; \
         actions ask the user)\n\
         It needs rlord's socket: in a sandbox, run it outside the sandbox (ask to escalate, \
         or run it unsandboxed).\n\n",
    );
    for t in tools.as_array().into_iter().flatten() {
        out.push_str(&format!(
            "{}: {}\n",
            t["name"].as_str().unwrap_or(""),
            t["description"].as_str().unwrap_or("")
        ));
        for (k, v) in t["inputSchema"]["properties"]
            .as_object()
            .into_iter()
            .flatten()
        {
            out.push_str(&format!(
                "  {k}=...  {}\n",
                v["description"].as_str().unwrap_or("")
            ));
        }
    }
    out
}

#[cfg(test)]
mod context_cli_tests {
    use super::*;

    #[test]
    fn context_arguments_parse() {
        let v = context_args(
            None,
            &["session=2024".into(), "limit=3".into(), "query=42".into()],
            None,
        )
        .unwrap();
        assert_eq!(v, json!({"session": "2024", "limit": 3, "query": "42"}));
        assert!(context_args(None, &["line=x".into()], None).is_err());
        assert!(context_args(None, &["oops".into()], None).is_err());
    }

    /// Pairs are typed by the tool's schema: booleans, numbers and comma
    /// lists, never strings where the tool wants something else; a
    /// string stays a string.
    #[test]
    fn context_pairs_follow_the_schema() {
        let props = json!({
            "session": {"type": "string"}, "pinned": {"type": "boolean"},
            "add_tags": {"type": "array", "items": {"type": "string"}},
            "lines": {"type": "integer"},
        });
        let v = context_args(
            None,
            &[
                "session=2024".into(),
                "pinned=true".into(),
                "add_tags=web, api".into(),
                "lines=40".into(),
            ],
            Some(&props),
        )
        .unwrap();
        assert_eq!(
            v,
            json!({"session": "2024", "pinned": true, "add_tags": ["web", "api"], "lines": 40})
        );
        assert!(context_args(None, &["pinned=yes".into()], Some(&props)).is_err());
        // A key the schema doesn't name: true/false are still booleans.
        let v = context_args(None, &["cancel=false".into()], Some(&props)).unwrap();
        assert_eq!(v, json!({"cancel": false}));
    }

    /// `--json` takes lists and booleans; pairs go on top; a bad object
    /// is refused.
    #[test]
    fn context_args_take_json() {
        let v = context_args(
            Some(r#"{"add_tags": ["web", "api"], "pinned": true, "session": "x"}"#),
            &["session=self".into()],
            None,
        )
        .unwrap();
        assert_eq!(
            v,
            json!({"add_tags": ["web", "api"], "pinned": true, "session": "self"})
        );
        assert!(context_args(Some("[1, 2]"), &[], None).is_err());
        assert!(context_args(Some("{oops"), &[], None).is_err());
    }

    #[test]
    fn context_help_lists_tools_and_arguments() {
        let t = json!([{"name": "read_history", "description": "Read it.",
                        "inputSchema": {"properties": {"session": {"description": "Which"}}}}]);
        let h = context_help(&t);
        assert!(
            h.lines().next().unwrap().contains("actions ask the user"),
            "{h}"
        );
        assert!(h.contains("outside the sandbox"), "{h}");
        assert!(h.contains("read_history: Read it."), "{h}");
        assert!(h.contains("  session=...  Which"), "{h}");
    }
}

/// `nav next|prev`: move to the neighbouring live session in list order.
fn nav_step(dir: i64) -> Result<()> {
    let list = call("session.list", json!({"archived": "live"}))?;
    let live: Vec<String> = list
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|s| s["status"] != "stopped")
                .filter_map(|s| s["tmux_session"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if live.is_empty() {
        return Ok(());
    }
    let cur = tmux::current_session().unwrap_or_default();
    let target = match live.iter().position(|s| *s == cur) {
        Some(i) => &live[(i as i64 + dir).rem_euclid(live.len() as i64) as usize],
        None => &live[0],
    };
    tmux::switch_client(target)
}

fn attach_tmux(tmux_name: &str) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let target = format!("={tmux_name}");
    // Inside rlord's tmux already → switch the client instead of nesting.
    let err = if tmux::inside_rlord() {
        tmux::command()
            .args(["switch-client", "-t", &target])
            .exec()
    } else {
        tmux::command()
            .args(["attach-session", "-t", &target])
            .exec()
    };
    Err(err).context("exec tmux failed")
}

/// What stopping a session on Codex's background server did to its
/// running turn, if it had one.
fn print_turn(r: &Value) {
    match r["turn"].as_str() {
        Some("interrupted") => println!("  its running turn was interrupted first"),
        Some(_) => println!(
            "  {}",
            r["note"]
                .as_str()
                .unwrap_or("its turn may still be running")
        ),
        None => {}
    }
}

/// `rlord agents`: one block per coding agent.
fn print_coding_agents(v: &Value) {
    for a in v["agents"].as_array().into_iter().flatten() {
        let yes_no = |k: &str| match a[k].as_bool() {
            Some(true) => "yes",
            Some(false) => "no",
            None => "-",
        };
        let state = if a["installed"] == true {
            a["version"].as_str().unwrap_or("installed").to_string()
        } else {
            "not installed".to_string()
        };
        println!(
            "{:<12} {state}{}",
            a["label"].as_str().unwrap_or("?"),
            if a["supported"] == false {
                "  (rlord support coming)"
            } else {
                ""
            }
        );
        if let Some(d) = a["daemon_version"].as_str() {
            println!("  its background server runs {d} (sessions on it run that version)");
        }
        if a["hooks_outdated"] == true {
            println!("  rlord hooks: out of date — run `rlord install-hooks` again");
        } else if let Some(why) = a["too_old"].as_str() {
            println!("  {why}");
        } else if a["installed"] == true && a["supported"] == true && a["hooks_installed"].is_null()
        {
            println!("  no hooks needed: rlord follows its background server's events");
        } else if a["installed"] == true && a["supported"] == true {
            let trusted = match a["hooks_trusted"].as_bool() {
                Some(_) => format!(" · trusted in Codex: {}", yes_no("hooks_trusted")),
                None => String::new(),
            };
            println!("  rlord hooks: {}{trusted}", yes_no("hooks_installed"));
        }
        if let Some(cmd) = a["install"]["command"].as_str() {
            let what = if a["installed"] == true {
                "upgrade"
            } else {
                "install"
            };
            println!("  to {what} it, run:  {cmd}");
            for alt in a["install"]["alternatives"]
                .as_array()
                .into_iter()
                .flatten()
            {
                println!(
                    "    or ({}):  {}",
                    alt["via"].as_str().unwrap_or("?"),
                    alt["command"].as_str().unwrap_or("?")
                );
            }
            println!("    more: {}", a["install"]["docs"].as_str().unwrap_or(""));
        }
        if let Some(next) = a["next"].as_str().filter(|_| a["installed"] == true) {
            println!("  next: {next}");
        }
    }
    println!(
        "\nrlord never installs an agent for you. After installing Claude Code or Codex: \
         rlord install-hooks"
    );
}

fn print_agents(list: &Value) {
    let Some(rows) = list.as_array() else {
        return;
    };
    if rows.is_empty() {
        println!("no sub-agents");
        return;
    }
    for a in rows {
        let started = a["started_at"].as_i64();
        let finished = a["finished_at"].as_i64();
        let state = match (started, finished) {
            (Some(s), Some(f)) => format!("done in {}s", ((f - s) as f64 / 1000.0).round()),
            (Some(s), None) => format!("running {}", rel_age(Some(s))),
            _ => "unknown".into(),
        };
        println!(
            "    {:<14} {:<40} {:<14} {:>6} tok  {}",
            a["agent_type"].as_str().unwrap_or("?"),
            truncate(a["description"].as_str().unwrap_or(""), 40),
            state,
            a["output_tokens"].as_i64().unwrap_or(0) + a["input_tokens"].as_i64().unwrap_or(0),
            if a["background"].as_bool().unwrap_or(false) {
                "bg"
            } else {
                ""
            }
        );
        let result = a["result"].as_str().unwrap_or("").trim();
        if !result.is_empty() {
            println!(
                "      ↳ {}",
                truncate(result.lines().next().unwrap_or(""), 100)
            );
        }
    }
}

fn compact(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Object(m) if m.is_empty() => String::new(),
        other => other.to_string(),
    }
}

fn print_session_table(list: &Value, usage: rlord_core::usage::UsageMetric) {
    let Some(rows) = list.as_array() else {
        println!("{list}");
        return;
    };
    if rows.is_empty() {
        println!("no sessions");
        return;
    }
    println!(
        "{:<8} {:<24} {:<16} {:>7}  {:>5}  {:<16} PROJECT",
        "ID", "NAME", "STATUS", "UPDATED", "USAGE", "TAGS"
    );
    for s in rows {
        let get = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("-");
        let id = get("id");
        let pin = if s["pinned"].as_bool().unwrap_or(false) {
            "*"
        } else {
            " "
        };
        let used = match rlord_core::usage::Usage::from_json(&s["usage"]) {
            Some(u) => u.cell(usage),
            // (Still being read by the daemon's warm-up.)
            None if s["usage_loading"] == true => format!("{:>4}", "…"),
            None => rlord_core::usage::cell(None, usage),
        };
        println!(
            "{:<8}{}{:<24} {:<16} {:>7}  {:>5}  {:<16} {}",
            &id[..id.len().min(6)],
            pin,
            truncate(get("name"), 23),
            // Stopped on a usage limit: that, and until when.
            match s["shown_status"]
                .as_str()
                .or(s["status"].as_str())
                .unwrap_or("-")
            {
                "limited" if s["limit"]["reset"] == true => "limit reset".to_string(),
                "limited" => truncate(
                    &format!("till {}", s["limit"]["until"].as_str().unwrap_or("?")),
                    16,
                ),
                "background" => format!("bg {}", s["async_tasks"]),
                st => rlord_core::types::Status::label_of(st).to_string(),
            },
            rel_age(
                [
                    "last_agent_msg_at",
                    "last_user_msg_at",
                    "last_rlord_msg_at",
                    "last_state_change_at",
                    "created_at"
                ]
                .iter()
                .filter_map(|k| s[*k].as_i64())
                .max()
            ),
            used,
            truncate(&tags_of(s).replace("(none)", ""), 16),
            get("project_path")
        );
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let cut: String = s.chars().take(n.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// What `rlord fork` prints: the fork, then each warning on its own line
/// (`rlord_core::forked`, as the TUI says it).
fn fork_lines(r: &Value) -> String {
    let f = rlord_core::forked::forked(r, true);
    let mut out = format!("{}\n", f.headline);
    for w in f.warnings {
        out.push_str(&format!("  note: {w}\n"));
    }
    out
}

/// `rlord show`'s lineage: what a session was forked from, and its forks.
fn lineage_lines(s: &Value) -> String {
    let mut out = String::new();
    if let Some(from) = s["forked_from"].as_str() {
        let name = s["forked_from_name"].as_str().unwrap_or("(gone)");
        let when = s["created_at"]
            .as_i64()
            .map(|v| format!(" · {}", fmt_ts(v)))
            .unwrap_or_default();
        out.push_str(&format!("  forked from {name} ({from}){when}\n"));
    }
    let forks: Vec<&str> = s["forks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f["name"].as_str())
        .collect();
    if !forks.is_empty() {
        out.push_str(&format!("  forks      {}\n", forks.join(", ")));
    }
    out
}

#[cfg(test)]
mod move_tests {
    use super::*;

    /// A path alone leaves the choice to the daemon (plain repoint or
    /// recovery), as the overlord's `move_session` does.
    #[test]
    fn a_path_alone_sets_no_how() {
        assert_eq!(
            move_params("s", Some("/w/b"), None),
            json!({"ref": "s", "path": "/w/b"})
        );
        assert_eq!(move_params("s", None, Some("main"))["how"], "main");
    }

    /// `--restart` restarts also when it was where it should be already.
    #[test]
    fn restart_follows_even_an_already_there_move() {
        let already = json!({"already": true, "name": "s", "to": "/w/b"});
        assert_eq!(
            restart_after_move(true, "s", &already).as_deref(),
            Some("s")
        );
        let moved = json!({"moved": "01s", "name": "s"});
        assert_eq!(
            restart_after_move(true, "s", &moved).as_deref(),
            Some("01s")
        );
        assert_eq!(restart_after_move(false, "s", &moved), None);
    }

    #[test]
    fn recreate_picks_the_offered_way_back() {
        let s = |hows: &[&str]| {
            let o: Vec<Value> = hows.iter().map(|h| json!({"how": h})).collect();
            json!({"folder_recovery": {"folder": "/w/x", "options": o}})
        };
        assert_eq!(
            recreate_how("s", &s(&["recreate", "main"])).unwrap(),
            "recreate"
        );
        assert_eq!(
            recreate_how("s", &s(&["recreate_new"])).unwrap(),
            "recreate_new"
        );
        assert!(recreate_how("s", &s(&["path", "archive"])).is_err());
        assert!(recreate_how("s", &json!({}))
            .unwrap_err()
            .to_string()
            .contains("is there"));
    }
}

#[cfg(test)]
mod tests {
    /// `rlord web url --json`: the shape the Mac app parses, and a URL of
    /// the one form it accepts (`http://127.0.0.1:<port>/#t=<64 hex>`,
    /// `LocalPage.swift`'s `LocalURL.parse`).
    #[test]
    fn web_url_json_is_the_shape_the_mac_app_reads() {
        let token = "0123456789abcdef".repeat(4);
        let url = format!("http://127.0.0.1:7400/#t={token}");
        let v = super::url_answer(&url, 7400, Some("ctrl+opt+o"));
        assert_eq!(v["hotkey"], "ctrl+opt+o");
        assert!(super::url_answer(&url, 7400, None)["hotkey"].is_null());
        assert_eq!(v["url"], url.as_str());
        assert_eq!(v["port"], 7400);
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        let rest = v["url"]
            .as_str()
            .unwrap()
            .strip_prefix("http://127.0.0.1:7400/#t=")
            .unwrap();
        assert_eq!(rest.len(), 64);
        assert!(rest.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    /// This test binary's tmux is a scratch server, never the user's.
    #[test]
    fn tests_never_reach_the_users_tmux() {
        assert!(rlord_core::tmux::in_test_binary());
        assert_ne!(rlord_core::tmux::socket_name(), "rlord");
    }

    #[test]
    fn import_lists_a_conversations_name_and_group_in_another_manager() {
        use serde_json::json;
        let e = json!({"source": "agent-deck", "title": "auth-fix", "source_group": "work/api",
                       "running": true, "stop_first": "agent-deck session stop ad-1"});
        assert_eq!(
            super::source_line(&e).unwrap(),
            "in Agent Deck: auth-fix  group work/api  \
             [running there: stop it first with `agent-deck session stop ad-1`]"
        );
        let e = json!({"source": "agent-deck", "title": "x", "running": null,
                       "stop_first": "agent-deck session stop ad-2"});
        assert!(super::source_line(&e).unwrap().ends_with(
            "[if it's running there, stop it first with `agent-deck session stop ad-2`]"
        ));
        let e = json!({"source": "agent-deck", "title": "old", "archived": true,
                       "running": null, "stop_first": null});
        assert_eq!(
            super::source_line(&e).unwrap(),
            "in Agent Deck: old  (archived there)"
        );
        assert!(super::source_line(&serde_json::Value::Null).is_none());
        assert_eq!(
            super::source_labels(&json!([{"label": "Agent Deck"}])),
            "Agent Deck"
        );
    }

    #[test]
    fn attention_prints_one_line_an_entry() {
        use serde_json::json;
        let r = json!({"queue": [
            {"kind": "needs_you", "name": "api-fix", "reason": "question", "waited": "12m"},
            {"kind": "your_turn", "name": "docs", "reason": "finished", "waited": "3m", "prompted_by": "rlord"},
        ], "more": 1, "cant_tell": [{"name": "cx", "why": "Codex hooks not trusted yet"}]});
        let t = super::attention_text(&r);
        let lines: Vec<&str> = t.lines().collect();
        assert!(lines[0].starts_with("needs you  api-fix") && lines[0].ends_with("12m"));
        assert!(
            lines[1].starts_with("your turn  docs") && lines[1].ends_with("(prompted by rlord)")
        );
        assert_eq!(lines[2], "… and 1 more");
        assert_eq!(lines[3], "can't tell cx: Codex hooks not trusted yet");
        assert_eq!(
            super::attention_text(&json!({"queue": []})),
            "nothing waiting\n"
        );
        // A running session whose folder is gone: stop it first.
        let t = super::attention_text(&json!({"queue": [],
            "folder_gone": [{"name": "web", "folder": "/w/web"}]}));
        assert!(
            t.contains("folder gone web: /w/web (stop it, then rlord move web --recreate)"),
            "{t}"
        );
    }

    #[test]
    fn latest_prune_is_the_current_repo_unless_all() {
        use serde_json::json;
        let cwd = std::path::Path::new("/w/app/sub");
        let p =
            |r: Option<&str>, all| super::prune_params(r.map(str::to_string), all, cwd).unwrap();
        assert_eq!(p(None, false), json!({"repo": "/w/app/sub"}));
        assert_eq!(p(Some("../other"), false), json!({"repo": "/w/app/other"}));
        assert_eq!(p(Some("/r/"), false), json!({"repo": "/r"}));
        assert_eq!(p(None, true), json!({"all": true}));
        assert!(super::prune_params(Some("/".into()), false, cwd).is_err());
    }

    use super::*;
    use std::path::Path;

    #[test]
    fn fork_parses_and_prints() {
        let cli = Cli::try_parse_from([
            "rlord",
            "fork",
            "api",
            "try",
            "a",
            "queue",
            "--name",
            "q",
            "--worktree",
            "-a",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Fork {
                r#ref,
                prompt,
                name,
                worktree,
                attach,
                branch,
                ..
            }) => {
                assert_eq!(r#ref, "api");
                assert_eq!(prompt.join(" "), "try a queue");
                assert_eq!(name.as_deref(), Some("q"));
                assert!(worktree && attach && branch.is_none());
            }
            _ => panic!("not a fork"),
        }
        // A branch only goes with a new worktree.
        assert!(Cli::try_parse_from(["rlord", "fork", "api", "--branch", "b"]).is_err());
        let r = json!({"id": "01f", "name": "api-fork", "forked_from_name": "api",
                       "repo_path": "/r", "workspace_path": "/r", "branch": "main",
                       "warnings": ["it shares its folder with api (working)"]});
        assert_eq!(
            fork_lines(&r),
            "forked api → api-fork (01f)\n  note: it shares its folder with api (working)\n"
        );
        // In its parent's worktree: nothing to say about it.
        let r = json!({"id": "01f", "name": "x", "forked_from_name": "api", "repo_path": "/r",
                       "workspace_path": "/r/.worktrees/api", "branch": "api",
                       "new_worktree": false, "warnings": []});
        assert_eq!(fork_lines(&r), "forked api → x (01f)\n");
        // A worktree of its own, in the parent's subfolder of it.
        let r = json!({"id": "01f", "name": "x", "forked_from_name": "api", "repo_path": "/r",
                       "workspace_path": "/r/.worktrees/x", "project_path": "/r/.worktrees/x/web",
                       "branch": "x", "new_worktree": true, "warnings": []});
        assert_eq!(
            fork_lines(&r),
            "forked api → x (01f) in a new worktree /r/.worktrees/x/web [x]\n"
        );
        let s = json!({"forked_from": "01p", "forked_from_name": "api",
                       "forks": [{"id": "01g", "name": "x-fork"}]});
        assert_eq!(
            lineage_lines(&s),
            "  forked from api (01p)\n  forks      x-fork\n"
        );
        assert_eq!(lineage_lines(&json!({"forks": []})), "");
    }

    #[test]
    fn setup_request_params_for_the_overlord() {
        let st = json!({"code_dir": "/nope/ko", "repo_roots": ["~/work"]});
        let p = setup_request_params(Some("/nope/code"), Some(" also ~/work "), &st);
        assert_eq!(
            p,
            json!({"description": "also ~/work", "code_dir": "/nope/code",
                   "code_dir_source": "picked by the user",
                   "roots": ["~/work"], "roots_source": "config"})
        );
        let p = setup_request_params(None, None, &st);
        assert_eq!(
            (&p["code_dir"], &p["code_dir_source"]),
            (&json!("/nope/ko"), &json!("current setting"))
        );
        let p = setup_request_params(None, None, &json!({"code_dir": "", "repo_roots": []}));
        assert_eq!(p["code_dir_source"], "not set");
        assert_eq!(
            (&p["roots"], &p["roots_source"]),
            (&json!("follow"), &json!("default"))
        );
        // An old `repo_roots = ["~"]` the daemon says to replace is not
        // sent as the user's config (the forms do the same).
        let st = json!({"code_dir": "", "repo_roots": ["~"], "roots_default": "follow"});
        let p = setup_request_params(None, None, &st);
        assert_eq!(
            (&p["roots"], &p["roots_source"]),
            (&json!("follow"), &json!("default"))
        );
        let st = json!({"code_dir": "", "repo_roots": ["~"], "roots_default": "leave"});
        let p = setup_request_params(None, None, &st);
        assert_eq!(
            (&p["roots"], &p["roots_source"]),
            (&json!(["~"]), &json!("config"))
        );
        assert_eq!(absolute_folder("/a/", Path::new("/c")).unwrap(), "/a");
        assert_eq!(absolute_folder("b", Path::new("/c")).unwrap(), "/c/b");
        assert!(absolute_folder("/", Path::new("/c")).is_err());
    }
}
