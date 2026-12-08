**Status:** in progress (PR #102 open on `feat/worker-mcp-tools`, version 1.22.0; live checks V1 to V3 in section 10.)

# Worker sessions get rlord's full toolset over MCP

## Problem

A worker (non-overlord) session gets only the `rlord_session` MCP server
(`crates/daemon/src/session_tools.rs`): five read-only look-ups bound to it
by a token. A worker that needed to start a session had no tool, so it
improvised with the `rlord` CLI through Bash. The user rejected that: "I
don't want non-overlord sessions' MCPs to be limited like this and have to
fall back to the CLI".

## Decision (with Brandon)

The read-only limit is not a security boundary: a worker has a shell, can
run the CLI and can call the daemon socket (the module doc says so). The
only real difference between a tool and a CLI call is the permission
prompt, because rlord pre-approves its MCP tools.

New rule: **workers get rlord's toolset over MCP. Only read-only tools are
pre-approved. Every tool that changes something goes through the agent's
own permission prompt**, the same gate a CLI call through Bash gets.

## Design

### 1. One server: `rlord_session`, widened

Keep the one token-bound server (`rlord mcp --session --token-file <p>`,
RPC `sctx.tools` / `sctx.call`) and widen what it serves. Not chosen:

- **Also wiring `rlord mcp --overlord` into workers.** No caller identity
  (it trusts a flag), no "self", overlord-only tools and overlord-voiced
  descriptions reach workers, no rate limit, and two servers with two
  `search_history` tools.
- **A new `--worker` mode.** It would be `--session` again: the token is
  already what makes a caller a worker. A third mode adds a flag and a
  code path and nothing else.

What stays: the server name (`rlord_session`, already in docs and in
users' muscle memory for allow rules), the token (file path on argv, read
fresh per call), the limiter, the answer cap, and `rlord mcp` with no flag
(the read-only server anyone may add: `mcp::READ_ONLY_TOOLS`, unchanged).

`sctx.call` becomes: resolve the token to `me`; look the tool up in the
worker tool list; rate-limit; then either run a session-own tool
(`session_tools::run`, as today) or forward to `mcp::call_as(d,
&Caller::Session(me), name, args)`.

### 2. The worker tool list

Three sets, all in `crates/daemon/src/mcp.rs`, each a `const` with a test
that keeps it complete (section 9):

**Session-own tools** (from `session_tools::tools()`, unchanged names):
`session_brief`, `related_sessions`, `session_summary`, `search_history`,
`read_history`. The last two share a name with overlord tools. The
worker's versions win and gain reach:

- `search_history`: new `scope`: `related` (default, today's behaviour) or
  `all` (every rlord session: forwards to `history.search` with
  `scope: "rlord"`; never conversations outside rlord).
- `read_history`: a `session` outside the visible set now resolves among
  all rlord sessions (forwards to `history.read`), but only without
  `transcript`. A `transcript` path is still accepted only for a visible
  session's own older conversation (the existing check).

**Hidden from workers** (`mcp::WORKER_HIDDEN: &[(&str, &str)]`, name and
reason; neither listed nor callable through `sctx.call`):

| Tool | Why |
| --- | --- |
| `triage`, `mark_reviewed` | The overlord's review watermark. A worker moving it hides changes from the overlord. |
| `recall` | Searches the overlord's own transcripts. |
| `confirm_setup`, `confirm_new_session` | Answers to a form request addressed to the overlord. |
| `propose_session` | Opens the form whose submit is treated as the overlord's proposal (`by_overlord: f.proposed` in `tui/src/newform.rs`). |
| `set_auto_resume` | A user config setting the overlord changes only on the user's explicit word. |
| `scan_agent_sessions`, `import_sessions` | The import flow, run by the overlord's `rlord-import` subagent. |
| `search_history`, `read_history` (overlord versions) | Replaced by the session-own ones above. |

**Pre-approved for workers** (`mcp::WORKER_PREAPPROVED`): the five
session-own tools, plus `list_sessions`, `get_session`, `read_screen`,
`get_ui_state`, `attention`, `list_groups`, `find_repos`, `keys_list`
(`READ_ONLY_TOOLS` minus the hidden ones), plus `get_session_defaults` and
`list_agents`. Those two are not in `READ_ONLY_TOOLS` because they run
agent CLIs to list models, but they change nothing the user can see, and a
worker about to call `create_session` needs them. (Open question 3.)

**Everything else prompts**: `create_session`, `fork_session`,
`send_to_session`, `resume_after_limit`, `session_action`,
`update_session`, `organize`, `rename_group`, `set_group_order`,
`move_session`, `remote_control`, `summarize_sessions`, `repo_latest`,
`goto_session`, `show_list`, `set_list_view`, `open_keys`.

Worker wording: the descriptions in `mcp::tools()` are in the overlord's
voice ("your overlay", "the user's words, verbatim", "passed on by the
overlord"). `mcp::worker_tools()` builds the worker list from `tools()`
and applies `mcp::WORKER_WORDING`, a small table of replaced tool or
parameter descriptions, for exactly the ones that are wrong for a worker:

- `create_session` / `fork_session` `prompt`: "What the new session should
  do, in your words. It is shown as coming from you (session <name>), not
  the user." `context`: as now, labelled as the calling session's.
- `send_to_session`: "Send a message to another session. rlord frames it
  as coming from your session, not the user."
- `goto_session`, `show_list`, `set_list_view`, `open_keys`: drop "hides
  your overlay".
- Every `session` parameter: append "; `self` for your own session".

The whole overlord list is about 32,000 characters (roughly 8,000 tokens),
so the worker list costs every worker session real context. A test caps
the worker list's size (section 9) so it can't grow unnoticed; see risk 2.

### 3. Self, targets and limits (plain code in the dispatch)

- **Self.** `session: "self"` resolves to the token's session before the
  call is forwarded, for every tool with a `session` (or `sessions`)
  argument. No id is ever taken from the caller to say who it is.
- **Refused for a worker, with a one-line reason:**
  - `session_action` `stop`, `archive` or `restart` on itself (it would
    kill the turn making the call): "ask the user".
  - `send_to_session` to itself.
  - Any prompting tool whose target is an overlord, or a session in an
    overlord's folder (`overlord::overlords_at`). `send::refusal` says
    "that is you (the overlord)" today: that text becomes caller-aware.
- **Rate limits.** `Limiter` (30 a minute, 300 an hour per session) now
  counts every worker call. Added, because a session in a no-prompt
  permission mode has no human gate (risk 1):
  - launches (`create_session`, `fork_session`): 10 an hour per calling
    session, and 20 an hour for all workers together (a launched session
    can launch, so a per-session cap alone doesn't bound a chain);
  - sends (`send_to_session`, `resume_after_limit`): 30 an hour per
    calling session.
  In memory, per daemon, like today's. The numbers are proposals (open
  question 4).
- **Answer cap.** `capped` (16,000 characters) applies to every worker
  answer, forwarded ones included.

### 4. Per agent: wiring and "pre-approve only these"

rlord writes only what it already controls per launch: the session's own
`<data>/sessions/<id>/mcp.json` and launch flags. Never the user's
`~/.claude`, `~/.codex`, OpenCode config, or a file in the user's repo.

| Agent | Tools reach it by | Pre-approval | Everything else |
| --- | --- | --- | --- |
| Claude Code | `--mcp-config=<data>/sessions/<id>/mcp.json` (as now) | `--allowedTools=mcp__rlord_session__<tool>,…`, one entry per `WORKER_PREAPPROVED` tool. Never the bare `mcp__rlord_session` again. | Claude's own prompt, under the session's permission mode. |
| Codex, in its pane | `-c mcp_servers.rlord_session.{command,args}` (as now) | `-c mcp_servers.rlord_session.default_tools_approval_mode="prompt"`, then one `-c mcp_servers.rlord_session.tools.<tool>.approval_mode=…` per worker tool: `"approve"` for the pre-approved, `"prompt"` for the rest. | Codex's MCP approval prompt. |
| Codex, daemon mode | No MCP: any `-c` forces embedded mode, and the shared server's config is the user's. | Nothing pre-approved. | `rlord context <tool>` through its shell: Codex's command approval is the gate. |
| OpenCode | No MCP: tools and MCP run in the one shared server; its config is the user's global file or an `opencode.json` in the session's folder, which is the user's repo. | Nothing pre-approved. | `rlord context <tool>` through its shell: OpenCode's `bash` permission is the gate. |

Notes:

- **Codex, why both a default and every tool.** The per-tool
  `approval_mode="prompt"` form was checked live (0.167.2, for the
  overlord's `confirm_sends`). `default="prompt"` with per-tool
  `"approve"` was not. Naming every tool explicitly gives the same result
  under either reading, and the default fails closed for a tool added
  later. Live check V1 confirms it (section 10).
- **Daemon-mode Codex and OpenCode** cannot be given per-session MCP
  without writing the user's config, so the user's rule decides it: they
  keep the CLI. What changes is that `rlord context` now reaches the same
  worker toolset through the same `sctx.call` (token-bound, same hidden
  set, same limits, same attribution), so it is the worker surface, not
  the general `rlord` CLI. The shell's own permission prompt gates every
  call, read-only ones included: stricter than the rule, never looser.
  `lookup` stays `cli` for them. This is the one place a worker still
  uses a CLI: open question 1.
- `rlord context` needs structured arguments for the new tools (arrays,
  booleans): add `--json '<object>'` beside `key=value`, and update
  `context_help`'s first line (no longer "read-only look-ups").
- **MCP annotations.** `sctx.tools` adds `annotations.readOnlyHint: true`
  to pre-approved tools and `false` to the rest. Free, standard, and what
  Codex's `writes` mode and other clients key on.
- A user who wants an action to run unasked can allow it in their own
  agent settings (Claude's "always allow" does this). That is their
  config and their choice; rlord never does it.

### 5. What a worker is told

Two places, both plain text from code:

- **The MCP `initialize` instructions** (`mcp_stdio` in
  `crates/rlord/src/main.rs`, the `scoped` branch). Every session with the
  server gets it, with or without background. New text: "rlord tools for
  this session. Use them for anything to do with rlord sessions (look
  up, start, fork, message, stop, tag); don't run the `rlord` CLI for
  that. Look-ups run unasked. Anything that changes a session or the
  user's screen shows the user a permission prompt first. `self` names
  your own session."
- **The "Looking up more" section** of the background
  (`session_tools::lookup_section`, rendered by `context::render_as`).
  Retitled "rlord tools", same message, and for the CLI case: "You have
  no rlord MCP tools here: run `<bin> context --token-file <p> --socket
  <s> help`; each call asks the user." It must stay within the
  background's budget (the existing test checks that).

A session launched without background and without MCP (OpenCode or
daemon-mode Codex from the manual form) is told nothing today and still
won't be. Not fixed here; listed under owed.

### 6. The overlord

- **Tool list: unchanged.** No tool is added, removed or renamed, so
  `instructions_mention_every_tool` is unaffected. Its server stays
  `rlord mcp --overlord` (`mcp.call` with `overlord: true`), which calls
  `mcp::call`, now a thin `call_as(d, &Caller::Overlord, …)`.
- **`confirm_sends`: no interplay.** It is the overlord's setting and
  touches only the overlord's wiring (`overlord::claude_allowed_tools`,
  `codex::overlord_args`, `opencode::overlord_config`). For workers every
  `SEND_TOOLS` entry always prompts or is hidden, whatever the setting. A
  test asserts `SEND_TOOLS` and `WORKER_PREAPPROVED` are disjoint.
  Claude's `mcp__rlord` rule matches the server named `rlord` only, so it
  never covers `rlord_session`.
- **`overlord.md`: one paragraph changes** (the `related` bullet under
  launching, lines about `lookup`). Today: a session whose `lookup` is
  `mcp` "can look more up itself, read-only". New: it can look things up
  and act through its own rlord tools (each action asks the user), so
  link rather than copy; a session started by another session shows
  `launched_by` and is filed like any other. Same agent-neutral wording
  for all three overlords. Nothing else there changes.
- An overlord edit still marks a session reviewed. A worker's
  `update_session` / `organize` must not (it would hide the change from
  `triage`): `call_as` skips `overlord.mark_reviewed` for
  `Caller::Session`.

### 7. Attribution and events (recommended: yes, by session)

A worker's action is recorded as that session's, never as the overlord's
or the user's. One type threads it: `mcp::Caller { Overlord, Session {
id, name } }`.

- **Events.** After a prompting worker tool succeeds, the dispatch
  inserts one event, kind `worker_tool`, payload `{"tool", "by": <caller
  id>, "by_name", "target": <id or null>}`, on the target session (on the
  caller when there is no single target). Look-ups are not events (the
  `tracing::info!` line stays).
- **Sends.** `session.send` takes `from` (`{"session": id, "name"}`),
  set only by `call_as`. `message_sent` / `message_queued` record
  `"from": "session", "by": <id>` in place of `"from": "overlord"`. The
  frame becomes `[rlord] From session "<name>" (another agent session,
  not the user):` and its context label "Background (from that session,
  not the user):" (`context::frame_message` gains a sender; `send::framed`
  keeps one header per sender, so queued parts from different senders
  don't merge under one header).
- **Launches and forks.** No `by_overlord`. `session.new` /
  `session.fork` take `launched_by` (the caller's id): stored in the
  session's spec, in the `launched` event payload, shown by `summarize`
  as `launched_by: <name>`, and the caller is added to the new session's
  related links. Its first prompt gets a one-line prefix from code:
  `[rlord] Started by session "<name>" (an agent, not the user):`. Its
  background uses a header variant saying a session, not the overlord,
  wrote the notes (`context::HEADER`), without the `WORKER` paragraph
  ("you are the session the user asked for" is not true of it).
- **Background notes** (`update_session add_context`, `context` at
  launch): rows stored with source `"session"`, the note body prefixed by
  code with `From session "<name>": `; `UPDATE_HEADER` gets the same
  variant.
- **`move_session`**: `by: "session"` (`moves::plan` accepts `user`,
  `overlord`, `session`).
- **Attention** is unchanged: a prompt rlord typed is already
  `prompted_by: rlord`.

### 8. Docs to update (in the implementing PR)

- `crates/daemon/src/session_tools.rs` module doc: no longer "read-only";
  describe the three sets, the dispatch, attribution, limits, and the
  honest trust line (not a boundary; what differs is the prompt).
- `docs/architecture.md`, "MCP server": the third mode's paragraph, the
  "Wiring" and "Bounds" bullets, and a new "Approval" bullet with the
  per-agent table from section 4. Events: `worker_tool`, the new `from` /
  `by` fields.
- `docs/guide.md`: a short section "rlord's tools in your sessions"
  (what a session can do, that actions ask you, how to allow one in your
  own agent settings, daemon-mode Codex and OpenCode use `rlord
  context`). Fix "rlord's MCP server in any session": its last paragraph
  says changing tools are "only served to the overlord".
- `README.md` if its feature list mentions session look-ups as read-only.
- `crates/daemon/src/overlord.md`: section 6.
- `CLAUDE.md`: one rule under "The overlord's instructions are part of
  every feature": a new or changed tool in `mcp.rs` must also be placed
  for workers (`READ_ONLY_TOOLS` or mutating, hidden or not), enforced by
  the classification test.
- Reconcile this doc when the effort ships (promote, then `git rm`).

### 9. Tests

All in-process: in-memory `Db`, `Daemon::new`, temp dirs, pure functions
over args. None reads `~/.claude`, `~/.codex` or OpenCode's DB, calls the
daemon socket, makes a model call, or touches the default tmux server or
`tmux -L rlord`. (Forwarded tools that would launch or type are tested
only up to their refusal or through pure helpers.)

`crates/daemon/src/mcp.rs`:

- `every_tool_is_classified_for_workers`: each name in `tools()` is in
  exactly one of `WORKER_HIDDEN`, `WORKER_PREAPPROVED`, or "prompts";
  every name in the two consts is a real tool or a session-own tool;
  every `WORKER_HIDDEN` entry has a non-empty reason.
- `worker_preapproved_is_read_only`: every `WORKER_PREAPPROVED` name is
  session-own, in `READ_ONLY_TOOLS`, or one of the two named exceptions
  (`get_session_defaults`, `list_agents`); none is in `SEND_TOOLS`.
- `worker_tools_hide_overlord_only_tools`: `worker_tools()` contains no
  `WORKER_HIDDEN` name, exactly one `search_history` and one
  `read_history` (the session-own schemas, with `scope`), and
  `create_session`, `fork_session`, `send_to_session`, `session_action`.
- `worker_wording_names_real_tools_and_parameters`: each `WORKER_WORDING`
  entry matches a tool and parameter in `worker_tools()`; no worker
  description contains "your overlay" or "Passed on by the overlord".
- `worker_tools_carry_read_only_hints`: `annotations.readOnlyHint` is
  true exactly for `WORKER_PREAPPROVED`.
- `the_worker_tool_list_stays_small`: its JSON is under a fixed size
  (set from the measured size plus headroom).
- `read_only_tools_are_an_explicit_allow_list` (existing): unchanged;
  `tools_for(true) == tools()` still holds (overlord list untouched).
- `a_worker_edit_does_not_mark_reviewed`: `call_as(Caller::Session, …
  "update_session")` leaves the session in `overlord.triage`; the same
  call as `Caller::Overlord` removes it.

`crates/daemon/src/session_tools.rs`:

- `wiring_per_agent` (rewritten): Claude's second flag is
  `--allowedTools=` followed by exactly `mcp__rlord_session__<t>` for
  each `WORKER_PREAPPROVED` tool (set equality), and never the bare
  `mcp__rlord_session`. In-pane Codex: `default_tools_approval_mode`
  is `"prompt"`; the set of tools with `approval_mode="approve"` equals
  `WORKER_PREAPPROVED`; every other worker tool has `"prompt"`; no hidden
  tool is named. Daemon-mode Codex and OpenCode: no flags. Overlords and
  overlord-folder sessions: no flags, no token.
- `hidden_tools_are_not_listed_or_callable`: for each `WORKER_HIDDEN`
  name, `sctx.tools` omits it and `call(&d, &token, name, …)` errs with
  "not one of this session's tools" (replaces
  `overlord_tools_and_the_transcript_argument_are_not_reachable`; the
  transcript-path refusal moves to its own test and still holds).
- `self_is_the_tokens_session`: `get_session {session: "self"}` returns
  the token's session; a second token's `self` returns the other; an
  `id` naming who the caller is has no effect.
- `a_worker_cannot_stop_or_message_itself_or_the_overlord`:
  `session_action stop|archive|restart` on `self`, `send_to_session` to
  `self`, and `send_to_session` / `update_session` / `session_action` on
  an overlord all err, and no event is written.
- `worker_actions_are_logged_by_session`: `update_session` on another
  session through `call` leaves a `worker_tool` event on the target with
  `by` = the caller's id; a look-up leaves none.
- `launch_and_send_limits_hold`: the per-session and all-workers launch
  caps and the send cap refuse the next call (limiter driven with fixed
  `Instant`s, as `the_rate_limit_holds` does; no launch happens).
- `search_history_scope_all_reaches_beyond_the_visible_set`, and
  `read_history_outside_the_visible_set_takes_no_transcript`.
- `answers_are_capped` (existing) extended to a forwarded tool
  (`list_sessions` over many rows).
- `the_background_ends_with_how_to_use_rlord_tools_within_budget`
  (renamed): the section says to use the tools, not the CLI, and that
  actions ask the user; the CLI variant names `context`.

`crates/daemon/src/context.rs` and `send.rs`:

- `a_message_from_a_session_says_so`: `frame_message` with a session
  sender starts `[rlord] From session "a"` and never says "overlord" or
  "for the user"; the overlord's frame is byte-for-byte unchanged.
- `queued_parts_from_different_senders_keep_their_headers`.
- `a_session_launched_by_a_session_gets_the_session_header`: no `WORKER`
  paragraph, source `session`, the caller in its related links.

`crates/daemon/src/lib.rs`: `the_read_only_mcp_server_refuses_mutating_tools`
(existing) unchanged. `crates/daemon/src/overlord.rs`:
`claude_allowed_tools` tests unchanged (confirm_sends untouched).
`crates/rlord/src/main.rs`: `context_args_take_json` (`--json` parses
arrays and booleans; a bad object errs), `context_help` first line.

### 10. Live checks (manual, on scratch sockets and a scratch home; results recorded here)

- V1, Codex in-pane: a pre-approved tool runs unasked; `update_session`
  shows Codex's MCP approval; with the user's `approval_policy="never"`,
  what a `prompt` tool does (declined, or run). If the mixed form fails,
  fall back to `default="approve"` plus `"prompt"` per non-pre-approved
  tool (the form checked on 0.167.2) and note it.
- V2, Claude: `session_brief` runs unasked, `create_session` asks; under
  `acceptEdits` it still asks; under bypass it runs (expected, same as
  Bash).
- V3, OpenCode and daemon-mode Codex: `rlord context create_session
  --json …` asks through the shell's permission and attributes to the
  session. Inside Codex's sandbox the socket may be refused: record what
  the agent sees.

#### Results (2026-12-08, run by a Claude agent)

Scratch rlord built from `3bcefe8` (debug), own XDG dirs under
`/tmp/rvw3`, tmux socket `rlv3`, `RLORD_NO_LOGIN_SHELL=1`, stand-in
`SHELL`. Real agents through wrappers that unset the scratch XDG dirs
(Claude also `DISABLE_AUTOUPDATER=1`; `~/.local/bin/claude` unchanged
before and after). Agents: Claude Code 2.1.340 (Sonnet), codex-cli
0.169.0 (its daemon 0.174.0), OpenCode 2.2.7. One prompt per run; every
prompt declined except one OpenCode approval to see attribution.

- **V1, Codex in-pane: pass. The fallback is not needed**
  (`CODEX_PROMPT_DEFAULT` stays `true`). The primary form (default
  `"prompt"`, every tool named) worked. `session_brief` ran without a
  prompt. `update_session` showed: `Allow the rlord_session MCP server to
  run tool "update_session"?` with `› 1. Allow  Run the tool and
  continue` / `2. Cancel  Cancel this tool call`. Cancel gave `Error:
  user cancelled MCP tool call`. With `-c approval_policy="never"`
  (the run's flag, not the user's config, which doesn't set it):
  `session_brief` ran, and `update_session` was refused without a
  prompt: `Error: MCP tool call requires approval, but approval policy
  is never`. So a `prompt` tool fails closed under `never`. (The trust
  prompt was avoided with a per-run `-c projects=…` override for the
  scratch folder.)
- **V2, Claude: pass, with one finding.** `--permission-mode default`:
  `session_brief` ran unasked; `create_session` asked: `rlord_session —
  Create Session Tool: (MCP)` / `prompt: "say hi"` / `Do you want to
  proceed? ❯ 1. Yes  2. No`. Declined ("The user doesn't want to
  proceed with this tool use"). `acceptEdits` (footer `⏵⏵ accept edits
  on`): the same prompt; declined. Bypass not run (no `--dangerously-*`
  flags in these checks). **Finding:** the user's own default mode is
  `auto` (`~/.claude/settings.json` `defaultMode`). Under it
  `create_session` ran with no prompt: the auto classifier allowed it,
  and it failed only on `no repo or project given and no default_repo
  configured`. So under `auto`, action tools are gated by Claude's
  classifier, not a prompt, as with Bash. rlord can't change that
  without overriding the user's mode (`--permission-mode`), which this
  design rules out; Brandon's call whether the guide should say so.
- **V3, OpenCode: pass.** No background (manual launch), so the command
  was given in the prompt. OpenCode's bash permission asked: `△
  Permission required` / `$ /tmp/rvw3/bin/rlord context --token-file …
  --socket … create_session --json '{"prompt":"say hi","project":"…"}'`
  / `Allow once  Always allow  Reject`. Approved once: the new session
  started, and was stopped right away. Attribution as designed:
  `launched` payload `"launched_by":"<v3-opencode id>",
  "launched_by_name":"v3-opencode"`; event `worker_tool
  {"by":…,"by_name":"v3-opencode","target":<new id>,"tool":"create_session"}`
  on the new session; its first prompt starts `[rlord] Started by
  session "v3-opencode"`.
- **V3, daemon-mode Codex: fail (no prompt, call refused).** Set up
  with `[session] codex_daemon = true` in the scratch config, on the
  user's running Codex daemon (not restarted or updated), in this
  worktree (trusted through the repo). Codex ran the command in its
  sandbox without asking, and the socket was refused: `Error: connecting
  to daemon at /tmp/rvw3/run/robot-overlord/daemon.sock (is rlord daemon
  running?) Caused by: Operation not permitted (os error 1)`. Codex
  didn't retry outside the sandbox, so the user never saw a prompt and
  the tool can't be used. Nothing reached rlord. Smallest fix (not
  made): say in the CLI case's text (`session_tools::lookup_section`
  and `context help`'s first line) that `rlord context` needs the
  daemon's socket, so a sandboxed shell must run it outside the sandbox
  (in Codex, ask for escalated permissions). Codex's command approval
  then becomes the gate. Re-check it live. Daemon-mode sessions from the
  manual form also get no background at all (already owed), so they
  aren't told about `rlord context` anyway.

## Implementation steps (in order)

1. **Classification.** `mcp.rs`: add `WORKER_HIDDEN`, `WORKER_PREAPPROVED`,
   `WORKER_WORDING`, `worker_tools()` (from `tools()` plus
   `session_tools::tools()`, hidden removed, wording applied,
   annotations added) and `worker_prompting()` (the rest). Move `MUTATING`
   out of `mod tests` if the new tests need it. Tests from section 9 for
   `mcp.rs`.
2. **Caller.** `mcp.rs`: `pub enum Caller`; `call_as(d, &Caller, name,
   args)` holding today's body; `call` = `call_as(Caller::Overlord)`.
   Caller-dependent arms: `create_session` (`by_overlord` or
   `launched_by`), `fork_session` (`launched_by`), `update_session`
   (mark reviewed only for the overlord; source for `add_context`),
   `organize` (recurses with the same caller), `send_to_session`
   (`from`), `move_session` (`by`).
3. **Attribution plumbing.**
   `context.rs`: `frame_message(sender, text, context)`, `HEADER` /
   `UPDATE_HEADER` session variants in `render_as` / `render_update`,
   `rows_from(.., "session")`, `needs_background` true for `launched_by`.
   `send.rs`: `send` reads `from`; `sent` and `queue` record it; `framed`
   per sender; `refusal` wording by caller.
   `methods.rs` (`session_new`, the launch-event write) and `fork.rs`:
   `launched_by` into spec, event, related link, first-prompt prefix
   (`context::launch_prompt`). `moves.rs:plan`: accept `by: "session"`.
   `mcp.rs:summarize`: `launched_by`.
4. **Dispatch.** `session_tools.rs`: `tools()` stays the session-own
   list (add `scope` to `search_history`); `call` looks the name up in
   `mcp::worker_tools()`, resolves `self`, applies the refusals of
   section 3, admits through `Limiter` (add the launch and send buckets;
   `Daemon` gains nothing new if they live inside `Limiter`), runs
   `run` or `mcp::call_as`, writes the `worker_tool` event for prompting
   tools, returns `capped`. `run`: `search_history` `scope: all`,
   `read_history` outside the visible set. `lib.rs` `"sctx.tools"`:
   serve `mcp::worker_tools()`.
5. **Wiring.** `session_tools.rs:wiring_args`: Claude's explicit
   `--allowedTools` list; Codex's default plus per-tool modes (a helper
   `codex_approvals() -> Vec<String>` so the test reads it directly).
   Update the `wiring` doc comment and `CODEX_MCP`'s.
6. **What the worker is told.** `session_tools.rs:lookup_section` (text,
   title, CLI variant); `crates/rlord/src/main.rs:mcp_stdio` (`scoped`
   instructions; fix the `McpMode::Session` and function doc comments).
7. **CLI parity.** `main.rs:context_cli` / `context_args`: `--json`;
   `context_help` heading; `Command::Context` doc string.
8. **Overlord text.** `crates/daemon/src/overlord.md`: the `lookup`
   paragraph (section 6). Check `tidy.md` / `import.md` say nothing
   about sessions being read-only.
9. **TUI.** Check where the event log renders `message_sent` /
   `message_queued` / `launched` and show `by` when present
   (`crates/tui/src/lib.rs`, the log pane); add `worker_tool` to
   whatever maps event kinds to labels.
10. **Docs** (section 8), then **version**: `Cargo.toml`
    `[workspace.package] version = "1.22.0"`, regenerated `Cargo.lock`.
11. `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`,
    `cargo test --workspace`; then the live checks, results into this
    doc.

Steps 1 to 3 change nothing a session can see and can be committed on
their own; 4 and 5 must land together (a widened dispatch with the old
bare `mcp__rlord_session` allow rule would pre-approve everything).

## Risks

1. **No-prompt permission modes.** A Claude session in bypass mode, or a
   Codex one with `approval_policy="never"`, has no human gate on
   prompting tools. That is already true of the CLI through Bash, which
   is the user's stated bar; the launch and send caps are the plain-code
   backstop. V1 records what Codex does.
2. **Context cost.** Roughly 30 tool descriptions in every worker
   session. Claude defers large MCP lists; Codex and OpenCode don't
   (OpenCode has no MCP here anyway). Mitigations if it hurts: shorter
   worker wording for the longest descriptions (`list_sessions`,
   `send_to_session`, `repo_latest`, `attention`), or hiding the UI
   tools. The size test makes growth visible.
3. **Unprompted reads across sessions.** `read_screen`, `get_session`
   and `search_history scope: all` let a worker pull any session's text
   with no prompt, where today it is held to its visible set. Text from
   one session can now reach another's context unasked. Accepted by the
   decision (a shell could already do it); stated in the guide.
4. **Session-to-session messages read as instructions.** Framing says
   "not the user", but an agent may still act on it. The sender's own
   permission prompt is the gate.
5. **Codex per-tool approval** may behave differently across versions;
   V1 and the fallback cover it. A pinned-form test can't catch a Codex
   change, only the live check can.
6. **Users with their own allow rule** for `mcp__rlord_session` (added
   by "always allow") will have actions pre-approved from the first
   launch after upgrade. No migration (two installs, the user's own).
7. **`repo_latest` from a worker** moves the one shared read-only
   checkout a subagent of the overlord may be reading. It prompts; the
   description already warns. Hide it if it bites.

## Decisions taken (parent session, recorded at implementation)

1. Daemon-mode Codex and OpenCode keep `rlord context` (the CLI) with the
   same worker surface; rlord never writes the user's agent config.
2. `propose_session`, `set_auto_resume`, `scan_agent_sessions` and
   `import_sessions` are hidden from workers, as planned.
3. `get_session_defaults` and `list_agents` are pre-approved (read-only
   look-ups).
4. Caps fixed as planned: 10 launches an hour per session, 20 across
   workers, 30 sends an hour per session. No config knob.

## Implementation notes

Built as planned in one branch; what differs or was settled on the way:

- **Codex approval form.** The primary form (default `"prompt"`, only
  the pre-approved named, `"approve"`; since review round 2) is what
  ships.
  The fallback (default `"approve"`, `"prompt"` only for the prompting
  tools: the form checked on 0.167.2) is ready behind
  `session_tools::CODEX_PROMPT_DEFAULT`: **flip it to `false` if V1 shows
  Codex ignores a per-tool `approve` under a `prompt` default.**
  `wiring_per_agent` covers both values.
- **`launched_by` on the row.** The plan said "shown by `summarize`".
  The `Session` row has no spec fields, so `launched_by` /
  `launched_by_name` were added to `rlord_core::types::Session`, read
  from the launch spec and a name subquery in `SESSION_COLS` (no
  schema change). `summarize` shows `launched_by: {id, name}`, like
  `forked_from`.
- **Header variants.** `render_as` takes `context::Header` (`Worker`,
  `Session`, `Later`) instead of `worker: bool`; kv `context_on` is
  `session` for a session-launched one. Any header (full or update)
  gains one line when a note has source `session`, saying such notes
  start `From session "…"`.
- **Fork from a worker.** The fork's spec drops a `launched_by` inherited
  from the parent's spec and sets its own.
- **Delivery events.** `message_delivered` and the Stop-hook delivery
  log `from: overlord | session | mixed` from the parts they carry (the
  plan only named `message_sent` / `message_queued`).
- **`worker_tool` target.** For `create_session` the target is the new
  session (it has no `session` argument); otherwise the single
  `session` / `sessions` / `changes[].session` ref, else the caller.
- **`self`** is resolved in `session`, `sessions`, `related`,
  `add_related` and `changes[].session`.
- **`lookup_section`** has no DB at hand, so it stays one text for the
  MCP and CLI cases ("Use the `rlord_session` tools …; with none, run
  `rlord context … help` (each call asks the user)").
- **Q5 (first-prompt prefix).** It would show in triage's and the
  summary's "first prompt" excerpt: `first_prompt::task` strips it. The
  launch words in the spec stay the raw words. `own::mark` isn't
  involved: a first prompt is placed by `first_prompt`, not typed by
  `send`, so a session-launched session's first prompt counts as its
  first user prompt, as an overlord launch's does.
- **Q6 (mirror `worker_tool` on the caller).** Not done: the target's
  event names the caller (`by`, `by_name`), and mirroring doubles rows.
- **Step 9 (TUI).** The log pane and `rlord log` print each event's kind
  and raw payload: `worker_tool` and the new `by` fields show with no
  change. Nothing maps event kinds to labels.
- **Worker list size.** 27,319 characters of JSON (the overlord's is
  36,597); the size test caps it at 32,000.
- **Tests.** Each new test was checked to fail with its fix reverted
  (22 of them, one mutation each, none failing to compile).
- **Tests not reading real agent dirs.** Tests that would write the
  background file through `update_session add_context` (the real data
  dir) aren't run through `call_as`; the note path is covered by
  `launcher_rows` and `launch_file_text_rows` with a fake base.

## Review round 1 (PR #102)

Fixed: `rlord context` pairs typed by the tool's schema; `remote_control`
on/off on itself refused (it restarts the caller); `resume_after_limit`
hidden from workers (overlord upkeep fanning out to every limited
session; the send cap now counts `send_to_session` only); look-ups
refuse overlord targets too; a session-launched session's first prompt
marked as rlord's own (`own::Source::Launch`, on argv's text or the
whole prompt); the note cap applied after the `From session` prefix and
the launcher's link kept within `LINKS_MAX` (a fork never cuts the
launcher's copied link); `send::framed` picks the header by
`from.session` (name, else id); a worker's fork logs `worker_tool` on
the fork too; one launch-attribution helper set
(`methods::launcher_of`, `launch_header`, `launch_words`, `own_first`);
worker tool names cached (`LazyLock`). Each new test was checked to fail
without its fix.

## Review round 2 (PR #102)

Fixed: a worker's `update_session` checks its prefixed note before any
edit; a session-launched session's Codex pointer and background pointer
say the message is from session X (an agent), not the user or the
overlord (`first_prompt::place_by`, `context::launch_prompt_by`; a
restart's pointer still has the overlord wording: owed); `task()` and
`launch_words` keep the attribution (`From session "x": …`); a failed
launch or send is refunded from its cap (`Limiter::refund`);
`send::framed` runs by session id; `message_sent` logs from/by over
every part delivered; `related` / `add_related` never name an overlord's
session; under `CODEX_PROMPT_DEFAULT` only the `approve` entries are
emitted (the default asks for the rest); `worker_tools()` is built once.

## Open questions (answered: see "Decisions taken")

Needed Brandon's decision:

1. **Daemon-mode Codex and OpenCode keep a CLI** (`rlord context`, now
   the full worker surface, gated by the shell's prompt), because the
   only way to give them MCP is to write a config rlord doesn't own. Is
   that acceptable, or should rlord look for another route (for example
   an OpenCode server API that registers an MCP server at runtime: not
   known to exist in v2, and a server-wide one couldn't be bound to one
   session's token)?
2. **The hidden set** (section 2): agree with hiding `propose_session`,
   `set_auto_resume`, `scan_agent_sessions` and `import_sessions` from
   workers, on top of the clearly overlord-only ones?
3. **`get_session_defaults` and `list_agents` pre-approved** for workers
   though they are not in `READ_ONLY_TOOLS` (they run agent CLIs, change
   nothing)?
4. **The caps**: launches 10 an hour per session and 20 for all workers,
   sends 30 an hour per session (`send_to_session` only, after review
   round 1 hid `resume_after_limit`). Right order of magnitude, or
   configurable (`[session]` in config)?

For the implementer to settle and record here:

5. Whether the first-prompt prefix for a session-launched session
   interferes with `first_prompt::task` (the list's "first prompt"
   excerpt) and `own::mark` (rlord's own prompts): strip the prefix
   where the excerpt is made if so.
6. Whether `worker_tool` events should also be mirrored on the caller
   when the target is another session (useful in the caller's log;
   doubles the rows).

## Owed

- Live checks V1 (Codex in-pane approvals, incl. `approval_policy="never"`),
  V2 (Claude: look-up unasked, action asks, `acceptEdits`, bypass) and V3
  (`rlord context --json` from OpenCode and daemon-mode Codex, attribution,
  Codex sandbox and the socket); results go in section 10. Flip
  `CODEX_PROMPT_DEFAULT` if V1 needs the fallback.
- V2 note (expected, not a bug): Claude in the user's `auto` permission
  mode ran `create_session` with no prompt (its classifier allowed it),
  the same as it would a Bash call. The caps are the backstop there.
- V3 follow-up: daemon-mode Codex ran `rlord context` inside its sandbox
  without asking and the socket was refused (`Operation not permitted`).
  The background section and `rlord context help` now tell a sandboxed
  agent to run it outside the sandbox; re-check that Codex then asks to
  escalate.
- A restart of a session-launched Pointer-mode session (Codex without
  hooks, OpenCode) re-sends the background pointer with the overlord's
  wording (`context::restart_prompt` has no launcher at hand).
- Reconcile this doc into `docs/architecture.md` / `docs/guide.md` (already
  updated for the build) and `git rm` it once the live checks pass and it
  ships.

- A session with neither background nor MCP (manual-form OpenCode or
  daemon-mode Codex) is told nothing about `rlord context`.
- Gemini: wire it when its adapter lands (same table, section 4).
