# Worker sessions get rlord's toolset over MCP: residue

**Status:** shipped (1.22.0, PR #102). How it works now: `docs/architecture.md`
and `docs/guide.md`. The full plan, live-check results (V1–V3) and review
rounds are in git history (`docs/working/worker-mcp-tools.md`).

Decided with the user: the read-only MCP limit was no real boundary
(workers have shells); the gate is the agent's own permission prompt, so
only read-only and own-record tools are pre-approved and every action
prompts.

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
