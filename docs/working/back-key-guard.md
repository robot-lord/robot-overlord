**Status:** in progress

# Back-key guard and Option-character fallback

Branch `back-key-guard` (1.25.1).

## Why

- If `[tmux] back` ends up unbound, the user is stuck inside an agent
  session with no way back to the list. The user's decision: treat it as a
  startup error when detectable, telling them to set a key. The overlord
  key only warns (the list opens the overlord too).
- macOS Terminal.app and iTerm2 type `∂` for ⌥d unless Option sends Meta,
  so the back key silently fails there. Approved addition: bind the
  Option characters too.

## What was done

- `core/src/nav_keys.rs`: pure classification (`issues`): back off (`""`),
  back shared with a later rlord key, a key `bind_nav_keys` refused (root
  binding, server prefix), the imported profile's prefix (when sessions get
  the profile). Messages name the key, the cause, the config path and a
  free key (`suggest`).
- `rlord` (TUI start, `crates/rlord/src/main.rs`): outside tmux, refuses
  before exec'ing tmux for what config alone shows; inside rlord's tmux,
  after binding, prints the message, waits for Enter, exits. Overlord
  warnings go to the list's status line at start.
- Daemon: `bind_nav_keys` → `nav_problems`: logs (error for back, warn for
  overlord), pushes a `notice` UI command when the set changes; returned
  as `nav_problems` from `config.reload` and `tmux.reload` (printed by
  `rlord tmux import`). `rlord tmux bind` prints them.
- Key screen: `back` is no longer optional (no `x` to turn it off).
- `set_hint_bar`: no hints no longer removes rlord's own bar; it keeps its
  left side.
- Option fallback: `keys::option_fallback` (one table), bound by
  `tmux::bind_nav_keys` beside each `M-` key (root + profile table, with
  `--option-char`), skipped over a user's binding, unbound with the key.
  Overlay maps the characters itself (`keys::from_option_char`). First
  press → `keys.option_char` → one-time notice (kv
  `option_char_notice`). `[tmux] option_chars = false` turns it off.
- Daemon tests no longer bind nav keys on a real tmux server
  (`cfg!(test)` guard in `Daemon::bind_nav_keys`).

## Owed

- Non-US keyboard layouts: their Option characters differ; not covered.
- The fallback takes characters some users type (ø, å, ß, ç, µ…) in agent
  panes and in the overlay's input box. `option_chars = false` is the
  escape hatch; a smarter default (detect layout, or only bind after the
  first `∂`-style miss) is open.
- The overlay doesn't report fallback presses (no one-time notice from
  there; the tmux bindings' presses do).
- Per-session profile overrides (`rlord tmux profile on` with
  `[tmux] profile = false`) aren't checked against the back key.
- The profile-prefix check inside rlord's tmux uses the TUI process's
  `RLORD_TMUX_PROFILE`, which may differ from the daemon's
  (`tmux.profile_mode`); the daemon's own check uses its value.
- A `back` that breaks while running (config reload, re-import) only gets a
  status-line notice and a log error, not a blocking screen.
- The fallback keypress path itself (a real ⌥d in Terminal.app reaching a
  `∂` binding) was only checked by binding/listing on a scratch server, not
  with a live terminal.
- `cargo xtask ui-shots` not run for the start-up error: it's plain text on
  stderr before the TUI starts, not a TUI screen.
