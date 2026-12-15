**Status:** in progress

# List dividers

Branch `list-dividers` (1.30.0; PR #113 on another branch claims 1.29.0).
No PR yet: the user reviews the look (light and dark shots) first.

## The request

In the session list, a soft but obvious divider (a dashed line) at a
breakpoint. The main case: the list sorted by last message, a divider at
24 h ago, so recent work stands apart from the rest of a long list.
Configurable by the user and by the overlord. Only sorts with a clear
breakpoint get one: the time sorts (look back from now).

## Design

- **Sorts.** The four time sorts get dividers: last message (`Activity`,
  the default), last prompt (`User`), status change (`State`), created
  (`Created`). Name and Usage get none.
  - Possible later: a Usage breakpoint on context % (e.g. a line at 80 %
    full) when the Usage column shows context. Not built.
- **Placement** (`rlord_core::dividers::place`, pure). A divider sits
  between the last row newer than the threshold and the first older one
  ("older" is strictly older: a row exactly at the threshold is on the
  newer side). Only rows in the sorted part count: the overlord's row and
  pinned rows sit above the sort and never take or split a divider; a row
  with no time is skipped. A threshold whose rows are all on one side
  shows nothing (decided: hidden, not drawn at the top or bottom; a line
  with nothing on one side says nothing). Several thresholds per sort: one
  divider each; two that fall in the same gap show one, the larger
  (newest first) or the smaller (reversed), the one that says more about
  the rows below it.
- **Reversed sort** (oldest first): the same gaps, labelled for the rows
  below: "newer than 24 hours".
- **Label.** `╌╌╌ older than 24 hours ╌╌╌…` across the list's width, in
  the theme's new `divider` colour (dashes) with the label in `muted`.
  The unit is the one the user wrote (`7d` → "7 days", `1w` → "1 week").
- **Rendering.** Not a row: the row above it gets a one-line bottom
  margin (as the overlord's row does) and the divider is painted into that
  gap after the table. So j/k, digits, row numbers and the row count are
  unchanged; the mouse rows account for the gap.
- **Config.** `[list.dividers]`: `enabled = true`, `activity = ["24h"]`
  (the default), `user = []`, `state = []`, `created = []`. Durations:
  `30m`, `4h`, `24h`, `3d`, `1w` (also `min`, `hours`, `days`, `weeks`
  spelled out; stored as written in the short form). No duration parser
  existed in config; `rlord_core::dividers::Threshold` is it. A bad value
  fails config.toml's load like any other bad value.
- **Saving.** One daemon method, `list.dividers {sort?, thresholds?,
  enabled?}`, used by both the TUI's dialog and the overlord's tool: it
  edits `[list.dividers]` with toml_edit (the rest of the file as the user
  wrote it, as the key screen's saves do), checks the result loads, swaps
  the daemon's config, and pushes `{cmd: "list_dividers"}` to every TUI
  (not parked for a TUI that isn't up: it reads config.toml when it
  starts). Without changes it answers what is set.
- **Settings dialog** (`tui/src/dividers.rs`). Opened by the `-` key
  (`[keys] dividers`, a plain key), by right-clicking a divider, by the
  toolbar's `┄ 24h` element (next to the sort), and by `:dividers` in the
  launcher. One row for the on/off switch, one per time sort with its
  thresholds as chips; the current sort's row is marked and focused on
  open. Add from presets (1h, 4h, 24h, 3d, 1w) or type one; remove with
  x/del or the chip's ×. Each change is saved at once (no overlord turn:
  rlord's own config, the user said direct is fine). Esc or a click
  outside closes.
- **Overlord.** `set_list_dividers {sort?, thresholds?, enabled?}`; the
  current setting also shows in `get_ui_state` (`list_dividers`). Hidden
  from worker sessions (`WORKER_HIDDEN`): it changes the user's own list,
  not a session's business.

## Progress

- [ ] core: thresholds, config section, placement, template, key
- [ ] theme token in every theme
- [ ] daemon method, MCP tool, classification, overlord.md
- [ ] TUI: dividers in the list, toolbar element, dialog, mouse, live push
- [ ] docs: guide, architecture
- [ ] ui-shots: divider list, dialog, header element, light and dark
- [ ] tests, fmt, clippy

## Open questions for the user

(Filled in as they come up.)
