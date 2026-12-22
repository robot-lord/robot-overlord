# The Mac app

**Status:** in progress

A macOS app around the desktop web page. Rounds A (local mode), B
(native integration, trimmed to the user's calls), C (the desktop page
over the relay), D (remote mode in the app) and E (distribution) are
built; E's notarization upload waits on the user (a Developer ID
profile, then call 9's heads-up); see
"Progress" at the end, which also records where the build departs
from the plan. Read with `docs/working/web-desktop.md` (the desktop page, rounds
0 to 5), `docs/working/web-ui-remote.md` (the plugin, the relay, the
phone app) and "Web UI", "Remote access" and "The phone app" in
`docs/architecture.md`.

## The user's decision (2026-12-09)

Build a macOS app that wraps the desktop web experience.

- Distributed outside the App Store: signed with the Developer ID,
  notarized, a `.dmg` on the GitHub release and a Homebrew cask.
- Two modes, the same desktop page in both:
  - **Local** (this Mac): the web view loads the plugin's page at
    `http://127.0.0.1:<port>` with the URL token. The relay isn't
    involved.
  - **Remote** (another computer): a paired device through the relay,
    using the device engine, as the phone app does.
- What the app is for: every key reaches the terminal (Cmd-W and the
  rest), a dock badge for "needs you", native notifications, a menu bar,
  a global hotkey, window restore.

## What exists that this builds on

- **The desktop page** (`crates/web/ui/src/main.tsx`, `desktop/`): the
  list as a sidebar, the pane, the overlord's modal, the switcher,
  details, find. It runs on `LocalTransport` (the control websocket,
  `api.ts`) and `PaneSocket` (the pane websocket, `pane.ts`) and has no
  remote build today.
- **Round 4** (`desktop/calls.ts`, `desktop/alerts.ts`): the count of
  sessions that need you (`needsYou`, `Alerts.waiting`), the notify rule
  (`NotifyRule`: one per change of state, none for the session on
  screen), the title and icon. Also the installed browser window and
  its limit: Keyboard Lock is Chromium only and only in full screen, and
  Safari's Add to Dock likely starts without the token. The Mac app
  replaces that path on macOS.
- **The phone page** (`app.tsx`, `remote.ts`, `remotePane.ts`): the same
  store and views behind `RemoteTransport`, which posts to
  `webkit.messageHandlers.rlord` and is answered through
  `window.__rlord_recv`. Views ask `caps` (`transport.ts`), never the
  user agent.
- **The iOS shell** (`apps/ios/rlord/`, about 1,900 lines of Swift):
  `WebView.swift` (the scheme handler for `rlord-app://page/`, the CSP,
  the content rule list, the navigation policy), `Shell.swift` (starts
  the engine, passes JSON, serves `scan`, `settings`, `copy`, `paste`,
  dictation, `haptic`), `Keys.swift` (Secure Enclave `Signers` and
  `Vault`), `Scanner.swift`, `Dictation.swift`.
- **The engine** (`crates/e2e-client`) behind UniFFI (`crates/e2e-ffi`),
  built by `cargo xtask app core-ios` into `RlordCore.xcframework` (iOS
  device and simulator slices only).
- **The plugin** (`crates/web`): listens on `127.0.0.1:<[web] port>`
  only, checks `Host` and `Origin` exactly, the token in the URL
  fragment (`<data dir>/web.token`). `rlord web url` starts it if needed
  and prints the URL; `rlord web new-token` rotates the token and drops
  every page.
- **The test stack**: `crates/web/examples/remote_stack.rs` (a loopback
  host: fixture sessions, the real plugin and relay, a fake overlord),
  `cargo xtask app dev|test-e2e|test-ios|test-term`, `cargo xtask web
  e2e` (Playwright on a demo rlord).

## 1. Architecture

### A native macOS target, not Catalyst

Recommended: a native macOS app (SwiftUI's `App` with AppKit where
needed) in `apps/macos`, sharing source files with the iOS shell.

Why not Mac Catalyst:

- The wanted gains are AppKit's. Deciding which key equivalents the app
  keeps and which go to the web view means owning the main menu and
  `performKeyEquivalent` on the window. A menu bar item is
  `NSStatusItem`. A global hotkey is a Carbon hot key or an
  `NSEvent` global monitor. Catalyst reaches none of them without an
  AppKit bundle loaded at run time, which is more code and more risk
  than a native target.
- Most of what the iOS shell does beyond the bridge is not wanted on a
  Mac: the camera scanner, haptics, dictation and its 483 MB model, the
  background refresh task, the app lock. Catalyst would carry them or
  need them compiled out.
- The shared part is small and already platform-neutral: the bundled
  page's scheme handler and manifest, the CSP, the content rules, the
  bridge's message parsing, starting the engine, the keys
  (`Security.framework` and CryptoKit are the same on macOS).

Layout:

- `apps/shared/` holds what both shells compile: `PageAssets`,
  `PageSchemeHandler`, the remote page's policy and rules, the bridge's
  message types, the engine start, `Keys.swift`. Files move here from
  `apps/ios/rlord/` with the smallest split that works (`WebView.swift`
  splits into the shared serving part and the UIKit view; `Shell.swift`
  into the shared message table and the iOS shell).
- `apps/macos/` is its own Xcode project: the app, the window, the
  menus, the two modes, the native integration, its tests. Bundle id
  `com.robot-lord.rlord.mac` (the iOS app is `com.robot-lord.rlord`,
  which is also the `rlord` binary's signing identifier).
- `apps/ios/` keeps its project and adds the shared files by reference.
- `RlordCore.xcframework` gains a macOS slice (`aarch64-apple-darwin`,
  the only Mac target rlord ships). `cargo xtask app core-ios` becomes
  one task that builds whichever slices are asked for.
- Minimum macOS: an open question (below); the code needs macOS 14
  (`WKWebsiteDataStore(forIdentifier:)`,
  `WKPreferences.inactiveSchedulingPolicy`).

### One page, two builds

- **Local mode** shows the plugin's own page, unchanged: whatever
  version of `rlord-web` is installed serves it. The app adds only a
  shell bridge (below).
- **Remote mode** needs a new build of the desktop page behind
  `RemoteTransport`: a third entry beside `index.html` (local desktop)
  and `app.html` (phone), bundled in the app and served from
  `rlord-app://page/` under the phone page's policy (`connect-src
  'none'`, `style-src 'self'`, Trusted Types). `cargo xtask web build
  --mac` writes `dist-mac/` with its manifest; `cargo xtask web
  check-app` gains the same checks for it (no `WebSocket`, no `ws://`,
  no dev shim).
  - `main.tsx` splits into a shared `desktop/App.tsx` (the tree, taking
    a `Transport`, a pane-link maker and `caps`) and two thin entries:
    `main.tsx` (token, `LocalTransport`, `PaneSocket`) and
    `macApp.tsx` (`findBridge`, `RemoteTransport`, `RemotePaneLink`,
    the pairing and connection screens from `views/Phone.tsx`).
  - `views/panes.tsx` takes the link maker as a prop instead of naming
    `PaneSocket`, so the remote entry's bundle has no websocket.
  - The remote desktop page must run xterm.js on the WebGL renderer
    only, as the phone does (`style-src 'self'` refuses xterm.js's
    `<style>` elements). `desktop/termx.ts` (history, OSC 52, find,
    links) has only ever run under the plugin's `'unsafe-inline'`; this
    is the largest unknown in the page work.

### How the shell picks a mode

- The app keeps a mode in `UserDefaults`: `local`, `remote`, or unset.
- Unset (first launch): if an `rlord` binary is found, start in local
  mode; otherwise show a chooser with two buttons, "This Mac" and
  "Another computer".
- The app's menu has "Connect to" with "This Mac" and the paired host's
  name (or "Pair with another computer…"). Choosing one switches the
  window. One window, one mode at a time: a laptop can be set up for
  both and switch.
- Each mode has its own web view configuration and its own website data
  store, so nothing of one origin is visible to the other. The engine
  runs only while remote mode is the chosen one or a host is paired and
  notifications are on (open question 6).

### Local mode: finding the plugin and the token

Recommended: the shell asks the `rlord` CLI, it does not read rlord's
files.

- `rlord web url` already does the whole job: it starts the daemon's
  plugin if it isn't running, knows the data dir and the port, and
  prints `http://127.0.0.1:<port>/#t=<token>`. Reading `web.token` and
  the config from Swift would repeat the data-dir rules, the port
  lookup and the token's format in a second language, and couldn't
  start the plugin.
- Add `rlord web url --json` (`{url, port, version}`) so the shell
  parses a shape, not a line. The shell accepts the URL only if it is
  exactly `http://127.0.0.1:<port>/#t=<64 hex>`; anything else is an
  error screen.
- Finding `rlord`: a path the user set in the app's settings, else the
  usual places in order (`/opt/homebrew/bin`, `/usr/local/bin`,
  `~/.local/bin`, `~/.cargo/bin`), else what a login shell's `command
  -v rlord` says. Running a subprocess is not network code; the app is
  not sandboxed (it couldn't run `rlord` if it were).
- States the shell draws itself, each with the one command or button
  that fixes it:
  - no `rlord` found: "Install rlord" with the install line, and a
    "Choose…" button for the path;
  - the plugin isn't installed (`rlord web url` says so): "Install the
    web plugin" runs `rlord web install --yes` on the user's click (the
    CLI downloads and verifies; the app does not) and shows its output;
  - the plugin won't start (hash mismatch after an update, a taken
    port): the CLI's own message and `rlord web status`.
- **Token rotation and refresh.** The page already tells the cases
  apart: `unauthorized` (4401: the token was rotated) and `closed`
  (retrying). With a shell present, on `unauthorized` the page sends the
  shell `reauth`; the shell runs `rlord web url` again and loads the new
  URL. A load that fails outright (the port changed, the plugin was
  removed) sends the shell back to the same look-up. A plugin or daemon
  restart needs nothing: the page reconnects with the same token, and
  reloads itself when the plugin's build changed (existing behaviour).
- The token stays where a browser keeps it: the page's `localStorage`
  in the local mode's own data store on this Mac. The shell never logs
  the URL.
- The plugin doesn't change: a `WKWebView` loading the page sends the
  same `Host` and `Origin` as a browser.

### Remote mode: the engine and pairing

- The shell starts the engine exactly as the iOS shell does (`Engine`
  with `Signers`, `Vault`, `Listener`), from the shared files, and
  passes JSON between it and the bundled page. The bridge contract is
  the phone's.
- Keys: Secure Enclave P-256 keys on Apple Silicon, as on the phone. A
  release build refuses to run remote mode without an enclave. (See
  risk 2: enclave keys in a Developer ID app need the data protection
  keychain, which needs a provisioning profile.)
- **Pairing starts on the host, by the user, as for the phone.** The
  user runs `rlord relay pair` on the host (or opens Devices in the
  host's TUI or local page). The Mac app's side:
  - "Paste pairing code": the host's `rlord relay pair --text` prints
    the `RLORD1:…` string; the app's pairing screen takes it from a
    text field or the pasteboard and calls the engine's `scanned`, the
    same entry the phone's camera uses.
  - Both sides show the six-digit code; the user confirms on the host.
    Nothing about confirmation changes.
  - No camera in the first version (open question 5).
- One paired host, as the engine has today.
- The Mac stays connected while the app runs (`lifecycle(true)` from
  launch to quit, whether or not a window is open), so the badge and
  notifications work. There is no background refresh on macOS: a quit
  app says nothing.
- A Mac device is a device to the host in every way: `rlord relay
  input <device> off` makes it view-only, `rlord relay revoke` removes
  it, `device.leave` is its own unpair.

## 2. Rules to change

Today: "The phone app has one network path: the device engine's relay
link. Its page has `connect-src 'none'`, and `cargo xtask check-deps`
fails if `apps/` names a network API." Local mode is a second path, so
the rule needs a carve-out narrow enough that the phone's rule reads the
same afterwards.

What makes the carve-out safe:

- The shell itself still opens no connection. Only the local mode's web
  view does, and only to the loopback address.
- The engine is not started in local mode, so the relay host is never
  reachable from a local-mode page, and the local page can't send the
  engine a message (the engine's message handler isn't registered on
  the local mode's web view).
- The plugin listens on `127.0.0.1` only and refuses `localhost`. The
  rule names `[::1]` too so it doesn't need rewriting if the plugin ever
  listens there; nothing uses it now.

### Proposed CLAUDE.md wording

Replace the phone app bullet's first two sentences and add one bullet
(under "Other rules"):

> - The phone app (`apps/ios`, on the dark feature branch) has one
>   network path: the device engine's relay link (`crates/e2e-client`).
>   Its page has `connect-src 'none'`, and `cargo xtask check-deps` fails
>   if `apps/` names a network API, or if `apps/ios` or `apps/shared`
>   names a URL to load. *(the rest of the bullet unchanged)*
> - The Mac app (`apps/macos`, dark like the phone app) shows the
>   desktop page in one of two modes, each with one network path.
>   **Remote** is the phone app's rule unchanged: the engine's relay
>   link, and a bundled page under `connect-src 'none'`. **Local** loads
>   the plugin's page from `http://127.0.0.1:<port>` in its web view and
>   opens nothing else: only loopback (`127.0.0.1`, `[::1]`), never the
>   relay host, never a name. The engine isn't started in local mode,
>   and the local page gets the shell's bridge only (badge,
>   notifications, clipboard, keys), never the engine's. The shell
>   builds that URL in one file (`apps/macos/rlord/LocalPage.swift`),
>   takes it from `rlord web url`, and its navigation policy and content
>   rules refuse every other origin. Its Info.plist's only App Transport
>   Security key is `NSAllowsLocalNetworking`. `cargo xtask check-deps`
>   checks each of these. The app has no updater and no other network
>   code: an update comes through Homebrew or `rlord`. Read "The Mac
>   app" in docs/architecture.md first.

