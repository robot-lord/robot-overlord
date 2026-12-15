**Status:** in progress

# Session folders: a session outlives its worktree; errors you can't miss

Branch `session-folders`. Being built (see "Progress" at the end). One
PR, version 1.27.0 (a feature: minor bump from 1.26.2; take the next
free minor if another open branch has claimed it).

## Why

The user's words, condensed:

1. Worktrees die under rlord sessions fairly often. rlord keeps its strong
   preference for worktrees when implementing features, but a session's
   tie to a workspace is one-to-many over time, not one-to-one. Cleaning
   up a workspace must not lose rlord's tie to the session.
2. Errors from session actions in the main list land on one small line at
   the bottom (`status_line`). They get missed, so the UI feels
   unresponsive. They should be a modal warning, closed by Esc or a click
   outside it.
3. That modal should offer "send it to the overlord", which is what the
   user does about an error anyway.

## What is there today (checked in the code)

- A session has one place: `project_path`, `repo_path`, `workspace_path`,
  `branch` (`db.set_place`, `moves::Place`). There is no history table;
  each repoint logs a `moved` event `{from, to, by}` (`moves::apply`).
- A restart in a folder that is gone is refused for every agent
  (`moves::missing_folder`, called from `moves::settle_restart`). A Claude
  session whose conversation is filed under a gone folder is refused
  earlier with a `git worktree add …` line (`moves::filed_under_gone`).
  Both are plain strings.
- `session.move` (`moves::plan_move`, `commit_move`; CLI `rlord move`; MCP
  `move_session`) is Claude-only and only repoints rlord's record to where
  the conversation already is. It never creates a folder and never touches
  an agent's storage (stated as an invariant in `moves.rs` and in
  "Sessions that change folder" in `docs/architecture.md`).
- Import already recreates a removed worktree: `core::import::add_git_info`
  sets `recreatable` (branch exists, checked out nowhere), and
  `daemon::import::import` runs `git::worktree_add(repo, branch, cwd, None)`
  on `recreate_worktree: true`.
- Where each agent keeps a conversation, and what a resume needs:

  | Agent | Bound to a folder by | Resume in another folder |
  |---|---|---|
  | Claude Code | `<config>/projects/<slug of the real folder>/<id>.jsonl` (`claude::transcript_path`, `project_slug`); next to it `<id>/subagents/` (`claude::subagents_dir`) and Claude's other per-conversation side files under `<id>/`. `claude::resume_argv` passes `--resume` only when the transcript exists under the slug of the folder it starts in, else `--session-id` (a new, empty conversation under the same id). | Needs the transcript (and `<id>/`) under the new folder's slug. Claude itself leaves the older copy behind when it changes worktree (`moves.rs` already expects stale copies). |
  | Codex | Nothing on disk: rollouts are filed by date, the thread index has a `cwd` column. `codex::resume_argv` is `codex resume <id>`. | Works by id. In another folder Codex asks which working directory to use; `-c tui.resume_cwd="current"` (`codex::FORK_CWD`, used for forks today) answers it. To verify for `resume` on the pinned codex-cli. |
  | OpenCode | Its server's session row (`session_v2.directory`). `opencode -s <id>` is a client of that server. | Not possible from outside OpenCode: a fork gets its parent's folder (`Agent::forks_elsewhere` is false) and rlord knows no call that changes `directory`. |

- Every agent resumes if a folder is back **at the same path**. That needs
  no change to any agent's storage.
- TUI errors: `App::call` (`crates/tui/src/lib.rs`) puts every failed RPC
  in `status_line` as `error: …`. The daemon's error is a string
  (`{"error": {"message"}}`, `client_call`). Light modals exist:
  `mouse::Confirm`, `Mode::ConfirmQuit`, `Mode::Help`, `mouse::Menu`; they
  close on a click outside (`Hit::Outside` in `mouse.rs`) and their
  keycaps are clickable (`App::modal_hits`, `keys_line`). Forms
  (`forkform`, `newform`, `setupform`) keep their own `error` field and
  reopen with it.
- Sending to the active overlord: `ask::deliver(d, what, text)` types one
  message into its pane and reports progress through `ask::Outbox`; the
  forms use it (`overlord.new_session`, `overlord.setup_request`) and then
  call `land_in_overlord()`.

## A. Data model

### Current folder plus history

Keep the four columns on `sessions` as the current place (every reader
uses them). Add a history table, written only by plain code:

```sql
-- migration NNNN_session_folders.sql
CREATE TABLE session_folders (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id   TEXT NOT NULL,
  path         TEXT NOT NULL,      -- project_path while it was here
  repo_path    TEXT,
  workspace_path TEXT,
  branch       TEXT,               -- last seen here
  head         TEXT,               -- last commit seen here (may be NULL)
  entered_at   INTEGER,            -- NULL: before rlord kept history
  left_at      INTEGER,            -- NULL: the current one
  left_why     TEXT,               -- 'moved' | 'gone' | 'relocated'
  by           TEXT                -- hook | restart | user | overlord | session
);
CREATE INDEX session_folders_session ON session_folders(session_id, id);
CREATE INDEX session_folders_path ON session_folders(path);
```

- `Db::insert_session` writes the first row. `Db::set_place` becomes one
  transaction: close the open row (`left_at`, `left_why`, `by`), insert the
  new open row, update the four columns. A session with no rows (made
  before this) gets a closed row for the place it leaves, `entered_at`
  NULL, at its first change. No backfill of existing installs (the user's
  standing rule: no fix-up code for existing installs).
- `moves::apply` keeps logging `moved`, with `why` added
  (`moved | recreated | relocated`).
