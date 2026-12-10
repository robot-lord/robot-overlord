**Status:** in progress

# Back-key guard and Option-character fallback

Branch `back-key-guard`, PR #106 (1.26.0).

## Why

- If `[tmux] back` ends up unbound, the user is stuck inside an agent
  session with no way back to the list. The user's decision: treat it as a
  startup error when detectable, telling them to set a key. The overlord
  key only warns (the list opens the overlord too).
- macOS Terminal.app and iTerm2 type `∂` for ⌥d unless Option sends Meta,
  so the back key silently fails there. Approved addition: bind the
  Option characters too.

## What was done

- `core/src/nav_keys.rs`: `bind_and_check`, the one check shared by the
  TUI's start, `rlord tmux bind` and the daemon. `issues` classifies: back
  off (`""`), a list-style spelling tmux rejects (`alt-d`), back shared
  with a later rlord key, a key `bind_nav_keys` refused (root binding,
  server prefix) or tmux rejected, the imported profile's prefix (when
  sessions get the profile). Messages name the key, the cause, the config
  path and a free key: never busy (rlord's keys, prefixes, every root
  binding on the server), none named when none is free.
- `rlord` (TUI start, `crates/rlord/src/main.rs`): outside tmux, refuses
  before exec'ing tmux for what config alone shows; inside rlord's tmux,
  after binding, prints the message, waits for Enter, exits. Overlord
  warnings go to the list's status line at start.
- Daemon: `bind_nav_keys` → `nav_problems`: logs once per change (error
  for back, warn for the rest), sends a `notice` UI command to a list that
  is up when the set changes (marked said only then, never parked), and a
  clearing notice once fixed; returned as `nav_problems` from
  `config.reload` and `tmux.reload` (printed by `rlord tmux import`).
- `tmux::bind_nav_keys`: a key tmux rejects is reported (`rejected`), not
  an abort; Err only without a server. Fallbacks never over a primary key
  or another rlord key; a failed fallback is logged and skipped; wanted
  keys and fallbacks stay bound (only stale ones are unbound).
- Key screen: `back` is no longer optional (no `x` to turn it off).
- `set_hint_bar`: no hints no longer removes rlord's own bar; it keeps its
  left side.
- Option fallback: `keys::option_fallback` (one table), bound by
  `tmux::bind_nav_keys` beside each `M-` key (root + profile table, with
  `--option-char`). `[tmux] option_chars = "auto"` (default): on only
  while the keyboard layout is U.S./ABC (`keys::us_layout`, `defaults
  read com.apple.HIToolbox AppleSelectedInputSources`, unknown = off);
  `true`/`false` force it. Overlay maps the characters only when it's on.
  First press: `rlord nav` checks the server flag `@rlord-option-notice`,
  then `keys.option_char` (kv `option_char_notice`), shows the hint on the
  pressing terminal (`display-message -d 15000`), then marks it.
- Review round 2: keys compare however spelled (`keys::same_key`, one
  helper); with no `home` key bound, the earlier `home` binding is kept
  and `config.reload`/`tmux.reload` return the error (`refuse_blocked`);
  fallbacks skip the user's `rlord-user` bindings too; `bind_nav_keys`
  returns the root keys (`NavBind`), no second `list-keys`; `rlord tmux
  bind` marks skipped/rejected keys and fails without a server; the
  overlay gets `--option-chars` from the daemon (no `defaults read` per
  open).
- Daemon tests no longer bind nav keys on a real tmux server
  (`cfg!(test)` guard in `Daemon::bind_nav_keys`).

## Owed

- Non-US keyboard layouts get no fallback (by design, "auto"); their own
  Option characters aren't mapped.
- The layout is read once per process: switching layout while the daemon
  runs isn't followed until it restarts.
- With the fallback on, ∂, ø and the rest can't be typed in agent panes
  or the overlay's input box (US/ABC users rarely do; `false` turns it off).
- The overlay doesn't report fallback presses (no one-time notice from
  there; the tmux bindings' presses do).
- The one-time hint is a 15 s status-line message: long text can be cut
  off on a narrow terminal.
- Per-session profile overrides (`rlord tmux profile on` with
  `[tmux] profile = false`) aren't checked against the back key.
