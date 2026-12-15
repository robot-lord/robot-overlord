# Session folders: residue

**Status:** shipped (1.27.0, PR #111). How it works now: "Sessions that
change folder", "State model" and "Failure model" in
`docs/architecture.md`; "When a session's folder is gone" and "When
something fails" in `docs/guide.md`. The full plan, the user's decisions
and the review rounds are in git history
(`docs/working/session-folders.md`).

## Owed

- **Codex live check.** codex-cli 0.169.0 with a scratch `CODEX_HOME`
  stops at its sign-in screen. Check, with the real Codex home: `codex
  resume <id> -c tui.resume_cwd="current"` run in another folder than
  the thread's starts there without asking. Also unchecked: a resume on
  Codex's shared server (`codex_daemon.rs`) after a relocation. Until
  then the flag is passed only when the folders differ
  (`moves::codex_elsewhere`).
- **CLI-level move tests.** `rlord move --recreate` / `<path>` /
  `--restart` are covered by the daemon's `recover` tests and pure
  helpers in `main.rs` (`move_params`, `recreate_how`,
  `restart_after_move`), not by a test that drives the CLI against a
  scratch daemon.
- **`recover::target` on every `get_session`.** For a healthy Claude
  session it scans every project directory for the transcript
  (`find_conversation`). Use `restart_place`'s fast path (the stored
  transcript under the row's folder) first.
- **Duplicate reads and git under the session lock.** `route_move` and
  `plan_recovery` each read the row and run `target` / `recovery` (git);
  one read and one look would do, and the git part needn't hold the
  session's lock for the whole plan.
- Smaller, from the plan: a `list_sessions` filter by folder (who lives
  in this worktree before removing it, using `session_folders`); a
  "folders" section in the details pane; OpenCode relocation if OpenCode
  grows a way to change a session's directory; offering to remove stale
  transcript copies (never automatic).