- `branch` and `head` of the open row are refreshed by plain code when the
  session stops (`session.stop`, the reconcile and recheck stops): one
  `git rev-parse` outside the DB lock. That is what a recovery uses when
  the folder is already gone. Claude keeps `moves::branch_in` (the
  transcript's `gitBranch`) as a second source.
- `Db::folders_of(session_id)` returns the rows, newest first, bounded
  (20). `get_session` (MCP and `session.get`) carries them as
  `folders: [{path, branch, from, to, why}]`. The list rows do not.
- The path index answers "which sessions live in this worktree?" (see
  owed items: a `list_sessions` folder filter).

### "Folder gone" is computed, not stored

A stored flag would go stale the moment the user puts the folder back.
So, like `start_error` and `limit`, it is laid over rows after the query:

- `moves::annotate_folders(rows)`, called from `annotate_status`
  (`crates/daemon/src/lib.rs`): for each row that is not archived and not
  an overlord, `Path::new(project_path).is_dir()`; when false,
  `row["folder_gone"] = true`. One stat per row, no git, not under the DB
  lock.
- It is not a status. `shown_status` and the status filters stay as they
  are (a session with a gone folder is still stopped or still running).
  The search text gets one token, `folder:gone`
  (`SessionQuery::apply_search_text`), applied after annotating the way
  `shown_status_matches` is.
- `session.get` adds `folder_recovery` when the folder is gone: the
  options of section B (this one runs git, so only on `get`).

Where it is noticed:

| Where | What happens |
|---|---|
| The list (`session.list` annotation) | the row's folder cell reads `~/src/web/.worktrees/login (gone)` in the warning colour; the details pane's `folder` line says `gone · enter to recover` (`draw_preview`, `lib.rs` ~2277) |
| A restart (`moves::settle_restart`) | refused with a typed error (section C) that opens the recovery modal instead of a status-line string |
| While it runs (`recheck.rs`, the full pass, about once a minute) | two looks in a row with the folder missing: log `folder_gone` once (kv `folder_gone:<id>`), and `folder_back` (clearing the key) when it returns. Nothing is stopped, moved or sent. |
| `attention` | a running or waiting session whose folder is gone is listed with reason `folder gone` (`attention_report.rs`), so "what needs me?" surfaces it |

## B. Recovery, as plain code

### The options (`moves::recovery_options`)

Worked out before the DB lock from the row, its open `session_folders`
row, and git (`git::main_repo_root` of the nearest existing ancestor, as
`add_git_info` does; `git::branch_exists`, `git::branch_checked_out`,
`latest::worktree_list`, `latest.rs` for the base):

| Option (`how`) | Offered when | What it does | Agents |
|---|---|---|---|
| `recreate` | the repo is there and the branch exists and is checked out nowhere | `git::worktree_add(repo, branch, <the same path>, None)` | all |
| `recreate_new` | the repo is there and the branch is gone | the same path, the same branch name, started at the recorded `head` if that commit still exists, else at the repo's base (`latest.rs`, as a new session's worktree); says which | all |
| `checkout` | the branch is checked out in another checkout (often the main one) | relocate to that folder | Claude, Codex |
| `main` | the repo is there | relocate to the main checkout | Claude, Codex |
| `path` | always | relocate to a folder the user names (absolute, must exist) | Claude, Codex |
| `archive` | always | `session.archive` | all |

The default (first, highlighted) is the first that applies of
`recreate`, `checkout`, `recreate_new`, `path`. Putting a worktree back
at the same path is preferred because it keeps the worktree-per-feature
habit and touches nothing in any agent's storage. Each option carries a
one-line `note` the modal shows, for example:

- `recreate`: `put the worktree back at ~/src/web/.worktrees/login on login-flake`
- `recreate_new`: `branch login-flake is gone: a new one from main (3f2a91c) at the same path`
- `checkout`: `login-flake is checked out at ~/src/web: continue there`
- When `git merge-base --is-ancestor <branch or head> <base>` says so, a
  `merged: true` fact and the line `its branch is merged into main`, which
  makes `archive` the suggested choice in the text (not the default key).

Not in a git repo, or the repo is gone too: only `path` and `archive`.

### Doing it (`session.move`, extended)

`session.move {ref, how?, path?, restart?, by?}`. Without `how` it
behaves as today (repoint to where the conversation is). With `how`:

1. `moves::plan_recovery` (outside the DB lock, under the session's lock,
   as `plan_move` runs today): refuse an overlord, a running session
   (`{name} is running: stop it first`), and an option that no longer
   applies (re-check git: the list may be minutes old).
2. Make the folder if the option makes one (`git::worktree_add`; a
   failure removes only what it made, as that function already does).
3. Relocate the conversation if the path changed (below).
4. `moves::commit_move`: `Db::set_place` + the `moved` event, only if the
   row is still as planned; on a conflict, undo step 2 when this call made
   the worktree and nothing ran in it (`git::worktree_discard` is for
   exactly that), and leave copied transcripts where they are (harmless).
5. With `restart: true`, the caller restarts it (the TUI and CLI call
   `session.restart` next; the daemon does not chain them, so a failed
   restart reports as its own error with the folder already fixed).

Answers `{moved, name, from, to, branch, how, conversation: here|none|copied}`.

### Relocating a conversation, per agent

