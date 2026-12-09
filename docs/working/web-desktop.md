**Status:** in progress (questions decided 2026-12-01; all six rounds of the plan built, 0 to 5; no PR yet, the user's call of 2026-12-04; the effort goes on on the dark branch: "Owed" below is what is left, "Promoting" what moves to the official docs at the end)

# The desktop web page: as nice as the terminal

The user's goal: "the web interface for this would be as nice to use as
directly using the terminal".

Scope: the **desktop browser page** (`crates/web/ui`, entry `main.tsx`,
served by `rlord-web` on `127.0.0.1`). Not the phone page (`phone.ts`,
`views/Phone.tsx`, `phone.css`), which shares components with it and must
not regress. Branch: `feat/web-ui-6`, off `feature/web` (dark: no
releases until the final merge to `main`).

This doc is the gap list, the target, the rounds, and the record of what
each round built and what is owed. No time estimates in it or in reports
about it.

## What the page is today

Read from the code at `2634dc6` (PR #96). Not looked at live for this
plan: the scratch demo at `/tmp/rwd/r2` runs real Claude, and this
machine has no headless browser the repo's tooling drives. Round 0 fixes
that.

- **Layout** (`main.tsx`, `app.css`): a header bar (brand, connection,
  Code folder / Keys / Devices), a fixed 440 px list on the left, the
  rest for one view. Under 900 px, one at a time.
- **List** (`views/List.tsx`): New session / Manual buttons, Sessions and
  Groups tabs, a filter box (the daemon parses the TUI's syntax), sort
  select, reverse, live/archived select, the overlord's row with a "tell
  the overlord" box, then rows as cards (status, name, agent, usage, age,
  tags, description).
- **A session** (`views/Session.tsx`, `components/Actions.tsx`): a header
  line (name, status, agent, model, branch, tags, description), a row of
  buttons (Resume / Restart / Stop / Archive / Pin / Edit / Fork), then
  the live pane.
- **The pane** (`components/Pane.tsx`, `term.ts`): xterm.js 6 with the
  fit and WebGL addons only, 13 px, one fixed dark theme, `scrollback:
  0` (tmux keeps history; the wheel enters copy mode), Option is Meta,
  Option-click selects past tmux's mouse mode. Control (one holder, Take
  over) works.
- **Forms**: describe-then-confirm new session, manual, fork, code
  folder, keys (read-only), devices.
- **Keys**: `n`, `N`, `f`, and only when focus is outside the pane and
  any field. Nothing else.
- **Tests**: vitest units over the page's logic (`test/*.test.ts`,
  xterm headless for the terminal), fixtures held to the daemon by
  `crates/daemon/tests/web_api.rs`. No test drives the desktop page in a
  real browser.

## What a user does in the TUI and the terminal

The TUI (`crates/tui`, defaults from `[keys]`):

- Move: `j`/`k`, `g`/`G`, wheel, click. Open: `enter` (resumes a stopped
  one), double-click, digits `1`–`9`.
- Find: `/` filters as you type, `enter` attaches to the top match.
  `o` sort, `O` reverse, `a` archived, `U` usage measure.
- Tabs and groups: `tab`, `H`/`L`, `h`/`l` between the group column and
  its sessions, `p` favourite, `J`/`K` reorder favourites, `R` rename a
  group.
- Act on the selected row: `r` restart, `S` stop, `x` archive (asks),
  `u` unarchive, `p` pin, `R` rename, `D` describe, `E` notes
  (`$EDITOR`), `#` tags editor (suggests tags in use), `f` fork, `n` /
  `N` new. Right-click: the same as a menu.
- Look: the preview (live pane) and the details card (status in words,
  repo, branch, working dir, four timestamps, tags, description, notes,
  background tasks, shells, Remote Control, sub-agents); `l` the event
  log; hover a row for what each status mark means; `?` every key and
  symbol; `:` the command launcher.
- The overlord: Option-O opens its overlay over anything, Option-S
  switches agent.
- From inside any agent pane: Option-D back to the list, Option-O the
  overlord, Option-T take over.

The terminal itself (an attached tmux pane in kitty, iTerm2, Ghostty):
every key reaches the agent; the wheel scrolls history; drag selects and
the terminal copies it; paste (text, and images where the agent takes
them); URLs open on click; the font, size and theme are the user's own;
resize is instant; nothing else on screen.

## Gaps, ranked by how much they hurt daily use

1. **The keyboard stops at the pane.** Once the terminal has focus there
   is no key back to the list, to the overlord, or to another session.
   The web key table (`rlord-web`, `tmux::bind_web_table`) has no
   keyboard bindings on purpose, so Option-D goes to the agent. In the
   terminal that one key is pressed constantly. Every switch on the page
   is a mouse trip.
2. **The list has no keyboard.** No `j`/`k`, `enter`, `/`, digits, sort,
   archived, tab or group keys, no per-row action keys. The TUI's whole
   model (search, enter, act) is missing.
3. **No fast switch.** No "jump to a session by typing", no "back to the
   one I was in", no "next one that needs me". With the list out of
   reach by keyboard, this compounds gap 1.
4. **The terminal is a guest in its own view.** Header bar, session
   header and a row of buttons sit above it; the list takes a fixed 440
   px beside it and can't be narrowed or hidden. On a laptop the pane is
   much smaller than the same session in a terminal window.
