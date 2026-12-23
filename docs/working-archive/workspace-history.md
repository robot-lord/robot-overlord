# Workspace history: residue

The effort (PR #119, 1.33.0) is reconciled into `docs/architecture.md`
("Sessions that change folder": places worked in, the per-agent table,
recovery over the history, the automatic recovery at a restart and what
it may take unasked, the place note; the schema block; "MCP server":
`note_workspace` and why it is pre-approved; "Session background"),
`docs/guide.md` ("When a session's folder is gone"),
`crates/daemon/src/overlord.md` and `CLAUDE.md` (the one pre-approved
write). The user's decisions (pre-approve `note_workspace`; automatic
recovery always on; the last place worked in before recreating the old
path; OpenCode limited to its folder and branch) are in those docs.

## Owed

- **Live check, Codex `workdir`**: whether Codex's `PostToolUse` payload
  carries the shell call's `tool_input.workdir`. Not checked (it needs
  rlord's hooks trusted in the user's Codex config, or a scratch
  `CODEX_HOME` with their credentials). Built for both outcomes: without
  it, Codex places are its thread's `cwd` plus `note_workspace`.
- **Live check, Claude sibling `cd`**: whether Claude's shell stays in a
  sibling worktree outside the project folder after a `cd` once allowed
  (checked only for a worktree inside the project folder, on 2.1.353).
- **Test, OpenCode `Ended`**: no direct test that OpenCode's turn end
  queues a look (`opencode::on_signal` needs its server); one line next
  to `apply`.
- **Test, Codex `resume_cwd` after an automatic recovery** to another
  folder: tests never read a Codex home; it is the existing
  `moves::codex_elsewhere` path.
- **`rlord move --branch`**: `recreate` on a named branch is only in the
  RPC and `move_session`.
- **Folders outside git** are never recorded automatically (decided);
  revisit if sessions in plain folders need recovery.
