**Status:** in progress

# Workspace history: where a session has worked

Being implemented on `feat/workspace-history` (see Progress at the end).

## Decisions (the user, on the open questions)

1. `note_workspace` is **pre-approved** for workers (no prompt). CLAUDE.md's
   "pre-approved: look-ups only" now names it as the one exception, with
   the reason.
2. Automatic recovery on restart is **always on**, with no setting. The
   dialog shows only when no safe option exists.
3. Recovery prefers the **last worked-in place** (same repo) over
   recreating the original path.
4. OpenCode: **accept the limit** (home folder and branch changes only).
   No spike.

Defaults the user didn't object to: folders outside git are not recorded
automatically; caps of 12 places a session and 4 once archived; an
automatic restart never uses `recreate_new` or the main checkout (those
stay in the dialog). Stressed: efficiency and cleanup (no per-file data,
bounded rows, nothing heavy on the hook path, history cleaned up with
sessions).

## Step 0 findings (live, scratch only)

- (a) Claude, 2.1.353, `-p` with hooks from `--settings` in a scratch
  repo: a Bash `cd .worktrees/in` (a worktree **inside** the project
  folder) moves the hook `cwd` there, from the `PostToolUse` of the `cd`
  itself on, and it stays (the next `pwd` and the `Stop` carry it).
  **Verified.** A `cd` to a sibling worktree **outside** the project
  folder was not run (Claude's permission check stops a `cd` outside its
  working folders in `-p`); unverified whether it persists once allowed.
  Claude is known to reset its shell to the project folder after such a
  `cd`, so a sibling worktree is the tool's job (`note_workspace`).
- (b) Codex: **not checked.** It needs rlord's hooks trusted in the
  user's Codex config (`/hooks`) or a scratch `CODEX_HOME` holding a copy
  of the user's credentials; both are outside the live-check rules.
  Designed for both outcomes: `rlord hook emit` keeps a string
  `tool_input.workdir` as `workdir` (bounded), and for Codex `places`
  uses it when present, else the thread's `cwd`. If Codex never sends it,
  nothing changes.

## Problem

After a computer restart some sessions don't come back cleanly: the row
points at one folder and one branch, and the agent had since worked
somewhere else (another worktree, another branch), or that folder is gone.
The user doesn't want a session's identity tied to one branch or
workspace. Asked for: sessions register workspace and branch changes with
rlord; rlord knows where a session last ran and where it ran before; the
history is cleaned up with the session and never grows into "every file
ever accessed".

## What exists today (checked in code at 1.32.0)

- `session_folders` (migration 0015): the session's **conversation home**
  over time. One open row (`left_at` NULL), closed rows before it.
  Written by `Db::insert_session`, `Db::set_place` (a repoint),
  `Db::note_folder_head` (branch and commit of the open row, from
  `recheck::folders`, `recheck::note_head` at a stop). Read by
  `Db::folders_of` (at most `FOLDERS_SHOWN` = 20) for `session.get`'s
  `folders`, `recover::target`, `ask.rs`'s error report. Rows are
  intervals and never coalesced; nothing trims them.
- `moves.rs` follows only Claude, and only its *transcript's* folder
  (`from_hook`: `transcript_path` under another slug; `restart_place` on
  disk). A `cd` is deliberately not a move. Codex and OpenCode are never
  followed. `place_of` runs three git commands.
- `recover.rs`: `target` (the gone folder), `recovery` (options
  `conversation`, `recreate`, `checkout`, `recreate_new`, `main`, `path`,
  `archive`; the first is the default), `plan` / `commit` / `undo`.
  `can_move`: Claude (transcript copied, `claude::relocate`) and Codex
  (resumed by id, `tui.resume_cwd="current"`, `moves::codex_elsewhere`);
  OpenCode can't leave its path. Only the *target's own* branch is tried.
  A restart never recovers: it refuses with `folder_gone`
  (`moves::gone_error`) and the TUI opens the dialog.
