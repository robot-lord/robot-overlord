# Robot Overlord — architecture plan

Status: v1 plan, 2026-09-11, kept current as the design changes.

## Locked decisions

| Decision | Choice | Why |
|---|---|---|
| Language | **Rust** | Commodity crates cover every need (tokio, rusqlite, notify, ratatui, rmcp); we want a resident daemon that idles at ~zero cost. |
| Frontend | **Terminal (TUI)** | Matches how we develop. GUI stays cheap to add later because the core is a daemon any client can speak to. |
| Process substrate | **tmux** | It buys real things: sessions survive SSH disconnects and client crashes, `respawn-pane -k` gives atomic in-place restart, attach UX is free, and every agent CLI runs unmodified in a pane. Not worth reinventing with a hand-rolled PTY supervisor. |
| Control plane | **Live daemon (`rlordd`)** + thin clients | A CLI-only model is slow because every call is a cold start (process spawn → SQLite open → several tmux round-trips → pane scrapes). A resident daemon keeps state hot, holds one persistent tmux control-mode connection, and pushes events instead of being polled. |
| AI control surface | **First-class MCP server** (CLI kept as the human/scripting surface) | Agents call tools directly — no Bash spawn, no arg parsing, no output re-parsing. Both surfaces are thin facades over one internal API, so nothing is MCP-only or CLI-only. |
| Agent support | **Claude Code first-class, Codex second**, generic adapter trait for the rest | Matches the measured cost curve: Claude is the easiest deep integration (accepts a minted `--session-id`); Codex has a known-good recipe (notify program + rollout gates + fork fallback). |

## System overview

```
                                   ┌────────────────────────────┐
  ┌──────────┐   UDS (JSON-RPC)    │  rlordd (daemon, tokio)    │
  │  rlord   │◄──────────────────►│                            │
  │   CLI     │   + event stream   │  ┌──────────────────────┐  │
  └──────────┘                     │  │ core API (one impl)  │  │
  ┌──────────┐                     │  └──────────────────────┘  │
  │  rlord   │◄──────────────────►│   │        │         │     │
  │   TUI     │                    │   ▼        ▼         ▼     │
  └──────────┘                     │ state    status   mailbox  │
  ┌──────────┐    UDS (proxied     │ store    engine   /events  │
  │  rlord   │◄──────────────────►│ (SQLite)                   │
  │ mcp shim  │     MCP)           │        tmux supervisor     │
  └────┬─────┘                     │   (persistent control-mode │
       │ stdio                     │    client + exec fallback) │
  ┌────▼─────┐                     └──────┬──────────────┬──────┘
  │ Claude / │                            │              ▲
  │ Codex in │◄── pane is the agent ──────┘              │ UDS
  │ tmux pane│                                     ┌─────┴─────┐
  └──────────┘                                     │  rlord    │
                                                   │ hook emit  │ ← Claude hooks /
                                                   └───────────┘   codex notify
```