### Proposed check-deps changes (`xtask/src/check_deps.rs`)

Check 8 stays word for word for every file under `apps/` (the Mac
app's included): no `URLSession`, `NWConnection`, `CFNetwork`,
`socket(` and the rest of `APP_DENIED`. `WKWebView.load` names none of
them, so the existing check would not notice local mode at all; these
are added:

> 10. A URL to load is named in one place. No source under `apps/`
>     (test targets aside: folders named `*Tests`) contains `http://`,
>     `https://`, `ws://`, `wss://`, `127.0.0.1`, `localhost` or `::1`,
>     except `apps/macos/rlord/LocalPage.swift`. In that file every
>     `http://` and `ws://` is followed by `127.0.0.1` or `[::1]`, and
>     `https://` and `wss://` don't appear.
> 11. App Transport Security. `apps/ios/Config/Info.plist` has no
>     `NSAppTransportSecurity`. `apps/macos/Config/Info.plist` has
>     exactly one key under it, `NSAllowsLocalNetworking` (true): no
>     `NSAllowsArbitraryLoads`, `NSAllowsArbitraryLoadsInWebContent` or
>     `NSExceptionDomains`.
> 12. The local page stays out of the phone app: `apps/ios`'s project
>     file doesn't list `LocalPage.swift`, and the Mac app's
>     entitlements file names no `com.apple.security.network.server`.

Error text for 10: "a URL in the app's sources (the phone app loads
none; the Mac app's local mode names loopback in LocalPage.swift
only)". The summary line gains "the Mac app loopback only". Each check
gets unit tests on its pure part (the scan of a source string, the
plist's keys), as the others have.

What check-deps can't see is held by Swift unit tests in the Mac app's
test target (`cargo xtask app test-mac --unit`, CI): the local mode's
navigation policy allows exactly `http://127.0.0.1:<port>/` for the
port it was given and refuses `localhost`, another port, `https`, the
relay's host and `rlord-app://`; the local mode's content rule list
blocks every URL but that origin's `http` and `ws`; a message from any
other origin or from a subframe is dropped; the local mode's message
handler rejects every engine message. A live test like
`LivePageTests.swift` loads a page in each mode and tries a fetch and a
websocket to another address.

Rules that don't change:

- The `rlord` binary still has no network code. `rlord web url --json`
  prints a string; an `rlord app install` (section 5) would download
  with the compiled-in script as `rlord web install` does.
- The plugin's only listener is still the loopback one in
  `crates/web/src/main.rs`. Nothing in it changes for the app.
- Pairing, confirming and revoking stay user-only: never an MCP tool,
  never a remote op, `device.leave` the one exception. A Mac in remote
  mode can't pair, confirm, revoke or change another device.
- `rlord_e2e` sans-IO, the relay without content crypto, TLS 1.3 only.
  The macOS slice of the FFI library is the same package, already in
  `TLS_PACKAGES`.

## 3. The desktop page over remote ops

### Ops the desktop page uses that are local-only today

From `web::OPS` (`crates/daemon/src/web.rs`) and the desktop page's
requests.

| Op | Used for | Remote? | Why |
| --- | --- | --- | --- |
| `keys.list` | the page's keys (read from the host's config), the help, the key screen | **Yes**, idempotent | Read-only. Without it the remote desktop has no keymap. |
| `term.theme` | the terminal's and the page's colours | **Yes**, idempotent | Read-only; without it the page falls back to its default look. |
| `session.details` | the details panel | **Yes**, idempotent | A look-up, already clipped. A device already reads the session's transcript and pane. Also gives the phone its owed details panel. |
| `tag.order` | the Groups tab's favourites | **Yes** | The same kind of metadata edit as `session.tag`, which is remote. |
| `tag.rename` | renaming a group on every session | **Yes** | As above; not idempotent, so deduplicated by request id like every other edit. |
| `overlord.ask` | the "tell the overlord" box | **No** | A device types into the overlord's pane; the modal is that pane. `caps.tell` stays false. |
| `form.setup`, `overlord.setup_request` | the code-folder form | **No** for now | It is about the host's folders and ends in a config write. In remote mode the user asks the overlord in its pane. Open question 3. |
| `device.list`, `device.pair`, `device.pair_cancel`, `device.confirm`, `device.reject`, `device.revoke`, `device.input` | the Devices view | **No, never** | The user-only rule. The remote snapshot has no `relay` key, so the Devices button has nothing to show either. |

Already remote and used as they are: `snapshot`, `session.*` (get,
resume, restart, stop, archive, unarchive, rename, describe, notes, tag,
pin, fork, messages), `overlord.ensure`, `overlord.switch`,
`overlord.new_session`, `form.defaults`, `form.repos`, `page.report`,
`page.pending`, `view.default`, `pane.open`, `pane.take`,
`device.leave`.

### What isn't an op but differs

- **Pane history.** The local pane socket's open takes `history` (lines)
  and the plugin sends the pane's inline history first
  (`web.pane_history`); the desktop page keeps the scrollback
  (`termx.ts`, 3,000 lines asked). A device's `pane.open` has no such
  argument. Recommended: add an optional `history` argument to
  `pane.open` (additive), answered on the stream ahead of the live
  screen, under the stream's credit and the 64 KiB/s pace, and capped
  in bytes on the host (a number to settle when built; a few hundred
  KiB at that pace is several seconds, so the live screen should come
  first and the history after it, or the cap stays small). Until then
  remote mode has scrollback only from when the pane opened.
