**Status:** in progress

# Sessions that change folder

Built on branch `fix/session-folder-moves` (1.19.0), pushed, no PR yet.
What lasts is promoted into `docs/architecture.md` ("Sessions that
change folder", "Stale statuses re-checked", "Failure model") and
`docs/guide.md`. Left before shipping: review, the live checks (L1), and
reconciling this file (see Owed).

## The bug

A Claude session launched in worktree A made worktree B, moved itself
there and kept working; A was deleted. rlord's row (`project_path`,
`workspace_path`, `branch`) still said A. A restart then:

1. ran `tmux respawn-pane -c A`; A is gone, so tmux started the pane in
   a fallback folder;
2. chose `--session-id` over `--resume`, because
   `claude::resume_argv` (`core/src/agents/claude.rs:95`) only looks for
   the transcript under A's slug. Claude files a transcript under the
   slug of its project folder, and had moved it to B's;
3. so Claude opened an empty conversation, and the pane later died while
   the row still read `starting`.

Nothing in rlord ever writes `project_path` after the session is
created (there is no setter in `core/src/db.rs`).

## Decisions

1. **A session's folder is where its agent files the conversation**, not
   where its shell is. For Claude that is the project folder its
   transcript sits under. rlord follows it from two plain-code signals:
   the hooks (cheap, while it runs) and a look on disk (at restart).
2. **A restart never opens an empty conversation when a transcript
   exists**, and never starts any agent in a folder that is gone. It
   repoints, or refuses with an error that says what to do.
3. **`rlord move <session> [path]`** and the overlord's `move_session`
   repoint by hand. They change rlord's record only; rlord never moves
   or copies files in an agent's own storage.
4. **A pane that dies while `starting` shows as `error`**, within
   seconds. Stored status stays `stopped` (so Enter still restarts it);
   `error` is the shown status, like `limited`.
5. Overlords are never repointed (hook, restart or `move`): their folder
   is rlord's.
6. No fix-up for sessions already damaged: the user runs
   `rlord move <session>` on them (the standing "no install migrations"
   decision).
