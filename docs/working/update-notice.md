**Status:** in progress

# Update notice where the user is

Branch `update-notice` (1.28.0, a feature).

## Field report

The "new version available" notice shipped (1.2x), but the user, who works
all day inside agent sessions and the overlord on a work Mac, never saw it
across days of releases. The notice was only in the list header's top-right
corner, muted, and dropped when there was no room. Possible silent failure
under launchd too: a failed check logged at debug only.

## Plan

1. A short `↑ X.Y.Z` (plus the update command when the client is wide) on
   every agent session's bar and the overlord's, from two global tmux
   options the bar thread (`daemon/src/bar.rs`) keeps current in its
   existing batch; the formats live in `tmux_bar`. The header notice in
   the accent colour, shortened to `↑ X.Y.Z` before it is left out.
2. Failures: `update_check:last_error` / `last_try` in kv, a warn at most
   once a day (`update_check:warned_at`), the gh and curl errors (redacted:
   no credentials in a proxy URL, no tokens). `update.check` RPC and
   `rlord update --check`.
3. Cadence 4 h (`releases::INTERVAL_MS`), failures retried at the hourly
   wake.
4. `gh` also looked for in /opt/homebrew/bin, /usr/local/bin (launchd's
   PATH is the one baked into the plist at install). Proxy vars: curl and
   gh read them from the env; a launchd daemon doesn't inherit the
   shell's: docs say how to set them.
5. overlord.md: no change unless an MCP tool shows update status.
6. Docs, 1.28.0.

Added on the same branch (user requests):

7. Entering a session from the list (Enter after `/`, a digit, a click,
   a recovery: all go through `App::attach`) clears the search, and the
   session entered stays selected for the return.
8. Session descriptions are a short paragraph (what it's doing now, where
   it stands, what's next or blocked), not one line: guidance in
   `tidy.md`, `overlord.md`, the MCP schemas. The details pane wraps it;
   one-line places clip it to its first line/sentence.
9. Descriptions are drawn in a blue (`theme::desc`), not yellow (read as
   a warning).

## Decisions

- Search clear: the whole search string is cleared, typed filters
  (`tag:`, `status:`, a view the overlord set) included, since the code
  keeps them as one string (`App::filter`) and the search box shows them
  together. Tab, sort, group and the archived view stay.

## Progress

## Owed