- **Same path** (`recreate`, `recreate_new`): nothing to do for any agent.
- **Claude, another path** (`claude::relocate`, new, in
  `core/src/agents/claude.rs`): copy, never move or delete.
  1. Source: the current transcript as a restart finds it
     (`moves::find_conversation`: the stored path, else the newest copy).
     None: nothing to copy; the answer says `conversation: none` and the
     next start is a new conversation under the same id (as `plan_move`
     says today).
  2. Destination: `projects/<slug of the resolved new folder>/<id>.jsonl`.
     If one is there already: the same size or larger and not older, use
     it; smaller and older (a copy left from an earlier stay; the file
     only ever grows), replace it; anything else, refuse:
     `{name}: {dest} is another copy of its conversation and isn't older: not overwritten`.
  3. Copy to `<id>.jsonl.rlord-tmp` in the destination directory, then
     rename. Then copy the directory `<old slug>/<id>/` (subagent
     transcripts and their `.meta.json`, Claude's other side files)
     recursively, skipping files already there with the same size.
     Symlinks are not followed; the walk is bounded (refuse past a file
     count and size cap and say so, rather than half-copy).
  4. `Db::upsert_transcript_source` to the new path, and carry the read
     position over (`transcript_cursors`: the same bytes under a new
     path), so stats and search don't count the conversation twice.
  5. The original stays. Nothing ever deletes it: it is what a failed
     resume falls back on, and Claude leaves such copies itself. After
     this, `moves::restart_place` sees the stored transcript under the
     row's folder and answers `AsIs`; `moves::from_hook` sees no move.
  This is the one place rlord writes into an agent's storage. The
  invariant in `moves.rs` and `docs/architecture.md` is reworded to say so
  (see open question 1).
- **Codex, another path**: nothing to copy. `Agent::resume` adds
  `-c tui.resume_cwd="current"` for Codex whenever the row's folder is not
  the thread's indexed `cwd` (or always, if the check on codex-cli shows
  it is harmless when they match). `plan_move`'s "only Claude sessions"
  refusal stays for the no-`how` form and is lifted for recoveries.
  Codex on its shared server (`codex_daemon.rs`) binds new threads by
  `cwd`; a relocated, already-bound session is not affected, but the
  implementer checks a resume there too.
- **OpenCode, another path**: not offered. The refusal names what works:
  `{name} is an OpenCode session: its conversation stays with its folder. Put the folder back (Recreate) or archive it.`

Checks the implementer makes before building on them (scratch
`CLAUDE_CONFIG_DIR` / `CODEX_HOME`, stand-in or real agent binaries, no
prompt sent, no model call; if a check would need a prompt, stop and ask):
Claude resumes a transcript copied under another slug whose lines name
the old `cwd`; Codex `resume` honours `tui.resume_cwd`. If the Claude
check fails, relocation to another path is dropped from this PR and only
same-path recovery ships.

### Callable by the overlord