5. **Copy, scroll and links are worse than a terminal.**
   - Selecting needs Option-drag whenever the agent has the mouse; plain
     drag starts tmux's copy mode, whose copy never reaches the system
     clipboard (no OSC 52 handling, no bridge from tmux's buffer).
   - `Ctrl-C` can't copy on Linux and Windows (it is the interrupt) and
     there is no `Ctrl-Shift-C` / `Ctrl-Shift-V`.
   - History is tmux copy mode only: no native scrollbar, no find.
   - URLs and file paths aren't clickable (no links addon).
6. **Browser-owned keys never arrive**: `Cmd-W`/`T`/`N`/`L`, and on
   Linux and Windows `Ctrl-W`/`T`/`N`. `Ctrl-W` (delete word) closes the
   tab. A browser tab can't fix this; an installed app window with the
   Keyboard Lock API (Chromium) can for most of them.
7. **The page doesn't call you.** The title is always "rlord": no count
   of sessions that need you in the tab, no notification when one starts
   waiting. In the terminal the list is one key away; a browser tab is
   usually behind another.
8. **Fixed look.** One dark terminal theme and a 13 px font, whatever
   `theme` in `config.toml` says and whatever the user's terminal uses.
   No font size keys.
9. **No details.** The header shows a few facts; the TUI's details card
   (working dir, repo, timestamps, notes shown, sub-agents, shells,
   background tasks, the status explained) and the event log aren't
   there. Notes are only inside the Edit form.
10. **Row actions and editing are slower.** Every action is a button on
    the open session; nothing acts on a list row without opening it (no
    context menu, no keys). Tags are a plain text field (no suggestions,
    no "new tag?" check). No usage-measure switch. Groups can't be
    favourited, reordered or renamed (no ops exist for these).
11. **The overlord is a place, not an overlay.** Going to it leaves the
    session; in the terminal Option-O drops it over what you were doing
    and puts you back. The "tell" box covers one-line requests only.
12. **No help or launcher.** No `?` (keys, status symbols), no `:`.
13. **Small things**: the empty right side says only "Pick the overlord
    or a session"; the list is cards where the TUI is a dense table;
    hovering a status mark explains less than the TUI's popup.

Not gaps (by design, stays so): changing keys, first-time overlord
setup, and pairing/confirming/revoking devices from anywhere but the
user's own hand.

## Target experience

A window you can live in without the mouse, where the terminal is the
main thing and the list is a sidebar.

- **Terminal first.** With a session open the pane fills the window
  except for one slim line (name, status, a few facts, a `⋯` menu for
  the actions). The list is a sidebar that can be resized and hidden
  (remembered in `localStorage`). Details are a panel opened on demand,
  not rows above the pane.
- **One escape key, as in the terminal.** The page handles a small set of
  *page keys* before xterm.js sees them, mirroring rlord's tmux
  bindings: back to the list (Option-D), the overlord (Option-O), take
  over (Option-T), a switcher. They are read from the daemon's key
  config (`keys.list` already returns it) so a user who moved Option-D
  gets the same key here. Everything else goes to the agent, as today.
- **The list has the TUI's keys.** Focus in the list: `j`/`k`,
  `g`/`G`, `enter`, `/`, digits, `o`/`O`/`a`/`U`, `tab`, `H`/`L`, and
  the row actions with the TUI's confirmations. Same letters, read from
  the same config. A user who knows the TUI knows the page.
- **A switcher** (the page's `:` and `/` in one): type to filter
  sessions and commands, `enter` goes. Opened from anywhere, the pane
  included.
- **Copy and paste like a terminal app**: selection copies; tmux's
  copy-mode copy lands on the system clipboard; paste works with the
  platform's keys; links open.
- **The page calls you**: the tab title carries the count that need
  you; opt-in notifications.
- **It looks like the user's rlord**: the page's terminal theme follows
  `theme`; font and size are settable.
- **An app window when wanted**: installable (a web manifest), where the
  browser's own keys can be locked to the page.

What it is not: a second TUI drawn in HTML. Forms, menus, details and
editing use what a browser is good at (real text fields, a context menu,
a resizable panel).

## Constraints

- **The `rlord` binary has no network code** (`cargo xtask check-deps`).
  Everything here is in `crates/web` and `crates/web/ui`, plus plain
  daemon RPCs.
- **A new browser action is an op**: on `web::OPS`
  (`crates/daemon/src/web.rs`) with its arguments and its `remote` flag,
  in `proto.ts`'s `OPS`, tested in `crates/daemon/tests/web_api.rs`.
  `ui.*`, `setup.*`, `config.*`, `tmux.*`, `admin.*` stay forbidden
  families; what a page needs from them is hand-answered with arguments
  picked one by one. New ops here default to `remote: false` (desktop
  only) unless the phone wants them; a remote one stays within
  `web::API`'s level (`remote_api.json`).
- **CSP.** The local plugin sends `style-src 'self' 'unsafe-inline'`
  (`crates/web/src/http.rs`, for xterm.js's run-time `<style>`); the
  phone app's page is `style-src 'self'`. The code is shared, so the
  rule is the phone's: classes in CSS files, no `style="…"`, no
  `<style>`, no external fonts or images; CSSOM writes only for truly
  dynamic values (a dragged sidebar width). `script-src 'self'`: no CDN,
  every addon bundled and listed in `THIRD-PARTY-LICENSES.md`.
- **The phone page must not regress.** Desktop-only modules are imported
  only from `main.tsx` (as `views/panes.tsx` is), so the phone bundle
  doesn't grow or gain a network API (`cargo xtask web check-app`,
  `check-deps`). Shared components change only behind a prop the phone
  doesn't pass. Desktop CSS goes in a new `desktop.css` imported by
  `main.tsx`, or in `app.css` under `.app` selectors the phone doesn't
  match. Each round runs `cargo xtask web check`, `web build --app`,
  `web check-app`, `app test-e2e` (and `app test-ios` when a shared
  component changed).
- **Forms follow describe, then confirm** (CLAUDE.md): a describe field,
  hint fields with defaults, a `confirm_*` tool that reopens the form.
  No new form in this plan needs an overlord turn; metadata edits (tags,
  description, notes) are direct, as in the TUI.
- **The overlord's instructions**: a new thing the overlord can see or
  set (a list view value, a UI command the page takes) updates
  `crates/daemon/src/overlord.md` in the same change. Page-only
  conveniences (keys, sidebar width, the switcher) don't.
- **Control is unchanged**: one holder per pane, enforced by the daemon
  and the plugin. Page keys are navigation, never a way around it.
- **Device actions stay the user's**: no key or command confirms or
  revokes a device without the Devices form.
- **No install migrations**: new settings get defaults at creation.
- **Official docs**: a round that changes what the page does updates
  "Web UI" in `docs/architecture.md` and "The web UI" in
  `docs/guide.md` in the same PR.

## Rounds

One branch (`feat/web-ui-6`), one PR into `feature/web`, a commit or a
few per round. Each round is usable by itself. Order is by hurt.

### Round 0: see it, and test it in a browser

- `cargo xtask web e2e`: start a scratch rlord (the demo's set-up:
  own tmux socket, stand-in agents, `RLORD_NO_LOGIN_SHELL=1`, own data
  dir and port, `127.0.0.1`), open the desktop page in a headless
  browser, run tests, write screenshots to a folder. Never `tmux -L
  rlord`, never the default server, no real agent.
- First tests: the list loads; opening a session shows its pane; typed
  text reaches the stand-in agent; `n` opens the form.
- "Before" screenshots at 1440×900 and 1280×720: list, a session, the
  overlord, each form. Kept out of git.

Accept: the task passes locally and in CI's web job; screenshots exist.

### Round 1: keys

- `keymap.ts` (pure, unit-tested): the daemon's key config (`keys.list`)
  to page bindings; which keys are page keys in the pane, which apply in
  the list.
- Page keys while the pane has focus, taken in
  `attachCustomKeyEventHandler` (desktop only): back to the list, the
  overlord, take over, the switcher (round 2). Focus goes to the list's
  selected row.
- List keys: move, top/bottom, open, digits, filter (`/` focuses the
  box; `enter` there opens the top match; `esc` clears then leaves),
  sort, reverse, archived, tab, `H`/`L`, group column `h`/`l`.
- Row action keys on the selected row with the TUI's confirmations:
  restart, stop, archive, unarchive, pin, fork, rename, describe, notes,
  tags (the last four open the Edit form focused on that field until
  round 5).
- `?`: every key and every status symbol, from the same table. It also
  names the agent's own "edit the prompt in `$EDITOR`" key (Ctrl-G in
  Claude Code), which no page key may claim: it is how a long prompt is
  written on every screen (`tmux-question.md` decision 3).
- Focus is visible (a ring on the list, the cursor in the pane) and
  never lost: closing a form or a menu returns it where it was.

Accept: from page load, open a session, type, return, filter, open
another, archive one, all without the pointer (an e2e test does exactly
this). Unit tests for `keymap.ts`. A key the user changed in
`config.toml` changes on the page (e2e with a scratch config). The
phone's bundle and tests unchanged.

### Round 2: terminal first, and the switcher

- Layout: the pane fills the main area; the session header becomes one
  line; the action buttons move into a `⋯` menu (also the row's
  right-click menu) with their keys shown. Sidebar: drag to resize, a
  key and a button to hide, both remembered.
- The switcher: sessions (the daemon's filter, as the list's) and
  commands (the launcher's set that makes sense here: sort, archived,
  usage, new, code folder, keys, devices, web-only ones such as hide
  sidebar). "Previous session" (a page-side stack) and "next that needs
  you" as commands with keys.
- The overlord as a drawer over the current session (its pane, sized as
  a holder), toggled by the overlord key; `#/overlord` stays as the full
  view. Depends on question 4.
- The empty state: what needs you, and the keys.

Accept: at 1440×900 the pane's rows and columns are within a few of a
terminal window the same size (measured in e2e and written here). The
switcher reaches any session in a filter word plus `enter`. Screenshots
reviewed against round 0's.

### Round 3: the terminal's own quality

- Clipboard: selection copies (`Cmd-C`; `Ctrl-Shift-C` and
  `Ctrl-Shift-V` elsewhere); tmux's copy-mode copy reaches the system
  clipboard (OSC 52 through the view client: `set-clipboard` on the
  view session, xterm.js's clipboard addon, write only, never read).
  Plain-drag selection when the agent hasn't asked for the mouse.
- Links: the web-links addon; open in a new tab with `noopener`. Only
  `http`/`https`.
- History (question 3, revised: the page owns the wheel and history;
  `tmux-question.md` option A). After the clipboard:
  - Prefill: on open, the daemon reads the pane's inline history
    (`capture-pane -e -J -S -<n>`, bounded) and the plugin sends it ahead
    of the live screen, so xterm.js has real scrollback (`scrollback` no
    longer 0 on the desktop page). A new op or a field on `pane.open`;
    remote only within the `api` level if the phone takes it later.
  - The wheel scrolls the page's buffer when the agent hasn't asked for
    the mouse; the web key table's wheel bindings go (tmux's view client
    and the page must not both own the wheel). Full-screen agents still
    get the wheel as mouse events.
  - A find bar over xterm.js's buffer (the search addon).
  - Known edge: after a resize tmux reflows and the prefilled lines
    don't, until the pane is reopened. Recorded, not fixed.
  - The transcript stays the long history (the Transcript tab).
- Font size keys (`Cmd`/`Ctrl` `+`/`-`/`0`, remembered); the font family
  from a setting; the terminal theme from rlord's `theme` (a new
  read-only op or a field in `hello`; the palette table lives in one
  place and a fixture holds the page's copy to it).
- Unicode width (the unicode addon) checked against the agents' TUIs.

Accept: e2e copies a selection and a copy-mode yank (OSC 52) and reads
both from the clipboard; the wheel scrolls prefilled history and find
finds a line in it; a URL in the pane is a link; font size survives a reload;
each theme's screenshot matches the TUI's palette. `app test-term` still
passes (the phone shares `term.ts`).

### Round 4: the page calls you, and the app window

- The tab title: the count that need you and the open session's name. A
  favicon mark while any do.
- Notifications (opt-in, asked on a click, off by default): a session
  starts needing you while the page is hidden. Click goes to it. Driven
  from snapshots; no new op.
- A web manifest and icons so the page installs as an app window
  (Chromium, Safari's "Add to Dock"). In that window, Keyboard Lock
  where the browser has it, so `Ctrl-W`, `Cmd-W` and friends reach the
  agent; a visible line says which keys the browser still keeps.
  `rlord web` gains nothing new: the installed app opens the same URL.

Accept: unit tests for the title and the notify rule (one per change of
state, none for the session on screen); e2e checks the manifest is
served with the right headers and the CSP still holds. A by-hand list
for what a headless browser can't show (installed window, locked keys).

### Round 5: details, editing, groups

- A details panel (a key and a button): the TUI card's fields. Needs
  what `SessionBase` lacks (sub-agents, shells, background tasks, the
  status lines): one read-only op returning the card `rlord show`
  prints, built by the daemon so the page doesn't re-derive it. The
  event log as a tab of the panel.
- Inline edits: description and notes in place (with the agent's
  `$EDITOR` key, this is the editor case: no splits); the tags editor with
  suggestions from the snapshot's groups and the "new tag?" check.
- Groups: favourite, reorder, rename (new ops over the daemon's existing
  group methods; the overlord already has tools for these, so
  `overlord.md` needs nothing new).
- The usage-measure switch; a denser row option (one line per session).

Accept: `web_api.rs` tests for each new op; fixture-held types; e2e for
the tags editor and a group rename.

### Reconcile

The round that finishes the effort promotes what lasts into
`docs/architecture.md` ("Web UI": page keys and where they come from,
the clipboard path, the app window) and `docs/guide.md`, then removes
this doc (a residue in `docs/working-archive/` only if something is
owed).

## Decisions (the user, 2026-12-01)

The user accepted the recommendations below, with question 3 revised by
`tmux-question.md` (decision 5): **the page owns the wheel and history**,
not tmux copy mode. Option A's clipboard (OSC 52) and history work is in
round 3. Summary: Playwright, dev-only; page keys mirror rlord's tmux
keys, read from the config; the overlord as a drawer; no splits;
notifications and the app window in, both opt-in; the terminal theme from
`config.toml`, font and size per page; rounds in the order written; one
PR into `feature/web`, opened after round 2 with the user's go-ahead.

### Decisions (the user, 2026-12-04)

1. **The page's own keys are config keys.** Alt-k (switcher), Alt-l
   (previous session) and Alt-j (next waiting) moved from fixed page keys
   to `[web] switcher`, `previous_session` and `next_waiting` (list
   spelling, defaults unchanged), listed and checked on the key screen
   (`keys::Scope::Web`) and handed to the page through `keys.list`'s
   `spec`. The TUI has no equivalent of any of the three, so it binds
   none of them: its launcher is the list's `[keys] command` (`:`, list
   only, nothing opens it from inside a pane), `[tmux] next` / `prev`
   step through the list in order (not "the one I was in before"), and
   nothing jumps to the next session waiting on you. Its key screen lists
   them under "On the desktop web page".
2. **No PR yet**: round 3 continues on the branch.
3. **The server-wide clipboard passthrough is accepted** (round 3's
   `set-clipboard on` / `get-clipboard off` on rlord's tmux server, so an
   agent's copy also reaches the user's own terminal).
4. **The whole desktop page follows the theme**, not only its terminal: a
   light theme gives a light page. Desktop page only (the phone page keeps
   its own tokens and look); shared code stays under `style-src 'self'`;
   the desktop page's palette is defined as tokens. Built before round 4.
5. **Go on to round 4.**

### Decisions (the user, 2026-12-04, before round 5)

1. **CSP `manifest-src 'self'` is accepted** (round 4's one CSP change,
   for the web app manifest).
2. **The desktop page's status colours are the TUI's**, taken from the
   configured theme as the TUI takes them (working green, needs you
   yellow, your turn cyan, error red, starting the overlord's colour,
   stopped faint; a usage limit yellow, background work the accent).
   Desktop page only: the phone keeps its own tokens. Specifics can be
   iterated later. Done first, before round 5.
3. **Go straight to round 5.** A spike with no other users: move fast,
   keep the repo's hard rules and gates.

### Decisions (the user, 2026-12-09)

1. **The overlord is a modal, not a drawer.** Round 2's drawer (a
   right-side panel beside the open session) was wrong: the overlord
   isn't tied to the session you are on, it is its own overarching
   session. It is now a modal centred over the page, as the TUI's
   overlay: Option-O opens and closes it from anywhere (the list, a
   pane, nothing open); Option-D (the overlay's other close key), its
   close button and a click on the backdrop close it too; Escape does
   not (it is the agent's). Focus goes into its pane on open and back
   where it was on close. 90% by 85% of the window (the overlay's
   default `[overlord] width`/`height`), filling a narrow window, over a
   dimmed list and session; the session under it keeps its pane and its
   size. Its own pane slot (`overlord`, round 2's per-pane slots); its
   line: name, status, agent (chips to switch when more than one is
   installed, as the overlay's top row), model, `⋯`, close.
   - *Decided here:* **no full-page overlord view on the desktop.**
     `#/overlord` now means "the modal is open" over the last place
     shown, so every link to it (the list's overlord row, a
     notification, the overlord's `goto`, the forms that hand a request
     to it) opens the modal, and the browser's Back closes it. A
     separate view would be a second way to the same pane with nothing
     the modal lacks; on a narrow window the modal fills the screen,
     which was the view's only remaining use. The phone keeps its own
     view (`views/Overlord.tsx`, now phone-only).
2. **The new-session form says where it goes.** One muted line under
   the "New session" title of the describe form (`n`), the user's
   approved copy: "Sends this to the overlord, which starts the session.
   You can also ask the overlord or any of your sessions to start one."
   In the TUI (`newform.rs`, two lines at the sentence break: the box is
   82 columns; its old last header line, "This form sends the same to
   the overlord, with optional hints.", is dropped as the same message)
   and on the web page (`NewSession.tsx`, shared, so the phone shows it
   too).
3. **No manual new-session form, anywhere.** The user: "Kinda the whole
   point of the project is to have things go to the overlord not be
   done manually." New sessions are made through the overlord (the `n`
   form) or by asking the overlord or any session. Removed: the TUI's
   `N` (`[keys] new_manual`, its launcher command, help and key-screen
   rows; an old config's `new_manual` line is ignored), the web page's
   "Manual" button, its switcher command and key, and the describe
   form's "Fill in every field yourself instead" link (the phone's
   too), the "N for the manual form" hints in two errors, CLAUDE.md's
   "a manual form can exist alongside" line.
   - *Kept, flagged to the user:* the overlord's **proposal** form
     (`propose_session`): the same full form, but filled in by the
     overlord for the user to check and launch, so it is the overlord's
     path, not a manual one. TUI `FormKind::Manual` is now
     `FormKind::Proposal` ("The overlord's proposal"); the page keeps
     the form kind's wire name `manual` (reported to the daemon in
     `page.report`/`ui.state` and pinned by tests) and `session.new`
     (the proposal's launch). Dropping `propose_session` too, in favour
     of `confirm_new_session`, would remove an MCP tool: the user's call.
4. **The code-folder form goes through the overlord**, like new
   sessions (`n`). It had a direct Save, on the web page and in the TUI
   alike: with no description it wrote `code_dir` and `repo_roots` by
   plain code. Now every send goes to the overlord
   (`overlord.setup_request`, "Send to the overlord", the description
   optional), which checks the folder and reopens the form with its
   proposal (`confirm_setup`); only the user's confirm of that is saved
   by plain code (`setup.apply`, `form.setup_save` on the page, kept for
   that). With no overlord the form says so and saves nothing. The
   request now says, by plain code, whether the folder exists (or that
   macOS guards it), and `overlord.md` tells the overlord to check that
   before proposing. One muted line under the title: "Sends this to the
   overlord, which checks the folder and updates your settings."
   (approved as final, decision 5). Devices stays user-only; Keys stays
   read-only. `rlord setup PATH` (the CLI): decision 6.

### Decisions (the user, 2026-12-09, later)

5. **The code-folder form's line is final.** "Sends this to the
   overlord, which checks the folder and updates your settings." The
   placeholder flags are gone (this doc; the review page's captions are
   rewritten when it is next regenerated).
6. **`rlord setup` goes through the overlord too.** It saved the code
   folder straight to the config (`setup.apply`, with its own prompts:
   the suggestion, `repo_roots`, create, `$HOME`). Now `rlord setup
   [PATH] [-d TEXT]` only delivers an `overlord.setup_request` (the same
   `ask::deliver` path as the forms' send, which starts a stopped
   overlord): PATH as the user's pick (else the current folder, if
   set), the configured `repo_roots` as they are, the description. Then
   it tells the user to carry on with the overlord (`rlord`, then
   Option-O, or the web UI); inside rlord's tmux it lands them in the
   overlay, as the forms do. No overlord yet: it says to run `rlord`
   first and sends nothing (setting one up is the first run's dialog,
   which the CLI can't do). Dropped: `--keep-roots`, `--allow-home`,
   `--json` and the interactive prompts (the overlord settles all of
   it). The CLI adds no reliance on `confirm_setup` reopening the form:
   what the overlord does with the request is the redesign's (decision
   7).
   - *Found, not the user CLI:* the fresh-install test
     (`xtask/src/fresh_install.sh`) ran `rlord setup ~/proj` to save a
     folder; nothing after it needs one, so it now checks that
     `rlord setup` with no overlord refuses and the config keeps
     `code_dir = ""`. The demo (`xtask/src/demo.rs`,
     `scripts/demo/demo.sh`) writes `code_dir` into its scratch config
     directly, and `web_api.rs` calls `setup.apply`: fixtures, left.
     Installers and the first start don't call it (first start opens
     the form).
7. **Describe, then confirm is being redesigned.** The overlord will
   no longer reopen forms for the user to edit (`confirm_new_session`,
   `confirm_setup`); a form goes to the overlord with light guidance and
   the overlord does the edit itself (the code folder through a tool),
   going back and forth with the user in its own conversation if
   needed. A separate planning pass designs it; until then
   `confirm_setup` and `setup.apply`-on-confirm stay as they are. The
   review page (`ui-shots`) is regenerated after it.
   - *Built 2026-12-09* (`docs/working/overlord-forms.md`): the forms
     hand off to the overlord; `confirm_new_session`, `confirm_setup`
     and `propose_session` are gone (settling decision 3's flag: the
     proposal form went too), and the overlord saves the code folder
     with `set_code_folder`. Decision 4's save path (`setup.apply` on
     the user's confirm, `form.setup_save`) is superseded.

## Open questions (as asked; decided above)

1. **Which browser tool drives the e2e tests and screenshots?**
   Recommend Playwright as a dev dependency of `crates/web/ui` only,
   run by `cargo xtask web e2e`, Chromium first. It is the only way to
   check keys, focus and the clipboard for real, and it gives the
   screenshots. Cost: a large dev download and a CI job. Alternative:
   vitest's browser mode (also Playwright underneath).
2. **Do page keys mirror rlord's tmux keys (Option-D, Option-O,
   Option-T) or get their own?** Recommend mirror, read from the
   config: one habit for both. Risk: Option-D can never be sent to an
   agent from the page, the same as in the terminal.
3. **History: tmux copy mode, or the page's own scrollback?**
   *Decided otherwise: the page owns it (see "Decisions").* Recommended
   keeping tmux's (one history, the same on every screen, no extra
   bytes) and fixing what hurts around it: copy reaching the clipboard,
   a visible "scrolling" mark, `esc` to leave. A native scrollbar and
   find would need the pane's history sent to the page and kept in step
   with tmux: a large, risky change for a later effort if still wanted.