7. **Q1 decided (parent session):** folder there, no transcript anywhere:
   start a new conversation under the same id (today's behaviour), and
   say so in the `restarted` event (`conversation: "none on disk: …"`).
8. **Q2 decided:** recreating a removed worktree at restart is a
   follow-up, not in this effort (Owed).
9. **Q3 decided:** Codex and OpenCode only get the missing-folder refusal
   at restart. No move-following, no Codex `move`, no live check L2.
   Following and `move` are Claude-only: `session.move` refuses any other
   agent with a message saying so. Step 9 (Codex `tui.resume_cwd` on
   resume) is dropped.
10. **Q4 decided:** version `1.19.0`.

## As built: deviations from the plan

- `moves::Restart` has a fourth case, `NoConversation` (folder there,
  nothing on disk), so the restart can say so in its event (Q1).
- `workspace_path` on a repoint is the linked worktree's top
  (`git::repo_root`), not the folder itself: they're the same after an
  `EnterWorktree`, and the top is right when the folder is a subfolder.
- `find_conversation` tries the stored transcript first, then the others
  newest first, and takes the first whose folder can be read (one with
  no matching `cwd` is skipped rather than ending the look).
- `restart_place` and `from_hook` skip overlords themselves too (not only
  their callers), so the guard is testable.
- `recheck::pass` and `stop` take a `Reports` function (tests pass their
  own; they never call tmux). A fast pass leaves the counts of sessions
  it doesn't look at alone.
- The test `opencode_and_daemon_codex_sessions_are_not_moved` became
  `only_claude_sessions_are_moved` (Q3). The Whose::Other hook test uses
  a Codex session (a Claude hook is never `Other`: Claude mints ids, so
  another id is adopted; `from_hook` already drops a hook whose
  `session_id` isn't the bound one).
- `status:error` is taken out of the DB query like `limited` (it isn't
  stored).

## Per agent

| | Bound to a folder by | What a move is | Signal rlord already gets | Scope |
|---|---|---|---|---|
| Claude Code | transcript at `<config>/projects/<slug of project folder>/<id>.jsonl`; `--resume <id>` looks under the slug of the folder it runs in | the agent enters another worktree (its `EnterWorktree`): same id, transcript now under the new slug | every hook payload has `cwd` and `transcript_path` (both already in `HOOK_FIELDS`, `daemon/src/lib.rs:1171`); `transcripts.source_path` is updated from it | follow by hook; find on disk at restart; `move` |
| Codex | thread id; rollout under `~/.codex/sessions/<date>/`, not by folder. The thread records its folder (`threads.cwd`, the rollout). `codex resume <id>` from another folder asks "Working directory" and holds the pane unless `tui.resume_cwd` is set (`codex::FORK_CWD`) | none of its own: a Codex session does not change its folder | hook `cwd`; `codex::rollout_cwd` | refuse a restart in a missing folder; `move` (see Q3). No following |
| OpenCode | its session row's `directory`, set when its server creates the session; a fork gets its parent's folder (`Agent::forks_elsewhere` is false) | not possible from outside OpenCode | `opencode::directory(db, id)` | refuse a restart in a missing folder; `move` refused once OpenCode has the session. No following |

Out of scope: following Codex or OpenCode; Codex daemon-mode sessions
(`move` refused); recreating a deleted worktree (import can already do
it, see Owed); moving transcript files; warning before a restart that
kills background agents and shells (only `remote_control` asks today).

## What counts as a move (Claude)

A hook of the session's own conversation whose `transcript_path` sits in
a project directory whose name is not the slug of the session's
`project_path`.

- A `cd` into a subfolder, or a visit to another repo, changes `cwd`
  but not where Claude files the transcript: no move. `cwd` alone is
  never the test.
- The new folder is the nearest ancestor of the hook's `cwd` (itself
  included, resolved) whose `claude::project_slug` equals the
  transcript's directory name. The slug is lossy, so it can't be turned
  back into a path; `cwd` gives the candidates.
- No ancestor matches (the shell is elsewhere right now), or the folder
  is not a directory: nothing changes. A later hook or the restart look
  settles it.
- Why this rule: it is exactly what `--resume` needs, it is a string
  comparison on the hot path, and it cannot be fooled by the shell.

Skipped for: overlords, another conversation in the pane
(`Whose::Other`), a hook from outside the pane (`foreign_hook`), replayed
(spooled) hooks, and the tool and notification events that return early.
So a move lands on the next `SessionStart`, `UserPromptSubmit`, `Stop` or
`StopFailure`. A restart before that is covered by the look on disk.

A repoint writes `project_path`, `repo_path` (`git::main_repo_root`),
`branch` (`git::checked_out_branch`) and `workspace_path` (the folder
when it is a linked worktree, `git::repo_root != main_repo_root`; else
NULL), and logs a `moved` event `{from, to, by: hook|restart|user|overlord}`.

## Restart

In `methods::session_restart`, after the archived check and before
anything is written, for every session but an overlord:

Claude with a bound id (`moves::restart_place`):

1. The transcript is under the row's folder and the folder is a
   directory: as today.
2. Else look for `<id>.jsonl`: the stored `transcripts.source_path` if
   that file exists and is named for this id, then every directory of
   `<config>/projects` (one `read_dir`, one stat each; no file is read).
   Several found: the stored one, else the newest written.
3. Found: its folder is a `cwd` in the transcript whose slug is its
   directory's name (the rule import already uses: head and tail, then
   `import::cwd_anywhere`). The folder is a directory: repoint
   (`by: restart`) and resume there. It is gone: refuse:
   `<name>'s conversation is filed under <folder>, which is gone. Put
   the folder back (a removed worktree: git worktree add <folder>
   <branch>) and restart.`
