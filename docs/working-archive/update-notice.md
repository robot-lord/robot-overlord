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
- **Whole-profile bars set up before 1.28.0** keep their old
  `status-right-length`: rlord adds room for the notice only when it
  first puts its keys in the user's bar. A long notice may clip the
  user's own right side until the profile is applied again (`rlord tmux
  import`, or turning it off and on).
- **The command on the bar** shows only on a client at least 150
  columns wide (`tmux_bar::UPDATE_CMD_WIDTH`), a guess at where the left
  side (name, status) and the keys still fit; tune it if it crowds or is
  missing on common widths.
