**Status:** in progress

# Your tmux keys, rlord's look (`[tmux] profile = "keys"`)

Branch `tmux-keys-profile` (1.25.0, PR #105). The user wants agent
sessions to get their imported tmux keys but rlord's default look. The
branch also redesigns rlord's agent session bar.

## Decisions

### Keys only

- `[tmux] profile` takes `true` (whole profile, as before), `false` (off)
  or `"keys"` (keys only). Old bool configs read unchanged
  (`config::ProfileMode`, custom serde).
- Keys only = everything in the imported session/window files except the
  look. The split is a small deny-list by option name
  (`tmux_profile::is_look`): `status*`, `window-status-*`, `message-*`,
  `pane-border-*`, `pane-scrollbars*`, `popup-*`, `menu-*`,
  `clock-mode-*`, anything ending `-style`, `-format`, `-colour`,
  `-colours`, and `fill-character`; minus a behaviour list checked
  against tmux 3.8's option table (`status-keys`,
  `automatic-rename-format`, `extended-keys-format`, the cursor styles,
  `message-limit`). Kept: prefix/prefix2, key-table, every binding,
  mode-keys, mouse, history-limit, base-index, and the rest.
- The filtered files (`tmux.user.{session,window}.keys.conf`, and the
  overlord's `.overlord.conf`) are derived when applied
  (`tmux_profile::keys_paths` / `overlord_paths`), not at import: an
  existing import works without a re-run.
- Per-session on/off is unchanged; "on" means keys only when the config
  says `"keys"`. An explicit "on" with `profile = false` is the whole
  profile.
- The overlord gets the narrowest part whenever agent sessions get any of
  the profile: key table, prefix, prefix2 and mode-keys only
  (`tmux::set_overlord_keys`, no behaviour options, no new-window hook).
- Turning a profile on records the options its files set
  (`@rlord_profile_set` / `@rlord_profile_wset`, and the mark, before
  anything is sourced); off unsets exactly those, never rlord's own
  options (the overlord's `window-size`). A session marked by an older
  rlord (no record) is turned off the old broad way. Turning the whole
  profile on first unsets rlord's bar (`tmux_bar::BAR_OPTIONS`).
- The user's light/dark theme hooks moved at import to
  `tmux.user.theme.conf` (written at index 0), loaded only while some live
  agent session gets the whole profile (the mode, or a session's own
  "on"). On a running server the daemon switches them
  (`tmux::set_profile_theme`): on re-applies rlord's own `[90]` hooks
  after (`tmux.hooks.conf`; older imports set theirs without an index);
  off unsets index 0 and the themed window options, then re-reads
  `tmux.local.conf`. Anything else a hook command set stays until
  `rlord reset --hard`.
- `RLORD_TMUX_PROFILE` accepts `default`, `keys`, `imported`; anything
  else counts as unset (`tmux_profile::ENV_VALUES`). The config the daemon
  writes follows the value the `rlord` opening the list reported
  (`tmux::use_profile_env`); the CLI's own `write_conf` uses its env.

### The agent session bar

- Approved from mockups: marker, name chip, status left; key chips
  right; three tints (`[tmux] bar_tint = "mix"|"iris"|"teal"|"slate"`,
  mix by `themes::stable_hash` of the session id, shared with the list's
  tag colours).
- The band's flag is `@rlord-theme` (`dark`/`light`, unset: plain), set
  by rlord's theme hooks and the startup pick (`@rlord-bar-pick` marks a
  pick; `RLORD_APPEARANCE` fixes it). Each session carries its
  dark/light/plain rendering as session options (`core::tmux_bar`).
- The daemon's `bar.rs` thread pushes `@rlord-name` and `@rlord-status`
  (the list's shown status, background work included; stopped sessions
  whose tmux session is still up too) on change notifications (condvar,
  100 ms coalesce) plus a 10 s fallback, one tmux call per changed
  session, guarded by a per-session epoch against `forget`. Sessions on
  the whole profile are skipped. `set_hint_bar` writes the stored status
  only where none is set.
- Status glyphs live in `Status::glyph` (core), shared with the TUI; the
  agents' bar colours sit next to their markers (`install::TOOLS`,
  `bar_colour`).

### Also on this branch

- `cargo xtask ui-shots`: vhs shots of the demo (list, three agent
  sessions in three tints, overlord overlay) in Tango Dark and Tango
  Light, on one page with the images inline. Per theme: the demo's
  config + `rlord reset`, and the band via rlord's own hook
  (`set-hook -gR client-<kind>-theme` on the demo server).
- Demo: its tmux socket is `rlord-demo-<cksum of the dir's path>` (in
  env.sh); setting up again in the same dir stops the old demo and wipes
  its own folders (only when env.sh names that dir). The stand-in
  `claude` answers `auth status` at once.
- CLAUDE.md: run `cargo xtask ui-shots` and publish the page after a
  visible change.

## Owed

- `ui-shots` on Linux is untested (vhs, fonts).
- With no rlord keys bound (`back` and `overlord` both ""), agent sessions
  still get no bar at all, as before; now that the bar carries the name and
  status, the user may want it shown anyway. Needs their call.
- Hint key labels aren't `#`-escaped on the bar (a key like `M-#` would
  misdraw); names are (`tmux_bar::name_value`).
- `sync_theme` runs only from `sync_all` and `tmux.profile`: when the set
  of sessions on the whole profile changes through `sync_ref` or a stop
  or archive, the user's theme hooks linger until the next `sync_all`.
- `apply_profile` relies on its callers turning a profile off before
  switching between Full and Keys (`profile::sync` does).
- demo.sh's ownership check, wipe and socket hash have real logic: move
  them into xtask (shared with `screenshots.rs`'s `Demo`), per CLAUDE.md's
  shell rule, keeping demo.sh a thin wrapper.
- Imports made before 1.25.0 carry the theme hooks in `tmux.user.conf`
  (always sourced), so keys mode shows the user's pane colours until they
  re-run `rlord tmux import`. No migration code.
- Live checks on a real install: switch `[tmux] profile` between
  `true`/`"keys"`/`false` with a re-imported profile and confirm the bar,
  the keys and the pane colours; the bar's status follows a session
  through working, needs you, your turn, background work and stopped; a
  rename shows on the bar.
- Gated tmux test (`RLORD_TMUX_TESTS=1`) needs a controlling tty: under an
  agent without one, run it via `script -q /dev/null cargo test …`.

From review round 4 (not blocking, merged as is):

- `sync_theme` also doesn't run when a session set to the whole profile starts through `sync_ref` (config `profile = false`), and `any_full` counts only running sessions, not stopped ones whose tmux session is still up.
- The bar thread runs `tmux list-sessions` on most passes (stopped sessions keep `tmux_session`); filter on panes rlord tracks, or look again only when the session list changes.
- `any_full` recomputes `mode(cfg)` and `exists()` per session; use `wanted_in` as `bar::pass` does.
- `tmux_profile::derived(…, not_look)` duplicates `keys_only` (tests cover only `keys_only`).
- `PROFILE_ENV` mirrors `cfg.tmux.profile_env` by hand at two call sites; pass the env into `write_conf`/`source_conf` instead. The "keys" case in `profile_off`'s older-session branch is dead.
- `cargo xtask ui-shots` on tmux older than 3.6: `set-hook -R` does nothing, so both themes get the band of the host's appearance.
