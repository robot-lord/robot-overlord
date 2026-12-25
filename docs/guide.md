# rlord user guide

The README covers what rlord is and how to install it. This is the
reference: how each part works and what you can set. Keys are written the
Mac way (Option-O); on Linux that's Alt-O. Every key can be changed (`:keys`,
or ask the overlord).

Contents: [The overlord](#the-overlord) · [Creating sessions](#creating-sessions) ·
[Codex sessions](#codex-sessions) · [OpenCode sessions](#opencode-sessions) ·
[Usage limits](#usage-limits) ·
[The right-hand side](#the-right-hand-side-preview--details) ·
[Bringing in existing sessions](#bringing-in-existing-sessions) ·
[Archived sessions and past work](#archived-sessions-and-past-work) ·
[Remote Control](#remote-control-from-your-phone) ·
[Remote access through a relay](#remote-access-through-a-relay) ·
[The phone app](#the-phone-app) · [rlord's tmux](#rlords-tmux) ·
[Sessions and groups](#sessions-and-groups) · [Themes](#themes) ·
[Navigation and keys](#navigation-and-keys) · [Updating](#updating) ·
[The daemon](#the-daemon)

## The overlord

The primary way to drive rlord is the **overlord**: one long-running agent
session with rlord's MCP tools (pre-allowed; they act on the real UI you're
looking at). **Option-O** opens it as an overlay over whatever you're
looking at; say what you want.

It runs on any of the agents rlord runs: Claude Code, Codex or OpenCode
(`[overlord] agent`, or the setup dialog's first row). See "Which agent
runs the overlord" below for what differs. You can have one on each agent
and switch between them: see "An overlord per agent" below.

- **A strong model at medium effort** (`opus` / `medium` by default on
  Claude Code; on Codex, the best-priority "astra" model in its own
  catalog at `medium`, or Codex's own default when none matches or your
  Codex config sets `model`; OpenCode's default model, which
  has no effort setting). It does
  light work itself, in seconds: find and jump to sessions (`goto_session`,
  `show_list`), shape the list (`set_list_view`, groups), edit names, tags,
  notes and descriptions, answer from rlord's data ("what's waiting on
  me?"). Anything heavier it delegates: routine passes over many sessions
  go to cheaper subagents (tidy, import), research goes to a subagent, and
  work in a repo becomes a new session. An `[overlord] effort` you set
  yourself wins over the default (`low` for quicker answers, `high` for
  deeper ones).
- **Starting a session**: just tell the overlord ("start a session in ai to
  fix the flaky login tests"). The list's `n` form is a thin wrapper around
  the same thing, with optional hints: it sends your prompt and hints to
  the overlord and takes you there, where it asks if something is
  unclear; `ctrl-e` in it opens the prompt in your `$EDITOR` (e.g. vim).
- **It starts fresh after sitting idle.** After an idle hour (while
  you're not looking at it, and not while its last turn asked you
  something) rlord restarts it on a fresh conversation, so its context
  doesn't grow without end (`[overlord] fresh_after_mins`; 0 = never).
  Nothing is carried over: when you refer to something from before, it
  looks it up in its own earlier conversations (`recall`).
- **You can see that.** The overlord's row and its overlay's title say when
  the current conversation started and how many came before ("fresh 2h ago ·
  14 earlier"). With its row selected, the details pane lists the earlier
  conversations (when each ended, its turns, how it ended: an idle restart,
  your own `/clear`, a restart; its first prompt). `[` and `]` (or a click)
  show one in the preview; `enter` on one continues it (the overlord goes
  back to that conversation, and the current one joins the list); `esc`
  returns to the live pane.

Inside the overlay, Option-O (or Option-D) closes it, as does a click on
the ✕ at the right end of its top row. (tmux ignores clicks outside a
popup, so the status bar's hints can't be clicked while it is up.) The overlord sits at
the top of the list (◆ overlord); `enter` (or a double-click) on its row opens the
same overlay. Right-click the row for "Open full screen" to go into its
session instead, with its own lavender bar (outside tmux, where there is
no overlay, `enter` does that). When it moves you somewhere (a session, the list, a form) it
closes itself first. `rlord` always runs its TUI inside tmux (it starts a
`rlord` tmux session if you're outside one).

Quitting the list takes **Shift-Q** plus a confirmation. `q` and Ctrl-C only show
that hint.

First start with no overlord shows a setup dialog, everything defaulted, so
`enter` launches it. Its rows can be changed with ←/→: the **agent** (the
installed ones that can run the overlord; changing it resets the next two
to that agent's defaults), the **model**, the **effort**, and **Remote
Control**. What you pick is saved to `config.toml` under `[overlord]`, so
later starts reuse it; change it there any time. On every start rlord
checks the overlord's model: it reads what the agent actually ran from its
transcript and compares it with a per-tool table of latest models
(`crates/core/src/models.rs`). If it is on an older model, a dialog offers
to switch and restart, and the conversation resumes.
`rlord overlord status|model <m>|restart|open` does the same from the CLI
(`rlord overlord switch <agent>`: see "An overlord per agent").

Next, the first start asks **where you keep your code**: your code folder
(`[session] code_dir`). The repo finder scans it, and new repos go there.
rlord fills in a suggestion: the folder holding most of the projects it has
seen (Claude Code's project list, Codex's and OpenCode's sessions, rlord's
own sessions and repos, the folder you started `rlord` in), with what it
rests on ("14 of 17 projects rlord has seen"). ←/→ shows the alternatives;
type to change it. An optional box lets you describe it in your own
words ("work in ~/ko, personal in ~/proj"). `enter` sends the form to
the overlord as a message (description or not) and opens its overlay:
it checks the folder and saves it, asking you there first if the folder
doesn't exist (it creates it on your yes) or is your whole home folder
(the finder would then scan all of it). One macOS guards, like
`~/Documents/x`, is saved without checking, so create it yourself; a
system folder or a repo is refused. Nothing is saved from the form
without the overlord. `esc`
puts it off until the next start; `ctrl-d` there stops asking (with no code
folder, the finder then lists only repos you've used, unless `repo_roots`
is set). `:setup` opens it any time, and you can just tell the overlord
"my code is in ~/ko". From a terminal, `rlord setup [PATH] [-d TEXT]`
sends the overlord the same request (the folder, what the finder scans
now, your words) and you carry on with it (`rlord`, then Option-O, or
the web UI); it saves nothing itself.

### Which agent runs the overlord

Each agent gets the same thing in its own terms: rlord's tools without a
prompt, reading without a prompt, and a prompt for anything that writes or
runs a command.

| | Claude Code | Codex | OpenCode |
|---|---|---|---|
| rlord's tools | `--mcp-config` + `--allowedTools` | `-c mcp_servers.rlord.*`, approved by default | `opencode.json` in its folder (`mcp.servers.rlord`) |
| Everything else | asks (reading is allowed) | read-only sandbox; writes and anything outside it ask | asks (reading is allowed) |
| Instructions | `CLAUDE.md` | `AGENTS.md` | `AGENTS.md` |
| Subagents (tidy, import) | `.claude/agents` | `.codex/agents` | `.opencode/agents` |
| Effort | `--effort` | `model_reasoning_effort` | none |
| Remote Control | yes | no | no |
| Passing work to a session | `send_to_session` | `send_to_session` | `send_to_session` |

- Nothing is written to your own agent config: Codex gets its settings as
  command-line overrides (its folder is trusted for that run only), and
  OpenCode reads the config file in the overlord's own folder.
- **Codex** runs its hooks only once you've trusted them (`/hooks`); without
  that the overlord still works, and its status comes from Codex's own
  files a little later. Codex reports a conversation only with its first
  prompt, so a just-started overlord shows "your turn" once its screen is
  up.
- **OpenCode** runs the overlord's turns in its shared background server,
  like any OpenCode session.
- **Passing work to a session** ("tell the web app to also fix the
  footer"): the overlord sends it with `send_to_session`, whichever agent
  runs the overlord and whichever the session runs. Your words go as you
  said them, with the overlord's notes after them, labelled as its own.
  An OpenCode session gets it through OpenCode's own queue: it runs once
  the current turn is over. A Claude or Codex session gets it typed into
  its prompt, as if you had, once its turn is over. One that is working,
  or waiting on you, isn't typed into: the overlord says so, or (when you
  want it delivered anyway) it waits; a Claude session that is
  working then picks it up as its turn ends and carries on with it (at
  most three in a row, then it is typed in). Messages that wait add up;
  none replaces another. Stopped and archived sessions are refused. Each
  send is in the session's log.
- Right before typing, rlord looks at the session's screen. It holds off
  (the message waits, or is refused) while a dialog is up there (a
  permission prompt, a question: Enter would pick an answer), while its
  input holds text you typed and haven't sent (Claude and Codex), within
  10s of the last thing typed into it, or while you are typing in a
  terminal showing that session (used in the last 5s; typing to the
  overlord in its overlay doesn't count). A waiting message that is held
  back says why once in the session's log, and its row shows `✉`
  (`✉ draft` when unsent text holds it, `✉ stash` while waiting for
  Claude to restore a stashed draft; hover for why). A restart, stop or archive
  of the session waits for a paste in progress, and the other way round.
- In a **Claude** session, a draft doesn't hold a message for long. Once
  your unsent text has sat unchanged for 30s, rlord sets it aside with
  Claude Code's own prompt stash (Ctrl+S; "draft stashed" shows under
  the box) and sends the message. Claude Code puts your draft back by
  itself once that turn is over; rlord never presses Ctrl+S to restore
  it. Until rlord sees the draft back in the box, or you send a prompt
  of your own, further messages to that session wait (`✉ stash`). Claude Code's
  stash holds one draft, so rlord never stashes while one is already
  stashed, and stops trying in a session for 10 minutes when Ctrl+S
  didn't take the draft. If the message couldn't go in after the stash,
  or a minute after the turn your draft still isn't seen back, the row
  shows `⎘` ("draft may still be stashed"): with the box empty, press
  Ctrl+S to restore (Ctrl+S with text in the box overwrites the stash),
  or run `rlord stash-dismiss <session>` to tell rlord it's dealt with.
  A restart of the session loses the stash with the process (logged). If `~/.claude/keybindings.json` (rlord
  only reads it) binds Ctrl+S, or a chord starting with it, to anything
  else, or binds `chat:stash` to any other key, rlord leaves the stash
  alone and a draft holds messages as before. Codex and OpenCode have no
  stash: a draft holds.
- **A session whose context is nearly full** (70% or more) still gets
  the next piece of its work stream. When it is at "your turn", the
  overlord has rlord compact it first (`compact_session`), the agent's
  own way: `/compact` typed at a Claude Code or Codex session's prompt,
  or asked of Codex's or OpenCode's background server. The work waits
  and goes once the compaction is over. Only with nothing typed in its
  input and nobody typing in it; mid-turn, the work is just sent (the
  agent compacts by itself when it must). Messages to a session wait
  while it compacts. `rlord compact <session> [--then "…"]` does the
  same from your shell.
- `rlord overlord ask` (and the list's `n` form) won't type into the
  overlord while it waits on you, or while its screen shows a dialog: its
  Enter would answer it. Answer it first.
- **It types into sessions without asking.** `send_to_session` runs
  unprompted, like rlord's other tools; that is what lets the overlord
  orchestrate. rlord expects to be run by its user on a machine they
  trust, or over a remote connection they trust. Little untrusted text
  reaches the overlord: it works from rlord's own data and your requests,
  not arbitrary content. Prompt injection would take a setup very
  different from the one rlord is built for. Codex's read-only sandbox
  stops the overlord's shell commands reaching rlord's tmux socket, but not
  this tool. `[overlord] confirm_sends = true` makes each send (and
  `compact_session`, `resume_after_limit`, `set_auto_resume`) ask, for
  anyone who wants that (Claude then lists rlord's tools one by one
  without them; Codex sets their `approval_mode = "prompt"`; OpenCode
  adds an ask rule for each).
- The agent of the first overlord is chosen when it is set up
  (`[overlord] agent` applies only while there is none yet). An overlord
  never changes agent; you switch to another agent's overlord instead.

### An overlord per agent

Each agent can have its own overlord, with its own conversation. Exactly
one is **active**: the one Option-O shows, and the one `n`, `rlord
overlord ask` and everything else that talks to "the overlord" reaches.
The others keep running in the background, untouched, and switching back
finds each exactly where you left it. Use it when one agent is out of
usage, or to put the same question to another.

Switching is always yours: rlord never switches by itself. An agent's
overlord is started the first time you switch to it, with that agent's
default model and effort (the configured `[overlord] model` / `effort`
when it is the configured agent).

- **In the overlay**: with more than one agent installed, the top row
  shows each agent's marker, the active one highlighted
  (`✻ claude │ >_ codex`). Click one, or press **Option-S** to go to the
  next overlord that exists (`[tmux] overlord_switch`; "" turns the key
  off, and so does giving it the same key as `back`, `next`, `prev` or
  `overlord`). The key never creates one: a click on an agent without an
  overlord, `:overlord <agent>` or the CLI does. The overlay stays open and
  shows the other overlord.
- **In the list**: right-click the overlord's row for "Switch overlord to
  Codex" (one entry per installed agent), or `:overlord codex` in the
  command launcher (`:overlord` lists them).
- **CLI**: `rlord overlord switch codex`; `rlord overlord switch` lists
  the agents and which is active.

The overlord's row shows the active one (its agent's marker before the
name). Other overlords that are running show as `+` and their marker
after its status. Each restarts on a fresh conversation after sitting
idle, as one overlord does, and each can look up what you said to any of
them (their `recall` reads all the overlords' conversations), so "as I
said earlier" still works after a switch. Each lives in its own folder
(`overlord/`, `overlord-codex/`, … under rlord's data folder).

**Coming from the two-session overlord** (a front desk plus a "mastermind",
before 0.21): nothing to do. The mastermind's conversation carries on as
the overlord's, and the old front desk is stopped and archived (as
`overlord-front-desk`). `mastermind_model`, `mastermind_effort` and
`mastermind_fresh_after_mins` in `config.toml` still work as the overlord's
`model`, `effort` and `fresh_after_mins`; a `model` or `effort` you set
yourself wins over them. With no effort set, it runs at the default
(medium).
`[tmux] mastermind` is ignored.

`enter` on a stopped session resumes it and attaches.

Sorts (`o` cycles them, `O` reverses; the time column follows the sort):

| Sort | Newest first by |
|---|---|
| **last message** (default) | the last message from you, the agent, or the overlord sending to it (a resume or a status flip alone doesn't count) |
| **last prompt** | the last message *you* sent: what you were just working with |
| **status change** | the last time it started, stopped, finished or needed you |
| **created** | when it started |
| **name** | A–Z |
| **usage** | most used first, by what the Usage column shows |

The details card breaks the times down.

**Dividers.** Sorted by time, the list draws a soft dashed line where its
rows get older than a time you choose: by default
`╌╌ older than 24 hours ╌╌` and `╌╌ older than 1 week ╌╌` in the
last-message and last-prompt sorts, so today's work and this week's stand
apart from the rest. Each sort by time (last message, last prompt, status
change, created) has its own times, and several make several lines. A
line shows only with rows on both sides of it; the overlord's row and
pinned sessions sit above the sort and never take one. Reversed (oldest
first), the same lines read `newer than …`. Sorted by usage while the
Usage column shows context %, a line can split the sessions by how full
their context window is: `70% full or less` (most used first) or
`over 70% full` (reversed); none by default, and none while the column
shows turns or tokens. Name has none. A line isn't a row: `j`/`k`, the row
numbers and the counts pass over it.

The toolbar shows the current sort's times beside it (`┄ 24h 1w`; `┄ off`
without any). `-`, a click on `┄`, a click on a line, or `:dividers`
opens their settings: a row per sort with its times as chips, and a
`Context %` row for usage. `+` adds one from the presets (1h, 4h, 24h,
3d, 1w; for context 50%, 70%, 80%, 90%) or one you type (`30m`,
`90 min`, `2d`, `1w`, `75%`), `x` removes the one picked, and the
`Dividers` switch turns them all off (each sort keeps its times). Each
change is saved to `config.toml` at once, the rest of the file as you
wrote it:

```toml
[list.dividers]
enabled = true
activity = ["24h", "1w"]  # last message (the default sort)
user = ["24h", "1w"]      # last prompt
state = []                # status change
created = []
usage = []                # usage sort, context % only, e.g. ["70%"]
```

The overlord can set them too ("split the list at yesterday", "a line at
a week ago"); the list shows its change at once.

**The Usage column** shows how much each session has used, in one of three
measures, and its header names the one shown (**Turns**, **Tokens** or
**Context**):

- **turns** (default): prompts you typed;
- **tokens**: tokens the agent took in new or wrote (cache re-reads don't
  count);
- **context**: how full its context window is, e.g. ` 42%`. `–` when
  rlord doesn't know the model's window.

Switch it with `U` (turns → tokens → context), by clicking `Σ turns` in
the toolbar, with `:usage turns`, `:usage tokens` or `:usage context`, or
by asking the overlord. Until you pick one, the column shows
`usage = "turns" | "tokens" | "context"` from `config.toml` (default
turns). Once you pick one, any of those ways, rlord remembers it across
restarts of the list and the daemon, over the config. `:usage default` (or
asking the overlord to reset it) forgets the pick and goes back to the
config's `usage`.
On a narrow screen the toolbar drops the measure's name first (`Σ U`),
then its keycap with the others (`Σ`). Numbers keep to four characters
(`999`, `1.2k`, `45k`, `3.1M`), and the column keeps its width whatever it
shows, so nothing jumps. Clicking its header sorts by it (again: reverses);
the usage sort is a sort like the others, by whichever measure the column
shows (sorted by context, the header shortens to `Ctx % ▼`; the values
stay put). The details
card always has all three.

As the list narrows, its columns give way in this order: Project first,
then Groups (shrinking to a count, `#3`, before it goes), then names
shrink to their minimum (the time column's header shortens on the way),
and Usage only at the smallest widths. Under 60 columns (a phone) the
list is laid out for names instead: Status shows only its symbol, the
time column only its value (`12m`), and the name takes the rest. The
groups tab's group column drops its counts there.

Headers that can change read in a quieter blue: the time column (it
follows the sort) and the Usage column (it follows `U`). The one the list
is sorted by is bright, with its arrow; fixed headers (Name, Status,
Groups) are plain. The toolbar's sort and `Σ` controls use the same
quieter blue for what they're set to. Clicking `Σ` works even if `U` is
bound to something else (then it has no keycap). rlord reads these
from the agents' own transcripts (Claude Code and Codex JSONL, OpenCode's
database), only what was appended since it last looked; no model calls.
`rlord ls` has a USAGE column too (`--usage tokens`, `--sort usage`);
without `--usage` it shows (and sorts by) the same measure as the list.

Add standing instructions in `~/.config/robot-overlord/overlord.md`. They're
appended to the overlord's built-in instructions, which are written to its
folder as `CLAUDE.md`, `AGENTS.md` and `GEMINI.md` on each start. Your usual
global files (`~/.claude/CLAUDE.md` and friends) still apply.

## Creating sessions

Every session is created with the defaults under `[session]` in your config:
the coding tool (`claude`), the **model** (`--model`, default `opus`; the
picker offers `models`), and **workspace = true** — each session gets its own
git worktree at `<repo>/.worktrees/<branch>` (the dir is
`workspace_dir`, excluded via `.git/info/exclude`, never touching your
`.gitignore`). Set `default_repo` and the form opens on it.

**A new branch starts from the latest default branch**: rlord fetches it
(waiting a few seconds at most) and starts the session's branch at its
newest commit, not at whatever your main checkout has. Offline, it uses
the last fetched commit and the session's background says it may be
behind. An existing branch is checked out as it is, and a session in a
plain folder runs where you left things. `base = "head"` under
`[session]` goes back to starting at the main checkout's `HEAD`, with no
fetch. For one session, the forms' **base** hint (default: your `[session]
base`) takes a branch to build on (`feature/x`, or `origin/feature/x`
for the remote's) or `head`. rlord never moves your `origin/*` refs: its
fetches go to its own refs (`refs/rlord/latest/…`).

**The overlord reads the latest code too.** Before it (or a subagent)
reads or answers anything about a repo's code, it calls `repo_latest`,
which keeps one read-only checkout per repo at
`<repo>/.worktrees/.rlord-latest`, moved to the newest commit of the
branch asked for (detached; anything edited there is thrown away). From
a shell: `rlord latest [REPO] [--ref B]` prints its path and commit;
`rlord latest --list` shows them, `rlord latest --prune [REPO]` (or `--all`) removes
them (unused ones go by themselves after 30 days).

In the TUI, `n` asks the **overlord** to launch a session. Write what you
want, as long as you like, and adjust the defaults (repo, or "let the
overlord pick"; model; worktree; tags, prefilled with the group you're
viewing). `Enter` adds a new line in the
request; `shift-enter` (or `ctrl-s`) sends it. The overlord names the session and launches it.
Sending it takes you straight to the overlord's overlay: the form only
sends it a message, and you can type the same request there yourself.
The overlay's top row says so while the request is on its way (the
overlord may still be starting) and for a moment after; if it can't be
sent, the form comes back with why. It may ask a quick question or do a little
groundwork first; say "launch as is" in the request to skip that. The
session's first prompt is your request word for word. What the overlord
found (file paths, your answers to its questions, related sessions) goes
to the session separately, as **background**: labelled as the overlord's
notes, not your words and not instructions. Claude Code and Codex get it
from rlord's hooks when the session starts (Claude Code without rlord's
hooks: as an added system prompt); Codex with untrusted hooks and
OpenCode get one line after your words naming the file it is in
(`~/.local/share/robot-overlord/sessions/<id>/context.md`). The overlord
can add to it later and show it to you. From
anywhere: `rlord overlord ask "…"` (or pipe text in) sends the overlord any
message.

There is no form to launch a session yourself: new sessions go through
the overlord (the `n` form, or just ask it, or ask any of your sessions).
Unsure of the repo or what you meant, the overlord says its plan in one
line and waits for your yes. In the `n` form, `Enter` on the
repo line opens the repo list — default first (★), then
every repo you've used, most recent first — plus "find another repo…" (a
filter-as-you-type finder, MRU first; a typed path that is a repo is offered
too) and "no repo — plain folder…".

The finder scans your code folder (`code_dir`) to `repo_scan_depth` (3),
plus any folders in `repo_roots` (`repo_roots = ["~/work"]`). Until you
set a code folder, or say "don't ask again" on the form, it scans `~`;
after that with none set (and no `repo_roots`), it lists only repos you've
used. It stays out of folders where
reading could stall, and says which it skipped: on macOS the folders that
raise a privacy prompt (`~/Desktop`, `~/Documents`, `~/Downloads`,
`~/Movies`, `~/Music`, `~/Pictures`, `~/Library`, anything under
`/Volumes`), and on every system another disk or network mount below a
scanned folder. It never follows a symlink. A folder you named is always
scanned, wherever it is: your code folder and each `repo_roots` entry
(`repo_roots = ["~"]` with `code_dir = "~/Documents/code"` still scans
`~/Documents/code`; a code folder on another disk is scanned too), and
nothing else in those places is. A repo you've run a session in always
shows, as a repo you've used. From the CLI: `rlord new [--repo R | --project DIR]
[--no-workspace] [--branch B] [--model M] [--name N] [prompt…]`;
`rlord repos` lists known repos; `rlord setup [PATH] [-d TEXT]` asks the
overlord to set the code folder.

A new repo goes in the code folder: ask the overlord for work that needs
one and it launches the session there, telling it where to create it.

### Forking a session

A fork is a new session that starts from a copy of another session's
whole conversation and goes its own way: try another approach without
losing the first, or branch off a side question. The original is left as
it is. In the list, `f` opens a small form on the selected session: what
the fork should do first (optional: left empty, it opens idle at its
input), then its name (left empty: `<original>-fork`, or the next one no
session has) and, for Claude Code and Codex
sessions in a repo, where it works (the same folder, or a new worktree).
`Enter` forks it, with no overlord turn. Or ask the overlord ("fork the
auth session and try a token bucket instead"), or from the CLI: `rlord
fork <session> [prompt…] [--name N] [--model M] [--worktree [--branch
B]] [-a]`.

- **Same agent, same model** (unless you name another), same group, tags
  and description, and the original's background from the overlord. Not
  its notes: they are yours, per session. The fork's background adds a
  line saying what it was forked from and when.
- **Same folder by default.** Both sessions then work on the same files;
  rlord says so when the original is still running. A new worktree
  (`--worktree`, or the form's choice) is branched from the original's
  last commit, and the fork works in the same subfolder of it as the
  original: changes not committed there (new files too) don't come
  along. OpenCode forks always stay in the original's folder (its server
  gives a fork its parent's folder).
- **A working original** forks as far as its last finished step; a
  nearly full context window is pointed out (a fork starts with all of
  it: when the new work only needs to know about the original, a new
  session with it as `related` is cheaper).
- **How each agent forks**: Claude Code `claude --resume <id>
  --fork-session`, Codex `codex fork <id>` (always in the pane, even when
  the original runs on Codex's background server), OpenCode through its
  server, then `opencode -s <fork>`. An archived session can be forked
  while its folder is there.

A fork shows `⑂` before its name; its details say what it was forked
from, and the original's say its forks (`rlord show` too).

### Sessions that change folder

A Claude Code session can move itself into another worktree (its
`EnterWorktree`) and keep its conversation there. rlord follows it: the
list's folder, worktree and branch change with it, and a restart resumes
it in the new place. If the folder its conversation is filed under is
gone, the restart is refused and says how to bring it back (`git
worktree add <folder> <branch>`); rlord never starts a session in a
folder that is gone.

To point a session somewhere by hand: `rlord move <session> [path]`, or
ask the overlord. Without a path rlord finds the conversation on disk and
uses its folder. It changes rlord's record only, never any files, and
works for Claude Code sessions.

### When a session's folder is gone

Removing a worktree doesn't lose the session: the session, its
conversation and the folders it has lived in stay with rlord. The list
marks its folder `(gone)` (search `folder:gone` lists them), the details
say `gone · enter to recover`, and `rlord attention` names a running one.
rlord does nothing about it by itself.

Press `enter` on it (stopped): if its Claude conversation is filed under
another folder that is there, rlord follows it as always; otherwise a
dialog opens at once and lists the ways back, the usual one first:

- `r` **Recreate**: the worktree back at the same path on its branch (a
  new branch of the same name, from its last commit or the main branch,
  when the branch is gone too). Nothing in the agent's own files changes.
- `b` **Its branch**: the branch is checked out somewhere else; continue
  there.
- `h` **Main checkout**: continue in the repo's main checkout.
- `m` **Move…**: continue in a folder you name.
- `x` **Archive**: keep it, out of the list. The dialog says when its
  branch is merged, but never archives by itself.

Continuing in another folder works for Claude Code and Codex. A Claude
conversation is copied into the new folder (the original stays where it
was); a Codex thread resumes by id. An OpenCode session can only be
recreated in place (OpenCode keeps its folder) or archived. After the
fix rlord restarts it and opens it.

Without the list: `rlord move <session> --recreate`, `rlord move
<session> --main`, or `rlord move <session> <path>` (each with
`--restart` to start it after); `rlord restart` on a gone folder prints
these. Or ask the overlord.

### When something fails

When something you asked for doesn't happen (a restart, stop, archive, a
rename, opening a session), rlord says so in an error dialog rather than
only on the bottom line. `esc`, `q` or a click outside closes it; `o`
sends the error to the overlord and takes you there (it knows what you
tried and the session's facts); `c` copies the text; a dialog that can
fix it (a gone folder) lists the fixes, `enter` runs the first. Errors
that come while a form is open wait until you're back in the list.

## Codex sessions

A session runs on Claude Code, the Codex CLI or OpenCode (next section).
Pick per session: the
`Agent` hint in the new-session form, "start a Codex session to …" to the
overlord, or `rlord new --agent codex`. `[session] agent` sets the default,
`codex_model` Codex's default model (empty: Codex's own); the model picker
offers Codex's own model list.

No Codex yet? `rlord agents` (or asking the overlord, or picking Codex in
the form) gives the install command for your machine to run yourself;
rlord doesn't install agents. Sessions run inline (`--no-alt-screen`), so
tmux scrollback and copy-mode search work as they do for Claude.

Set up once:

```sh
rlord codex install-hooks    # or `rlord install-hooks` for every agent
```

then start `codex`, type `/hooks`, and trust the `rlord hook emit codex`
entries. Codex runs a hook only after you've trusted it. Until you do,
Codex sessions still work: rlord finds each conversation in Codex's own
index and reads working / your turn from its transcript, a few seconds
late and without "needs you".

What works: launch, attach, stop, resume (`codex resume`), fresh
conversation, status, the list and its `agent:codex` filter, preview,
search and history (also over Codex conversations started outside rlord,
with `--everywhere`), triage excerpts, archive summaries (written by Codex
itself, read-only and without saving anything; `[archive]
codex_summary_model`).

The overlord can run on Codex (see "Which agent runs the overlord").

**On Codex's shared background server** (`[session] codex_daemon =
true`; off by default): new Codex sessions run their conversation on
Codex's per-user background server instead of in the pane. The turn
keeps going when the pane closes, and a restart attaches to it again.
The session's details say "codex: shared server". rlord usually starts
that server itself, and never updates, restarts or stops it; `rlord
agents` shows its version when it differs from your `codex` (it updates
itself). Stopping or archiving such a session interrupts its running
turn first, and says so if it wouldn't stop. The overlord stays in the
pane (its settings are `-c` flags, which Codex runs only in the pane).
Not followed yet on the server: `/clear` or `/new` in the session (it
stays on its first thread), and "needs you" from a sub-agent's prompt.

Avoid starting turns on the same conversation from another Codex client:
rlord can't always tell, and may type a message (or a usage-limit
"continue") into that turn. Daemon mode has been checked on macOS only
so far.

Not yet: sub-agent tracking. Remote Control is Claude Code only: Codex's
waits until Codex makes it official. A session blocked on a permission
prompt shows "needs you" only with trusted hooks.

## OpenCode sessions

A session can also run on [OpenCode](https://opencode.ai): the `Agent`
hint in the form, "start an OpenCode session to …" to the overlord, or
`rlord new --agent opencode`. It needs **OpenCode v2** (`rlord agents`
says when yours is older, with the command that upgrades it). `[session]
opencode_model` sets its default model (`provider/model`; empty:
OpenCode's own choice); the model picker offers what `opencode models`
lists.

There is nothing to set up: no hooks. OpenCode v2 runs one background
server for all your sessions and its screen is a client of it, so rlord
follows the server instead: working, needs you (a permission request or a
question) and your turn come from its event stream, for the sessions rlord
launched. If the server isn't running, the session's screen starts it.

What works: launch, attach, stop, resume, fresh conversation, status, the
list and its `agent:opencode` filter, preview, search and history (also
over OpenCode conversations started outside rlord, with `--everywhere`),
triage excerpts, archive summaries (asked of OpenCode's server from the
session's own context, adding nothing to the conversation; when it is too
big, from excerpts on `[archive] opencode_summary_model`).

Good to know:

- OpenCode's screen is full-screen, so **tmux has no scrollback for it**:
  scroll inside OpenCode. rlord's search and history read OpenCode's own
  database instead.
- OpenCode's screen takes no model flag and creates a session only with
  its first message, so rlord creates the session first (through
  OpenCode's own `opencode api`), with the model you picked, and then
  opens the screen on it. That step gets ten seconds. If it fails, what
  OpenCode said shows in the pane for a moment, and the session still
  starts, on OpenCode's default model; rlord then sets the model once it
  can, and the session's log (`rlord log`) says so, or says that it
  couldn't.
- Resuming keeps the model the conversation has in OpenCode (you may have
  changed it there), not the one it was launched with. Only a conversation
  OpenCode doesn't have is created again, with the launch's model.
- rlord follows the conversation it launched. A new session or tab you
  open inside OpenCode's screen isn't followed.
- A turn runs in the server: closing the screen stops the rlord session,
  not necessarily the turn.

The overlord can run on OpenCode (see "Which agent runs the overlord").

Not yet: importing OpenCode
conversations started outside rlord, sub-agent tracking, Remote Control.

## Usage limits

When an agent stops a session because you've hit a usage limit, rlord
shows it in place of the session's status: `◷ till 3:00pm` in the list,
"limited until 3:00pm" in the details. It reads this from the agent's own
record of the limit, reset time included: Claude Code's limits, Codex's
ChatGPT-plan limits, and OpenCode's own (free, Go and Console budget
limits). A limit whose reset time the agent doesn't record (an API key
out of credit, another provider's quota) doesn't show. A session stays
limited until the limit resets or you use it again.

To have limited sessions carry on by themselves once the limit resets,
ask for it:

- tell the overlord ("I hit the limit, pick these up when it resets"),
- `rlord resume-after-limit` (every limited session), or
  `rlord resume-after-limit web-fix api-tests`,
- right-click a limited session: "Resume after limit" (or
  `:resume after limit`).

A minute after the reset time, each of those sessions is sent a short
message (`[limits] resume_message`, "continue" by default;
`--message "…"` for another), typed in the way the overlord's
`send_to_session` types. A session you used in the meantime is left
alone. If the limit hits again, it waits for the next reset. A scheduled
resume shows as `↻` next to the time and survives restarting rlord.
Nothing is resumed unless you ask, or turn on auto-resume (below).

Or have rlord do this for every limited session by itself:
`[limits] auto_resume = true` in `config.toml`. Each session stopped on a
limit then gets a scheduled resume as above, except the overlords (switch
agents instead); cancel one and it stays cancelled for that limit.
`false` never resumes on its own. Until you choose, it is off. The
code-folder form offers it as an optional row ("ask me later" by default), and
the first time a session hits a limit a dialog asks (`y` on, `n` off, Esc
asks again next start). You can also ask the overlord to turn it on or
off. The answer goes in your `config.toml`. Edited there by hand, it takes effect
on `rlord reset` or the next start. Turning it off drops the resumes it
scheduled; ones you asked for stay. None of the
agents picks itself up when a limit resets (Claude Code's
"auto-continue" is in its Desktop app only), so rlord does it. An
OpenCode session is never resumed while OpenCode is counting down its
own retry ("retrying in …").

To call a scheduled resume off: right-click the session, "Cancel
scheduled resume" (or `:cancel resume`), `rlord resume-after-limit
--cancel [sessions]` (no sessions: every scheduled one), or ask the
overlord. The session stays limited; it just won't be sent anything.
`status:limited` in the search box (or `rlord ls status:limited`) lists
the sessions waiting on a limit.

If it is the overlord's agent that is out of usage, switch to another
agent's overlord ("An overlord per agent", above): the overlay's top row
says "out of usage until …" when the active one is limited.

## The right-hand side: preview + details

The preview is the session's live pane, in colour (captured with ANSI
attributes), refreshed every `preview_refresh_ms`; `l` swaps it for the event
log. It is a quick glance: the **details** card under it takes most of
the column (three fifths, or `details_height` rows if more). The card has
agent/model/status, repo and branch,
working dir, the four timestamps, tags and group (all of them, wrapped
over as many lines as they need) — plus two fields you write:
a **description**, a short paragraph the overlord keeps current (what the
session is doing, where it stands, what's next; shown in blue, wrapped over
as many lines as it needs; `D` edits it on one row, line breaks shown as
spaces and kept unless you change it, or `rlord describe <ref> <text>`) and
free-form **notes** (`E` opens `$EDITOR`; `rlord notes <ref> [--set|--file]`).
Its **status** line spells out the status in words, with background
tasks (what they are and how long ago they started) or a usage limit;
its `shells`, `remote` and `agents` rows cover background shells,
Remote Control and sub-agents. Hovering the pointer over a row in the
list shows a small popup that explains every mark in the row's Status
column, one line each, in the column's order and colour: the mark as the
list draws it, then what it means (`◔ bg 2 — waiting on 2 background
tasks: …`, `⇄ — Remote Control connected: reachable from the Claude
app.`, `⚙1 — 1 sub-agent running.`, `⋯ — still loading its sub-agent
counts.`). In a narrow list, where the status is its glyph alone, the
line spells out the label (`○ — your turn: …`). Marks the column has
no room for come after the rest, marked "(not shown in this width)".
`?` lists every status symbol. `rlord show <ref>` prints the same card,
with the popup's lines (every mark but `⋯`, which only the list knows)
under their own labels. The list always wins on space: it keeps its
width and the preview drops out first when the terminal is narrow.
Where its `list_width_pct` share is too narrow for a readable name, Status,
the time column and Usage, the list borrows that much from the preview,
leaving the preview at least 40 columns or 30% of the width. It never takes
less than its share. Usage needs a list of at least 59 columns (the side layout
gives the list 60 whenever the terminal has them); with the
default 50% it sits beside a readable name from about 120 columns. The
groups tab doesn't borrow: it keeps its share.

**Sub-agents** are tracked from outside the pane: Claude Code's `SubagentStart`
/ `SubagentStop` hooks plus the per-agent `meta.json` and transcript Claude
writes under `~/.claude/projects/<slug>/<session>/subagents/`. The details
card lists each one (type, description, running/done + duration, result line,
tokens); the session list shows `⚙N` while any are running; `rlord subagents
<ref>` prints them. Sessions that ran before the hooks existed are backfilled
from disk on first view.

## Bringing in existing sessions

rlord can adopt agent conversations you started elsewhere: in a terminal,
another session manager, or the desktop app. It finds them in the agents' own
files (Claude Code's `~/.claude/projects/`, Codex's `~/.codex/sessions/`
and thread index), so it doesn't matter what started them.

- **Offered on first run**: while rlord has no sessions besides the
  overlord and Claude Code or Codex conversations exist, it offers this
  once the code-folder form closes. `y` sends the overlord a message
  asking it to import your sessions and opens it, `d` stops asking, Esc asks
  again next start.
- **Ask the overlord**: "import my sessions from the last month". It proposes
  which to import, archive or skip, with names and groups. Nothing is
  imported until you approve the list.
- **By hand**: `rlord import` lists conversations rlord doesn't track yet,
  most recently active first (`--since 30d`, `2w` or `12h`, measured by the
  last exchange, not when it started). `rlord import <id>...` imports them;
  `--name`, `--archive` and `--recreate-worktree` are optional.
- An imported conversation is a stopped session. Opening it resumes the
  conversation in its original folder.
- If its folder is gone but the branch still exists, the worktree can be
  recreated in place. Otherwise it can only be imported as archived history.
- Close a conversation in its old home before resuming it in rlord. Two
  copies running at once fork the transcript. The listing flags
  conversations that look open elsewhere.

Claude Code and Codex conversations can be imported; OpenCode's can't yet.
Headless runs (`claude -p`, `codex exec`) and Codex sub-agent threads
aren't listed.

### Coming from Agent Deck

Moving over from Agent Deck (or another session manager) is a plan you
make with the overlord, not a copy of your old setup. Tell it "I'm moving
over from Agent Deck"; the first-run offer says so too when `agent-deck`
is installed.

- rlord reads Agent Deck (`agent-deck list --json -all`, and each
  profile's `agent-deck status --json` when the listing leaves the status
  out) and matches its sessions to the conversations it found. It never
  stops or changes anything there.
- The overlord summarises your setup there (sessions, groups and how deep
  they nest, stale ones, near-duplicates, what still runs) and proposes a
  layout for rlord with reasons: fewer, flatter groups, clearer names,
  stale work archived or skipped. Change it as much as you like, or keep
  your old layout. Nothing is imported until you approve.
- `rlord import` shows each conversation's Agent Deck title and group, and
  lists the Agent Deck sessions it couldn't match, with why (Gemini or
  shell sessions, another machine, or older than `--since`).
  `rlord import <id>` applies none of it: the name is what `--name` gives
  (else the folder's), with no group.
- A conversation still running in Agent Deck (or one whose state Agent
  Deck didn't report) is imported stopped, like any other. Stop it there
  first (`agent-deck session stop <id>`; the listing and the import give
  the exact command), then open it in rlord. Running it in both forks the
  conversation.
- Only Claude Code and Codex sessions can come over from Agent Deck.

## Archived sessions and past work

Archiving a session (`x`, or asking the overlord) keeps it as a record: it
can't be opened again until it's unarchived (`u`), and where a live session
shows its pane, an archived one shows **what it did**: a short summary
written when it was archived, plus its notes and dates.

`a` (or `:archived`) switches the list to archived sessions. The list and
details panes sit on a faint tint (warm on most themes, a grey tint on
rlord-dark) and the list's title reads **Archived** in yellow, so it
can't pass for the live list. `esc` (or `a` again) goes back. Anything
nearer takes `esc` first: an open popup, the search filter, and inside a
group `esc` returns to the group list first.

The summary is written once, in the background, on a cheap model (`[archive]
summary_model`, Haiku by default). Claude reads a fork of the whole
conversation (`--resume … --fork-session`, nothing saved, no tools; the
session itself is untouched); a conversation bigger than
`summary_max_tokens` is summarized from its first prompt and last messages
instead. `:summarize` (or the overlord's `summarize_sessions`) writes or
redoes one.

**Searching past work.** The list's search matches descriptions, notes and
summaries too. To search what sessions actually said and did:

    rlord search auth refresh            # every word, in one message
    rlord search auth refresh --everywhere   # also Claude conversations outside rlord
    rlord history <session> --around <line>  # read around a hit

It searches each session's transcripts in place (including the ones before
a `/clear`), with ripgrep's engine built in: nothing to install, and a
search over hundreds of MB takes well under a second. The overlord has the
same as `search_history` / `read_history` ("we did this before, find it";
with one session, "what happened in X?"), and uses them to carry earlier
decisions into a new session. Its own conversations aren't in these
results: it reads those with `recall`. Any session can run `rlord search`
itself.

## rlord's MCP server in any session

Any agent session, in rlord or not, can add rlord's MCP server to look up
other sessions. It is read-only: it lists sessions and their details,
reads their screens, searches and reads their history (`search_history`,
`read_history`, `recall`), and lists groups, repos and keys. It changes
nothing and starts nothing, not even the daemon: with no daemon running
its tools return an error. Add it like any other stdio server:

    claude mcp add rlord -- rlord mcp       # Claude Code (add --scope user for every project)
    codex mcp add rlord -- rlord mcp        # Codex (~/.codex/config.toml)
    opencode mcp add rlord -- rlord mcp     # OpenCode (add --global for every project)

Tools that change things (sending to a session, stopping, archiving,
renaming, tagging, moving the user's view, creating sessions) aren't on
this read-only server: a call to one is refused. rlord serves them to
the overlord (`rlord mcp --overlord`) and, with a permission prompt, to
the sessions it starts (below).

## rlord's tools in your sessions

Every session rlord starts gets rlord's tools as its own MCP server,
`rlord_session`, bound to that session. With them it can look up its
own brief, related sessions and any session's history, and also start,
fork, message, stop, tag or describe sessions, on its own or when you
ask it to ("start a session for the API half", "tell the docs session
the schema changed").

- **Look-ups run unasked. Anything that changes a session or your
  screen asks you first**, through the agent's own permission prompt,
  the same as a shell command would. To let one run unasked, allow it
  in your own agent settings (in Claude Code, "always allow" on the
  prompt, or an allow rule for `mcp__rlord_session__<tool>`).
- What a session does is recorded as that session's: a message it sends
  says it is from that session, not from you or the overlord; a session
  it starts says who started it in its log, its background and its
  first prompt, and is linked to it.
- A session can't stop, restart or message itself (Remote Control on
  or off restarts it too), or touch or read the overlord. rlord caps how many sessions sessions start (10 an hour
  from one, 20 from all of them) and how many messages one sends (30
  an hour), as a backstop for a session running without prompts.
- The overlord's own upkeep tools (`triage`, `recall`, the forms, the
  import flow, resuming sessions after a usage limit and the
  auto-resume setting) aren't served to sessions.
- Look-ups can read any other session's screen and history unasked:
  text from one session can reach another's context.
- Codex on its background server and OpenCode get no MCP server (it
  would mean writing your agent config). They call the same tools
  through their shell, `rlord context <tool>` (`rlord context help`
  lists them; `key=value` pairs take `true`/`false`, numbers and comma
  lists where the tool wants them, or pass `--json '{…}'`), and every call
  goes through their shell's permission prompt, look-ups included. It
  needs rlord's socket, so a sandboxed agent (Codex) is told to run it
  outside its sandbox.

## Remote Control (from your phone)

Claude Code's [Remote Control](https://code.claude.com/docs/en/remote-control)
lets you continue a session from the Claude app (Code tab) or claude.ai while
it keeps running on this machine. rlord manages it per session:

- **Ask the overlord**: "turn on remote control for the web app". It
  replies with the link, or with the reason it can't. The overlord has it
  too (offered once, and in the first-run setup): rlord keeps it running so
  it's always there when you're away ("rlord overlord" in the app).
- **By hand**: `rlord remote` lists what's connected; `rlord remote <session>
  on|off [--now|--when-idle]` turns it on or off.
- It's a launch flag, so turning it on or off restarts the session (the
  conversation resumes); rlord never types into a session. If the session
  has work going (its turn, sub-agents, a background command, a prompt
  waiting on you, unsent text), it asks first: restart now, or as soon as the work is done. It's
  remembered: every later restart, resume and fresh start connects it (or,
  turned off, keeps it off: a plain resume would reconnect it).
- A connection that drops (e.g. a long time offline) shows as failed;
  turning it on again restarts the session to reconnect.
- The list marks connected sessions with ⇄ (red when it can't connect).

It needs a claude.ai login on a Pro, Max, Team or Enterprise plan, against
Anthropic's own API: not an API key, Bedrock, Vertex, Foundry or a custom
`ANTHROPIC_BASE_URL`. rlord checks this up front and says why when it's not
available. On Team and Enterprise an admin must allow it first; rlord can't
see that setting, so a session that never connects is reported as such
after a few tries. While connected, the conversation is also stored on
Anthropic's servers.

## The web UI

rlord can show the list, the overlord and any session in your browser, on
this machine only. It's an opt-in plugin, `rlord-web`, that rlord doesn't
ship with:

```sh
rlord web            # the first time: asks, installs the plugin, then opens the browser
rlord web install    # just install it (--yes: don't ask)
rlord web url        # the link, to open yourself (--json: as JSON, for scripts)
rlord web status     # installed? running? on which port?
rlord web stop       # stop it (rlord web starts it again)
rlord web new-token  # a new link: the old one stops working, open pages disconnect
rlord web remove     # delete the plugin and its token
```

In the list, `:web` opens it too, once it's installed.

- **Installing** downloads the plugin for your rlord's version from the
  same GitHub release (`gh` when it's logged in, else `curl`) and checks it
  against a SHA-256 built into rlord: rlord only ever runs the exact
  plugin it was released with. `rlord update` updates an installed plugin
  along with rlord; after `brew upgrade` or a newer package, run `rlord
  web install` again (`rlord web` says so). Release installs only (get.sh, Homebrew, `.deb`,
  `.rpm`): a `cargo install` or a build from source runs an `rlord-web` it
  finds beside itself (`cargo build -p robot-overlord-web`).
- **It listens on `127.0.0.1` only** (port 47811), so only this machine can
  reach it. The link `rlord web` opens carries a token, and anyone with the
  link can drive your sessions as you do: keep it private, and
  `rlord web new-token` if it leaks. The browser remembers it, so later
  visits to `http://127.0.0.1:47811/` need no token.
- **It runs with the daemon.** `rlord web` starts it until the daemon
  stops; to start it with the daemon every time:

  ```toml
  [web]
  enabled = true
  port = 47811   # another, if that one is taken
  ```

- **What it does:** the list (tabs, groups, filter, sort, archived; the
  filter takes the same `tag:` and `status:` words as the TUI's `/`; each
  row's usage) as a sidebar, and the overlord's pane or any session's,
  live, filling the rest of the window under one slim line (its name,
  status and a few facts). The sidebar can be dragged wider or narrower
  and hidden (its button, or `b` in the list); the page remembers both.
  A select beside the sort picks the Usage column's measure (turns,
  tokens, context), and `one line per session` in the switcher makes the
  list denser (remembered too).
  A session's actions (Resume, Restart, Stop, Pin, Rename, Describe,
  Notes, Tags, Fork, Archive and Unarchive) are in the line's `⋯` menu
  and on a row's right-click, each with its key; the overlord's `⋯` has
  Restart, Stop and its other agents to switch to. **Details** (the
  line's button, `i` in the list, or `l` for its event log) opens a panel
  over the right of the session, which keeps its size under it: the
  status in words, groups, repo and branch, folder, agent and model,
  when you and the agent last wrote, usage, sub-agents and notes, and an
  Events tab. Click the name, the description or the notes there to edit
  them in place (Enter saves; in the notes Cmd-Enter or Ctrl-Enter, since
  Enter is a new line; Escape cancels). If the overlord (or another
  screen) changed the text while you were editing, the panel shows its
  version and asks before writing over it. Tags are added there too:
  type and the known tags are suggested, a tag nobody uses yet asks
  first (`y`), and × removes one. With nothing open the
  page shows what is waiting on you. A box in the list tells the overlord
  something. Panes are the real ones: what you type goes to the
  agent, and the same session can be open in a terminal at the same time
  (the window takes the size of whichever was used last). Opening a
  stopped session never starts it: press Resume.
- **New sessions, forks and the code folder** work as in the list:
  "+ New session" (`n`) to describe one for the overlord, Fork (`f`) on
  a session,
  and "Code folder" in the header. "Keys" shows every key rlord binds,
  read-only: change one in a terminal (`:keys`), where rlord can check it
  reaches it. Setting up the overlord the first time is in a terminal too.
- **Keys, as in a terminal.** The page reads rlord's own keys from your
  config, so a key you moved in `config.toml` moves here too. Anywhere,
  a pane included: Option-D (Alt-D) back to the list (a hidden list
  shows over the pane until you open something or press Escape),
  Option-O the overlord, Option-T take over a pane another screen holds
  (`[tmux] back`, `overlord`, `take`; `next` and `prev` when you set
  them). Option-O opens the overlord over whatever you are on, as the
  terminal's overlay: a large window in the middle with its own live
  pane, and the session under it stays as it was. Option-O again (or
  Option-D, its close button, a click outside it) closes it, and you
  are back where you were. The page has three keys of its
  own, set under `[web]` like the others (the terminal has none of
  these): Option-K (Alt-K, `switcher`) the switcher, Option-L (Alt-L,
  `previous_session`) back to the session you were in before, Option-J
  (Alt-J, `next_waiting`) the next session waiting on you (needs you
  first, then your turn). The switcher takes a filter
  word, as the list's filter does, and Enter opens the top match; it
  also runs commands by name (`sort name`, `archived`, `new`, `devices`,
  `hide the list`…), and with nothing typed Enter goes back to the
  previous session. Every other key in a pane goes to the agent, Ctrl-G
  (the agent's "edit the prompt in `$EDITOR`") included. In the list,
  the TUI's keys: `j`/`k`, `g`/`G`, Enter, `1`–`9`, `/` to filter (Enter
  opens the top match, Escape clears then leaves), `:` the switcher,
  `o`/`O`/`a`/`U`, Tab and `H`/`L` for groups, and on the row with the
  ring: `r` restart, `S` stop, `x` archive (asks: `y`), `u`, `p`, `f`,
  and `R`/`D`/`E`/`#` to edit its name, description, notes or tags in
  the details panel (the menu key or Shift-F10 opens its menu). On the
  Groups tab's group column, as in the TUI: `p` makes a group a
  favourite (or not), `K`/`J` move a favourite up or down, `R` renames
  the group on every session; right-click a group for the same. `?` lists them all and what
  each status means. Cmd and the browser's own keys stay the browser's
  (but see "An app window" below).
- **The pane is a terminal.** It keeps the session's history: what had
  scrolled off before you opened it is there, and so is what scrolls off
  after, so the wheel scrolls back and Cmd-F (Ctrl-Shift-F) finds a line
  in it (Enter for older, Shift-Enter for newer). A full-screen agent
  that asked for the mouse gets the wheel itself. Drag to select (Option
  or Shift and drag when the agent has the mouse), Cmd-C (Ctrl-Shift-C)
  to copy, Cmd-V (Ctrl-Shift-V) to paste. A copy the agent makes (its own
  copy command) lands on your clipboard too, while this page holds the
  pane and you are on it; no agent can read your clipboard. Web links open in a new tab. The
  whole page, the terminal and everything around it, follows `theme` in
  `config.toml` (a family follows the browser's light or dark
  appearance), so a light theme gives a light page; the text size is the page's own: Cmd `+`
  `-` `0` (Ctrl elsewhere) in the pane, or `bigger text` in the
  switcher, and `font Iosevka` there sets the font. The page remembers
  both. The history is the pane's as it was when you opened it: after
  the window changes size, older lines may be wrapped the old way until
  you reopen the session.
- **The page calls you.** The tab's title starts with how many sessions
  need you (blocked on a permission prompt or a question), whatever the
  list's filter shows, then the open session's name, and its icon is
  marked while any do. Notifications are off until you turn them on:
  "Notify me when a session needs you" on the empty screen, or
  `notifications on` in the switcher (the browser asks once). Then a
  session that starts needing you while you are in another window or
  tab notifies you once, never the one you are looking at; a click on
  it opens that session.
- **An app window.** In Chrome or Edge, "Install rlord" (the address
  bar's install button, or the menu's "Cast, save and share") makes the
  page an app of its own, with its own window and Dock or taskbar icon.
  Open the link `rlord web` prints in the browser once first, so the page
  has its token. The
  browser still keeps its own keys (Cmd-W closes the window, Ctrl-W
  elsewhere): `keys to the agent` in the switcher (or its button on the
  empty screen) goes full screen and hands them all to the agent, in
  Chrome and Edge; hold Escape to leave. The empty screen and `?` say
  which keys the browser keeps.
- **The overlord shows things on the screen you used last.** When it
  opens a session, the list, a view or a form for you, it goes to the
  terminal or the browser, whichever you typed or clicked in most
  recently, and the other one shows a one-line notice. A browser page
  with no view of its own starts from the list's default view. To always
  prefer one:

  ```toml
  [web]
  ui_target = "web"   # or "terminal"; "auto" (the default): the one used last
  ```

## Remote access through a relay

The web plugin can also let a paired device reach this machine from
anywhere, end-to-end encrypted, through a relay you choose: one you run
yourself (`docs/relay.md`) or one someone runs for you. This isn't
Claude's Remote Control (above): it covers rlord's list and overlord, on
any agent. Your machine never accepts a connection: it dials out to the
relay, and so does the device: the phone app ([below](#the-phone-app)),
or `rlord-device`, a test client. The protocol hasn't been reviewed yet:
use it with your own relay only.

```sh
rlord relay setup https://relay.example.com#k=…   # the address the relay's owner gives you
rlord relay setup <address> --token T             # a relay that needs an enrolment token
rlord relay pair                                  # show a QR code for a device (--text: the string)
rlord relay pair --expires 7d                     # ... paired for 7 days (12h, 30d, 1y, never: the default)
rlord relay confirm | reject                      # answer a device waiting for you (confirm needs a terminal)
rlord relay devices                               # paired devices, when each was last seen and expires
rlord relay revoke <device>                       # by id, id prefix or name
rlord relay status                                # connected? any error?
rlord relay disable                               # stop dialling out; devices stay paired
```

In the list, `:relay` opens the Devices screen (`p` pair, `e` how long
the next device stays paired, `y`/`n` confirm or reject a waiting device,
`d` unpair, Esc); the browser page has "Devices" in its header, with an
Expires choice beside "Pair a device".

- **The relay is pinned.** The address names the relay and its key; this
  machine and its devices will only ever talk to that relay, and a relay
  that can't prove it holds that key is refused. Moving to another relay
  is `rlord relay setup --reset <address>`, after which every device
  pairs again.
- **Pairing needs you twice.** The QR code is good for 5 minutes and one
  device. When a device scans it, both show the device's name and the
  same six-digit code (rlord puts a notice on every screen); the device
  can do nothing until you confirm on this machine. The device in your
  hand must show the same code. If it shows another code or none, answer
  no: a different device scanned the QR. Confirm in a terminal, on the
  Devices screen or on the page: a script can't. Every screen says when
  a device is paired.
- **What a device can do:** what the browser page can, except change your
  config, see the key screen or manage devices. Pairing a device gives it
  control of your sessions; revoke one you no longer use. A view-only
  device can only watch. A device not seen for 90 days is revoked on its
  own.
- **Pair for a while.** When you pair a device you can say how long it
  stays paired: never (the default), 7 days, 1 month or 1 year in the
  Devices screens, any duration with `rlord relay pair --expires`. When
  that time is up this machine refuses the device as if you had revoked
  it, at once even while it is connected, and the device shows that its
  pairing expired. It stays in the Devices list as expired until you remove
  it. There is no extending: pair it again.
- **What the relay sees:** your IP address and the device's, key
  fingerprints, when and how much you talk; never what you say, session
  names, or anything it could decrypt.
- **Off unless set up.** Without `rlord relay setup` the plugin never
  dials out. Once set up, it keeps a connection only while there's a
  paired device or an open pairing. `rlord web remove` also turns it off
  and asks before deleting the keys.

```toml
[remote]
enabled = false        # set by `rlord relay setup` and `rlord relay disable`
relay = ""             # the relay's origin (set by setup)
relay_key = ""         # the relay's key fingerprint (set by setup)
ca_file = ""           # an extra root certificate (PEM) for a relay with a private CA
device_expiry_days = 90  # 0: devices never expire
```

## The phone app

An iPhone app that pairs with this machine through your relay and shows
the session list, and every session's (and the overlord's) live
terminal. **It isn't released yet:** it lives on a development branch
and you build and install it yourself (below). Android comes later.

What it does:

- **Pair:** on the Mac run `rlord relay pair` (or open Devices), tap Scan
  in the app, name the phone, then check that both show the same six
  digits and confirm on the Mac (`rlord relay confirm`). The app
  remembers one computer.
- **Use:** the list, and for the overlord (its button in the header, or
  the list's first row) and each session three tabs: *Terminal* (the
  live pane: type with the keyboard; the key row has Esc, Tab, ⇧Tab,
  sticky Ctrl and Alt, the arrows, Enter and ^C, and ⋯ has Paste, Copy
  screen, text size and *Write a line*, an ordinary text field with
  autocorrect and dictation sent as one paste; drag to scroll back when `[tmux] mouse`
  is on), *Transcript* (the recent conversation, to read and copy) and
  *Details*. A new session described while the computer is unreachable
  waits, visibly, and is sent when it's back (the app gives up after 24
  hours); the forms the overlord opens show up too. The overlord can open a form on the phone when it's the screen
  you used last; the code-folder form and the key screen never go there.
- **Controlled by:** one screen holds a pane at a time: this
  computer's terminal, a browser, or a phone. The others show
  "Controlled by <name>" and **Take over**, which lays the agent out for
  the screen that took it (a tap on the phone or in a browser; ⌥t, the
  `[tmux] take` key, in the terminal, or `rlord control take
  <session>`). A screen that leaves keeps control 30 s, then it passes
  to this computer's terminal if it shows the pane. While another screen
  holds a session, this computer's terminal shows the line and its keys
  don't reach the pane (a paste still does).
- **View only:** `rlord relay input <device> off` (or `v` on the TUI's
  Devices screen, or the local page's Devices) makes a phone read-only:
  it watches sessions and lists, nothing else. Session actions and edits
  stay on screen, greyed out. Back with `on`.
- **Recover:** it reconnects by itself after a lost network, a change
  from wifi to cellular, the relay or the computer restarting, or coming
  back to the front. The status screen (`⋯`) says what it's waiting for.
- **Lock:** after 5 minutes away the app asks for Face ID or the
  passcode (on by default; the phone must have a passcode). Turn it off
  on the status screen.
- **Notifications:** off by default. Turned on, the app checks when iOS
  grants it a background refresh (iOS decides when; there's no push yet)
  and says how many sessions need you, never their names.
- **Unpair:** on the status screen, which also removes the phone from the
  computer. A lost phone: `rlord relay revoke <name>` on the computer.

The phone keeps its relay key in the Secure Enclave and its files sealed
with another enclave key, in a folder left out of backups. It keeps
nothing of the computer's but its public key and the relay's pin. The
relay needs a certificate from a public authority: the app doesn't trust
`ca_file` or a private CA yet.

### Installing it yourself

You need a Mac with Xcode (`xcode-select -p` naming Xcode, not the
command line tools), the Rust toolchain this repo pins, Node for the
page, an iPhone on iOS 26 or later, and an Apple developer account. In
Xcode → Settings → Accounts, sign in with an account in the team the
build signs with (`apps/ios/Config/Base.xcconfig`; another team or
bundle id goes in `apps/ios/Local.xcconfig`, copied from
`Local.xcconfig.example`).

1. On the iPhone: Settings → Privacy & Security → Developer Mode on
   (it restarts). Connect it to the Mac by cable, unlock it and tap
   Trust.
2. Find its id: `xcrun devicectl list devices`.
3. From a checkout of the branch: `cargo xtask app ios --device <id>`.
   It builds the page, the engine for iOS and the app, signs it with
   automatic signing (Xcode makes a development certificate the first
   time) and installs and launches it.
4. If iOS says the developer isn't trusted: Settings → General → VPN &
   Device Management → the developer → Trust.
5. Pair it as above. Rebuild and install the same way after pulling.

The app is signed for development: it runs on phones registered to the
team, and a build from a free Apple ID stops opening after 7 days.

## rlord's tmux

rlord runs its own private tmux server (`tmux -L rlord`) with a generated
config: no prefix key, mouse on. The only keys it binds are Option-D (to
the list) and Option-O (the overlord), and on macOS the characters Option
types for them (see "Option keys on macOS" below). Agent sessions get a slim status bar:
the agent's marker, the session's name and its status (`○ your turn`, as in
the list) on the left, `⌥d list` and `⌥o overlord` on the right (after
`↑ X.Y.Z` when a newer rlord is out: "Updating"). It sits on
a band that matches your system's light or dark appearance when rlord's
tmux starts, then follows your terminal's background when it reports one
(tmux 3.6 and later; with two terminals attached, the last to report sets
it for both). On Linux without a GNOME light/dark setting, the bar stays
plain until the terminal reports. The band comes in three tints, iris, teal
and slate: by default each session gets one of them, always the same one
(`[tmux] bar_tint = "mix"`); set `bar_tint` to one of them to use it
everywhere. Click
a hint to do what its key does (with `[tmux] mouse` on; a click elsewhere
on the bar is tmux's own). Your personal tmux is never
touched. Starting `rlord` from inside your own tmux nests cleanly. Put your
own tweaks for rlord's tmux in `~/.local/share/robot-overlord/tmux.local.conf`.

**Your tmux, per session.** `rlord tmux import` turns your tmux config into a
profile that agent sessions use: your prefix, key bindings, status bar,
splits and windows. The list page and the overlord keep rlord's plain tmux,
and one session's profile never affects another.

- The import asks tmux what your config produced, by loading it on a scratch
  server. So `if-shell`, `source-file` and plugins all come through.
- It prints a report of everything it left out, and why.
- Left out: rlord's own keys (Option-D/O stay rlord's), `kill-server`,
  session-restore plugins (resurrect, continuum), and server-wide options
  that would change the list page.
- `--dry-run` shows the report and writes nothing. `--remove` deletes the
  profile. Re-run the import after you change your config.
- The profile is on for agent sessions by default (`[tmux] profile`).
- **Your keys, rlord's look:** `[tmux] profile = "keys"`. Sessions get your
  prefix, key bindings, copy-mode keys and behaviour options (mouse,
  history, window numbering and the like), but keep rlord's status bar and
  colours. Your light/dark theme hooks are left out too.
- The overlord keeps its own bar but gets your key bindings, prefix and
  copy-mode keys whenever agent sessions get your profile.
- Agent sessions show rlord's keys on their status bar (`⌥d list · ⌥o
  overlord`): in front of your status-right with the whole profile on, or
  on rlord's own bar (above) without it or with `"keys"`. The hints are
  clickable either way.
- Per session: `rlord tmux profile on|off|toggle|default [REF]`.
- **To see the setup a new user gets** without removing your profile, open
  the list with `RLORD_TMUX_PROFILE=default rlord`. That run puts every
  agent session on rlord's own tmux; the next plain `rlord` puts your
  profile back (`RLORD_TMUX_PROFILE=imported` forces it on, `keys` your
  keys only). Running sessions switch at once. To make it stick, set
  `[tmux] profile` (takes effect on `rlord reset` or the next start).
  Switching away from the whole profile takes your theme hooks and the
  pane colours they set off the server; anything else they set stays
  until `rlord reset --hard`.
- `rlord tmux profile` (outside a session) prints which setup is active
  (`imported`, `keys` or `default`) and why: `RLORD_TMUX_PROFILE`,
  `[tmux] profile`, or no profile imported.
- rlord tracks the agent's pane, so splits never confuse the preview or
  status.

**When it gets stuck:** `rlord reset` restarts the daemon (stopping one that
is stuck, even mid-start), closes overlays,
resyncs session state, reloads the tmux config and keys, and restarts the
list. Agent sessions keep running. `rlord reset --hard` also kills rlord's
whole tmux server. Every session stops, but no conversation is lost: `enter`
in the list resumes each one. It also removes rlord sessions and bindings that
older versions left on your default tmux server.

## Sessions and groups

The list has two tabs (`Tab` switches). `H` / `L` step left / right along
sessions tab ⇄ group list ⇄ inside a group (`sessions_tab` / `groups_tab`
in the config).

- **sessions**: every session, flat.
- **groups**: **tags are the groups**.
  - A column on the left lists each tag with its session count, then
    "untagged". The selected group's sessions sit next to it.
  - `←`/`→` (or `h`/`l`) move between the column and the sessions; `esc`
    also goes back. `enter` on a group opens it.
  - **Favourites:** `p` on a group makes it a favourite (★). Favourites head
    the column in your order (`J`/`K` move one); the rest follow, biggest
    first. Use them for the few groups you actually work in, like `work` or
    the feature you're on.
  - `R` on a group renames that tag on every session (a favourite keeps its
    place).
  - A session with two tags appears in both groups.
- **Filter bar:** above both tabs, a line always shows the current filter,
  sort and live/archived, with the keys that change them.
- **Editing tags:** `#` opens the tags editor for the selected session:
  its tags as a list, and an input that suggests tags already in use
  (archived sessions' too). `enter` (or space) adds the highlighted row;
  a tag nobody uses asks first (only `y` creates it; `n` or `esc` goes
  back), so a half-typed tag isn't saved by accident. `tab` completes,
  `↑↓` choose. With the input empty, `↑↓` pick a tag and `ctrl-d` or
  Delete removes it; `enter` saves. `ctrl-s` adds what's typed, then
  saves. `esc` clears typed text, then cancels (if you changed
  anything it asks first: `y` discards, `ctrl-s` saves).
- **The list's Groups column** shows a session's tags when they fit, else
  how many groups it is in, dimmed (`#3`); the details pane and the groups
  tab always show them all. It's at most 15 cells wide, and only gets
  width the Usage column and a readable name don't need; squeezed, it
  shrinks to the count before names do. On the overlord's row the same
  column says when its conversation started fresh, shortened to `↻2h`
  when narrow (the details pane has it in full).
- **The overlord** is expected to do most of the organizing:
  - `organize` tags, renames and describes many sessions in one call;
  - `list_groups` lists groups and counts;
  - `rename_group` renames a group;
  - `set_group_order` sets your favourites ("put work and auth-fix first");
  - `set_list_view` opens a tab or group (`tab`, `group`) and can save it as
    your default.

## Themes

Set `theme` in `~/.config/robot-overlord/config.toml` (`rlord config init`
writes a commented one):

- **A family follows your system's light/dark mode**, switching live (checked
  every few seconds): `rlord` (default), `catppuccin`, `tokyonight`,
  `gruvbox`, `solarized`.
- **Or pin one variant:** `rlord-dark`, `rlord-light`, `catppuccin-mocha`,
  `catppuccin-latte`, `tokyonight-night`, `tokyonight-day`, `gruvbox-dark`,
  `gruvbox-light`, `solarized-dark`, `solarized-light`, `nord`, `dracula`.

`rlord-dark` uses your terminal's background; `rlord-light` paints a light
one, so it reads right even if your terminal stays dark. Both use the
256-color palette. The others paint their own background and need a truecolor terminal (kitty,
iTerm2, Ghostty, WezTerm). The overlord's bar and overlay border take the
theme's accent color. Restart rlord (`rlord reset`) after changing `theme`.

**Unstick or recount:** `rlord reset` restarts the daemon and reloads the
list and tmux config (agent sessions keep running). `--rescan` also
re-reads every sub-agent transcript from the start: rlord saves how far it
has read each one and reads forward after that, so this is only needed if
counts look wrong.

## Navigation and keys

**The mouse works everywhere a key does.** Click a row to select it,
double-click to attach, right-click for its menu (the same actions as the
footer, each with its key; its highlight follows the pointer); the wheel moves through the list, the group
column and the preview, and a click on an "↑ n more" / "↓ n more" count
on the list's or group column's border pages that way. Tabs, search, sort and live/archived in the header
are clickable, as is every keycap in the footer and in dialogs, form
fields and their choices, and the `:` launcher's items. rlord's tmux has
mouse support on (`[tmux] mouse = false` turns it off), so in agent panes
the wheel scrolls the pane's scrollback, and selecting text by dragging
needs Shift held (Option in some macOS terminals). With `rlord tmux
import`, your own `mouse` setting applies in agent sessions.

A session's status means one thing: **working**; **needs you** (blocked
mid-turn on a permission prompt or a question, until you answer); **your
turn** (it finished; the next prompt is yours); **◔ bg N** (Claude Code
only: its turn is over but N subagents it started in the background
still run, so you are waiting on it; background shell commands such as a
dev server don't count, the details list them); **stopped**; **✕ error**
(its last start failed: its pane died before the agent came up; the
details and `rlord show` say what the pane showed, and `enter` starts it
again).
Filter with `status:needs`, `status:turn`, `status:bg`, `status:working`, `status:error`. (A session stopped on a
usage limit shows that instead, and `status:limited` lists those: see
"Usage limits".) Run `rlord install-hooks`
again after updating rlord: "needs you" clearing when the agent moves on
uses hooks added later (and Codex asks you to trust changed hooks again).

The TUI is the hub. `enter` on a session switches your tmux client into its
pane; from inside **any** agent pane, **Option-D** (`M-d`) brings you back to the
TUI. It's a home-row key, because you press it constantly. Stopped sessions
resume on `enter`. Quit the list with Shift-Q, then confirm. Archiving from
the list (`x`, the right-click menu, `:archive`) asks first: `y` or `enter`
archives, `n` or `esc` doesn't. (The overlord archives without asking you
twice: you already told it to.)

Jumping is search-driven, not cycling: `/` filters as you type and `Enter`
attaches to the top match (`Tab` keeps the filter, ↑/↓ move within matches);
digits `1`–`9` attach to the Nth listed session. Entering a session from
the list, any way, clears what you searched (`Tab` keeps a search only
until then), so coming back shows the list as it was before you searched,
with that session still selected: a view you made your default, or one
the overlord set, stays (`esc` clears it); so do the tab, sort and
live/archived view. The search box and
`rlord ls <query>` share one syntax — free words match name/project/tag,
and `status:needs` `tag:wip` `proj:wait2` `agent:claude`
`sort:user` set typed filters. `o` cycles sorts, `O` reverses, `U` cycles
what the Usage column shows, `-` opens the dividers' settings. Option-D and
Option-O are bindings in rlord's own tmux server (`rlord tmux bind|unbind`).

**The back key always works, or rlord doesn't start.** Without it nothing
brings you back from an agent session, so rlord refuses to start when
`[tmux] back` is `""`, when tmux can't read it (write `M-d`, not `alt-d`),
when your tmux holds it (a binding in `tmux.local.conf`, your prefix, or
the prefix of your imported profile), or when another rlord key shares
it. The message names the key, what holds it, and a free key to put in
`config.toml`. If that happens while rlord runs (a config edit, a
re-import), the list says so in its status line, and clears it once
fixed. The overlord key gets only a warning: the list opens the overlord
too.

**Option keys on macOS.** Terminal.app and iTerm2 type `∂` for Option-D
unless Option is set to send Meta (Terminal: Settings → Profiles →
Keyboard → "Use Option as Meta key"; iTerm2: Profiles → Keys → Left Option
key: Esc+; kitty: `macos_option_as_alt both`). With a U.S. or ABC keyboard
layout, rlord's Option keys work either way: each is also bound to the
character Option types for it (`∂` for Option-D, `ø` for Option-O), and
the first time one arrives that way your terminal's status line says how
to set it, so every other Option shortcut works too. On other layouts
those characters are letters you type (ø, ß), so rlord leaves them alone
(`[tmux] option_chars = "auto"`); `true` or `false` forces it on or off.

The footer shows only the everyday keys. `?` opens a cheat sheet of every
key; `:` opens a command launcher for the rest (`:keys`, `:setup`, `:sort created`,
`:archived`, `:log`, `:usage tokens`, `:dividers`, …).
In the launcher, menus and form pickers, `ctrl-n`/`ctrl-p` and
`ctrl-j`/`ctrl-k` move up and down as the arrows do (as in fzf); plain
`j`/`k` still type into the launcher's filter.

**Changing keys:** ask the overlord ("change my keys", "Option-D is
awkward"), or `:keys`. The key screen lists every key rlord binds and what
stands in each one's way: another rlord key or your tmux prefix (taken), or
something rlord takes it from in every session: Claude Code's keys
(including `~/.claude/keybindings.json`), your shell's line editing, your
imported tmux bindings (shadows). The overlay's switch key (Option-S,
`[tmux] overlord_switch`) is there too, checked against the keys that
reach the overlay, and so are the web page's own three (`[web]`). To change one, press the new key: that
tests it actually reaches rlord. A key your terminal, macOS or another app
takes never arrives; Option typing `∂` instead of sending Option-D is caught
and the terminal setting to fix it named. Saved keys go into `config.toml`
(the rest of the file stays as you wrote it) and apply at once.

Everything is configurable in `~/.config/robot-overlord/config.toml`
(`rlord config init` writes a commented template; `rlord config show` prints
the effective values): the layout (`side` — list left, live preview right — or
`stack`), the preview refresh rate, every TUI key under `[keys]`, and the tmux
bindings under `[tmux]` (set one to `""` to disable it; `back` can't be).

Sessions survive reboots: each session's agent conversation id lives in
SQLite, so `rlord restart` brings the conversation back through the agent's
own resume (`claude --resume`, `codex resume`, OpenCode's `-s`) even after
the tmux server is gone.

## Updating

```sh
rlord update                 # newest stable release (then `rlord reset`s itself)
rlord update v0.18.0         # a specific one
```

Homebrew updates the usual way (`brew upgrade rlord`). For a `.deb` or
`.rpm`, install the newer release's package the same way you installed
the first. `rlord update` says so for those instead of installing a second
copy in `~/.local/bin`. Development builds (`X.Y.Z-dev.N`, macOS only) of work not ready yet
sometimes come out between stable releases; to get them, set in `~/.config/robot-overlord/config.toml`:

```toml
[update]
channel = "dev"
```

Every four hours (and when the daemon starts, if the last look is older
than that) the daemon asks GitHub for the newest release on your channel:
`gh release list` when the GitHub CLI works, else GitHub's public
releases API (`api.github.com`) through `curl`. Nothing else is sent and
nothing is installed. When that release is newer than the `rlord` you are
running, you see it where you work:

- every agent session's status bar and the overlord's show `↑ 1.21.0`
  on the right (with the update command too in a wide window);
- the web page's home screen (nothing open) says so too, with the same
  command;
- the list's header says so in its top-right corner, with the command
  that updates your copy (by how you installed it), shortened to
  `↑ 1.21.0` in a narrow window:

```
↑ 1.21.0 available · brew upgrade rlord
```

The notice goes away once you run the new version. On the `dev` channel
it includes development builds only for a copy installed by `get.sh` or
`rlord update`. To turn the check off (no network call, no notice):

```toml
[update]
check = false
```

**When the notice never shows.** A failed look is tried again an hour
later; its error is logged as a warning at most once a day (in the
daemon's log, below) and kept. To check now and see what happened:

```sh
rlord update --check
```

It asks the daemon to check at once (in the daemon's own environment,
which is what the scheduled checks use) and prints your version, the
newest release found, when and how (`gh` or `curl`) it was checked, or
why it failed (`gh`'s and `curl`'s errors). It exits non-zero when the
check failed. With no daemon running it checks itself, in your shell.

A daemon started by launchd (`scripts/install-launchd.sh`) or systemd
doesn't see your shell's environment: its `PATH` is the one written into
its unit when it was installed, and it has no proxy settings. rlord also
asks your login shell where `gh` and `curl` are, and looks in
`/opt/homebrew/bin`, `/usr/local/bin` and `/usr/bin`. Behind a proxy, give the daemon the variables `curl` and `gh`
read (`HTTPS_PROXY`, `https_proxy`, `ALL_PROXY`):

- launchd: add them to the plist's `EnvironmentVariables`
  (`~/Library/LaunchAgents/robot-overlord.daemon.plist`) and load it
  again (`launchctl bootout gui/$(id -u)/robot-overlord.daemon`, then
  `launchctl bootstrap gui/$(id -u) <plist>`), or set them for every
  launchd job with `launchctl setenv HTTPS_PROXY http://proxy:8080` and
  restart the daemon (`rlord reset`);
- systemd: an `Environment="HTTPS_PROXY=…"` line in the unit (`systemctl
  --user edit rlord`), then `systemctl --user restart rlord`.

A daemon the first `rlord` command started gets that shell's environment.

## The daemon

You never start it by hand: like tmux, the first `rlord` command that finds
no daemon starts one in the background (logging to
`~/Library/Logs/rlordd.log` on macOS, `~/.local/state/robot-overlord/rlordd.log`
on Linux; with `XDG_DATA_HOME` set to anything but `~/.local/share`, beside
that data instead: `$XDG_STATE_HOME/robot-overlord/rlordd.log` if that is set
too, else `$XDG_DATA_HOME/robot-overlord/rlordd.log`), and a daemon from an
older build is restarted on the current
binary. To have the system own it instead (started at login):
`scripts/install-launchd.sh` (macOS) or `scripts/install-systemd.sh` (Linux).