- **Pane limits.** Two panes per device. The desktop page shows at most
  two at once (the session and the overlord's modal), which fits
  exactly; switching session must close the old stream before opening
  the next. Raising the limit to three for slack is cheap and worth
  doing with the history change.
- **Pane pace.** 64 KiB/s per pane and 15 ms gathering are tuned for a
  phone. A large desktop pane redraws more bytes. Measure before
  changing anything.
- **The snapshot.** The remote snapshot's keys are pinned
  (`remote_api.json`). The desktop page reads the same `Snapshot` type,
  so the work is a check, key by key, that nothing the desktop views
  read is missing from the remote one (`relay` is, on purpose).
- **Clipboard.** `navigator.clipboard` needs a secure context, which
  `rlord-app://` is not; the phone page already uses the shell's `copy`
  and `paste`. The desktop page uses them whenever a shell is present,
  in both modes, so OSC 52 and paste behave the same.
- **Surface naming.** The daemon calls any device surface `phone`
  (`ui.state.phone`, `"on": "phone"`, `overlord.md`'s "on your phone").
  A paired Mac would be called a phone. Recommended: the device says
  its kind at pairing (`settings.platform`), the daemon answers `"on":
  "device"` with the device's name, and `overlord.md` changes in the
  same change (it is one sentence there). This changes a remote shape,
  so it belongs with the API bump below.

### The API level

- Making an op remote is additive, so it stays within the level by the
  rule ("the remote API only grows within its `api` level"), and
  `remote_api.json` gains the ops.
- But the remote desktop page can't work against a host without
  `keys.list` and `term.theme`, and `api` is the only thing a device's
  `hello` says about the host. Recommended: bump `web::API` to 4 in the
  change that makes these ops remote, with the surface naming change
  riding along. The Mac app supports 4 and up and says "update rlord on
  the host" below it. The phone page supports 3 and 4 (nothing it uses
  changes shape unless the `on` answer does, which it doesn't read).
- An alternative that avoids the bump (the device's `hello` lists the
  remote ops, and the page turns each into a `caps` bit) is more
  machinery for one moment in time. Not recommended.

### `caps` (`transport.ts`)

- `REMOTE_CAPS` stays the phone's. A new `MAC_REMOTE_CAPS`: `panes:
  true, tell: false, setup: false, keys: true, devices: false, pending:
  true`, plus new bits the desktop views ask instead of assuming local:
  - `details` (the panel: `session.details`),
  - `groups` (`tag.order`, `tag.rename`),
  - `history` (scrollback prefill),
  - `theme` (`term.theme`).
  `LOCAL_CAPS` has all four true; `REMOTE_CAPS` all false.
- A separate, optional `shell` object on the page (not on `Transport`:
  local mode has a shell and a local transport): `badge`, `notify`,
  `clipboard`, `keys: "all"`. `desktop/shell.ts`, imported only by the
  desktop entries, finds it at `webkit.messageHandlers.rlordShell` (a
  different name from the engine bridge's `rlord`, so the phone page's
  `findBridge` never sees it and the local mode's web view never has
  the engine's).

### What degrades in remote mode

- No Devices view, no code-folder form, no "tell the overlord" box
  (hidden by `caps`, as on the phone).
- No scrollback from before the pane opened, until `pane.open` takes
  `history`.
- Slower redraws on a busy pane (the pace above), and everything the
  phone has when the link drops: the connection strip, requests waiting
  in the outbox (`pending`), panes reopened on reconnect.
- A view-only device watches and can't type or take over; the page
  already draws that.
- An older host: "update rlord on the host", nothing else.

## 4. Native integration

All of it goes through the shell bridge, with the page deciding and the
shell doing. The page already knows what needs you and when to say so;
the shell only has what the OS gives no web page.

### Keys

In AppKit the main menu sees a key equivalent before the web view does.
So the rule is set by what the menu binds: the app binds only the keys
it keeps, and everything else falls through to the page, which gives it
to the terminal or to its own keymap (`desktop/keymap.ts`, `nav.ts`).

Kept by the app (or by macOS, which never offers them):

- Cmd-Q (quit), Cmd-, (the app's settings), Cmd-H and Option-Cmd-H
  (hide), Cmd-M (minimise), Ctrl-Cmd-F (full screen);
- Cmd-Tab, Cmd-Space, Cmd-\`, Mission Control and the other system
  keys (the system's, not the app's to give);
- the global hotkey, whatever the user set;
- Cmd-C, Cmd-V, Cmd-X, Cmd-A, Cmd-Z as Edit menu items whose actions go
  to the web view, so the page gets its usual `copy` and `paste` events
  and text fields behave. The page's terminal already treats them as a
  terminal app does (round 3).

Given to the page: everything else, including Cmd-W, Cmd-T, Cmd-N,
Cmd-R, Cmd-L, Cmd-F, Cmd-K, Cmd-P, Cmd-1 to 9, Cmd-[ and ], Cmd-+ and
-, Ctrl-Tab, and every Ctrl and Option chord. Reload and back/forward
have no key: the web view has no navigation to do. "Reload page" is a
menu item without one, for when something is stuck.

- Closing the window is the red button or the Window menu's item with
  no key. Whether Cmd-W should do something in the page (open question
  4) is the page's keymap, not the shell's.
- With a shell that says `keys: "all"`, the page hides "keys to the
  agent" (the Keyboard Lock command) and its help says which keys the
  app keeps, in place of `keptKeys`' browser list.
- Option on a Mac composes characters (Option-D is `∂`). The page's
  keys already work in a browser by physical key; the by-hand list
  checks the same in the web view.
- The same in both modes: this is the window and the menu, not the
  page's transport.

### Dock badge and notifications

- `Alerts.waiting` (round 4) is the source in both modes. An effect in
  the desktop entry sends the shell `badge {count}` when it changes;
  the shell sets `NSApp.dockTile.badgeLabel` (empty at zero).
- `NotifyRule` decides when; with a shell the page sends `notify
  {title, body, route}` instead of calling `Notification`
  (`WKWebView` has no web Notification API). The shell posts it with
  `UNUserNotificationCenter` and, on a click, brings the window forward
  and sends the page `open {route}`.
- Permission is asked on the user's click on the page's existing
  notifications setting (opt-in, off by default, as round 4 decided);
  the shell answers `settings` with the OS's state so the page shows
  "allowed", "denied in System Settings" as it does for a browser.
- The page must keep running while the window is hidden or the app is
  behind: `inactiveSchedulingPolicy = .none` on the web view, and the
  window's web view is kept when the window closes (closing hides; the
  app quits on Cmd-Q). In remote mode the engine also calls `notify`
  with a count on its own; on the Mac the page's notifications replace
  it while the page runs, so the shell drops the engine's to avoid two.
- The badge is cleared on quit and when the connection is lost long
  enough that the count is stale (the page sends zero with a `stale`
  flag; the shell shows nothing, not a wrong number).

### Menu bar

- The main menu: the app menu (About, Settings, Connect to, Quit),
  Edit (the five above), View (Reload page, full screen, Show list),
  Session (the page's own commands that have no key conflicts: New
  session, Overlord, Switcher, Next waiting; each sends the page a
  `command {id}` it already has in the switcher), Window, Help (opens
  the page's help).
- A menu bar item (`NSStatusItem`), optional and off by default: the
  robot with the count, a menu listing the sessions that need you (the
  page sends the list with the badge), each opening it. Open question 7
  asks whether "menu bar" meant this, the main menu, or both.

### Global hotkey

- One hot key that brings the window forward (and hides it when it is
  already in front), set in the app's settings, none by default.
- A Carbon hot key (`RegisterEventHotKey`): it needs no Accessibility
  or Input Monitoring permission, unlike a global event monitor.
- It is the app's own; it isn't in rlord's config and the overlord
  never sees it.

### Window state

- The window's frame and screen: `setFrameAutosaveName`.
- The mode: `UserDefaults`.
- What the page showed: the page keeps its own (the sidebar's width and
  the list view in `localStorage`, the route in the hash). Each mode's
  web view has a persistent data store of its own
  (`WKWebsiteDataStore(forIdentifier:)`), and the shell reloads the last
  route's hash on launch. The phone's store is non-persistent on
  purpose; the Mac's remote store keeps only page preferences, and the
  engine's sealed files stay the only place keys and host state live.

### The bridge, added up

Page to shell (new, desktop only): `badge`, `notify`, `reauth` (local
mode), `settings`, `copy`, `paste`. Shell to page: `settings` (platform
`macos`, `keys: "all"`, notification state), `open {route}`, `command
{id}`. The engine's messages are the phone's, in remote mode only. The
contract goes in "The phone app" in `docs/architecture.md` when built
(a new "The Mac app" section beside it).

## 5. Distribution and updates

### Building

- `cargo xtask app mac`: the page (`web build --mac`), the bindings,
  the engine's macOS slice, a Debug build, run. `cargo xtask app mac
  --release --dmg`: a Release build, signed, in a `.dmg`.
- `cargo xtask app test-mac [--unit]`: section 6.

### Signing and notarizing, in xtask

- Signing reuses `build.rs`'s identity choice (`choose`,
  `RLORD_SIGN_IDENTITY`, the CI keychain import) with different
  arguments for the app: hardened runtime (`--options runtime`), a
  secure timestamp, the app's entitlements file, inside-out (the FFI
  library, then the app). `rlord` and `rlord-web` stay without the
  hardened runtime, as `docs/working/signing.md` records.
- The `.dmg` is made with `hdiutil` (no third-party tool to pin), then
  signed.
- Notarizing: `xcrun notarytool submit --wait` on the `.dmg`, then
  `xcrun stapler staple`, then `spctl --assess` and `stapler validate`
  as the check. A new xtask module (`notarize.rs`) with the argument
  building and the result parsing unit-tested.
- Secrets. Locally: a keychain profile made once with `notarytool
  store-credentials` (named by `RLORD_NOTARY_PROFILE`). In CI, in the
  `release` environment beside the signing identity: an App Store
  Connect API key, `MACOS_NOTARY_KEY_P8`, `MACOS_NOTARY_KEY_ID`,
  `MACOS_NOTARY_ISSUER`. A publishing run without them fails; a dry run
  skips notarizing with a warning, as signing does today.
- Remote mode's enclave keys need a provisioning profile (risk 2, call
  15), so CI also needs the Developer ID profile (`MACOS_APP_PROFILE`),
  embedded before signing, with the same `keychain-access-groups`.
- CI's macOS job needs full Xcode with the macOS SDK the app targets;
  the runner image's Xcode version becomes something the release
  depends on (`xtask/src/tools.rs` records the minimum, the job fails
  early below it).

### The release

- A new asset, `rlord-app-v<ver>-aarch64-apple-darwin.dmg`, named in
  `xtask/src/version.rs` (`app_dmg`, added to `workflow_assets` and, if
  dev builds should carry it, `dev_assets`), listed in `SHA256SUMS`,
  attested like the rest. `release-preflight` hands the name to
  `release.yml`.
- `cargo xtask release` verifies it with the other assets, and for it
  alone also checks the staple.
- The Homebrew tap gets a cask: `tap.rs` writes `Casks/rlord-app.rb`
  (the `.dmg`'s URL and checksum, `app "rlord.app"`, `depends_on arch:
  :arm64`, the minimum macOS) in the same commit as the formula. The
  cask doesn't depend on the formula: a remote-only Mac needs no rlord.
- The app's version is the workspace's, as the iOS app's is
  (`apple_versions`).

### Updates

Recommended: the app has no updater. No Sparkle.

- Sparkle would be network code in the shell (an appcast fetch and a
  download), a second signing key to keep, and a second update channel
  beside rlord's. It breaks the rule section 2 keeps.
- Homebrew installs update with `brew upgrade --cask rlord-app`.
- A Mac with rlord installed another way: `rlord app install` and
  `rlord update` carrying it along (`--if-installed`), the same shape
  as `rlord web install`: the compiled-in script downloads the `.dmg`
  and `SHA256SUMS` with `gh` or `curl`, checks the sum (and the
  attestation when `gh` is there), checks `codesign` against a
  requirement that names the team id, and copies the app to
  `/Applications`. The plugin's stronger check (a hash compiled into
  `rlord`) isn't proposed for the app: it would put the Xcode build and
  notarizing ahead of every `rlord` build. Open question 8.
- How the app learns of an update without network code:
  - local mode: the daemon's update check already exists
    (`update.status`); the page shows it as the TUI does and names the
    command. The local page is always the plugin's version, so the
    shell only has to match the bridge contract, which carries a
    version the page checks ("update the app" when the shell is too old
    for a message it wants).
  - remote mode: the host's `hello` carries its version and `api`; the
    page says "update the app" or "update rlord on the host" across a
    level, as the phone page does.

### While the branch is dark

`feature/web` is dark until its final merge to `main`: no release, no
dry run. For the app that means:

- local builds only (`cargo xtask app mac`), installed by hand;
- no `.dmg` asset, cask or `rlord app install` exercised against a
  real release; their code is unit-tested and the cask's text checked
  against a fixture;
- notarizing uploads the app to Apple. It publishes nothing, but it is
  the first time the app leaves this Mac: do it only with the user's
  go-ahead, once, to prove the pipeline (open question 9);
- `release.yml`'s new job lands with the code but is only rehearsed
  after the merge to `main`.

## 6. Testing

Automated:

- **Rust**: `web_api.rs` tests each newly remote op from a device and
  updates `remote_api.json`; a `pane.open` with `history` test in the
  plugin's remote pane tests; `check_deps.rs` unit tests for checks 10
  to 12; xtask unit tests for the notarize arguments, the cask text,
  the asset name, the URL the shell accepts (the same pattern in Swift
  and in the `--json` output's test).
- **The remote desktop page in Node**: `cargo xtask app test-e2e`
  extended to run the desktop entry's store, `RemoteTransport` and the
  new `caps` over `remote_stack.rs` (keys, theme, details, a group
  rename, a pane with history).
- **The remote desktop page in a browser**: `cargo xtask app dev --mac`
  serves the remote desktop build over the bridge websocket
  (`rlord-device bridge`), and the Playwright suite (`web e2e`) gains a
  project that runs the desktop specs that make sense remotely against
  it. This is where the WebGL-only terminal under `style-src 'self'` is
  proven without Xcode.
- **The local page with a shell**: the existing `web e2e` with a fake
  `rlordShell` injected, checking `badge`, `notify`, `reauth` on a
  rotated token, and that Keyboard Lock is hidden.
- **Swift unit tests** (`apps/macos/rlordTests`): the navigation
  policy, the content rules, the origin check, which messages each
  mode's handler takes, the menu's key equivalents (exactly the kept
  set: a test that fails when someone binds Cmd-W), the URL parser.
- **XCUITest on macOS** (`cargo xtask app test-mac`): against the
  scratch stack through its control folder, as `test-ios` does.
  - remote: launch with `-rlordReset YES -rlordQR RLORD1:…`, confirm on
    the stack, the list shows, a pane opens, typing reaches the fake
    overlord, the relay restarts and the page recovers;
  - local: the app launched with `RLORD_BIN` pointing at a demo rlord
    (the `xtask demo` stack with its own data dir, tmux socket and
    port), the page loads, a pane opens, `rlord web new-token` and the
    page comes back by itself;
  - Cmd-W typed into the window leaves it open.
  XCUITest can read the dock tile's badge and menus through
  accessibility; whether it can on CI's runners is to be found out.
- **CI**: the `web` job runs the Node and Playwright parts (no Xcode).
  A macOS job runs the Swift unit tests. The UI tests run locally at
  first, as `test-ios` does.

By hand:

- A Gatekeeper first launch of the downloaded `.dmg` on a clean user
  account (quarantined, stapled, no warning beyond the first-open one).
- A real notification while another app is in front, and its click.
- The dock badge counting up and down; the menu bar item.
- The global hotkey from another app, with and without the window open.
- Every kept key and a sample of given ones (Cmd-W, Cmd-T, Cmd-K,
  Ctrl-W, Option-D, Option-O) in a pane, in both modes.
- Quit and relaunch: the window's place, the mode, the route.
- Sleep and wake, and a network change, in remote mode.
- `brew install --cask` and `brew upgrade --cask` from the real tap
  (after the merge to `main`).
- Secure Enclave keys surviving an app update.

## 7. Rounds

One branch and one PR at a time into `feature/web`, as the desktop
rounds were; each round leaves the phone app and the local page
working. Sizes are relative to each other.

**Round A: local mode, a window you can use.** Small to medium; almost
all Swift. `apps/shared` split out of `apps/ios`; `apps/macos` with the
window, the `rlord` look-up, `rlord web url --json`, the local web view
and its policy, the error states; check-deps 10 to 12 and the CLAUDE.md
wording; `cargo xtask app mac`.
Accept: the page loads and works as in a browser; no `rlord`, no
plugin, a stopped plugin and a rotated token each recover with the
shown step; the Swift policy tests and check-deps pass; `app test-ios`
still passes after the file moves.

**Round B: native integration.** Medium; Swift and a little page code.
The shell bridge (`desktop/shell.ts`), the menu and the kept keys, the
dock badge, notifications, the global hotkey, window state, the app's
settings window, the optional menu bar item.
Accept: the kept-keys test; `web e2e` with a fake shell; the by-hand
key, badge, notification and hotkey lists in local mode.

**Round C: the desktop page over the relay.** The largest round, and
none of it is Swift. The newly remote ops, `web::API` 4,
`remote_api.json`, the device kind and the `on` answer with
`overlord.md`; `desktop/App.tsx` split from `main.tsx`; `macApp.tsx`;
the new `caps`; `web build --mac` and `check-app`; the terminal under
`style-src 'self'`; `app dev --mac`, `test-e2e` and the Playwright
project.
Accept: the remote desktop page runs in a desktop browser over
`remote_stack.rs` with keys, theme, details, group edits and a pane;
the phone page's tests unchanged and passing; the phone app against an
`api` 4 host.

**Round D: remote mode in the app.** Medium. The engine's macOS slice,
the keys on macOS, the pairing screen (paste), the mode chooser and
"Connect to", the bundled page, notifications and badge in remote
mode; `pane.open`'s `history` and the pane limit.
Accept: `app test-mac` remote and local; two Macs by hand (pair,
work, sleep, wake, unpair, view-only, revoke from the host).

**Round E: distribution.** Medium; all xtask and CI. (Development
signing with the team and the keychain group came forward: call 15.)
Hardened-runtime and Developer ID
signing, the `.dmg`, notarizing, the asset and `SHA256SUMS`, the cask,
`rlord app install` and `rlord update`, `release.yml`'s job, the
update notices in the page.
Accept: a locally built, notarized `.dmg` opens cleanly on a clean
account (with the user's go-ahead for the upload); the unit tests for
every generated name and file; a `release.yml` dry run after the merge
to `main`.

**Reconcile.** "The Mac app" in `docs/architecture.md`, the guide's
section, CONTRIBUTING.md's build and release notes, the CLAUDE.md
bullet as built, `signing.md`'s notarization item closed; this doc
archived with whatever is still owed.

Rounds A and B give a usable local app before any remote work. C can
run beside A and B (different files, different skills). D needs A and
C. E needs only A, and could come early to find the signing surprises
sooner.

## Risks

1. **The desktop terminal under the phone's CSP.** `termx.ts` has only
   run with `style-src 'unsafe-inline'`. If something in it needs a
   `<style>` element or an inline style under WebGL, remote mode's page
   needs that part reworked. Found out early in round C, in a browser.
2. **Secure Enclave keys in a Developer ID app.** Enclave keys live in
   the data protection keychain, which on macOS needs an application
   identifier entitlement, which needs an embedded provisioning profile
   even outside the App Store. That is a Developer ID profile to create
   and renew, and one more secret in CI. If it proves unworkable the
   fallback is software keys sealed under a keychain item, which is
   weaker than the phone and a decision for the user. Proven in a spike
   at the start of round D, before the pairing screen is built.
   *Result (round D):* an ad hoc build gets `errSecMissingEntitlement`
   (-34018) for a permanent enclave key, with or without the data
   protection keychain. CryptoKit's `SecureEnclave.P256` keys work with
   no entitlement: the private key never leaves the enclave, and the app
   keeps its handle (`dataRepresentation`) in a 0600 file. Weaker than
   the phone's keychain item: another process of the same user can use
   the handle on this Mac (not copy the key off it). Built that way
   first; then the user's call 15: sign the app with the team and keep
   the keys in the keychain access group, as the phone does.
3. **Loopback loads under App Transport Security.** The plan relies on
   `NSAllowsLocalNetworking` alone covering `http://127.0.0.1` and its
   `ws://`. If WebKit wants more, the carve-out's wording changes; it
   must not grow to arbitrary loads. Proven in round A's first step.
4. **Keys macOS never gives an app** (Cmd-Tab, Cmd-Space, Mission
   Control). "Every key" means every key an app can have; the help says
   which are kept.
5. **Remote panes at desktop size.** The pace and credit were tuned for
   a phone's pane; a 250-column pane on a slow link may feel slow.
   Measured in round C before any limit is changed.
6. **Shared Swift churn.** Moving files into `apps/shared` touches the
   phone app's project. `app test-ios` runs in every round.
7. **Notarization as a release dependency.** Apple's service becomes a
   step every stable release waits on. `--resume` must cover a release
   that stopped there, and `--local` needs the keychain profile.
8. **CI's Xcode.** The app's minimum macOS and Swift features pin the
   runner image. A runner without the needed Xcode fails the release.
9. **Two pages to keep alive.** The desktop page now has a local and a
   remote build, as the phone page made the shared views have two. The
   `caps` discipline (views never ask what transport they have) is what
   keeps this cheap; the Node e2e for the remote desktop entry is what
   notices when it slips.
10. **The local page with a bridge.** The plugin's page gains a path to
    native code. The bridge it gets is small and has no engine, files or
    process access; the origin check and the message table are the
    whole boundary, and both are unit-tested.

## Open questions for the user

1. **Minimum macOS.** Recommend macOS 15: it has everything the plan
   needs (14 would do), it is what CI's runners build for without
   effort, and the iOS app already targets the newest OS only.
2. **Bump `web::API` to 4** when `keys.list`, `term.theme`,
   `session.details`, `tag.order` and `tag.rename` become remote?
   Recommend yes: the Mac app needs to tell an older host apart, and
   the surface naming change (`phone` to `device`) can ride along.
3. **The code-folder form in remote mode.** Recommend no for now: it
   ends in a change to the host's config, and the overlord's pane does
   the same job. Making `form.setup` and `overlord.setup_request`
   remote later is additive.
4. **What Cmd-W does once it reaches the page.** Recommend: nothing in
   a pane (it is passed over, as the terminal has no code for it), and
   "back to the list" when the list or a panel has the focus. The
   alternative is to leave it unbound everywhere.
5. **Pairing a Mac: paste only, or also the camera?** Recommend paste
   only first (`rlord relay pair --text` on the host, pasted into the
   app). A camera scan or reading the QR from a screenshot can follow
   if pasting across two computers is a nuisance in practice.
6. **Remote mode's link while the window is closed.** Recommend the
   engine stays connected while the app runs, window or not, so the
   badge and notifications work; quitting ends it. No login item, no
   background agent.
7. **"Menu bar": the app's main menu, a menu bar item, or both?**
   Recommend both, with the menu bar item optional and off by default.
8. **How a non-Homebrew install gets the app.** Recommend `rlord app
   install`, verified by `SHA256SUMS`, the attestation and the code
   signature's team id (not a hash compiled into `rlord`). The
   alternative is the cask and a manual `.dmg` download only, which is
   less code and no worse for a first version.
9. **Notarizing while the branch is dark.** Recommend one upload with
   your go-ahead in round E, to prove the pipeline before the merge;
   nothing is published by it.
10. **Do dev builds carry the app?** Recommend no: a dev build is a
    quick local cut, and the Xcode build and notarizing would slow
    every one. Stable releases only; a dev build's app is built locally
    with `cargo xtask app mac`.
11. **The app's name and icon.** Recommend "rlord" (as the phone app),
    bundle id `com.robot-lord.rlord.mac`, the robot icon at the sizes
    macOS wants (the 512 px one is owed anyway).

## User's calls (2026-12-09)

1. Minimum macOS 15: yes.
2. `web::API` 4: yes.
3. Code-folder form over the relay: yes, make it remote. The user's reasoning: users already talk to agents running on their machine; keeping a form local-only adds no security. Apply the same reasoning to the other form/overlord ops listed as "stay local" (`overlord.ask`, `form.setup`, `overlord.setup_request`). Pairing, confirming and revoking devices (`device.*`) stay local-only: that is CLAUDE.md's hard rule, not this call.
4. Cmd-W: no page-specific behaviour. The app uses the same key bindings as the TUI and web page; Cmd-W is left to the standard macOS default (close the window; the remote link stays up, call 6).
5. Pairing by pasted code: yes.
6. Remote link stays up with the window closed: yes.
7. Menus: no separate menu-bar item and no app-specific UI. The app shows the same UI as the web page (minus native extras such as notifications and the dock badge). The only extra native UI is choosing the target rlord server: this Mac (local) and/or one or more paired remotes. Keep only the standard macOS main menu the app needs to work (app menu with Quit, Edit for copy/paste, Window).
8. `rlord app install` beside the Homebrew cask: yes.
9. One notarization upload while `feature/web` is dark: yes, with a heads-up before it runs.
10. Dev builds don't carry the app: yes.
11. Name "rlord", bundle id `com.robot-lord.rlord.mac`: yes.

Guiding principle (user): same UI as the web app wherever possible; it simplifies development, and the goal is easy first-class access to rlord.

## User's calls (2026-12-10)

12. Links in the app's page open in the user's default browser
    (`NSWorkspace.open`): http and https only, the page's `isWebLink`
    rule. Navigation inside the web view stays locked to the loopback
    page. Built (`apps/macos/rlord/Links.swift`, `LocalPage.swift`): a
    `window.open` (the terminal's links), a `target="_blank"` link and a
    plain link click go to the browser; a script moving the page
    (`location.href`) is refused and goes nowhere; any other scheme is
    dropped. WebKit drops a `window.open` the content rules block before
    asking the app, so the rules gain one exemption: `popup` loads reach
    the UI delegate, which makes no window. A script's `window.open`
    without the user's gesture still opens nothing (WebKit's popup
    blocker). Tested (`LinkTests`, `LivePageTests`).
13. Automation Mode for the UI tests: the user enables it
    (`sudo automationmodetool enable-automationmode-without-authentication`)
    themselves. Done; the UI tests run (Progress, round A).
14. A global hotkey after all, with no new UI. `[mac] hotkey` in rlord's
    config, default `ctrl+opt+o`; `hotkey = ""` turns it off (the one
    spelling, in the config template). It brings the app's window forward,
    showing it if it was closed; nothing else (no hide when in front). A
    Carbon hot key (`RegisterEventHotKey`): no Accessibility permission. A
    value the app can't use is logged and leaves no hotkey, never a crash.
    Built (`apps/macos/rlord/Hotkey.swift`, below).
15. Sign the Mac app properly now, not ad hoc, so its device keys live as
    the phone's do: Secure Enclave keys with their references in the data
    protection keychain under the app's keychain access group, no handle
    files. Round E's signing slice comes forward (development signing
    with the team's profile); notarization, Developer ID distribution,
    the icon and the cask stay in round E. No fallback: an unsigned build
    fails clearly with how to fix it. Paired test state is discarded (no
    migration). Built: "Signing slice" in Progress.
16. A computer that unpairs or revokes this Mac from its side (the
    engine's `unpaired` or `revoked`) is not dropped: it stays listed,
    marked unpaired across launches, and the window shows one plain
    line ("<name> no longer accepts this Mac.") with "Pair again" (a
    pairing by code under its name; once paired it replaces the old
    entry and its keys) and "Remove" (files, keys and data store, as
    Unpair). The Server menu marks it. The user's own Unpair still
    removes it after the confirm. Reverses the auto-drop of the review
    fixes. Built: "The user's calls 16 and 17" in Progress.
17. View-only devices get greyed-out controls, not hidden ones: on the
    Mac's remote page and the phone's, the overlord box, "+ New session"
    and the code-folder form stay visible, disabled, with "View only".
    Reverts the hiding of the review fixes; the host's refusals stay.
    Built: below.
18. Paired devices can expire, set at pairing time on the host only:
    Never (the default), 7 days, 1 month or 1 year in the Devices
    screens, any duration with `rlord relay pair --expires`. No extend
    action: pair again. Past it the host refuses the device as a revoke
    does (on connect and while connected); the Devices lists show it as
    expired (removable) and when the others expire. The device gets the
    revoke's signal: the Mac its unpaired screen, the phone its own.
    Never an MCP tool or a remote op. Built: "The user's call 18" in
    Progress.

## User's calls (2026-12-11)

19. Replacing call 18's declined item: devices say their pairing
    expired, the cheap way. The device learns its `expires_at` while
    connected (the hello) and keeps it; a revoke at or after it reads as
    expired: the Mac "<name>: this Mac's pairing expired." (Pair again,
    Remove), the phone "This device's pairing with <name> expired." No
    push from the host before the drop. Built: "The user's call 19" in
    Progress.

## Progress

### Round A: local mode (branch `feat/mac-app`, from `feat/web-ui-6`)

Built:

- `apps/macos`: an AppKit app (`main.swift`, `Window.swift`,
  `MainMenu.swift`), bundle id `com.robot-lord.rlord.mac`, macOS 15,
  arm64, signed ad hoc, not sandboxed. `Target.swift` holds the window's
  target (`.local` only) and the `TargetMode` a target gives the window;
  the server picker adds remote targets beside it.
- Local mode: `Rlord.swift` finds `rlord` (`RLORD_BIN` alone if set, else
  the user's choice, the usual places, the login shell's `command -v`)
  and runs it; `LocalMode.swift` runs `rlord web url --json` and shows the
  page or a screen (no rlord, no plugin with its install button,
  installing, failed with `rlord web status`); `LocalPage.swift` (the one
  file with loopback URLs) accepts only `http://127.0.0.1:<port>/#t=<64
  hex>` (and `[::1]`), compiles the content rules for that origin's `http`
  and `ws` (and popups, call 12), allows main-frame navigations to its `/` only, and registers
  `rlordShell` only (never `rlord`), from its own main frame only.
- `apps/shared/Page.swift`: the bundled page's serving (`PageAssets`,
  `PageSchemeHandler`, the policy, the rules, `sameDocument`), moved out
  of `apps/ios/rlord/WebView.swift`; both projects add the folder.
- `rlord web url --json`: `{url, port, version}`, or `{error, installed}`
  and exit 1.
- The page (`desktop/shell.ts`): `findShell` and `Reauth`; it asks the
  shell (`{"type":"reauth"}`) at once on `unauthorized` (or no token) and
  after 5 s of a closed control socket, once per episode.
- Rules: the CLAUDE.md bullet as proposed (pointing here until "The Mac
  app" exists in docs/architecture.md); check-deps 10 to 12 with unit
  tests and a check of the tree as it is; `web_app.rs`'s local-page check
  allows `messageHandlers` only as `rlordShell`.
- `cargo xtask app mac [--demo]`, `cargo xtask app test-mac [--unit |
  --ui] [--only CLASS/TEST]` (`xtask/src/app_mac.rs`).

Acceptance:

- The page loads and works: live XCTests against the scratch demo load
  it in the app's window, open a session's pane and type into it with
  real key events (the text reaches the agent's tmux pane).
- No rlord, no plugin: their screens (live XCTests, the second with a
  stand-in rlord). The install button isn't exercised (it downloads).
- A stopped plugin and a rotated token come back with no step from the
  user (live XCTests: `rlord web stop`, `rlord web new-token`).
- Swift policy tests (URL form, navigation, frame origin, content rules,
  messages, engine messages refused, the kept keys) and check-deps pass;
  `app test-ios` passes after the move.
- Risk 3 is retired: `NSAllowsLocalNetworking` alone lets the web view
  load the page and its websockets from 127.0.0.1; the content rules
  block another port, `localhost` and https (checked from inside the page).

Where the build departs from the plan:

- AppKit's life cycle, not SwiftUI's `App`: SwiftUI adds menus and key
  equivalents of its own; the app owns its menu outright (call 7).
  SwiftUI draws only the shell's own screens.
- The menu is the app menu, Edit and Window only (call 7): no View,
  Session or Help menu, no "Reload page", no Settings item yet. Cmd-W is
  Window, Close (call 4); the window hides, the app stays until Cmd-Q, the
  Dock icon brings it back. The plan's "Cmd-W leaves it open" test is now
  "Cmd-W closes it". The kept keys: Cmd-Q, H, Option-Cmd-H, Z, Shift-Cmd-Z,
  X, C, V, A, W, M, Ctrl-Cmd-F (a unit test lists them).
- `apps/shared` holds the page serving only. `Keys.swift`, the bridge's
  message table and the engine start move in round D, with the engine's
  macOS slice: they need the UniFFI bindings the Mac app doesn't link yet.
- `reauth` and a minimal `desktop/shell.ts` landed in round A, not B: the
  token and plugin acceptance needs them. The rest of the shell bridge is
  still round B's.
- Each load the shell starts makes a new web view (same data store): a
  new token only in the fragment would be a same-document change the page
  never reads. A page that asks more than three times a minute gets the
  failure screen instead of another reload.
- Check 10 also skips SwiftPM manifests (`Package.swift`: Dictation's
  names its source repository) and scans comments. Check 12 can't look for
  `LocalPage.swift` in the iOS project's file list (its folders are
  synchronized): it fails if the project names `LocalPage` or `macos`, or
  if `LocalPage.swift` exists anywhere but `apps/macos/rlord/`.
- UI tests: XCUITest on macOS needs Automation Mode without a password
  (call 13, done on this Mac); `test-mac` skips `rlordUITests` when
  `automationmodetool` says it would ask, unless `--ui` is given. Xcode
  signs the macOS UI test runner into the App Sandbox (it may write only
  its own container), so it couldn't drive the demo through the control
  folder: `test-mac` builds first (`build-for-testing`), re-signs
  `rlordUITests-Runner.app` ad hoc without the sandbox, then runs
  (`test-without-building`). All six `LocalModeUITests` pass. The same
  flows also run as live XCTests hosted in the app
  (`rlordTests/LiveLocalModeTests.swift`, `LivePageTests.swift`).

Owed (round A's, carried into round B below):

- The app icon (macOS sizes); it shows the generic one.
- The daemon's `PATH` from a Finder-launched app: done in round B
  (`LoginEnv`).
- A settings window and "Reload page": dropped in round B (call 7).

### Round B: native integration (branch `feat/mac-app`)

Built:

- The bridge, page side (`desktop/shell.ts`): `settings` and `notify.ask`
  answered through the handler's promise (`WKScriptMessageHandlerWithReply`;
  the shell answers `{platform: "macos", keys: "all", notify}`), `badge`,
  `notify {id, title, body, route}`, `copy {text}`, and `reauth` as
  before. Shell to page: a `rlordshell` event on window, `{type: "open",
  route}`. Shell side: `apps/macos/rlord/Bridge.swift` (the message table
  with bounds, `Native`, `AppNative`), wired in `LocalPage.swift`.
- Dock badge: `Alerts.waiting`'s count, sent when it changes while
  connected (`Badge`); after 5 s without a connection the page sends 0
  (no number rather than a stale one); the shell clears it when the page
  goes (a screen, quit).
- Notifications: with a shell, `NotifyRule` posts to the shell, which uses
  `UNUserNotificationCenter` (one per session id, a newer one replaces;
  shown even with the app in front). Permission is asked on the user's
  click on the page's existing switch (`notify.ask`), and the page shows
  "macOS blocks them" when denied. A click brings the window forward and
  the page opens the route.
- Keys: with a shell the page hides "keys to the agent" (button and
  switcher command) and says which keys the app keeps (`APP_KEPT_LINE` in
  `calls.ts`, kept in step with `MainMenu.swift` by hand: both comment the
  other).
- The agent's copy (OSC 52) goes through the shell's `copy`: WebKit's
  clipboard wants a gesture, which pane output never is.
- Window state: the frame was already autosaved (round A). The page in the
  app keeps its last session (`rlord.app.place` in its own storage) and
  opens there when loaded on the list, so a relaunch or a fresh link (a
  rotated token) comes back to it. Page side, not the shell's: the shell
  never learns routes.
- `LoginEnv` (`Rlord.swift`): the app runs `rlord` with the user's login
  shell's environment (`$SHELL -l -c`, `env -0` after a marker, once per
  launch) over its own, minus `PWD`, `OLDPWD`, `SHLVL`, `_`. A daemon
  that `rlord web url` starts from a Finder-launched app then has the
  user's `PATH` (and the rest), as from a terminal. Off under
  `RLORD_NO_LOGIN_SHELL=1`; a failing shell leaves the app's environment.
  `-l` only, not `-i`, as rlord's own login-shell look-ups.

- The global hotkey (call 14): `[mac] hotkey` (`MacConfig`), which the app
  learns from `rlord web url --json` (`hotkey`: the string, or null when
  the config doesn't load; the app then uses the default). The app reads
  no config file. A change takes effect at the next look-up (a fresh link,
  "Try again") or relaunch. Spelling: modifiers and one key joined by `+`,
  any case (`ctrl`/`control`, `opt`/`option`/`alt`, `cmd`/`command`,
  `shift`; a letter, digit, `f1`-`f20`, `space`), at least one of ctrl, opt
  or cmd; keys are physical ANSI positions. The hot key is held only while
  the window doesn't have the keyboard (another app in front, or the
  window closed): in the window the key reaches the page and the terminal.
  Key conflicts, for the record: while another app is in front,
  `ctrl+opt+o` is rlord's, not that app's (Emacs's C-M-o, `split-line`,
  is lost there, though not in rlord's own panes); `ctrl+opt` is
  VoiceOver's modifier (VO-O is unbound by default, so VoiceOver keeps
  working, but a VoiceOver user may want another key). If another app has
  registered the same key first, registering fails and is logged.

Skipped, with why (the user's call 7: no app-specific UI):

- The app's settings window, "Reload page", the View, Session and Help
  menus, and the menu bar item (`NSStatusItem`).
- The engine's own `notify` being dropped while the page runs: remote mode
  only (round D).

Acceptance:

- Hotkey: `HotkeyParseTests` (spellings, off, bad values say why);
  `GlobalHotkeyTests` registers a key, hears a Carbon press event, and
  lets go when disarmed, off or bad; `testThePageCarriesTheHotkey`; Rust:
  the template's default, `""`, `url_answer`'s `hotkey`. UI test: with the
  window closed and Finder in front, `ctrl+opt+o` brings it back.
- Kept keys: `MainMenuTests` (unchanged list). Given keys: a live XCTest
  sends Cmd-K, Cmd-T, Cmd-N, Cmd-1, Cmd-[, Ctrl-W, Ctrl-Tab, Option-D,
  Option-O and Shift-Cmd-K through `NSApp.sendEvent` (the menu first, as a
  typed key) and the page receives each with its code and modifiers.
- `web e2e` with a fake shell (`shell.spec.ts`): the badge follows what
  needs you, notifications go to the shell when away with the route,
  the shell's click opens the session, denied says where to allow, no
  Keyboard Lock, the window opens where it was (a browser tab doesn't).
- Swift: the message table and bounds, the badge label, the permission
  mapping, routes; live: the bridge's answers and what it drives (a fake
  `Native`), a click's route reaching the page; `LoginEnv` against a
  stand-in login shell.

Gates run: fmt, clippy, `cargo test --workspace` with tmux tests (two
timing tests, `engine` and `remote_pane`'s flood, failed under load and
pass alone; no Rust changed), check-deps, `web check`, `web e2e` (44),
`app test-ios` (its pairing UI test stalled once and passes alone), and
`app test-mac --ui`: its 40 unit and live tests and all six
`LocalModeUITests`. (XCUITest can't bring an app forward while the screen
is locked: "Failed to activate application… Running Background".)

By hand (not done by an agent; they need a real rlord and the OS's
prompts):

- A real notification while another app is in front, and its click;
  the first-time permission prompt; "denied" after turning it off in
  System Settings.
- The Dock badge counting up and down with real sessions.
- Typing Cmd-T, Cmd-K, Ctrl-W, Option-D in a real pane; Option characters.
- Quit and relaunch: the window's place and the session.
- A Finder-launched app with no daemon running: sessions it starts find
  their agents (`LoginEnv`).

Owed:

- The app icon (macOS sizes).
- `APP_KEPT_LINE` and `MainMenu`'s keys are two lists in two languages; a
  test across them would need the page's bundle in the Swift tests.

### Round C: the desktop page over the relay (branch `feat/mac-app`)

Built:

- Remote API 4 (`web::API`; the engine's `API_MIN..=API_MAX` is 3..=4;
  `remote_api.json` regenerated). Newly remote: `keys.list`,
  `term.theme`, `session.details`, `tag.order`, `tag.rename`,
  `overlord.ask`, `form.setup`, `overlord.setup_request` (call 3), each
  tested from a device in `web_api.rs`. Look-ups among them are
  idempotent and in the engine's `outbox::is_lookup`. Local-only now:
  `device.*` alone (`device.leave` unchanged). A view-only device is
  refused `overlord.ask` (`not_allowed`), as its keys are.
- Surface naming: device surfaces are `"device"` everywhere (`"on"`,
  `ui.state.device`, `by` in control), `overlord.md` and `mcp.rs` say "a
  paired device". `proto.ts` still accepts `"phone"` in `by` from an
  older host.
- Page: `desktop/App.tsx` (the tree and wiring) split from `main.tsx`;
  `macApp.tsx` (RemoteTransport, RemotePaneLink, `MAC_REMOTE_CAPS`),
  `desktop/Connect.tsx` (starting, no bridge, too old, pairing: scan,
  name, code). `Caps` gains `details`, `groups`, `theme`, `history`;
  the phone's caps are unchanged. Views take a `LinkFor`, so neither
  app bundle has the pane websocket. `term.ts`'s `fitSize` restores its
  style through CSSOM (the app policy refused the attribute; this was
  latent on the phone too).
- xtask: `web build --mac`, `web check-app --mac` (the phone page's
  rules on `dist-mac`), `app dev --mac`, and `app test-e2e` runs the
  phone page, the Mac page's ops in Node (`test/app-e2e/mac.test.ts`)
  and the Mac page in headless Chromium (`test/mac-e2e/remote.spec.ts`,
  `playwright.mac.config.ts`: pair, keys, theme, details, a group
  rename, the overlord's pane typed into, no CSP refusal other than
  xterm.js's own `<style>`). CI builds `--mac`; the Playwright cache
  moved before `app test-e2e`.

Deviations:

- No device kind at pairing: the surface is called "device" whatever it
  is, and the device's name tells them apart. Nothing in the overlord's
  behaviour needed the kind.
- Pairing in the page uses the shell's `scan`; the paste flow and the
  shell side are round D.
- `pane.open`'s `history` and the pane limit stay in round D: the remote
  desktop page has no scrollback history; a wheel scroll goes to tmux's
  copy mode.

Gates run: fmt, clippy, `cargo test --workspace` with tmux tests (1427;
`hostile.rs`'s replayed-message test timed out once under load and
passes alone), check-deps, `web check`, `web e2e` (44), `web build
--app`/`--mac` with `check-app`, `app test-e2e` (phone 6, Mac ops 4,
Mac page in Chromium 4), `app test-ios` (its screenshot tests skip
without a shots folder), `app test-mac`: 46 unit and live tests pass;
its XCUITest failed to activate the app with the screen locked
("Running Background"), so the UI tests are still to run.

Owed:

- `app test-mac --ui` with the screen unlocked.
- `connWords` still says "phone" in a few lines ("no longer knows this
  phone"); the Mac page shows them.
- The phone app against an `api` 4 host is covered by `app test-e2e`
  and `app test-ios`; not by hand on a device.

### Round D: remote mode in the app (branch `feat/mac-app`)

Built:

- The engine's macOS slice: `cargo xtask app core-mac` (an
  `aarch64-apple-darwin` static library in
  `apps/macos/Frameworks/RlordCore.xcframework`, macOS 15), the UniFFI
  Swift bindings copied to `apps/macos/Generated/Swift`, the remote page
  (`web build --mac`) to `apps/macos/Generated/page` (a bundle
  resource). `app mac` and `app test-mac` make all three first
  (`app::prepare_mac`); none is committed.
- Keys (`MacKeys.swift`): CryptoKit Secure Enclave signing keys and a
  vault (an enclave key-agreement key; each seal is an ephemeral P-256
  ECDH, HKDF-SHA256, AES-GCM), their handles in the remote's `keys/`
  (since replaced: signing slice below).
  Software keys only where there is no enclave, and a release build
  refuses remote mode there.
- Remote mode (`RemoteMode.swift`, `RemotePage.swift`): one engine, one
  bundled page and one folder per paired computer
  (`<app data>/remotes/<id>/`; app data is Application Support's
  `com.robot-lord.rlord.mac`, or `RLORD_MAC_DATA` in debug builds). The
  page is the phone's policy: `rlord-app://page/`, `connect-src 'none'`,
  content rules (plus the `popup` exemption of call 12), first load and
  same-document only, links to the browser. `rlord` carries the engine
  bridge, `rlordShell` the badge, notifications and clipboard (shared
  with local mode, `serveShell`). The shell serves `pair_code`,
  `settings`, `paste` and `copy` and drops the phone's camera,
  dictation and haptics. `lifecycle(true)` from start to quit, the
  network from `NWPathMonitor`.
- Pairing by paste: the page's pairing screen is a "Pairing code" field;
  `pair_code` scans it with this Mac's name (`Host.current()`) as the
  default device name. `rlord-device bridge` serves `pair_code` too.
- The Server menu (`Servers.swift`, no key equivalents): This Mac, each
  paired computer by its host's name, "Pair with Another Computer…",
  "Unpair <name>…" (after an alert). The window's subtitle names the
  server. Every paired computer's engine runs while the app does; this
  Mac's starts when first shown. The Dock's badge sums every server's;
  a notification carries its server and its click goes back there.
  `servers.json` keeps the list and the choice. A pairing left before
  it finishes is dropped when the user picks another server in the menu
  (a notification's click keeps it); a computer is dropped only when the
  user unpairs or removes it (one the host unpaired or revoked stays,
  marked: call 16). The
  "no rlord" screen also offers "Pair with another computer…".
- `pane.open` takes `history` (lines): the answer carries the pane's
  inline history (newest whole lines within 128 KiB), and the view
  client leaves the mouse to the page. The Mac page asks for it
  (`MAC_REMOTE_CAPS.history`). Three panes per device (was two): the
  desktop page shows two, and a switch opens the next before the old
  one's close lands. Additive within API 4 (no bump; vectors
  unaffected).
- The user's review of round C (2026-12-10): the "This page" block is
  the notifications switch alone inside the app; the "isn't running"
  note centres left of the details panel; pairing offers this Mac's
  name; connection and pairing messages say "this device" (page and
  engine).
- Tests: `RemoteTests` (the shell's message table, `conn`, the remote
  page's rules, the server list, the Server menu has no keys, enclave
  and software keys), `LiveRemoteTests` (in-process against the
  loopback host: pair by paste, the name, the list, typing into the
  overlord, a relay restart, unpair), `RemoteModeUITests` (Server menu,
  paste, the name, switching, unpair, with the real window's
  screenshots `mac-app-*.png`). `test-mac` starts the loopback host
  beside the demo; `app mac --demo` does too and prints a code to paste.

Deviations:

- No device kind at pairing (as round C): nothing needs it.
- Keys were CryptoKit enclave keys with file handles, not keychain items
  (risk 2's result); replaced by keychain items in the signing slice
  (call 15).
- The menu is "Server", not "Connect to"; no mode chooser beyond it
  (call 7).
- The bridge's message table and the engine start stay in each app
  (`Shell.swift`, `RemoteMode.swift`) rather than moving to
  `apps/shared`: the Mac's table differs (paste flow, no camera or
  dictation, the desktop shell's own channel).
- The engine's own count notifications are dropped on the Mac: the
  page's (`rlordShell` `notify`) cover them while the app runs.

Gates run: fmt, clippy, `cargo test --workspace` with tmux tests
(1430), check-deps, `web check` (285), `web e2e` (44), `web build
--app`/`--mac` with `check-app`, `app test-e2e` (phone 6, Mac ops 4, Mac
page in Chromium 4), `app test-ios`, `app test-mac --only rlordTests`
(56 unit and live tests, `LiveRemoteTests` among them). Then, with the
screen unlocked, `app test-mac --ui`: 56 unit and live tests and 8 UI
tests (`LocalModeUITests` 7, `RemoteModeUITests` 1) pass; the app's own
screenshots are `mac-app-pair-code.png`, `mac-app-pair-name.png`,
`mac-app-remote.png` and `mac-app-unpair.png` in
`target/web-e2e/mac-shots`, beside the Chromium ones.

Owed:

- While a pairing is in progress the window's subtitle says "Another
  computer" (the list's fallback name); "Pairing…" would match the
  menu.
- Two Macs by hand: pair, work, sleep, wake, unpair, view-only, revoke
  from the host.
- ~~The user's call on the key storage~~: call 15, built below.

### Signing slice, from round E (branch `feat/mac-app`, call 15)

Built:

- Signing: `apps/macos/Config/Base.xcconfig` signs with the team
  (`DEVELOPMENT_TEAM`, as the iOS app's does), Xcode's automatic
  signing, "Apple Development"; `rlord.entitlements` has one key,
  `keychain-access-groups` = `$(AppIdentifierPrefix)$(PRODUCT_BUNDLE_IDENTIFIER)`.
  Xcode uses the team's wildcard "Mac Team Provisioning Profile: *"
  (it covers the group) and adds `application-identifier` and
  `team-identifier`. `app mac` and `app test-mac` (both builds,
  `--unit` too) pass `-allowProvisioningUpdates
  -allowProvisioningDeviceRegistration`; a failed build says to sign in
  to Xcode (Settings, Accounts) or set a team in `Local.xcconfig`. The
  first such build needed the user to add the team's Apple ID in Xcode
  (it had none: "No Accounts"); it then registered this Mac and made
  the profile with no portal step.
- Keys (`MacKeys.swift`): the phone's shape. `SecKeyCreateRandomKey` in
  the enclave (`privateKeyUsage`, `AfterFirstUnlockThisDeviceOnly`),
  permanent, `kSecUseDataProtectionKeychain`, the access group read
  from the app's own signature (`SecTaskCopyValueForEntitlement`). Tags
  carry the remote's folder path and the label; `kSecAttrLabel` is the
  folder path, so `forget` removes a remote's keys (`wipe`), and
  `Servers.launch` removes the keys of every folder that is gone
  (`sweep`: a pairing never finished, a demo's or test's scratch
  folder). The vault is the phone's ECIES
  (`eciesEncryptionCofactorVariableIVX963SHA256AESGCM`), replacing the
  CryptoKit format. No handle files, no `keys/` folder. A build without
  the group shows "can't keep keys in the keychain" with how to build it.
  Software keys (no enclave, debug only) go in the same keychain.
- `app dev --mac` needs nothing: it runs the page in a browser over
  `rlord-device bridge`, no Xcode build.
- The UI test runner is still re-signed ad hoc without the App Sandbox;
  the app it drives keeps the team's signature.

Tests: `MacKeysTests` (enclave and software round trips through the
keychain from fresh objects, no file in the folder, another remote's
keys apart, `wipe`, `sweep`, the group is the app's), `LiveRemoteTests`
(the paired remote's keys are in the keychain under its label, none in
its folder; `forget` removes them), and the xtask flags and hint.

Gates run: fmt, clippy, check-deps, `web check` (285), `cargo test
--workspace` with tmux tests (1431), `app test-ios`, `app test-mac
--ui`: 64 of 65 pass; `testTheHotkeyBringsTheWindowForward` failed once
(Finder took 20 s to go idle after the key) and passes alone.

Owed (round E): hardened runtime, Developer ID signing with a Developer
ID profile carrying the same group (and `MACOS_APP_PROFILE` in CI),
notarization, the `.dmg`, the cask, `rlord app install`, the icon.

### PR #110 review fixes (branch `feat/mac-app`)

- A view-only device is refused `overlord.new_session` and
  `overlord.setup_request` as it is `overlord.ask` (`web.rs`; tested in
  `web_api.rs`). The desktop page showed the overlord box only where the
  screen may type (since replaced: call 17 greys it out instead).
- A notification's route waits for its page (`RouteHold`, per mode)
  until the page's first `settings` since it loaded, then goes once: a
  cold launch, or this Mac's page while a remote is shown.
- Only the Server menu drops a pairing in progress; a notification's
  click for another server keeps it under "Pairing…".
- A computer that reports `revoked` is dropped as an unpaired one is
  (files, keys, data store). No notice: the unpaired path has none.
  (Since replaced: call 16 keeps it, marked unpaired.)
- The unpair sheet says to revoke this Mac on that computer if it is
  offline.
- A remote whose id isn't a UUID is refused (a failure screen), never
  given a stand-in data store.
- `Servers` takes its data folder and a remote factory (`RemoteTarget`),
  so `ServersTests` runs it with stand-in remotes.

Gates run: fmt, clippy, check-deps, `cargo test --workspace` with tmux
tests (1432), `web check` (287), `web e2e` (40 of 41; `the overlord key
from the list…` is flaky, failing 1 of 4 runs on the branch before these
fixes too), `app test-e2e`, `app test-ios`, `app test-mac --ui`: 64 unit
and live tests and 8 UI tests, `testTheHotkeyBringsTheWindowForward`
failing once and passing alone (as before).

Owed: ~~a view-only device still sees "+ New session" and the
code-folder form~~ and ~~whether a dropped computer leaves a notice~~:
the user's calls 16 and 17, built below.

### The user's calls 16 and 17 (branch `feat/mac-app`)

Built:

- Call 16 (`Servers.swift`, `RemoteMode.swift`, `Window.swift`): an
  engine's `revoked`, or `unpaired` for a computer seen paired this run,
  marks the entry `unpaired` in `servers.json` (`RemoteInfo.unpaired`,
  read as false when absent) and calls `showUnpaired`: the engine and
  page stop and the window shows `Screen.unpaired` ("<name> no longer
  accepts this Mac.", "Pair again", "Remove"). At launch an unpaired
  entry gets that screen and no engine. "Pair again" (`pairAgain`) is a
  new pairing (new id, folder, keys, data store) shown under the old
  name (`Servers.name`; a plain pairing's subtitle is now "Pairing…");
  once paired it takes the old entry's place and the old one is
  forgotten. Left for another server in the menu, it goes and the
  entry stays unpaired. "Remove" (`remove`) forgets it as Unpair does,
  without asking the engine. The menu says "<name> (unpaired)" and has
  no Unpair item for it. The user's Unpair (`unpairConfirmed`, after the
  sheet) is told apart by `leaving` and still drops it.
- Call 17 (`crates/web/ui`): `components/ViewOnly.tsx` (muted "View
  only", `VIEW_ONLY` in `ui.ts`, the pane bar's words too) beside each
  disabled control: the overlord box (`Tell`), "+ New session" (the
  desktop list's and the phone's title bar), "Code folder" in the
  desktop header, and the New session and code-folder forms' Send (for
  a form open when the switch flips). `List.open` refuses those two
  forms on a view-only device (`mayOpen`) with a "View only" toast, so
  `n` and the palette match the disabled buttons. `tells` is gone.
  Inline words rather than a tooltip: the phone has no hover.
- The switch reaches a connected device at once: the plugin sends
  `{"event":"input","input"}` to its live links on `device.input`
  (`remote/mod.rs`); the engine passes unknown events to the page, and
  `wirePhone` sets `store.input`. Without it the page only learned on
  the next hello (a reconnect). Additive within API 4.

Tests: `ServersTests` (kept unpaired for `revoked` and `unpaired`,
across a relaunch with no engine started; an `unpaired` never seen
paired marks nothing; the user's Unpair removes; Pair again replaces,
or leaves the entry when abandoned; Remove), `LiveRemoteTests`
(`testARevokedComputerStaysUntilPairedAgain`: the host revokes, the
entry stays with the unpaired screen, Pair again by a new code replaces
it and the old folder and keys go, then the user's Unpair),
`RemoteModeUITests` (revoked on the host, the screen and menu, Pair
again by paste), vitest (`mayOpen`, `VIEW_ONLY`, the live `input`
event in `phoneApp.test.ts`), `remote_pane.rs` (the event reaches a
live device both ways), app-e2e phone (made view-only: told without a
reconnect, its new session refused), mac-e2e (made view-only: the box,
New session and Code folder disabled with "View only", `n` toasts).
`ServersTests.testTheUnpairedScreenIsDrawn` renders the unpaired screen
off screen (`ImageRenderer`) into the shots folder.

Gates run: fmt, clippy, check-deps, `cargo test --workspace` with tmux
tests (1432), `web check` (289), `web e2e` (44), `web build
--app`/`--mac` with `check-app`, `app test-e2e` (phone 7, Mac ops 4,
Mac page in Chromium 5), `app test-ios`, `app test-mac --only
rlordTests` (70, the live ones among them). The screen was locked, so
`app test-mac --ui` didn't run: `RemoteModeUITests`' revoke and Pair
again steps and the real window's `mac-app-unpaired.png` are owed.
Shots in `target/web-e2e/mac-shots`: `mac-view-only.png` (Chromium),
`mac-app-unpaired-screen.png` (rendered), the other Chromium `mac-*.png`
refreshed; the `mac-app-*.png` window shots are from the last UI run.

Owed: the UI test run above (`app test-mac --ui`, screen unlocked). A
phone in the background misses the live `input` event and learns at
its next hello.

### The user's call 18: devices expire (branch `feat/mac-app`)

- Host side (`crates/web/src/remote/`): `Device.expires_at` (Unix
  seconds; absent: never, so old records read as never), set at
  `confirm` from the pairing's `lifetime` (`relay.pair {lifetime}`).
  `Devices::by_fp` and `allow` skip an expired device, so it gets no link,
  no mailbox frame and no place on the relay's allow-list.
  `Actor::lapse_devices` runs every tick: a device whose time is up is
  dropped from its live links, its mailbox forgotten, the audit says
  "expired", and the relay gets the shorter list (it closes the device
  with 4403). The record stays, reported `expired: true` with
  `expires_at`, until `relay.revoke` removes it; pairing it again
  replaces it. A connection is wanted only for a device not expired.
- Daemon: `relay.pair` and the page's `device.pair` take `lifetime`
  (seconds, 1 to 100 years, or null), passed on only when set; the
  mirror keeps `expires_at` and `expired`; `relay::paired` leaves expired
  devices out (no surface, no pane), `snapshot.relay.devices` doesn't
  count them. Nothing for the overlord: it never sees device records.
- Choosing: `rlord relay pair --expires DUR` (`never`, or a number with
  `s`, `m`, `h`, `d`, `w`, `y`: `rlord_core::device_expiry::parse`); the
  TUI's Devices screen has `e` (never, 7 days, 1 month, 1 year, round
  again; the keys line says the choice); the page's Devices modal has an
  Expires select beside "Pair a device". Lists: the CLI's `devices` has
  an EXPIRES column and `status` counts expired ones; the TUI and the
  page say "expires in 6d" or "expired", and Remove (`d` in the TUI)
  for an expired one.
- The device side is unchanged: the engine's 4403 is `revoked` (its
  comment already said "or it expired"), so the Mac's persisted
  unpaired screen and the phone's unpaired screen come for free. Telling
  "expired" apart on the device would need the host to say so before it
  drops the link, and a device away at that moment would still only see
  4403: not done (not cheap).
- No protocol change on the wire: `e2e-protocol.md` §5 (host and daemon)
  has the new fields; the vectors are untouched.
- `remote_stack` takes `pair-for SECS` (the Swift live test's host).

Tests: `device_expiry` (parsing, the choices match the flag, text),
`devices.rs` (an expired device refused but kept, old records never
expire), `remote/mod.rs` (`lifetime` values), daemon `relay.rs`
(normalize), `web_api.rs` (`lifetime` forwarded from both, refused when
bad and from a device; the mirror's expired device listed but not
counted; an expired phone is no surface), `remote.rs`
(`an_expired_device_is_refused_as_a_revoked_one`: a live link closed on
time, 4403 after, listed as expired, paired again and let in, removed),
`engine_surface.rs` (`an_expired_phone_is_told_as_a_revoked_one`: the
engine says `revoked` and forgets the host), the TUI (`e`, the list,
`d remove`), the CLI (the flag, the column, the status line), vitest
(`expiryText`, `LIFETIMES`, the fixtures), `LiveRemoteTests.
testAnExpiredComputerShowsTheUnpairedScreen` (paired for 15 s: the
unpaired screen, the host's record expired, Remove).


Gates run: fmt, clippy, check-deps, `cargo test --workspace` with tmux
tests (1440), `web check` (290), `web e2e` (44), `app test-e2e` (phone
7, Mac ops 4, Mac page in Chromium 5), `app test-ios`, `app test-mac
--only rlordTests` (71, the new live test among them). The screen was
locked, so `app test-mac --ui` didn't run (owed, as for calls 16 and
17). Shots of the page's Devices modal (the Expires choice, a device
expiring in 6 days, an expired one with Remove; a 7-day pairing code),
dark and light, over the scratch `remote_stack`:
`target/web-e2e/expiry-shots/web-devices-{dark,light}.png` and
`web-devices-pairing-7d-{dark,light}.png`. The TUI's screen is checked
by its drawn-text tests, not shot.

### The user's call 19: devices say their pairing expired (branch `feat/mac-app`)

- Host: the device's `hello` has `expires_at` (Unix seconds, null for
  never; `remote/session.rs`). Additive within remote API 4; the hello
  isn't in `remote_api.json` (that pins ops and snapshot keys), so the
  web tests check it.
- Engine (`crates/e2e-client`): `Record.expires_at` (serde default, so
  old records read as never), updated and saved when a hello says
  otherwise. On 4403, `expires_at <= now + 60 s` (`EXPIRY_SKEW_S`: the
  host drops the link by its own clock) gives `Stop::Expired`: state
  `revoked` as before, plus `expired: true` and a detail that says the
  pairing expired. Consumers that don't know `expired` see a revoke.
- Mac: `ConnInfo.expired`; `RemoteInfo.expired` in `servers.json` (set
  with `unpaired`, so a relaunch keeps the wording); `Screen.unpaired(name,
  expired:)` says "<name>: this Mac's pairing expired." with the same
  Pair again and Remove. The Server menu still says "(unpaired)".
- Phone page (`phone.ts`): the pair screen's reason "This device's
  pairing with <name> expired. Pair it again to use it." and the header
  "this device's pairing with <name> expired".

Tests: the engine (`a_revoke_after_the_hellos_expiry_says_expired`:
kept, cleared by a null hello, expired after it, revoked before it or
with none), `remote.rs` (the hello says `expires_at`, null after pairing
again), `engine_surface.rs` (the expired phone's `conn` has `expired`),
vitest (`phone.test.ts`), Swift (`ConnInfo` parsing,
`testAnExpiredPairingSaysSo`, the live
`testAnExpiredComputerShowsTheUnpairedScreen` now expects the expired
screen).

Also: CI's `advisories` failed on RUSTSEC-2026-0626 (snow 0.10.0) and
RUSTSEC-2026-0620 (curve25519-dalek 4.1.3). Fixed by updating, not by
exceptions: snow 0.10.3 and the e2e pins it resolves (curve25519-dalek
5.1, chacha20poly1305 0.11, sha2 0.11, getrandom 0.4); the mailbox moved
to aead 0.6's `AeadInOut`. The vectors are unchanged.

### PR #110 second review fixes (branch `feat/mac-app`)

- Hotkey: registered at launch whatever server is shown (`main.swift`):
  the last `[mac] hotkey` local mode's look-up saw, kept in the app's
  folder (`HotkeyMemory`, `last-hotkey.json`; "" stays off), else the
  default `ctrl+opt+o`. Each look-up updates it. A Mac with only
  remotes, or no rlord, now has one; a user's `hotkey = ""` never gets
  the default.
- `servers.json` that can't be read or decoded (`ServerList.read`:
  `.missing`, `.ok`, `.bad`) is kept aside as `servers.json.bad` (then
  `.bad.1`, …) and logged; while any `servers.json.bad*` is in the app's
  folder, `Servers.prune` removes no remote folder and sweeps no keys
  (`mayPrune`). The user deals with the file; nothing deletes it.
- `RemoteMode.forget` shows the looking screen (the window drops the web
  view), then removes the data store after the turn, retried with
  backoff while WebKit says it is in use, the last error logged.
- The desktop page's switcher lists only the screens `menu(caps)`
  allows, and `List.open` refuses a form the caps lack (`hasForm`, a
  "Not on this page" toast): the Mac remote page can't open Devices.
- A New session sent while the computer is away (the Mac remote page
  and the phone): `sendForm` (`outbox.ts`) resolves "queued" once the
  engine's outbox holds it (new item, not sent or sent with no live
  session); the form closes and lands in the overlord. `store.outbox`
  carries the engine's outbox; `components/Waiting.tsx` (moved from
  `app.tsx`) draws it with Cancel under the overlord's row on both pages.
- Pairing (security): `relay.confirm {code}` / `device.confirm {code}`
  name the device the user checked by its six digits; the daemon refuses
  a confirm without them, the plugin one whose code isn't the waiting
  device's (kept waiting). The CLI, the TUI (`Act::Confirm(code)`), the
  page (`confirmArgs`) and the test stacks pass the code they showed. A
  waiting device whose link the relay connection takes with it closes
  the pairing, as its own link ending does (one path or the other won a
  race on a relay restart, so the offer was kept or lost by chance); a
  link still in its handshake counts toward the three attempts.
  `e2e-protocol.md` and `architecture.md` updated; no
  wire change, vectors unchanged.
- Relay: a forgotten pair's queue numbers (`swept_to_*`, and a dropped
  queue's `next_seq`) stay until the relay restarts, so a device or host
  that comes back under the same boot numbers on.
- Plugin: `lapsed` is seeded from the loaded devices at start, so an
  already-expired device isn't logged and forgotten again on every start.
- check-deps 10: a loopback URL in `LocalPage.swift` must name the whole
  host (`is_loopback_authority`: a port at most, no user info, no longer
  name).
- `app test-mac --only` is prefixed with its target as `test-ios` does
  (`rlordTests/` for a unit test class, else `rlordUITests/`); a
  target-qualified form stays; `--unit` honours it.
- `remote_stack` (and `test-term`'s control folder) write `<name>.done`
  to a temp file and rename it into place.
- `ui-shots --base`: a base demo without `[update] check = false` skips
  only its update shot, with a warning.

Tests: `ServersTests.testABadServerListRemovesNothing`,
`HotkeyMemoryTests`, `caps.test.ts`,
`outbox.test.ts`, mac-e2e "a new session sent while the computer is
away waits, with Cancel" (`mac-waiting.png`), `remote.rs`
(`a_confirm_pairs_only_the_device_whose_code_was_checked`, the expired
device across a plugin restart), `web_api.rs` (confirm codes), the TUI,
the CLI, `hub.rs` (`a_pair_added_again_numbers_on`), check-deps and
test-mac `--only` unit tests.

Owed: a `.cmd` file the tests write in place could still be read half
written by the stacks (the reverse of the `.done` race; not seen fail).

### Round E: distribution (branch `feat/mac-app-dist`, 1.32.0-dev.2)

Built:

- The icon (`apps/macos/rlord/Assets.xcassets/AppIcon.appiconset`, 16 to
  1024 px; `ASSETCATALOG_COMPILER_APPICON_NAME = AppIcon`): the robot
  cropped square from the README logo (`docs/images/logo.jpg`, 1600x534:
  x 110, y 0, 420 px) on Apple's 824-in-1024 rounded grid with its
  shadow, drawn by a one-off CoreGraphics script (not kept). The 192 px
  robot the page and phone use was too small for the 512 and 1024 slots.
- `xtask/src/app_dist.rs`: `cargo xtask app dmg [--notarize] [--out
  DIR]` and `cargo xtask build-release mac-app DIST`. A Release build with
  Xcode's signing off (`CODE_SIGNING_ALLOWED=NO`), then signed here,
  inside out (nested code, none today; then the app): the Developer ID
  that `build::signer` picks for `rlord` (now shared), `--options
  runtime`, `--timestamp`, identifier `com.robot-lord.rlord.mac`. With a
  Developer ID profile (`RLORD_MAC_PROFILE`, else the first that fits in
  Xcode's profile folders: team, macOS, `ProvisionsAllDevices`, the app
  id, the group, not expired, naming the signing certificate's SHA-1) it
  is embedded and the entitlements are the group resolved plus
  `com.apple.application-identifier` and
  `com.apple.developer.team-identifier`. Then checked (`codesign
  --verify --deep --strict` against the team's Developer ID requirement;
  the runtime flag), put in a `.dmg` with an `/Applications` link
  (`hdiutil create -format UDZO`), the image signed. `app dmg` also
  writes a `SHA256SUMS` beside it (before notarizing, so a stopped build
  leaves one), so `rlord app install --from` takes it.
- `xtask/src/notarize.rs` and `cargo xtask notarize FILE.dmg`:
  `notarytool submit` (upload only), the submission id kept in
  `target/notary/<file>.json` with the file's SHA-256, `notarytool wait
  --timeout 2h`, `info` for the verdict (`log` on a refusal), `stapler
  staple`, `stapler validate`, `spctl --assess --type open --context
  context:primary-signature` accepting only "Notarized Developer ID". A
  rerun on the same bytes waits on the same submission; a stapled file
  is only checked. After stapling it updates the file's line in a
  `SHA256SUMS` beside it, if there is one (never creates one: a
  release's `dist` gets its sums afterwards). Credentials: `RLORD_NOTARY_PROFILE` (keychain
  profile) or `RLORD_NOTARY_KEY`/`_KEY_ID`/`_ISSUER` (an API key; CI).
- What may go without what (`Purpose`): a publishing release and `app
  dmg --notarize` need the profile and notary credentials (checked before
  the long build) and refuse ad-hoc; a dry run or a plain `app dmg`
  signs without the group with a warning, and never uploads. A
  publishing release of a dev version is refused; a dry run builds the
  app for any version, so a dev ref's dry run makes every file preflight
  lists.
- `version.rs`: `app_dmg()` = `rlord-app-v<ver>-aarch64-apple-darwin.dmg`
  in `workflow_assets` (so preflight's asset list, the release job's
  check and `SHA256SUMS` and the attestation carry it); not in
  `dev_assets` (call 10).
- `release.rs`: `--local` builds the app after Linux and notarizes it
  (notary credentials checked before any build); `verify_and_publish`
  checks the draft's `.dmg` for its staple and with `spctl` before
  publishing. `--resume` covers a run stopped at notarizing: that is a
  failed workflow job, re-run, then `--resume` (as for any job).
- `tap.rs`: `Casks/rlord-app.rb` (version, sha256, the `.dmg`'s URL,
  `depends_on arch: :arm64`, `macos: ">= :sequoia"`, `app "rlord.app"`, a
  caveat naming the formula for local mode, `zap` of the app's folders)
  in the same commit as the formula; no cask change for a release whose
  `SHA256SUMS` lists no `.dmg`. The cask doesn't depend on the formula.
- `tools.rs`: `XCODE_MIN = (26, 0)`, checked from `xcodebuild -version`
  before any build.
- `release.yml`: `web-assets` also builds `web build --mac` (uploaded as
  `web-page-mac`; the app job takes it through `RLORD_WEB_MAC_DIST`, so
  no Node there); a new `build-mac-app` job (`macos-26`, `release`
  environment, the newest released Xcode selected, the identity imported
  as in `build-macos`, the profile and API key written from secrets, all
  removed after), uploading `dist-mac-app`; `release` needs it.
- `rlord app install [--yes] [--if-installed] [--from DIR] [--dir DIR]`
  (`crates/rlord/src/app_install.rs`, `app-install.sh` compiled in): `gh`
  or `curl` download of the `.dmg` and `SHA256SUMS` (`gh attestation
  verify` when `gh` is logged in), the sum checked (`web_install`'s
  `check_sums`), the image's own signature checked against the team's
  Developer ID (`IMAGE_REQUIREMENT`) before mounting, the image mounted
  read-only and hidden, `rlord.app` in it a real folder (not a link out
  of the image), the app's signature checked against the same
  requirement as xtask's (a test in xtask keeps the two strings and the
  image name equal), its bundle id and versions (`apple_versions`), then
  `ditto` beside the destination, the copy checked again the same way
  (what was checked is what goes in), and swapped in by renames. Installs where it already is, else
  `/Applications`; `--dir ~/Applications` for one user. An app Homebrew
  installed (a `Caskroom/rlord-app`) is left to `brew upgrade --cask`. A
  dev rlord installs only `--from` a folder. `update.sh` runs `app
  install --if-installed` after the web plugin's.
- Update notices (section 5, "Updates"): a local-only op
  `update.notice` (the bars' `update_check::notice`: version and
  command, or null), asked on every hello when `caps.updates` (the local
  page only); the home screen says "rlord X.Y.Z is out: `<command>`".
  The shell's `settings` answer carries `bridge: 1` (`bridgeVersion` in
  `Bridge.swift`); the page's `SHELL_BRIDGE_MIN` (1) decides when it says
  "This app is older than this page needs: update it with `rlord app
  install` (or `brew upgrade --cask rlord-app`)". Remote mode already says
  "update the app" or "update rlord on the host" from the hello.

Tested by hand here: `cargo xtask app dmg` (no Developer ID profile on
this Mac, so without the group, as designed): the image and the app
inside carry "Developer ID Application: Brandon Ayers (PL2X8AJK8A)", a
timestamp, `flags=0x10000(runtime)`, the icon; Gatekeeper says
"rejected, source=Unnotarized Developer ID", as it should before
notarizing. `rlord app install --from target/app-dist --dir <scratch>`
installs it, a second run says it is already there, an ad-hoc re-signed
app in an image is refused ("code failed to satisfy specified code
requirement(s)"), as is an ad-hoc signed image and a Developer ID
signed image whose `rlord.app` is a link to an app outside it ("isn't
an app folder"); a wrong sum is refused, nothing is left mounted or in
the temp folder. The Release app wasn't launched (its local mode would
start this Mac's own rlord's plugin).

Where the build departs from the plan:

- `cargo xtask app dmg`, not `app mac --release --dmg`.
- Xcode doesn't sign the Release build; xtask does, with `codesign`, and
  writes the resolved entitlements itself (no `xcodebuild archive` and
  export, and never `-allowProvisioningUpdates` on this path, so a
  release can't make or change a profile).
- The app has its own workflow job on `macos-26` rather than steps in
  `build-macos` (which stays on `macos-15` for the CLI): it needs a newer
  Xcode, and a slow notary service holds up nothing else.
- A workflow dry run signs but never notarizes, so the plan's "release.yml
  dry run after the merge" proves the build and signing, not the upload;
  the upload is proven by call 9's by-hand run and then by the first
  stable release.
- Only the `.dmg` is stapled (one upload). An app copied out of it is
  checked online by Gatekeeper at first launch; `rlord app install`
  copies leave no quarantine flag, so Gatekeeper doesn't check them.
- `rlord app install` doesn't run `spctl` (the plan: sum, attestation,
  team requirement); it adds `--dir` and installs a dev build's app only
  `--from` a folder.
- `XCODE_MIN` 26.0 is a floor from what the app has been built with
  (27.3 here), not a tested minimum.
- `MACOS_NOTARY_KEY_P8` is the `.p8`'s text, not base64.
- The update notice is asked on each hello only: a page left open across
  the daemon's check shows it after its next reconnect.

Owed:

- **The user (call 9 and the profile).** A Developer ID provisioning
  profile in the developer portal: Profiles, +, Distribution, "Developer
  ID", App ID `PL2X8AJK8A.com.robot-lord.rlord.mac` (its capabilities
  include the keychain group; the app id exists from the development
  builds), the "Developer ID Application: Brandon Ayers (PL2X8AJK8A)"
  certificate; download it. A notary keychain profile (`xcrun notarytool
  store-credentials rlord-notary --apple-id <apple id> --team-id
  PL2X8AJK8A`, with an app-specific password). Then, with the heads-up,
  the one upload: `RLORD_MAC_PROFILE=<path to the .provisionprofile>
  RLORD_NOTARY_PROFILE=rlord-notary cargo xtask app dmg --notarize`.
  Then the acceptance: the notarized `.dmg` opened on a clean account
  (quarantined download), pairing in remote mode (the group works under
  Developer ID).
- **Secrets** in the `release` environment, before the first stable
  release with the app: `MACOS_APP_PROFILE` (the profile, base64),
  `MACOS_NOTARY_KEY_P8` (an App Store Connect team API key's `.p8`
  text, "Developer" access), `MACOS_NOTARY_KEY_ID`, `MACOS_NOTARY_ISSUER`.
  `MACOS_SIGN_P12` and its password are reused.
- A `release.yml` dry run after the merge to `main` (the `macos-26`
  runner, the Xcode pick, the Node-free app build).
- The tap gets `Casks/` at the first stable release with the app;
  `brew audit --cask` on it then.
- The Release app launched by hand (local and remote mode) before the
  first stable release.
- `hdiutil attach`/`detach` print a deprecation warning on macOS 27
  (`diskutil image attach`); they still work, and macOS 15 lacks the new
  form.
- A sharper 1024 px icon needs larger original art (the logo's robot is
  about 420 px); the user's call.

Gates run: fmt, clippy, `cargo test --workspace` (1644, without the
tmux tests), check-deps, `web check` (301), `app test-mac --unit` (74:
55 pass, the 19 live ones skip without a demo), `cargo xtask app dmg`
(signed, not notarized: above), `actionlint` on `release.yml`. Not run:
`app test-mac` with its demo and `--ui`, `web e2e`, `app test-e2e`,
`app test-ios` (no change reaches the phone app or the remote page's
flows; the desktop page's home screen gained a line).