4. **The overlord as a drawer over a session?** It means the page holds
   two panes at once (a session and the overlord), which Control allows
   (they are different panes) but the page has never done. Recommend
   yes, in round 2, since it is how the terminal works; fall back to
   "the overlord key toggles between the overlord and where you were"
   if two live panes prove fiddly.
5. **More than one session on screen (splits)?** A browser could; the
   terminal can't without the user's own tmux. Recommend no for this
   effort: two browser windows already do it, each a page of its own.
6. **Notifications and the installed app window: in scope?** Recommend
   yes to both (round 4): they are what makes a browser tab feel like
   an app you can leave open. Both opt-in.
7. **The page's theme from `theme` in `config.toml`, or its own
   setting?** Recommend follow `config.toml`, with the terminal font and
   size as page settings (they differ per screen).
8. **Round order.** Recommend as written (keys, layout, terminal
   quality, alerts, details). If copy and paste hurt most in the user's
   own use, round 3's clipboard part can move ahead of round 2.
9. **One PR for all rounds, or two?** Recommend one PR into
   `feature/web` (the user's preference for fewer, larger PRs), opened
   after round 2 with the user's go-ahead and grown from there.

## Progress

- Plan written from the code and docs.
- 2026-12-01: the user's decisions recorded (above).
- Round 0 built: `cargo xtask web e2e` (`xtask/src/web_e2e.rs`; the demo
  harness shared with `app test-term` in `xtask/src/demo.rs`), Playwright
  1.65.1 and `@types/node` as dev dependencies, tests in
  `crates/web/ui/test/web-e2e/` (their own tsconfig, Node's types kept out
  of the page's; `web check` typechecks them), a CI step in the `web` job
  with the browser cached. Tests: the list loads, a pane opens, typing
  reaches the stand-in agent (read back from the demo's tmux), `n` opens
  the form, screenshots of every screen and form at 1440×900 and
  1280×720. Passes locally; CI not yet run (nothing pushed).
  - Seen in the screenshots: a pane another page held minutes ago (30 s
    away grace) opens as a viewer, scaled small: the e2e takes over
    first (`hold`). Confirms gap 4 (the pane is small beside a 440 px
    list and three header rows).
  - The new-session form ignores Escape until its defaults load, and a
    modal's first focus is its close button (the header's, first in the
    document), not its first field. Round 1 fixes focus on the desktop.
  - The demo's form defaults show a real folder of this machine (the
    daemon's code-folder guess): harmless locally; screenshots aren't
    shared.
- Round 1 built (keys). `ui/src/desktop/`: `keymap.ts` (pure, unit
  tests in `test/keymap.test.ts` over the daemon's real `keys.list`,
  fixture `keys_list.json` written by `web_api.rs`), `nav.ts` (the DOM
  side), `Help.tsx` (`?`: keys from the same bindings, statuses drawn by
  the page's own `Status`), `Ask.tsx` (archive's yes/no), `desktop.css`.
  e2e `keys.spec.ts`: from load, open by filter, type, Option-D back,
  filter, open another, archive by `x` `y`, `g`/`j`/`k`, a digit, all
  without the pointer; the overlord key there and back; take over by key
  against a second page; pin, describe (edit form on the field, Enter
  saves), a form's first field and focus back on close, the help; a key
  moved in a scratch config (`[tmux] back = "M-b"`, `[keys] archive =
  "X"`, `config.reload`) moves on the page. Screenshots of the list's
  cursor and the help added.
  - Deviations from the plan: `keys.list` gained `spec` (the key in the
    list's spelling) rather than the page parsing the per-OS label; no
    keys built into the page: they work once `keys.list` answers, just
    after connecting (`html[data-keys=on]`, which the e2e waits for).
    `:` (launcher, round 2), `l` (event log, round 5) and `Q` aren't on
    the page. `[tmux] next`/`prev` work when set (off by default). The
    rename, describe, notes and tags keys open the session and its edit
    form on that field (the form lives under the session's buttons). `a`
    toggles live and archived (not "both"). On a narrow window the back
    key goes to `#/`. Only archive asks (the TUI's rule); restart, stop,
    pin and unarchive act at once with a one-line notice.
  - Shared code touched, each behind a prop the phone doesn't pass:
    `term.ts` `pageKey`; `Pane` `pageKey`, `bind`, `onOpen`; `Session` and
    `SessionActions` `edit` (Escape cancels the edit form only then);
    `Store.settled()` is new and unused by the phone. The shared `Modal`
    is unchanged: the desktop moves its first focus from the close button
    to the first field. The phone bundle gains those few lines of shared
    code and no module (`web check-app` passes; no desktop string in
    `dist-app`).
  - Gaps the e2e found and fixed on the way: a quick Escape after `?`
    arrived before the Modal's listener (Preact effects run after paint),
    so nav.ts closes the help itself; a re-sorted list blurred the focused
    row, so focus that falls to `body` for any reason goes back home.

- Round 2 built (terminal first, the switcher, the overlord's drawer).
  `ui/src/desktop/`: `switch.ts` (pure, `test/switch.test.ts`: the
  sidebar's width, `Recent`, `nextWaiting`, the switcher's results,
  `Toggles`), `Line.tsx` (the slim line), `Menu.tsx` (`⋯` and a row's
  right-click / menu key / Shift-F10), `Switcher.tsx`, `Drawer.tsx`,
  `Home.tsx` (the empty state), `Side.tsx` (grip, hide button),
  `icons.ts`; layout CSS in `desktop.css` (the phone loads `app.css`,
  so it is unchanged). e2e `layout.spec.ts`: the pane's size, the
  sidebar (drag, `b`, peek, all kept across reloads), the switcher (every
  live session by its name from the pane, a filter word, a command, `:`),
  previous and next-waiting, the menu (⋯, right-click, Shift-F10, an
  item's key, Describe, focus back), the drawer (two panes held, typing
  reaches the overlord only, the session's window keeps its size, close
  by key, back key), the empty state, `p p`. Round 1's specs moved to the
  new layout (`.line h1`; the overlord key over a session is now the
  drawer, and a new test covers the fallback from the list).
  - **Measured** (1440×900, Chromium, 13 px Menlo, cell 7×15 px; a
    terminal window this size is 205×60 cells): before (round 1's
    layout) 141×49; now 144×57 with the list shown (default 420 px), and
    **204×57 with it hidden**, within the plan's "a few" (the line takes
    two rows, the box's inset one). `layout.spec.ts` asserts within 3 and
    writes `pane-size.json` beside the screenshots.
  - Screenshots, before and after: this session's scratchpad
    `shots-round2/before` and `shots-round2/after` (not in git).
    Reviewed: the pane is now the window's main thing; the list's names
    truncate at the default width (the cards layout, gap 13, unchanged).
  - Round 1's owed "two quick `p` presses pin twice" is fixed (`Toggles`;
    the e2e fails on the old code).
  - Round 1's owed "the drawer needs a pane slot per pane" is done: slots
    `main` and `drawer`, and `Pane`'s `bind` cleanup names the pane that
    went (shared code, behind the desktop-only prop).
  - Deviations from the plan:
    - The switcher, "previous session" and "next that needs you" have
      fixed page keys (Alt-k, Alt-l, Alt-j): rlord's config has no key
      for them, and the plan reads page keys from the config. A config
      key on the same chord wins. Moving them needs a config key (see
      Owed: the user's call).
    - "Needs you" for the key means waiting on the user: needs you
      (`waiting_input`) first, then your turn (`idle`), in the list's
      order, skipping background work, limits and archived sessions.
    - Hiding the list is `b` in the list (no TUI key exists; a page key
      would take a key from the agents), the sidebar's button, the line's
      button, and the switcher's `hide the list`.
    - The back key over a hidden list *peeks* it over the pane (Escape
      or opening something puts it away) instead of unhiding it, so the
      pane never resizes for a look at the list.
    - Menu actions follow the keys' rules (only archive asks; restart
      and stop act at once with a notice), not the old buttons' (each
      asked). The overlord's Restart and Stop ask.
    - The header (brand, connection, Code folder / Keys / Devices) moved
      into the sidebar; with the list hidden, the line shows the
      connection only when it isn't open.
    - The overlord's own view (`#/overlord`) also got the slim line; its
      agent chips moved into its `⋯` menu ("Switch to …").
    - No new op: the switcher and "next that needs you" use `snapshot`
      with their own view.

- Round 3 built (the terminal's own quality). `ui/src/desktop/look.ts`
  (pure, `test/look.test.ts`: the look, `prefill`, OSC 52, links, the
  terminal keys), `termx.ts` (`DesktopTerm`: term.ts's new `extend` hook,
  which only the desktop's `Pane` passes), `Find.tsx`. Addons
  `@xterm/addon-search` 0.16.0, `addon-web-links` 0.12.0,
  `addon-unicode11` 0.9.0 (in `THIRD-PARTY-LICENSES.md` by the build);
  the phone's bundle has none of them (`web check-app`, and grepped).
  Rust: `tmux::capture_history`, `view_command_for` (`page_scrolls`: the
  view has `mouse off`), `set-clipboard on` / `get-clipboard off` in
  rlord's tmux.conf, daemon method `web.pane_history`, op `term.theme`
  (`Palette::terminal` in `core::themes`), the plugin's `history` on the
  pane socket. e2e `terminal.spec.ts`: a plain drag and the copy key, a
  copy-mode yank and the agent's OSC 52 read back from the clipboard, a
  query never answered; a URL clicked opens a new tab (`noopener`); the
  wheel scrolls prefilled history (tmux not in copy mode) and find finds
  a line in it; the text size survives a reload; three themes' terminal
  background pixel is the TUI palette's. `term-shots.spec.ts` shoots the
  same pane before and after (it runs on round 2's code too). The
  config-key test now moves `[web] switcher`. `web_tmux.rs`
  `a_page_that_scrolls_its_own_history` (history, `mouse off` only for
  the page's view, OSC 52 reaching the view, the clipboard options).
  - Screenshots: this session's scratchpad `shots-round3/before` (round
    2's code: the wheel is tmux copy mode, no theme) and
    `shots-round3/after` (not in git).
  - Unicode widths: Claude Code's glyphs (⏺ ✻ ⎿ ✢ ● ✓ ✗ ⚠ ❯ ⏵ …) are
    one column in tmux 3.8 and in xterm.js 6 with Unicode 6 or 11; emoji
    (🚀 ✅) are two in tmux and Unicode 11, one in 6. The page uses 11.
  - Design calls the plan didn't settle (picked plan-consistent, flagged
    to the user):
    - `set-clipboard` is a server option, not a session one: rlord's
      server now has `on` (it was tmux's default `external`, which drops
      an agent's OSC 52), so an agent's copy also reaches the user's own
      terminal, as it would without tmux; `get-clipboard off` so no pane
      can read the clipboard or another pane's copy (`-q`: tmux before
      3.5 has no such option).
    - The page's OSC 52 rule: write only while this page holds the pane
      and has the focus, never read, at most 1 MiB. A small handler of
      the page's own instead of xterm.js's clipboard addon (which reads
      too, and brings js-base64).
    - The page owns the wheel by giving its view `mouse off` (tmux then
      asks the browser for the mouse only when the agent does). The
      phone's views keep tmux's mouse and copy mode (its drag is the
      wheel), so the web key table's wheel bindings stay for it. The
      desktop ignores the view client's alternate screen, so what
      scrolls off after the prefill lands in the page's scrollback too.
    - The theme comes from the daemon whole (`term.theme`, computed from
      the TUI's palette), so the page has no copy of the table: the
      fixture holds its shape, `web_api.rs` its values. The palette to
      ANSI mapping (blue the accent, magenta pink, bright magenta the
      overlord's colour, black and white swapped on light themes) is
      new. A family follows the browser's appearance. Only the terminal
      follows the theme: the page around it stays dark (a light theme
      draws a light terminal in a dark page).
    - Copy, paste, find and text size are fixed terminal-app keys (Cmd
      on a Mac; Ctrl-Shift-C/V/F and Ctrl `+` `-` `0` elsewhere), not
      config keys. Text size keys work in a pane only (the browser's zoom
      elsewhere). Paste is the browser's own (no clipboard-read
      permission). The font family is set in the switcher (`font NAME`).
    - e2e runs with a dark colour scheme (rlord's default theme follows
      it), so screenshots compare with earlier rounds'.
  - Found and fixed: after Take over, the window kept the height
    measured with the control bar still shown (three rows short, tmux's
    dot fill under the pane) until the next resize; a page that becomes
    the holder now sends its size again (desktop only).
  - Gates run: `web check` (242 unit tests), `web e2e` (28 browser
    tests), clippy `-D warnings`, `fmt --check`, `cargo test --workspace`
    with `RLORD_TMUX_TESTS=1` (1224), `check-deps`, `web build --app` and
    `check-app`, `app test-e2e`, `app test-ios`.
  - Round 2's owed, done: the list's names no longer truncate at the
    default width (the agent column gives way first); the grip's drag no
    longer resizes the window on every frame (the panes fit once when it
    is let go); e2e for the grip's arrow keys and double-click, the
    overlord's `⋯` (restart and stop ask), and Take over in the drawer.

- The whole page follows the theme (decision 4 of 2026-12-04).
  `Palette::page` (`core::themes`) turns the TUI's palette into the
  page's tokens (`bg`, `panel`, `fg`, `dim`, `faint`, `line`, `accent`,
  `info`, `ok`, `warn`, `bad`, `banner`); `term.theme` hands them with the
  terminal's colours (`page` in each variant; fixture regenerated);
  `look.ts` `pageTokens` lets only known names with `#rrggbb` values
  through and adds `--term-bg`, the shadows and `color-scheme`; `main.tsx`
  writes them on `:root` (CSSOM, as `--side-w`) and the `theme-color`
  meta. `desktop.css` defines the tokens with rlord's dark and light
  variants as defaults (by `prefers-color-scheme`) and moves app.css's
  fixed colours (dialog scrim and shadow, the banner, the pane note) to
  tokens for the desktop only. The last theme is kept (`rlord.theme`) so
  a reload doesn't flash the default.
  - Mapping choices: `accent` (what can be acted on, and the brand) is
    the theme's overlord colour, as the page's lilac always was; `info`
    (working) is the theme's accent; `ok`/`warn`/`bad` its green, yellow,
    red; `panel` is the background 4% toward the text; `line` the border
    half-way to the background. rlord-dark (no background of its own)
    keeps the page's old `#121214`, so the dark page looks as before.
    The page's status colours stay its own (working blue, your turn
    green), not the TUI's (working green, your turn cyan): unchanged by
    this decision.
  - Tests: `themes::page_colours` (every theme: 12 tokens, text far from
    the page), `web_api.rs`, `look.test.ts`, and the e2e theme test now
    checks the list's background, text and `color-scheme` per theme.

- Round 4 built (the page calls you, the app window). `ui/src/desktop/`:
  `calls.ts` (pure, `test/calls.test.ts`: needs you, the title, the icon,
  `NotifyRule`, `keptKeys`), `alerts.ts` (the DOM side, owned by `Nav`),
  the empty screen's "This page" section, a line in `?`, switcher
  commands `notifications on/off` and `keys to the agent`. `public/`:
  `manifest.webmanifest`, `icon.svg`, `icon-alert.svg`, `icon-192.png`
  (the phone's robot), `icon-512.png` (it scaled up); copied into `dist/`
  only (`publicDir` off for the app builds). The plugin: content type
  `application/manifest+json`, CSP `manifest-src 'self'`, an asset test
  that the manifest's icons are embedded and it carries no token. e2e
  `notify.spec.ts` (named to run after keys and layout, whose panes it would hold for the 30 s grace): the title and icon (past the list's filter, with the
  open session's name), notifications (off by default; on by a click;
  none while the page is in front; one per change while away; none for
  the session on screen; a click opens it; off from the switcher), the
  manifest's headers and the CSP, the Host check on it, Chromium's
  `Page.getAppManifest` without errors and `getInstallabilityErrors`
  empty, keys to the agent (full screen, `keyboard.lock` called, the
  line, back from the switcher). `page-shots.spec.ts` shoots the whole
  page in four looks (rlord dark and light, catppuccin latte and mocha),
  before and after.
  - Screenshots: this session's scratchpad `shots-round4/before` (round
    3's code: a light theme draws a light terminal in a dark page; rlord
    dark and light only, since the spec's first run didn't reload the
    page for a painted theme) and `shots-round4/after` (rlord dark and
    light, catppuccin latte and mocha; not in git). `notify.spec.ts`
    adds the title, the empty screen's "This page" section.
  - Gates run: `web check` (257 unit tests), `web e2e` (33 browser
    tests), clippy `-D warnings`, `fmt --check`, `cargo test --workspace`
    with `RLORD_TMUX_TESTS=1` (1226), `check-deps`, `web build --app` and
    `check-app` (no icon, manifest or desktop string in `dist-app`),
    `app test-e2e`, `app test-ios`.
  - Installability and the plugin's rules: nothing weakened. The
    manifest is a static file (static files need no token); its
    `start_url` is `/`, so the installed window finds the token the page
    kept in `localStorage`; the Host check covers it like any file; the
    Origin check and first-frame auth are unchanged. The one CSP change
    is `manifest-src 'self'` (`default-src 'none'` blocked it). No
    service worker (Chromium no longer needs one to install, and
    `http://127.0.0.1` is a secure context); none is allowed either.
  - Deviations from the plan:
    - Keyboard Lock is Chromium's and works only in full screen the page
      asked for, not in an app window as such. So "keys to the agent" is
      a command (switcher, a button on the empty screen) that goes full
      screen and locks, in a tab or an app window alike; the installed
      window alone still loses Cmd-W/Ctrl-W to the browser. The line
      says so.
    - "Needs you" for the title and notifications is `waiting_input`
      only (and the overlord when it is): "your turn" isn't counted,
      since an agent that finished waits for the next prompt, not an
      answer. "Next that needs you" (round 2) still visits both.
    - Away means hidden or without the focus (`document.hasFocus`), so a
      browser window behind another app's counts; a visible page still
      skips what it shows.
    - No apple-touch icon: Safari's Add to Dock reads the manifest.
  - The phone's Take-over size (round 3's owed): the phone's take
    measures its box with the control dock in it, and its switch to
    holder refits, but round 3's "send the size again on becoming the
    holder" was behind `!phone`. Not reproduced (that needs a paired
    device through a relay, which this session must not touch); the
    guard is dropped, since sending the same size again changes nothing.

- Statuses in the TUI's colours (decision 2 above): `Palette::page`
  gains `st-working`, `st-waiting`, `st-idle`, `st-error`,
  `st-starting`, `st-stopped`, `st-limited`, `st-background` (the TUI's
  `status_parts` and `state_chip` colours); `look.ts` lets them through,
  `desktop.css` holds rlord's two variants as defaults and colours the
  desktop's `.st-*` marks with them. `themes::page_colours` checks 20
  tokens and the three main ones. Also fixed: the dark default
  `--shadow-c` pointed at itself.

- Round 5 built (details, editing, groups).
  - Rust: `rlord_core::statuswords` (the status, shells, Remote Control
    and "held elsewhere" sentences, moved from the TUI's `statustext`,
    which now adds only colours), op `session.details` (local, a
    look-up: the session, the card's rows, sub-agents and the event log
    latest first, every tag in use; `web.rs` `session_details`), ops
    `tag.order` and `tag.rename` (local, over the existing methods).
    `web_api.rs`: `session_details_has_the_card_and_the_log` (with the
    fixture `session_details.json`, typed in proto.ts and checked in
    `fixture.test.ts`), `group_ops_reach_the_group_methods`, both refused
    from a device.
  - Page: `desktop/Details.tsx` (the panel: Details and Events tabs; the
    name, description and notes edited in place; the tags editor),
    `desktop/edits.ts` (pure, `test/edits.test.ts`: the tags editor's
    rules from `tagsform.rs`, `changedMeanwhile`, the favourites' order,
    a group's name), `desktop/RenameGroup.tsx`; nav.ts gains `details`,
    `openDetails`/`toggleDetails`/`editDone`, `groupAction`,
    `renameGroup`, the dense list; keymap.ts gains `toggle_log` (`l`),
    and the page's own `i` (details) and the TUI's fixed `K`/`J` on the
    group column; the `⋯` menu gains Details and Event log, and a group's
    right-click menu (Favourite, Move up/down, Rename); the line gains a
    `details` button; `List` a `usageSwitch` (the Usage column's
    measure); `Side` a `dense` flag (`one line per session` in the
    switcher, kept with the sidebar).
  - e2e `details.spec.ts` (6 tests): the panel (the daemon's words, the
    event log, `i`/`l`/Escape/the line's button, the pane's box
    unchanged, the drawer and the panel taking turns); describe and
    notes in place, with a change made meanwhile (Keep that / Save mine)
    and Escape asking before dropping a draft; the tags editor
    (suggestions with the archived session's tag, a new tag asks and
    only `y` creates it, a tag added by the overlord meanwhile stays, ×);
    groups (`p`, `K`, `R` with a refused two-word name, the right-click
    menu, back again); the usage select and one line per session across
    a reload; screenshots dark and light. Each test puts the shared demo
    back. Round 1's and 2's describe steps now expect the panel.
  - Screenshots: this session's scratchpad `shots-round5/`
    (`round5-{dark,light}-{statuses,details,events,tags,groups-dense}`,
    `round5-conflict`, `round5-tags-*`, `round5-group-*`, plus every
    other spec's shots from the full run; not in git).
  - Found and fixed on the way: a pane that opened late (or reconnected)
    took the keyboard from wherever the user had moved it, a field
    included (term.ts's desktop "open" focus): now only when the user
    hasn't moved focus since the pane mounted, or it is free.
  - Design calls (plan-consistent, flagged to the user):
    - The panel lies over the session's right side under its line, like
      the drawer (one or the other), so the pane never resizes and the
      line's buttons stay usable. `i` is the page's own key (the TUI's
      card is always on screen); `l`, the TUI's log toggle, opens the
      Events tab (on the group column it still steps into the group).
    - The row keys `R`/`D`/`E`/`#` and the menu's Rename/Describe/Notes/
      Tags open the panel on that field; the old edit form under the
      line is no longer used on the desktop (`Session`'s `edit` prop is
      left in place, unused: see Owed).
    - Edits go straight to their ops, as the TUI's keys do (no
      describe-then-confirm: the plan's rule for metadata edits). Tags
      are changes (`add`/`remove`), never the whole list. Text edits
      check the stored text against the text the edit began from: if
      someone else changed it, the panel shows theirs and asks (Keep
      that / Save mine) rather than writing over it.
    - **`overlord.md` unchanged.** Nothing new the overlord can see or
      do: the ops are page-only, and it already has `update_session`,
      `rename_group` and `set_group_order` for the same edits. Its rule
      "don't overwrite the user's own notes, tags or names" covers what
      the user now edits from the page as it covers the TUI's. What it
      can't do is tell the user's edit from its own (see Owed).
    - The tags editor suggests from `tag.list {archived: true}` (in
      `session.details`), as the TUI's does, not from the snapshot's
      live groups.
    - Groups' favourites: `tag.order` takes the whole list, built from
      the snapshot's order, as the TUI's `p`/`J`/`K` do.
    - Denser rows hide the tags and description (the details panel has
      them); the Usage measure is a select beside live/archived (the
      TUI's `U` still steps it).
  - Gates run: `web check` (266 unit tests), `web e2e` (39 browser
    tests), clippy `-D warnings`, `fmt --check`, `cargo test --workspace`
    with `RLORD_TMUX_TESTS=1` (1231), `check-deps`, `web build --app` and
    `check-app` (none of round 5's ops or modules in `dist-app`),
    `app test-e2e`, `app test-ios`.

- The review page covers the desktop page (the user's ask: one claude.ai
  page republished to the same link each round, not a screenshot
  folder). `cargo xtask ui-shots --web` runs `review.spec.ts` (every key
  screen dark and light, two clips of keyboard flows; asserts nothing,
  so it also shoots an older page) and `--base REF` shoots REF from a
  worktree in `target/ui-shots-base` and pairs each screen before/after;
  `target/ui-shots/notes.toml` carries the round's summary and per-screen
  notes. CLAUDE.md's "Show visible changes" rule and CONTRIBUTING.md
  cover it. The demo's code folder is now its scratch `src/` (demo.sh,
  and `xtask/src/demo.rs` for an older checkout's demo), so the forms no
  longer show a real folder of this machine (round 0's note).
  - First page: `--web --base origin/feature/web`, rounds 0 to 5 against
    the pre-rounds page, captions from this doc.

- 2026-12-09: the overlord's drawer became a modal (decision 1 of
  2026-12-09). `desktop/OverlordModal.tsx` (was `Drawer.tsx`); nav.ts's
  `under`/`place` (the main area shows the last place that wasn't
  `#/overlord`, so the session under the modal stays mounted), slot
  `overlord` (was `drawer`), `openOverlord`/`closeOverlord`, focus kept
  in `overlordFrom` and handed back when the route returns to that
  place, the list's keys off while it is open, the back key closes it.
  Removed: the drawer, the desktop's own overlord view and its "full
  view" link, menu item and switcher command, `Overlord`'s `line` prop
  and its non-compact layout, `OverlordActions` (all desktop-only, now
  dead). e2e: the modal from a session, the list and nothing open
  (`keys.spec.ts`), Option-D, the close button, the backdrop, focus back
  each time; typing reaches the overlord only, the session's pane and
  tmux window unchanged, 90%×85% centred (`layout.spec.ts`); a narrow
  window filled; the ⋯ and Take over in the modal; the details panel
  stays under it. The review page: the `drawer` screen is now
  `overlord` (over a session) and `overlord-row` (from its row); the
  details/events/tags screens no longer depend on Option-D (an older
  page gets the row focused directly), so a missing one names its own
  key.

## Owed

Everything still owed by this effort, in one place (earlier rounds'
items kept below by round for their detail).

**The user's calls**
- ~~The describe-then-confirm redesign (decision 7)~~ and ~~keep or
  drop `propose_session`~~: settled and built 2026-12-09
  (`docs/working/overlord-forms.md`, which carries what is still owed:
  real runs on each agent's overlord).
- Look at the review page (`cargo xtask ui-shots --web --base
  origin/feature/web`: rounds 0 to 5 before and after, dark and light,
  with clips), to confirm or correct the gap
  ranking and the look (round 5: the details panel, the tags editor,
  the status colours, which may be iterated).
- Should the overlord be able to tell the user's edits from its own?
  Today nothing records who wrote a description, notes or tags
  (`name_locked` is set by any rename, the overlord's included), so
  `tidy.md`'s "never overwrite the user's own notes, tags or names" is
  judgment. A cheap plain-code fix: `by: overlord` on the `described`,
  `notes_edited`, `renamed` and tag events from `update_session` and
  `organize`, and `triage` listing the fields the user last set
  (`user_edited`), with one line in `tidy.md`. Not built: it changes
  the overlord's tools, beyond this plan.
- The panel's "changed meanwhile" check is the page's (against what its
  snapshot shows). A server-side check (an `expect` argument on
  `session.describe`/`session.notes`, refused when the stored text
  differs) would also catch a change the page hasn't seen yet. Not built
  for the same reason.
- When to open the PR into `feature/web` (no PR yet, the user's call of
  2026-12-04). The branch has no version bump yet (`1.16.0-dev.3`); the
  PR needs one for `check-version-bump`.

**Not verified here**
- `app test-ios` not run after the manual form's screenshots were
  dropped from `PairAndAskUITests.swift` (2026-12-09).
- One full `web e2e` run failed once on `keys.spec.ts` "the overlord key
  from the list and with nothing open" (a timeout, 11.9 s); it passed
  alone, with its file's earlier tests, and in the next full run.
  Watch for it.
- CI hasn't run `web e2e` (nothing pushed): the Linux runner's
  `playwright install --with-deps chromium`, the cache path, and
  Ctrl-Shift-C on Linux Chromium.
- `app test-term` (real Claude Code on the fake model) not run locally;
  term.ts changed only behind `!phone` (round 1's `pageKey`, round 3's
  `extend`/`history`, round 5's open-focus rule).
- By hand (a headless browser can't show these): install the page as an
  app in Chrome or Edge (opens `/` connected, title, icon, badge); "keys
  to the agent" there (the keyboard-lock prompt, Ctrl-W / Cmd-W reaching
  the agent, Escape held to leave); a real notification while in another
  app and its click; Safari's Add to Dock (likely starts without the
  token); a tab hidden a long time (throttled timers); the phone's Take
  over filling the pane on a real device.

**Small follow-ups**
- Drop `Session`'s and `SessionActions`' `edit` path (the edit form
  under the line), unused on the desktop since round 5; the phone never
  used it.
- The event log shows each payload as `key: value` pairs (`launched`
  shows its argv): words per event kind, as `rlord log` might want too.
- Paths in the panel are absolute (the page doesn't know `$HOME`); the
  TUI writes `~`. The daemon could send them shortened.
- The phone page has no details panel (`session.details` is local);
  a remote op within the `api` level if the phone wants one.
- The panel at a narrow window (under 900 px) is untested.
- e2e gaps: the Groups tab keys `H`/`L`/`h`, `o`/`O`/`a`/`U`,
  `r`/`S`/`u`/`f`, `R` into the name field, the tags editor's Tab and
  arrows over the chips, the overlord's "Switch to …" and its line's
  agent chips (the demo has one overlord running).
- The 512 px icon is the 192 px robot scaled up.
- The review page has no phone section: the iOS UI tests write
  screenshots (`TEST_RUNNER_RLORD_SHOTS=DIR cargo xtask app test-ios`),
  and `app dev` serves the phone page to a desktop browser, which the
  review spec could shoot at a phone's size. Neither feeds `ui-shots` yet.
- The review page's clips are recorded dark only; `ui-shots` on Linux is
  untested (vhs, fonts, cwebp/ffmpeg optional).
- Known edges kept: after a resize tmux reflows and the page's earlier
  lines don't, until the pane is reopened; a `/clear` clears tmux's
  history, not the page's; OSC 8 links don't reach the page (no
  `hyperlinks` feature on the view clients); with the page owning the
  mouse, copy mode can't be entered from the page.

## Promoting into the official docs (at the end, not yet)

What of this doc should outlast it, once the effort is done (the dark
branch's merge), and where:

- Already in `docs/architecture.md` "Web UI" and `docs/guide.md` "The
  web UI", kept current each round: page keys and where they come from,
  the layout, the switcher, the overlord's modal, the terminal (history, clipboard,
  links, find, look), the page calls you, the app window, the details
  panel and the group ops. At the end, check them against the code and
  trim what reads as round history.
- To promote, as still-valid reasons for non-obvious designs (into
  "Web UI"): page keys mirror rlord's tmux keys and come from the config
  (one habit for both, and Option-D never reaches an agent from the
  page); the page owns the wheel and history (`tmux-question.md`
  decision 5, with its known edges); the server-wide clipboard
  passthrough (`set-clipboard on`, `get-clipboard off`) and why; the
  whole page follows the theme, its statuses in the TUI's colours, the
  phone keeping its own; Keyboard Lock works only in full screen the
  page asked for; no splits (two windows do it); edits from the page are
  changes, and text edits ask before writing over someone else's.
- To `docs/dev/` (a procedure, if it doesn't fit CONTRIBUTING.md): the
  by-hand checks a headless browser can't do (installed window,
  keyboard lock, real notifications, Safari).
- Not promoted: the gap list, the rounds, the measurements, the
  deviations, the open questions as asked, per-round test counts.
- Then `git rm` this doc, with a residue in `docs/working-archive/`
  only for what is still owed then.

### Owed, by round (detail)

- The user's look at round 0's screenshots to confirm or correct the gap
  ranking (4, 5 and 13 in particular). Seen so far: gap 4 confirmed (the
  pane is about two thirds of a 1440 px window, under three header rows;
  a viewer's pane is drawn scaled down and small); the cards list (13)
  shows nine sessions at 900 px high.

- CI hasn't run `web e2e` (nothing pushed): the Linux runner's
  `playwright install --with-deps chromium` and the cache path are
  unverified.
- `app test-term` not run locally (it runs the real Claude Code on the
  fake model; this session ran no real agent): `term.ts` changed only on
  the desktop branch (`!phone && opts.pageKey`), CI runs it.
- No e2e for the Groups tab keys (Tab, `H`/`L`, `h`/`l` between the group
  column and its sessions), `o`/`O`/`a`/`U`, `r`/`S`/`u`/`f`/`R`/`E`/`#`:
  wired, exercised by hand only through the shared paths the tested keys
  use.
- Toggle keys act on the snapshot as drawn: two quick `p` presses pin
  twice (the second before the snapshot shows the first). The e2e waits
  for the mark; a pending-state guard would fix it for fast typists.
- The user's look at round 2's screenshots (`shots-round2/before` and
  `after` in this session's scratchpad).
- Not covered by e2e: the overlord's `⋯` "Switch to …" (the demo has
  one overlord), a narrow window's fallback for the overlord key.
- Round 3:
  - The user's look at `shots-round3/before` and `after`. (The call on
    the page around a light terminal is made: decision 4 of 2026-12-04.)
  - The phone's Take-over size gap: the resend now runs on the phone too
    (round 4); confirm on a device that a take fills the pane.
  - After a resize tmux reflows and the page's earlier lines don't,
    until the pane is reopened (the plan's known edge). A `/clear` in
    the agent clears tmux's history, not the page's.
  - OSC 8 links from an agent don't reach the page: tmux passes them on
    only with the `hyperlinks` terminal feature, which rlord's server
    doesn't set for the view clients. Plain URLs are linked.
  - With the page owning the mouse, a page can't enter tmux's copy mode
    any more (a copy-mode yank reaches it only when copy mode was
    entered elsewhere while the page holds the pane). Selection and the
    agent's own copy cover the page.
  - Ctrl-Shift-C on Linux Chromium: the page prevents it; whether the
    browser's inspector still takes it first is for CI's Linux run.
  - `app test-term` (real Claude Code) not run here; term.ts changed only
    behind `!phone` and the optional `history` hook.
- Round 4:
  - The user's look at `shots-round4/before` and `after`.
  - By hand (a headless browser can't show these): install the page in
    Chrome or Edge (the address bar's install button), check the app
    window opens `/` already connected (the token found), its title and
    Dock/taskbar icon, and that the icon's badge follows "needs you";
    "keys to the agent" there: Chrome's keyboard-lock prompt (Chrome 130
    and later ask), then Ctrl-W (Linux, Windows) or Cmd-W reaching the
    agent, and Escape held leaving; a real notification while in another
    app, and its click bringing the page forward on the session.
  - Safari's Add to Dock: its web app keeps storage apart from Safari's,
    so it likely starts without the token ("no token"); whether opening
    the `rlord web` link then lands in the app is unverified. Not in the
    guide until checked.
  - A hidden tab's timers are throttled by the browser; the page's
    snapshot asks run from websocket events, so a notification should
    come within a second or so, but a tab hidden a long time is untested.
  - The 512 px icon is the 192 px robot scaled up (soft at that size);
    a proper large icon would be the user's call.

