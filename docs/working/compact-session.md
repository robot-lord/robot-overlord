**Status:** in progress

# Compacting a session for the overlord (`compact_session`)

Branch `overlord-route-back`, PR #113 (1.29.0).

## Why

More work in a stream goes back to the session that has the context
(overlord.md, "Work streams: send it back"), even when its context is
nearly full. Agents can't compact themselves: the built-in `/compact` runs
only when typed into the input. So rlord's plain code compacts the session
on the overlord's request, and can hold the next piece of work until the
compaction is done. The overlord never types into a pane.

## Per-agent mechanism (what each agent offers)

- **Claude Code:** `/compact` typed at the idle prompt (one bracketed
  paste, then Enter, as `send::type_into`). Start: the `PreCompact` hook
  (already installed). End: `SessionStart` with `source: "compact"`
  (already installed), and the transcript's `compact_boundary` line as a
  fallback.
- **Codex in its pane:** `/compact` typed at the idle prompt (Codex's TUI
  slash command). Codex 0.169.0 also has `PreCompact` / `PostCompact`
  hooks, and its `SessionStart` `source` enum includes `compact` (from its
  hook schemas); rlord doesn't install the compact hooks (new entries
  would need the user to trust them again in `/hooks`). End: a
  `SessionStart` `compact`, else the rollout's `context_compacted` /
  `compacted` line.
- **Codex on its background server (daemon mode):** `thread/compact/start
  {threadId}` on the control socket (in 0.169.0's protocol:
  `ThreadCompactStartParams` has one field). No typing. Same end signals.
  The socket out of reach: refused with why (no typing fallback). No
  thread bound yet: typed into its TUI client.
- **OpenCode 2.2.7:** `POST /api/session/{id}/compact {delivery: "queue"}`
  ("Durably admit a session compaction request"; `delivery` is `steer` or
  `queue`). Its TUI's `/compact` calls the same. Events:
  `session.compaction.started` / `ended` / `failed` (subscribed).

Evidence: the installed binaries' embedded schemas and route tables
(OpenCode 2.2.7 from Homebrew, Codex 0.169.0); Claude's hooks already in
`claude::HOOK_EVENTS`. Nothing was run against a live agent.

## Behaviour

- Only for a session at "your turn", its screen at its input prompt, its
  input empty (any agent, any route: a draft means the user is in it), no
  one typing in it, not typed into in the last few seconds. Mid-turn,
  needs-you: refused (send the work with `send_to_session when_idle`
  instead). Stopped, starting, error, limited, archived, the overlord:
  refused. Already compacting: `then` joins the queue.
- `then` (+ `context`): framed and queued like a `when_idle` message
  (`send::queue`), held while the compaction runs (`send::next`, direct
  sends and the Stop-hook claim too), delivered as usual after.
- Record in kv `compacting`; cleared by the end signal, or given up: no
  start sign within 2 minutes (Claude, OpenCode), not finished within 15,
  or the session stopped / archived / gone. Giving up releases the held
  messages (they still pass `type_into`'s screen checks).
- Answer: `compacting` + `via` + `context_pct_before` + `then` queued.
- MCP `compact_session`, method `session.compact`, CLI `rlord compact`.
  In `SEND_TOOLS` (asks under `confirm_sends`). Hidden from workers.

## Progress

- [x] compact.rs, send.rs hold, hooks, OpenCode events, MCP, CLI
- [x] overlord.md, guide.md, architecture.md
- [x] tests, fmt, clippy, test (tmux-gated test run with
  `RLORD_TMUX_TESTS=1` on scratch sockets)

## Owed

- Live checks (nothing here was run against a real agent): Claude's
  `/compact` as a paste runs the command and fires `PreCompact` then
  `SessionStart compact`; Codex's TUI takes a pasted `/compact` + Enter as
  the command; Codex fires `SessionStart compact`; `thread/compact/start`
  on a 0.169.0 daemon for a thread its TUI client holds; OpenCode's
  compact POST and its events.
- Mid-turn compaction (queued until the turn ends) was left out: refused
  instead.