- Signals rlord already gets:
  - Claude: every hook payload has `cwd` (kept by `HOOK_FIELDS` in
    `daemon/src/lib.rs`), including `PostToolUse` on every tool call.
  - Codex: hooks carry `cwd` too (`codex_gate::admits`,
    `codex_daemon.rs`), `PostToolUse` on every tool call. It is the
    *thread's* cwd; a shell call's own `workdir` is only in the tool
    input, which `HOOK_FIELDS` drops. The rollout has `turn_context.cwd`
    (`import.rs`), not tailed live for this.
  - OpenCode: `directory` is fixed on its session row
    (`opencode::directory`); the event follower (`opencode_service::
    map_event`, `Signal`) carries no folder. No live signal of a change.
- Instructions a worker session gets from rlord, three places:
  1. the MCP `initialize` `instructions` string for `rlord_session`
     (`crates/rlord/src/main.rs`, the `scoped` branch): Claude and
     in-pane Codex;
  2. `session_tools::lookup_section` (the "rlord tools" section of a
     session's background, `context.rs`): only sessions that have
     background, any agent; names the `rlord context` CLI for daemon-mode
     Codex and OpenCode;
  3. each tool's description (`session_tools::tools`, `mcp::tools`).
  A session with no background and no MCP server (OpenCode, daemon-mode
  Codex) gets no rlord text at all.
- Cleanup: sessions that ran are never deleted, only archived
  (`methods::session_archive`). `Db::delete_session` is only for a fork
  whose pane never started (`fork::undo`); `session_folders` goes by
  `ON DELETE CASCADE` (`foreign_keys` is on). There is no purge.
  `repo_latest::sweep` works from its own records and never touches
  session rows.

## Design

### 1. Automatic tracking (plain code, primary)

**What a place is.** The top folder of a git checkout plus the branch
checked out there: `(path, branch)`. Never a file, never a subfolder (a
`cd src/` inside the same checkout is the same place). A folder outside
any git repo is not recorded automatically (noise: `/tmp`, `~`); only the
explicit tool can note one. rlord's own `.rlord-latest` trees are never
recorded. A branch switch in the same folder is a new place.

**A new table, not a `kind` on `session_folders`.** `session_folders` is
an interval ledger: exactly one open row, `left_at` / `left_why` / `by`,
a new row on every return to a folder, and `set_place`,
`note_folder_head`, `folders_of` and `recover::target` all rely on "the
open row is the home". Worked-in places are a set keyed by
`(session, path, branch)` that is upserted and trimmed. Mixing them would
put `AND kind = 'home'` in every existing query and rule out the unique
key the upsert needs. `session_folders` stays the conversation-home
ledger; the home is *also* upserted into the new table, so one query
answers "where has it worked, newest first".

Migration `crates/core/migrations/0016_session_places.sql`:

```sql
-- Where a session has worked (`rlord_daemon::places`): git checkouts and
-- the branch there, never files. One row per (session, folder, branch);
-- a revisit updates it. At most PLACES_KEPT per session.
CREATE TABLE session_places (
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  path       TEXT NOT NULL,             -- checkout's top folder, resolved
  branch     TEXT NOT NULL DEFAULT '',  -- '' : detached or not a repo
  repo_path  TEXT,                      -- main repo root
  head       TEXT,                      -- last commit seen there
  first_seen INTEGER NOT NULL,          -- ms epoch
  last_seen  INTEGER NOT NULL,          -- ms epoch: last entered or stopped in
  seen_count INTEGER NOT NULL DEFAULT 1,-- times entered
  source     TEXT NOT NULL,             -- hook | stop | session | restart
  why        TEXT,                      -- the tool's `why`, at most 200 chars
  PRIMARY KEY (session_id, path, branch)
) WITHOUT ROWID;

CREATE INDEX session_places_recent ON session_places (session_id, last_seen DESC);
```

The primary key serves the upsert; the index serves "newest first for one
session" and the per-session trim.

`crates/core/src/db.rs`:

- `pub const PLACES_KEPT: usize = 12;`
- `Db::note_place(id, &PlaceSeen { path, branch, repo_path, head, source,
  why }, ts, entered: bool)`: one transaction. `INSERT … ON CONFLICT
  (session_id, path, branch) DO UPDATE SET last_seen = ?, head =
  coalesce(?, head), repo_path = coalesce(?, repo_path), seen_count =
  seen_count + ?entered, why = coalesce(?, why)`; then the trim: `DELETE
  FROM session_places WHERE session_id = ?1 AND (path, branch) IN (SELECT
  path, branch FROM session_places WHERE session_id = ?1 ORDER BY
  last_seen DESC LIMIT -1 OFFSET ?PLACES_KEPT)`.
- `Db::places_of(id) -> Vec<PlaceRow>`: newest first, at most
  `PLACES_KEPT`.
- `Db::latest_places() -> HashMap<session_id, (PlaceRow, count)>`: one
  grouped query for the list (`SELECT session_id, path, branch,
  MAX(last_seen), COUNT(*) … GROUP BY session_id`).
- `Db::trim_places(id, keep)`: for archive.
- In the same change, bound `session_folders` too: `Db::set_place`
  deletes a session's closed rows past the newest `FOLDERS_SHOWN`.

**New module `crates/daemon/src/places.rs`.** One background thread and
one small in-memory map; the hook path does no git and no DB work for
this.

- `Places { last: Mutex<HashMap<session_id, Last>>, tx: SyncSender<Seen> }`
  on `Daemon`. `Last { cwd: String, at: Instant }`.
- **Hook path** (`methods::hook_emit_in`, after it has established the
  hook is the session's own conversation, live, from its pane, not an
  overlord; hooks with `agent_id` are skipped, a sub-agent's temporary
  worktree is not the session's place): `places.saw(id, cwd)`. Cost: one
  mutex, one map look-up, one string compare. Equal: return. Different:
  `try_send` on a bounded channel (256) and store the new `cwd`; a full
  channel drops the item and leaves the map as it was, so the next hook
  tries again. All hook events count, since the compare is free.
- **Turn end** (Claude and Codex `Stop` / `StopFailure` / `SessionEnd`;
  OpenCode `Signal::Ended` in `daemon/src/opencode.rs`; `session.stop`,
  `session.archive`, a dead pane: next to the existing
  `recheck::note_head`): `places.check(id)`, which queues a look at the
  session's current place. This is how a branch switch with no `cd` is
  seen, for all three agents.
- **Worker thread** (`places::run`): takes items, latest wins per
  session, at most one resolution per session every 5 s.
  - Folder cache `HashMap<cwd, Checkout { top, repo, head_log, stamp }>`,
    at most 256 entries, oldest dropped. A cwd seen before costs no git
    for `top` and `repo`.
  - Branch and commit are re-read only when the checkout's `logs/HEAD`
    mtime changed (the same test as `recheck::git_stamp`; reuse it).
  - Every git call goes through the bounded reader recheck uses
    (`GIT_LOOK`, 2 s) and never runs under the DB lock.
  - Then `Db::note_place`. `entered` is false when the newest row is
    already this `(path, branch)` (a daemon restart, a turn-end touch),
    so `seen_count` counts entries, not hooks.
- **Dedup and coalescing.** Consecutive identical places write nothing
  (the map). A revisit (A, B, A) updates A's row. Twelve distinct places
  per session at most; the oldest by `last_seen` goes.
- The map entry is removed at stop and archive. After a daemon restart
  the map is empty: the first hook of each live session costs one
  resolution, off the hook path.

**Per agent.**

| | Seen automatically | Not seen |
|---|---|---|
| Claude Code | hook `cwd` (its shell's folder persists across Bash calls); transcript moves as today (`moves.rs`); branch at turn end | a `git -C` or `cd x && …` that never changes the shell's folder |
| Codex | the thread's `cwd` in hooks; branch at turn end | a shell call's own `workdir` (see step 0) |
| OpenCode | its fixed `directory`; branch at turn end | any other folder: OpenCode gives rlord no folder signal |

`moves::apply_as` (a repoint) also calls `note_place` for the new home,
`source = 'restart'` or `'hook'`.

### 2. The explicit tool (fallback)

`note_workspace(path, branch?, why?)`, one of the session's **own** tools
(`session_tools::tools`, answered in `session_tools::run`, bound to the
caller by its token: it can only write its own history). Also reachable
as `rlord context note_workspace` for daemon-mode Codex and OpenCode.

- Description: "Tell rlord the folder you are working in now, when you
  start working in another git worktree or switch branch. rlord uses it
  to bring this session back in the right place after a restart. Not for
  files or subfolders."
- Validation, in plain code, before anything is stored:
  - `path`: at most 1,024 bytes, no control characters, absolute after
    `~` expansion, canonicalized, must be a directory. Reduced to its
    checkout's top folder when it is in a repo; kept as given when it
    isn't.
  - `branch`: at most 200 chars, no control characters. Git decides:
    the folder's checked-out branch is what is stored. A given branch
    that differs is stored (as a second row, same path) only if
    `git::branch_exists` in that repo; otherwise the call says so.
  - `why`: one line, clipped to 200 chars.
  - An overlord is refused. The existing `Limiter` bounds calls; the
    upsert and the cap of 12 bound rows.
- Answer: the place as recorded (`path`, `branch`, `repo`), or the
  refusal in a sentence.
- **Classification (CLAUDE.md).** It is not in `mcp::tools()`, so the
  overlord never gets it (the overlord has `move_session`) and
  `READ_ONLY_TOOLS` is untouched. For workers it is **pre-approved**
  (`WORKER_PREAPPROVED`), which today means look-ups only. Reasons: a
  permission prompt on every worktree change means it never gets called;
  the write is the caller's own bounded metadata, shows the user
  nothing, and touches no other session. The guard that makes this safe
  is in recovery, not here: a place noted by the tool is used by an
  *automatic* restart only when it is a checkout of the session's own
  repo (same `repo_path` as its home); anything else is listed in the
  history and offered in the dialog, never picked unasked. This widens
  a CLAUDE.md rule, so it is an open question below. No
  `WORKER_WORDING` entry (it is written in the worker's voice already).
- **The instruction, and where it lives.** One sentence, agent-neutral:
  "When you start working in another git worktree or switch branch, call
  `note_workspace` once with that folder."
  - Claude and in-pane Codex: appended to the scoped MCP `instructions`
    string in `crates/rlord/src/main.rs`.
  - Any agent with background (hook answer, system-prompt file or
    pointer line): appended to `session_tools::lookup_section`, which
    already names the CLI form.
  - OpenCode and daemon-mode Codex without background: nothing reaches
    them. Automatic tracking and the same-path recovery cover them.

### 3. Recovery over the history

`recover::recovery` gets the session's places (`Db::places_of`, read by
`Daemon::plan_recovery` and `recover::options` next to the open folder
row) and two additions:

- `How::Worked` (`"worked"`, with `to`): the most recent recorded place,
  other than the gone target, whose folder is a directory, in the
  session's own repo. Only for `can_move` agents.
- `recreate` over the history: instead of only the target's own branch,
  the first branch, newest first across the places and the closed folder
  rows, that still exists and is checked out nowhere. The worktree is
  put back **at the target's path**. `Opt` gains `branch:
  Option<String>`; `session.move {how: "recreate", branch}` carries it
  and `recover::plan` re-checks it.

Default order: `conversation`, `worked`, `checkout`, `recreate` (newest
existing branch), `recreate_new`, then `main` / `path`; never `archive`.
This follows the user's order ("the most recent place that still exists,
otherwise recreate from the newest branch") and moves `worked` ahead of
today's same-path preference for Claude and Codex.

Per agent:

| | `worked` (another folder) | `recreate` (same path) |
|---|---|---|
| Claude Code | yes: the transcript and its `<id>/` directory are copied under the new folder's slug (`claude::relocate`, unchanged) | yes, nothing copied |
| Codex | yes: resumed by id with `-c tui.resume_cwd="current"` (the existing `codex_elsewhere` path) | yes |
| OpenCode | no: its server keeps the session's `directory` | yes: its only way back, on the newest branch that exists |

**A restart recovers by itself.** `session.restart` gets `recover:
bool` (the TUI's Enter, `rlord restart` and the overlord's restart pass
true). In `Daemon`'s dispatch, when `restart_look` answers
`Restart::Gone`: work out `recover::options` (outside the DB lock, as
now); if the default is `conversation`, `worked`, `checkout` or
`recreate`, run the existing `plan` / `commit` path as `session.move
{how, restart: true}` with `by = "restart"`, under the session's lock.
The `moved` event gets `auto: true`; the answer carries `recovered:
{how, from, to, branch}`, which the TUI shows on the status line.
Anything else (`recreate_new`, which makes a new branch; `main`; `path`;
a locked worktree; a failed plan) is the `folder_gone` refusal as today,
and the dialog opens with the history's options listed.

**Telling the agent where it landed.** A recovery (automatic or by
hand) that changes folder or branch writes one background note by plain
code: `session_context` row, `kind = 'note'`, `source = 'rlord'`,
replaced, never appended, so there is one at most. Text
(`context::place_note`): "rlord restarted this session in `<to>` on
branch `<b>`. Its earlier folder `<from>` was gone. Before that it
worked in: `<two most recent places>`. Check `git status` before
continuing." It is rendered under its own heading ("## Where you are",
from rlord, not the overlord) and delivered by the existing paths:
Claude and Codex with hooks get it in the `SessionStart` answer of the
resume (`context::hook_reply_from` already sends what is new on a
`resume`); others get it in the background file, the pointer line of the
next rlord-typed prompt, and `session_brief`. rlord types nothing into
the pane by itself.

`session_brief` also gains `places` (the newest four), so an agent can
look after a compaction.

### 4. Cleanup

- **Deleted session** (`Db::delete_session`): rows go by `ON DELETE
  CASCADE`. A test pins it. There is no purge path to cover; if one is
  added it must go through `delete_session` or rely on the same cascade.
- **Archived session**: keeps its history, trimmed to the newest 4
  (`Db::trim_places` in `methods::session_archive`). It can be
  unarchived and restarted, and a recovery then needs its branches.
- **In memory**: the `places` map entry is dropped at stop and archive;
  the folder cache is capped.
- **Existing installs**: the schema migration only. No backfill, no
  fix-up code: a session has no place rows until its first hook or stop
  after the upgrade, and recovery with no rows behaves as it does today.
- No sweep is needed: the cap and the cascade leave nothing to orphan.

### 5. Performance

- Hook path: one mutex, one map look-up, one string compare. No git, no
  query, no write. On a change: one non-blocking channel send.
- Worker, per change: at most three bounded git calls (none for a
  cached folder whose `logs/HEAD` is unchanged), one upsert and one
  trim delete in a transaction, both on the primary key or the index,
  over at most 13 rows.
- At most one resolution per session per 5 s; at most 12 rows a
  session, 4 once archived; folder cache 256 entries; queue 256.
- List: one grouped query per `session.list` over at most 12 rows a
  session, attached the way `attach_forks` attaches.
- Recovery reads at most 12 rows and stats at most 12 folders.
- No model call anywhere.

### 6. UI and overlord

- **List rows** (`session.list`): `place: {path, branch, more}` only
  when the newest place differs from the row's folder or branch.
- **TUI details** (`tui/src/lib.rs`, `draw_details`): one line under
  `folder`, shown only when `place` is set: `working in  ~/r/.worktrees/x
  on feat/y  ·  3 earlier`. Run `cargo xtask ui-shots` and publish the
  page before asking the user to try it (the demo fleet needs one
  session with a place).
- **`session.get` / `get_session`**: `places`, newest first, at most 12:
  `{path, branch, repo, last_seen, first_seen, count, source, why,
  gone}` (`gone`: one stat each, here only). `folder_recovery` lists the
  new options. `rlord show` prints them compactly. `ask.rs`'s error
  report adds the newest three.
- **Overlord**: no new tool. It reads `places` from `get_session`.
  `overlord.md` changes, kept short:
  - the `get_session` line: it carries `places`, where the session has
    worked, newest first;
  - routing table: "where was X working", "X came back in the wrong
    folder" go to `get_session`, then `move_session` if the user wants
    it elsewhere;
  - `move_session`: a restart now recovers by itself when it safely
    can; `move_session` is for when the restart still refuses, or the
    user names another place; `recreate` may name a `branch`;
  - one line that sessions register places themselves
    (`note_workspace`), so the overlord doesn't maintain them.
- `mcp.rs`: `get_session` and `move_session` schema descriptions
  (`branch`); `WORKER_WORDING` for `get_session` mentions places.

### 7. Docs

- `docs/architecture.md`, "Sessions that change folder": the per-agent
  table, a "Places worked in" bullet (what a place is, the signals, the
  bounds), the recovery order with `worked` and the history's branches,
  the automatic recovery at restart, the place note. Also the schema
  block (the `session_places` table), the worker tools section
  (`note_workspace`, why it is pre-approved), "Session background" (the
  `rlord` note), and the `session.restart` / `session.move` RPC notes.
- `crates/daemon/src/moves.rs` and `recover.rs` module docs.
- `CLAUDE.md`: the `WORKER_PREAPPROVED` wording, if the user agrees to
  the exception.
- `docs/guide.md`: only if it describes the recovery dialog (check).
- When done: reconcile this doc into the above and `git rm` it.

### 8. Tests

No real `~/.claude`, `~/.codex` or OpenCode database, no daemon socket,
scratch tmux only (`paths::with_test_root`, `tmux::socket_name`,
temp-dir git repos as `recover.rs`'s tests make them).

- `core/src/db.rs`: migration applies; upsert coalesces a revisit and
  counts entries only; the trim keeps the newest 12; `places_of` order;
  `latest_places`; cascade on `delete_session`; `trim_places`;
  `set_place` trims closed `session_folders` rows.
- `daemon/src/places.rs`: `saw` with the same cwd queues nothing; a
  change queues once; a full queue leaves the map unchanged; a subfolder
  resolves to its checkout's top; outside a repo and `.rlord-latest`
  record nothing; a branch switch with unchanged cwd is seen at turn
  end; unchanged `logs/HEAD` runs no git (count calls through an
  injected reader); the per-session interval; A, B, A is two rows.
- `daemon/src/methods.rs` / `lib.rs`: a hook from another conversation,
  a replayed hook, a sub-agent's hook and an overlord's hook record
  nothing; Claude and Codex payload shapes; OpenCode `Ended` queues a
  check.
- `daemon/src/session_tools.rs`: `note_workspace` refusals (relative,
  not a folder, too long, control characters, an overlord), the branch
  rule, `why` clipped, only its own session, listed and pre-approved
  (the existing classification tests), the worker list stays under
  `WORKER_LIST_MAX`.
- `daemon/src/recover.rs`: `worked` picks the newest existing place in
  the same repo and skips gone ones, other repos and tool-noted folders
  outside the repo; not offered to OpenCode; `recreate` takes the newest
  branch that exists and names it; the order of the defaults; an empty
  history gives today's options exactly.
- Restart: a gone folder with a safe default restarts recovered (event
  `moved` with `auto`, answer `recovered`); an unsafe default still
  fails with `folder_gone`; the Claude transcript is copied (scratch
  projects dir); Codex gets `resume_cwd`.
- `daemon/src/context.rs`: the place note is one row, replaced on the
  next recovery, under its own heading, within the budgets.
- `tui`: the details line renders and is absent without `place`.
- `crates/rlord`: the scoped MCP `instructions` name `note_workspace`.
- `overlord.md` tests still pass (no new overlord tool).

### 9. Steps (one implementer, in order)

0. **Live checks, small, before code that depends on them.** (a) Does
   Claude's hook `cwd` follow a Bash `cd` into another worktree and stay
   there? (b) Does Codex's `PostToolUse` payload carry the call's
   `workdir`? If so, add `workdir` to what `rlord hook emit` keeps for
   Codex and feed it to `places.saw`; if not, leave Codex at thread cwd
   plus the tool. Write the findings here.
1. Schema and `Db` functions, with their tests. The `session_folders`
   trim.
2. `places.rs`: map, queue, worker, folder cache; wire `saw` into
   `hook_emit_in`, `check` into the turn-end and stop paths and the
   OpenCode follower, `note_place` into `moves::apply_as`.
3. `places` in `session.get`, `place` on list rows, `session_brief`,
   `rlord show`, the error report.
4. `note_workspace`: the tool, the CLI form, validation, classification,
   the two instruction strings.
5. Recovery: `How::Worked`, `recreate` with `branch`, the new order,
   `plan` re-checks.
6. Restart: `recover` on `session.restart`, the `recovered` answer, the
   TUI status line, the CLI's message.
7. The place note (`context.rs`, `source = 'rlord'`).
8. TUI details line; `cargo xtask ui-shots`; publish the page.
9. `overlord.md`, `mcp.rs` descriptions, `docs/architecture.md`,
   `CLAUDE.md`; version bump to 1.33.0 with `Cargo.lock`; reconcile and
   remove this doc in the finishing PR.

Steps 1 to 4 are useful alone (history recorded and shown) and can be
committed before 5 to 7 change what a restart does.

## Risks

- **`worked` picks a place the user didn't mean.** A session that
  visited another worktree last, then lost its home, resumes there.
  Held down by: same repo only, the folder must exist, the place note
  tells the agent, the event and status line tell the user, and
  `move_session` puts it elsewhere.
- **Hook `cwd` is the shell's, not the agent's intent.** A brief `cd`
  into another checkout becomes a place. Bounded (12 rows) and harmless
  unless it is also the last one before the home vanishes. The 5 s
  interval drops the shortest visits.
- **Pre-approved write tool.** A session under prompt injection can
  note any folder as its own place. It can't make an automatic restart
  go outside the session's own repo, and it can't touch another session.
- **Codex and OpenCode coverage is thinner** than Claude's. For
  OpenCode the tool is reachable only by the CLI (a permission prompt
  each call), so in practice its history is the home plus branch
  changes; its recovery is same-path only anyway.
- **The place note's delivery** depends on the session having hook
  delivery; elsewhere the agent only sees it if it reads its brief or
  the background file.
- **`session_context` replace semantics**: the seen marks are per row;
  the implementer must confirm delete-and-insert redelivers the note
  and that a `source = 'rlord'` row doesn't change how a fork copies
  rows (it should not be copied to a fork).
- **Order of defaults changes** for existing recoveries (`worked` and
  `checkout` now come before `recreate`). Existing `recover.rs` tests
  will show exactly where.

## Open questions for the user

1. **Pre-approve `note_workspace`?** Recommended yes (a prompt on every
   worktree change means it won't be used), with the same-repo guard in
   recovery. It widens CLAUDE.md's "pre-approved: look-ups only". The
   alternative is to leave it asking and rely on automatic tracking.
2. **`worked` before same-path `recreate`?** The plan follows your
   order (most recent existing place first). Today's rule prefers the
   same path because it touches nothing in an agent's storage. Say if
   same-path should win when both are possible.
3. **Should an automatic restart ever make a new branch
   (`recreate_new`)**, or continue in the main checkout (`main`)? The
   plan keeps both in the dialog.
4. **Automatic recovery on by default** for every restart (TUI Enter,
   `rlord restart`, auto-resume), or a `[session]` setting?
5. **Folders outside git.** Never recorded automatically in this plan.
   Is that right for sessions you run in plain folders?
6. **The caps**: 12 places a session, 4 once archived. Fine?
7. **OpenCode**: accept home plus branch changes for now, or spend a
   spike on reading its tool events for a `workdir`?

## Progress

Steps 0 to 9 done on `feat/workspace-history` (version 1.33.0), not yet
reconciled: the lasting parts are already in `docs/architecture.md`
("Sessions that change folder", the schema block, the worker tools, the
MCP `move_session` notes, "Session background"), `docs/guide.md` ("When a
session's folder is gone"), `overlord.md` and `CLAUDE.md`.

### Deviations from the plan (all small)

- `Db::note_place` works out `entered` itself (the newest row isn't this
  place) and returns it; the worker calls `changed()` only then.
- `source` values: `hook`, `stop`, `tool` (`note_workspace`), or who moved
  it (`hook`, `restart`, `user`, `overlord`, `session`) for a repoint.
- The tool-call hook path (it returns early, before the tmux pane
  compare) checks only what needs no tmux call: its conversation id and
  rlord's tmux server (`methods::outside_tmux`). Other events go through
  the full checks first.
- The worker doesn't write an unchanged place again for 10 minutes
  (`TOUCH`): a turn's end on the same checkout writes nothing.
- `worked` also skips the repo's main checkout (an automatic restart
  never goes there; `main` stays in the dialog).
- `recreate` tries the target's own branch first; the history's newest
  branch only when that one can't be put back (its own branch is the
  newest for that path in practice: a stop notes it).
- Automatic recovery has no `recover` flag on `session.restart`: always
  on (decision 2), at every restart path. Only when the restart look says
  `Gone` or the folder isn't there; nothing extra otherwise.
- The place note is written for any recovery that changes folder or
  branch ("rlord put…" by hand, "rlord restarted…" automatically).
- `note_workspace` is not marked `readOnlyHint` (`mcp::PREAPPROVED_WRITES`).
- TUI dialog: `w` **Where it worked**; `recreate_new` gets `n` **New
  branch** when a `recreate` is offered too (else `r` as before).
- The scoped MCP instructions moved to `session_tools::SCOPED_INSTRUCTIONS`
  (testable).
- ui-shots: the pinned demo session gets two places (`PLACES` glue), so
  the details' "working in" line is in the update-list shot.

### Owed

- Reconcile in the finishing PR: the docs above already hold what lasts;
  `git rm` this file (no residue expected beyond the unverified checks
  below, which can go in the archive README row if still open).
- Unverified live: Codex `PostToolUse` carrying `tool_input.workdir`
  (step 0 (b)); Claude's shell after a `cd` to a sibling worktree outside
  the project folder (step 0 (a), second half).
- No direct test for OpenCode `Ended` queueing a look (`on_signal` needs
  its server); the call is one line next to `apply`.
- Not tested: Codex's `resume_cwd` after an automatic recovery to another
  folder (tests never read a Codex home); it is the existing
  `moves::codex_elsewhere` path, unchanged.
- `rlord move` has no `--branch` for `recreate` (RPC and `move_session`
  only).
