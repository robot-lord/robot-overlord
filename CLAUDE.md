# robot-overlord (rlord)

## The overlord's instructions are part of every feature

The overlord (a long-running agent session wired to rlord's MCP server) is the
main way users drive rlord, and it does most of the upkeep: tagging sessions
into groups, writing descriptions and notes, organizing the list. It only
knows what its instructions and tool descriptions tell it.

An overlord is one session, on a strong model at medium effort. There can
be one per agent (Claude Code, Codex, OpenCode); exactly one is **active**
and gets every request, and only the user switches which ("One per agent,
one active" in `docs/architecture.md`). A feature that talks to the
overlord uses the active one (`overlord::session`); one that keeps
overlords healthy covers all of them (`overlord::all`). The built-in
instructions are `crates/daemon/src/overlord.md`. They are compiled in and
written to its folder as `CLAUDE.md`, `AGENTS.md` and `GEMINI.md` on every
start, with the user's `~/.config/robot-overlord/overlord.md` appended.
It runs on Claude Code, Codex or OpenCode (`[overlord] agent`), so a
feature that gives the overlord something (a tool, an allowed action, a
subagent) must be wired for each agent: `overlord::write_files`, and
"The overlord" in `docs/architecture.md` for how each differs.

The same instructions go to every overlord, so they can't assume which
agent is reading them or that it is the only one.

`overlord.md` opens with one rule that every feature must respect: the overlord does only light work itself (look-ups,
small edits to rlord's metadata, short answers); anything heavier goes to a
subagent or a new session. A feature that needs the overlord to think hard
in its own conversation is designed wrong: give it a cheap tool, a subagent,
or a session to launch instead.

When a change touches anything the overlord can see or do, update
`overlord.md` in the same change:

- **New or changed MCP tool** (`crates/daemon/src/mcp.rs`): describe what it's
  for and when to use it. A test fails if a tool isn't mentioned. Place it
  for worker sessions too (they get the overlord's tools over
  `rlord_session`): read-only or not (`READ_ONLY_TOOLS`), pre-approved
  (`WORKER_PREAPPROVED`, look-ups only), hidden (`WORKER_HIDDEN`, with
  why), or, by default, asking through the agent's permission prompt;
  reword it in `WORKER_WORDING` if its description speaks as the
  overlord. A test fails if a tool isn't classified.
- **New session meta-context** (a field, tags, groups, notes, a state): say
  how the overlord should maintain it, so upkeep stays its job rather than the
  user's.
- **New list/UI concept** the overlord can set (tabs, filters, sorts, views):
  update the syntax and values it's told about.
- **Removed or renamed features**: delete them from `overlord.md`; stale
  instructions make it call tools that don't exist. A test fails if its
  tool list names one that is gone.
- **Where a new kind of request goes**: add it to the routing table at the
  top (itself, a subagent, a new session, an existing session).

What belongs in `overlord.md`:

- what the tools are for, when to prefer one over another, and its standing
  duties (keeping the list tidy);
- behaviour rules: be brief, don't touch sessions the user didn't mention,
  don't overwrite the user's own edits.

What doesn't belong there:

- parameter details: those go in the tool's JSON schema description in
  `mcp.rs`, which the agent sees anyway;
- anything user- or machine-specific: that is the user's `overlord.md`;
- agent-specific syntax: the same file is read by Claude, Codex and Gemini.

Keep it short. It's loaded into every overlord turn.

## Plain code is the overlord's backbone

The overlord's AI time is the expensive part. Anything that can be decided
by ordinary code should be: give the overlord a cheap rlord tool that does
the deterministic part and hands it only what needs judgment.

- Example: `recall` (`crates/daemon/src/recall.rs`). The overlord restarts
  on a fresh conversation after sitting idle, so it can't carry its past.
  Rather than summarize it with a model or preload it, rlord searches the
  overlord's earlier transcripts and hands back short dated snippets, only
  when asked.
- Example: `triage` (`crates/daemon/src/triage.rs`). Instead of asking every
  session's agent for a report, rlord works out which sessions changed since
  the overlord last reviewed them, what their meta-context is missing, and
  excerpts from their transcripts. The overlord spends tokens only on those.
- Example: `repo_latest` (`crates/daemon/src/repo_latest.rs`). Rather than
  have the overlord reason about which checkout is current, rlord fetches
  the branch and hands back one read-only tree at its newest commit.
- Example: `folder_recovery` (`crates/daemon/src/recover.rs`). When a
  session's worktree is gone, rlord works out from git which ways back
  apply and which is the default; the overlord passes one to
  `move_session`.
- Signals come from data rlord already has: DB timestamps, hook events, kv
  watermarks, transcript files read directly. Don't add an AI call inside
  rlord to produce them.
- Keep such tools bounded: limits, clipped excerpts, tail-reads of large
  files. They run on every overlord pass.
- When you find the overlord doing repetitive look-ups or bulk edits, build
  the tool, then point `overlord.md` at it.

## Bulk upkeep runs in subagents

Passes over many sessions (tidying names, descriptions, tags, notes) run in
a subagent, not in the overlord's own conversation. The subagent gets only
what it needs and a fresh context, the overlord's context stays small, and
the user can keep talking to the overlord while it runs.

- Subagent definitions live next to the instructions (`crates/daemon/src/tidy.md`
  is `rlord-tidy`), written once in Claude's format. Give each a narrow
  `tools:` list of `mcp__rlord__*` tools (a test checks they exist),
  `omitClaudeMd: true`, and a cheaper `model:`.
- On every start they are written to the overlord's folder for each agent
  (`overlord::write_files`): `.claude/agents/*.md` as they are,
  `.codex/agents/*.toml` and `.opencode/agents/*.md` converted (name,
  description, instructions; those agents' subagents inherit the
  overlord's tools), and `subagents/*.md` as plain instructions. So keep
  the body agent-neutral: tools by their rlord name, no agent's syntax.
- `overlord.md` tells the overlord when to delegate and what scope to pass,
  and keeps a fallback (do it yourself following `subagents/<name>.md`)
  for an overlord that can't start subagents.
- Gemini (`.gemini/agents/*.md`) has its own format; add it when its
  adapter lands.

## Input: describe, then hand off to the overlord

rlord takes config-style input (a new session, the code folder; any
form with options tomorrow) as a request to the overlord, not a
terminal form that edits settings:

1. **Describe.** The user says what they want in their own words. Option
   fields sit below as *optional hints*: shown with their defaults,
   visibly secondary, and labelled "optional", nothing more. One muted
   line under the title says the form goes to the overlord. Keep form
   copy minimal: short labels, no explanatory paragraphs.
2. **Send.** The form sends the description plus each hint and whether
   the user picked it or left the default, closes, and lands the user in
   the overlord (the TUI's overlay, the web page's modal, the phone's
   overlord view). The request shows there as the message the overlord
   received; nothing else summarizes it.
3. **The overlord resolves it in its own conversation.** The description
   wins over a default. If it contradicts a hint the user picked, or
   something that changes the outcome is unknown, the overlord asks
   there, briefly, and waits. No form is reopened, and no plain-code
   guard checks picked hints: `overlord.md` ("Requests from a form")
   says how to treat them (the user's decision).
4. **The overlord acts through a cheap rlord tool** that does the
   deterministic part (the folder exists, the config write, the launch)
   and returns what changed, then says in one line what it did.

A form never saves by itself and never comes back pre-filled. A new
form follows this loop: a describe field, hint fields with defaults, a
`[rlord … request]` message (`ask.rs`), a plain-code tool for the
overlord to act with, and `overlord.md` rules for when to ask and when
to act. Anything that sends the overlord the user's words lands them in
it (`App::land_in_overlord`) and sends through `ask::deliver`. Reference:
`n` in the list (`tui/src/newform.rs`,
`ask::format_request`, `create_session`) and the code-folder form
(`tui/src/setupform.rs`, `ask::format_setup_request`,
`set_code_folder`; `rlord setup` sends the same request).

The exception is a direct action on one session the user selected, with
a few options that each have a safe default: the fork form (`f`,
`tui/src/forkform.rs`) forks by plain code (`session.fork`), as stop
and archive do (the user's decision). The overlord forks too
(`fork_session`) when asked in words, and so does `rlord fork`. The
list dividers' dialog (`-`, `tui/src/dividers.rs`) is exempt too: it is
rlord's own display config, saved by plain code (`list.dividers`) with
no overlord turn (the user's decision, 2026-12-15); the overlord sets
dividers too (`set_list_dividers`) when asked in words.

## Review every PR before it merges

After opening a PR (and after pushing more to it before merge), run the
Claude Code review on it: `/code-review <PR number>`. Fix what's real,
push, and say in one line per finding what was fixed or why it wasn't.
Only then merge (when the user has said to). Don't merge a PR the review
hasn't seen.

## Releases: cut one after every merge to main

Every PR merged to `main` ships as a release, cut by `cargo xtask release`
(`xtask/src/release.rs`). Stable releases are built in GitHub Actions
(`.github/workflows/release.yml`, started by the tag push); the build
commands live in `cargo xtask build-release`, shared with the local
fallback. Dev builds are built on the maintainer's Apple Silicon Mac.
A stable release also ships the relay (`rlord-relay` Linux tarballs and
the `ghcr.io/robot-lord/rlord-relay` image, `cargo xtask relay-image`)
and the Mac app's notarized `.dmg` (`build-release mac-app`, with its
Homebrew cask).
CONTRIBUTING.md has the full setup.

- **In each PR:** bump `[workspace.package] version` in `Cargo.toml` and
  commit the regenerated `Cargo.lock`. A tested PR ships as a **stable
  release**: a feature bumps the minor (`1.0.0` → `1.1.0`), a fix the
  patch (`1.1.0` → `1.1.1`). A **development build** (`-dev.N`, a GitHub
  pre-release of the next version: `1.2.0-dev.1`, then `-dev.2`, …) is
  optional, only for work that isn't ready yet. Every merge is still
  released (stable: CI builds every platform; `--local` when it is
  urgent). `cargo xtask check-version-bump` enforces a semver bump: CI
  runs it on every PR, and `.githooks/pre-push` before pushing a branch
  (enable once per clone with `git config core.hooksPath .githooks`).
- **After the PR merges, cutting the release is Claude's job.** Don't
  hand it back to the user. If you merge the PR, release right after. If
  you opened it, check `gh pr view <n> --json state` when you next act
  and release once it reads `MERGED`. If the user tells you it merged,
  release then. Release from the merged `main` (detached, so it works in a
  worktree while `main` is checked out elsewhere):

  ```bash
  git fetch origin && git checkout --detach origin/main
  cargo xtask release
  ```

  Then report the release URL to the user.

  The version decides the kind: a dev build is macOS only and a GitHub
  pre-release (installed by `[update] channel = "dev"`), built locally. For
  a stable release it pushes the tag, waits for the workflow
  (macOS + Linux tarballs, `.deb`/`.rpm`, Docker smoke tests, `SHA256SUMS`,
  provenance attestations, a draft GitHub Release), verifies the assets
  and attestations, publishes the draft, then updates the Homebrew tap and publishes to crates.io locally (those
  tokens aren't in CI). If it stops after the tag is pushed:
  `cargo xtask release --resume`. If Actions is down: delete the tag
  (remote and local), then `cargo xtask release --local`. It runs on
  macOS only and refuses a dirty tree, HEAD not on `origin/main`, or an
  existing tag (the PR forgot the bump). `cargo xtask release --dry-run`
  publishes nothing: it warns instead of refusing and prints what it
  would do. A dev build or `--local` still builds; a stable release
  built in CI stops after the checks (rehearse that with a release.yml
  dry run).

## Automation lives in `cargo xtask`

Project automation is Rust, in the `xtask` crate (`cargo xtask <task>`;
`cargo xtask help` lists the tasks). It gets the same compiler, tests,
clippy and fmt as the rest of the code and behaves the same on macOS and
Linux.

- Shell is for simple glue only: a short script that runs a few commands
  in order with little logic. Once it parses JSON or output, retries,
  keeps state or branches on many cases, move that logic into an xtask
  task and keep at most a thin wrapper that calls it.
- The exception is what end users run on a bare machine, where nothing
  else can be assumed installed: `scripts/get.sh` (POSIX `sh`),
  `scripts/install.sh` and `crates/rlord/update.sh` (bash) stay shell,
  small and portable. So do the glue scripts xtask runs inside bare
  distro containers (`xtask/src/smoke_in_container.sh`,
  `xtask/src/fresh_install.sh`), compiled into the task that runs them.
- The version rules, release targets and asset names are in
  `xtask/src/version.rs`; the packaging tools' versions and checksums in
  `xtask/src/tools.rs` (`cargo xtask install-tools`); Rust's in
  `rust-toolchain.toml`. A workflow or script that needs one asks xtask
  for it (release.yml takes the asset list from `release-preflight`).
  Repeated by necessity, so change them together: the `targets` in
  `rust-toolchain.toml`, and the target and tarball names the installers
  (`get.sh`, `update.sh`) use, since they run without xtask.
- Pure logic in xtask (parsing, naming, choosing) gets unit tests.

## Documentation

- `docs/` holds the official docs (indexed from `docs/README.md`): how
  rlord works now. They outrank working docs.
- Any effort bigger than a small fix gets a working doc in
  `docs/working/<effort>.md`, started at the beginning and kept current,
  with a `**Status:** in progress | shipped | parked | abandoned` top line.
  Deferred findings and owed follow-ups go there.
- When the effort is done, the PR that finishes it reconciles it: promote
  what lasts into `docs/` (and CLAUDE.md), repoint citations, `git rm` the
  working doc, and keep a trimmed residue in `docs/working-archive/` (with
  a row in its README) only if something is still owed.
- Any PR that makes an official doc wrong fixes it in the same PR.

## Dependency updates

Dependabot opens one grouped PR per week for Cargo and one for GitHub
Actions (`.github/dependabot.yml`), here and in `robot-lord/website`. Its
PRs don't bump the version, so `version-bump` fails on them: they need a
bump commit (the next patch, as a fix) before they can merge. CI's `advisories` job
(cargo-deny, `deny.toml`) fails on known-vulnerable dependencies; an
exception in `deny.toml` needs a reason.

**Whenever you open or update a PR in this repo, launch a subagent that
resolves open Dependabot PRs** in `robot-lord/robot-overlord` and
`robot-lord/website`. Don't wait to be asked: this is how Dependabot PRs
get handled without the user looking. For each one:

- robot-overlord: push a version-bump commit with the regenerated
  `Cargo.lock` (stay below any version another open branch has claimed);
- build, `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace`; fix
  breakage from major bumps in the same PR, or drop an update whose fix
  would be large or risky and say why;
- check the repo's Actions allow-list still permits every action used;
- wait for CI to go green, review the diff (changelogs of major bumps),
  squash-merge, and release (robot-overlord) as above. Website merges
  deploy through Vercel; confirm the site still loads.

## Other rules

- Don't touch the user's default tmux server in tests or scripts. rlord runs
  on its own socket (`tmux -L rlord`); tests use scratch sockets. In any
  test binary `tmux::socket_name` never resolves to `rlord` (it falls
  back to `rlord-test-<pid>`): keep every tmux spawn going through it.
- The `rlord` binary has no network code: HTTP servers, websockets, TLS
  and network-client crates belong in the opt-in web plugin
  (`crates/web`), and `cargo xtask check-deps` fails otherwise. A new
  browser action is an op on `web::OPS` (with its arguments and its
  `remote` flag: may a paired device call it?) and in
  `crates/web/ui/src/proto.ts`, with a test. Read "Web UI" in
  docs/architecture.md before changing either side.
- The phone page has a terminal: sessions and the overlord are reached
  through their pane (`pane.open`, a stream of the device's session),
  and only the screen that holds a pane types into it (control, in
  `crates/daemon/src/control.rs`). Read "Control" and "Panes on a
  device" in docs/architecture.md before changing either.
- The phone app (`apps/ios`, on the dark feature branch) has one network
  path: the device engine's relay link (`crates/e2e-client`). Its page
  has `connect-src 'none'`, and `cargo xtask check-deps` fails if `apps/`
  names a network API, or if `apps/ios` or `apps/shared` names a URL to
  load. A page feature reaches the phone as a remote op
  (`remote: true` on its `Op`, tested from a device in `web_api.rs`) and
  a `caps` check in `transport.ts`; the engine and the shell don't
  change. The remote API only grows within its `api` level
  (`remote_api.json` pins it); a removal or a changed shape bumps
  `web::API`. Read "The phone app" in docs/architecture.md first.
- The Mac app (`apps/macos`, dark like the phone app) shows the desktop
  page in one of two modes, each with one network path. **Remote** is
  the phone app's rule unchanged: the engine's relay link, and a bundled
  page under `connect-src 'none'`. **Local** loads the plugin's page
  from `http://127.0.0.1:<port>` in its web view and opens nothing else:
  only loopback (`127.0.0.1`, `[::1]`), never the relay host, never a
  name. The engine isn't started in local mode, and the local page gets
  the shell's bridge only (`rlordShell`: reauth now; badge,
  notifications, clipboard, keys later), never the engine's. The shell
  builds that URL in one file (`apps/macos/rlord/LocalPage.swift`),
  takes it from `rlord web url --json`, and its navigation policy and
  content rules refuse every other origin; a web link the user opens
  (http or https only) goes to the default browser (`NSWorkspace`,
  `Links.swift`), never into the web view. Its Info.plist's only App
  Transport Security key is `NSAllowsLocalNetworking`. `cargo xtask
  check-deps` checks each of these. The app has no updater and no other
  network code: an update comes through Homebrew or `rlord`. Remote
  mode's keys are Secure Enclave keys in the app's keychain access group
  (`MacKeys.swift`), as on the phone, so every build is signed by the
  team with a profile (`app mac` provisions it); there is no ad hoc or
  key-file fallback. Read docs/working/mac-app.md first.
- Remote access keeps three crate rules, each a `check-deps` check: the
  `rlord` binary links none of the e2e, relay or crypto crates (the
  daemon holds no keys); `rlord-relay` (`crates/relay`) links no content
  crypto and no part of rlord; `rlord_e2e` (`crates/e2e`) stays sans-IO.
  The plugin's only listener is the loopback one in `crates/web/src/main.rs`;
  only `crates/relay` binds every interface. Pairing, confirming and
  revoking devices are user-only: never an MCP tool, never a remote op
  (the one exception: a device may unpair itself, `device.leave`).
  A change to the protocol updates `docs/working/e2e-protocol.md` and the
  vectors (`cargo xtask e2e vectors`).
- rlord's tmux keys: every Alt/Meta (`M-`) key rlord binds goes through
  `tmux::bind_nav_keys`, which adds its macOS Option-character fallback
  (`keys::option_fallback`); never `bind-key` one directly. The back key
  must stay guarded: rlord refuses to start without it
  (`core/src/nav_keys.rs`). "Navigation between rlord and agent panes" in
  `docs/architecture.md` has both.
