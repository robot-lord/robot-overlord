**Status:** shipped (1.28.0); residue of `docs/working/update-notice.md`

# Update notice where the user is: what's still owed

What shipped is in `docs/architecture.md` ("The update check", "The
agent session bar") and `docs/guide.md` ("Updating", "rlord's tmux",
the details card, jumping and search). Same branch: entering a session
clears the list's search; descriptions are a short paragraph, wrapped in
the details pane, in the theme's `desc` blue.

## Owed

- **Live check on the work Mac.** Why the notice never showed there was
  not reproduced. After updating to 1.28.0, run `rlord update --check`
  there: if it fails, the error says whether it is gh (not found, not
  logged in), curl (DNS, proxy, TLS interception) or the API (rate
  limit). A proxy needs the launchd plist's `EnvironmentVariables` or
  `launchctl setenv` (the guide's "Updating"); rlord's install scripts
  were left alone (no install migrations).
- **One writer of `@rlord-update`.** Both `bar.rs` and the overlord's
  path in `profile.rs` (`Work`) set it; make `bar.rs` the only writer
  (the overlord's sync would `bar::forget`-style ask for a push).
- **Duplicated helpers.** `update_check::should_warn` is shaped like
  `releases::due`; `releases::first_words` like `transcript::clip`;
  `update_check::check_here` repeats `check_now_with`'s report. Share
  them.
- **The command on the bar** shows only on a client at least 150
  columns wide (`tmux_bar::UPDATE_CMD_WIDTH`), a guess at where the left
  side (name, status) and the keys still fit; tune it if it crowds or is
  missing on common widths.