- MCP `move_session` gains `how` (`recreate | recreate_new | checkout |
  main | path`; archive is not one of them, it stays `session_action`)
  and `restart`. New description (replaces the current
  one in `mcp.rs`):

  > Fix where a session lives. A session can outlive its worktree: when
  > its folder is gone (`folder_gone` in `list_sessions`), `get_session`
  > lists `folder_recovery` options; pass one as `how` (`recreate` puts
  > the worktree back at the same path and is the usual choice) and
  > `restart: true` to start it after. `how: "path"` needs `path`.
  > Without `how`: repoint a Claude session at the folder its conversation
  > is already filed under (rlord follows those moves by itself; use this
  > when a restart's refusal names `rlord move`). Stopped sessions only,
  > except that correction.

- Classification stays as it is: `move_session` is in `MUTATING` (not
  `READ_ONLY_TOOLS`), not in `WORKER_PREAPPROVED`, not in `WORKER_HIDDEN`
  (a worker calling it goes through its agent's permission prompt). No
  `WORKER_WORDING` entry is needed if the description stays free of "you
  the overlord" phrasing; the worker `self` case is refused by "stop it
  first". `get_session`/`list_sessions` only gain fields. No new tool, so
  the "tool not mentioned" and "tool not classified" tests need no new
  entries, only the updated text.
- `overlord.md`:
  - routing table, replacing the `rlord move` row:
    `| A session's folder is gone (`folder_gone`), a restart refused for it, "its worktree was removed" | `get_session` for its `folder_recovery`, then `move_session` with the first option unless the user named another; restart it if they asked |`
  - a new row for section D:
    `| `[rlord error report]` | read it; fix it with the tool it points to if one call does it, else say in a line what failed and what the user can do. Never retry an action the user didn't ask to retry more than once |`
  - "What the tools do", `move_session`: rewritten to match (same-path
    recreate first; another path only for Claude and Codex; never delete
    a worktree or a branch to make an option apply).
  - standing duties: none added. The overlord does not sweep for gone
    folders; `attention` and the list show them.

### Proactive detection

- rlord does not wrap or intercept `git worktree remove`. It notices
  after the fact (the recheck pass above) and marks the row. That is
  enough for the tie to survive: the session row, its conversation id and
  its folder history are untouched by the folder's disappearance.
- It takes no action by itself: the running agent may be mid-turn, the
  removal may be deliberate (merged work), and a recreate is a git
  write. See open question 3.
- Prevention is the other half, and it is cheap: with the path index, a
  session or the overlord about to remove a worktree can ask which
  sessions live there (owed item below; not in this PR unless small).

## C. The error modal

### One component: `crates/tui/src/notice.rs`

```text
Mode::Notice(Box<Notice>)

struct Notice {
    title: String,            // "Couldn't restart login-flake"
    body: Vec<String>,        // the error, wrapped to the modal's width
    hint: Option<String>,     // one muted line: "its branch is merged into main"
    actions: Vec<NoticeAction>,   // per error; may be empty
    sel: usize,               // highlighted action (the default first)
    report: Report,           // what "ask the overlord" sends (section D)
}
struct NoticeAction { key: char, label: String, note: String, act: Act }
enum Act { Recover { id, how }, MovePrompt { id }, Archive { id },
           Retry { method, params }, Reopen(Box<Mode>) }
```

- Drawn like `draw_confirm`: `newform::centered`, `Clear`,
  `theme::modal("Error")` with the border in the error colour, the body
  wrapped (`textwrap` as the forms do), one line per action
  (`[r] Recreate   put the worktree back at …`), then a `keys_line`:
  `enter <default> · o ask the overlord · c copy · esc close`.
  `App::modal_hits` makes the keycaps clickable; each action line is a
  `Hit::Pick(i)`.
- Keys: Esc, `q` or a click outside closes (add `Mode::Notice(_)` to the
  `Hit::Outside` light-modal list in `mouse.rs`); `↑`/`↓`/Tab moves `sel`;
  Enter runs `actions[sel]`, or closes when there are none; an action's
  letter runs it; `o` is "ask the overlord"; `c` copies the text (as
  `newform`'s copy does). Quit is never trapped (`Action::Quit` goes to
  `Mode::ConfirmQuit`, as `handle_import_offer` does).
- Opened only from `Mode::Normal`. An error that arrives while a form or
  another modal is open is queued (`App::notices: VecDeque<Notice>`) and
  shown once the mode is `Normal` again, the way `fork_retry` and
  `import_offer_ready` wait. Several queued: one at a time, the title
  says `(1 of 3)`.
- The status line still gets a short `error: … (see dialog)` so the
  footer and the modal agree, and so a one-row terminal shows something.
- `MovePrompt` opens a one-field prompt for a path (reuse the `Rename`
  style buffer mode, or `forkform`'s field); kept minimal.

### Which errors are modal

Rule of thumb: **a modal when the user asked for something and it did
not happen.** The status line when it did happen, is in progress, or the
line is a hint about a key that does nothing here. An error a form
already shows in its own `error` field stays in the form (it is already
in front of the user).

Typed errors: the daemon's error object gains optional
`data: {code, session?, …}` next to `message` (`MethodError`,
`client_call` returning a typed error the TUI can downcast; the CLI keeps
printing `message`). First codes: `folder_gone` (from
`moves::missing_folder`, `filed_under_gone` and the no-conversation
refusal in `restart_place`) with the recovery options in `data`. The TUI
picks the actions from `code`; unknown or absent: a plain notice with
only "ask the overlord", copy and close.

The 76 `status_line =` sites, by kind:

| Kind | Sites | Becomes |
|---|---|---|
| A failed RPC from a list action | `App::call` (`lib.rs:498`), which covers `action()` (stop, archive, unarchive, pin), the restart in `attach` (`lib.rs:1534`), rename/describe/notes saves, `resume_after_limit`, `cancel_resume`, `set_usage` (`lib.rs:604`), `launcher.rs:276`, `overlord.continue` (`mouse.rs:603`); `switch_overlord` (`lib.rs:532`); attach and switch-client failures (`lib.rs:1552`, `1565`); `couldn't open the overlord` (`overlord.rs:791`) | modal. `App::call` gains the action's name (`call_for("restart", …)` or a field set by the caller) for the title. |
| An action that answered "not done" | `not scheduled: {why}` (`lib.rs:565`), `not cancelled: {why}` (`lib.rs:587`), `no summary: {why}` (`launcher.rs:276`), `{why}; notes not saved` (`lib.rs:1502`) | modal (plain) |
| A background send that failed | `not sent to the overlord` (`newform.rs:1344`), `not launched` (`newform.rs:1420`), `wasn't forked` (`forkform.rs:200`), `couldn't reach the overlord` (`setupform.rs:718`, `importoffer.rs:80`) | stays: each reopens its form with the error. Only the status-line wording stays. |
| Dialog-held errors | `overlord.rs:611`+ (`u.error`), `importoffer` `not saved` | stays in the dialog |
| Success and progress | `renamed to`, `description saved`, `notes saved`, `resumed`, `launched`, `forking …`, `sending to the overlord…`, `sent to the overlord`, `overlord restarted`, `Usage column: …`, the favourite and group lines in `groups.rs`, `overlord set the view` and the other `overlord.rs:693`–`750` pushes, `copied: …` | stays |
| Hints and no-ops | `untagged can't be a favourite`, `untagged isn't a group you can rename`, `the overlord's row is fixed…` (`lib.rs:1219`), `nothing selected to fork`, `the overlord can't be forked`, `no command "…"`, `to quit rlord press …`, `cancelled`, `it's no longer in the list: nothing done`, `the overlord has no earlier conversations yet`, the "asks again next start" lines | stays |
| Startup warnings | `lib.rs:59` (nav-key warnings at start) | stays (out of scope; its own guard exists) |

The implementer re-runs `grep -n "status_line\s*=" crates/tui/src` and
puts any site not named here in a row by the rule, noting it in this doc.

### The folder-gone modal

Opened by a refused restart (Enter or the restart key on the row, the
menu) and by Enter on a row already marked `folder_gone` (no failed RPC
first: the TUI calls `session.get` for `folder_recovery`).

```text
┌ Error ─────────────────────────────────────────────────────────┐
│  Couldn't restart login-flake                                  │
│                                                                │
│  Its folder ~/src/web/.worktrees/login-flake is gone.          │
│  The session and its conversation are kept.                    │
│                                                                │
│  [r] Recreate   put the worktree back on login-flake           │
│  [m] Move…      continue in another folder                     │
│  [x] Archive    keep it, out of the list                       │
│                                                                │
│  enter recreate · o ask the overlord · c copy · esc close      │
└────────────────────────────────────────────────────────────────┘
```

Recreate (and any other recovery) calls `session.move {how, restart}` off
the UI thread (`spawn_call`), shows `recreating …` on the status line,
then restarts and attaches as Enter would have; a failure opens a new
notice. Archive goes through the existing archive confirmation.

The CLI gets the same options without a modal: `rlord restart <s>` on a
gone folder prints the refusal and the lines
`rlord move <s> --recreate`, `rlord move <s> <path>`, `rlord archive <s>`
(`rlord move` gains `--recreate`, `--main`, `--restart`).

## D. "Ask the overlord"

- New RPC `overlord.report_error {title, text, action, session?, data?}`
  (`ask.rs`: `report_error`, `format_error_report`), sent with
  `ask::deliver(d, "Your error report", &text)` like the forms, on the
  active overlord (`overlord::session`). The TUI calls it with
  `spawn_call`, closes the notice, and calls `land_in_overlord()`; a
  failed send reopens the notice with `not sent: {e}` (as the forms do).
- The message, built by plain code and clipped (the error text to 1,000
  characters):

  ```text
  [rlord error report]
  The user tried: restart login-flake (session 01J…)
  It failed: login-flake's folder /home/a/src/web/.worktrees/login-flake is gone.
  Session: claude, stopped, branch login-flake, repo /home/a/src/web
  Folder: gone. Options rlord can do: recreate (branch exists), main, path
  Earlier folders: /home/a/src/web (until 2026-12-01)
  Ask: fix it if one rlord tool call does, else tell me what to do.
  ```

  For an error with no session (a failed overlord switch, a UI setting):
  only the first two lines and the ask. No transcript text, no file
  contents, nothing the overlord has to dig for: it calls `get_session`
  if it needs more.
- `overlord.md` gets the `[rlord error report]` routing row (section B)
  and three lines under it: act on `folder_gone` with `move_session`;
  for anything else answer in a line or two; heavier diagnosis goes to a
  subagent or a session, per the opening rule.
- If the error is that the overlord itself can't be reached, the notice
  has no `o` key.

## E. UI shots

`cargo xtask ui-shots` (`xtask/src/ui_shots.rs`) gains two views, in both
themes, added to `VIEWS`:

- `notice-folder`: "Error dialog: folder gone". The demo
  (`scripts/demo/demo.sh`) gets one more made-up stopped session whose
  worktree folder is removed after setup; the tape selects it (by filter:
  `/` then its name, so row order doesn't matter), presses Enter, shoots.
- `notice-plain`: "Error dialog: plain". The tape stops a stand-in
  session the demo has set up to refuse (or runs a launcher command that
  fails by construction), shoots. If no failure can be made
  deterministic in the demo, drop this view rather than fake it, and note
  it here.

The list shot then also shows the `(gone)` folder cell. `index_html`'s
test (`the_page_inlines_every_shot`) and
`tapes_shoot_each_view_per_theme` are updated. Publish the page for the
user before asking them to try it (CLAUDE.md).

## F. Steps, in order, for the one PR

Each step is a commit or a few; tests use in-memory DBs, temp dirs, temp
git repos (as `core/src/import.rs` tests do) and scratch tmux sockets.
No model calls anywhere.

1. **History table.** Migration, `Db::insert_session`/`set_place` in one
   transaction, `Db::folders_of`, `get_session` field. Tests: first row
   at creation; a move closes and opens; a pre-existing session with no
   rows gets a closed row at its first move; `folders_of` is bounded and
   ordered; reopen is idempotent (`migrate_is_idempotent_on_reopen`).
2. **Gone annotation.** `moves::annotate_folders` in `annotate_status`,
   `folder:gone` in the search text, the recheck pass's `folder_gone` /
   `folder_back` events, the `attention` reason, branch/head refresh at
   stop. Tests: rows with a temp folder removed; archived rows and
   overlords skipped; two-looks rule with the recheck's injected looks;
   events logged once.
3. **Typed errors.** `data` on the daemon's error, a typed client error,
   `folder_gone` raised from the three refusals in `moves.rs`. Tests: the
   round trip through a socket pair; the CLI still prints the message;
   existing refusal tests assert the code as well as the text.
4. **Recovery options and same-path recovery.**
   `moves::recovery_options`, `plan_recovery`, `session.move {how:
   recreate | recreate_new}`, `rlord move --recreate`. Tests in temp
   repos: branch exists and free; branch checked out elsewhere (not
   offered, `checkout` offered instead); branch deleted (new from head
   when the commit exists, from base when not); not a repo; a row that
   changed between plan and commit undoes the worktree it made; a running
   session is refused.
5. **Relocation to another path.** The two live checks first.
   `claude::relocate` (copy rules, side files, bounds),
   transcript source and cursor carried, Codex's `resume_cwd`, OpenCode's
   refusal, `how: checkout | main | path`. Tests: copy leaves the source
   byte-identical; the destination cases (absent, older and smaller,
   same, newer); side files copied, symlinks not followed; after it
   `restart_place` is `AsIs` and `resume_argv` picks `--resume`;
   `from_hook` sees no move; Codex argv carries the flag only when
   folders differ.
6. **The notice component.** `notice.rs`, `Mode::Notice`, the queue,
   `App::call` and the listed sites routed through it, the click-outside
   and keycap hits. Tests with `TestRpc`: a failed `session.archive`
   opens a notice and the status line says so; Esc and a click outside
   close it; an error while a form is open waits; Quit still asks to
   quit; the hint sites still only set the status line.
7. **The folder-gone modal.** Actions from `folder_gone` data, Enter on
   a `folder_gone` row, the path prompt, recover-then-restart-then-attach
   through `spawn_call`. Tests: the right default per options; each key
   sends the expected `session.move` params; a failed recovery opens a
   second notice.
8. **Ask the overlord.** `overlord.report_error`,
   `ask::format_error_report`, the `o` key, the reopen on a failed send.
   Tests: the message for a session error and a sessionless one, clipped;
   the TUI sends and lands; no `o` when the overlord is the failure.
9. **Overlord surface.** `move_session` schema and description,
   `overlord.md` (two routing rows, the tool paragraph), `tidy.md` /
   `rlord-import` untouched. Tests: the existing "every tool mentioned",
   "every tool classified" and "no tool named that is gone" tests; a new
   one that `overlord.md` names `[rlord error report]` (as the other
   request headers are checked, if they are).
10. **UI shots and docs.** Section E; `docs/guide.md` (a short "When a
    session's folder is gone" section and the error dialog's keys);
    `docs/architecture.md` ("Sessions that change folder": history table,
    the gone annotation, recovery options, the copy rule and the reworded
    invariant, the per-agent table's last column; "State model": the new
    table; "Failure model": typed errors and the notice; MCP section:
    `move_session`); the module comment of `moves.rs`; `CLAUDE.md`'s
    "Input: describe, then confirm" untouched, but a line under "Plain
    code is the overlord's backbone" naming `recovery_options` as an
    example if it reads well.
11. **Finish.** Bump to 1.27.0 with the regenerated `Cargo.lock`,
    `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo test --workspace`, `cargo xtask ui-shots` and publish the
    page, open the PR on the user's go-ahead, `/code-review`, the
    Dependabot subagent. This doc is reconciled in that PR (promote into
    `docs/architecture.md` and `docs/guide.md`, `git rm` it, keep a
    residue in `docs/working-archive/` for the owed items).

If step 5's checks fail or it grows, it is the one step that can leave
this PR without hurting the rest: same-path recovery, the modal and the
overlord hand-off stand on their own.

## Owed, not in this PR unless trivial

- The Codex live check (see "Live checks"), and a resume on Codex's
  shared server after a relocation.
- The CLI's `rlord move --recreate` / `<path>` and the MCP `restart`
  have unit coverage only through the daemon's `recover` tests; no CLI
  test drives them.

- `list_sessions` filter by folder (`folder:<path>`), so the overlord or
  a session can ask "who lives in this worktree?" before removing it.
- A "folders" section in the details pane showing the history.
- OpenCode relocation, if OpenCode grows a way to change a session's
  directory.
- Offering to remove the stale transcript copies left behind (never
  automatic).

## G. Open questions for the user (answered: see "Decisions")

1. **May rlord copy a Claude conversation into another project folder?**
   Relocating a Claude session to a different path means copying its
   transcript and `<id>/` side files inside Claude's `projects`
   directory. Today rlord never writes into an agent's storage. The plan
   copies only, never deletes or edits the original.
   Recommendation: yes, copy-only, and only for the "another path"
   options; same-path recreate stays the default and touches nothing.

2. **Should Enter on a session whose folder is gone recreate the worktree
   without asking, when the branch still exists and is free?**
   It is non-destructive, but it is a git write the user didn't
   explicitly ask for, and the removal may have been deliberate.
   Recommendation: no; open the modal with Recreate as the default, so
   it is Enter twice.

3. **When rlord notices a running session's worktree was removed, should
   it do anything beyond marking the row and listing it in `attention`?**
   Alternatives: open the modal unprompted, stop the session, or send
   the overlord a report by itself.
   Recommendation: mark and list only. No unprompted modal (it would
   interrupt typing), no stop (the agent may be mid-turn), no automatic
   overlord turn (the overlord's time is the expensive part).

4. **When the branch is gone too (usually merged and deleted), what is
   the default?**
   The plan's default is a new worktree at the same path, same branch
   name, from the recorded commit or the base, with "its branch is
   merged into main" shown when plain git says so.
   Recommendation: keep that default but let the hint line suggest
   Archive when merged; never archive by default.

5. **Which errors get the modal?**
   The plan's rule: whenever the user asked for something and it didn't
   happen (any failed action from the list), but not hints, successes,
   or errors a form already shows in itself.
   Recommendation: as planned. The alternative (only session start and
   restart failures) is quieter but leaves stop, archive and attach
   failures on the small line.

6. **Should "ask the overlord" send at once, or open the overlord with
   the report typed in for the user to edit first?**
   Recommendation: send at once and land in the overlord (one key, as
   the `y` of the import offer does); the user can add words there.

7. **OpenCode sessions can only be recovered at the same path.** Is that
   acceptable for now, with the refusal saying so?
   Recommendation: yes; it is OpenCode's limit, and same-path recreate
   covers the common case.

8. **Existing sessions get no folder history until their next move** (no
   backfill, following the no-install-migrations rule). The current
   folder is always known; older moves stay in the event log only.
   Recommendation: accept.

## Decisions (the user's answers to G, 2026-12-14)

1. Claude relocation to another path: **yes, copy-only** (transcript
   `<id>.jsonl` and the `<id>/` side directory into the new folder's
   project directory). The original is never deleted or edited.
   Same-path recreate stays the default and touches no agent storage.
2. Enter on a session whose folder is gone (branch exists): **open the
   modal with Recreate preselected** (Enter twice). No silent recreate.
3. A running session whose worktree is removed: **mark the row and list it
   in `attention` only**. No unprompted modal, no stop, no automatic
   overlord message.
4. Branch gone too: the default is **a new worktree at the same path and
   branch name** from the recorded commit or the base; the hint suggests
   Archive when merged; never archive by default.
5. **A modal for any failed user-requested action** (open, restart, stop,
   archive, fork, move...). Hints and successes stay on `status_line`;
   errors a form already shows inline stay there.
6. "Ask the overlord": **send at once** and switch to the overlord.
7. OpenCode: **same-path recovery only**; the refusal says so.
8. **No backfill** of folder history for existing sessions.

Implementation decisions:

- `Db::atomically` joins an outer transaction when one is open (it was
  documented as not re-entrant), so `insert_session`, `set_place` and
  `moves::apply_as` can each be atomic and still nest.
- The branch and commit on the open folder row are refreshed by the
  recheck full pass (about once a minute) while the session runs, not at
  stop: a worktree removed under a running session has no HEAD left to
  read when it stops, and every way a session ends (hook, reconcile,
  user) is covered by one place.
- `attention` reason: `attention.list` gains a `folder_gone` list
  (`{session, name, folder, reason: "folder gone"}`) next to `cant_tell`,
  rather than a queue entry kind: the queue's entries announce and settle,
  which a gone folder doesn't need. `rlord attention` prints it.
- A session made before the history gets its open row at its first
  recheck pass while it runs (`Db::note_folder_head`, `entered_at` NULL)
  or at its first move: that is recording the current folder, not a
  backfill, and it gives a later recovery the commit to start from.
- Recovery lives in its own module, `recover.rs` (the plan's
  `moves::recovery_options` / `plan_recovery`), next to `moves.rs`.
- The recovery target is the row's folder when it is gone, else (Claude)
  the folder its current transcript is filed under when that one is gone
  (rlord missed a move). `session.get` computes `folder_recovery` when
  the row is marked `folder_gone`, or when asked (`recovery: true`, what
  the TUI and `rlord move --recreate` pass after a `folder_gone`
  refusal).
- A worktree removed with `rm` (git still lists it, "prunable") is
  cleared first (`git::clear_missing_worktree`: only that registration,
  no repo-wide prune); `git worktree add` refuses the path otherwise.
- An undo after a failed commit removes the recreated worktree and keeps
  the branch when the branch was there before (`git::worktree_remove`),
  and removes both only when the recovery made the branch
  (`worktree_discard`).
- Options are listed default first, then `main`, `path`, `archive`
  (`path` first when nothing at the same path or the branch's checkout
  applies); `main` isn't listed when it is the `checkout` folder.
- `merged` is plain git (`merge-base --is-ancestor` of the branch, or of
  its last commit when the branch is gone, against the base). No branch
  and no commit known: not claimed.

## Progress

- [x] 1. History table (`0015_session_folders.sql`, `Db::set_place` /
  `note_folder_head` / `folders_of`, `folders` on `session.get`).
- [x] 2. Gone annotation (`moves::annotate_folders` in `annotate_status`,
  `folder:gone` as `SessionQuery::folder_gone`, recheck's
  `folder_gone` / `folder_back`, `attention.list`'s `folder_gone` list,
  `folder_gone` on `list_sessions` rows).
- [x] 3. Typed errors (`rpc::Coded`, `data` on the wire error,
  `client_call` hands it back; `folder_gone` from `missing_folder`,
  `Restart::Gone` and `plan_move`'s filed-under-gone refusals).
- [x] 4. Recovery options and same-path recovery (`recover.rs`:
  `target`, `recovery`, `options`, `plan`, `commit`, `undo`;
  `session.move {how}`; `session.get`'s `folder_recovery`;
  `rlord move --recreate / --main / --restart`; `rlord restart` prints the
  recovery commands on a `folder_gone` refusal).
- [x] 5. Relocation to another path (`claude::relocate`, the transcript
  source and read position carried; Codex's `-c tui.resume_cwd="current"`
  on a restart whose thread was started in another folder
  (`moves::codex_elsewhere`, looked up before the DB lock); OpenCode's
  refusal). Steps 4 and 5 are one commit: they share `recover.rs`.

- [x] 6. The notice component (`tui/src/notice.rs`: `Mode::Notice`, the
  queue `App::notices` opened by `poll_notices` once the mode is
  `Normal`, "(1 of 3)", `call_for` / `fail` / `notify`, Esc / `q` /
  click outside, keycaps and action lines clickable, Quit not trapped).
- [x] 7. The folder-gone modal (`folder_notice` from `folder_recovery`,
  keys `r` Recreate, `b` its branch's checkout, `h` main checkout,
  `m` Move… (a folder prompt, `Mode::MovePath`), `x` Archive (the
  archive confirmation); Enter on a stopped row marked `folder_gone`
  opens it without a restart; a refused restart opens it; a recovery runs
  off the UI thread, then the loop restarts and attaches
  (`attach_after`); a failed one is a second notice). Steps 6 and 7 are
  one commit (one module).

- [x] 8. Ask the overlord (`overlord.report_error`,
  `ask::format_error_report`: the error clipped to 1,000 characters, the
  session's agent/status/branch/repo, the gone folder with its options,
  up to three earlier folders; `o` sends at once and lands in the
  overlord; a failed send brings the notice back with `not sent: …`; no
  `o` when the overlord is what failed).
- [x] 9. Overlord surface (`move_session` takes `how` and `restart`;
  `list_sessions` rows carry `folder_gone` and the query takes
  `folder:gone`; `get_session` describes `folders` and
  `folder_recovery`; `attention`'s `folder_gone`; `overlord.md`: two
  routing rows plus the plain-repoint row reworded, the `move_session`
  paragraph, the `attention` line, an `[rlord error report]` section; a
  test that every request header rlord sends is in `overlord.md`).
  Classification unchanged (`move_session` mutating, not pre-approved,
  not hidden, no worker wording).
- [x] 10. UI shots and docs. `notice-plain` (`:resume after limit` on a
  session that isn't limited: always refused) and `notice-folder` (one
  more made-up session, set up by `ui_shots.rs`'s `GONE_SESSION` glue
  rather than `demo.sh`, so the docs screenshots that also use the demo
  don't change). The list marks a gone folder `(gone)` in the warning
  colour; the details say `gone · enter to recover` (`stop it to
  recover` while it runs). `docs/guide.md` ("When a session's folder is
  gone", "When something fails"), `docs/architecture.md` (the per-agent
  table's new column, folder history, the gone annotation, recovery, the
  copy rule, `session_folders` in "State model", typed errors / the
  notice / the test guard in "Failure model", `move_session` in the MCP
  section), `moves.rs`' module comment, a `folder_recovery` example in
  `CLAUDE.md`.
- [x] 11. (Partly.) 1.27.0 with `Cargo.lock`; fmt, clippy `-D warnings`,
  `cargo test --workspace` and `cargo xtask ui-shots` pass. Not done
  (the user's go-ahead first): the PR, `/code-review`, the Dependabot
  subagent, publishing the shots page, and reconciling this doc (most of
  it is already promoted into `docs/architecture.md` and `docs/guide.md`;
  what's left is to `git rm` this file and keep a residue with the owed
  items below).

### Review round 1 (PR #111)

All ten findings fixed:

1. Enter on a stopped gone-folder row restarts first again
   (`App::resume_for_attach`): a Claude conversation filed under another
   folder that is there is followed as before; only a `folder_gone`
   refusal opens the dialog. `recover::target` now looks at the
   conversation too, and a new option `conversation` (follow it, the
   record only, `why: moved`) is the default when it applies.
2. `rlord move <s> <path>` sends no `how`; the daemon decides
   (`recover::path_is_recovery`, `Daemon::route_move`): the plain
   repoint when the conversation is filed under the path already (or
   there is none), a recovery only when it must follow. The CLI and
   `move_session` go through the same code.
3. Branch and commit are also recorded at every stop while the folder
   is there (`recheck::note_head`: `session.stop` / `archive`,
   `SessionEnd`, the recheck's and discover's and OpenCode's dead-pane
   stops).
4. Recoveries, error reports and options in flight are lists; every
   answer is handled.
5. The folder pass runs inside `catch_unwind`; git reads use
   `latest::run` with a 2 s limit; a pass stops looking after 15 s (the
   rest wait for the next pass).
6. `rlord move --restart` restarts also when the session was there
   already (`restart_after_move`).
7. A side file at the destination is replaced only when smaller and no
   newer; otherwise kept.
8. `folder_recovery` only when asked: `recovery: true` (TUI, CLI), or
   `"if_gone"` for a marked row (the overlord's `get_session`).
9. The folder dialog opens at once ("working out the ways back…") and
   its options come over `spawn_call` (`poll_options`), filling it open
   or queued; Enter waits for them.
10. Doc comments of `plan_move` / `plan_recovery` straightened
    (`recovery_read` shared); the duplicate header in `claude.rs` gone.

### Review round 2 (PR #111)

All ten findings fixed:

1. Blocker: `save_transcript_cursors`, `prune_transcript_cursors` and
   `clear_transcript_cursors` opened their own `unchecked_transaction`,
   so a Claude recovery that carried a read position failed inside
   `commit`'s `atomically`. All three now go through `atomically`
   (nesting-aware); `Db` has no other `unchecked_transaction` but
   `atomically`'s own. Every `atomically` block of this PR checked:
   only single statements and nesting-aware methods inside. Tests: the
   recovery test now seeds a cursor and runs a `main` recovery end to
   end; `cursor_writes_nest_inside_atomically` (core).
2. Recovered sessions: only the last is attached, the others
   restarted, and only with the list in front (`take_attach_after`).
3. `recovery: "if_gone"` uses the restart's own test
   (`recover::target`): a Claude conversation filed under a gone folder
   counts. `claude::config_dir()` now resolves to the test binary's
   scratch root when `CLAUDE_CONFIG_DIR` is unset (tests never read
   `~/.claude`), which the daemon-level test relies on.
4. A folder notice's report keeps `code: folder_gone` (and the
   refusal's data), with the options added.
5. The folder pass runs after the pane pass, round robin from where the
   last one stopped.
6. Stop-time git (`note_head_of`) runs on its own thread after the
   answer.
7. Git skipped when the checkout's `logs/HEAD` (else `HEAD`) mtime
   hasn't changed since the last read.
8. Any repoint (`apply_as`) clears kv `folder_gone:<id>`.
9. `claude::relocate` says whether it copied (`Relocated`); a kept copy
   keeps its own read position.
10. `~` / `~/…` through `config::expand_tilde` / `contract_tilde`; the
    two `short()` copies are gone.

Status-line sites, after the change (`grep -n "status_line\s*="
crates/tui/src`, 78 sites): made notices through `call_for` / `notify`:
`action()` (stop, restart, archive, unarchive), pin, rename, group
rename, describe, notes (and `{why}; notes not saved`), attach (the
overlord's `overlord.ensure`, the restart, `switch_client`, `attach
failed`), `switch_overlord`, `limits.resume` (and `not scheduled` /
`not cancelled`), `set_usage`, the launcher's summarize (and `no
summary`), `overlord.continue`, `couldn't open the overlord`
(`poll_landing`), and one site the plan didn't name: the favourite
groups' reorder (`tag.order`, `groups.rs`). Notices about the overlord
itself (`overlord.ensure`, `switch_overlord`, the landing) have no `o`.
Left on the status line by the rule: forms' sends (`newform`,
`forkform`, `setupform`, `importoffer`: they reopen with the error),
`keyscreen`'s `config.reload` (the key screen shows its own result
line), `setupform`'s `limits.auto_resume` (inside a form), and every
success, progress and hint line.

### Incident and guard (during step 6)

A first draft of a notice test called `App::switch_overlord("codex")`.
`try_switch_overlord` uses `client_call(&paths::socket_path(), …)`
directly (not the tests' `TestRpc`), and in a test binary of another
crate than `rlord-core` `paths::socket_path()` was the user's real
`~/.local/share/robot-overlord/run/daemon.sock`: the test switched the
user's live active overlord from Claude to Codex (no overlord was
created; the user switches it back). The test was rewritten not to call
it, and a hard guard added as its own commit:

- `paths::data_dir()` / `runtime_dir()` in a cargo test binary
  (`tmux::in_test_binary`, the same detection as the scratch tmux
  socket) resolve to `<temp>/rlord-test-<pid>/…`, whatever
  `XDG_DATA_HOME`, `XDG_RUNTIME_DIR` or `HOME` say;
- `client_call` refuses a socket under the user's rlord folders
  (`paths::is_real_path`) in a test binary;
- tests: `paths::guard_tests::a_test_never_resolves_the_users_rlord`,
  `a_test_never_calls_the_users_daemon` (daemon).

`paths::config_path()` gets the same guard: in a test binary it is
under the scratch root, never the user's `~/.config`.

### Live checks (step 5)

- **Claude: done, passes.** Claude Code 2.1.347, scratch
  `CLAUDE_CONFIG_DIR` (onboarding and folder trust pre-set in its
  `.claude.json`), `DISABLE_AUTOUPDATER=1`, scratch tmux socket, no
  prompt sent. A transcript filed under folder B's slug whose lines all
  name folder A as `cwd`: `claude --resume <id>` started in B loaded the
  conversation (both turns shown) and appended to that same file. The
  scratch config isn't logged in, so no prompt went through, which the
  check didn't need. `~/.local/bin/claude` unchanged before and after.
- **Codex: owed.** codex-cli 0.169.0 with a scratch `CODEX_HOME` stops
  at its sign-in screen before reaching the resume, and signing a scratch
  home in would mean copying credentials. Still to check with the real
  Codex home: `codex resume <id> -c tui.resume_cwd="current"` run in
  another folder than the thread's starts there without asking. Until
  then the flag is passed only when the folders differ (as forks already
  pass it, where it was checked on 0.169.0), and a resume on Codex's
  shared server (`codex_daemon.rs`) after a relocation is unchecked.