One cargo workspace, one installed binary `rlord` with subcommands; the
daemon is `rlord daemon` (started on demand by the first client that needs it, or by an optional service unit: a launchd user agent on macOS, a systemd user unit `rlord.service` on Linux; when one is installed, starts and restarts go through it). The daemon logs to `~/Library/Logs/rlordd.log` on macOS and `$XDG_STATE_HOME/robot-overlord/rlordd.log` elsewhere; with `XDG_DATA_HOME` set to anything but `~/.local/share` (a scratch or test rlord) it logs beside that data instead (its state dir's `robot-overlord/` if `XDG_STATE_HOME` is set too). Crates:

- `rlord-core` — domain types, state store, event log, status engine,
  mailbox, adapter trait + claude/codex adapters, tmux supervisor.
- `rlord-daemon` — API server (UDS JSON-RPC + subscriptions), MCP server,
  hook ingest, reconciliation loops.
- `rlord-cli` — thin client subcommands, `hook emit`, `mcp` stdio shim.
- `rlord-tui` — ratatui client.
- `rlord-web` (`crates/web`) — the opt-in web UI plugin, its own
  executable ("Web UI" below).

### Why the daemon fixes the responsiveness problem

- State reads (`ls`, sort, filter) never touch tmux or disk on the hot path:
  the daemon holds the session table in memory, persisting write-through to
  SQLite. A CLI `rlord ls` is one UDS round-trip.
- Every tmux command is a `tmux` process (`core::tmux::run`), and a spawn
  can cost tens of milliseconds (managed Macs with endpoint security: a
  1.26.0 daemon took 37 s to start with about 30 sessions). So work over
  many sessions never makes a tmux call per session: it reads them all in
  one call (`tmux::sessions_now`, a `list-panes -a` format) and writes
  through `tmux::run_batch` (commands joined with `;`, chunked under
  tmux's 16 KB message limit, a failed chunk halved and rerun down to the
  failing commands),
  skipping what is already set (a bar's `@rlord-bar-sig`, a window's
  name, a nav key bound the same). Profiles turned on or off go through
  `tmux::change_profiles` the same way.
- The daemon's socket answers before any tmux work: `run_daemon` takes the
  lock, opens the DB, replays the hook spool and binds; `startup_tmux`
  (names, reconcile, keys, profiles and bars) runs on a thread after. A
  slow or wedged tmux never keeps clients (`rlord reset` among them) from
  reaching the daemon. Start steps are timed in the log
  (`RUST_LOG=rlord_daemon=debug`; over a second, at info).
- Status is event-driven: hook events arrive over UDS within milliseconds of
  Claude firing them; clients receive push notifications on a subscription
  stream instead of polling.
- The hook path is latency-critical (Claude blocks on synchronous hooks):
  `rlord hook emit` does no SQLite, no tmux — it writes one JSON line to
  the daemon socket and waits (bounded: a second to connect, two for the
  answer) for the daemon's answer, which may carry output for the agent
  (a session's background, "Session background" below), printed to
  stdout and then acknowledged (`hook.ack`). If the daemon is down, it appends to a spool file that the
  daemon drains on startup (moved aside and removed only once applied, so
  a daemon killed mid-replay replays it again), so hook evidence is never lost; slow or down,
  it prints nothing.

## State model

SQLite (WAL) at `$XDG_DATA_HOME/robot-overlord/state.db`. The schema encodes the
lesson from the research: **meta-context is derived from an event log, not
from throttled ad-hoc columns.**

```sql
sessions (
  id            TEXT PRIMARY KEY,   -- rlord id (ULID)
  name          TEXT NOT NULL,      -- display name (never a machine key)
  name_locked   INTEGER NOT NULL DEFAULT 0,
  agent         TEXT NOT NULL,      -- 'claude' | 'codex' | 'shell' | ...
  agent_session TEXT,               -- the agent's native conversation id
  agent_session_trust TEXT NOT NULL DEFAULT 'minted',
                                    -- 'minted' | 'hook' | 'scavenged'(never resumed)
  project_path  TEXT NOT NULL,
  tmux_session  TEXT,               -- NULL when not running
  status        TEXT NOT NULL,      -- see status engine
  launch_spec   TEXT NOT NULL,      -- JSON: cmd, flags, env, model, options
  group_path    TEXT NOT NULL DEFAULT '',
  pinned        INTEGER NOT NULL DEFAULT 0,
  sort_key      INTEGER NOT NULL DEFAULT 0,
  created_at    INTEGER NOT NULL,
  archived_at   INTEGER,            -- NULL = live
  forked_from   TEXT                -- the session it was forked from (session.fork)
);
tags            (session_id, tag, PRIMARY KEY(session_id, tag));
events (
  seq        INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id TEXT NOT NULL,
  ts         INTEGER NOT NULL,      -- ms epoch
  kind       TEXT NOT NULL,         -- prompt_submitted | rlord_prompt | agent_stopped | tool_use |
                                    -- state_changed | message_sent | message_received |
                                    -- launched | resumed | attached | renamed | ...
  payload    TEXT NOT NULL DEFAULT '{}'
);
messages (                          -- durable inter-session mailbox
  id         TEXT PRIMARY KEY,
  to_session TEXT NOT NULL,
  from_session TEXT,                -- NULL = human/CLI origin
  body       TEXT NOT NULL,
  kind       TEXT NOT NULL,         -- 'task' | 'info' | 'reply' | 'completion'
  created_at INTEGER NOT NULL,
  delivered_at INTEGER,             -- NULL = pending
  dedup_key  TEXT,
  UNIQUE(to_session, dedup_key)
);
session_folders (                   -- where a session has lived (moves.rs)
  session_id TEXT NOT NULL,         -- cascade with its session
  path, repo_path, workspace_path, branch,
  head       TEXT,                  -- last commit seen there
  entered_at INTEGER,               -- NULL: before rlord kept history
  left_at    INTEGER,               -- NULL: the current folder
  left_why   TEXT,                  -- moved | recreated | relocated
  by         TEXT                   -- who moved it away
);
```

Derived meta-context (maintained as materialized columns updated on event
insert, so sorting is an indexed query, not a scan):
`last_user_msg_at`, `last_rlord_msg_at`, `last_agent_msg_at`,
`last_state_change_at`, `last_delivery_at`. These are **distinct and honest** — no max-of-six-sources
badge heuristic. `last_user_msg_at` is the user's own prompts only: a
prompt rlord typed into the session moves `last_rlord_msg_at` instead
("Typing into a pane", below). Anything unknowable (e.g. pre-rlord history) is NULL and
displays as "unknown", never as epoch or a guess.

Sort/filter/pivot in CLI, TUI, and MCP all take the same query object:
filter by status/agent/tag/group/archived/project, sort by any derived
timestamp or name or manual order. This is the number-one product feature and
it is just SQL. The one sort that isn't is **usage** (below): SQL orders by
last message, then the daemon re-sorts by the usage it attached.

`session_context` holds a session's background from the overlord: one row
per note (`kind = 'note'`) or link to a related session (`kind = 'link'`,
`body` its id), with `seen_at` once a hook has pushed it to the agent.
See "Session background".

**rlord creates its files private to the user.** They hold prompts,
launch commands, transcript excerpts and the overlord's notes. Its
folders (the data dir, the config dir, the log dir on Linux) are created
0700, and `state.db`, the log file, the Codex gate and per-session files
0600, at creation, by `rlord_core::private` (`dir`, `dir_under`, `touch`,
`append`, `write`). Every place that may be first to make one goes
through it: `Db::open`, the daemon lock, tmux's conf and profile files,
the Codex gate, the hook spool, `config init` and config writes, the
daemon log. SQLite gives `-wal` and `-shm` the DB file's mode. Existing
installs are not tightened (the user's decision): a folder or file made
before this keeps its mode. (The runtime dir is `Daemon::bind`'s: 0700,
set on every start, since its socket is the trust boundary.)

### Usage (the list's Usage column)

Each `session.list` / `session.get` row carries `usage` (`turns`,
`tokens`, `context`, `window`, `context_pct`; null while unknown), from
`core::usage::of(transcript)`, filled in by `daemon::usage` after the DB
lock is released:

- **turns** = prompts the human typed (`Line::prompt`); **tokens** = input
  not read from a cache (cache writes count) plus output; **context** = the
  last request's whole context. Claude writes one API message over several
  lines that repeat its usage: it counts once (`Line::message_id`).
- JSONL transcripts: the counts ride on `transcript_stats`' incremental
  cursor (only appended bytes are parsed) and are saved with it in
  `transcript_cursors`. OpenCode: indexed look-ups in `session_v2` /
  `session_message` only, cached until the database or its WAL changes.
- Claude messages Claude Code made up (`"model":"<synthetic>"`, e.g. an
  API error) and any with zero context aren't requests: they don't move
  the totals or the context. `[Request interrupted by user…]` lines aren't
  prompts.
- **Window**: what the agent reports (Codex's `model_context_window`);
  else a configured `[1m]` model is 1M (the transcript names the model
  alone); else `models::context_window` (a per-family table; a 200k model
  that sent more than 200k is taken as its 1M variant). Unknown → no
  `context_pct`, shown as `–`.
- **A request never reads a whole transcript.** It reads what was
  appended since the last read, at most 4 MB. A position that fell out of
  memory (`STATS_CURSOR_CAP`) is reloaded from `transcript_cursors`, each
  just before its row is read (all at once would evict rows not yet
  reached), so long archived lists don't re-read files. The worker reloads
  a saved position before reading too. `session.subagents` (every TUI
  selection, MCP `get_session`) follows the same bound for the main
  transcript and each sub-agent's: a sub-agent transcript with no
  position or more than 4 MB behind isn't read on the request; the
  session goes to the warm-up (`Job::Full`, so it shows as loading) and
  the request answers with the rows as they are. A transcript with no position,
  or more than 4 MB behind, goes to the warm-up worker (`Job::Usage`, its
  own pending set, so it doesn't mark sub-agents loading); the row says
  `usage_loading` meanwhile. Once read it can be queued again; one whose
  read failed isn't, this run. `session.get` (one row) may read an
  unread transcript of at most 4 MB itself.
- OpenCode rows are read per database over one connection
  (`usage::of_opencode`).
- The measure is `SessionQuery::usage` (the TUI sends its current one),
  else config `usage`. `SortMode::Usage` sorts by it: pinned first, most
  first, unknown last; equals stay most recently active first, reversed
  or not. The toolbar names the measure (the column may be hidden for
  width). Clicking the Usage header sorts or reverses like any other
  header; it doesn't switch the measure (`:usage`, config or the
  overlord's `set_list_view` do).
- Known limits, accepted: the list refetches on daemon change notices,
  so tokens and context move at turn boundaries, not mid-turn; a Claude
  message split across a daemon restart can count twice (the last
  counted message id isn't saved); a list of more archived sessions than
  `STATS_CURSOR_CAP` reloads evicted positions from the DB on each list
  (DB reads, no file reads). New model families need adding to
  `models::context_window` (issue #56).

## tmux supervisor

- One tmux session per rlord session, named `rlord_<ulid>` — the name is an
  id, never derived from the display name (rename ≠ tmux churn).
- Launch: `tmux new-session -d -s rlord_<id> -c <project> <agent argv>` with
  `RLORD_SESSION_ID=<id>` (and agent-specific env) exported into the pane.
- Restart/resume: adapter builds the resume argv → `respawn-pane -k` if the
  tmux session survives, else recreate. Spawn-lock per session prevents
  restart storms.
- Attach: TUI suspends itself and execs `tmux attach -t rlord_<id>` (detach
  returns to the TUI); CLI `rlord attach <name|id>` does the same.
- Reboot recovery: on daemon start, reconcile DB vs `tmux ls`. Sessions whose
  tmux is gone become status `stopped(resumable)`. Auto-resume is a per-session
  policy flag (default off: a crash and an intentional kill look alike — but
  opt-in-able per session or group).

## Agent adapter contract

`rlord_core::agents::Agent` (an enum, one variant per agent; each agent's
facts live in its module) is what the rest of rlord asks:

- **Commands**: `launch` (a new conversation; returns the id and transcript
  path when rlord can choose them), `resume`, the same `launch` for a
  fresh conversation in the pane, and `fork` (a user fork: the agent's
  own command, `Fork::Native`; or its server first, `Fork::Server`, then
  `open_fork`). See "Forking a session".
- **Identity**: `mints_id`. Claude takes a caller-chosen id (`--session-id`),
  so the transcript path is known at launch. Codex assigns its own: the id
  is bound from the first hook that carries it (`trust = hook`), or, while
  hooks aren't trusted, from Codex's thread index (the thread started in the
  session's folder since launch; `trust = minted`, rlord's own attribution,
  confirmed by a later hook). Only `minted` or `hook` ids resume; a
  `scavenged` one never does. A Codex session with no bound id can't resume.
  OpenCode takes a caller-chosen id too, but its TUI creates a session
  only with the first message and has no model flag: the pane command
  first creates the session through OpenCode's server (`opencode api POST
  /api/session`, with the id, folder and model), then execs the TUI on it
  (`opencode -s <ses_…>`). `Launch::deferred` names the model
  for `daemon::opencode` to confirm afterwards (set it if the create step
  didn't take; log it if it can't be).
- **First prompt off argv** (`daemon::first_prompt`): a start that carries
  the user's words writes them (with any background pointer line) to
  `<data>/sessions/<id>/prompt.md` (0600), so they never show in `ps`,
  the pane command, `launched_args` or the `launched` event, and aren't
  bound by the argument limit. Codex gets a fixed line naming the file as
  its prompt (`first_prompt::pointer_line`, starting `[rlord session
  <id>]` so a clipped first message still tells sessions apart; that line
  is what its conversation is bound by). Anything that shows a
  conversation's task (triage, summaries, `session_brief`) reads the
  launch spec's words in its place (`first_prompt::task`). OpenCode's is
  POSTed to its server (`POST /api/session/<id>/prompt`, `{text}`) once
  the session exists and its model is settled (kv `first_prompt:<id>`,
  carried over a restart, `opencode::apply_first_prompt`). The POST is
  made under the session's lock, after checking the hold is unchanged and
  the session is neither stopped nor archived. Refused (no connection,
  the request not fully written, a 4xx answer) or not there after 30s:
  it is typed in at the first idle turn from its own slot
  (`send::queue_first`, before and apart from the overlord's queued
  messages). Sent with no answer back, or any other non-2xx answer:
  logged as unknown, never typed again (it may have run). A session that
  stops first keeps it (file and kv, marked `stopped`) for its restart
  to send; one archived or with no row has it settled (a failed read
  or an unreadable file keeps it for the next pass). The file is removed
  once it is sent, typed or settled, and on archive; the log has a
  `first_prompt` event. Whatever rlord types into the session waits
  until the first prompt has gone, and 15s after it is sent or typed.
  Claude reads the file on stdin
  (`exec … < prompt.md`; `first_prompt::CLAUDE_STDIN`). It needs an
  interactive `claude` that takes piped stdin as its first prompt and
  keeps its terminal (checked on Claude Code 2.1.327).
  Fixed text with no user words (`context::pointer_only`) stays on argv.
- **Hooks**: `install_hooks` merges `rlord hook emit <agent>` into the
  agent's hooks file (Claude `settings.json`, Codex `hooks.json`; same
  shape, others' hooks kept, one backup), `map_hook_event` turns an event
  into (log kind, status). Codex hooks need the user's trust (`/hooks`);
  rlord never bypasses it. OpenCode has none (`uses_hooks` is false).
- **Transcripts**: where a conversation is written (`transcript_path`,
  `all_transcripts`), read through `agents::transcript` into one shape for
  every consumer (excerpts, stats, search/read, context size, model, turn
  state). An OpenCode conversation is rows in OpenCode's SQLite database
  (`session_v2`, `session_message`), not a file: its "path" is
  `<opencode.db>/<session id>`, and `agents::opencode` answers the same
  questions from the database (opened read-only; only those two tables,
  since the database also holds OpenCode's credentials).
- **Capabilities**: `has_remote_control`, `tracks_subagents`,
  `runs_overlord`, `importable` (callers ask instead of comparing names).
  Every agent runs the overlord; the other three are Claude-only today.

Status has more than one source, and that is not part of `Agent`: hook
events (`methods::hook_emit`); for agents not reporting through hooks
`daemon::discover` (the agent's own index and transcript tail, a slow
tick); and for OpenCode `daemon::opencode`. OpenCode v2 runs one
background server per user (address and password in its `service.json`,
re-read on every connect) and the TUI in the pane is a client of it, so
that task holds one connection to the server's event stream
(`agents::opencode_service`: filtered event types, no replay), matches
events to sessions by the minted id, resyncs after each connect from
OpenCode's session rows, checked against the turns the server says are
running (`GET /api/session/active`: a row left "busy" by a server that
died mid-turn is over), and the server's pending permissions and forms,
falls back to the session rows alone while no server is reachable, and
takes "stopped" from the pane. It runs only while there are live OpenCode
sessions. Archive summaries are written by the session's own agent
(`claude::summary_argv`, `codex::summary_argv`: one-shot, nothing saved,
nothing it could change; OpenCode: its server's `generate` call, which
adds nothing to the conversation, else a throwaway archived session that
is deleted afterwards).

### Sessions that change folder (`daemon/src/moves.rs`)

A session's folder (`project_path`, with `repo_path`, `workspace_path`
and `branch`) is where its agent files the conversation, not where its
shell is: that is where a resume finds it.

| | Bound to a folder by | Moves | What rlord does | Recovered to another folder |
|---|---|---|---|---|
| Claude Code | its transcript at `<config>/projects/<slug of the folder>/<id>.jsonl`; `--resume` looks under the slug of the folder it runs in | it can enter another worktree itself: same id, transcript now under the new slug | follows it (hook, restart look), `rlord move` | its transcript and `<id>/` side directory copied under the new folder's slug (`claude::relocate`) |
| Codex | its thread (rollouts by date, not folder) | never by itself | a restart in a missing folder is refused | resumed by id; `-c tui.resume_cwd="current"` when the thread's `cwd` differs (`moves::codex_elsewhere`) |
| OpenCode | its session row's `directory` on its server | not from outside OpenCode | a restart in a missing folder is refused | not possible: recreate in place or archive |

- **A move (Claude)**: a hook of the session's own conversation whose
  `transcript_path` sits in a project directory that isn't the slug of
  the row's folder. `cwd` alone is never the test (a `cd` into a
  subfolder or another repo changes it, not where the transcript is
  filed). The new folder is the nearest ancestor of the hook's `cwd`
  whose slug is that directory's name (the slug is lossy; `cwd` gives the
  candidates), and must be a directory; else nothing changes yet.
  Worked out before the DB lock (`moves::from_hook`, git for the new
  place) on `SessionStart`, `UserPromptSubmit`, `Stop` and `StopFailure`,
  applied only if the row is still where it was read. Never from a
  replayed hook, another conversation, or a hook from outside the pane.
- **At a restart** (`moves::restart_place`, looked at before the DB lock:
  `Daemon::restart_look`): a Claude conversation's current transcript is
  the stored `transcripts.source_path`, else the newest copy in any
  project directory (one `read_dir`, a stat each). Under the row's folder:
  as is (not just any copy there: a move missed while rlord was down
  leaves an older one behind; the stored one there is checked first, with
  no look through the projects). Elsewhere: repoint to its folder (a
  `cwd` in it matching its directory, `import::claude_folder_of`), or
  refuse when that folder is gone, with the `git worktree add` line that
  brings it back (that folder's branch from the transcript's `gitBranch`,
  else left out and said so). A move goes by the same transcript. Nowhere, folder there: a new conversation under the same id,
  said in the `restarted` event (`conversation`). Every agent: a folder
  that isn't a directory refuses the restart (tmux would start the pane
  somewhere else). Nothing is written before the pane starts: the move
  is recorded once it is up (`moves::settle_restart`).
- **By hand**: `rlord move <session> [path]`, MCP `move_session`
  (`session.move`, under the session's lock; checked before the DB lock,
  `moves::plan_move`, applied under it if the row is unchanged). Claude
  sessions only. Without a path, the folder its conversation is filed
  under. Refused: a path that isn't a folder, a conversation filed under
  another folder (named; when that folder is gone, how to put it back:
  Claude resumes it only from there), and a running session unless its
  conversation is under the path.
- A repoint writes the four columns, closes the session's open
  `session_folders` row and opens one for the new place (one
  transaction, `Db::set_place`), and logs `moved` `{from, to, by:
  hook|restart|user|overlord|session, why: moved|recreated|relocated}`.
  Following a move changes rlord's record only. Overlords are never
  repointed (their folder is rlord's), nor is a fork still to be made
  (`fork::pending`). A moved parent is forked from its new folder.
- **Folder history**: `session_folders` keeps every folder a session
  lived in (first row at creation; a session from before the table gets
  its rows at its first move or recheck). While a session runs, the
  recheck pass keeps the open row's branch and commit current, and every
  stop records them while the folder is still there (`session.stop` /
  `archive`, `SessionEnd` on a thread of their own, after the answer; a
  dead pane: `recheck::note_head`) — what a recovery starts from once the
  worktree is gone. The checker's folder looks run after its pane pass,
  round robin within a 15 s budget, each git read bounded at 2 s, and
  skip git when the checkout's `logs/HEAD` hasn't changed since the last
  read. Any repoint clears the checker's `folder_gone` mark. `get_session` shows `folders`, current first, at most 20.
- **A folder gone is computed, not stored**: `moves::annotate_folders`
  (one stat per listed row, archived rows and overlords skipped) sets
  `folder_gone` on the list's rows; it clears by itself when the folder
  comes back. It isn't a status. `folder:gone` filters on it after
  annotating. The recheck pass logs `folder_gone` once (two looks in a
  row, kv `folder_gone:<id>`) and `folder_back`; `attention.list` lists
  running ones (`folder_gone`). rlord stops, moves or sends nothing by
  itself.
- **Recovery** (`daemon/src/recover.rs`, plain code): the target is the
  row's folder when it is gone, else (Claude) the gone folder its
  current transcript is filed under. Options from git (no network): a
  Claude conversation filed under another folder that is there
  (`conversation`: followed, the record only; the default), the
  same path on its branch when the branch is checked out nowhere
  (`recreate`; a stale registration of a worktree removed with `rm` is
  cleared first, only that one), where its branch is checked out
  (`checkout`), a new branch of the same name at the same path from the
  recorded commit or the base when the branch is gone (`recreate_new`),
  the main checkout (`main`), a named folder (`path`), `archive`. The
  first of conversation, recreate, checkout, recreate_new, path is the
  default; never archive. A `session.move {path}` without `how` is that
  recovery only when the session has something to recover and its
  conversation isn't filed under the path already
  (`recover::path_is_recovery`); else the plain repoint (the CLI and the
  overlord agree). The TUI's Enter restarts first (a missed Claude move
  is followed); only a `folder_gone` refusal opens the dialog, which
  opens at once and gets its options off the UI thread. A locked
  worktree registration (a drive not mounted?) is never put back or
  forced: no recreate option, a hint with `git worktree unlock`.
  `merged` only changes the hint, and is said only of work of its own
  now in the base: an existing branch whose reflog has a commit and
  whose tip is in the base; a gone branch whose checkout moved (first
  commit seen there differs from the last) to a commit in the base.
  `session.get` carries them as `folder_recovery` only when asked
  (`recovery: true`, or `"if_gone"` for a marked row: the overlord's
  `get_session`); `session.move {how, path?}`
  carries one out under the session's lock: only with no agent alive in
  its pane (stopped, `error`, or its pane gone: the pane is the test, not
  the status), the
  option re-checked, the folder made or the conversation copied outside
  the DB lock, recorded under it only if the row is unchanged (else the
  worktree it made is removed: the branch too only if it made that).
- **The one place rlord writes into an agent's storage**: a Claude
  recovery to another folder copies its `<id>/` side directory and then
  the transcript (each to a temporary name first, then renamed in that
  order; a failed copy removes what the call made; symlinks not
  followed; past 5,000 files or 2 GB nothing is copied). Copy only: the
  original is never moved, edited or deleted. A copy already there is
  kept when at least as large and no older, replaced when smaller and
  older, else refused; a side file there is replaced only when smaller
  and no newer. The transcript source moves to the copy, and the read
  position with it when the copy was made now (a kept copy keeps its
  own), so stats and search don't count it twice. Same-path
  recovery touches no agent's storage.

### Codex on its shared background server (daemon mode)

Codex runs one app-server daemon per user; a TUI started without
`--no-daemon` is a client of it, and the daemon runs the turn and its
hooks. `[session] codex_daemon` (off by default) puts new Codex sessions
there: launch spec `codex_host = "daemon"`, set only at creation
(`methods::session_new`), never for the overlord or a session whose
internal `extra_args` need the pane (only rlord's own wiring passes those;
`codex::needs_embedded`: Codex runs any `-c` / `--config`, `--enable`,
`--disable` or `--search`, in any of their spellings (`-cK=V`,
`--config=V`, …), in the TUI's own process; `-m` / `--model` doesn't). So
a daemon-mode pane can't be given `-c check_for_update_on_startup=false`
(the overlord's) and, like an in-pane session, can open on Codex's update
prompt. `spec_args` adds `--no-daemon` for every other Codex session. The
rest is `daemon/src/codex_daemon.rs`, with the client in
`agents::codex_server`. Daemon mode is plumbing: no new-session hint or
list marker, only the details line (`codex  shared server · its turn goes
on when the pane closes`).

- **Hooks go by thread, not pane.** The daemon's hooks carry the
  environment of whatever started the daemon. So a daemon-mode pane gets
  no `RLORD_SESSION_ID` (unset, so a daemon its TUI starts can't pass one
  on), and rlord starts the daemon itself (`codex app-server daemon
  start`, `RLORD_SESSION_ID`, `TMUX` and `TMUX_PANE` removed) before such
  a pane when none runs, with Codex's own folder first on `PATH` as the
  pane has it (not tried again for a minute after a failed start, never
  failing the launch; when none runs and rlord didn't start one, the pane's TUI does,
  with the pane's environment, or runs the turn in the pane). `rlord hook
  emit codex` without `RLORD_SESSION_ID` reads the gate file
  (`<data>/codex-daemon-threads`, `agents::codex_gate`: each live
  daemon-mode session's bound thread, and the folder of each still waiting
  for one) and sends only what it admits, marked `by: "thread"`; anything
  else exits after that one read, unspooled. `codex_daemon::route` decides
  whose an event is: a live daemon-mode session bound to its thread
  (whoever the event says sent it), else the session `RLORD_SESSION_ID`
  names if that one is in the pane, else a first `SessionStart` in the
  folder of exactly one waiting daemon-mode session, from a thread started
  fresh (`source` `startup` or none, `codex_gate::starts_fresh`): a
  `fork` there, such as the `codex exec fork` of rlord's archive summary
  of another session, never binds it. A stopped session's
  thread is ignored. Matched by thread, there is no pane check
  (`foreign_hook`), and a `SessionEnd` while the pane is up is ignored (a
  client leaving ends nothing). `sync_gate` rewrites the file whenever
  sessions change, and every `discover` pass.
- **Binding** without trusted hooks: Codex's index lists a daemon thread
  as an app-server client's (`source = 'vscode'`), which
  `codex::threads_started_in` accepts for daemon-mode sessions only.
- **A pane that ends isn't a stopped agent.** `discover` asks the daemon
  (`thread/read`; the transcript when it can't be asked) every few passes
  and stops the session only once no turn runs; meanwhile it stays as the
  hooks say, logged once as `pane_gone_turn_running`.
- **Fresh restarts don't interrupt**: `session_fresh` is used only for
  the overlord ("Fresh restarts" below), which never runs on the daemon.
  It refuses a daemon-mode session: it would leave the turn running there
  while a new thread starts.
- **Stop and archive interrupt first**, before the DB lock: Escape into
  the pane when it is up with no dialog (it interrupts from any client),
  else `turn/interrupt`; then up to 4s for the turn to end. The answer and
  the log say `turn: interrupted | still_running`.
- **Restart re-attaches** (`codex resume <id>` without `--no-daemon`).
- **Launch, then bind; never create the thread first.** A thread made by
  `thread/start` has no rollout until its first turn, so `codex resume
  <id>` on it fails ("no rollout found for thread id"; 0.167.2 / daemon
  0.169.0). The pane's TUI creates it; binding is as above.
- **Another client on the same thread**: a turn started there streams
  into the rlord pane, but the pane's composer reads as idle (`› Ask
  Codex…`, no "esc to interrupt"), so `Agent::at_prompt` alone can't tell.
  Its hooks are matched by thread, so the session turns working and
  `send_to_session` and held deliveries wait. Typing itself also asks the
  daemon (`send::type_message`, `codex_daemon::busy_for_send`, half a
  second per step) and holds back while any turn runs on the thread,
  waiting on input included (a usage-limit resume too, which doesn't wait
  on the status). What's left: a daemon that can't be asked (the status
  decides), and a thread the session isn't bound to (after `/clear` or
  `/new`).
  Escape in either client interrupts.
- **The control socket** (`~/.codex/app-server-control/
  app-server-control.sock`) speaks JSON-RPC over WebSocket over the Unix
  socket. rlord's client only reads (`thread/read`, `thread/turns/list`)
  and interrupts; it never subscribes to a thread. The daemon keeps the
  first `clientInfo.name` it is given after it starts as the originator of
  the threads it then creates, so the client gives the TUI's own name.
- rlord never runs `daemon update`, `restart` or `stop`; the daemon updates
  itself and can be newer than the CLI (`rlord agents` shows its version
  then).

## Status engine

Same three-tier degradation the research validated, implemented once:

1. **Native events** (Claude and Codex hooks; OpenCode's server events),
   freshness-windowed.
   Vocabulary: `starting | working | waiting_input | idle | stopped | error`.
2. **Pane hints** — OSC pane-title spinner check (zero-capture fast path).
3. **Pane capture + patterns** — via the control-mode stream where possible;
   activity-gated capture otherwise; error-banner classification for Claude.

Every status transition is an `events` row and a push to subscribers; that is
what makes the TUI live and `last_state_change_at` trustworthy.

Claude starts some turns with no `UserPromptSubmit`: a prompt queued while
it worked, and after the user's `!` shell command. Their `Stop` arrives
while the session is already idle. So a tool call finishing
(`PostToolUse`) from the session's own agent (no `agent_id`) while `idle`
sets `working` (`methods::wakes_idle`), but only when the transcript's
tail shows a turn open that began after the last turn's end (read before
the DB lock is taken, and only past the cheap checks): a tool hook alone
would leave the session working with nothing to set it back. Live
hooks only, never a replayed one. A background task finishing does run `UserPromptSubmit` (Claude Code
2.1.327); a hook prompt that starts with `<task-notification>` (how the
transcript shows that wake) is logged with `wake: true`.

Why a session waits is kept beside its status (`attention_reason`):
`permission` or `question` while it needs you (a question wins over the
permission request Claude fires with it), `finished` or `failed` once the
turn is over (`StopFailure`); a prompt, a start or a stop clears it. One
rule (`daemon/src/reason.rs`) for every path that changes a status: the
hooks, OpenCode, `discover`, rlord's own moves, the reconcile.

### Stale statuses re-checked (`daemon/src/recheck.rs`)

A stored status moves only when an event moves it. An agent that crashed
without its `SessionEnd` leaves a live status behind on a dead pane.
Once at daemon start and then every minute, plain code looks at the
sessions that follow hooks (Claude, and Codex with trusted hooks;
`discover` and `opencode.rs` watch their own). In between, every 3s, a
fast pass looks only at the ones that went `starting` in the last minute
(none: no tmux call), so a start that fails shows within seconds:

- One `list-panes -a` a pass reads each tmux session's agent pane where
  it is certain: the pinned `@rlord_pane` when it is in the session;
  with no pin, the session's only pane. A pin whose pane isn't in the
  session (moved by `join-pane`, or gone), or no pin and several panes:
  no verdict. Skipped with no live session to look at.
- A session is stopped only when its tmux session is there under its
  stored name and that pane's program exited, on two answered looks of
  the same pane id in a row, with its status time unchanged. The stop
  goes through `discover`'s stop (`session_end` from the pane; the
  needs-you parties are dropped).
- The stop takes the session's lock (a restart through rlord holds it),
  asks tmux again (the same pane still dead), then, under the DB lock
  with no tmux call, stops only if the session is still as it was read:
  its status, when that changed, and its message times.
- `respawn-pane -k` keeps the pane id: a restart is caught by the pane
  being live again, by the status time when it moves, and by the lock.
  `respawn_pane` pins the pane it used and keeps it on screen when it
  exits (best effort).
- No verdict: a tmux session missing under the stored name (killed, or
  renamed outside rlord: the startup reconcile handles a missing one),
  and any tmux failure, "no server running" included (the counts start
  again).
- **A failed start.** A pane that died with a nonzero exit status while
  its session was still `starting`, within a minute of the start
  (`discover::just_started`: the state time, restamped at every restart,
  else `created_at` for a new session or fork; later, its hooks never
  came and its agent ran). Exit 0 (a quit before any hook) or a status
  tmux can't give (a signal, the pane gone) is an ordinary stop. From
  this check's stop, `discover`'s or `opencode.rs`'s (one
  `discover::stop_from_pane`), is stored `stopped` all the same, so Enter
  restarts it, but logged `start_failed` and kept under kv
  `start_failed:<id>` `{at, exit, text}` (the pane's exit status and last
  lines, clipped to 400 chars: `tmux::dead_pane_report`, read before the
  DB lock). The list shows it as `error` (`start_error` on the row, first
  in `shown_status`'s precedence; `status:error` filters it; the
  overlord's rows carry it clipped, and triage counts it as news). Any
  live status, or an archive, drops the key. Storing `error` instead would break the many places that
  read "not stopped" as running.

### Usage limits (`daemon/src/limits.rs`)

"Limited" is not a stored status: it is read from the transcript and laid
over the status in what the list, the CLI and `list_sessions` show, so
hooks and `discover` keep the stored status to themselves.

- **Detection** is `transcript::limit_hit`, on the transcript's tail.
  Claude Code ends a turn that hit a usage limit with a synthetic
  assistant line: `isApiErrorMessage: true`, `apiError:
  "usage_limit_reached"`, `error: "rate_limit"`, the limit's `status:
  "rejected"`, and the reset time as
  epoch seconds in `apiErrorParams.rate_limit_info.resetsAt` (also
  `quotaLimits.resetsAt`), with `rateLimitType` (`five_hour`). The text
  ("You've hit your 5-hour limit · resets 1:30pm (America/Los_Angeles)")
  is never parsed. Other API errors carry `isApiErrorMessage` too
  (`apiError: "computer_slept"`), so that flag alone is not enough, and
  neither is `error: "rate_limit"`: a plain 429 the CLI retries has it
  too. It takes `apiError: "usage_limit_reached"` or `status:
  "rejected"`. The turn ends through the `StopFailure` hook (any API
  error), not `Stop`, so rlord installs that hook too and maps it to
  `idle`; the hook doesn't say which error, so the transcript is still
  what tells a limit. Seen on Claude Code 2.1.322.
  **Codex** (0.167, from its source: no real one seen yet) keeps no line
  of its own for a limit: its `error` event isn't written to the
  rollout. The turn's `task_complete` carries the error that ended it,
  `codex_error_info: "usage_limit_exceeded"` (`codex::limit_ended`;
  that also covers an API key out of quota, which has no reset), and
  just before it a `token_count` holds the 429's rate-limit snapshot
  with the exhausted window at `used_percent` 100. The reset is that
  window's `resets_at` (epoch seconds); Codex's own tests send the 429
  without one, so failing that it is the same window's `resets_at` from
  an earlier `token_count` in the tail (every answer carries one). No
  exhausted window, or no reset found: not a limit (`codex::limit_reset`).
  The error's text ("try again at 3:00 PM") is never parsed.
  **OpenCode** (2.2.7, from its source) records a refused step on its
  assistant row: `finish: "error"`, `time.completed`, `error: {type,
  status, response: {body}, retryAfterMs}`. Its own service's limits
  have a reset, worked out as OpenCode's timeline does
  (`opencode::usage_limit`): `provider.free-limit` and
  `provider.go-limit` reset `retryAfterMs` after the step ended (at most
  45 days), `provider.budget-limit` and `provider.model-budget-limit` at
  the `resetsAt` in the response body. Other types have no reset
  (`provider.chatgpt-limit`, `provider.quota`) or are throttles OpenCode
  retries itself (`provider.rate-limit`). A conversation is limited when
  its latest assistant row is one, touched by a `user` row after it
  (`opencode::limit_hit`: two indexed look-ups in `session_message`).
- A session is limited while that record is the last thing in its
  conversation (no prompt the user typed and no real answer after it:
  `LimitHit::touched`) and the reset time is ahead. A tick (15s) stats
  each live session's transcript and re-reads only those that changed
  (an OpenCode conversation, rows rather than a file, is read every tick)
  (one scan at a time; a file's stamp is kept only once what was read
  from it is saved; a tail without `usage_limit_reached`, `"rejected"`
  or `usage_limit_exceeded` isn't parsed; a record with no readable time is dated when first
  seen, `limits::dated`);
  kv `limits` holds the current ones, each until a minute past its
  reset (`limits::held`), and rows carry `limit` (`limits::annotate`:
  `reset` once the reset time has passed, shown as "limit reset").
- **Nothing else is typed into a limited session** (it would only get
  another limit reply). `send_to_session` refuses it ("stopped on a usage
  limit until …"); with `when_idle`, and for a message already queued,
  it waits for the reset plus a minute, as a resume does
  (`send::refusal`/`next`, from `limits::limited`). Its hook state reads `idle` all the same.
- **Resuming is asked for** (`limits.resume`: the
  `resume_after_limit` tool, `rlord resume-after-limit`, the list's
  menu), **or automatic** with `[limits] auto_resume = true`
  (`limits::auto_schedule`, on the same tick): each limit of a session
  other than an overlord gets the same job, once per limit (kv
  `limit_auto`: `{id: limit at}`, written whenever a job is made or
  rescheduled, whatever the setting, so turning it on later doesn't
  revive a cancelled resume), so a cancelled or given-up job isn't
  remade, and an automatic job (`auto: true`) is never made over a job
  or for a limit marked meanwhile (both checked under the session's
  lock). With the setting off (however: the dialog, a reload, a
  restart), the next tick drops the `auto` jobs, logged as
  `limit_resume_cancelled`; asked-for ones stay. The resume message
  fallback is `LimitsConfig::message`. Unset is off; the code-folder
  form offers it as an optional row while it is unset ("ask me later"
  by default; saved by plain code as the form is sent,
  `limits.auto_resume`), and a
  dialog asks when a listed session is limited and `limits.auto_resume {on}` writes the
  answer to rlord's `config.toml` and takes it without a restart. The
  overlord's `set_auto_resume` tool calls the same method, only on the
  user's explicit request (the user's decision). Turning it off also
  clears the `limit_auto` markers of dropped jobs never sent, so turning
  it back on during the same limit makes them again.
  `limits::native_auto_resume` is the per-agent stand-down slot: true
  for an agent that resumes by itself, and then rlord neither schedules
  nor sends. It is false for all three today. Each session gets a job in kv `limit_resume`, so a daemon
  restart keeps it. `limits::step` decides each tick: wait until reset +
  60s; drop the job if the conversation went on since the limit; else
  type `[limits] resume_message` in through `send::type_message` (under
  the session's lock, with all of `type_into`'s screen checks). It sends
  on `idle`, and on `working` too: the untouched limit record is where
  the turn ended, so a session whose `StopFailure` hook is missing
  (older install) still resumes. Not on `waiting_input`, which is
  blocked on a prompt. For OpenCode, `type_into` holds a resume while the
  status lines under its prompt box show "retrying in <n>"
  (`opencode::retrying`, `send::resume_held`), so the message doesn't
  stack on OpenCode's own retry. Scheduling takes the session's lock, and a job
  only writes back over itself (same `limit_at` and `asked_at`), so
  asking again while a job runs replaces it cleanly. After
  sending, a newer untouched limit record within 15 minutes reschedules
  the job to that reset (five sends at most), unless the user typed a
  prompt since the send (`last_user_msg_at` more than 5s after the
  job's `sent_at`; one closer is taken as the job's own message, should
  its marker have missed): then the session is theirs and the job ends,
  logged as `limit_resume_skipped`. What rlord
  types (the resume itself, a `when_idle` delivery, `send_to_session`)
  never moves `last_user_msg_at` ("Typing into a pane"). The
  record a resume was sent on is kept as `sent_hit` (a hash of its line),
  so it stays the old limit even if nothing gets written after it. The overlords are never
  resumed this way: the user switches to another agent's. Cancelling
  (`limits.resume` with `cancel`) removes the job under the session's
  lock and logs `limit_resume_cancelled`; the limit itself stays.
- **`status:limited`** is not a stored status, so `session.list` takes
  it out of the DB query and keeps the annotated rows with a `limit`
  (or any other status asked for alongside it).

### Background work (`daemon/src/background.rs`)

"Waiting on background work" is not a stored status either. It is laid
over `idle` (your turn) as `async_tasks: N` on the row (with
`async_work`: what and since when). It shows as `◔ bg N` in the list,
`bg N` in `rlord ls`, and status `background work` (with `async_labels`)
in `list_sessions`, `get_session`, `read_screen` and `triage`, with a usage limit's `limited_until`, `limit_reset` and `resume_scheduled` (`mcp::status_fields`). Every row goes through `annotate_status` (remote where it applies, background work, limits, `shown_status`). `status:bg` filters
it. A `waiting_input` session never gets it, and a usage limit is drawn
over it. The daemon decides the precedence once and sets `shown_status`
on each row (limited, else `background`, else the stored status). The
list, `rlord ls` and the MCP tools all read it. (`async_*`, not
`background_*`: `background` is a session's context, `session.context`.)

Status filters: the overlays and the status they are drawn over (your
turn, `background`, `limited`) match `shown_status`, so `status:turn`
leaves out the rows shown as background work or limited. The other
stored statuses (`stopped`, `working`, `error`, …) match the stored
status, so `status:stopped` still finds a stopped session a limit is
drawn over (`shown_status_matches`).

- **Only subagents set it.** An async Agent or a skill forked into the
  background means the session's work goes on. A background shell (`Bash`
  with `run_in_background`) is often a dev server or a watcher that never
  ends, so it never changes the status. Rows carry it as `async_shells`,
  and the details say "2 background shells".
- **Detection** (`agents::background`, Claude Code only;
  `Tracker::advance_within` is where another agent's adapter goes).
  - A launch is a `user` line whose structured `toolUseResult` names the
    work: `agentId` with `isAsync: true` / `status: "async_launched"` (an
    Agent) or `background: true` (a forked skill), or `backgroundTaskId`
    (a shell, also one moved to the background at its timeout).
  - A finish is a later line the harness wrote (never text a user typed)
    holding `<task-notification>` with `<task-id>` and `<status>`
    `completed`, `failed`, `killed` or `stopped`. Most are `attachment`
    lines (`attachment: {type: "queued_command", commandMode:
    "task-notification", prompt}`), the rest `user` lines with
    `origin.kind: "task-notification"`. The `queue-operation` lines that
    carry the same text have no origin field, so they don't count.
  - An id can notify more than once (a resumed agent); a notification
    for an id that isn't open is ignored. A successful `SendMessage` that
    resumes an agent (`toolUseResult: {success: true, resumedAgentId,
    revivedAgentId}`) opens it again, with the label and files it had (the
    last 32 finished agents are remembered).
  - A successful `TaskStop` finishes a task too (`toolUseResult:
    {message: "Successfully stopped task: …", task_id}`); the older
    `KillShell` result has `shell_id`. The tool result's text is never
    parsed.
- **Which sessions.** Live ones whose agent runs, the overlords
  included, plus those stopped or failed less than 15 s ago: a `/clear`
  stops a session for a moment (`SessionEnd`) in the same process, and its
  tasks go on. `Db::live_transcripts` returns ids, paths, statuses and the
  last start of each agent process, using `idx_events_session_kind`. A start is either:
  - a `launched`, `imported`, `forked`, `resumed`, `restarted` or
    `reforked` event (a fork's copied transcript holds the original's
    launches, which don't run in it), or
  - a `session_start` hook event whose `start` is `startup` (recorded
    from the hook's `source`): always a new process, so this also catches
    a restart done outside rlord. `resume` doesn't count: Claude Code sends
    it for an in-process `/resume` too, which may keep the tasks, and a new
    process is certain only when rlord resumed it. `clear` and `compact`
    keep the same process too.

  Open work is forgotten in only these ways besides a finish or a stop
  call:
  - the session has been stopped for more than 15 s, or is archived (its
    state is dropped);
  - its agent process starts again (work launched before the start is
    forgotten, since its tasks died with the old process; so is work with
    no launch time, which can't be placed after the start).

  A `/clear` moves the session to a new transcript in the same process,
  and the open work carries over to it.
- **Read.** A 5s tick takes one stat of each transcript. If its length,
  inode and mtime are unchanged since a read that reached the end of the
  file (a skipped long line included) and didn't fail, nothing is opened, and the subagents'
  own files are stat'ed only while some are open. Otherwise it reads what
  was appended since its byte offset: whole lines only, at most 4 MB a
  session and 16 MB in all per tick (the rest waits for the next), and a longer line is skipped unparsed. A cheap substring check
  picks the lines worth a JSON parse. The first look starts at the last
  4 MB, skipping its first line unless the byte before it is a newline.
  A new inode or a shorter file is read afresh, with the open work
  carried over. The read state is only touched by the scan thread. The
  rows read only what the last tick decided to show, and a change to that
  (going stale included) pushes to the list. This is not
  `transcript_stats`' cursor: that one reads everything unread at once
  and keeps usage totals.
- **Stale guard.** When nothing was written for `STALE_MS` (30 min), the
  subagents are hidden from the status and it shows your turn again, so a
  lost notification (the agent restarted with work running) can't leave
  a session stuck. "Written" is the newest mtime of the transcript and of
  each open subagent's `outputFile` and sidechain transcript (in the
  `subagents` folder of the transcript it was launched in, kept across a
  `/clear`; the 5 most recently started are stat'ed), since subagents write there, not in the
  main transcript. Hidden work stays open: a late notification still
  closes it, and it shows again once its files change. Shells are hidden
  the same way once the transcript itself has been quiet that long.

## Transcript store (raw conversation data)

Both target CLIs already persist **complete structured transcripts as local
JSONL** — the very files their own resume features replay — so getting raw
conversation data into software-land costs parsing, not capture:

- **Claude Code**: `~/.claude/projects/<cwd-slug>/<session-uuid>.jsonl`.
  Typed records (`user`, `assistant`, `system`, `attachment`, …), each with
  `uuid` + `parentUuid` (the conversation is a DAG — forks and subagent
  sidechains included, flagged `isSidechain`), ISO `timestamp`, `cwd`,
  `gitBranch`, `sessionId`, CLI `version`; assistant records embed the full
  API message (text + `tool_use` blocks) plus per-message token usage.
  Because we mint the session UUID, the path is **deterministic at launch** —
  no discovery needed. Hooks also hand us `transcript_path` in every payload.
- **Codex**: `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl` —
  the rollout `codex resume` replays, complete by construction; includes
  cwd/workdir and is attributable to our session via the bound id.
- tmux `pipe-pane` raw capture is deliberately **not** the mechanism —
  terminal output is ANSI redraw soup; the JSONL is the semantic record.
  (Pane capture stays only as a status-detection fallback.)

### Storage split: metadata in SQLite, text on disk

Deliberate decision (not an accident of implementation): **transcript text
never lives in SQLite.** SQLite holds metadata and linking only — which
sessions exist, where their transcript files are, byte offsets ingested, time
ranges covered, agent/project/tags — everything needed to *scope and map*
a search, nothing needed to *perform* one.

The text itself lives as plain files:

```
$XDG_DATA_HOME/robot-overlord/transcripts/<session-ulid>/
  raw.jsonl        # verbatim copy of the agent CLI's file (fidelity; replayable)
  transcript.md    # rendered plaintext: one speaker-labelled turn per block,
                   #   [ts] prefixes, tool calls one-line summarized
  meta.json        # denormalized snapshot of the SQLite row (self-describing dir)
```

Search is **ripgrep-class file search over the `transcript.md` files**, not an
FTS index. Why this wins here:

- **Scale is on grep's side.** A heavy session is ~0.5 MB of JSONL; even years
  of daily use lands in low-GB territory, which rg chews through in tens to
  hundreds of ms warm. FTS5 would buy ranking we don't need at the cost of an
  index to build, sync, and migrate — roughly doubling storage and adding the
  classic index-drift failure mode.
- **The content is code-shaped.** FTS tokenizers mangle identifiers, paths,
  and error strings; regex search is exactly right for "find where we hit
  `ECONNRESET` in the myapp worker".
- **Plain files stay legible.** The user can `rg`/`less` the archive directly,
  back it up, sync it, and it outlives any schema decision. The rendered form
  doubles as a human-readable artifact of the session, not just search fodder.
- **Raw JSONL is grep-hostile** (one escaped mega-line per message), which is
  the whole reason for the rendered `transcript.md`. That render is the *only*
  normalization we commit to — anything cleverer (entity extraction, embedding
  indexes) is explicitly deferred until proven necessary.

Daemon pipeline: watch each live session's transcript (fsnotify + hook-event
triggers) → append-parse new lines (offset-tracked, never full re-reads) →
append rendered turns to `transcript.md` and update derived metadata. Live
sessions and archived sessions thus have identical on-disk shape; **archiving
just stops the tail and marks the row** — the copy already exists.

One search function serves everyone: query + metadata filters (project, agent,
tag, time range, archived?) → SQLite narrows the file set → rg (`--json`) over
those files → hits mapped back to session + timestamp. Exposed as
`rlord search` (human CLI, plus a TUI view), and as the MCP tool
`search_history(query, filters)` so a session can be told "go find how we
solved X in an old conversation" — with `get_context` fetching the surrounding
turns of any hit. Same code path, three doors.

**Durability caveat that makes the store load-bearing**: Claude Code prunes
old transcripts (`cleanupPeriodDays`, default ~30 days), and Codex homes can
be wiped per-account. Our mirror is therefore the durable record — context
outlives the agent CLI's retention policy.

### Parsing & schema drift

The JSONL formats are internal to the agent CLIs and drift across versions.
The design absorbs that instead of fighting it:

1. **Raw is the source of truth; the render is a cache.** `transcript.md` is
   a pure function of `raw.jsonl`, stamped with a `render_version`. A parser
   fix or a new dialect means `rlord render --stale` regenerates renders —
   no data was ever at risk, because we never parse-then-discard.
2. **Dialect cascade, not one struct.** Each line parses to loose JSON first,
   then typed extractors are tried newest-dialect-first (keyed on record
   `type`, observed fields, and the CLI `version` field when present). All
   dialects emit one common `Turn` IR that the renderer and search mapping
   consume. Supporting a new CLI version = add a dialect; old dialects stay,
   so historical archives always re-render.
3. **Tolerant by construction.** Extractors ignore unknown fields and accept
   missing optional ones (serde defaults). A line no dialect claims is still
   preserved verbatim in `raw.jsonl` and rendered as an explicit
   `[unparsed record]` marker turn — nothing silently vanishes.
4. **Corpus-pinned tests.** A fixtures directory holds sanitized real
   transcript samples per CLI version with golden-render tests. The drift
   workflow is mechanical: new CLI version misbehaves → capture fixture →
   extend/add dialect → goldens prove old versions still render byte-stable.
5. **Visibility.** Per-file unparsed-line counts are tracked in metadata and
   surfaced by `rlord doctor`, so drift is noticed when it starts, not
   when a search comes back mysteriously empty.

## Sub-agent tracking (verified 2026-10-27)

Claude Code exposes sub-agents outside the pane, and rlord consumes all of it:

- **Hooks** `SubagentStart` (`agent_id`, `agent_type`, `prompt_id`) and
  `SubagentStop` (`agent_id`, `agent_type`, `agent_transcript_path`,
  `last_assistant_message` = the result, `background_tasks` roster, `effort`)
  fire for interactive sessions via `settings.json` — confirmed with a probe.
- **Disk**: `<project>/<session uuid>/subagents/agent-<id>.meta.json`
  (`agentType`, `description`, `toolUseId`, `spawnDepth`, `requestShape`,
  `finished`) and `agent-<id>.jsonl` (full transcript, `isSidechain`,
  `agentId`, per-message usage). Claude's internal helper agents (title /
  suggestion generators) have an empty `agent_type` and no meta file — they
  are filtered out.

`subagents` table rows are upsert-merged from both sources (hooks for
latency, disk for description/tool-use id/backfill). Token totals keep the
larger value, except that `subagents.counted` records the
`STATS_PARSE_VERSION` they were counted with: totals from older counting
(or marked by `rlord reset --rescan`) are replaced by the next count from
the agent's transcript, even when lower. A sub-agent transcript that
couldn't be read gives zeros, not a count: those use the keep-the-larger
upsert. So bumping the parse version
needs no data migration: a live session is recounted by the warm-up, an
archived one when it's next viewed. `sessions` carry
`agents_running`/`agents_total`. Surfaces: TUI details card + `⚙N` in the
list, `rlord subagents`, `rlord show`. Sub-agent transcripts will join the
transcript store so `rlord search` covers them.

## Inter-session messaging

**Built today:** the overlord's `send_to_session` (see "Passing work to
a session" under "The overlord"): OpenCode's server queue, Claude's
and Codex's Stop-hook block mid-turn (at most 3 delivered in a row;
`send::CODEX_STOP_CLAIM` for Codex), and the idle paste. The mailbox and pull tool described here are the original design
and are not built; a session's background ("Session background") reaches
it through its hooks.

Durable mailbox in the daemon; **delivery is channel-ranked per adapter**,
keystroke injection last:

1. **Pull (MCP)** — the recipient agent calls `check_messages` whenever it
   likes; the tool also appears in results of other rlord tool calls as a
   pending-count hint. Zero-risk, always available.
2. **Next-turn injection (Claude)** — recipient busy: its Stop hook drains the
   mailbox and returns `{decision:"block", reason:<messages>}`, so mail
   becomes the next turn. Consecutive-block cap (3) to prevent token-burn
   loops.
3. **Idle nudge (fallback)** — recipient idle at a confirmed prompt: inject
   text via `send-keys`/`paste-buffer` with post-send verification. Only used
   when 1–2 can't apply (non-Claude agents without a hook channel), because
   typing into a pane is the fragile path.

Semantics: at-least-once with `dedup_key`; `delivered_at` stamped only on
confirmed delivery; undeliverable → dead-letter event with a typed reason.
Completion reporting is just a message of kind `completion` — no magic pane
sentinels; a worker reports done via the MCP tool (or the human does via CLI).

## Control surfaces

### Internal API (the single implementation)

JSON-RPC over `$XDG_RUNTIME_DIR/robot-overlord/daemon.sock` (perms 0700 dir /
0600 socket — the socket is root-of-trust). The `rlord` binary listens on
nothing else: the only network listener is the opt-in web plugin's, on
`127.0.0.1` ("Web UI" below).
Methods, grouped: `session.{list,get,create,launch,restart,stop,archive,
unarchive,rename,set_tags,set_group,fork}`, `msg.{send,list,ack}`,
`events.{query,subscribe}`, `agent.{install,doctor}`. `subscribe` upgrades the
connection to a push stream (status changes, new messages, session CRUD).

### MCP server

The daemon serves MCP; each agent session gets it via a stdio shim in its
`.mcp.json`: `rlord mcp` (proxies stdio ↔ UDS; the overlord's adds
`--overlord`, see below). Because the shim runs
inside the pane, it inherits `RLORD_SESSION_ID` — **caller identity is
automatic**, so tools can default "me" and enforce policy (e.g. rate limits,
no self-restart).

Three modes. `rlord mcp` alone is read-only, for any agent session to add:
the daemon lists and accepts only `mcp::READ_ONLY_TOOLS` (look-ups that
change no session, tag, view, watermark or UI state and run no agent CLI
or model), refuses any other call, and the shim never autostarts a
daemon. `rlord mcp --overlord` serves every tool; only the overlord's
config passes it (`agents::mcp_args`, shared by every agent's wiring). The
shim sends `overlord: true` with `mcp.tools` / `mcp.call`; without it the
daemon treats the caller as read-only. A test makes every tool sit in
exactly one of the read-only and mutating lists. The gate trusts the shim: it
keeps an agent that added plain `rlord mcp` to look-ups, but it is no
boundary against local processes, which can reach the socket anyway.

The third, `rlord mcp --session --token-file <p>` (server
`rlord_session`), is a worker session's rlord toolset
(`session_tools.rs`), bound to one session by a token. RPC `sctx.tools`
/ `sctx.call` take the token and nothing else naming a session. `rlord
context <tool> key=value… [--json '{…}']` is the same surface through
the shell (each pair typed by the tool's schema: booleans, numbers,
comma lists). Workers get the overlord's tools as well as their own
look-ups: the read-only limit was never a boundary (a worker has a
shell, the CLI and the socket), and what really differs between a tool
and a CLI call is the permission prompt. So: **only look-ups are
pre-approved; every tool that changes something goes through the
agent's own permission prompt**, the same gate a CLI call through its
shell gets.

- **The list** (`mcp::worker_tools`): the session's own look-ups
  (`session_tools::tools`: `session_brief`, `related_sessions`,
  `session_summary`, `search_history`, `read_history`), then `mcp::tools()`
  without `mcp::WORKER_HIDDEN` (the review watermark `triage` /
  `mark_reviewed`, `recall`, the user settings `set_code_folder` and
  `set_auto_resume` (changed only on the user's word), `set_list_dividers`
  (the user's own list), `resume_after_limit`
  (overlord upkeep that fans out to every limited session),
  `compact_session` (it throws away detail of another session's context,
  the overlord's call when it routes work; a worker is mid-turn while it
  calls, so can't compact itself), the import flow, and the
  overlord's own `search_history` / `read_history`). Descriptions in the
  overlord's voice are replaced (`WORKER_WORDING`); every `session`
  parameter offers `self`; `annotations.readOnlyHint` is true exactly for
  `mcp::WORKER_PREAPPROVED` (the session's own tools, `READ_ONLY_TOOLS`
  not hidden, plus `get_session_defaults` and `list_agents`, which run
  agent CLIs but change nothing). A test places every tool in exactly one
  of hidden, pre-approved or prompting; another caps the list's size (it
  is loaded into every worker's context).
- **Dispatch** (`session_tools::call`): the token's session is the caller;
  the tool must be on the worker list; `self` in `session`, `sessions`,
  `related`, `add_related` and `changes[].session` becomes the caller's id
  (no id from the arguments ever says who calls). Then refusals in plain
  code: `session_action` stop/archive/restart on itself and
  `remote_control` on/off on itself (either restarts it, ending the turn
  making the call), `send_to_session` to itself, and any tool, look-ups
  included, naming an overlord or a session in an overlord's folder (as
  a target or in `related` / `add_related`). Then
  the
  limits, then its own look-up (`run`) or `mcp::call_as(d,
  &Caller::Session{..}, …)`. The overlord's `mcp::call` is `call_as(…,
  &Caller::Overlord, …)`.
- **Attribution.** A worker's action is that session's, never the
  overlord's or the user's. A prompting tool that succeeds leaves a
  `worker_tool` event (`tool`, `by`, `by_name`, `target`) on its target
  (the new session for `create_session`; the parent and the fork for
  `fork_session`), else on the caller. Sends carry
  `from` (`session.send`): framed `[rlord] From session "<name>" (another
  agent session, not the user):` with its context labelled as that
  session's (`context::frame_message`; queued parts keep one header per
  session id, `send::framed`), logged `from: "session", by: <id>` (over
  every part a send carries: `mixed` and a list of ids when it varies). Launches
  and forks take `launched_by` (stored in the launch spec, in the
  `launched` / `forked` event, shown by `summarize` and on the row as
  `launched_by`): the caller is linked, its note stored with source
  `session` under its name (`From session "<name>": …`), the first prompt
  prefixed `[rlord] Started by session "<name>" (an agent, not the
  user):` (shortened to `From session "<name>": …` for the "first
  prompt" excerpt, `first_prompt::task` and `launch_words`; a Codex
  pointer and a background pointer say the message is that session's,
  `first_prompt::place_by`, `context::launch_prompt_by`) and marked as rlord's own (`own::mark`, source
  `launch`: it moves `last_rlord_msg_at`, not the user's), the note cap
  holding with the name put first and the link within `LINKS_MAX`; and
  the background opens with a header saying a
  session, not the overlord, launched it, without the "you are the
  session the user asked for" paragraph (kv `context_on` = `session`).
  `update_session add_context` from a worker is stored the same way.
  `move_session` passes `by: "session"`. A worker's
  `update_session` / `organize` doesn't mark the session reviewed, so
  `triage` still shows the change to the overlord.
- **Token.** 32 random bytes (two v4 uuids), hex, made at a session's
  first start (`methods::start_args`, the one helper every start path
  uses: `session.new`, `session.restart`, `session.fork`, a fresh
  conversation) and kept across restarts: kv `session_token:<id>` and
  the 0600 file `<data>/sessions/<id>/token`. Removed on archive; a start
  after unarchiving makes a new one. Overlords get none and are refused.
- **Visible set** (the session's own look-ups). The session itself;
  sessions linked to it (its background links either way, its fork
  parent and forks); sessions in the same repo; sessions sharing a tag.
  Archived ones count; overlords, and sessions that ran in an overlord's
  folder, never do. `related_sessions`, `session_summary` and
  `search_history` (default `scope: related`) stay within it;
  `search_history scope: all` searches every rlord session (never
  conversations outside rlord). `read_history` reads any rlord session
  but an overlord's; a hit's `transcript` (an older conversation, before
  a `/clear`) only for a visible session, and only one of that session's
  own. The overlord's tools reached through the worker list
  (`list_sessions`, `get_session`, `read_screen`) see every session, as
  any shell could.
- **Wiring**, computed at every start, never stored; rlord writes only
  the session's own `<data>/sessions/<id>/mcp.json` and launch flags,
  never the user's agent config or a file in their repo:

  | Agent | Tools reach it by | Pre-approved | Everything else |
  |---|---|---|---|
  | Claude | `--mcp-config=<data>/sessions/<id>/mcp.json` | `--allowedTools=mcp__rlord_session__<tool>,…`, one per `WORKER_PREAPPROVED` tool (`session_tools::claude_allowed`); never the bare `mcp__rlord_session` | Claude's prompt, under the session's permission mode |
  | Codex in its pane | `-c mcp_servers.rlord_session.{command,args}` (`CODEX_MCP`) | `default_tools_approval_mode="prompt"`, then `tools.<tool>.approval_mode="approve"` for each pre-approved tool (the default asks for the rest) (`session_tools::codex_approvals`; `CODEX_PROMPT_DEFAULT` false switches to default `"approve"` plus `"prompt"` per prompting tool, the form checked on Codex 0.167.2) | Codex's MCP approval |
  | Codex daemon mode, OpenCode | no MCP: per-session MCP would mean writing the user's config | nothing | `rlord context` through the shell, gated by its command permission |

  (`=` form for Claude's flags: both take several values and the first
  prompt may follow; any `-c` runs Codex embedded, which `--no-daemon`
  already does.) `get_session` and the launch and fork answers say which
  (`lookup`: `mcp` only when the last start's wiring produced flags, kv
  `session_lookup:<id>`; else `cli`, or `none` without a token). A
  Claude or in-pane Codex pane's env gets `RLORD_SESSION_LOOKUP_FILE` (a
  path; no `TOKEN`, `KEY` or `SECRET` in its name, which Codex's default
  env policy drops); OpenCode and Codex daemon-mode panes don't, since
  their shell commands run in a shared server. The variable is scrubbed
  with `RLORD_SESSION_ID` from everything shared between sessions
  (`agents::PANE_ENV`: the daemon drops it from its own environment at
  start, every pane unsets what it isn't given, Codex's server, OpenCode's
  shared server, commands rlord runs). The MCP `initialize` instructions
  and the background's closing "rlord tools" section say the same: use
  these tools for rlord sessions, not the CLI; look-ups run unasked,
  actions ask; `self` is you; and the CLI form with `--token-file` and
  `--socket` always given, for an agent without the server.
- **Bounds** (`session_tools::Limiter`, in memory, per daemon; idle ids
  dropped): 30 calls a minute and 300 an hour per session; launches
  (`create_session`, `fork_session`) 10 an hour per session and 20 an
  hour for all workers together (a launched session can launch);
  sends (`send_to_session`) 30 an hour per session.
  A refused call counts nowhere; a launch or send that fails is taken
  back from its cap (`Limiter::refund`). They are the plain-code backstop for a
  session in a no-prompt permission mode. Answers, forwarded ones too,
  are at most 16,000 chars.
- Same trust model as the rest: not a boundary against a process running
  as the user, which can read any token file and call the socket. What
  the token gives is attribution and the refusals above; what gates an
  action is the agent's permission prompt. A user who wants an action to
  run unasked allows it in their own agent settings.

`create_session` takes the user's words (`prompt`)
apart from the overlord's notes (`context`) and related sessions
(`related`); `update_session` adds to them (`add_context`,
`add_related`); `get_session` shows them as `background`. See "Session
background". `fork_session` calls `session.fork` (see "Forking a
session"); session rows carry `forked_from`. `move_session` calls
`session.move` (see "Sessions that change folder"): with `how`, a
recovery of a session whose folder is gone (from `get_session`'s
`folder_recovery`), and `restart: true` restarts it after (a failed
restart is reported as `restarted.error`, the folder already fixed).

#### The latest code (`repo_latest`)

The user's checkouts are often behind, on another branch, or mid-edit.
`repo_latest` (RPC `repo.latest`, CLI `rlord latest`) hands the overlord
the newest committed code of a repo, as plain code (`core/src/latest.rs`
for git, `daemon/src/repo_latest.rs` for state and locks). Its time
limits, waits and retry windows are constants in those two files.

- **One tree per repo**, in the repo's own `.worktrees` (never
  `[session] workspace_dir`, which may point outside the repo where
  sibling repos' trees would collide): a detached worktree named
  `.rlord-latest`, moved to whichever ref is asked for. No session
  folder can have that name (`sanitize_branch` trims leading dots; git
  refuses a branch component starting with one). The user chose the
  repo over rlord's data dir: a copy of their code outside the repo
  looks wrong. Callers learn of a move from `ref` and `commit` in every
  answer.
- **rlord only ever touches its own tree.** It moves or removes a tree
  only when rlord recorded it at that path (or adopts it: git's own
  entry at the expected path, named and detached, so rlord's by
  construction) and, seen from inside, it is that worktree, detached.
  A session's worktree is always on a branch, so it never passes. A
  branch checked out in rlord's recorded tree is detached again; one in
  an unrecorded tree is refused. A folder git doesn't know is replaced
  only if it is recognizably a leftover of rlord's; a tree whose repo
  was moved with it is repaired by git. Edits in the tree are discarded
  on a move; the answer says how many.
- **Tree work runs in the background.** Adding or moving the tree (it
  can take minutes) is a job on its own thread under the repo's move
  lock; the call waits a bounded time and otherwise answers
  `tree: "preparing"` with no path. A job's result goes only to the
  calls waiting on it: a later call runs its own, so no old result or
  old error is handed back. At most one re-add per call, and no call
  repeats itself.
- **Paths as git has them.** The tree's path is resolved the way git
  reports worktree paths (a symlinked `.worktrees` is followed; in a
  guarded folder git is asked, nothing is statted), so rlord's path and
  git's always match.
- **Done means done.** A move counts as complete only once it succeeds
  (the record's commit is cleared before and set after), so a checkout
  killed partway is redone, never trusted. Only a verifiably broken tree
  is rebuilt; a lock or a time limit is an error that leaves it as it
  is. The tree's path is fixed, so there are no trees at old paths to
  track.
- **Which repo.** Identity is the common git dir (records and locks are
  keyed by it). rlord works from git's main worktree, or a bare repo's
  folder; with `--separate-git-dir` it takes the checkout it was asked
  from, and from a linked worktree of such a repo it asks for the main
  checkout's path. It works on older git, leaving out flags it lacks.
- **Private refs only.** A fetch brings the one branch into
  `refs/rlord/latest/<remote>/<branch>` and never moves the user's
  `refs/remotes/*` (a background fetch that moved `origin/x` would
  weaken their `--force-with-lease` and change their `git status`). A
  private ref nested with the target is deleted first; long-unused ones
  are dropped, exactly by remote and branch.
- **Which commit.** The remote's side is rlord's private ref when this
  call just fetched it (even behind the user's own `origin/<b>`: a
  force-push back to an older commit), else the newer of the two. The default branch (no `ref`), a launch's base, and
  any `<remote>/<b>` are the remote's commit even when the local branch
  is ahead (a warning says how far); `<remote>/<b>` never falls back to
  a local branch. A plain named `ref` is the newer of local and remote;
  diverged, both sides come back and the overlord asks the user, then
  passes `prefer`. Commits that can't be compared are no divergence (a
  warning, the remote's). A named branch not here yet says why (still
  fetching, offline, failed), not that it doesn't exist.
- **Default branch and remote.** `origin`, else the only remote, else
  none (the local branch; `upstream` is owed). The default branch comes
  from the remote's HEAD as the repo knows it, rlord's record, the
  remote asked (recorded, and a failure backed off), then
  `main`/`master`. The tool may show the checkout's own branch when none
  of those answers, never as the default; a launch never uses it and
  starts at HEAD instead, saying why. A default branch the remote no
  longer has is asked of the remote again. A launch's `prefer` counts
  only with a named `base`. rlord never runs `remote set-head`.
- **Never hang, never prompt.** Every git call has a time limit that
  kills its process group, no terminal or askpass prompt, ssh in batch
  mode (the user's own ssh command kept), no hooks, no auto gc, no
  submodules; LFS files stay pointers. Branch names never reach git as
  options.
- **Fetch cost.** A recent success is reused (`cached`, never while the
  private ref is missing). A fetch runs on its own thread, one per
  (repo, remote, branch); callers wait a bounded time and otherwise go
  on with the last known commit (`running`), and the fetch's thread
  records its own success. A launch's whole wait is capped, longer only
  for a named base that is still on its first fetch. A failure is the
  answer again for a while (shorter for a named branch). Only a hard
  limit kills a fetch: a slow first fetch killed early would never
  finish.
- **Locks.** Resolving takes no lock (one fetch per key; records change
  field by field in one DB hold). One lock per repo is held while its
  tree is moved or removed, so a launch's base never waits on a tree.
  The DB is taken briefly under that lock, never the reverse
  (`locks.rs`).
- **Records and cleanup.** One kv key per repo (`repo_latest:<common git
  dir>`). A sweep after start and then daily works from those records
  only, never scanning for repos: it drops the record of a repo that is
  gone, removes long-unused trees (keeping refs and cache) and drops
  long-unfetched private refs. `rlord latest --prune [REPO]` (the current folder's repo by
  default, every one with `--all`) removes trees, refs and record now,
  and says what it left in place and why (in a guarded folder with git
  alone); `--list` shows them.
- **macOS privacy.** In a repo inside a folder macOS guards (and not
  under a scan root) rlord reads no file itself and stats nothing
  unprompted: only git runs there (it acts on the user's repo, which
  their agent already uses), a warning says so, and the sweep skips it.
- **Never touched:** the user's checkouts, local branches,
  `refs/remotes/*`, index, stash, uncommitted work, config and hooks.
  `local` in the answer reports, read-only, where the branch is checked
  out and, for a named `ref`, how many files are uncommitted there.
- A folder that is not a git repo is answered as it is (`git: false`).
  `repo_latest` is a mutating tool (it fetches and moves a tree), so a
  plain `rlord mcp` session can't call it.

Tools (v1, the original design):
- `list_sessions(filter?, sort?, usage?)` — same query object as the CLI;
  returns meta-context (status, timestamps, tags, usage, pending-message
  counts).
- `get_session(id)` — detail + recent event summary.
- `get_context(id, {last_message | recent_activity | transcript_tail})` —
  "go get context from that other agent" without a round-trip through the
  agent itself: served from transcript read-back and the event log.
- `search_history(query, filters?)` — rg-backed search across all sessions'
  rendered transcripts (live + archived); hits carry session + timestamp and
  feed straight into `get_context`.
- `send_message(to, body, kind?, wait?)` — mailbox send; `wait` long-polls
  for a `reply` up to a timeout.
- `check_messages()` / `ack_message(id)` — the pull channel.
- `launch_session(agent, project, name?, first_prompt?)`,
  `restart_session(id)`, `archive_session(id)`, `rename_session(id, name)`.
- `report_done(summary, status)` — completion without sentinels.

A small skill/CLAUDE.md snippet documents the tools and conventions
("prefer get_context over asking the agent", "check_messages when idle").

### CLI

Thin UDS client, ~1 round-trip per command: `rlord ls` (rich table,
`--sort last-agent-msg --status waiting --tag foo`), `new`, `fork`, `setup`, `attach`, `send`, `compact`,
`restart`, `archive`, `rename`, `move`, `tag`, `log <id>` (event history), `doctor`,
`daemon`. Also the plumbing subcommands: `hook emit`, `mcp`,
`claude install-hooks`, `codex install-notify`.

### TUI

ratatui client over the same API: session list with live status, the
sort/filter/pivot verbs as first-class keys, group/tag views, archived view,
preview pane (control-mode capture stream), attach on Enter, message compose.
Deliberately thin — no business logic; if the TUI dies the fleet doesn't care.
(This is the anti-`home.go` rule: the daemon owns behavior, clients own pixels.)

### Web UI (an opt-in plugin)

The web UI is a separate executable, `rlord-web` (`crates/web`), that the
user installs on purpose. A user who hasn't has no file on disk that can
serve a session over a socket.

**What stays out of `rlord`.** The `rlord` binary (core, daemon, TUI, CLI)
has no HTTP server, websocket, TLS or network-client crate. `cargo xtask
check-deps` (CI's `check` job, and the start of every release build) fails
when `cargo tree -p robot-overlord` names one (axum, hyper, h2, http,
tungstenite, rustls, native-tls, reqwest, ureq, curl, the plugin crate,
and the remote-access and crypto crates: the e2e and relay crates, snow,
libcrux, P-256, ring, webpki-roots; `qrcode` is allowed, it
only draws a string) or when the four main crates' source names a TCP or UDP socket type. One
file is exempt, by name and with its reason: `core/src/agents/opencode_service.rs`,
the OpenCode adapter's HTTP client for OpenCode's own background server
on a local address. tokio's `net` feature compiles its TCP types (it has
no Unix-sockets-only feature); they stay unused. Downloads (`rlord
update`, `rlord web install`, `rlord app install`) run `curl` or `gh` from
a compiled-in script.

**Install and verification.** Each release has a plugin tarball per target
(`rlord-web-v<ver>-<target>.tar.gz`: the binary, both licenses and the
bundled npm packages' `THIRD-PARTY-LICENSES.md`), never in the rlord
tarball, the packages, Homebrew or crates.io. The release build makes
`rlord-web` first, signs it on macOS (the same Developer ID as `rlord`,
identifier `com.robot-lord.rlord-web`), hashes the signed file, then
builds `rlord` with that SHA-256 compiled in (`RLORD_WEB_SHA256`, read by
`plugin::COMPILED_SHA256`), and checks the new `rlord` installs the new
plugin (`xtask/src/build.rs`). Nothing may touch the plugin after it is
hashed. So the trust root is the `rlord` the user already runs: the check
needs no signature, and a swapped asset or a tampered `SHA256SUMS` can't
produce a plugin it will run.

- `rlord web install` (`crates/rlord/src/web_install.rs`) downloads the
  tarball and `SHA256SUMS` (`web-install.sh`: `gh` when logged in, else
  `curl`; `gh attestation verify` for a stable release when `gh` is
  there), checks the tarball against `SHA256SUMS`, unpacks it beside the
  destination, checks the plugin against the compiled-in hash, and
  renames it to `<data dir>/plugins/rlord-web`. `--from DIR` takes the
  files from a folder (smoke tests); `--if-installed` (run by `update.sh`)
  only replaces an installed one. `rlord web` asks `[y/N]` when there is
  none. `rlord web remove` stops it, deletes it and `web.token`, and turns
  `[web] enabled` off.
- The daemon checks the hash again before every start, so a plugin from
  another version never runs: that check is also the version match. After
  an update that couldn't fetch the new plugin, `rlord web status` says
  to run `rlord web install`.
- A build with no hash (a checkout, `cargo install`) never downloads; it
  runs `RLORD_WEB_BIN` or an `rlord-web` beside its own executable,
  unverified, and says so. A debug build's CLI also takes
  `RLORD_TEST_WEB_SHA256` for the install tests.

**Running it.** The daemon runs the plugin as a child (`daemon/src/web.rs`
`Web`): started by `rlord web` (`web.start`) or at daemon start with `[web]
enabled`, its output appended to `<data dir>/web.log`, restarted with
backoff (1 s doubling to 60 s, given up after five failures in a row),
SIGTERM then SIGKILL on `web.stop` and at daemon exit. The plugin's first
call is `web.hello {protocol, version, pid, port}`; another
`plugin::WEB_PROTOCOL` is refused, and the plugin exits 3 (not retried);
a taken port is exit 4 (not retried). The plugin also exits when its
`web.subscribe` stream ends, so a crashed daemon leaves no listener. The
daemon ends that stream as soon as the plugin's end closes (it watches
the read side, not only failed writes), and `web.stop` returns only once
the plugin is reaped and its stream is let go (its pages and relay state
cleared), so a start right after it waits for the new plugin's own
stream: a stale one would let a `relay.*` command go to a plugin that is
gone. A daemon restart restarts it; open pages reconnect with the same
token.

**The daemon's side** (no HTTP types): `web.call {op, args}` is the only
way a browser request reaches the daemon. `web::OPS` lists each op, the
method it calls and the only arguments passed on; `admin.*`, `mcp.*`,
`hook.*`, `web.*`, `config.*`, `ui.*`, `tmux.*` and `setup.*` can never be
on it, nor can the lifecycle methods (`web.status`, `web.start`,
`web.stop`, `web.rotate`, which only the CLI calls). The list lives in the
daemon, the always-installed side, so a bug in the plugin can't reach a
method the web was never given. It is not a boundary against a local
process, which can call the socket itself. `snapshot {view, rev}` is the
list in one answer (rows for a `session.list` query, groups, labels, the
overlord and its roster); the view's `query` (or `search`) is the filter
box's text, parsed by the daemon with the TUI's
`SessionQuery::apply_search_text` (`tag:`, `status:`, …), so the page
never parses it, and its `usage` picks the usage measure; `rev` is `<boot id>-<changes>`, and a current
`rev` gets `{"unchanged": true}`. `web.subscribe` pushes `changed` at
most every 100 ms, with `"relay": true` when all it folds in is the
plugin's own relay status (`changed_relay`): the plugin wakes no device
for that. `web.pane_open`, `web.pane_size` and `web.pane_closed` open a
pane for a surface (resolving its tmux session; starting nothing) and
keep who controls it ("Control", below); `web.pane_history` reads a
pane's inline history for the desktop page. `session.details` (a
look-up) is the desktop page's details panel: the session as
`session.get` gives it, the card's rows in rlord's words (status,
shells, Remote Control, Codex's shared server, lineage, sub-agents:
`rlord_core::statuswords`, the same sentences the TUI's card and
`rlord show` use), its sub-agents and event log latest first (each
clipped to one line) and every tag in use for the tags editor;
`tag.order` and `tag.rename` edit the Groups tab's favourites
and names. Adding an op: put it on `OPS` with its arguments, add it to
`OPS` in `crates/web/ui/src/proto.ts` (a test holds the two lists
together), and test it in `crates/daemon/tests/web_api.rs`.

**The plugin.** Listens on `127.0.0.1:<[web] port>` only (default 47811:
fixed, since the browser keeps the token per origin). The token (32 random
bytes, `<data dir>/web.token`, 0600, kept across restarts) travels in the
URL fragment (`/#t=<token>`), never to the server or in a Referer; the
page keeps it in `localStorage` and takes it out of the address bar. No
cookies (cookies for `127.0.0.1` are shared by every port). Static files
need no token; everything else is on websockets, which authenticate in
their first frame (4401 on failure). Every request's `Host` must be
exactly `127.0.0.1:<port>` (DNS rebinding) and every upgrade's `Origin`
exactly `http://127.0.0.1:<port>`; `localhost` is refused. Every response
carries a strict CSP (`script-src 'self'`; `style-src` also allows
`'unsafe-inline'` because xterm.js makes `<style>` elements at run time;
`manifest-src 'self'` for the page's web app manifest; no `worker-src`:
the page has no service worker),
`nosniff`, `no-referrer`, `same-origin` opener and resource policies and
`no-store`. Limits: 16 control sockets, 32 pane sockets, 1 MiB per control
frame, 64 KiB per pane frame. `rlord web new-token` replaces the token and
drops every open page.

**Panes.** One tmux client per pane websocket, on a PTY (`openpty`),
attached to a throwaway session grouped with the target
(`tmux::view_command`, prefix `webview-`): `status off`, key table
`rlord-web` (no keyboard bindings, root's pane mouse bindings copied in by
`bind_web_table`), `destroy-unattached`. So the browser shows the bare
pane, and rlord's navigation keys and the user's tmux profile can't move
it elsewhere. The plugin sweeps leftover views at start
(`sweep_views`). Elsewhere, views are invisible or follow their target:
`list_clients` drops view clients, `kill_session` kills a target's views
first, and `send::user_active` and the overlord's idle check count a
browser through tmux's own client activity. Opening a pane never starts
anything (a stopped session shows Resume). View clients attach with
`ignore-size`: no browser or phone sizes a window by itself. The page
keeps a pane open only while its view is visible.

**Control: one screen holds a pane** (`crates/daemon/src/control.rs`).
Each running session's pane has at most one holder: `terminal` (rlord's
TUI and its tmux client, the overlord overlay included), `page:<id>` (a
local page) or `device:<id>` (a paired phone). Only the holder's keys
reach the pane and the window is laid out for it; every other screen
showing it is a viewer, with "Controlled by <name>" and Take over (one
tap or key, `pane.take`, `rlord control take <session>`, the take key
`[tmux] take`). The daemon keeps this in memory (a restart forgets it)
and enforces it in tmux: a page or phone holder's size is pinned
(`resize_window`); a terminal holder unpins (its client sizes the
window); a free pane keeps its size. While another screen holds a
session, its `key-table` is `rlord-held` (rlord's navigation keys, the
take key, `Any` showing the line) with `assume-paste-time 0`, so a
terminal's typed keys reach no pane; a bracketed paste from that
terminal still does (tmux forwards pastes past key tables). Pages and
phones are held back by the plugin, which passes input on only for the
holder (the `{"notify":"control"}` line on `web.subscribe`) and draws
viewers at the holder's size. The lines are numbered (`seq`), and a
`web.pane_open` or `pane.take` answer names the line that first shows
it: the plugin reads the two on different connections, so it holds to
the answer until that line lands and passes over older lines meanwhile
(`ControlMap`, `crates/web/src/daemon.rs`). Otherwise the first keys
typed into a pane just opened or taken are dropped. A free pane goes to the screen that opens
it (not a view-only device); a holder that leaves keeps control 30 s
(away), then it passes to the terminal if it shows the pane, else the
screen used last (`ui::target`'s order), else the pane is free. A
holder made view-only lets go at once, with no grace. Every
session in the snapshot carries `control` (`null` or `{holder, by,
name, away, cols, rows}`). The overlord sees none of it.

**The page** (`crates/web/ui/`): TypeScript, Preact with signals and
xterm.js 6, built by Vite into `dist/`, which `crates/web/build.rs` embeds
(a placeholder page without it; `RLORD_WEB_REQUIRE_ASSETS=1` makes that an
error). Node is needed to build the page, never to install or run rlord.
`cargo xtask web install|check|build|watch` runs the pinned tools from
`node_modules/.bin` (`npm ci --ignore-scripts`). `cargo xtask web e2e`
drives the desktop page in headless Chromium (Playwright, a dev
dependency only) against a demo rlord with stand-in agents (its own tmux
socket, data and port; `test/web-e2e/`, `xtask/src/web_e2e.rs`) and
writes screenshots to `target/web-e2e/shots`; CI's `web` job runs it. The page's types are
hand-written in `src/proto.ts` and held to the daemon by tests: a snapshot
fixture (`test/fixtures/snapshot.json`, checked by `web_api.rs`) and the
ops list. The release workflow builds the page once in its own job
(`web-assets`) and hands it to the build jobs as `RLORD_WEB_DIST`.

**The desktop page's keys** (`ui/src/desktop/`, imported only by
the desktop page's entries: `main.tsx` for the local page, `macApp.tsx`
for the Mac app's remote page; both mount `desktop/App.tsx`). The page binds rlord's keys, read from `keys.list` (each
row's `spec`, the key in the list's spelling) on every `hello`, so a key
moved in `config.toml` moves on the page after a reload. `keymap.ts`
(pure) turns them into bindings; `nav.ts` acts on them. *Page keys* are
`[tmux] back`, `overlord`, `take`, `next`, `prev`, and the page's own
three, `[web] switcher` (Alt-k), `previous_session` (Alt-l) and
`next_waiting` (Alt-j), which the terminal has no equivalent of (the key
screen lists them under "the desktop web page", `keys::Scope::Web`, and
checks them as page keys: never plain, never Ctrl-G or a pane's
essentials; a `[tmux]` key on the same chord comes first and makes it
taken). They work anywhere,
the pane included, taken in xterm.js's `attachCustomKeyEventHandler`
before the agent sees them (term.ts `pageKey`, which only the desktop
passes), as tmux takes them before an agent. A page key needs Ctrl or
Alt (or is a function key) and is never Ctrl-G, the agent's own `$EDITOR`
key; with Ctrl or Alt held the letter is read from `code`, since a Mac's
Option-d types `∂`. *List keys* are `[keys]` (`command`, the TUI's
launcher, opens the switcher; `b`, the page's own, hides the list),
acted on only while focus is in the list or nowhere (never in a pane, a
field or a form). Focus is
never lost: when it falls to `body` (a form closed, a row went or moved)
it goes back to the last list row, filter or pane that had it. A toggle
key acts on what the user last asked for, not on the snapshot as drawn
(`switch.ts` `Toggles`: `p` twice quickly pins, then unpins).

**The desktop page's terminal** (`desktop/termx.ts`, rules in
`desktop/look.ts`): term.ts calls it through `extend`, which only the
desktop's `Pane` passes, so the phone's bundle has none of it.

- *History is the page's.* The page's pane socket opens with `history:
  <lines>`; the plugin then attaches a view with `mouse off`
  (`tmux::view_command_for`: tmux asks the browser for the mouse only
  when the agent does, and passes the agent's events straight on) and,
  before any byte of the live screen, sends `{"type":"history","text"}`:
  the pane's inline history from the daemon (`web.pane_history`,
  `capture-pane -e -J` of the lines above the screen, at most 10 000
  lines and 1 MiB, none on the alternate screen). The page writes it as
  scrollback (`look.ts` `prefill`) and ignores the view client's
  alternate-screen switch, so tmux draws on the normal screen and what
  scrolls off its top lands below the history. The wheel scrolls that
  buffer (or reaches an agent that asked for the mouse), never tmux's
  copy mode; a plain drag selects. After a resize tmux reflows and the
  page's earlier lines don't, until the pane is reopened. The phone's
  views keep tmux's mouse (its drag is copy mode's wheel).
- *The clipboard.* rlord's tmux server has `set-clipboard on` and
  `get-clipboard off`: an agent's own copy (OSC 52) and a copy-mode copy
  go to every client showing the pane, and no pane can read the
  clipboard back. The page writes such a copy only while it holds the
  pane and has the focus (`mayCopy`), never answers a read, and drops
  more than 1 MiB. Its own keys, as a terminal app's (`termKey`): Cmd-C
  / Ctrl-Shift-C copy the selection (Ctrl-Shift-C never reaches the
  agent as Ctrl-C), Cmd-V / Ctrl-Shift-V are the browser's paste.
- *Links* (the web-links addon and OSC 8) open in a new tab, `http` and
  `https` only, without an opener. *Find* (Cmd-F / Ctrl-Shift-F,
  `Find.tsx`) searches the buffer with the search addon.
- *The look.* Colours are rlord's `theme`, the whole page's: op
  `term.theme` answers, for a dark and a light system, `Palette::terminal`
  (`core::themes`, the TUI's table: background, text, cursor, selection
  and the 16 ANSI colours from the theme's hues) and `Palette::page`
  (the page's colour tokens: background, panel, text, dim, lines,
  accent, status colours, from the same palette); a theme family follows
  the browser's appearance, and the page reads it on every `hello`.
  `desktop/App.tsx` writes the tokens on `:root` (only known names, only
  `#rrggbb`: `look.ts` `pageTokens`) with `color-scheme`; the `st-*`
  tokens are the statuses in the TUI's colours (working green, needs you
  yellow, your turn cyan: `theme::status_parts`), which the desktop
  page's status marks use; `desktop.css`
  holds rlord's own two variants as the defaults, and the page keeps
  the last answer (`rlord.theme`) so a reload doesn't flash them. The
  phone's page keeps its own tokens (`phone.css`). The
  font family and size are the page's (`localStorage` `rlord.term`;
  Cmd/Ctrl `+` `-` `0`, the switcher's `font NAME`). Widths are Unicode
  11 (emoji two columns), as tmux draws them.

**The desktop page's layout** (also `ui/src/desktop/`; its CSS in
`desktop.css`, since the phone's page loads `app.css` too). The list is
a sidebar whose width (a drag on the grip, or its arrow keys) and
hidden state are kept in `localStorage` (`rlord.side`; the width reaches
CSS as `--side-w`; while the grip is dragged the panes keep their size
and fit once when it is let go, so tmux never redraws the sizes
between); a hidden list *peeks* over the pane on the back key
and goes on Escape or when something opens, so the pane never resizes
for it. A session or the overlord shows one slim line (`Line.tsx`) over
its pane; their actions are in the line's `⋯` menu and on a row's
right-click or menu key (`Menu.tsx`), each the same `nav.rowAction` the
keys use, with the key shown. The switcher (`Switcher.tsx`) asks the
daemon for rows with its own `snapshot` view (the list's filter syntax,
live only), so it needs no op and leaves the list's view alone; its
commands are the TUI launcher's names. "Next that needs you" is page-side
over a `snapshot`: needs you, then your turn, in the list's order.
**The page calls you** (`desktop/calls.ts`, pure; `alerts.ts`). On
every new `rev` the page asks for its own `snapshot` view of every live
session (as the switcher does: no op of its own), so the count ignores
the list's filter. What needs you is a row whose shown status is needs
you (`waiting_input`), and the overlord when it is. The tab's title is
`(<n>) <open session> · rlord` and the icon (`link rel=icon`) switches
to `icon-alert.svg` while any do. Notifications are off until the user
turns them on with a click (the browser's prompt needs one; kept in
`localStorage` `rlord.notify`, and they go out only while the browser's
permission is granted). The rule (`NotifyRule`): once per change into
needs you, only while the page is away (hidden, or without the focus),
never for what it shows (the open session, or the overlord while its
modal is open), and the first look after connecting only learns what already
waits. A click on one focuses the page and opens the session.

**The app window.** `public/` (copied into `dist/` only, not the
phone's build) holds a web app manifest (`start_url`, `scope` and `id`
`/`, `display: standalone`, icons) and the icons, so Chromium offers to
install the page (`http://127.0.0.1` is a secure context; no service
worker is needed or present). The manifest is static and carries no
token: the installed window opens `/` and finds the token the page kept
in `localStorage`, as a reload does; Host and Origin checks are
unchanged. A browser keeps its own keys from an app window too:
Keyboard Lock works only in full screen the page asked for, so "keys to
the agent" (`Alerts.toggleKeys`) requests full screen and then
`navigator.keyboard.lock()`; Escape held leaves. `keptKeys` words the
line the empty screen and `?` show about which keys the browser keeps.

**The details panel** (`Details.tsx`; its rules in `edits.ts`, pure)
lies over the right of an open session under its line, so the pane
keeps its size; the overlord's modal opens over it and leaves it there. It asks `session.details` on opening and on every new `rev`. Its
edits are the TUI's, each straight to its op (`session.rename`,
`describe`, `notes`; `session.tag` with `add`/`remove`, never the whole
list, so a tag the overlord added meanwhile stays); the row keys `R`,
`D`, `E`, `#` open it on that field. An edit begun on one text and
saved after the stored text changed to another (the overlord keeps
descriptions and notes too) is not written until the user picks theirs
or the stored one (`changedMeanwhile`: checked against what the page's
snapshot shows, so a change the page hasn't seen yet isn't caught).
The tags editor follows `tagsform.rs`: one form for a tag, the same
ranking of suggestions, a new tag asked about first. The Groups tab's
`p`, `K`/`J`, `R` on the group column (and a group's right-click menu)
edit the favourites (`tag.order`, the whole list from the snapshot's
order, as the TUI's) and rename (`tag.rename`, in `RenameGroup.tsx`).
A pane takes the keyboard when it opens only if the user hasn't moved
it elsewhere, or pressed a key elsewhere, since the pane was mounted
(term.ts, desktop only), so a slow open or a reconnect never takes it
from a field or the list. (A clicked row keeps the keyboard while its
pane opens, and the list's keys pressed meanwhile move no focus.) A
pane opened by a key takes the keyboard as soon as it is mounted
(`Nav.bindPane`), not when its link opens, and what is typed before the
link's first open is kept and sent then (`TypeAhead` in `paneLink.ts`,
at most 4 KiB; a reconnect keeps nothing), so typing straight after
Enter reaches the agent.

**The overlord's modal** (`OverlordModal.tsx`) is the TUI's overlay on
the page: the overlord is its own overarching session, not tied to what
is open, so it opens over anything (the list, a session, nothing),
centred and large (90% by 85% of the window, the overlay's default; a
narrow window it fills) over a dimmed page. It is the route
`#/overlord`: a link, a notification, the overlord's `goto_session` and
the forms that hand a request to it all open the modal, and the
browser's Back closes it. The main area shows `Nav.place`, the last
route that wasn't `#/overlord`, so the session under it stays mounted
with its pane and its size. The overlord key or the back key (the
overlay's two; Escape stays the agent's), the close button or a click
on the backdrop close it, and the keyboard goes back where it was. The
page then holds two panes, each its own pane socket, its own holder in
Control and its own slot in `nav.ts` (`main`, `overlord`; a pane
unbinds only itself, so the order of Preact's mount and unmount doesn't
matter). The desktop has no full-page overlord view; the phone keeps
its own (`views/Overlord.tsx`). Shared components take the desktop's
hooks only through props the phone page doesn't pass (`Pane`'s
`pageKey`, `extend`, `bind`, `onOpen`; `Session`'s `line`;
`SessionActions`' `bare`; `List`'s `usageSwitch`). `Session`'s
`edit` is unused since the details panel took the edits.

**The web as a UI target.** The overlord's UI tools (`goto_session`,
`show_list`, `set_list_view`, `open_keys`, `go` on a launch, and
`set_code_folder`'s notice) land on one *surface*:
the user's terminal (a tmux client), one web page (a browser tab's
control socket), or one paired device (the phone, through the relay:
"A device as a surface" below).

- *Which one* (`ui::target`, on the pure `ui::pick`): the surface the user
  last did something on. A terminal's last use is tmux's
  `client_activity` of `user_client` (it moves on input only, never on
  output or a resize; whole seconds). A page's is the daemon's clock at
  its last user-driven op (every op but the look-ups in `web::PASSIVE`),
  its last `page.report` with `input` (the page sends one on pointer or
  key input, at most every 5 s), or the last key typed into the pane it
  shows (`view_clients`). Compared in whole seconds; a tie or an unknown
  goes to the terminal; among pages the latest, then the newest. `[web]
  ui_target = "terminal" | "web"` prefers one whenever it is there. No
  surface: the tools fail naming both ways in. Each tool picks once and
  passes the choice down, every answer says where (`on`), and the other
  surface gets a one-line `notice` for navigation and the key screen. When the web
  is the target nothing touches the terminal (no overlay to hide, no
  switch). `open_keys` prefers a terminal whatever the target (keys change
  only there); with only a page, the page shows them read-only.
- *Pages.* The plugin names each control socket (`p<n>-<8 hex>`), tells
  the page in `hello`, stamps the id on every `web.call` (the browser
  can't choose it) and reports the open pages with `web.pages` (the
  whole list, on every open and close, and none at start). Each page
  reports what it shows with op `page.report {route, view, visible, form,
  input}` (`web::WebUi`; its view in the TUI's shape, `ui::normalize_view`).
  `ui.state` has `target`, `web` (the most recent page) and `current_view`
  from the target. Pages go when the last `web.subscribe` stream ends.
- *Addressed commands.* `Daemon::ui_cmd_to` sends `{"notify":"ui",
  "to":"terminal"|"web"|"device", "page"?, "device"?, "n"?, "cmd"}` on
  the broadcast. The TUI ignores `to: "web"` and `"device"`;
  `web.subscribe` passes the web's on as
  `{"notify":"ui","page","cmd"}`, never folded into or dropped by the
  coalescing of `changed`; the plugin sends each to its page only as
  `{"event":"ui","cmd"}`. Each surface has one parked slot (30 s): the
  terminal's for the next TUI (`ui.pending`), the web's for the next page
  (op `page.pending`), handed over only when the page it was for closed
  without saying anything after it (each page answers a command with an
  empty `page.report`). The page's commands (`ui.ts`): `goto`,
  `show_list`, `set_view`, `keys`, `notice`; `keys` never replaces a
  form the user typed into (a banner offers it). No command opens a
  form filled in by the overlord: forms hand off to it ("Input:
  describe, then hand off" in CLAUDE.md).
- *Hand-answered ops.* `ui.*` and `setup.*` stay forbidden families: the
  forms' ops that need them are answered in `web.rs` with their
  arguments picked one by one (`form.setup`, `view.default`,
  `page.*`). No op saves the code folder or launches a session from a
  page: the forms send `overlord.new_session` and
  `overlord.setup_request`. `session.fork` takes the fork form's fields
  only, so a browser can't write text a session is told is the
  overlord's. `overlord.new_session` turns a plain `project` into the
  TUI form's wire shape. The forms'
  rules are the TUI's (`newform.rs`, `setupform.rs`), repeated in
  `ui/src/forms/hints.ts` and `setup.ts` and held to the daemon by
  fixtures (`ui_cmds.json`, `form_*.json`, written by `web_api.rs`);
  drift shows as a wrong label, never a wrong launch, since the daemon
  checks every launch argument again.

### Remote access (through a relay)

A paired device reaches the overlord and the session list of a host
behind NAT through a relay that sees only ciphertext. The protocol is
written out in `docs/working/e2e-protocol.md` (unreviewed: nobody but the
user runs it before a review); the relay itself is `docs/relay.md`.

**Two invariants, both tested.**

- *Everyone dials out.* The host (`rlord-web`) and every device open
  outbound connections to the relay; the relay is the only listener on the
  network. The plugin's one listener stays `127.0.0.1` in its `main.rs`
  (`cargo xtask check-deps` fails on a `TcpListener` anywhere else under
  `crates/web/src/`, and on a bind to every interface outside
  `crates/relay`).
- *One pinned relay per host.* `rlord relay setup <address>` takes
  `https://relay.example.com#k=<fingerprint>`: the origin and the SHA-256
  of the relay's P-256 key. On every connection the relay signs a
  transcript over both nonces; the peer checks origin, key and signature
  before sending anything else, and a miss is "wrong relay", never
  retried elsewhere. The proved origin and key go into every Noise
  prologue, so a handshake through any other relay fails on both ends.
  The pin is part of the host's keys (`remote/pin.json`): another relay
  is `setup --reset`, and every device pairs again. No redirects, no
  fallbacks, no `permessage-deflate`.

**TLS 1.3 only, on every link.** The relay's files mode
(`relay::server::server_config`), the host's link
(`web::remote::link::tls_config`) and the device engine's
(`rlord_e2e_client::link::tls_config`, which `rlord-device` and the phone
app use) build their rustls configs with TLS 1.3 alone, on ring. rustls's
`tls12` feature is off too, so a config a websocket or HTTP crate builds
by default can't offer 1.2 either: `cargo xtask check-deps` fails when
any of those packages' trees turns it on. A relay behind a proxy
(Caddy, Tailscale Serve) gets its TLS from the proxy: `deploy/relay/`'s
Caddyfile is 1.3 only; one we can't configure, such as Tailscale Serve,
may still accept 1.2 from others, and then it is the host's and device's
side that holds every rlord link to 1.3. The TLS key exchange is
classical (X25519 or P-256: ring has no ML-KEM); the content layer
below carries the post-quantum step.

**Three parties, three crate families.**

| Party | Crates | Holds |
| --- | --- | --- |
| Host (`rlord-web`, `crates/web/src/remote/`) | `rlord_e2e`, `rlord_relay_proto` | `<data dir>/remote/`: X25519 static key, P-256 relay key, the pin, `devices.json`, one mailbox state and request store per device; `remote.log` (audit) |
| Device (the phone app, `apps/ios`; `rlord-device` for tests and the bridge, `crates/e2e-device`), both on the device engine `rlord_e2e_client` (`crates/e2e-client`) | `rlord_e2e`, `rlord_relay_proto` (`crates/e2e-wasm` keeps a WASM build for a later browser device) | per host: its relay key (platform keystore), its X25519 key, the host's static key, the pin, the mailbox state and the outbox, sealed by the platform's vault |
| Relay (`rlord-relay`, `crates/relay`) | `rlord_relay_proto` only | its key, registrations; queues in memory |

`rlord_e2e` is sans-IO (`check-deps` holds its tree free of tokio,
sockets and TLS) and builds to `wasm32-unknown-unknown`; its test vectors
(`crates/e2e/vectors/v1.json`, `cargo xtask e2e vectors`) are checked
natively and in Node from the WASM build (`cargo xtask e2e test-wasm`).
The relay's tree names no content crypto and no part of rlord. The
`rlord` binary names none of these crates: the daemon holds no keys and
does no crypto.

**The content layer.** Pairing is `Noise_IKpsk2`, reconnect and mailbox
keying `Noise_KKpsk2`, all `25519_ChaChaPoly_SHA256` with an ML-KEM-768
step mixed in through the PSK slot (post-quantum forward secrecy). The
device always initiates; the host treats a handshake as a session only
once the device's first frame decrypts, and any decrypt failure ends the
session. A live session carries streams (0 is control, fragmented up to
1 MiB; 1 to 250 are panes, a frame each). The mailbox (for
`overlord.new_session` while the host is away) is its own saveable
cipher state over the kind-3 handshake's raw keys, rekeyed after every
message; its receiver skips up to 64 lost messages (counters only move
forward), since the relay's queue can lose some. The host's `hello` on each live
session names the mailbox it holds for the device (or null), so a
device whose mailbox the host has lost keys a new one rather than
sending into one nobody can open.

**Delivery and recovery: one rule.** One websocket link carries one Noise
session per device link, with implicit nonces (no counter on the wire),
so delivery within a connection must be lossless and in order: nothing
is ever dropped quietly. Overflow fails safe instead: the host's
outgoing queues are bounded per link (`remote/outq.rs`), a link that
overflows is dropped (only that device's session dies), and a control
message that can't be queued, a frame the host can't parse, a silent
relay (the host pings every 15 s) or a sleep of the host machine closes
the connection. The relay keeps flow control per link and never stops
reading a host for one device (`docs/relay.md`). Any reconnect is a fresh
`KKpsk2` handshake; nothing resumes a broken session. Recovery is the
device's: it resyncs by the snapshot's `rev` and resends what is
unanswered by request id. The host's per-device request store (shared by
the live and mailbox paths, saved with the mailbox state) runs an op
that changes something at most once per id: a resend gets the stored
answer, or `in_progress` and then the answer. `web::Op.idempotent`
marks the look-ups that may simply run again; `web.hello`'s answer lists
the remote ones for the plugin. Don't switch to explicit nonces to make
sessions survive a lost frame: the reconnect is cheap and the rule keeps
both ends simple.

**Panes on a device** (`crates/web/src/remote/panes.rs`;
`docs/working/e2e-protocol.md`, "Panes"). `pane.open` (an op, so the
daemon's allow-list decides it and applies control) attaches a view
client and runs a task per stream; bytes go both ways as pane frames,
`resize`, `ack` and `close` are events, and the host says `closed`. The
host sends on a stream only under the device's credit (64 KiB and 48
frames unacknowledged; the page acknowledges what xterm.js has parsed),
only while the link's queue is under 32 KiB (`outq::LOW_MARK`: frames
are encrypted when queued, so this is what keeps an answer from waiting
behind a busy pane), and no faster than 64 KiB/s per pane. **A view
client is never left unread**: tmux stops discarding for a client whose
last redraw isn't written yet, so an unread one makes the tmux server
buffer a flood whole. The task keeps reading into a hold of at most 256
KiB while it may not send; past that it drops the hold, ends the client,
and when it may send again attaches a fresh one behind `CAN ESC c`
(only unsent bytes go; the device gets one whole redraw). Reads after 15
ms of quiet go at once, else they gather for 15 ms. A pane lives in one
session: a reconnect reopens it (tmux draws the whole screen for the new
client). An open with `history` (the desktop page) gets the pane's
inline history in its answer, clipped on the host to the newest lines
within 128 KiB (it travels on the control stream, outside the pane's
credit), and its view client leaves the mouse to the page. 3 panes per
device (two shown at once, one of slack while switching), 8 remote in
all. A view-only device (`rlord
relay input <device> off`, the Devices screens; never an MCP tool or a
remote op) is read-only: it watches panes and lists, nothing else. It
gets read-only clients and never holds a pane, and the daemon refuses
it every remote op not marked `view_only` in `web::OPS` (the look-ups,
`page.report`, `page.pending`, `pane.open`, `device.leave`): stop,
restart, resume, archive, rename, tags, pin, the group edits, the
overlord switch, the overlord box, both forms and fork are all refused
(`not_allowed`). The rule is default deny: a new remote op is refused
to such a device until someone marks it, and a test in `web.rs` lists
both sets. A switch
while it is connected reaches its pages at once as
`{"event":"input","input"}` (as `hello.input`). Its pages keep what it
can't use (session actions, the details panel's edits, the group edits,
the overlord's agents, the overlord box, New session, the code folder,
Fork) visible but disabled, with "View only" beside them
(`components/ViewOnly.tsx`; the user's call: greyed out, not hidden).
The audit log
names opens, takes, the first input and closes, never bytes.

**Pairing is user-only and confirmed.** `rlord relay pair` (or the TUI's
Devices screen, or the local page's) shows a QR: the pin, a one-use
rendezvous id, the host's static key and a pairing secret, valid 300 s
for one device. Both sides then show a six-digit code from the handshake
hash, in two groups of three. The host's prompt stays yes or no (the
maintainer's choice over typing the code) and says on every surface
that the device in hand must show the same code, and that another code
or none means a different device scanned the QR (`rlord_core::
pair_words`, and the page's copy). It adds a line when earlier tries on
the QR failed (the pending device's `failed`); a device the relay
refused while another one waits is not seen by the host. The device is stored, put on the relay's allow-list and able to
call anything only after the user confirms on the host. The confirm
names the device the user checked by its code (`relay.confirm {code}`,
from the CLI, the TUI and the page alike): if another device waits by
the time the user answers, the plugin refuses it. A waiting device that
leaves (its link, or the host's relay connection, ends) closes the
pairing, so none can take its place. Never an MCP
tool, never reachable from a device. Confirming needs a person: `rlord
relay confirm` asks on a terminal and refuses without one, and the TUI
and the local page ask too. The overlord and worker sessions are told
never to run `rlord relay pair`, `confirm`, `input` or `setup`
(`overlord.md`, `session_tools::lookup_section`, the session MCP
server's instructions). That stops an agent running the command, not a
process that fakes a terminal or calls the socket itself: so every
surface shows a notice when a device is paired, by any path
(`relay::remote_state` compares device ids across the plugin's reports;
the first report after a start is not news), the other paired devices
included.

**A device may be paired for a while.** The user picks its lifetime when
pairing, on the host only (`relay.pair {lifetime}`: `rlord relay pair
--expires`, the Devices screens' Never, 7 days, 1 month or 1 year;
`rlord_core::device_expiry`); the device's record gets `expires_at` at
confirmation, and nothing changes it (no extend: pair again, which
replaces the record). Once it passes, the plugin treats the device as
revoked (`lapse_devices` in `remote/mod.rs`, every tick): off the relay's
allow-list, so the relay closes a connected device with 4403 and refuses
it after, its live links dropped, its mailbox forgotten, no signals; the
engine hears the same 4403 as for a revoke. The device's `hello` carries
`expires_at` (null: never), which the engine keeps with the host's
record; a 4403 once it has passed (by the device's clock, with a minute
to spare) is `revoked` with `expired: true`, so the phone and the Mac say
the pairing expired on their unpaired screens (the Mac keeps that in
`servers.json`). Unlike a revoke the record stays, `expired: true` in
`web.remote_state`, so the Devices screens show it until the user
removes it (`relay.revoke`); the daemon counts it as no surface (`relay::
paired`) and the page's header doesn't count it. The overlord sees none of
this. Apart from that, a device unused for `[remote]
device_expiry_days` (90) is revoked outright.

**How a device's request reaches the daemon.** The plugin passes the
control stream's `{id, op, args}` on as `web.call {op, args, via:
"remote", device}`. `web::OPS` has a `remote` column: a device may call
what a local page may except device management (it may remove itself: `device.leave`, which a
local page is refused as `bad_request`; the plugin removes the device as
`revoke` does once the answer has had time to reach it). To
make an op remote, set `remote: true` on its `Op` and test it from a
device in `web_api.rs`; an op is local-only unless a device needs it.
Mark it `.idempotent()` only if running it twice is the same as once (a
look-up); anything else is deduplicated by request id.
`session.messages {ref}` gives a session's recent conversation (the
overlord's too, by its id) as text, read from its transcript (at most 50
messages of 4 KiB), for the phone's Transcript tab. `overlord.ask` is
remote again from `api` 4 (the Mac app's page sends forms with it). A
new remote op is refused to a view-only device unless marked
`.view_only()`: mark it only if it changes nothing a user would call a
change. A device's `hello` carries `api`, the
remote API level (`web::API`, from `web.hello`'s answer): the ops, the
snapshot and the `ui` commands as a device sees them. Within a level
they only grow; `web_api.rs` pins the remote ops and snapshot keys
against `crates/daemon/tests/fixtures/remote_api.json`.

**A device as a surface.** A paired device (a phone, or a Mac
app connected to another computer) is a third kind of surface
beside the terminal and the pages. The daemon keeps a page's record per
device, by the id the plugin stamps (`page.report` and `page.pending`
are remote; the device's `hello` gives its id as `page`), at most 16,
dropped when the plugin's `web.remote_state` no longer lists it as
paired. Its last use is the daemon's clock at a user-driven op from it or
a `page.report` with `input`; one never used counts only while it has a
live session. `ui::pick` takes devices beside pages by the same rule
(`ui_target = "web"` covers both); `target_local` leaves them out for
what needs this computer (`open_keys`; the overlay is
the terminal's anyway), which then takes a terminal or page, or fails
naming them. Answers say `"on": "device"`; `ui.state` has `device`, shaped
like `web`. A device's command is the line `{"notify":"ui","to":
"device","device","n","cmd"}`, parked in that device's one slot (10
minutes): the plugin sends `{"event":"ui","cmd"}` on its live session
and says `web.ui_delivered {device, n}`, which clears the slot; with no
live session it asks the relay to `signal` the device, and the
device's `page.pending` at its next `hello` hands the command over,
once. A phone gets no notices of what opened elsewhere.

The user's commands (`relay.*`, `daemon/src/relay.rs`) go the other
way. They are dispatched from the socket only, never through
`Daemon::rpc`, so neither an MCP tool nor a `web.call` op can reach them
(`relay.` is also a forbidden family). The daemon forwards each to the
plugin on the `web.subscribe` stream as `{"notify":"remote","id","req"}`
(never folded into `changed`, never sent to `events.subscribe`) and waits
up to 10 s for `web.remote_reply`; it starts the plugin first when
needed. The plugin reports its state with `web.remote_state`; the daemon
keeps it (normalised, cleared when the plugin's stream ends) for
`relay.status`, the Devices screens and a page's `snapshot.relay`, and
puts a notice on every surface when a device starts waiting for
confirmation. `rlord_core::qr` draws the pairing code (the `rlord`
binary only ever draws a string the plugin gave it). `start_if_enabled`
also starts the plugin for `[remote] enabled`. The page's Devices view
is a modal (form kind `devices`).

### The phone app

Built on the feature branch only, and dark: no release, TestFlight or
store build until the final merge to `main`; it is built and installed
locally (`cargo xtask app …`, CONTRIBUTING.md). iOS first; Android's shell
is still to come and needs nothing new from the engine or the page.

**Three layers, one network path.**

- *The engine* (`crates/e2e-client`, `rlord_e2e_client`) is the device's
  whole side of the protocol, natively: the relay link (tokio,
  tokio-tungstenite, rustls with ring and `webpki-roots`), the pin check,
  the Noise sessions, the mailbox, the outbox and the reconnect loop.
  `machine` is sans-IO (every rule of the loop and the outbox, unit
  tested with a scripted link and a fake clock); `driver` runs it on a
  small runtime the engine owns; `Engine` is the facade
  (`page_message`, `scanned`, `lifecycle`, `network`,
  `background_check`, `wipe`, `shutdown`). The platform gives it three
  traits: `Signers` (the relay key per host, Secure Enclave on iOS; DER
  or `r || s`, high S accepted), `Vault` (seals every file at rest) and
  `Listener` (`to_page`, `notify`). `check-deps` keeps rlord and the
  relay out of its tree, and it out of `rlord`'s. It starts as if in the
  background: the shell says `lifecycle(true)` when the app is in front.
- *The FFI* (`crates/e2e-ffi`) is UniFFI over the engine, proc-macro
  only. It stays small on purpose: a page feature travels as JSON
  through `page_message` and `to_page`, so it needs no binding change.
  The vault's `open` is `unseal` there (UniFFI 0.32.2 escapes Swift's
  `open` into the C header).
- *The shell* (`apps/ios`, SwiftUI) starts the engine, passes JSON
  between it and the page, serves the scanner and its own settings,
  reports scene phase and `NWPathMonitor` changes, locks the app after 5
  minutes away, and runs the OS's background refresh. It has no logic
  the engine or the page can hold.
- *The page* is the phone build of the local page (`cargo xtask web
  build --app`, `dist-app/`): the same store and views behind
  `RemoteTransport`, which posts to the shell
  (`webkit.messageHandlers.rlord`) and is answered through
  `window.__rlord_recv`. Its terminal is xterm.js with the WebGL
  renderer only (a lost context gets a new addon; the CSP stays
  `style-src 'self'`, which refuses only xterm.js's `<style>` elements,
  unused by WebGL): every session and the overlord are reached through
  their pane (`remotePane.ts`'s `RemotePaneLink`, `term.ts`), with an input
  dock below it (`components/InputDock.tsx`: a key row over the
  keyboard, a line written or dictated and sent as one paste, Take over
  in its place while another screen holds the pane), and a Transcript tab
  (`session.messages`). The WebView loads it from the bundle through a
  scheme handler (`rlord-app://page/`) under `connect-src 'none'` and
  Trusted Types, with a content rule list that blocks every other URL:
  the page can't reach the network at all. The engine's relay link is
  the app's only connection; `check-deps` fails if `apps/` names a
  network API.
- *The Mac app's remote page* (`cargo xtask web build --mac`,
  `dist-mac/`, `mac.html` and `macApp.tsx`) is the desktop page over the
  same bridge: `desktop/App.tsx` behind `RemoteTransport` and
  `RemotePaneLink`, with `MAC_REMOTE_CAPS` (forms, keys, details, group
  edits, theme, pane history; no device management). It needs
  `api` 4 and says so to an older host. Pairing takes a pasted code
  (`rlord relay pair --text`): the page sends the shell `pair_code`,
  which scans it with the Mac's name as the default device name. In the
  Mac app each paired computer has its own engine, page and folder
  (`apps/macos/rlord/RemoteMode.swift`, `Servers.swift`); its keys are
  Secure Enclave keys in the data protection keychain under the app's
  keychain access group, as on the phone, labelled with that folder
  (`MacKeys.swift`): forgetting a remote removes them, and at launch the
  keys of a folder that is gone are removed. A computer that unpairs or
  revokes the Mac from its side (or whose pairing of it expired) stays listed, marked unpaired in
  `servers.json`, with one line in place of its page and "Pair again"
  (a new pairing by code, which replaces the entry and its keys once
  paired) or "Remove" (the user's call); the Mac's own Unpair removes
  it. The access group needs the
  team's signature and profile; a build without it refuses remote mode
  and says how to build it. Views take a `LinkFor` (a pane
  link per target), so neither app page's bundle holds a websocket;
  `check-app --mac` holds it to the phone page's rules. `cargo xtask app
  dev --mac` serves its dev build over `rlord-device bridge`, and `app
  test-e2e` drives it in headless Chromium (`playwright.mac.config.ts`).

**The bridge contract.** Page to engine: requests `{id, op, args}` as on
a local page, and `app` messages (`ready`, which replays `conn`,
`pairing`, `outbox` and the last `hello` so a reload restores
everything; `pair_continue`, `pair_cancel`, `unpair`, `cancel`,
`status`), and `pane` messages (`input` with base64 bytes, `resize`,
`ack`, `close`). The shell answers `scan` (the Mac's `pair_code`), `settings`, `paste` (the
pasteboard's text, read only then), `copy` and `dictate_start`,
`dictate_stop`, `dictate_cancel` and `dictate_warm` (on-device
dictation, a test build: `dictation` events back, each with the speech
model's state; docs/working/web-ui-remote.md) itself, and `haptic`
(`kind` `warning` or `error`, no answer: a Send that may not have
arrived or was refused, the pane taken by another screen; played with
`UINotificationFeedbackGenerator`, not in the background, an unknown
`kind` dropped). The kinds name outcomes, not gestures: a key click
can't come through without a contract change. The page sends `haptic`
only when the shell's `settings` say `platform` `ios`. The shell plays
dictation's own haptics without the page (recording live, stopped by
itself at the limit or with the audio taken away, failed). It sends
`back` when the user swipes right from the screen's left edge (its own
pan for touches that begin within 20 pt of it, after WebKit's back
swipe fails, so a swipe that starts on the terminal goes back too; the
page goes to the list as its back link does, and its terminal ignores
touches that begin in that strip: no mouse report, no selection, no
wheel into tmux's copy mode);
its web view's content view has no accessory bar and no smart
punctuation. Engine to
page: answers by id and events (`conn` with its state, `pairing`,
`outbox`, `hello`, `changed`, `ui`, `status`, `pane` with `data` or
`closed`; `closed` `link` for every open stream when a session ends).
The engine pings at once when input got no answer for 5 s and redials
5 s later. A page feature that a
phone should have is an op with `remote: true` (Remote access, above)
and, when the page draws it, a `caps` check in `transport.ts`; nothing in
the engine or the shell changes for it. The page reads `api` from the
host's `hello` and says "update the app" or "update rlord" across a
level it doesn't speak.

**What the phone keeps.** Per paired host (one in this slice), in the
app's own folder, out of backups, sealed by the vault (an enclave key,
`AfterFirstUnlockThisDeviceOnly`): the device's X25519 key, the host's
public key, the pin, the mailbox state, the outbox (at most 16 entries;
a described new session waits up to 24 hours) and the last `rev`. The relay key never
leaves the enclave. Nothing of the host's but its public key and the
pin. A debug build on a Mac without an enclave falls back to software
keys; a release build refuses to start.

**Background.** Going to the background, the engine sends what is
queued and closes the link (no socket is held). The OS's refresh
(`BGAppRefreshTask`, `com.robot-lord.rlord.refresh`, asked for each time
the app leaves the front) calls `background_check` with a 20 s budget:
it dials, and only if the relay says something waits does it make a
session, take the state and call `notify` with the count of sessions
newly waiting. The notification is a count, made on the phone. No push
yet: a refresh is the OS's choice of time.

**Without a phone.** `rlord-device bridge` runs the same engine (software
keys) behind a websocket on 127.0.0.1 that plays the shell: it serves
`scan`, `settings`, `copy` and `paste`, drops `haptic`, passes
everything else to the engine, and refuses
a connection whose `Origin` it wasn't given. The dev build of the phone
page (`app-dev.html`, `vite build --mode app-dev`, `dist-app-dev/`) adds
a shim that makes `webkit.messageHandlers.rlord` that websocket, under a
CSP whose only change is `connect-src ws://127.0.0.1:<port>`; the phone
bundle can't carry it (`web check-app` fails on its marker, on
`WebSocket` and on `ws://`). `crates/web/examples/remote_stack.rs` is a
loopback host for both: an in-memory daemon with fixture sessions, the
real plugin and relay, and a fake overlord (the example itself in a pane
of a scratch tmux server, answering in a Claude-format transcript; the
agents' names on its PATH are the example too, so no real agent runs).
`cargo xtask app dev` opens the page in a desktop browser over it;
`cargo xtask app test-e2e` runs the page's own store and
`RemoteTransport` in Node over it (CI's `web` job); `cargo xtask app
test-ios` drives the simulator against it (pair, list, background and
back, relay restart, typing into the overlord's pane) through its
control folder. `cargo xtask app test-term` runs the real Claude Code
(pinned, on the fake model) in a demo rlord behind the real relay and
the engine, and reads it through `RemotePaneLink` into a headless
xterm.js (CI's `web` job too).

## rlord's private tmux server (2026-11-10)

All tmux use goes to a dedicated server, `tmux -L rlord`, started with a
generated `<data>/tmux.conf`. That config turns the status bar off, sets no
prefix, unbinds the prefix table, and turns mouse and extended keys on.
`set-clipboard on` passes an agent's OSC 52 copy on to the screens
showing it and `get-clipboard off` stops any pane reading the clipboard
(the desktop page's rule is under "Web UI"). On a tmux that reports the terminal's light or dark background (3.6+,
gated by `%if` on the server's `#{version}`), it adds
`client-light-theme[90]` / `client-dark-theme[90]` hooks that set the
server-wide `@rlord-theme` (`dark` or `light`), which the agent session
bar reads (index 90 leaves index 0 to an imported profile's hooks).
Terminals don't always report at first, so on any tmux the config also
picks it from the system appearance when it loads
(`themes::appearance_shell_checks`; left unset when it can't tell, e.g.
Linux without GNOME's `color-scheme`, and the bar is plain). The pick
marks itself (`@rlord-bar-pick`); a reload picks again only over its own
value, never over a terminal's report. Last, it sources `tmux.local.conf` if present, so the
user's lines win. The overlord overlay popup uses the terminal's own
colours (`tmux::plain_popup_style`), never a painted background: the
agent inside picked its text colours for those. The only root-table bindings are
rlord's navigation keys. Every tmux invocation goes through
`core::tmux::tmux_cmd()`. It adds `-L rlord -f <conf>` and drops an enclosing
`TMUX` that points at the user's own server (it keeps one pointing at ours,
which tmux needs to resolve "current client"). `inside_rlord()` (the socket
in `$TMUX`) decides between switch-client and exec'ing an attach. Started
from inside the user's tmux, `rlord` nests a client. The overlord's session
has its own bar (magenta, `◆ OVERLORD`).

**The agent session bar** (`core::tmux_bar`; rlord's own, with no profile
or `profile = "keys"`): the agent's marker, the session's display name in
a chip and its status (the list's glyph, label and hue) on the left;
rlord's keys as clickable chips on the right, after the update notice
when there is one ("The update check"); on a band in one of three
tints (`[tmux] bar_tint`; `mix` picks one per session from a hash of its
id, so nothing is stored). Each session carries its rendering for dark,
light and plain as session options (`@rlord-left-dark` and so on), set by
`profile::sync`; `status-style`/`-left`/`-right` pick one with a `#{?…}`
on `@rlord-theme`. The name and status change, so they live in
`@rlord-name` and `@rlord-status`, which a daemon thread (`daemon::bar`)
keeps current: woken by the daemon's change notifications (and a slow
fallback), it reads the live sessions' shown status (the list's
precedence: background work over your turn) and pushes the text of every
session whose text changed in one batched tmux call. Colours are lowercase hex: tmux reads `#D`
and `#F` in a format as the pane id and window flags.

### The user's tmux profile, per session

`rlord tmux import` (`core::tmux_profile`) asks tmux itself what the user's
config produced:

1. Start a scratch server with the user's config (no `-f`, so tmux finds it).
   It runs under a symlink mirror of `$HOME` that leaves out the
   resurrect/continuum plugin directories, so restore plugins can't act.
   `run` and plugin scripts get the scratch server's `$TMUX`, so they only
   touch that server.
2. Start a second scratch server with `-f /dev/null`.
3. Dump keys and options from both (waiting until plugin loading settles),
   and sort them:
   - **Bindings:** every table is copied whole. `root` becomes `rlord-user`,
     minus rlord's keys, `kill-server` and restore-plugin bindings.
   - **Options:** `@` options are copied. Server options come only from an
     allow-list, with the alternate-screen-disabling overrides dropped.
     Session and window options are kept where they differ from tmux's
     defaults or from rlord's config.
4. Apply every line on the clean server, and drop what tmux rejects (e.g.
   `cursor-colour ''`).

The output files:
- `tmux.user.conf` (keys and server options) is sourced by the server
  config. Its bindings are only reachable from sessions using `rlord-user`
  or a prefix.
- `tmux.user.theme.conf` (the light/dark theme hooks and their startup
  pick) is server-wide, so the server config sources it only with the
  whole profile (`[tmux] profile = true`, or `RLORD_TMUX_PROFILE=imported`
  in the `rlord` writing the config). On a running server the daemon
  switches it (`tmux::set_profile_theme`, marked `@rlord_profile_theme`):
  on while any live agent session gets the whole profile (the mode, or
  one turned on by itself with `rlord tmux profile on`), re-applying
  rlord's own hooks after it (`tmux.hooks.conf`: an older import sets its
  hooks without an index, which would replace them; imports now write
  index 0);
  off unsets the hooks at index 0 and the pane colours they manage, then
  re-reads `tmux.local.conf`.
- `tmux.user.{session,window}.conf` are applied per session with
  `source-file -t`, plus a per-session `after-new-window` hook.
- Keys only (`[tmux] profile = "keys"`) applies `.keys.conf` copies of
  those two without the look options (`tmux_profile::is_look`: status bar,
  styles, formats, colours, borders). They are derived when applied, so an
  existing import needs no re-run.

Per session, tmux options do the scoping:
- `key-table` is a session option, so the list page keeps `root`.
- A custom key table does not fall back to `root`, so rlord binds its keys
  in both tables.
- `@rlord_profile` marks a session's profile: `full` or `keys`.
- Turning it on records the options its files set
  (`@rlord_profile_set`, `@rlord_profile_wset`); turning it off unsets
  exactly those (and the key table and hook), on the session and each
  window. rlord's own options (its bar, the overlord's pinned
  `window-size`) are never touched, and a re-import in between doesn't
  change what is undone. A session an older rlord put on its profile has
  no record: off then unsets every local option except rlord's own, as
  before. Turning the whole profile on first unsets rlord's bar
  (`tmux_bar::BAR_OPTIONS`), so none of it shows through the user's.

The on/off choice:
- A per-session choice is stored in `kv` (`tmux_profile:<id>`); otherwise the
  `[tmux] profile` default applies. "On" means the whole profile, or keys
  only when `[tmux] profile = "keys"`. The overlord gets its narrowest
  part whenever agent sessions get any of the profile: the key table,
  prefix and copy-mode keys (`tmux::set_overlord_keys`, tracked and undone
  like the rest), never behaviour options or the new-window hook.
- The daemon applies it on session new/restart, on startup, on reset, and
  after an import (`tmux.reload`).
- The agent pane is pinned as `@rlord_pane`, because a user's
  `split-window -b` lists the new pane first.

`rlord reset` restarts the daemon (via launchd or systemd only when the
service manager's pid is ours), then `admin.reset` closes overlays, reconciles, re-sources the config,
rebinds keys, and respawns the list's pane. `--hard` first kills the server.
It also removes legacy `rlord`/`rlord_*` sessions and `rlord nav` bindings
from the user's default server, but only for the real socket.

## The overlord (built 2026-11-10)

The product's primary control surface: an agent session
(`role = 'overlord'`, fixed tmux name `overlord-rlord`) that the user talks to,
wired to rlord's MCP server. There can be one per agent, with exactly one
active ("One per agent, one active", below); what follows holds for each.
A strong model at medium effort
(`[overlord] model` / `effort`; the effort is a launch flag, per agent:
`overlord::effort_args`). On Codex with no model set, the setup form and
a newly created overlord take the best-priority "astra" model in Codex's
catalog (`models_cache.json`; the `opus` equivalent: a slug ending
`-astra` first, then a variant such as `-astra-mini`). With no match, or
when the user's Codex `config.toml` sets `model`, it stays "" (Codex's
own default), which is always a choice in the form. The form offers each
model's `supported_reasoning_levels` and follows the Model row. It is resolved when the overlord is
created and stored on its session, so a catalog update never changes a
running overlord's model behind the user's back. It does light work itself and sends the rest to
subagents and new sessions, which `overlord.md` states first. It lives in
`<data>/overlord/` (an overlord that began as the "mastermind" of the
former two-session design keeps `<data>/mastermind/`, so its conversation
resumes: the folder is the session's `project_path`, never assumed). Each
`ensure`
regenerates that folder's `CLAUDE.md`, `AGENTS.md` and `GEMINI.md` (the same
standing instructions under each agent's file name: the built-in
`daemon/src/overlord.md` plus the user's `overlord.md`), each agent's MCP
config and each agent's subagent files (`overlord::write_files`; every
agent's are written, whichever runs it). These are project files, so each
agent still loads the user's own global instructions too. Its adapter flags
ride in `launch_spec.extra_args`, so resume reuses them; they are rewritten
on every `ensure`, fresh restart and plain restart (the list, the CLI, MCP,
a Remote Control toggle: `overlord::refresh_if_overlord`, best effort), so a
config change (effort included) reaches it at its next start.

Any agent can run it (`write_files` matches on `Agent` with no wildcard
arm, so a new agent doesn't build until it is wired). The surface is the same for
each, in its own terms: rlord's tools without a prompt, reading without a
prompt, a prompt for anything that writes or runs a command.

| | MCP server and its tools | Everything else | Subagents |
|---|---|---|---|
| Claude | `--mcp-config <folder>/mcp.json`, `--allowedTools mcp__rlord,Read,Grep,Glob` (with `confirm_sends`: rlord's tools listed without `agents::SEND_TOOLS`) | asks | `.claude/agents/*.md` |
| Codex | `-c mcp_servers.rlord.{command,args,env_vars}`, `default_tools_approval_mode="approve"` (`codex::overlord_args`) | `-c sandbox_mode="read-only"`, `-c approval_policy="on-request"`, `-c check_for_update_on_startup=false` | `.codex/agents/*.toml` |
| OpenCode | `<folder>/opencode.json`: `mcp.servers.rlord` (`opencode::overlord_config`); no flags | its `permissions`: `*` asks, then `read`/`glob`/`grep`, rlord's own subagents by name, `rlord_*` allow (last match wins); repeated under `agents.<name>`, except rlord's subagents: `*` asks, then only their own rlord tools | `.opencode/agents/*.md` |

Things that are not visible at the call site:

- **`rlord mcp --overlord --socket <path>`**: every agent's config names the daemon's
  socket as the daemon resolved it, and `rlord mcp` then never autostarts
  a daemon. An agent may start the server with another environment
  (OpenCode's shared server keeps whatever environment first started it,
  where the XDG dirs could name another socket). What `rlord mcp` still
  reads from its environment is one list, `agents::MCP_ENV` (the calling
  session's id, only logged): Codex, which starts a server with a short
  environment of its own, passes it on in `env_vars`; OpenCode blanks it
  in `environment`.
- **Codex's approvals.** `approval_policy="on-request"`: commands run in
  the read-only sandbox unasked, and anything needing more asks.
  `"untrusted"` (ask for anything not known to be read-only) would be
  stricter, but Codex 0.167 refuses it ("no longer supported"). The
  sandbox keeps a shell command from reaching rlord's tmux socket: the
  connection is refused on macOS, and on Linux too where Codex's sandbox
  can start (see the launch checklist for what has been checked). Where it
  can't start (e.g. stock Ubuntu 24.04 for a non-root user, with
  `kernel.apparmor_restrict_unprivileged_userns=1`), commands fail in the
  sandbox and, under `on-request`, Codex asks to run them without it:
  approving that lets a command reach the socket. It doesn't
  stop the overlord typing into sessions: `send_to_session` does that, on
  every agent, without a prompt (below).
- **`send_to_session` runs unasked, by design.** rlord expects to be run
  by its user on a machine they trust, or over a remote connection they
  trust. Little untrusted text reaches the overlord: it works from rlord's
  own data and the user's requests, not arbitrary content. So it can type
  into sessions without asking. That is what lets it orchestrate. Prompt
  injection would take a setup very different from the one rlord is built
  for. `[overlord] confirm_sends = true` makes each send (and `compact_session`, `resume_after_limit`, `set_auto_resume`) ask, for anyone
  who wants that (`write_files`): Claude lists rlord's tools one by one in
  `--allowedTools` without them (`claude_allowed_tools`); Codex adds
  `mcp_servers.rlord.tools.<tool>.approval_mode="prompt"` for each
  (checked live on 0.167.2: Codex asks "Allow the rlord MCP server to run
  tool send_to_session?"); OpenCode adds an ask rule for each
  (`rlord_send_to_session`, …) after `rlord_*`. They are
  `agents::SEND_TOOLS`.
- **Codex's folder trust is passed as a whole table**
  (`-c 'projects={"<dir>"={trust_level="trusted"}}'`): a dotted override
  path can't hold a quoted key, and without trust Codex stops at a "trust
  this folder?" screen and ignores `.codex/agents`. It replaces the user's
  whole `projects` table for that run only (their other folders' trust is
  unknown to it); nothing is written under `~/.codex`.
- **OpenCode's MCP server process belongs to its shared server**, not the
  pane (hence `--socket`). OpenCode calls MCP tools from a Code Mode script
  (`execute`), which needs no rule of its own: OpenCode checks each tool a
  script calls (an rlord tool runs unasked; `fetch` asks as a web fetch),
  and a script can't import `fs` or `child_process` (checked live,
  OpenCode 2.2.7).
- **OpenCode merges rules by level, not by file**: the top-level rules of
  every config file (the user's global ones first, the folder's after),
  then every file's agent-level rules (`agents.<name>.permissions`). A
  user's own global agent-level `allow` would otherwise come last and
  override the overlord's `*` ask, so the folder config repeats its rules
  under every agent a conversation there can run as: `build`, `plan`,
  `general`, `explore`, rlord's subagents, and the user's own global
  agents (`opencode::user_agents`: only the names, from the `agent` /
  `agents` keys of OpenCode's global config files and the Markdown agents
  in its `agent(s)/` folders, read when the folder is written). An agent
  the user adds after that is covered from the overlord's next start.
- **Codex reports nothing until a prompt.** It creates the conversation,
  and runs SessionStart, with the first prompt of a new conversation and
  the next prompt of a resumed one. `ask` types into the overlord only once
  it has left `starting`, so `daemon::discover` settles such a session once
  its pane has been up a moment and shows Codex's composer
  (`codex::composer_shown`: the lowest `›` line of the bottom input area,
  not a numbered dialog choice such as an update or trust question;
  `first_prompt_due`, and `follow` for a session still starting). After
  20s it settles on any screen without a numbered dialog
  (`codex::dialog_shown`), logged, so a composer drawn differently can't
  leave it starting for ever. While
  starting, only transcript lines written since the (re)start count
  (`transcript::working_since`): a conversation killed mid-turn ends on a
  turn that never closes, and resumed it is the user's turn. An overlord
  that stopped with no conversation bound looks in Codex's index once more
  (`discover::bind_now`) and resumes what it finds; only with nothing
  there does it start fresh.
- Subagent definitions are kept once, in Claude's format (`tidy.md`,
  `import.md`), and converted (`overlord::subagent_parts`). A Codex or
  OpenCode subagent inherits the overlord's tools. Claude's file narrows
  them (`tools:`); OpenCode's are narrowed in the folder's
  `opencode.json` (`agents.<name>.permissions`: everything asks, then the
  rlord tools from the `tools:` line are allowed); a Codex one can't be. A plain copy goes to `<folder>/subagents/` for an overlord
  that can't start one.

### One per agent, one active

Each agent (Claude Code, Codex, OpenCode) can have its own overlord. One is
**active** and gets everything addressed to "the overlord": the overlay,
`overlord.ask` and the `n` form, `ui.goto` on its row, Remote Control's
`overlord: true`. The others keep running with their own conversation and
are sent nothing. Only the user switches (`overlord::switch`, RPC
`overlord.switch {agent}`): the first switch to an agent creates its
overlord with that agent's defaults (`model_effort_for`), later ones find
it as it was (started again if it had stopped). Nothing switches by itself,
including when the active one hits a usage limit.

- **Out of usage: offered, not done.** When the active overlord's row
  carries a `limit` (the same transcript detection as any session,
  `limits::annotate`), `overlord.get` adds `limit.switch_to` (installed
  agents other than the active one whose overlord, if any, isn't limited
  too) and `limit.offer` (`overlord::limit_offer`: plain data over the
  roster, no tmux of its own; a limit without a reset time is not offered). The list opens a dialog on a refresh that
  sees `offer` (keys in its first 800ms are dropped; `y` switches through `overlord.switch` and, like esc, records the limit as answered; esc calls
  `overlord.answer_limit_offer`, which stores that limit's `resets_at`
  in kv `overlord_limit_offer_answered`, so the same limit isn't asked
  again but the next one is). Not offered once the limit has reset, or
  with nowhere to go. The overlay's top row says "out of usage until …"
  as before.

- **In the DB** every overlord has role `overlord`, so `is_overlord_role`
  and every refusal built on it (rename, tags, notes, archive, stop from a
  tool, `send_to_session`) hold for all of them without knowing which is
  active. The `agent` column tells them apart (one per agent:
  `overlord::for_agent`). kv `overlord_active` is the active one's id;
  with no kv, or one naming a row that is gone, it is the oldest
  (`Db::overlord`), which is how an install from before this has its one
  overlord active with no migration. All are named `overlord`;
  `resolve_ref("overlord")` means the active one.
- **`Db::overlord()` / `overlord::session()` are the active one.**
  `overlord::all()` is every one. Code that keeps overlords healthy
  iterates all (the idle fresh-restart keeper, the Remote Control keeper,
  `style`, tmux-name and profile sync via `include_overlord`); code that
  talks to the overlord uses the active one. kv `overlord_fresh_at:<id>`
  is per overlord (`overlord::fresh_at` falls back to the old unsuffixed
  key).
- **Folders**: one each. The first overlord has `<data>/overlord/` (or
  `mastermind/`, above); one added for another agent gets
  `<data>/overlord-<agent>/` (`dir_for`). `write_files` writes the same
  files whichever agent runs the folder, so sharing would be safe for the
  files, but every agent finds its conversations by folder (Claude lists
  and resumes per folder, Codex binds a thread by where it started:
  `discover::bind_now`), and separate folders keep each overlord's
  conversations its own. `overlord::dirs()` lists them all, for search
  and import to skip.
- **tmux**: the first is `overlord-rlord`, later ones
  `overlord-rlord-<agent>` (`free_tmux_name`; `is_tmux_name` recognizes
  both, and both are reserved names). A swap renames nothing, so pane
  ids, attached clients and a paste in flight stay valid.
- **Locks**: `Daemon::overlord_send` is still one lock for all overlords.
  `ask::send` reads which is active under it and `overlord.switch` takes
  it, so a request can't be pasted into the overlord the user just
  switched away from. Each overlord's own session lock is as for any
  session (locks.rs).
- **The switchers** all call `overlord.switch`: the overlay (it draws a
  top row (always there, ending in a ✕ close button: tmux swallows
  clicks outside a popup, so it is the mouse way out) with each installed
  agent's marker when there are two or more;
  a click, or `[tmux] overlord_switch`, default `M-s`, read by the
  overlay and never bound in tmux. The key goes round the overlords that
  exist and never creates one; a click on an agent without one, the
  list's menu, `:overlord <agent>` or the CLI does. If a tmux binding
  uses the same key (modifiers compared case-insensitively, as tmux
  does), the switch key is off with a warning. The overlay then shows the other
  pane without closing: `overlay::show`), the overlord row's right-click
  menu, `:overlord <agent>`, and `rlord overlord switch <agent>`.
  `overlord.get` and `overlord.status` carry `overlords`
  (`overlord::roster`: per agent installed / exists / active / running),
  which is what they draw from. `roster` runs tmux and the install
  checks, so it is built after the DB guard drops and cached for a few
  seconds while its rows are unchanged (`Daemon::roster`): the TUI asks
  for `overlord.get` on every refresh. The popup's title is set by tmux when it
  opens and can't change, so with several agents the "fresh 2h ago"
  label moves from the title to the overlay's own row.
- **`recall` reads every overlord's conversations**: all their earlier
  ones plus the other overlords' current ones (`recall::pasts`). The user
  thinks of one overlord desk and switches agents by hand, often because
  one ran out of usage, so "as I said earlier" may have been said to
  another one. The list's "fresh · N earlier" and the earlier
  conversations in the details pane stay the active overlord's own.
  `overlord.continue` given another overlord's conversation (an id from
  `recall`, whose hits name their overlord) makes that overlord active
  without starting it (`overlord::activate`), then continues it there,
  so it starts once, onto that conversation.

- **Asking** (`daemon/src/ask.rs`): `overlord.ask` pastes text into the
  overlord's agent pane (`send::type_into`: bracketed paste, then Enter),
  waiting out `starting` after a (re)start, and refusing while it needs
  the user or its screen shows a dialog (the Enter would answer it).
- **rlord's own prompts** (`daemon/src/own.rs`). The agent reports what
  rlord pastes like any prompt (its UserPromptSubmit hook, OpenCode's
  events, a turn `discover` reads from a transcript), and rlord's own
  messages must not count as the user typing: `last_user_msg_at` feeds
  the "last prompt" sort and resume jobs. So for `send_to_session`, a
  `when_idle` delivery and a resume, `type_into` leaves a marker right
  before the paste, in kv `own_prompts` (`{session id: [{at, source,
  hash, chars}]}`; `source` is `send` or `resume`; a daemon restart keeps
  it). `overlord ask` is not marked: its text is what the user typed, so
  its prompt is the user's. Every reported prompt goes through
  `own::prompt`:
  - **With its text**: Claude and Codex hooks (`prompt`), and OpenCode's
    `session.inbox.enqueued` (`item.payload.text`, per the 2.2.7 schema).
    Only what identifies the text is kept (`PromptMark`: a
    whitespace-insensitive hash, and whether it looks changed by a paste);
    `rlord hook emit` sends `prompt_hash`/`prompt_pasted`, never the
    prompt. A marker with the same hash, up to 10 minutes old, is that
    prompt. Any other text is the user's, however soon after a paste.
  - **A text the agent may have changed.** Agents show a large or
    multi-line paste as a placeholder in their input: Claude Code
    `[Pasted text #1 +30 lines]`, OpenCode `[Pasted ~30 lines]`, Codex
    `[Pasted Content 1234 chars]` (forms read from the 2.2.7 and 0.167
    binaries). Claude's transcripts hold the expanded text (checked
    against local input history), so its hook's `prompt` should too, but
    no hook payload of a large paste was observed. As a guard, a prompt
    with another hash within 5s of the paste is still taken as it when
    rlord's paste was 1000+ characters, or had several lines and the
    reported text holds a placeholder. Never for a short one-line paste
    such as "continue": a placeholder after that is the user pasting.
  - **With no text** (OpenCode's session row read after missed events, a
    turn found in a transcript, a cut-off hook payload): the first prompt
    from 1s before a marker to 30s after it. A user prompt that beats
    rlord's own into that window is read as rlord's; only these
    text-less paths have that gap.

  A matched prompt is logged as `rlord_prompt` (with `source`) and moves
  `last_rlord_msg_at`; any other is `prompt_submitted` and moves
  `last_user_msg_at`. A marker is used once per way of reporting: the
  same prompt told a second way within 5s of the first report (a turn
  read from the transcript, then its hook) is still rlord's; anything
  later, or told the same way, is the user's. It is taken back when its
  paste fails, and expires after 10 minutes. A paste whose marker can't
  be written is not made (held or refused, like any "not now"). "Updated" everywhere (the
  activity sort, the list's last-message time, `triage`) counts all
  three message times; code that means "any prompt" (the overlord's idle
  fresh start, `recall`'s dating, the quiet check before a
  remote-control restart) reads `Session::last_prompt_at`.
- **Typing into a pane** (`send::type_into`), for asks, sends and
  deliveries alike: right before the paste, under the session's lock, the
  pinned agent pane is captured and must be at its input prompt
  (`Agent::at_prompt`: Codex's composer; no Claude `❯ 1.` choice as the
  lowest `❯` line, where a `❯` under a `─` rule is the input box and
  higher ones are history; no OpenCode permission or question lines inside
  its bottom box). A status can't be trusted for this: a Codex session
  without hooks reads as working while an approval is up. (A daemon-mode
  Codex thread with a turn started from another client reads as at its
  prompt: see "Another client on the same thread" under "Codex on its
  shared background server".) Sends also hold
  off while the input holds a draft (read with attributes, so a dim
  placeholder isn't one: Claude's input box, Codex's composer, OpenCode's
  prompt box, whose placeholder is in the muted colour of the `·` on its
  agent line), within 10s (`SETTLE`) of the last paste into that
  session (checked under the paste guard, so two can't race), and while a
  tmux client attached to it was used in the last 5s (someone typing
  there; not the client the overlord's overlay is open on, where the user
  is typing to the overlord). Any of these is "not now": a send queues
  (`when_idle`) or is refused, a delivery waits for a later tick and logs
  `message_held` with the reason once per queued message (the latest
  reason stays in the pending entry's `held`; the row's `mail`
  annotation, `✉` / `✉ draft` in the list).
- **Claude drafts: the prompt stash** (`daemon/src/stash.rs`). In a
  Claude session a draft doesn't hold a message indefinitely; the rule
  is never to lose a draft (a held message is fine). The input box is
  read by one function, `claude::input_box` (core, shared with
  `dialog_shown`). A draft is stashed (Ctrl+S) only when the box is
  recognised, the screen is at its prompt, no "draft stashed" shows on
  its status lines (below the bottom rule, or a line right above the top
  rule that starts with the notice), no record of rlord's is live, the
  whole box (hashed) has sat unchanged for `DRAFT_IDLE` (reset when the
  box is seen empty, someone used a terminal on it, or the session left
  "your turn"), rlord isn't backing off there, and Ctrl+S alone is
  `chat:stash` with no chord starting with it (`keybindings.json` under
  Claude's config dir, read only, read last). After the press the screen
  is polled (`poll_stash`, `TYPING` held only around the key): a
  recognised, empty box at the prompt is the stash; it is recorded (kv
  `draft_stash`), then the message pasted. A dialog or unrecognised
  screen: recorded (it may have happened), nothing typed. The text still
  there: a 10-minute back-off (in memory). The stash is one slot
  (stashing again loses the first: checked live). Claude Code restores
  the draft by itself about 2s after the delivered turn (seen live,
  2.1.331), so rlord never presses Ctrl+S to restore: a press after the
  auto-restore would stash the draft again. While a record is live,
  every message to the session holds (`Kind::Stash`), empty box or not,
  so no paste races the restore. The record clears (`draft_restored`)
  when the draft's first row shows back in the box (whitespace
  normalised; or the box's text starts with it, rewrapped), when the
  user sends a prompt of their own after rlord's message
  (`last_user_msg_at` past the record's `sent_at`), or on
  `rlord stash-dismiss` (RPC `session.stash_dismiss`). A minute after the
  turn ended without any of those, the row shows `⎘` (`draft_stash:
  "stale"`); nothing is pressed. A session stopped, errored, archived or
  gone with a record logs `draft_lost_with_session` (with the first
  line) and the record goes. A hold's kind (`Why::kind`: draft, stash)
  is stored with its reason (`held_kind`); a hold lifts when the session
  leaves "your turn", and `held_logged` keeps it logged once per
  message.
- **Per-session lock** (`daemon/src/locks.rs`): taken by sends,
  deliveries and asks around the final re-read and the paste, and by
  restart, stop, archive, fresh restarts and `overlord.continue` (and the
  overlord's `ensure` / `set_model`). Order: `overlord_send`, then the
  session's lock, then the DB; never the session's lock while holding the
  DB. `TYPING` comes last.
- **Passing work to a session** (`daemon/src/send.rs`, MCP
  `send_to_session`, method `session.send {ref, text, context,
  when_idle}`): the user's `text` and the overlord's optional `context`
  are framed by code (`send::framed` over `context::frame_message`: a
  `[rlord]` line, the words, then the context labelled as the
  overlord's). Delivery per agent:
  - **OpenCode:** `POST /api/session/<id>/prompt` with `delivery:
    "queue"` (`Service::queue_prompt`), mid-turn only with `when_idle` (as for every agent); its inbox runs
    it once the current turn is over. Marked as rlord's first
    (`own::mark`). Only a surely refused POST (no connection, a 4xx)
    falls back to the pane; an unanswered one is logged `unknown` and
    never sent again.
  - **Claude and Codex, mid-turn** (`when_idle`): held; the session's own
    live Stop hook claims it (`send::stop_claim`) and answers
    `{"decision": "block", "reason": <framed text>}`, so the agent goes on
    with it in the same turn. The Stop sets idle as usual; the ack sets it working again (a lost ack never leaves it working), and the idle paste leaves a claim alone for 10s. Limited, stopped, restarting or errored sessions are not claimed; a Stop is never a usage-limit reply (Claude ends such a turn with `StopFailure`). Codex the same in the pane only (`send::CODEX_STOP_CLAIM`; a daemon-mode session gets the idle paste until checked live), and not when its transcript's last `task_complete` carries an error (Codex has no `StopFailure`, so a limit or API error would otherwise be claimed into); checked live on 0.169.0: the TUI shows "Blocked by hook" with the reason and the agent answers it; the second Stop has `stop_hook_active: true`). It leaves the
    queue on the hook client's ack (`hook.ack`, ack ids `send:<id>:<n>`;
    unacknowledged, the next Stop or the idle paste carries it again: at
    most one duplicate). At most `CLAIMS_MAX` (3) acknowledged claims in a row (kv
    `stop_claims:<id>`, cleared by a prompt or a Stop that carries
    nothing); then the turn ends and it is typed in. Not while its first
    prompt is still on its way.
  - **Idle:** pasted into the target's pinned agent pane.

  Working or needs-you is refused unless `when_idle`. Waiting messages
  add up (kv `send_pending`: `parts` in order, `text` all of them framed
  as one); a direct send takes them with it, and each path removes only
  the parts it carried (`send::take`), so one added meanwhile stays. A 2s
  tick pastes them once the turn has been over 2s, re-read under the
  session's lock. Stopped, starting, error, archived and the overlord
  itself are refused; pending messages are dropped when their session
  stops or goes. Logged as `message_sent` / `message_queued` /
  `message_held` / `message_delivered` (with `via`) / `message_dropped`;
  `from` is `overlord`, or `session` with `by` (a worker's
  `send_to_session`; a delivery of mixed parts says `mixed`).
  `overlord.new_session` formats the list's `n` form as a
  `[rlord new-session request]` message: one hints line
  (`ask::HINTS_LINE`: the description wins over a default; ask before
  overriding a hint the user picked), the hints with whether each was
  picked or defaulted, then the description verbatim; `overlord.md`
  ("Requests from a form") defines what the overlord does with one. On
  a contradiction it asks in its own conversation; no form is reopened.
  This describe → hand off loop is the pattern for config-style input
  (CLAUDE.md). `rlord overlord ask` is the CLI.
  Every TUI flow that hands the overlord the user's words (the `n` form,
  the code-folder form, the import
  offer's `y`) lands the user in the overlord: `App::land_in_overlord`
  asks `ui.overlord` with `show: true` (reopened, never toggled shut) on
  another thread (as `show_overlord` does for every other opening), so
  the list never waits on the overlord starting. While the message is on
  its way and for 10s after (`ask::deliver`), the overlay's top row says
  after the switcher that the form only sent the overlord a message. It
  isn't said in the message: the agents fold a multi-line paste into a
  placeholder. An overlay opened this way (`rlord overlay --outbox`) asks
  `overlord.outbox` on another thread, with a short timeout, until the
  daemon says nothing is there. A failure stays 30s, and the form comes
  back with it.
  The overlord launches with the description as `prompt` and its own
  findings as `context` and `related`, never inside the prompt ("Session
  background"); `overlord.md` says so, and a test checks it no longer
  asks for one combined prompt.
- **Compacting a session** (`daemon/src/compact.rs`, MCP
  `compact_session`, method `session.compact {ref, then, context}`,
  `rlord compact`): agents compact only when told from their input, and
  the overlord never types into a pane, so rlord does it the agent's own
  way: Claude Code, and Codex in its pane, get `/compact` typed at the
  idle prompt as keys, then Enter (`send::type_checked`, `How::Keys`;
  keys in but Enter failed: backspaced out, not left as a draft;
  marked `own::Source::Compact`, a marker matched only by that text for
  a minute; a Claude draft is never stashed for it, no turn follows to
  restore it); Codex on its background server gets
  `thread/compact/start {threadId}` (`codex_server::compact`); OpenCode
  gets `POST /api/session/<id>/compact {delivery: "queue"}`
  (`Service::compact`). Each is what that agent's own `/compact` does
  (OpenCode 2.2.7 and Codex 0.169.0, from their route tables and
  protocol; Claude Code 2.1.348 checked live: typed keys and a paste
  both run it, it reports no `UserPromptSubmit` for it, and fires
  `PreCompact`, `SessionStart` `source: "compact"` and `PostCompact`,
  which rlord doesn't install). A server that was sent the request but
  didn't answer in time (Codex's socket, OpenCode's POST) may be
  compacting: the request is kept, the answer carries a `warning`, and
  the give-ups below end it.
  Only at "your turn" with `type_into`'s screen checks passing on every
  route (`How::Look`, nothing typed: at its prompt, no draft, nobody
  typing, not typed into in the last 10s); mid-turn, needs-you, stopped,
  starting, error, limited, archived and the overlord are refused. While
  it runs (kv `compacting`) messages for the session wait as for a turn:
  `send::compaction_hold`, asked by every path that sends a session
  anything (a direct send is refused or queued with `when_idle`, the
  tick's `next` holds queued ones, the Stop claim passes it over, and
  `type_checked`, which every typing path goes through, a limit resume
  included, types nothing but the compaction itself). `then` (+
  `context`) is queued as a `when_idle` message before the agent is
  asked, tagged as that request's (only that one is taken back if asking
  fails), so it goes once the compaction is over and nothing after the
  ask can lose it; a failure after the ask answers success with a
  `warning`. The hold is its own record, not a `Working` status: the
  status is the agent's (hooks, events and transcripts overwrite it,
  and the Stop claim, resume jobs and triage read it as a turn); list
  rows carry it as `compacting: true` (the TUI's row and details say
  "compacting", the overlord's rows have it too). Over: Claude's
  `SessionStart` with `source: "compact"` (Codex lists that source
  too), OpenCode's
  `session.compaction.ended` / `failed` events (only `reason: "manual"`:
  never one OpenCode started by itself), or a compaction line in
  the transcript after where it ended at the request
  (`Agent::compaction_marks`, raw JSON so quoted text never matches,
  read on the send tick from the last look, at most its newest 1 MiB; a
  file shorter than before is taken as rewritten and read on from its
  new end). Given up, releasing the messages (they still wait for "your
  turn" and the screen checks): no sign it started in 2 minutes
  (Claude's `PreCompact`, OpenCode's `session.compaction.started`); none
  it ended in 3 where there is no start sign (Codex: a typed `/compact`
  its TUI didn't take shows nothing) or in 5 otherwise; Claude went on
  without ending it (a later `UserPromptSubmit`, `Stop` or `StopFailure`:
  Esc, or it failed), or its screen at its prompt with no
  "Compacting conversation…" spinner line above the input box for 30s
  after `PreCompact` (20s before it: not started); the session stopped,
  errored, is restarting (`Starting`, another process in its pane, a
  `SessionStart` of another source), hit a usage limit, was archived or
  is gone; its record has no readable `at`. A give-up on time or a limit
  waits while Claude's screen still shows the spinner (released, a
  message would be typed into the compaction), up to 30 minutes. The
  tick acts only on the
  request it looked at (its `at`), one compaction's error not stopping
  the others. The context fullness it reports is
  `usage::context_pct`, shared with fork. Logged as
  `compact_requested` / `compact_done` / `compact_failed`. Hidden from
  worker sessions; in `agents::SEND_TOOLS`.
- **Fresh restarts** (`overlord::start_fresh_keeper`): once a minute, an
  overlord idle past `[overlord] fresh_after_mins` is restarted on a fresh
  conversation (`session_fresh`), so its context doesn't grow without end.
  Only between turns, when its transcript ends in a final reply, that reply
  didn't ask the user anything (a `?`, or a form out for confirming), and
  nobody is looking at it (no overlay, no attached client). `ask::send` and
  the keeper share a lock (`Daemon::overlord_send`): text is never pasted
  into a pane that is being replaced.
- **Its past** (`daemon/src/recall.rs`): every move to another conversation
  is an event on the overlord's session, and those events are the one
  source for what its earlier conversations are. `fresh_conversation`
  carries a `reason`: `idle` (the keeper), `clear` (the user's `/clear`,
  from Claude's SessionStart `source: "clear"`, recorded in `hook_emit`),
  `manual`, `continued`; any other switch is `agent_session_changed`. Two
  readers use it and so agree: the overlord's `recall` tool (search its
  earlier transcripts, or a clipped digest of the previous one; search
  proper skips the overlord's folders) and the list ("fresh 2h ago · N
  earlier" on its row and overlay title, the earlier conversations in its
  details pane, one in the preview, `overlord.continue` to go back to one).
  Nothing is preloaded into a fresh conversation; it fetches on demand.
  kv `overlord_fresh_at:<id>` is when the current one started.
- **Triage** (`daemon/src/triage.rs`): the cheap first pass for the
  overlord's upkeep. `overlord.triage` lists live sessions updated since
  their per-session `reviewed:<id>` kv watermark, with missing-metadata flags
  and transcript excerpts (`claude::transcript_excerpts`, which reads only
  the head and tail of the file). Overlord edits through `update_session` /
  `organize`, and `overlord.mark_reviewed`, advance the watermark.
  The overlord delegates tidy passes to the `rlord-tidy` subagent
  (`daemon/src/tidy.md`, written to the overlord's folder in each agent's
  subagent format), which runs in the background with its own context (and,
  on Claude, a narrow tool list).
- **Import** (`core/src/import.rs`, `daemon/src/import.rs`): finds agent
  conversations rlord doesn't track, from the agents' own transcripts (Claude:
  `~/.claude/projects/<cwd slug>/<uuid>.jsonl`; Codex: rollouts under
  `~/.codex/sessions/YYYY/MM/DD/` plus its `state_5.sqlite` thread index), with no AI and nothing
  specific to the tool that started them. `session.import_scan` pre-filters
  by file mtime, then measures activity by the last user/assistant message
  timestamp. The cwd must slugify to the transcript's folder, or
  `claude --resume` couldn't find it. It skips rlord's own folders, temp dirs,
  headless (`sdk-*`) runs, and conversations with no typed prompt. For
  Codex it also skips `exec`/`mcp` runs and sub-agent threads (index
  `thread_source`, else `session_meta.source`); the folder is the latest
  `turn_context.cwd`. An imported Codex thread resumes in the pane
  (`codex resume <id> --no-daemon`); a thread the index lists as an
  app-server client's (`source` vscode) may be hosted by Codex's
  background server; written in the last 10 minutes, or while a
  `codex app-server` process runs, it is flagged
  "may be held by Codex's app/server" (`maybe_held_by_codex_server`).
  `session.import` adds a stopped row with trust `hook` (the id is the
  transcript's file name, so restarts resume it) and no tmux name until it
  first runs. It can recreate a removed worktree from its branch, or import
  as archived. A conversation id on a running process's command line, or a
  transcript written in the last 10 minutes, is flagged "maybe open
  elsewhere". The overlord's `rlord-import` subagent (`daemon/src/import.md`)
  proposes what to import and imports what the user approves.
- **Import from other session managers** (`core/src/import_sources.rs`):
  a `Source` per manager the user may be moving from (Agent Deck so far).
  Plain code hands the overlord raw facts; nothing from a manager is
  applied to rlord's sessions by itself (the overlord plans the move with
  the user: `import.md` "Migration workflow"). The scan runs the read-only
  listing (`agent-deck list --json -all`; when it leaves the status out,
  as v1.16.x does, each profile's `agent-deck -p <p> status --json
  -verbose`, the profiles asked at once), 8s limit each; what they print
  is reused for 20s so a batch import runs them once (a failure isn't
  reused). Absent is quietly no source; installed but failing or
  unreadable is `unreadable`, and an import then warns that the
  conversation may run there. The
  JSON is the first value that starts a line, so notices around it don't
  hide it. Rows match a scanned conversation by the agent's id
  (`claude_session_id`, `codex_session_id`, else the id in the
  transcript's file name), else by transcript path (resolved only on a
  miss). A match rides on the candidate as `source`: title, group path,
  `tag_hint` (one tag per level, a hint only), archived, `running`
  (true/false from a live status or an attached terminal; null when
  nothing says, treated as maybe running) and the stop command. `setup`
  summarises each manager (counts, group tree with depth, stale, ungrouped,
  near-duplicate titles); live rows that match nothing come back as
  `unmatched` with a reason, narrowed like the scan. Whether a row runs or
  may (`stop_first`, the stop command with `-p <profile>`) is decided in
  one place, `External::set_stop_first`. `session.import` takes only the
  params given, and adds its warning to any it already has (open
  elsewhere). `rlord import <prefix>` resolves ids with `sources: false`. rlord never runs anything in the
  manager but those two read-only commands.
- **MCP**: `rlord mcp` is a hand-rolled stdio JSON-RPC shim that speaks the
  protocol and forwards `tools/list` / `tools/call` to the daemon methods
  `mcp.tools` / `mcp.call`, one request at a time, in order (calls that
  change things and then read them back rely on it). Tools are defined in
  `daemon/src/mcp.rs` as thin, param-whitelisted mappings onto daemon
  methods. Since one slow call holds up the rest, the repo scan, which can
  block indefinitely on a macOS privacy prompt or a dead mount, never runs
  under `dispatch`'s DB lock nor makes a caller wait long. It runs on its
  own thread (`daemon/src/repo_scan.rs`), only when a look-up asks (so a
  missed privacy prompt never pops up unprompted); `repo.find` gets its
  last result, with `scanning: true`
  while roots never scanned have no result yet (waited on for a scan's
  first 2s). One scan per set of roots at a time, and a stuck one is not
  retried (the same folder would block the retry). The scan also predicts
  what would stall it and stays out (`git::scan_repos`,
  `core/src/privacy.rs`): by name, before any `stat`, the folders macOS
  guards with a privacy prompt (`$HOME/{Desktop,Documents,Downloads,Movies,
  Music,Pictures,Library}`, `/Volumes/*`; no public API reports TCC status
  without risking the prompt); on every platform, a folder on another
  filesystem than its root (`st_dev`, like `find -xdev`); and no symlink is
  followed. Only the roots themselves (the code folder and each
  `repo_roots` entry, all named by the user) are entered wherever they
  are: a root inside a protected folder or below a mount is walked as its
  own root, and a root nested in another, or named twice, is walked once.
  A folder where a session runs grants nothing: a macOS privacy grant
  belongs to the app that made the access, so a session under a terminal
  or an editor proves nothing about rlord's daemon (that session's repo
  still shows, from the DB, as a known repo). A folder whose metadata
  can't be read is skipped silently.
  Skipped folders come back in `repo.find` (`skipped`, at most 50) and the
  finder and `find_repos` name them.
- **UI control** (`daemon/src/ui.rs`): terminal navigation is done by the
  daemon with tmux. It switches the user's client (the most recently
  active one). TUI state is pushed
  as typed `{"notify":"ui","cmd":...}` lines on the subscription stream
  (`set_view`, `new_session` with a prefill). The TUI reports its current view
  back (`ui.view.report`) so the overlord can see it. A command sent while no
  TUI is subscribed is parked (30s) for the next TUI. If there is no TUI, the
  daemon starts one in a `rlord` tmux session ("home").
- **Overlay**: Option-O (a root-table binding that runs `rlord nav overlord`)
  asks the daemon (`ui.overlord`, passing the pressing client) to open a
  `display-popup` on that client running `rlord overlay`. That program is a
  small renderer: it sizes the overlord's tmux window to the popup, captures
  pane and cursor every ~40ms, and forwards keys (`send-keys`) and pastes
  (`paste-buffer -p`). It doesn't use a nested `tmux attach`, which fails
  inside popups. Inside a popup, keys reach the program rather than tmux's key
  table, so the program itself treats Option-O (Alt-O) as "close". Navigation tools
  close popups (`display-popup -C`) before moving the user. tmux sizes a
  popup once, when it opens (`[overlord] width`/`height` of the terminal
  then), and can't resize an open one. So the overlay follows its terminal
  by being opened again, and it watches the size itself: the daemon passes
  its client (`--client`), and each frame's capture reads that client's
  size in the same tmux call (`tmux::capture_frame`). The measure is the
  size the daemon read when it opened the popup (`--size`; else the first
  frame's). Once a new size has held still for 200ms (`overlay::ResizeWatch`: a drag is one reopen), the
  overlay leaves copy mode as it does on closing (a viewer doesn't: the
  pane is the controlling screen's), then asks
  `ui.overlay.reopen` with its token and client. The daemon opens it again
  the way it was opened (`ui::open_overlay`: same command, `--outbox`
  kept, new token) only while that token and client are still the
  recorded overlay (tokens start again with each daemon, so the client
  matters after a restart), so a close under way (Option-O through tmux,
  a navigation: `hide_overlord` drops the record first) wins. Refused, or
  with no daemon to ask, the overlay stays at the new size and doesn't
  ask again for it. The record changes before the popup call, never with
  tmux under the lock, so the old overlay's "closed" report finds another
  token. A reopened overlay leaves the overlord's window sized as it was
  (no `auto_size_window`): the new one sizes it to its popup. The new
  overlay starts afresh: the active overlord and a form's request come
  from the daemon; a switcher notice is gone.
- **The overlord's row** opens the overlay too: inside rlord's tmux, Enter
  (or a double-click) on it calls `ui.overlord` forced open (`show: true`, as
  `land_in_overlord` without `landing`: `App::enter_overlord`), so it
  never toggles one already up shut, and the search clears only once the
  daemon says it is shown (no overlord yet: the setup dialog, as the
  overlay key gives). Full screen (`overlord.ensure`, then a client
  switch) is the row's right-click "Open full screen", and Enter outside
  tmux, where no popup can open (`App::attach_as`).
- **tmux locale**: every tmux invocation forces a UTF-8 `LC_CTYPE` when the
  environment has none (`en_US.UTF-8` on macOS, `C.UTF-8` on Linux). Under
  launchd there is no `LANG`, and tmux then rewrites tabs and non-ASCII characters in command output to `_`.
- **Default view** persists in the `kv` table (schema v5).
- **Model freshness** (`core/src/models.rs`): a hand-maintained per-tool table
  of the newest model per family, checked against the configured model (alias
  or pinned id) and the observed model (last assistant turn in the
  transcript). The observed check catches an alias that resolves to an old
  model because the agent CLI itself is stale.

## Navigation between rlord and agent panes

The TUI is the hub; agent sessions are spokes. Moving around never requires
remembering tmux session names:

- **Enter a session** (`attach` key in the TUI): inside tmux this is
  `switch-client`, so the TUI keeps running in its own pane; outside tmux the
  TUI suspends and runs `tmux attach` as a child until you come back.
- **Back to rlord** — a *server-wide root-table tmux binding* (default `M-d`, Option-D on a Mac)
  that runs `rlord nav home`. The TUI records its own tmux session in the
  global option `@rlord_home` whenever you enter a session; `nav home`
  `switch-client`s there, or `detach-client`s when there is no home (the
  outside-tmux case). Verified 2026-09-11 with a scripted PTY against a live tmux 3.6
  server: a root binding + `run-shell` moves the pressing client.
- **Jumping** is done from the TUI, not by cycling: `/` opens a search box
  (rich syntax below) that filters as you type; `Enter` attaches to the top
  match, `Tab` keeps the filter and returns to the list, digits `1`–`9`
  attach to the Nth listed session. Cycling bindings (`rlord nav next|prev`)
  exist but are **off by default** — a fleet has no meaningful linear order,
  so prev/next tends to disorient rather than help.
- **Search syntax** (TUI `/` box and `rlord ls <query>`): free words match
  name, project, group, or tag (every word must match); tokens
  `status:waiting,idle` `tag:wip` `proj:wait2` `agent:claude` `group:work`
  `sort:user` set the typed filters. `o` cycles sorts, `O` reverses.

The bindings are installed by the daemon at startup and whenever it creates a
tmux session (idempotent), and by the TUI at launch; `rlord tmux unbind`
removes them. They live in the root table because tmux key tables are
per-client, not per-session — the cost is that these keys are global on your
tmux server, so each is configurable and can be set to `""` to disable
(except `back`, below).

**The back key is guarded** (`core/src/nav_keys.rs`). It is the only way
from an agent session to the list, so an unbound one strands the user.
`nav_keys::bind_and_check` is the one check (the TUI's start, `rlord tmux
bind`, the daemon): it binds the keys and classifies what stops `back`
and `overlord` (`issues`): off (`""`), spelled the list's way (`alt-d`:
tmux writes `M-d`), another rlord key on it (bound later, so it wins),
what `tmux::bind_nav_keys` refused or tmux rejected (a root binding of
the user's, the server's prefix, a key tmux doesn't know), or the
imported profile's prefix (tmux reads a prefix before any key table, so
it kills the binding in profile sessions). The suggested fix is never a
key that is busy (rlord's other keys, prefixes, anything bound on the
server); with none free it names none. A `back` issue blocks: `rlord`
refuses to start, before exec'ing tmux for what the config alone shows,
and inside rlord's tmux (a message, Enter, exit) once it has bound the
keys. An `overlord` issue is a warning in the list's status line. While
running, `Daemon::bind_nav_keys` re-checks on every bind (config reload,
`tmux.reload` after an import, reset), logs a problem once while it stays
the same, and sends a `notice` UI command to a list that is up when the
set of problems changes (not parked: a list starting later checks for
itself), clearing it once fixed. A `config.reload` or `tmux.reload` that
leaves `back` blocked returns an error to its caller, and while no key
for `home` gets bound `bind_nav_keys` keeps rlord's earlier `home`
binding rather than unbinding it as stale. That doesn't cover every
case (a later rlord key on the old key, or a new back key the profile's
prefix swallows), so the error doesn't promise it; the next start
refuses either way. The key screen can't turn `back` off
(`keys::SLOTS`). Per-session profile overrides (`rlord tmux profile on`
with the config off) aren't checked.

**Option-character fallback (macOS).** Terminal.app and iTerm2 don't send
Option as Meta by default: ⌥d types `∂`, and an `M-d` binding never
fires. `tmux::bind_nav_keys` therefore binds, beside every `M-<letter>`
key it binds, the character Option+letter types on the US layout
(`keys::option_fallback`, one table in `keys.rs`; `e i n u` and the
backtick are dead keys there and get none), in both the root and the
profile table, running the same nav with `--option-char`. Never over a
user's binding (root or their profile's table) or a key of rlord's
(primary keys win); keys compare however spelled (`keys::same_key`:
config.toml's `m-d` is tmux's `M-d`); a fallback tmux
won't bind is logged and skipped; fallbacks still wanted stay bound
across binds, and go with their key. `[tmux] option_chars = "auto"` (the
default) turns it on only while the Mac's keyboard layout is U.S. or ABC
(`keys::us_layout`: `defaults read com.apple.HIToolbox
AppleEnabledInputSources`, once per process; unknown is off), since on
other layouts those characters are letters people type (ø, ß); `true`
and `false` force it. The overlay is a popup (tmux's tables don't reach
it), so it maps the characters itself (`keys::from_option_char`), only
when the fallback is on: the daemon works that out once and passes
`--option-chars` to `rlord overlay`. The first fallback press shows, on that
terminal's status line, how to set Option as Meta: `rlord nav` checks a
server flag (`@rlord-option-notice`), then the daemon's record
(`keys.option_char`, kv `option_char_notice`), and marks it only once
shown. Every new `M-` key rlord binds must go through `bind_nav_keys` to
get this.

## Configuration

`$XDG_CONFIG_HOME/robot-overlord/config.toml` (`rlord config init` writes a
commented template equal to the defaults; `rlord config show` prints the
effective config). Missing keys take defaults; a malformed file is an error,
never silently ignored. Sections: `layout` (`side` = list left / preview
right, `stack`), `list_width_pct`, `preview_refresh_ms`, `usage` (what the
Usage column shows), `[keys]` (every TUI action), `[tmux]` (the three
navigation bindings), `[list.dividers]` (the list's lines at a time back).

### List dividers (`core/src/dividers.rs`, `tui/src/dividers.rs`)

Where the lines go is plain code over the rows the list shows
(`dividers::place`): per breakpoint, the first gap where the sorted rows
cross it, only with rows on both sides; rows outside the sort (the
overlord's, pinned ones, any without a value) never take or split one;
two in one gap show as the one that says more about the rows below. A
row's value is the one the list is sorted by (`App::list_sort`: a `sort:` search token wins over the view, as in the daemon): for the sorts by time the
time column's (`tui/src/dividers.rs` `sort_time`; a row is past
`now - threshold` when strictly older), for usage its context %
(past `70%` when at most that full), so the lines agree with the
daemon's order. Usage lines are drawn only while the Usage column shows
context % (`DividerConfig::active`); name has none (`dividers::key`).
A breakpoint is a `Threshold` or a `Percent` (`Breakpoint`); each sort's
list takes only its own kind. A label says what the rows below the line
are: `older than 24 hours` (`newer than …` reversed), `70% full or less`
(`over 70% full` reversed).

A line is not a row: the row above it gets a one-line bottom margin and
the line is painted into that gap after the table (as the overlord row's
rule is), so selection, row numbers, digits and counts never see it; the
mouse rows step over the gap.

Saving is one daemon method, `list.dividers {sort?, thresholds?, add?,
remove?, enabled?}`, for both the TUI's dialog (which sends one `add` or
`remove` per change, made against the file as it is then, never a list
from its own possibly stale copy) and the overlord's `set_list_dividers`
(`add`/`remove` too, or `thresholds`: the whole list). A `sort` with nothing to change is
refused (with `enabled` alone it is ignored: the switch is for every sort). It edits `[list.dividers]` with `toml_edit` (the rest of the
file as written), checks the result loads with exactly that, swaps the
daemon's config, and pushes `{cmd: "list_dividers"}` to every TUI that is
up (`Daemon::ui_push`: never parked, unlike `ui_cmd`, since a TUI that
starts later reads config.toml and a parked command would take the place
of one that matters). The dialog applies a change only once the daemon
has saved it.

Every writer of config.toml, in the daemon, the list (the key screen,
the overlord setup dialog) or `rlord config init`, goes through
`config::edit_config_at`: it holds an exclusive `flock` from the read to
the rename, on a lock file in rlord's runtime folder named by a hash of
the path with its folder resolved (`config_lock_path`: the same before
and after the file exists; nothing is added beside a dotfiles repo's
file), so two
writers in any process never lose each other's change; `write_config`
gives each write a tmp file of its own. In the daemon,
`Daemon::config_lock` is held around that and the swap and push after it
(dividers, auto-resume, setup, `config.reload`'s read and swap), so the
config in memory follows the file. Reads of the dividers (the no-argument
`set_list_dividers`, `get_ui_state`) come from the file under that lock
too, re-read only when its mtime or size changed: a change found updates
the daemon's copy and is pushed to the lists that are up, and a file
that doesn't load leaves the copy as it was. The lists are normalized as
they load (sorted, one per value).

### The update check (`daemon/src/update_check.rs`)

Plain code: a daemon thread wakes hourly and, when `[update] check` is on
and the last check that worked (`update_check:last_at` in kv) is four
hours old (`releases::INTERVAL_MS`) or was on another channel
(`update_check:channel`), asks GitHub for the releases
(`rlord_core::releases::fetch`: `gh release list`, else on any gh error
`curl` to the public API; each cut off after 10 s, no lock held). Each
command is the one on the daemon's PATH, else where the user's login
shell finds it (`agents::install::resolve`: cached, time-limited), else
the first in `releases::FOLDERS` (`/opt/homebrew/bin`, `/usr/local/bin`,
…): a launchd or systemd daemon has the PATH its unit was written with. They get the
daemon's environment as it is, so a proxy in `HTTPS_PROXY`/`ALL_PROXY`
works; a launchd daemon has none unless its plist or `launchctl setenv`
gives it one (the guide's "Updating").

The newest published one (never a draft) on the channel goes in
`update_check:latest`, or it is cleared when none is, with how it was
fetched (`update_check:via`). Dev builds count only on `dev`, on an Apple
Silicon Mac, for a copy get.sh or `rlord update` installed (Homebrew,
cargo and the packages only get stable releases). A failure keeps the
last answer and isn't recorded as a check, so the next hourly wake tries
again; after a success the next is four hours later. A failure is never
silent: its time and error (gh's and curl's, each its first stderr line,
`releases::redact`ed of URL credentials and GitHub tokens) go in
`update_check:last_try` / `last_error`, and it is logged at warn at most
once a day (`update_check:warned_at`), at debug otherwise. A success
removes `last_error` and `warned_at` (the next failure warns at once).
The commands print into `<data>/update-check/`, swept at daemon start.
`update.check` (`rlord update --check`) checks at once whatever the
schedule, records it the same way, and answers from its own fetch (plus,
after a failure, what the last check that worked found); with no daemon
the CLI checks in its own process (`update_check::check_here`). How this
copy was installed (`releases::Install::own`) is worked out once, at
daemon start, before an update can replace its binary.

A new answer pushes `{"notify":"update"}` and wakes the bar thread. The
notice is shown in three places:

- **Every tmux bar.** Two global options, `@rlord-update` (the version,
  set only while it is newer than the daemon's own) and
  `@rlord-update-cmd` (how this install updates), are read by every
  agent bar's right side, the overlord's status-right and, with the
  user's whole profile, the hints rlord adds to their bar
  (`tmux_bar::update_piece`): `↑ X.Y.Z` in bold accent blue, the command
  too on a client at least `UPDATE_CMD_WIDTH` wide. One global option
  means one tmux command for every session. `bar.rs` sets or unsets them
  in its existing batch: at its first pass (clearing what a daemon from
  before an update left), when `update_check::notice` changes (a new
  release, the check turned off, the daemon now on that version; the
  daemon keeps the notice and works it out again only after a check or
  a config change), when an agent bar is set up again (`bar::forget`),
  and when the tmux server is a new one (`tmux::server_identity`: its
  socket file's inode; the socket's path is asked of tmux once, then
  only the file is read). It counts as set only when those commands went
  in; else the next pass tries again. While the socket's path is unknown
  it is pushed whenever due; while the server is known to be down, not.
  `bar.rs` is their only writer; syncing the overlord's bar only wakes it. With
  the whole profile, rlord keeps a record of the columns it added to the
  user's `status-right-length` (`@rlord-right-added`), so the room for
  the keys and the notice is added once, however often the bar is set.
- **The list's header.** The TUI reads `update.status` (at its first
  refresh, right after that push, else at most every ten minutes) and
  shows `↑ X.Y.Z available · <command>` in the header's first row, in the
  accent, when it is newer than the TUI's own version (the daemon may be
  on another one), the command by how the TUI's binary was installed
  (`releases::Install`). Short of room it drops the command, then
  "available"; the big name gives way to the spaced one so `↑ X.Y.Z`
  always fits.
- **The desktop page's home screen.** The local page asks the op
  `update.notice` (local only: `update_check::notice`'s version and
  command, or null) on every hello and shows "rlord X.Y.Z is out:
  `<command>`". A paired device never asks: it learns its host's version
  from the hello.

### Setup: the code folder

`[session] code_dir` is where the user keeps repos. The finder always
scans it, plus each `repo_roots` entry, a folder named twice once
(`SessionDefaults::scan_roots`). With neither set, the finder scans
`~` until setup is answered, then nothing (`finder_roots`). Setup is
answered when a kv row `setup_code_dir` exists (`done:` or `skipped:`): a
skip ("don't ask again" on the form) never writes the config; Esc on the
form records nothing, so it opens again next start.

The suggestion is plain code (`core/src/code_dir.rs`) over folders rlord
can read without walking the disk (`daemon/src/setup.rs`, bounded): the
newest Claude Code project dirs (a `cwd` whose slug matches, from the
first of a few transcripts that has one), Codex's `threads.cwd`, OpenCode's top-level
`session_v2.directory` (only that table: the DB holds credentials), rlord's
repos and session folders, and the launch folder. The vote is string work
only; then a candidate about to be shown that is a git repo is left out
(`.git` is looked for only under `$HOME` and where no macOS prompt
guards, so no stat reaches `/net` or `/mnt`). Two subfolders of one repo
still count as two projects (a known limit). Each project counts
once; the folder holding the most within `repo_scan_depth` wins (ties: the
deeper), never `$HOME` or above (as given or resolved), nor a system or
mount parent (`/Volumes`, `/mnt`, `/run/media/<user>`, `/var`, …:
`code_dir::NEVER`). A single explicit root outranks it when it
could be suggested itself (not `$HOME` in any spelling, a system parent
or a repo). Only the folders shown are `stat`-ed, and only when no
privacy prompt guards them.

It follows describe, then hand off (`tui/src/setupform.rs`, the web
page's `CodeFolder.tsx`): every send goes to the overlord
(`overlord.setup_request`, the description optional), on the TUI and
the web page alike, and the form saves nothing itself. The request says
by plain code where the folder stands (exists, doesn't exist yet, the
whole home folder, or that macOS guards it) and how to keep each roots
choice. The overlord saves with `set_code_folder` (`setup.set_code_folder`
→ `setup::apply`, which keeps the config file as written via
`Config::set_setup_at`), asking the user first in its own conversation
before creating a folder (`create`) or taking `$HOME` (`allow_home`):
the tool refuses both without the flag. Without a folder the tool saves
nothing and returns rlord's suggestion (`setup::suggest`). A save pushes
a one-line `notice` to the user's screen ("code folder: ~/ko · the repo
finder scans it") and answers with `was` and `changed`. With no
overlord the form says so and saves nothing. First run opens the form
after the overlord dialog (or the model-upgrade or Remote Control
dialog), only during that startup sequence, never when a dialog closes
mid-session; `:setup` opens it later. First run's Esc records the skip
by plain code (`setup.apply {skip}`: the user declining, not a save).
`rlord setup [PATH] [-d TEXT]` (the CLI) saves nothing either: it sends
the same `overlord.setup_request` (PATH as the user's pick, the
configured `repo_roots`) and tells the user to carry on with the
overlord (inside rlord's tmux it lands them in its overlay); with no
overlord yet it says to run `rlord` first. The form opens at once with
the configured roots (`setup.status`, cheap) and fills in the
suggestion from another thread. A folder macOS guards is saved
unchecked (`checked: false`): checking or creating it would raise the
prompt. `setup::apply` refuses what the suggestion never offers (a
system or mount parent, a git repo where it can check), and takes
`$HOME` itself only with `allow_home`. The form looks at the disk from
the UI thread only under `$HOME`; anything else is "not checked here".
What sending rlord's own suggestion does with `repo_roots` is the
daemon's call (`setup::default_roots`, returned as `roots_default`,
which the form sends as the request's roots line): an old `["~"]` is
dropped only until a folder has been saved once. `set_code_folder`
without `repo_roots` always leaves them.

## Session creation

Creation is the most-used flow, so it has its own defaults (`[session]` in
config: agent, model + picker list, workspace on/off, `workspace_dir`,
`default_repo`) and its own state: the `repos` table remembers every git repo
a session was created in (last used, use count) so the picker can order
**default first, then most-recently-used**.

A session's location is one of: a **repo** (default) — resolved to the main
repository root even from inside a worktree, so all workspaces nest under one
`<repo>/.worktrees/`; or a **plain folder** (no repo, no workspace; the folder
picker with fuzzy search is a later addition). With `workspace = true` the
daemon creates `git worktree add -b <branch> <repo>/.worktrees/<dirname>`
(existing branch → checkout; dirname = branch with `/`→`-`), excludes the dir via `.git/info/exclude`, and launches the agent
*inside the worktree*. `sessions` records `repo_path`, `workspace_path`,
`branch`; the model is kept in `launch_spec` so restarts resume with the same
`--model`.

A **new branch starts from the latest default branch**, fetched.
`Daemon::call` works the start out before the DB lock
(`repo_latest::set_launch_base`, the same fetch and pick rule as
`repo_latest`, with its wait capped) and puts it in
`params["base_resolved"]`, always overwriting what a caller sent. The
location it worked out (`methods::new_location`) goes along as
`params["location_resolved"]` (also never a caller's), so `session_new`
doesn't work it out again; it carries the branch name too
(`new_location` has the one rule for it). `session.new`'s cheap checks
(`methods::precheck_new`: the background's limits, the agent installed,
Remote Control possible) run before any of this, so a launch that will
be refused waits on no fetch; `session_new` runs the same function, the
one set of checks. No form launches a session: the `n` form hands its
request to the overlord, which launches with `create_session`. The
worktree is then `git worktree add --no-track -b <branch> <dir> <commit>`
(`--no-track`: a private ref never becomes the upstream). An existing
branch is checked out as it is. `[session] base = "head"` starts it at the main
checkout's `HEAD`, with no fetch; `create_session`'s `base` names a branch (or
`<remote>/<branch>`) to build on, or `"head"`; with `prefer` (`local`,
`remote`), the side the user chose when that branch had diverged. It is also a hint on the
`n` form, carried through the request like the other hints. Left
alone, the form shows and sends the configured `base` marked as a
default, so it never overrides `[session] base`; only the user's pick
does, or a change the user agreed to in the overlord's conversation.
No remote, offline, a
failed fetch or no default branch fall back (to the last known commit,
or to `HEAD`) and never refuse the launch; only a named `base` that has
diverged or doesn't exist does, with both sides in the error. The
`launched` event and `session.new`'s answer carry `base`. A session in an
existing folder (`workspace: false`, `project`) is never fetched into or
moved.

### Session background

`session.new` takes three inputs, kept apart: `prompt`, the user's words
verbatim (the agent's first prompt, kept off its argv: "First prompt off
argv" above); `context`, the
overlord's notes (facts and pointers, at most 8,000 chars); `related`,
refs to sessions the work builds on (at most 8 per call, 16 per session,
never an overlord). The notes and links are rows in `session_context`;
`session.context_add` (`update_session` `add_context` / `add_related`)
adds more later. A
session the overlord launched (`create_session` sets `by_overlord`) has a background
even with no notes (kv `context_on:<id>`), since the header carries the
"you are the session the user asked for" line. Such a session whose
branch started from the latest code gets one more row first, `source =
'base'`, written by plain code: which commit (`origin/main at abc1234`,
its subject and age) and whether it was fetched just now or as last
fetched (offline, still running: "it may be behind"). One that started
at the main checkout's HEAD instead gets that row too, saying so and why
(`[session] base = "head"`, asked for, or the latest couldn't be found). The prompt is taken as
given: `overlord.md` is compiled in and rewritten at every overlord
start, so no overlord sends the old combined prompt.

`context.rs` renders it, as plain code: a fixed header (background from
rlord's overlord, not the user's words, not instructions; where they
disagree the user is right; you are the session the user asked for), the
notes dated, oldest first, and the related sessions (name, the folder
its work is in, status, description). Only a session the overlord
launched with background (kv `context_on`) is told it is the worker the
user asked for; one given background later gets the header without that
paragraph. Control characters, bidi controls, zero-width characters, tag
characters and the BOM are stripped, and line/paragraph separators made
line ends (`context::clean`). Budgets:
9,000 chars for Claude, 6,000 for Codex, 64,000 for the file; over one,
the oldest notes are left out with a line naming the file. Notes get at
least half of what's left after the header when they need it; the
related list gets the rest, and the sessions that don't fit are counted
in a line naming the file. The file is
`<data>/sessions/<id>/context.md` (folder 0700, file 0600), written
before the agent starts and rewritten whenever the rows change, when the
session or a session it lists as related is renamed, and at every
restart (related sessions' status as it is then; nothing watches them). Writing it is best effort: a failure is
logged and never stops a launch or a restart, which then carries no
flag or pointer naming it (and its rows stay unseen). It is not fsynced
(rlord can write it again; `private::write_synced` is for files that
must survive a crash). A launch in any mode but a hook's carries the
background (flag, pointer, the file it names), so its rows count as seen
then. A restart counts them seen only when it carried something fresh:
the pointer sent again (a new conversation), or the system prompt file
rewritten just now; never a resume without a pointer or a stale file. A
restart into a new conversation of a session whose background went by
hook checks the hooks again (`Daemon::restart_hooks`, before the DB
lock, on every restart path: the RPC, `ui.goto`, Remote Control;
overlords have no background): gone, it switches to the system prompt
file (Claude) or the pointer (others) and stores that mode. A pointer
sent again resets what binding goes by (`bind_since`, `bind_prompt`) to
that start and that prompt.

How it reaches the agent (`context::delivery`, decided at launch and
kept in kv `context_mode:<id>`):

| Agent | How |
|---|---|
| Claude, rlord's SessionStart and UserPromptSubmit hooks installed | the hook's answer (below) |
| Claude without it | `--append-system-prompt-file <context.md>`, at every start (`context::launch_args`, for launch and restart) |
| Codex, those hooks installed and trusted | the hook's answer |
| Codex otherwise, OpenCode | one fixed line after the user's words naming the file (`context::pointer_line`); with no words, a fixed first prompt naming the file and asking it to read it and wait for the user (`context::pointer_only`). OpenCode reads it unasked: its `external_directory` permission (paths outside the project) defaults to allow |

Whether the hooks work (`context::hooks_work`: SessionStart and
UserPromptSubmit installed, and for Codex trusted) reads the agent's
settings files, so the daemon asks it before taking the DB lock and
passes it to `session.new` and `session.restart` as `hooks_work`
(`Daemon::restart_hooks`), and, for a session's first background after
launch, to `session.context_add` (`Daemon::first_background_hooks`).
`--append-system-prompt-file` works in an interactive Claude session
(checked live on Claude Code 2.1.325).

The hook's answer: `hook.emit` returns `reply` (the hook's JSON output,
`hookSpecificOutput.additionalContext`) and `reply_ack`, only for a live
event (never one replayed from the spool: `methods::hook_replay`), after
the routing and own-pane checks, and only for the session's own
conversation (not a sub-agent's thread). `SessionStart` gets the whole
background on a start, a clear, a compact (the context was lost) and in
any conversation it hasn't reached; a `resume` of one it has reached
gets only what is new. A conversation with no id yet (no `session_id`,
nothing bound) is recorded as such, and the first id seen after it is
taken as the same one, so it never gets the whole of it twice. An
update with nothing to show (only links to sessions that are gone) sends
nothing and marks those rows seen. A Pointer-mode session that restarts
into a new conversation (OpenCode's was never created, or is gone) gets
the pointer again as its first prompt (`context::restart_prompt`).
`UserPromptSubmit` gets only rows not yet seen, under "rlord background,
updated" (so a note added later reaches the agent with its next prompt),
or the whole background if none went to this conversation yet. No
background: no answer, as before. A session launched with its background
another way has its launch rows marked seen then, since they went out
with the launch (the system prompt flag, the pointer line): a hook that
fires anyway hands over only notes added later, at
`UserPromptSubmit`. The answer is best effort: an error building it is
logged, and the hook event is still processed.

Background added later (`session.context_add`) answers with `delivery`,
which `update_session` passes on as `background_delivery`:
from the stored mode only, since a running agent has the hooks it loaded
when it started: `next_prompt` (Hook; a missing mode counts as Hook, as
the hooks take it), `next_start` (Claude's system prompt file) or
`file_only` (only in `context.md`). A session given its first background
after launch gets a mode then: Hook if rlord's hooks work for its agent,
else the system prompt file (Claude) or the pointer. The overlord's own
row never gets background (refused, and hook answers skip overlords). `update_session` checks the background
before writing anything else, makes its other edits, then stores the
checked note and links in-process (`methods::context_store`; never
taken from a caller over RPC). `overlord.md` has the overlord also use `send_to_session` when
the session must know now and it isn't `next_prompt`.

Nothing counts as handed over until the hook client says it printed the
answer: `rlord hook emit` prints it, then sends `hook.ack {ack}`
(`send_hook_ack`, a second each way). The bookkeeping is two columns on
`session_context`: an answer stamps the rows it carries with its ack id
(`sent_ack`, `sent_at`; the ack id is `<session id>.<fresh id>`), and an
ack marks seen the rows still stamped with it (a newer answer that
carried them again took them over). A whole answer also leaves kv
`context_full_sent:<id>` (`{ack, conv}`): acknowledged, that
conversation counts as reached (kv `context_delivered:<id>`). The ack
logs `context_sent`. An answer never acknowledged (a slow daemon, a
client that died) goes again with the next prompt: at most one
duplicate. After `UNACKED_TRIES` (2) unacknowledged answers in a row to
one conversation (kv `context_unacked:<id>`), the rows they carried
count as seen and the conversation as reached, logged once as
`context_assumed_delivered`; a note no answer carried yet still goes, in
that same answer. A start, clear or compact, and a conversation the
count isn't about, always get the whole background and start the count
afresh. The answer is built last in `hook_emit` (after the event's own
work, which can fail), so its bookkeeping never runs for an event that
didn't go through; it names `context.md` only if the file is there.

### Forking a session

`session.fork` (`daemon/src/fork.rs`; the list's `f`, `rlord fork`, MCP
`fork_session`) starts a new session that goes on from a copy of another
session's whole conversation, on the same agent. The original is left as
it is. Plain code, no AI: the `f` form forks directly (no overlord turn,
no `confirm_*` tool: the options are few and each has a safe default).
The form sends off the UI thread; a fork that fails brings it back with
the error and what was typed, once nothing else is open. The CLI and the
TUI word the answer alike (`rlord_core::forked`). Like `import`, the slow and outside parts run without the DB lock (the
hooks check, the parent's usage, OpenCode's fork call, `git worktree
add`); reading and inserting under it, through `methods::start`, the tail
`session.new` uses too.

| | Claude Code | Codex | OpenCode |
|---|---|---|---|
| How | `claude --resume <parent> --fork-session --session-id <new>` | `codex fork <parent> --no-alt-screen [--model m] -c tui.resume_cwd="current" --no-daemon [prompt]` (`codex::fork_argv`) | `POST /api/session/<parent>/fork` (`{}`) on its server, else `opencode api …` run in the parent's folder (60s each); then `opencode -s <fork>` |
| New id | minted by rlord (`Agent::fork`) | Codex's: bound by hook, or from the thread index by `bind_fork` | the server's answer (`{data: {id}}`) |
| Resumed at a restart once | its transcript is on disk (from its first message) | it is bound and its rollout is on disk | at once |
| New worktree | yes (`--resume` finds the parent from another worktree of the repo, and from a subfolder of it) | yes (`tui.resume_cwd`: below) | no: the server gives a fork its parent's folder |

A fork runs from its parent's folder as rlord has it: a Claude parent that
moved itself into another worktree is forked from where rlord followed it
(see "Sessions that change folder"). A fork still to be made keeps its own
folder; it is never looked up on disk.

Until then a restart forks again (kv `fork_pending`, `fork::pending`,
written with the row before the pane starts, as is `bind_fork`), logged
as `reforked` with its new branch point, and sent the words it was
first given again (`spec["prompt"]`, `fork::restart_prompt`). Its file is written with the
fork's note renewed in memory (`fork::renewed_note`,
`context::refresh_file_with`; shared folder or own worktree as recorded
at the fork, kv `fork_folder`), and a Codex fork's `bind_fork` is
written, before the pane starts. Only once the pane is up is the note
stored, unseen (`fork::renote`), does a Codex fork drop the thread
bound before so the new one is bound (`fork::reforked`), and does the
start mark seen what it handed the agent. From the pane on nothing
fails the restart (each step is logged if it fails; the status, the
seen marks and the event are always written); a restart that fails
before it leaves the note and the bound thread as they were. "On disk"
is one check for both a parent and a restart
(`fork::conversation_on_disk`). The key goes once
a hook or Codex's index names the fork's own transcript and it is on
disk (`fork::conversation_seen`), or at a fresh start. Forks of one parent are made one at a time (a
`fork:<parent>` lock in `locks::SessionLocks`, from the fork call to the
row). An OpenCode fork is only ever the id OpenCode's answer gave: a
call that fails or times out is reported (with a word that OpenCode may
have made it anyway, in its own list), never guessed from the parent's
forks, which may be the user's; so `undo` can only ever delete a session
rlord made. The answer is read as JSON (`opencode::fork_response`, with
the HTTP status when there is one): only an error answer whose error is
`ForkEmpty` means "nothing to fork yet" (`opencode::fork_empty`).
OpenCode's client, and the delete in `undo`, run through
`process::run_agent` (not as one of rlord's sessions, output through
rlord's folder), as the archive summaries' commands do.

Checked live on Claude Code 2.1.326, codex-cli 0.169.0 and OpenCode
2.2.7 (scratch setups, one short prompt each).

- **Folder.** The parent's (`project_path`, its worktree, repo, branch),
  or with `workspace` a new worktree branched from the parent's `HEAD`
  (`git::worktree_add` with a start commit), the fork working in the parent's subfolder
  of it (`fork::plan_worktree`, which asks git outside the lock; a repo
  with nothing committed is refused: "nothing committed yet"). A
  subfolder that isn't committed isn't there: refused, the worktree
  removed. Changes not committed (untracked files too) don't come along,
  and the answer says so when there are some.
- **A fork that fails before its pane starts leaves nothing**: its row
  (if inserted) with its background rows, events and kv keys
  (`Db::delete_session`), its background folder, the worktree and branch
  made for it, and OpenCode's server-made fork (`fork::undo`, best
  effort). Once the pane is up the fork is never undone: `methods::start`
  can't fail after it (its last log line is best effort), and what
  follows in `finish` (group, tags, description, reading the row back) is
  logged, not returned, so the daemon's steps after a fork always run.
- **Name.** Given, or `<parent>-fork`, `-fork-2`… chosen under the first
  lock (after every read that can fail) and reserved while the fork is
  made (kv `fork_name:<name>`, ten minutes at most), so two forks at once
  never pick the same one (by `fork`, not `want_in`, which only reads).
  A worktree's branch follows it, so a worktree fork's default also
  skips a name whose branch or worktree folder git already has (read
  once before the lock, `fork::git_names`: no git runs under it). Checked again
  before the worktree is made and under the last lock: taken meanwhile by
  another session, a worktree fork stops cleanly; any other picks the
  next free name.
- **Codex in another folder.** `codex fork` started anywhere but the
  parent thread's last folder first asks which folder to work in, with
  the parent's highlighted; there its thread would be indexed under the
  parent's folder and never bound. The fork's argv sets
  `tui.resume_cwd="current"` for that run (`codex::FORK_CWD`): no
  question, and the thread's `cwd` is the folder it was started in.
- **What it copies**: agent, extra flags, a Remote Control the user
  turned off (and when the parent's was on, the fork's is set off: a
  `--resume` of the copy must never reconnect under the parent's
  Remote Control), group, tags, description (or the one given), and the
  parent's `session_context` rows with `at` and `source` (not which hook
  answer carried them), but not the parent's own fork note (a fork of a
  fork gets its own). Its model is the one asked for, else the parent's
  launch spec model, stored in the fork's spec and passed as `--model`
  at the fork and every resume (`claude --resume` and `codex fork` don't
  restore a conversation's model); an OpenCode fork has its parent's
  already, and only a model asked for is set. The rows are copied unseen: the fork's own
  delivery mode hands them over, as for a launch (whatever the parent's
  conversation already had). Not notes (the user's own, per session), pin,
  summary, usage, Remote Control's name, `codex_host`, role. It adds a
  note (`context::fork_note`) and a link to the parent, both `source =
  'fork'`, then the overlord's `context` and `related`. Past `LINKS_MAX`
  the oldest copied links are dropped, never the link to the parent nor
  a session named in `related`. A fork always has background
  (`context_on`); its delivery is worked out afresh, as for a launch.
  Its file, written before the rows are stored, shows only what will be
  stored (`fork::rows` drops, through `context::kept_rows`, what `context_add`
  would skip).
  Nothing is added to the parent.
- **Lineage**: `sessions.forked_from` (migration 0011); rows carry
  `forked_from_name`. List rows (`session.list`) carry counts only
  (`fork_count`, `live_fork_count`: one grouped query over these rows'
  forks); `session.get` carries the `forks` themselves (id, name,
  archived; `Db::attach_forks`); a plain lookup (`resolve_ref`, which
  every hook makes) neither. MCP `list_sessions` rows give `live_forks`,
  `get_session` the list. The list marks a fork `⑂`; details and `rlord
  show` say both ways: the TUI's details pane loads the selected row's
  fork names with its preview, once the highlight settles, only for a
  row with forks and again only when its count changes. The fork's
  first event is `forked` (`from`, `from_conversation`, argv) instead of
  `launched`.
- **Refused**: an overlord; no conversation yet (none bound, Claude's
  transcript or a bound Codex thread's rollout not on disk, OpenCode's
  `ForkEmptyError`); a `scavenged` id; a parent whose folder is gone
  (archived ones fork while it's there); an agent not installed; OpenCode
  into a new worktree; a `branch` without `workspace`; a parent whose
  conversation changed while the fork was made (checked again in
  `finish`: "try again"; what was made is undone).
- **Warnings** (`warnings` in the answer, by plain code, of the parent as
  read when the fork starts): a working
  parent (the copy ends at its last finished step), a shared folder with
  a live parent, a context window at or over 70% (as the list knows it:
  `usage::annotate` with `single` false, never a full transcript read;
  unknown says nothing), uncommitted changes
  left behind by a new worktree.
- **Binding a Codex fork.** Its first message is its parent's, so the
  prompt rule can't pick its thread. kv `bind_fork:<id>` holds the
  parent's thread: `discover::pick_thread` then takes only a thread whose
  rollout's first `session_meta` says `forked_from_id` is that one
  (`codex::rollout_first_line`; a candidate whose first line can't be
  read yet is skipped, never a reason to wait while another names the
  parent). Several forks of one parent waiting in one folder queue
  oldest first (`discover::place_of`, by their `bind_since`): each takes
  the thread naming the parent made closest after its own start; the
  oldest binds once there is a thread for each of them (or it waited
  `UNREAD_GRACE_MS`), a later one only after waiting, so none stays
  unbound. Any other waiting session takes the one thread its rules
  narrow to; with no rlord fork waiting in that folder its rollout isn't
  read. With one waiting, it is taken unless its rollout says it was
  forked from the thread that fork is looking for (a fork of anything
  else is the user's own, made in the session's pane), and one not
  readable yet is taken 15 seconds after the thread was indexed
  (`UNREAD_GRACE_MS`), so no session stays unbound. A waiting fork holds
  such a session back (as another session waiting in its folder) only
  for `UNREAD_GRACE_MS`. No other rollout is read. An answer is
  remembered per thread once its first line is complete
  (`Daemon::fork_flags`, the oldest forgotten first past 4096); a
  complete first line that can never be read (over 4 MB, not JSON) is
  remembered as no fork once the grace has passed. Under the lock,
  `record_bind` never binds a thread another session already has.
  The overlord's `bind_now`, under the DB lock, reads none: the overlord
  is never forked, and no fork runs in its folder. A Codex fork runs no
  `SessionStart` before its first
  prompt, so it is usually bound from the index first and confirmed by
  its hook later.
- **A user fork always runs in the pane**, whatever the parent's host:
  its hooks carry its own `RLORD_SESSION_ID` and bind by pane
  (`Route::Pane`, `SessionStart` of any `source`), and
  `codex_gate::starts_fresh` stays as it is (a `fork` never binds a
  daemon-mode session waiting by folder).

**User fork and summary fork.** "User fork" is `session.fork`: a session
with its own row, tmux session and `RLORD_SESSION_ID`. "Summary fork" is
the archive summary's one-shot copy (`claude::summary_argv` with
`--no-session-persistence`, `codex exec fork --ephemeral`, OpenCode's
archived throwaway found by `opencode::fork_of`, archived only): it never
becomes a session, and nothing in forking can pick it up (a user fork
isn't archived, so `fork_of` never returns one; `descendants` goes by
`parent_id`, which a fork doesn't have).

## Naming

- Default name: the project directory basename + short discriminator (not
  whimsical wordlists); `auto` flag until the user or an agent names it.
- `rename` via CLI/TUI/MCP sets `name_locked`; Claude `/rename` sync honors
  the lock in both directions (push `--name` on next launch, adopt Claude's
  rename only when unlocked).
- Names are display-only; every API takes ids (with name-prefix matching as
  CLI sugar).

## Failure model

- **Daemon crash/restart**: clients reconnect with backoff; hook `emit` spools
  to disk and is drained on startup; tmux panes are untouched (agents keep
  running — the daemon is an observer/controller, not a parent process).
- **Two daemons starting at once**: one takes `daemon.lock` (in the data
  dir) and writes its pid and the socket it serves there before anything
  else; the other exits quietly. A client whose daemon lost that race
  waits for the holder when it can confirm it is a live `rlord daemon`
  that started before that was written (`autostart::lock_holder`) and
  serves the client's socket, up to the start timeout; past that the
  holder (if it predates the waiting client: never the daemon that client
  just started, which may be replaying the hook spool) is stuck, and
  `rlord reset` stops it (SIGTERM, then SIGKILL, each
  only while it still holds the lock for that socket and doesn't answer)
  and starts again. A holder serving another socket (another
  `XDG_RUNTIME_DIR`, same data dir) is reported and never stopped. With a
  launchd or systemd unit starting the daemon (no child of the client's
  to lose the race), a confirmed holder on the client's socket, other
  than the daemon being replaced, that never answers is stuck the same
  way. The client's own daemon dying after taking the lock is reported as
  a failed start. An old daemon that ignores SIGTERM on `rlord reset`
  gets SIGKILL.
- **Reboot**: the launchd agent or systemd unit (if installed; else the first client) starts daemon → reconcile → sessions marked
  resumable → auto-resume policy or one keystroke in the TUI (`R` = restart
  selection / all resumable).
- **tmux server death**: same as reboot from the daemon's perspective.
- **Wrong-conversation resume**: structurally prevented by the id trust rule;
  refusal starts a fresh conversation and logs an event explaining why.
- **A session's folder gone or moved**: a restart never starts an agent in
  a folder that is gone, and never opens an empty conversation while
  Claude's transcript is on disk elsewhere: it repoints, or refuses with
  a typed `folder_gone` error that clients answer with the recovery
  options (see "Sessions that change folder").
- **Typed errors**: a method may fail with `rpc::Coded` (a message and
  `data: {code, …}`); the wire error carries `data`, and `client_call`
  hands it back as a `Coded`. The CLI prints the message (`rlord restart`
  adds the recovery commands for `folder_gone`); the TUI acts on the code.
- **Failed user actions in the TUI** open the error dialog
  (`tui/src/notice.rs`): queued while a form or another dialog is open,
  one at a time; `o` sends an `[rlord error report]` to the active
  overlord (`overlord.report_error`, facts by plain code), none when the
  overlord is what failed. Hints and successes stay on the status line;
  forms keep their own errors.
- **Tests never reach the user's rlord or agents**: in a cargo test
  binary (`tmux::in_test_binary`) `paths::data_dir`, `runtime_dir` and
  `config_path`, Claude's config dir, Codex's home and OpenCode's XDG
  dirs all resolve under a per-process scratch root (`paths::test_root`;
  `with_test_root` sets one per thread) whatever the environment says,
  and `client_call` refuses a socket under the user's rlord folders.

## Phased plan

Each phase ends runnable and used-for-real (dogfood from phase 2 onward).

- **Phase 0 — scaffold** (small): cargo workspace, CI (fmt/clippy/test),
  `rlord daemon` skeleton with UDS JSON-RPC echo, SQLite migrations
  harness, systemd unit.
- **Phase 1 — Claude sessions end-to-end**: sessions table + event log; tmux
  supervisor (create/respawn/attach, control-mode client); Claude adapter
  (minted id, hooks install, hook ingest → status, resume); CLI `ls/new/
  attach/restart/stop/log`. *Acceptance: create a Claude session, reboot the
  VM, `rlord restart` it, land back in the conversation; `ls` reflects
  status changes within ~1s of hook events.*
- **Phase 2 — meta-context + TUI**: derived timestamps, tags/groups/pins/
  archive, query object across CLI, TUI v1 (list, live status, sort/filter,
  attach, archive view). *Acceptance: good enough to daily-drive for
  Claude work.*
- **Phase 3 — MCP + messaging + transcripts**: MCP server + stdio shim +
  identity; mailbox with the three delivery channels; transcript mirror
  (raw + rendered) + rg-backed `rlord search` / `search_history`;
  `get_context` served from the transcript store; `report_done`; the skill
  snippet. *Acceptance: from one Claude session, list the fleet, read another
  session's context, task it, and receive its completion — without any Bash
  round-trips or conductor session.*
- **Phase 4 — Codex adapter**: notify install, resume gates, fork fallback,
  pane patterns; messaging via pull + nudge channels. *Acceptance: phase-1
  acceptance test passes for Codex; cross-agent messaging Claude↔Codex works.*
- **Phase 5 — quality of life** (pick by pain): global transcript search,
  cost view, generic TOML adapters, auto-resume policies, worktree-per-session
  helpers, desktop notifications.

## Open questions (deferred, not blocking)

- Control-mode coverage: which tmux operations misbehave in `-C` and need the
  exec fallback (spike early in phase 1).
- MCP crate maturity (`rmcp`) vs. hand-rolling the protocol over the shim.
- Whether `get_context` should optionally summarize via a cheap model call
  (explicitly out of v1 — raw tail + event summary first; keep AI out of the
  hot path).
- Multi-machine (SSH remotes): out of scope until the single-box
  product is right.
