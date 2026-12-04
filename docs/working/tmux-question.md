**Status:** parked (decided 2026-12-01: option A now, inside `web-desktop.md`; the C spike after its round 3. See "Decisions")

# Is tmux still the right substrate?

The user's question: rlord started on tmux because the user has used it
for years and agent-deck did too. rlord is now a backend, a TUI, a desktop
web page and a phone app over the same agent sessions. In practice the
user is inside one AI session nearly all the time; the only split they
open is an editor for notes or a long prompt. rlord uses little of tmux
and doesn't want users to need more. The user loves tmux's scrollback and
copy/paste, but it is only natural in a terminal, and it doesn't always
get on with the agents' full-screen TUIs. If rlord builds its own path,
scrollback, copy, paste and search need a good story in all three
contexts: terminal, desktop web, phone.

This doc is the inventory, the survey, the candidates and a
recommendation. No code changed. No time estimates here or in reports
about it: sizes are described by shape.

Read from the code at `94ee9f2` (`feat/web-ui-6`). Web facts were read on
2026-12-01; anything not read from a primary page is marked
*unverified*.

## The short answer

- **tmux is not necessary.** What rlord needs from it is narrow: keep a
  PTY alive without a client, redraw the screen for a client that
  attaches, hold a history, take typed input. Small tools do exactly
  that (abduco, shpool, zmx), and the last piece that was hard to get, a
  headless terminal emulator as a library, now exists in several forms.
- **tmux is a good fit in the terminal and a poor fit everywhere else.**
  Nearly every hack in the inventory below is on the web and phone side:
  view sessions, the held key table, pinned windows, the flood
  workaround, the clipboard that doesn't arrive. In the terminal it
  works well and is what the user likes.
- **The agents are moving the ground.** Claude Code's fullscreen renderer
  (alternate screen) is now what new users start in; OpenCode has always
  been full-screen; Codex has a fullscreen mode too. On the alternate
  screen tmux holds no history at all, so "tmux scrollback" only exists
  today because rlord pins Claude and Codex to their inline renderers.
  That pin is the vendors' to keep or drop.
- **Recommended direction** (detail under "Recommendation"): don't remove
  tmux now. First fix, inside today's design, the parts of the
  scrollback and copy story that any design needs. Then, if a bounded
  spike passes its gates, move session hosting to a small rlord-owned
  PTY host and keep tmux only as the terminal's front end, where the
  user's muscle memory lives. Removing it from the terminal too is a
  later, separate call.

## 1. What rlord uses tmux for today

About 2,300 lines in `crates/core/src/tmux.rs` are the only place tmux is
run (`tmux_cmd()` adds `-L rlord -f <conf>`); roughly 9,600 lines across
core, daemon, TUI, web and their tests exist because of tmux. By job:

| Job | Where | What it buys | What it costs |
| --- | --- | --- | --- |
| **Process host**: one tmux session per rlord session on a private server (`tmux -L rlord`, generated `tmux.conf`: no status, no prefix, 50,000 lines of history, extended keys, RGB) | `tmux::new_session`, `respawn_pane`, `kill_session`, `keep_agent_pane_on_exit`; `tmux_session` column | Agents outlive the daemon, the TUI and the terminal. `respawn-pane -k` restarts in place. A dead agent leaves a dead pane to read. Every agent CLI runs unmodified. | An install dependency (tmux 3.2 or newer; `scripts/get.sh` offers to install it). A three-version test matrix (3.2a, 3.4, 3.8 behave differently). The tmux server is one process: if it dies, every agent dies. |
| **Liveness and reconcile** | `recheck.rs`, `discover.rs`, `codex_daemon.rs` (`list-panes -a`, `#{pane_dead}`, `has_session`) | A cheap, bounded "is it still there" | Verdicts need care ("tmux couldn't say" is not "gone"); sessions renamed or killed behind rlord's back |
| **Reading the screen** | `capture_pane*`, `Agent::at_prompt`, `draft`, dialog detection, the overlord's `read_screen`-style tool in `mcp.rs` | Status fallback and the "is it safe to type" check before a send | Scrapes a rendered screen with a subprocess per look |
| **Typing into a session** | `send.rs` (`tmux::paste` as one bracketed paste, then Enter; `send_keys`) | The overlord and `session.send` reach any agent the same way | Fine as is; any host can do it |
| **Terminal attach and navigation** | TUI `attach_tmux` / `switch-client`; root-table keys Option-D (home) and Option-O (overlord) via `bind_nav_keys`; `inside_rlord()`; `ui.rs` moving the user's client | Attach is free and instant. Navigation keys work inside any agent because tmux takes the key before the agent sees it. | Root-table bindings are server-wide, hence the private server, the generated conf, the `TMUX` env handling, nesting when the user is already in tmux |
| **Status line** | `set_hint_bar`, `style_session`, clickable hints, the held notice | A row of rlord chrome under an agent without drawing over it | Per-session option juggling; differs with the user's profile on or off |
| **The overlord overlay** | `tui/src/overlay.rs` (1,600 lines): `display-popup` running a renderer that captures the overlord's pane every 40 ms, forwards keys, resizes the overlord's window to the popup, and re-implements copy mode on top (`capture_frame`, `copy_command`, `screen_selection`, `buffer_to_clipboard`) | The overlord over whatever the user is looking at | A second terminal renderer and a second copy mode, because a nested attach fails in a popup |
| **The user's tmux profile** | `tmux_profile.rs` (780 lines), `daemon/src/profile.rs`, `rlord tmux import`, `[tmux] profile` | The user's own prefix, bindings, copy-mode keys, splits and windows around the agent pane. This is where the "editor in a split" lives. | A scratch server to ask tmux what the config means, filters for what would break rlord, per-session option scoping |
| **Scrollback, copy mode, search** | tmux's history and copy mode, wheel bindings copied into the web key table | One history, the same on every screen, with the user's vi keys in the terminal | Only for inline agents. Web and phone get copy mode under a mouse or a thumb, with no native scrollbar, no find, and a yank that never reaches the system clipboard (no OSC 52 path, no bridge from tmux's buffer). `web-desktop.md` gap 5 is this. |
| **Web and phone panes** | `tmux::view_command`: per websocket, one tmux client on a PTY attached to a throwaway `webview-` session grouped with the target, with its own key table (`rlord-web`), `status off`, `destroy-unattached`, `ignore-size`; `sweep_views`; `view_clients`; `crates/web/src/bridge.rs`, `pane.rs`, `remote/panes.rs` | A byte stream a browser terminal can draw, with tmux doing the redraw for a client that joins mid-stream | The view-session machinery itself. Views must be hidden from `list_clients`, killed before their target, counted for presence. The page runs xterm.js with `scrollback: 0` because tmux owns history. |
| **Flow control for a slow phone** | `remote/panes.rs` | tmux coalesces for a client that reads slowly | **Gate 1a**: a client that isn't read makes the tmux *server* buffer the whole flood (880 MB for an 800 MB flood on 3.8). So the host must never stop reading: a 256 KiB hold, then drop the client and attach a fresh one behind `CAN ESC c`. |
| **Control: one screen holds a pane** | `daemon/src/control.rs` (1,400 lines), `HELD_TABLE`, `hold_keys`, `resize_window`, `auto_size_window` | One holder types and sizes; others watch | Enforced through tmux side effects: a session key table with `Any` bound, which only holds with `assume-paste-time 0`; **gate 1b's gap**: a bracketed paste from the held terminal still reaches the pane on 3.4 and 3.8. The window is pinned to the holder's size and every other screen crops or pads. |
| **Presence and "which surface"** | `attention.rs`, `ui::target`, `send::user_active` (`list-clients`, `client_activity`, focus, client hooks that poke the daemon) | Knows who is looking and where the user last typed, for free | Only the terminal's presence is tmux's; pages and phones already report their own |
| **Tests, demos, screenshots** | `web_tmux.rs` (1,000 lines), `web/tests/pane.rs`, `remote_pane.rs`, `RLORD_TMUX_SOCKET` scratch sockets, `xtask/src/screenshots.rs`, `scripts/demo/` | Real end-to-end checks | tmux in CI and in the smoke containers; tests gated on a scratch server |

Also decided against tmux already, and worth remembering:

- The transcript, not the terminal, is rlord's record
  (`docs/architecture.md`: pipe-pane capture is "ANSI redraw soup; the
  JSONL is the semantic record"). Search, history, summaries and the
  phone's Transcript tab read the agents' own files.
- Control mode (`tmux -C`) was rejected for web panes
  (`web-ui-remote.md`): the bridge would have to rebuild terminal state
  for a view that joins mid-stream. That is the same work a PTY host
  needs, so the rejection was of doing it *and* keeping tmux.
- Codex sessions can already run on Codex's own background server
  (`codex_daemon`), and OpenCode sessions on OpenCode's server: for those
  the pane is a client, and the agent survives without tmux.

**What tmux really buys, in one line each:** survival; redraw-on-attach;
a terminal experience the user already knows (copy mode, their keys,
splits); key interception for navigation; and never having to maintain a
terminal emulator.

**What it really costs:** every non-terminal screen is a fake tmux
client; control and sizing are enforced through options that leak; the
clipboard stops at tmux's buffer; history vanishes for full-screen
agents; a second emulator sits between the agent and the real terminal
(extended keys, passthrough, synchronized output all need the right tmux
version and options); one more thing to install.

## 2. The agents changed underneath this

This matters more than any tmux detail.

- **Claude Code** has two renderers. Classic draws inline and leaves the
  conversation in the terminal's scrollback. Fullscreen draws on the
  alternate screen, keeps only visible messages, captures the mouse,
  scrolls and selects inside the app, and copies on mouse release. It is
  still labelled a research preview, but it is the start-up default for
  anyone who first used Claude Code on or after 2026-05-06, and attached
  background sessions (`claude attach`, agent view) are always
  fullscreen. In fullscreen "your terminal's `Cmd+f` and tmux search
  don't see the conversation"; `Ctrl+o` then `/` searches in the app,
  `Ctrl+o` then `[` writes the whole conversation into native scrollback
  until you leave. Its copy runs `pbcopy` (or the Linux tools) on the
  machine it runs on, also writes tmux's paste buffer inside tmux, and
  uses OSC 52 only over SSH.
  ([fullscreen docs](https://code.claude.com/docs/en/fullscreen))
  rlord pins classic today (`claude_tui = "default"`, passed as
  `--settings {"tui": …}`), so tmux keeps the history.
- **Codex** has `--no-alt-screen` and a `tui.alternate_screen` setting;
  rlord passes `--no-alt-screen`. Users of its fullscreen mode under tmux
  report copy mode showing `[0/0]`.
  ([OpenAI forum](https://community.openai.com/t/umm-looks-like-recent-versions-may-prevent-scrolling-up-for-more-information-in-tmux-session-via-ctrl-b/1402100))
  Which mode Codex starts in by default today is *unverified*.
- **OpenCode** is always full-screen; `docs/guide.md` already tells users
  "tmux has no scrollback for it". Its selection copies by OSC 52, wrapped
  for tmux passthrough when `TMUX` is set, and reports success even when
  the terminal dropped it
  ([#25253](https://github.com/anomalyco/opencode/issues/25253),
  [#11996](https://github.com/anomalyco/opencode/issues/11996)).
- Under tmux, Claude Code wants `allow-passthrough`, `focus-events`,
  `extended-keys` and the `extkeys` terminal feature for Shift+Enter and
  notifications
  ([terminal config](https://code.claude.com/docs/en/terminal-config)),
  and flickers more where tmux lacks synchronized output (added in tmux
  3.7 per its
  [CHANGES](https://raw.githubusercontent.com/tmux/tmux/master/CHANGES);
  rlord supports 3.2 and up). rlord's conf sets extended keys and focus
  events but not `allow-passthrough`.

Consequences:

1. For one of three agents today, and possibly all three later, the
   history is the agent's, not the terminal's. No substrate can hold it.
   A design that depends on "the mux has the scrollback" is betting that
   the inline renderers stay.
2. An agent-owned copy lands on the clipboard of the machine the agent
   runs on. On the phone that is the wrong clipboard. So the phone and
   the browser need a selection that the *page* owns (or the transcript),
   whatever the substrate.
3. The durable, searchable history rlord can always offer is the
   transcript, which it already has in every context.

## 3. Survey of alternatives

### Detach-only tools

| Tool | On reattach | History | Clients | Notes |
| --- | --- | --- | --- | --- |
| dtach, abduco | Nothing kept: asks the program to redraw (a resize signal) | The outer terminal's own | Several | Tiny C programs, one process per session. Redraw-by-signal fails for programs that don't repaint ([shpool README](https://github.com/shell-pool/shpool)). |
| [shpool](https://github.com/shell-pool/shpool) (Rust, Apache-2.0) | Redraws from an in-memory screen kept with a fork of the `vt100` crate | The outer terminal's own: output goes straight through, which is its stated point ("does not break native scrollback or copy-paste") | One per session | The closest Rust precedent. `libshpool` is a crate, but the one-client rule and its shell focus make it a model to copy, not a dependency. |
| [zmx](https://zmx.sh) (Zig, MIT) | "Uses `libghostty-vt` to restore terminal state and scrollback on re-attach" | Native terminal scrollback, refilled on attach | Several | Says outright it provides no windows, tabs or splits. A separate binary; its design is the reference for "replay history into the client's own scrollback". |
| mosh, Eternal Terminal | State sync or stream resume for a flaky network | mosh renders remotely and has no scrollback | One | A different problem (the link). rlord's relay already owns that. |

The pattern in all of them: **a small process per session holds the PTY;
the client's own terminal does scrollback, selection, copy and find.**
That is the answer to "tmux copy mode is only natural in a terminal": in
this model each context uses what is native to it.

### A terminal emulator as a library (the piece a PTY host needs)

| Crate | State | Fits |
| --- | --- | --- |
| [`vt100`](https://docs.rs/vt100) (0.18.1, crates.io) | Screen plus a fixed-length scrollback. `state_formatted()` returns the escape sequences that recreate the screen *and* input modes (cursor keys, bracketed paste, mouse); `contents_diff()` gives an update between two states. Tracks the alternate screen. | The only one with attach-replay built in. Several forks exist (shpool's among them), which suggests upstream gaps. Its handling of the kitty keyboard protocol, OSC 52, synchronized output and reflow is *unverified*. |
| [`alacritty_terminal`](https://docs.rs/alacritty_terminal) (Apache-2.0, crates.io) | Alacritty's grid and scrollback. Zed's terminal is built on it, and a [Zed RFC](https://github.com/zed-industries/zed/discussions/50584) proposes exactly a daemon that owns the PTY with its own `Term`. | Mature emulation. No serializer back to escape sequences found: rlord would write one. |
| libghostty-vt | Ghostty's core as a C library; reported to have reached 1.0 with a stable C ABI in November 2026 (secondary sources; *unverified* against the primary post). Rust crates [`libghostty-vt`](https://docs.rs/libghostty-vt/0.2.0/libghostty_vt/) and `-sys` exist but look third-party, build Ghostty from source with Zig, and are single-threaded. zmx and [boo](https://github.com/coder/boo) use it for replay on attach. | Probably the best emulation and the same engine as the user's Ghostty. The cost is Zig in rlord's build and release pipeline (five targets, `.deb`/`.rpm`, crates.io publish). |
| `wezterm-term` / `termwiz` | Headless by design, MIT. Whether upstream is published on crates.io is *unverified* (a fork is); upstream activity looks slow. | Not a first choice. |
| `@xterm/headless` + `@xterm/addon-serialize` | What VS Code's pty host uses to replay a terminal to a window that reconnects ([ptyService.ts](https://github.com/microsoft/vscode/blob/main/src/vs/platform/terminal/node/ptyService.ts)); VibeTunnel does the same for agent CLIs. The page already ships xterm.js 6. | Needs Node on the host: not for the `rlord` binary. But it shows the cheapest emulator rlord has is *the one already in the page*. |

### Another multiplexer as the backend

- **zellij** can run headless (`attach --create-background`), has a web
  client since 0.43 and remote attach since 0.44
  ([docs](https://zellij.dev/documentation/web-client)), and drops
  scrollback on the alternate screen like any terminal. It needs the same
  version at both ends and brings its own layout, session and plugin
  model. Codex special-cases it.
- **WezTerm's mux** is tied to WezTerm as the client.
- Either swaps one multiplexer rlord hides for another it would have to
  hide, loses the user's tmux habits, and fixes none of the
  web-and-phone costs. Not a candidate.

### How terminal apps persist

- **VS Code**: a separate pty host process owns the PTYs; a window that
  reloads reconnects and gets a serialized replay; scrollback restored is
  bounded by a setting
  ([docs](https://code.visualstudio.com/docs/terminal/advanced)).
  History, selection and find live in the window's xterm.js.
- **Warp** restores saved blocks from SQLite, not live processes
  ([docs](https://docs.warp.dev/terminal/sessions/session-restoration);
  the process part is *unverified*). **Zed** has no terminal persistence
  shipped. **Ghostty** has no multiplexer; it added scrollback search in
  1.3 ([notes](https://ghostty.org/docs/install/release-notes/1-3-0)).
  **kitty** has remote control but no detach.
- **iTerm2 with `tmux -CC`** gives tmux sessions native windows and
  scrollback over control mode
  ([docs](https://iterm2.com/documentation-tmux-integration.html)).
  Claude Code's fullscreen renderer is documented as broken there.
- Everywhere, the UI owns scrollback and selection; only a host process
  that outlives the UI keeps the program alive.

### The vendors' own remote paths (no terminal at all)

- **Claude Code Remote Control**: the phone and claude.ai drive a local
  session as structured messages while the TUI stays usable. Needs a
  claude.ai login, relays through Anthropic, and has no documented
  third-party client
  ([docs](https://code.claude.com/docs/en/remote-control)). The Agent
  SDK and `stream-json` start their own process rather than joining a
  live TUI, and Anthropic doesn't allow third parties to offer claude.ai
  login through the SDK
  ([overview](https://code.claude.com/docs/en/agent-sdk/overview)).
- **Codex app-server** (JSON-RPC; `codex --remote`) and **OpenCode's
  server** (`opencode attach`, an OpenAPI spec) do let a second client
  join a live session
  ([app-server](https://learn.chatgpt.com/docs/app-server),
  [server](https://opencode.ai/docs/server/)). Two clients driving at
  once is *unverified* for both.
- So a structured, terminal-free view is possible for two agents and
  closed for the one the user uses most. rlord already chose the
  terminal as the one view that works for all three (slice 5 removed the
  chat view). This stays a complement (the Transcript tab), not a
  substrate.

## 4. The scrollback, copy, paste and search story

This is the user's hard requirement, so it comes before the
architectures. The same story should hold whichever host is chosen.

**Three kinds of history, and who can hold each:**

1. *Inline output* (Claude classic, Codex `--no-alt-screen`, shells):
   lines that scroll off the top. A host can keep them (tmux does;
   a PTY host would).
2. *Full-screen agents* (OpenCode, Claude fullscreen, Codex fullscreen):
   the agent holds the history and draws a window onto it. Scrolling is
   a wheel or key event sent to the agent; search is the agent's.
3. *The transcript*: the agent's own record on disk, which rlord reads
   for every agent, running or stopped.

**The principle:** selection and the clipboard belong to the screen the
user is touching. History is handed to that screen in the form it is
good at. A multiplexer's private buffer is nobody's clipboard.

| | Terminal | Desktop web | Phone |
| --- | --- | --- | --- |
| Scroll inline history | The terminal's own scrollback (or tmux copy mode while tmux is the front end) | xterm.js scrollback filled by the host: a scrollbar, the wheel | The same buffer, by touch |
| Scroll a full-screen agent | Wheel and keys go to the agent | The same | Drag becomes wheel events to the agent |
| Select and copy | The terminal's selection, or copy mode with the user's keys | Drag selects in xterm.js; the page writes the clipboard on copy | Long-press selection in the page, or "Copy screen"; the shell writes the pasteboard |
| Agent's own copy (OSC 52) | Passed through to the terminal | Accepted by the page, write-only | Refused by default (decided in slice 5: a session must not write the phone's clipboard) |
| Paste | The terminal's bracketed paste | The page's paste, bracketed when the agent asked | The Paste key and the compose line |
| Search | The terminal's find over its scrollback, or copy-mode search | A find bar over xterm.js's buffer | Search in the Transcript tab |
| Long history, stopped sessions | `rlord` history and search | The Transcript tab | The Transcript tab |

Two honest limits, true under every candidate:

- For a full-screen agent, a selection made *inside the agent* is copied
  by the agent on the host machine. From the browser on the same machine
  that is fine. From the phone it lands on the computer. The phone's
  reliable copies are the page's own selection of what is on screen and
  the Transcript tab.
- What the page can select is what is in its buffer: the screen plus
  whatever inline history the host handed over. For a full-screen agent
  that is the screen only.

## 5. Candidate architectures

### A. Keep tmux, hide it better

Today's design, with the story above fitted to it.

- **Hosting, attach, viewers, control:** unchanged (section 1).
- **Scrollback and copy:**
  - Terminal: unchanged, and already good.
  - Web: either keep `scrollback: 0` and make copy mode bearable (the
    yank reaches the clipboard through OSC 52: `set-clipboard` on the
    view session and the clipboard terminal feature, the page accepts
    OSC 52 write-only; key help for copy mode), or give the page real
    scrollback: on open, the daemon reads the pane's history
    (`capture-pane -e -J -S -<n>`, bounded) and the plugin sends it
    ahead of the live screen so xterm.js has lines above; the wheel then
    scrolls the page's buffer when the agent hasn't asked for the mouse.
    The second is the better story and has one sharp edge: tmux's view
    client and the page would both think they own the wheel, so the web
    key table's wheel bindings go, and tmux history and the page's
    buffer drift after a resize (tmux reflows; the prefilled lines
    don't) until the pane is reopened.
  - Phone: the same prefill, bounded tighter for the link.
  - Full-screen agents: wheel to the agent; history from the transcript.
- **The editor case:** unchanged: a tmux split with the profile on, or
  the agent's own "edit the prompt in `$EDITOR`" key (Ctrl-G in Claude
  Code), which opens in the same pane and so works on every screen.
- **Survival:** unchanged. Agents survive a daemon restart and upgrade;
  not a tmux server death.
- **The user loses:** nothing.
- **Constraints:** none touched. OSC 52 handling in the page is local
  to `crates/web/ui`; a history op is a new op on `web::OPS` and, for
  the phone, a remote op within the `api` level.
- **Shape and risk:** small and additive; each piece ships alone and is
  part of `web-desktop.md` round 3 already. The costs in section 1 all
  stay: view sessions, the held table and its paste gap, pinned windows,
  the flood workaround, the tmux version matrix, the install dependency.
  And it keeps rlord betting on inline renderers.

### B. An rlord-owned PTY host, tmux gone

- **Hosting:** each session gets a small holder process (`rlord hold
  <id>`, in the `rlord` binary; no network code, a Unix socket in the
  data folder). It owns the PTY and the child, feeds every byte through
  an emulator (the `vt100` crate first; libghostty-vt if the spike says
  the fidelity is needed), keeps bounded scrollback, and remembers the
  exit status. One process per session, as abduco and zmx do, so a crash
  takes one session and an rlord upgrade never has to restart a holder.
  It detaches from the daemon the way tmux's server does today (its own
  session; the systemd unit already has `KillMode=process`).
- **The virtual terminal is fixed.** With no client attached nobody
  answers the agent's start-up queries, and clients differ (Ghostty,
  xterm.js). So the holder presents one terminal: it answers device and
  capability queries itself, sets `TERM`, and declares a fixed feature
  set. Clients are renderers of an xterm-compatible stream. Choosing
  that feature set (kitty keyboard? synchronized output? which mouse
  modes?) is the delicate part: it must be something both a real
  terminal and xterm.js 6 honour. I am unsure how far xterm.js 6 goes
  with the kitty keyboard protocol; the spike must check.
- **Attach** (one protocol for everyone): hello with the client's size
  and role; the holder answers with a snapshot (inline history as text
  lines with attributes, then `state_formatted()` for the screen and
  modes), then live bytes. A client that falls behind is not buffered
  for: it gets a fresh snapshot when it can read again. **Gate 1a's
  problem cannot occur**, since the state is rlord's.
  - *Terminal:* `rlord attach <id>` puts the user's terminal in raw mode,
    replays the snapshot into the terminal's *native* scrollback, then
    passes bytes straight through (shpool's and zmx's model: one
    emulator between agent and user, the real one). Switching sessions
    clears and replays.
  - *Web:* the plugin connects to the holder's socket instead of running
    a tmux client on a PTY. `bridge.rs` and `pane.rs` shrink; view
    sessions, `rlord-web` and `sweep_views` go. xterm.js gets real
    scrollback, selection, and a find bar.
  - *Phone:* the same stream through the relay, with the history part
    bounded and fetched on demand so it doesn't sit in front of the live
    screen on a slow link.
- **Viewers and control:** the daemon's holder rule stays
  (`control.rs`'s pure part); enforcement moves into the holder: only
  the controlling client's input is written to the PTY and only its size
  is applied. No key table, no `assume-paste-time`, **no paste gap**. A
  viewer whose size differs can't take raw bytes; it is drawn from
  emulator state, cropped or padded (the page already draws viewers at
  the holder's size; the terminal client needs a small renderer for this
  one case).
- **Scrollback, copy, search:** exactly the table in section 4, with no
  caveats about tmux. The terminal's own find and selection work on
  inline history; so does everything the user's terminal emulator adds.
- **The editor case:** no splits. The agent's `$EDITOR` key in the same
  pane; a notes or compose field in the page and the phone (both exist
  in some form); in the terminal, the user's own terminal splits or
  tabs, with `rlord attach` in one and an editor in the other.
- **Survival:** agents survive daemon restarts and upgrades (holders are
  separate processes with a versioned socket protocol; an old holder
  keeps running old code until its session restarts, so the protocol
  must stay compatible across versions, which is a standing duty). They
  don't survive a reboot, as today.
- **The user loses:** tmux copy mode and its vi keys inside rlord; the
  imported tmux profile (prefix, bindings, splits, windows);
  `tmux -L rlord attach` as an escape hatch; the popup overlay as it is.
  They gain native terminal scrollback and find, and a terminal with no
  second emulator in the way (the things that "don't play nice" mostly
  come from that second emulator).
- **What rlord must rebuild that tmux gave for free:**
  - navigation keys: the attach client must spot Option-D and Option-O
    in the raw input itself, in every encoding the terminal may use;
  - the hint row: either the client reserves a row (then it is a
    renderer, not a pass-through) or the hints move to the terminal
    title and the list;
  - the overlord overlay: without `display-popup`, either a plain switch
    to the overlord and back, or the client draws the overlord over the
    session from emulator state (the overlay is already a renderer, so
    it would read frames from the holder instead of `capture-pane`);
  - `at_prompt`, `draft`, the dialog checks, presence, focus, restart in
    place, the dead-pane screen: all straightforward on a holder, and
    cleaner (the screen with attributes, no subprocess).
- **Constraints:** the holder and attach client are local IPC only, so
  the `rlord` binary still has no network code; a PTY crate and an
  emulator crate pass `check-deps` (libghostty-vt would add a Zig build,
  which `xtask` and release.yml would have to carry). The plugin stays
  the only web piece and the relay the only listener on every interface.
  Pane streams stay bytes, so `pane.open` keeps its shape; history
  fetch is a new remote op within the `api` level. Control, pairing and
  the daemon-holds-no-keys rule are untouched. `overlord.md` changes
  only where it says sessions run in tmux and for the removed
  `rlord tmux` commands and `[tmux]` keys.
- **Shape and risk:** the largest rework since the daemon. It replaces
  `tmux.rs`, deletes `tmux_profile.rs`, rewrites the enforcement half of
  `control.rs`, rewrites the overlay and the terminal attach path,
  simplifies the web bridge, and replaces every tmux-backed test (which
  get faster and need no scratch server). Risks, in order: (1) emulator
  fidelity is now rlord's to own forever, against three fast-moving
  agent TUIs; (2) the fixed virtual terminal is a design with no second
  chance per session; (3) the terminal experience has to be rebuilt to
  the level the user already has, and they love the current one;
  (4) two hosts in the code during migration, since running sessions
  can't move.

### C. PTY host underneath, tmux as the terminal's front end

B's holder, with tmux kept where it is good.

- **Hosting, web, phone, control, survival:** as B.
- **Terminal:** rlord's private tmux server stays, but each tmux session
  now runs `rlord attach <id>` in its pane instead of the agent. To the
  user nothing moved: Option-D and Option-O, the hint row, the popup
  overlay, the profile, copy mode with their keys, a split for an
  editor. tmux's history fills from the replay and the live stream, so
  copy mode and its search work for inline agents exactly as now.
- **What goes even so:** view sessions and their key table; the held
  table, `assume-paste-time` and the paste gap (the attach client drops
  its own input when it isn't the holder); window pinning (tmux sizes
  the pane for the terminal alone; the client reports that size only
  while it holds); the flood workaround; `capture-pane` and tmux for
  status, sends and liveness; the tmux server as a single point of
  failure for agents (if it dies, the attach clients die and the
  holders don't).
- **What stays:** tmux as an install dependency, the nav-key and status
  code, the overlay (it can keep capturing the overlord's tmux pane, or
  read the holder), the profile import; and, in the terminal only, the
  second emulator between agent and user, with its version-dependent
  behaviour.
- **The user loses:** nothing in the terminal.
- **Shape and risk:** B's substrate work without B's terminal work, and
  the migration is gentler: the holder can land for the web and phone
  path first and be judged there, with the terminal moving last. Risks
  (1), (2) and (4) of B remain. One new wrinkle: a viewer terminal whose
  size differs from the holder's is a tmux pane running a client that
  must render, not pass through.
- **Where it leads:** once C runs, "tmux in the terminal" is a front
  end, not a foundation. A plain front end (`rlord attach` directly in
  the user's terminal, B's model) can be added beside it later, at which
  point tmux becomes optional to install. Or never, if the tmux front
  end keeps earning its place.

### Not candidates

- **tmux control mode feeding rlord's own emulator** (tmux hosts,
  rlord renders for web and phone): all of B's emulator work while
  keeping tmux's quirks and dependency.
- **zellij or WezTerm's mux:** section 3.
- **The vendors' structured protocols as the substrate:** closed for
  Claude Code.
- **Node with `@xterm/headless` on the host:** a runtime rlord doesn't
  ship.

### Side by side

| | A: keep, hide better | B: own host, no tmux | C: own host, tmux front end |
| --- | --- | --- | --- |
| Web and phone are real clients, not fake tmux clients | no | yes | yes |
| Native scrollback, selection, find on web | partly (prefill) | yes | yes |
| Control enforced without leaks | no (paste gap) | yes | yes |
| Slow client can't grow host memory | by workaround | by construction | by construction |
| tmux copy mode and the user's keys in the terminal | yes | no | yes |
| Split for an editor | yes | no (terminal's own splits) | yes |
| One emulator between agent and terminal | no | yes | no (terminal only) |
| tmux required to install | yes | no | yes, until a plain front end exists |
| rlord maintains a terminal emulator dependency | no | yes | yes |
| Size | small, additive | very large, every surface | large, substrate plus web bridge and control |

## 6. Recommendation

**Do A's scrollback and clipboard work now; treat C as the direction,
gated by a spike; decide B only after living with C.**

Why not jump:

- The pain today is on the web and the phone, and the pieces that fix
  what the user feels first (a clipboard that works, a history the page
  can scroll and search, the transcript as the long history) are small,
  ship one at a time, and are needed under every candidate. They are
  already `web-desktop.md` round 3.
- The terminal is not where it hurts. B spends most of its effort
  rebuilding the one context that works, for a user who loves it.
- An emulator is a permanent dependency to own. That is worth taking on
  for a clear gain, and the gain is the web and phone path plus control
  enforcement, which is C.

Why C is the direction rather than staying on A:

- rlord is no longer a terminal tool with a web view; two of its three
  screens are not tmux clients and are being made to pretend they are.
  The pretending is where the hacks and the two failed-or-gapped gates
  are.
- It removes the single shared process whose death kills every agent.
- It ends the bet on tmux versions for anything but the terminal's
  comfort.
- It leaves the user's tmux untouched as a way of working, and makes
  dropping it a choice instead of a rewrite.

**The spike that should come before any commitment** (throwaway code on
a scratch data folder, stand-in agents plus recorded byte streams from
the three real agents, never `tmux -L rlord`):

1. *Fidelity.* Feed recorded sessions of Claude (classic and
   fullscreen), Codex and OpenCode through `vt100` and through
   libghostty-vt; replay the snapshot into xterm.js and into a real
   terminal; compare with the live screen. Covers wide characters,
   synchronized output, mouse modes, bracketed paste, the keyboard
   protocols the agents turn on, OSC 52 and OSC 8. Pass: a client
   attaching mid-turn sees what a client attached from the start sees.
   This picks the emulator or ends the idea.
2. *The fixed terminal.* An agent started with no client attached comes
   up correctly, and Shift+Enter, Option keys and the mouse work from
   both a real terminal and the page.
3. *Survival.* Holders outlive a daemon restart, a binary upgrade and
   the service manager's restart on macOS (launchd) and Linux (systemd
   user unit); a newer daemon talks to an older holder.
4. *Flood and slow reader.* Host memory stays flat with a client that
   stops reading; the client gets one clean screen when it resumes.
5. *tmux as a front end.* `rlord attach` inside a tmux pane: copy mode
   and search see replayed history; a viewer at another size draws
   correctly; latency and flicker are no worse than today.

If 1 or 2 fails on both emulators, stay on A and revisit when the
libraries move. If they pass, write the plan for C as its own effort.

**Whatever is decided:** keep the transcript as the first-class history
on every screen, and stop designing features that need the multiplexer's
buffer.

## Decisions (the user, 2026-12-01)

The user accepted every recommendation in section 7:

1. **Goal:** stop tmux leaking into the web and the phone, not drop tmux.
   tmux stays in the terminal.
2. **tmux copy mode stays** in rlord's terminal for now.
3. **The editor case** is a place to write a long prompt or notes, not a
   split: the agent's `$EDITOR` key (same pane, every screen) plus the
   page's and phone's compose and notes fields.
4. **Keep pinning the inline renderers** for now; design nothing new that
   breaks when an agent is full-screen.
5. **The page owns the wheel and history** (A's prefill), after the
   clipboard. `web-desktop.md` question 3 is revised to match.
6. **Zig / libghostty-vt only if `vt100` fails** the spike's gate 1.
7. **The C spike comes after `web-desktop.md` round 3.**

So option A's clipboard (OSC 52) and history work is in scope now, as
part of `web-desktop.md` round 3. This doc waits for the spike.

Round 3 built it (2026-12-04; `web-desktop.md` Progress): the desktop
page's prefill, its own wheel (its view has `mouse off`), and OSC 52
write-only for the holding, focused page. The phone keeps tmux copy
mode for now.

## 7. Questions for the user

Each with a recommendation. All answered; see "Decisions" above.

1. **Is the goal to stop depending on tmux, or to stop tmux leaking into
   the web and the phone?** They lead to B and C. *Recommend the second:*
   keep tmux in the terminal, where it is good and yours.
2. **Would you give up tmux copy mode in rlord's terminal for native
   terminal scrollback and find (Ghostty's own)?** This is the real cost
   of B. *Recommend: not now.* Try it after C by attaching plainly to one
   session; decide from use, not from a doc.
3. **The editor split: is it the split you want, or a good place to
   write a long prompt or notes?** If the second, the agent's
   `$EDITOR` key (same pane, every screen) and a compose and notes field
   on the page and phone cover it without any mux. *Recommend:* treat it
   as the second and make those good; the split stays available under A
   and C anyway.
4. **Should rlord keep pinning the agents to their inline renderers?**
   Today yes, for tmux history. Inline flickers more and the vendors are
   moving off it; fullscreen gives up host-side history for the agent's
   own scrolling, search and copy. *Recommend:* keep the pin for now,
   make it a per-surface choice later, and design nothing new that
   breaks when an agent is full-screen. I can't tell how long Claude
   Code's classic renderer will stay; that is the largest unknown in
   this doc.
5. **May the page take over the wheel and history from tmux (A's
   prefill), or should web history stay tmux copy mode with a working
   clipboard?** This is `web-desktop.md` question 3, which recommended
   keeping tmux's. *Recommend revising it:* fix the clipboard first
   (small, certain), then prefill, because page-owned scrollback is the
   story that survives every candidate here.
6. **Is a Zig toolchain in the build acceptable if the spike says
   libghostty-vt is clearly better?** It touches release.yml, the local
   release fallback and crates.io publishing. *Recommend:* only if
   `vt100` fails gate 1; prefer the pure-Rust crate.
7. **Run the spike now, or after the desktop web rounds?** *Recommend
   after round 3* (clipboard and history), since that work tells us how
   much pain is left for a new host to remove.

## Unsure, or not verified

- libghostty-vt's 1.0 and its API for formatting a screen and
  scrollback: from secondary sources and from what zmx and boo say they
  do with it.
- `vt100`: whether `contents_formatted` can include scrollback (it
  describes the visible screen), and its coverage of newer protocols.
  The spike's gate 1 answers both.
- xterm.js 6 and the kitty keyboard protocol.
- Codex's current default renderer; two clients on one Codex thread or
  one OpenCode session.
- Whether Claude Code can be made to copy by OSC 52 when it runs locally
  (it uses the host's clipboard tool there). If not, an in-agent
  selection on the phone always lands on the computer.
- How tmux behaves as a front end for a pass-through client at scale
  (gate 5); it should be an ordinary pane program, but nothing here
  tested it.
- Memory held by a holder per session with a large scrollback; tmux's
  own figure for 50,000 lines was not measured either.

## Sources

- Claude Code: [fullscreen rendering](https://code.claude.com/docs/en/fullscreen),
  [terminal config](https://code.claude.com/docs/en/terminal-config),
  [remote control](https://code.claude.com/docs/en/remote-control),
  [Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview),
  [issue #60185](https://github.com/anthropics/claude-code/issues/60185)
- Codex: [app-server](https://learn.chatgpt.com/docs/app-server),
  [forum thread on tmux scrollback](https://community.openai.com/t/umm-looks-like-recent-versions-may-prevent-scrolling-up-for-more-information-in-tmux-session-via-ctrl-b/1402100)
- OpenCode: [server](https://opencode.ai/docs/server/),
  [CLI](https://opencode.ai/docs/cli/),
  [#25253](https://github.com/anomalyco/opencode/issues/25253),
  [#11996](https://github.com/anomalyco/opencode/issues/11996)
- tmux: [CHANGES](https://raw.githubusercontent.com/tmux/tmux/master/CHANGES),
  [clipboard](https://github.com/tmux/tmux/wiki/Clipboard),
  [control mode](https://github.com/tmux/tmux/wiki/Control-Mode)
- Detach tools: [shpool](https://github.com/shell-pool/shpool),
  [zmx](https://zmx.sh) ([repo](https://github.com/neurosnap/zmx)),
  [boo](https://github.com/coder/boo)
- Emulators: [vt100](https://docs.rs/vt100),
  [alacritty_terminal](https://docs.rs/alacritty_terminal),
  [libghostty-vt crate](https://docs.rs/libghostty-vt/0.2.0/libghostty_vt/),
  [Zed persistent-terminal RFC](https://github.com/zed-industries/zed/discussions/50584)
- Terminal apps: [VS Code terminal persistence](https://code.visualstudio.com/docs/terminal/advanced),
  [VS Code ptyService.ts](https://github.com/microsoft/vscode/blob/main/src/vs/platform/terminal/node/ptyService.ts),
  [iTerm2 tmux integration](https://iterm2.com/documentation-tmux-integration.html),
  [Ghostty 1.3 notes](https://ghostty.org/docs/install/release-notes/1-3-0),
  [zellij web client](https://zellij.dev/documentation/web-client),
  [Warp session restoration](https://docs.warp.dev/terminal/sessions/session-restoration)
- In this repo: `docs/architecture.md` ("tmux supervisor", "Web UI",
  "Control", "rlord's private tmux server"), `docs/working/web-ui-remote.md`
  (gate results 1a and 1b, the rejected bridges),
  `docs/working/web-desktop.md` (gap 5, question 3).
