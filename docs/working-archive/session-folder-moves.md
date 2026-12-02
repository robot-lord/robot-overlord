# Sessions that change folder: residue

**Status:** shipped (1.19.0, PR #97). How it works now: `docs/architecture.md`
and `docs/guide.md`. The full plan is in git history
(`docs/working/session-folder-moves.md`).

Decided by the parent session on the user's behalf: a folder that exists
with no transcript anywhere starts a new conversation under the same id
(stated in the `restarted` event); Codex and OpenCode refuse a missing
folder only; `move` is Claude-only.

## Owed

- Live check L1: Claude's hooks after `EnterWorktree` name the transcript
  under the new folder's slug. If not, the restart look still repoints.
- Recreating a removed worktree at restart (import's `recreatable` check
  already knows when it can); today restart refuses with the
  `git worktree add` line.
- Codex `move`: needs live check L2 (`tui.resume_cwd="current"` on
  `codex resume`, so far verified only for `codex fork`, 0.169.0).
- Following Codex and OpenCode, if either grows a way to change folder.
- Ask before a restart that would kill background agents or shells (the
  incident lost one agent and three shells).
