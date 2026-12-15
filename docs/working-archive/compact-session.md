# Compacting a session (`compact_session`): residue

How it works is in `docs/architecture.md` ("Compacting a session") and
`docs/guide.md` ("A session whose context is nearly full"); the overlord's
rule is in `crates/daemon/src/overlord.md` ("Work streams: send it
back"). The full working doc is in git history
(`docs/working/compact-session.md`, removed 2026-12-15).

## Owed

- **Live checks.** Nothing was run against a real agent; the routes come
  from the installed binaries' schemas and route tables (OpenCode 2.2.7,
  Codex 0.169.0) and Claude's hooks rlord already installs. Check, with
  throwaway sessions:
  - Claude Code: a pasted `/compact` + Enter runs the command, fires
    `PreCompact` and then `SessionStart` with `source: "compact"`, and
    whether it reports a `UserPromptSubmit` for it (rlord marks it as its
    own, `own::Source::Compact`, either way).
  - Codex in its pane: the TUI takes a pasted `/compact` + Enter as the
    command (not as text sent to the model); whether Codex fires
    `SessionStart` with `source: "compact"` (its schema lists it); the
    rollout gets `context_compacted` / `compacted`.
  - Codex daemon mode: `thread/compact/start` from rlord's small client,
    for a thread a TUI client holds, starts the compaction and the TUI
    shows it.
  - OpenCode: `POST /api/session/<id>/compact {delivery: "queue"}`
    answers 200, and the `session.compaction.*` events carry `sessionID`
    at the top of `data`.
- **Mid-turn compaction**: refused today (the overlord sends the work
  with `send_to_session when_idle`). Queuing the compaction itself until
  the turn ends would need an order between it and messages already
  waiting.
- **Codex `PreCompact` / `PostCompact` hooks** aren't installed (new
  entries would need the user to trust them again in `/hooks`). With
  them, a Codex compaction's start would be seen too, and the 2-minute
  "no sign it started" give-up could apply to Codex.
