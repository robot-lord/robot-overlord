**Status:** in progress

# Your tmux keys, rlord's look (`[tmux] profile = "keys"`)

Branch `tmux-keys-profile` (1.25.0). The user wants agent sessions to get
their imported tmux keys but rlord's default look.

## Decisions

- `[tmux] profile` takes `true` (whole profile, as before), `false` (off)
  or `"keys"` (keys only). Old bool configs read unchanged
  (`config::ProfileMode`, custom serde).
- Keys only = everything in the imported session/window files except the
  look. The split is a small deny-list by option name
  (`tmux_profile::is_look`): `status*` (but not `status-keys`),
  `window-status-*`, `message-*`, `pane-border-*`, `pane-scrollbars*`,
  `popup-*`, `menu-*`, `clock-mode-*`, anything ending `-style`, `-format`,
  `-colour`, `-colours`, and `fill-character`. Kept: prefix/prefix2,
  key-table, every binding, mode-keys, mouse, history-limit, base-index,
  renumber-windows, status-keys, display-time, aggressive-resize, and the
  rest.
- The filtered files (`tmux.user.{session,window}.keys.conf`) are derived
  when applied (`tmux_profile::keys_paths`), not at import: an existing
  import works in keys mode without a re-run.
- Per-session on/off is unchanged; "on" means keys only when the config
  says `"keys"`. An explicit "on" with `profile = false` is the whole
  profile.
- The overlord keeps "keys only, always": it now goes through the same
  `set_profile(Keys)` path (so it also gets the behaviour options, e.g.
  mouse, history-limit). `set_profile_keys` is gone.
- "Fully rlord default" in keys mode: the user's light/dark theme hooks
  moved at import to `tmux.user.theme.conf`, sourced by the server config
  only with the whole profile. On a running server the daemon switches
  them in `profile::sync_all` (`tmux::set_profile_theme`): off unsets the
  hooks at index 0, the four themed window options, then re-reads
  `tmux.local.conf`. Anything else a hook command set stays until
  `rlord reset --hard`. Rlord's own hooks at index 90 are untouched.
- `RLORD_TMUX_PROFILE` accepts `keys`. `write_conf` honours it from its
  own process env (so a fresh server from `RLORD_TMUX_PROFILE=keys rlord`
  starts without the theme); the daemon's runtime switch uses the value
  the `rlord` reported, and wins after the next sync.
- The theme hooks follow the effective mode, not per-session choices
  (they're server-wide).

## Known gaps / owed

- Imports made before 1.25.0 still carry the theme hooks in
  `tmux.user.conf` (always sourced), so keys mode shows the user's pane
  colours until they re-run `rlord tmux import`. No migration code
  (project rule: only the user's own installs).
- Live check owed: switch `[tmux] profile` between `true`/`"keys"`/`false`
  on a real install with a re-imported profile and confirm the bar, the
  keys and the pane colours.
- Gated tmux test (`RLORD_TMUX_TESTS=1`) needs a controlling tty: under an
  agent without one, run it via `script -q /dev/null cargo test …`
  (respawn-pane otherwise fails with "fork failed: Device not configured").

## Also on this branch

- Agent bar band startup pick (`@rlord-bar-style` from the system
  appearance at server load), since the theme hooks don't fire on the
  terminal's first report. Linux: picks only when GNOME's `color-scheme`
  says `prefer-dark`/`prefer-light`; otherwise the bar stays plain (a dark
  band on a light terminal would be worse than none).
- `cargo xtask ui-shots`: vhs shots of the demo (list, attached session,
  overlord overlay) in Tango Dark and Tango Light, on one page with the
  images inline. Per theme: `theme = "rlord-dark|light"` in the demo's
  config + `rlord reset`, and the band via rlord's own hook
  (`set-hook -gR client-<kind>-theme` on the demo server), so the band
  colours stay in one place without xtask depending on rlord-core.
- Demo: a tmux socket per demo dir (`rlord-demo-<dir name>`, in env.sh);
  demo.sh stops an earlier demo set up in the same dir. The stand-in
  `claude` answers `auth status` at once (it used to run as a session and
  outlive the demo's daemon).
- CLAUDE.md: run `cargo xtask ui-shots` and publish the page after a
  visible change.

- Agent bar redesign (approved from mockups): marker, name chip, status
  left; key chips right; three tints (`[tmux] bar_tint = "mix"|"iris"|
  "teal"|"slate"`, mix by a djb2 hash of the session id). The band's flag
  is now `@rlord-theme` (`dark`/`light`, unset: plain) in place of
  `@rlord-bar-style`; each session carries its dark/light/plain rendering
  as session options (`core::tmux_bar`). The daemon's `bar.rs` thread
  pushes `@rlord-name` and `@rlord-status` (the list's shown status,
  background work included) on change notifications plus a 10 s fallback,
  one tmux call per changed session. Status glyphs moved to
  `Status::glyph` (core), shared with the TUI; the agents' bar colours sit
  next to their markers (`install::TOOLS`, `bar_colour`).
- ui-shots: three session shots per theme (Claude/iris, Codex/teal,
  OpenCode/slate), each tint set through the config + `rlord reset`.

- Review round 1 (PR #105): the theme hooks load while any live agent
  session gets the whole profile (mode, or a session's own "on");
  unknown `RLORD_TMUX_PROFILE` values count as unset everywhere
  (`tmux_profile::ENV_VALUES`); turning a profile off unsets only the
  options its files named when it went on (`@rlord_profile_set` /
  `@rlord_profile_wset`), never rlord's own (the overlord's
  `window-size`); the bar thread sleeps on a condvar woken by
  `Daemon::changed` (100 ms coalesce, 10 s fallback), computes only
  `annotate_shown`, and guards pushes with a per-session epoch so a
  `forget` can't be undone; `set_hint_bar` writes the stored status only
  where the session has none (`set-option -o`).

- Review round 2: imports write theme hooks at `[0]`, and loading them
  at run time re-applies rlord's `[90]` hooks (`tmux.hooks.conf`, also
  sourced by the server config); Off/Keys to Full unsets rlord's bar
  first (`tmux_bar::BAR_OPTIONS`); a session with no tracking record
  (marked by an older rlord) is turned off the old broad way; the
  daemon's `RLORD_TMUX_PROFILE` (`tmux::use_profile_env`) decides the
  config it writes; `appearance_shell_checks` honours `RLORD_APPEARANCE`
  and shares its shell strings; the overlord gets only key table,
  prefix, prefix2 and mode-keys (`tmux::set_overlord_keys`); the bar
  thread skips sessions on the whole profile and `forget` runs only when
  rlord's bar was rebuilt; one `themes::stable_hash`; demo sockets named
  by a hash of the dir's path, and a rerun in the same dir wipes the
  demo's own folders; the gated test uses a thread-local data dir
  (`paths::with_test_data_dir`) instead of setting `XDG_DATA_HOME`.

## Owed

- `ui-shots` on Linux is untested (vhs, fonts).
- With no rlord keys bound (`back` and `overlord` both ""), agent sessions
  still get no bar at all, as before; now that the bar carries the name and
  status, the user may want it shown anyway. Needs their call.
- Hint key labels aren't `#`-escaped on the bar (a key like `M-#` would
  misdraw); names are (`tmux_bar::name_value`).
- Live check on a real install: the bar's status follows a session through
  working, needs you, your turn and background work; a rename shows on the
  bar.