4. Not found anywhere, folder there: start under the same id as today
   (the conversation was never written, or Claude cleaned it up). See Q1.
5. Not found, folder gone: refuse:
   `<name>'s folder <path> is gone and it has no conversation on disk:
   rlord move <name> <path>, or archive it.`

Every agent: a `project_path` that is not a directory refuses the
restart (tmux would otherwise start it somewhere else). Codex and
OpenCode get only this.

Runs under the DB lock, like the checks already there
(`opencode::exists`, the transcript stat): the slow part runs only when
the transcript is not where the row says.

Interactions:

- **Forks.** A fork is its own session with its own id and folder; it
  follows its own transcript. A parent that moved is forked from its new
  folder (`fork.rs` reads `parent.project_path`). A fork still pending
  (`fork::pending`: its conversation never made) is not looked up; it
  re-forks as today. The fork's `fork::folder_key` kv is left alone.
- **Worktree sessions.** `workspace_path` follows the new folder as
  above. rlord never deletes the old worktree.
- **Overlords.** Skipped entirely; `overlord::refresh_if_overlord`
  already rebuilds the folder.
- **Archived.** Restart is refused as today. `move` is allowed (a record
  only). Hooks don't arrive for them.

## Dead pane after a start

Today `recheck.rs` stops a Claude session whose pane is dead on two
looks 60 s apart, so a start that fails reads `starting` for up to two
minutes, then `stopped` with no reason. `Status::Error` exists but
nothing sets it, and about 25 places read `!= Stopped` as "running"
(`ui::goto`'s `needs_start`, `fork.rs:517`, `overlord.rs:576`, …), so
storing `error` would break restarts.

- `discover::stop_from_pane` (the one stop used by `recheck`, `discover`
  and `opencode.rs`): when the session it stops is `Starting`, it still
  stores `stopped`, but logs `start_failed` instead of `session_end` and
  sets kv `start_failed:<id>` = `{at, exit, text}`. `exit` and `text`
  (the pane's last lines, clipped to 400 chars) come from a new
  `tmux::dead_pane_report`, read by each caller before the DB lock.
- `Db::set_status(.., Starting, ..)` deletes the key (next to
  `overlay_end_key`). `delete_session` already drops every `…:<id>` key.
- `recheck` gets a fast lane: it wakes every 3 s; a pass over only the
  `starting` sessions when there are any (one `list-panes -a`), the full
  pass every 20th wake. The two-looks rule is unchanged, so a failed
  start shows in about 6 s.
- Shown: `annotate_status` adds `start_error` to rows that have the key
  and are stored `stopped`; `shown_status` returns `error` for them,
  first in its precedence. The list, `rlord ls`, `get_session` and the
  overlord go by `shown_status` already. The details card and
  `rlord show` print `text`.

## `rlord move`

- CLI: `rlord move <session> [path]`. With a path: repoint there (made
  absolute by the CLI). Without: find the conversation on disk and
  repoint to its folder (`restart_place`'s steps 2 and 3). Prints
  `moved <name>: <from> → <to> (branch <b>)` and whether a conversation
  is there.
- Daemon: `session.move {ref, path?, by?}` → `moves::session_move`.
  Takes the session lock (add it to the list at `lib.rs:555`). Mutating.
- Validation, in order:
  - overlord: refused (`refuse_overlord(&s, "moved")`);
  - the path is absolute and a directory; stored resolved;
  - Codex on its background server, or OpenCode once it has the session
    (`opencode::exists` is not `Some(false)`): refused, with why;
  - Claude with a bound id: the transcript is under the path's slug →
    yes. It is filed elsewhere → refused, naming that folder
    (`its conversation is filed under <F>: rlord move <name> <F>`). It
    is nowhere → yes, and the answer says `conversation: "none"` (the
    next start is a new conversation under the same id);
  - a session that is running: only the first Claude case (a
    correction); otherwise `stop it first`.
- MCP: `move_session {session, path?}`, in `MUTATING`, calling
  `session.move` with `by: "overlord"`. Description: "Repoint a session
  at the folder its conversation lives in. rlord follows a Claude
  session that changes worktree by itself; use this when a restart was
  refused because the folder is gone, or the user says a session lives
  elsewhere. Without `path`, rlord finds the conversation on disk.
  Changes rlord's record only."
- `overlord.md`: one routing row ("a restart refused because its folder
  is gone", "X is in another worktree now" → `move_session`, then
  restart if asked), one tool bullet, and one line under "How to
  behave": never move a session the user didn't mention. No agent
  syntax; parameters stay in the schema.

## Implementation steps

1. `core/src/db.rs`: `Db::set_place(id, project_path, repo_path,
   workspace_path, branch)`; `pub fn start_failed_key(id)`
   (`start_failed:<id>`); delete it in `set_status` on `Starting`.
2. `core/src/agents/claude.rs`:
   - `transcripts_of_id_in(projects: &Path, id) -> Vec<(SystemTime, PathBuf)>`;
   - `folder_for(cwd: &str, slug: &str) -> Option<String>` (the ancestor
     walk);
   - leave `resume_argv` as it is: after a repoint its check passes.
3. `core/src/import.rs`: pull the folder rule out of `candidate`
   (`:302`-`:319`) into `pub fn claude_folder_of(transcript: &Path) ->
   Option<String>` and call it from `candidate`.
4. `core/src/tmux.rs`: `dead_pane_report(session) -> Option<(Option<i32>,
   String)>` (`#{pane_dead_status}`, `capture-pane`), with a pure
   `clip_report(text)`.
5. New `daemon/src/moves.rs`:
   - `struct Place {project_path, repo_path, workspace_path, branch}`,
     `place_of(folder) -> Place` (git);
   - `from_hook(s: &Session, payload: &Value) -> Option<String>` (pure
     but for one `canonicalize`);
   - `enum Restart {AsIs, Moved(Place), Refuse(String)}` and
     `restart_place(projects: &Path, s, stored: Option<&str>) -> Restart`;
   - `apply(db, s, &Place, by)` (`set_place` + `moved` event);
   - `session_move(db, params)`.
6. `daemon/src/lib.rs` `Daemon::call`: before the DB lock, for
   `hook.emit` with agent `claude` and event `SessionStart |
   UserPromptSubmit | Stop | StopFailure`, resolve the session, call
   `moves::from_hook`, and on `Some` compute `place_of`; pass it to
   `methods::hook_emit_turn` as a new `moved: Option<Place>` argument.
   Add `"session.move"` to the dispatch and to the session-lock list.
7. `daemon/src/methods.rs` `hook_emit_in`: in the block that calls
   `upsert_transcript_source` (`whose != Whose::Other`), apply `moved`
   if the row's `project_path` is still the one read and the role is not
   an overlord. `hook_replay` and the test helpers pass `None`.
8. `methods::session_restart` (`:1261`): after the archived check, skip
   for overlords and pending forks, call `moves::restart_place`; on
   `Moved` apply and re-read `s`; on `Refuse` bail. Then the all-agent
   folder check.
9. Codex: in `Agent::resume`, add `-c tui.resume_cwd="current"` when
   `codex::rollout_cwd` of the bound thread differs from `project`
   (only after live check L2; else `session_move` refuses a bound Codex
   session).
10. `daemon/src/discover.rs` `stop_from_pane(db, s, report)`: the
    `Starting` branch. Callers (`recheck::stop`, `discover::pane_gone`,
    `opencode.rs:277`) read `tmux::dead_pane_report` first when the
    session is `Starting`.
11. `daemon/src/recheck.rs`: the fast lane (`start`, and `pass` takes
    `only_starting: bool`).
12. `daemon/src/lib.rs`: `start_error` in `annotate_status`;
    `shown_status`; `shown_status_matches` lets `status:error` match the
    shown status.
13. `daemon/src/mcp.rs`: `move_session` in `tools()`, `call`, `MUTATING`.
    `daemon/src/overlord.md` as above.
14. `rlord/src/main.rs`: `Command::Move { r#ref, path: Option<PathBuf> }`
    and its arm; `rlord show` prints `start_error`.
15. `tui`: the details card shows `start_error.text`
    (`tui/src/statustext.rs` wording: "it failed to start").
16. Docs, version bump (new command and tool: minor, `1.19.0`),
    `Cargo.lock`.

## Tests

All on temp dirs and in-memory DBs. Functions that read agent storage
take the directory as an argument (`*_in`, `projects: &Path`); tests
never set `CLAUDE_CONFIG_DIR`, read `~/.claude`, `~/.codex` or
OpenCode's DB, open the daemon socket, call a model, or run tmux
(`recheck` tests pass their own `Panes`; `stop_from_pane` takes the
report as a value).

`core/src/agents/claude.rs`
- `a_transcript_is_found_under_any_project_folder`: two slugs hold the
  id; both returned with their times; another id's file is not.
- `the_folder_is_the_ancestor_whose_slug_matches`: `cwd` `/r/.worktrees/b/src`
  with slug of `/r/.worktrees/b` → that folder; no match → `None`.

`core/src/import.rs`
- `a_transcripts_folder_is_the_cwd_matching_its_directory`: the
  extracted `claude_folder_of` (existing import tests still pass).

`daemon/src/moves.rs`
- `a_cd_into_a_subfolder_is_not_a_move`: transcript under the row's
  slug, `cwd` deeper → `None`.
- `a_visit_to_another_repo_is_not_a_move`: `cwd` elsewhere, transcript
  unchanged → `None`.
- `a_transcript_under_another_folder_is_a_move`: → `Some(B)`.
- `a_move_waits_when_the_shell_is_elsewhere`: transcript under B's
  slug, `cwd` in an unrelated folder → `None`.
- `a_restart_finds_the_conversation_where_claude_filed_it`: row at a
  deleted A, transcript under B's slug with `cwd` B → `Moved(B)`.
- `a_restart_refuses_when_the_conversations_folder_is_gone`: transcript
  found, its folder missing → `Refuse`, message names the folder.
- `a_restart_refuses_a_missing_folder_with_no_conversation`.
- `a_never_written_conversation_starts_as_before`: folder there, no
  transcript → `AsIs`.
- `the_stored_transcript_wins_over_a_newer_copy`.
- `a_place_reads_repo_branch_and_worktree`: temp repo with a linked
  worktree (as `fork.rs` tests build one).
- `move_checks_the_path_and_the_conversation`: missing path, a file,
  conversation filed elsewhere (refused, names it), conversation under
  the path (moved, `moved` event with `by`), none anywhere (moved,
  `conversation: "none"`).
- `the_overlord_is_never_moved`: `session_move` refused; `from_hook`
  result not applied; `restart_place` not consulted.
- `a_running_session_moves_only_to_where_its_conversation_is`.
- `opencode_and_daemon_codex_sessions_are_not_moved`.

`daemon/src/lib.rs` (hook tests, via the `hook_emit_with` helper)
- `a_hook_from_a_new_worktree_repoints_the_session`: `Stop` with B's
  `transcript_path` and a `Place` → row at B, `moved` event `by: hook`.
- `another_conversations_hook_never_repoints`: `Whose::Other`.
- `a_replayed_hook_never_repoints`.

`daemon/src/discover.rs`, `recheck.rs`
- `a_pane_that_dies_while_starting_is_a_failed_start`: `stop_from_pane`
  on a `Starting` row → stored `stopped`, `start_failed` event, kv set
  with the report.
- `a_pane_that_dies_later_is_just_stopped`: `Idle` row → `session_end`,
  no kv.
- `a_start_clears_the_failed_start` (`core/src/db.rs`).
- `the_fast_lane_looks_only_at_starting_sessions`: a fast pass with one
  starting and one idle dead pane counts a look only for the first.

`daemon/src/lib.rs`
- `a_failed_start_shows_as_error`: `shown_status` and the
  `status:error` filter.

`daemon/src/mcp.rs`: the existing classification and "every tool is in
`overlord.md`" tests cover `move_session`.

`core/src/tmux.rs`: `a_dead_panes_report_is_clipped` (`clip_report`).

## Docs

- `docs/architecture.md`: "Agent adapter contract" (identity: a Claude
  session's folder follows its transcript; the per-agent table above,
  short); "Stale statuses re-checked" (fast lane, `start_failed`, shown
  `error`); "Failure model" (a missing folder refuses the restart; no
  empty conversation); the MCP tool list and CLI list (`move_session`,
  `rlord move`); "Forking a session" (a moved parent).
- `docs/guide.md`: `rlord move`; what `error` means and that Enter
  restarts it.
- `crates/daemon/src/overlord.md`.
- `README.md` only if it lists commands.
- This file is reconciled and removed by the PR that ships the fix.

## Risks

- Claude's storage layout is internal. Everything here reads it and
  degrades to today's behaviour or a refusal; nothing writes it.
- L1 (unverified): that hooks after `EnterWorktree` name the transcript
  under the new slug. The report says the sub-agent records already did.
  If they don't, following by hook does nothing and the restart look
  still fixes the bug.
- Two transcripts with one id (a session damaged by this bug has an
  empty one under the fallback folder's slug, which may be both the
  stored one and the newest): the automatic choice can be wrong there.
  `rlord move <session> <path>` names the right one.
- A refused restart is new: a session that used to come up (in the
  wrong place) now stays stopped with an error. Intended.
- Lossy slugs: two folders can share one (`/a/b-c`, `/a/b/c`). The
  folder comes from a `cwd`, and an existing directory is preferred.
- The fast lane adds one DB read every 3 s (as `discover` does) and a
  `list-panes` only while something is starting.
- A user who quits an agent before its first hook sees `error`, not
  `stopped`.
- A pending fork whose parent moved to another repo fails to re-fork;
  it now shows as a failed start instead of failing silently.

## Open questions

- **Q1 (user).** Folder is there, the session had a conversation
  (it has message times), but no transcript is on disk anywhere (Claude
  cleans old ones up). Plan: start a new conversation under the same id,
  as today, and say so in the `restarted` event. Alternative: refuse and
  require an explicit fresh start. Which?
- **Q2 (user).** A conversation filed under a folder that is gone is
  refused, with the `git worktree add` line to bring it back. Should
  restart offer to recreate the worktree itself (import's `recreatable`
  check already knows when it can)? Planned as a follow-up, not here.
- **Q3 (user).** Codex `move` depends on live check L2
  (`tui.resume_cwd="current"` on `codex resume`, verified so far only
  for `codex fork`, 0.169.0). Do the check in this effort, or ship
  `move` as Claude-only first?
- **Q4 (user).** Version: `1.19.0` (new command and tool) or `1.18.4`
  (a fix)?
- L1 and L2 need a real agent run, so they need the user's go-ahead;
  they are not tests.

## Owed

- Reconcile this file at the PR that ships it: the docs are promoted
  already; `git rm` it and keep a residue in `docs/working-archive/` with
  the items below.
- L1 (live, needs the user's go-ahead): hooks after `EnterWorktree` name
  the transcript under the new slug. If not, the restart look still
  repoints.
- Recreating a removed worktree at restart (Q2).
- Following Codex and OpenCode, if either grows a way to change folder.
- Asking before a restart that would kill background agents or shells
  (the incident lost one agent and three shells).