- The profile-prefix check inside rlord's tmux uses the TUI process's
  `RLORD_TMUX_PROFILE`, which may differ from the daemon's
  (`tmux.profile_mode`); the daemon's own check uses its value.
- A `back` that breaks while running (config reload, re-import) only gets a
  status-line notice, a log error and an error to the reload's caller, not
  a blocking screen. The earlier `home` binding is kept only when no new
  one gets bound: a new back key that binds but is dead in profile
  sessions (the profile's prefix) replaces it.
- Up-front syntax checking catches only list-style spellings (`alt-`,
  `ctrl-`, `meta-`, `shift-`); other bad keys are caught when tmux rejects
  them (inside rlord's tmux, not before exec).
- The fallback keypress path itself (a real ⌥d in Terminal.app reaching a
  `∂` binding) was only checked by binding/listing on a scratch server, not
  with a live terminal.
- `cargo xtask ui-shots` not run for the start-up error: it's plain text on
  stderr before the TUI starts, not a TUI screen.
- The start-up overlord warning (main.rs, `rlord_tui::run`'s notice) isn't
  cleared once fixed.
- A partial `bind_nav` failure (root bound, profile table not) leaves a
  stale root binding.
- `TmuxKeys::switch_overlap` still compares with `key_norm`; it should use
  `keys::same_key`.
- `nav_keys` repeats the key lists of `TmuxKeys::bindings()` (`issues`,
  `busy`).
- `rlord tmux bind` gives no fix hint for a skipped `next`/`prev`.
- tmux's `display-message -c` succeeds for a client that has gone, so the
  one-time Option hint can be marked shown without being seen.

## Owed after review round 4 (merged with these open)
- tmux.rs:1768: the kept-home guard fails when a later rlord key takes the old home key itself (back = next = M-d on reload). The ∂ fallback still goes home; the next start refuses.
- lib.rs:1727: a new back key swallowed by the profile prefix replaces the old binding. The reload error no longer claims the old key is kept.
- nav_keys.rs:308: a live `back = "alt-d"` suggests M-q instead of the respelled M-d (the rejected spelling counts as busy).
- lib.rs:349: nav_problems' `said` isn't reset when the list goes away, so a problem that recurs isn't re-sent to a new list.
- keyscreen.rs:322: save_key shows "saved" even when config.reload refused for a blocked back key.
- main.rs:1596: tmux_import tells refusals apart by the "daemon error:" prefix. It should read `back_blocked` instead.
- tmux.rs:1756: per-launch tmux spawns for fallbacks. Batch the bind-key calls with `;`.
- nav_keys.rs:333: `clip` duplicates `agents::transcript::clip`.

## Final review (after round 4)
Fixed before merge: rlord's own bindings recognised whatever the binary path's quoting (`tmux::is_rlord_nav`); "auto" reads `AppleEnabledInputSources` (every layout turned on), not only the active one.
Owed:
- daemon lib.rs:1169: check the new config with `nav_keys::issues` before swapping it in on reload, and refuse a blocked one. That removes the kept-home heuristic and its holes.
- tmux.rs:1693: `prefix2` isn't checked against the back key (key_env does check it).
- nav_keys.rs:280: every bind_nav_keys error is read as "no server". A late error (the status-click bind) drops the conflicts.
- main.rs:652: skipped next/prev keys are no longer printed at start.
- `client_termtype_of` / `display_message_for` duplicate the existing helpers.
- The layout is read once per process; the TUI and daemon may read it at different times.

## Final review 2 (merged with these open)
Fixed: `is_rlord_nav` now matches only the binary name right before ` nav ` (bare or quoted), so a user command that just mentions rlord and nav isn't taken for rlord's.
Owed:
- tmux.rs:1714: `prefix2` isn't checked against the back key. This can strand the user; next up.
- keys.rs:757: the layout is cached per process, so a long-running daemon misses a newly added layout.
- Mark rlord's bindings explicitly (`bind-key -N rlord-nav`) instead of matching command text.
- refuse_blocked: always return Ok with `back_blocked`, and drop `allow_blocked` and the "daemon error:" matching.
- main.rs:644: the profile check inside tmux reads the TUI's env, not the daemon's mode.
