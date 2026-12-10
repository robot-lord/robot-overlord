# Worker sessions get rlord's toolset over MCP: residue

**Status:** shipped (1.22.0, PR #102). How it works now: `docs/architecture.md`
and `docs/guide.md`. The full plan, live-check results (V1–V3) and review
rounds are in git history (`docs/working/worker-mcp-tools.md`).

Decided with the user: the read-only MCP limit was no real boundary
(workers have shells); the gate is the agent's own permission prompt, so
only look-ups are pre-approved (Claude's allow list can't scope a tool
to `self`, so a worker's edits to its own record prompt too) and every
action prompts.

## Owed

- Re-check live that daemon-mode Codex, told to run `rlord context`
  outside its sandbox, asks to escalate (V3 failed before that wording:
  the sandbox refused the socket).
- A restart of a session-launched Pointer-mode session (Codex without
  hooks, OpenCode) re-sends the background pointer with the overlord's
  wording (`context::restart_prompt` has no launcher at hand).
- A session with neither background nor MCP (manual-form OpenCode or
  daemon-mode Codex) is told nothing about `rlord context`.
- Gemini: wire it when its adapter lands.
- Note (expected): Claude in `auto` mode runs actions without a prompt when
  its classifier allows them, as it would a Bash call; the caps are the
  backstop.
- A restart that re-forks a worker-launched fork whose conversation was
  never written resends the worker's prompt without the `Started by
  session` line (`fork::restart_prompt` → `first_prompt::place` without
  `by`), so the fork reads it as the user's.
- An OpenCode / daemon-server first prompt from a worker is marked as
  rlord's own at start; if the server takes over 30s, the time-only match
  misses and it counts as the user's prompt.
- `message_delivered` events log `from` but not `by`.
- `organize`'s `changes[].add_related` isn't checked against overlord
  folders; `create_session` / `move_session` destinations aren't either
  (a worker could, after a prompt, start or move a session into an
  overlord's folder).
- Refused worker calls aren't counted against the per-minute/hour caps.
- `rlord context` fetches the whole worker tool list per call for one
  tool's argument types; `attributed()` re-parses the header text.
