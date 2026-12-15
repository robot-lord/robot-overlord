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
- **Inode reuse.** `tmux::server_identity` tells a new tmux server by
  its socket file's device and inode; a filesystem that reuses inodes at
  once (ext4 can) may give a new server the old one's, and the notice
  would then wait for the next change. Add the server's pid or start
  time (one tmux call, only when the inode is seen again after a gap).
- **Two notice caches.** `Daemon::update_notice` keeps the notice and
  `bar.rs`'s `State::update` keeps what was pushed; fold them into one.
- **Spawns in `set_hint_bar`.** A whole-profile bar reads
  `status-right-length` and `@rlord-right-added` with two more
  `show-options` per session; read them in `tmux::session_now`'s one
  listing instead.
- **Duplicated helpers.** `update_check::should_warn` is shaped like
  `releases::due`; `releases::first_words` like `transcript::clip`;
  `update_check::check_here` repeats `check_now_with`'s report. Share
  them.
- **The command on the bar** shows only on a client at least 150
  columns wide (`tmux_bar::UPDATE_CMD_WIDTH`), a guess at where the left
  side (name, status) and the keys still fit; tune it if it crowds or is
  missing on common widths.

### From the final review pass (PR #112 at d1e70d6)

- Before tmux has answered `#{socket_path}` (no rlord server yet, e.g.
  right after a launchd start), the notice is due every bar pass, so a
  failed batch plus bisect spawns about 3 tmux processes every 10 s. Back
  off while no server answers.
- `base_filter` is cleared only by esc: a view query deleted with
  backspace comes back on entering a session.
- Design: three layers of notice state (the `Daemon` cache, `bar.rs`
  `State`, `KNOWN_SOCKET`/`server_identity`). Simpler: set the two
  global options wherever rlord's tmux server is first set up, or append
  them to any non-empty batch.
