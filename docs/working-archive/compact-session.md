# Compacting a session (`compact_session`): residue

How it works is in `docs/architecture.md` ("Compacting a session") and
`docs/guide.md` ("A session whose context is nearly full"); the overlord's
rule is in `crates/daemon/src/overlord.md` ("Work streams: send it
back"). The full working doc is in git history
(`docs/working/compact-session.md`, removed 2026-12-15).

## Owed

- **Live checks.** Claude Code is checked (below). Codex and OpenCode
  aren't: the routes come from the installed binaries' schemas and
  route tables (OpenCode 2.2.7, Codex 0.169.0). Check, with throwaway
  sessions:
  - Codex in its pane: the TUI takes `/compact` typed as keys + Enter
    as the command (not as text sent to the model); whether Codex fires
    `SessionStart` with `source: "compact"` (its schema lists it) and
    whether it reports a `UserPromptSubmit` for it (rlord marks it
    briefly, by text only, either way); the rollout gets
    `context_compacted` / `compacted`; how long a real compaction takes
    against the 3-minute give-up.
  - Codex daemon mode: `thread/compact/start` from rlord's small client,
    for a thread a TUI client holds, starts the compaction and the TUI
    shows it.
  - OpenCode: `POST /api/session/<id>/compact {delivery: "queue"}`
    answers 200, and the `session.compaction.*` events carry `sessionID`
    at the top of `data`.
  - Through rlord end to end (a real `rlord compact` on a scratch Claude
    session): only the pieces were checked live, by hand, below.
- **Claude Code live check (2026-12-15, Claude Code 2.1.348).** Run
  directly in a scratch tmux server, one `say hi` each, then `/compact`
  + Enter: typed as keys (`send-keys -l`, as rlord now types it) and,
  in a second run, as a bracketed paste. Both ran the compaction. Hooks
  (logged by a scratch `--settings` file): `SessionStart startup`,
  `UserPromptSubmit` for `say hi` only (none for `/compact`),
  `PreCompact trigger: manual`, `SessionStart source: compact`,
  `PostCompact trigger: manual`. Transcript: a
  `"subtype":"compact_boundary"` line, an `"isCompactSummary":true`
  line, and a `<command-name>/compact</command-name>` user line (which
  `human_prompt` skips).
- **Claude's give-ups after `PreCompact`** (a later prompt, `Stop` or
  `StopFailure`; the screen back at its prompt without "Compacting
  conversation" for 30s) are built from the 2.1.348 check above, not
  checked against a real cancelled (Esc) or failed compaction. Whether
  Claude fires `Stop` after a successful `/compact`, before
  `SessionStart compact`, isn't known: if it does, a good compaction is
  logged `compact_failed` (messages go either way).
- **OpenCode's `reason`** on `session.compaction.*` (`"auto"` /
  `"manual"`) comes from the 2.2.7 binary's schema, not a live event.
- **Review follow-ups (PR #113), not done:**
  - Decide compact-vs-send in code: `send_to_session` could compact
    first by itself when the session is at "your turn" at 70% or more,
    instead of the overlord choosing `compact_session` (overlord.md's
    rule today).
  - A shared `send::part_from(params)` helper: `compact`'s `then` +
    `context` part is built and length-checked by hand, as `send` does
    for its message.
  - Redundant checks and round trips under the session lock: `not_now`
    runs twice (before and under the lock), and the `How::Look` pass
    repeats what the typed route's own `type_checked` checks right
    after (a second capture, `busy_for_send`'s Codex socket call, the
    pane-pid read). Trim once it is clear which can go.
- **Mid-turn compaction**: refused today (the overlord sends the work
  with `send_to_session when_idle`). Queuing the compaction itself until
  the turn ends would need an order between it and messages already
  waiting.
- **Codex `PreCompact` / `PostCompact` hooks** aren't installed (new
  entries would need the user to trust them again in `/hooks`). With
  them, a Codex compaction's start would be seen too, and the 2-minute
  "no sign it started" give-up could replace Codex's 3-minute
  "not seen finished" one.

### From the last review pass (PR #113 at f01787e, merged with these open)

- The `How::Look` pre-check doesn't refuse a Claude session already
  compacting from a user-typed `/compact` (no `UserPromptSubmit`, status
  stays Idle). Consult `claude::compacting_shown` there.
- `moved_on` ends a compaction on a late `Stop` from the previous turn;
  `compact()` has no settle window like `next()`'s `IDLE_FOR_MS`.
- Hook and OpenCode ends call `end` with `at: None`, so a user's own
  `/compact` (OpenCode reports it as `reason: "manual"`) can end rlord's
  record. Match the end to the request.
- Cleanups: `Checks::stash` duplicates `how == Paste`; repeated look-ups
  in `compact()` (limits, resolve_ref, running, not_now) and
  `context_pct` before the Look; `look()` resolves the pane twice per
  tick; the kv entry's `start_signal` and `then` fields are derivable or
  unused; fold the hold into one "can take input now" check.
