**Status:** in progress

# Daemon start lag, overlord-open lag, reset race

Branch `daemon-start-lag` (1.26.1, a fix).

## Field report (1.26.0, the user's work Mac)

- `rlord reset` failed: "another rlord daemon holds the lock but isn't
  answering". A successor daemon took the instance lock 0.24 s after the
  old one exited, then spent about 37 s before binding its socket.
  `reset`'s own daemon lost the lock race, and `wait_for_new` gave the
  lock holder only `LOCK_HOLDER_GRACE` (3 s).
- Opening the overlord lags 1-2 s.
- Likely 20-40 live sessions, `[tmux] profile = "keys"` or imported.

## Measured cause

Scratch rlord: 35 stand-in sessions plus the overlord, `profile = "keys"`
with an imported profile, macOS, tmux 3.8. The scripts live in the
session scratchpad (not committed): a counting `tmux` wrapper first on
the daemon's PATH, optionally sleeping 70 ms before exec to stand in for
a slow process spawn.

Every tmux command is its own `tmux` process. 1.26.0's startup ran about
14 per live session before binding the socket (`sync_tmux_names`:
has-session, list-panes, 2 set-option; `reconcile`: has-session;
`profile::sync_all`: has-session, show-options, 2 list-keys for the bar's
hints, the bar's set-option, list-panes, rename-window, set-option): 487
tmux calls before the socket. A spawn here costs 3-7 ms (1.35 s to the
socket); at 70 ms, what the field's 37 s implies (plausible on a managed
Mac with endpoint security), the same calls take 41.6 s. Reproduced:
37-42 s. Opening the overlord is the same at a smaller scale (about 30
spawns), and `rlord reset` worse (783 calls: `sync_all(refresh)` turned
every profile off and on, about 21 calls a session).

## Results (scratch setup above)

| | 1.26.0 | now |
| --- | --- | --- |
| lock to socket answering | 1.35 s; 41.6 s at 70 ms/spawn | 0.06 s (either) |
| tmux calls before the socket | 487 | 0 |
| tmux side of starting (after the socket) | n/a | 14 calls: 0.16 s; 1.0 s at 70 ms |
| `rlord nav overlord` | 205 ms, 19 calls; 1.6 s at 70 ms | 50 ms, 4-5 calls; 0.35 s |
| overlay to first frame | 120 ms, 10 calls; 0.87 s at 70 ms | 60 ms, 4 calls; 0.35 s |
| `rlord reset` | 5.0 s, 783 calls; fails at 70 ms ("did not start within 15s") | 0.8 s, ~55 calls; 3.1 s |

## What changed

- `run_daemon` binds the socket after the lock, DB and hook spool;
  `Daemon::startup_tmux` (names, reconcile, keys, profiles and bars) runs
  on a thread after it. Steps timed (`timed`: debug, info over 1 s).
- `tmux::run_batch` (commands joined with `;`, chunked under 12 KB, a
  failed chunk rerun one by one), `tmux::sessions_now`/`session_now` (one
  `list-panes` format for every session), `session_names_checked`.
- `profile::sync`/`sync_all` gather a `Work`: profile changes
  (`tmux::change_profiles`, batched, same commands as `set_profile`; a
  gated test compares them), one batch for own bars, window names and the
  overlord's bar, then the whole-profile bars one by one. A bar whose
  `@rlord-bar-sig` matches and a window already named are skipped.
  `sync_all` reads under the DB lock and runs tmux without it, one at a
  time (`SYNC_ALL`).
- `reconcile`: one `list-sessions`, read before the DB lock is taken;
  tmux failing (not "no server") marks nothing stopped. The sessions that
  look gone are asked again (one more `list-sessions`, outside the lock)
  and marked stopped only if still gone, on the same tmux session, and
  neither created nor changed state since the first look (`still_gone`):
  one a request started meanwhile is left alone. Same for `admin.reset`.
  `sync_tmux_names`: one read before the lock, batched remain-on-exit
  after it (only a legacy session needing a rename runs tmux under it).
  A rename writes the DB only once tmux's rename succeeded; a session not
  in the snapshot is asked of tmux again first.
- `bind_nav_keys`: a key or status click already bound the same is not
  bound again (both tables in one call when it is); presence hooks in one
  call. The bar thread's pushes and the overlord's style are batched.
- Overlord open: the key's client and session in one call; the popup's
  close and open in one call; the server version asked once per process;
  the appearance cached 10 s in the daemon and passed to the overlay
  (`--appearance`); the overlay reads its session (`tmux::shown`) and all
  key tables (`all_bindings`) in two calls.
- Reset race: `daemon.lock` holds the holder's pid and the socket it
  serves (opened without truncating, written right after `flock`).
  `wait_for_new` confirms a holder (`lock_holder`: live `rlord daemon`,
  started before the record was written; start time from `/proc` on
  Linux, `ps -o etime` elsewhere). One serving our socket gets
  `START_TIMEOUT` (said on stderr after 1 s), is respawned after if it
  exits, and otherwise fails with `HolderStuck`. One serving another
  socket is reported (pinged there: running, or not answering) and never
  waited on or stopped. Only a holder that predates the wait can be
  stuck: the daemon this call started (our child, or one the service
  started since) is "still starting after 15s", never signalled (it may be
  replaying the hook spool). A holder that changed to another confirmed
  daemon is starting too; respawns used up report the failed start at
  once. Our own daemon taking the lock and dying while
  starting is said as a failed start, with the log. Pings are bounded
  (1 s). `reset_daemon` stops a stuck holder (SIGTERM, SIGKILL after
  `STOP_TIMEOUT`), each signal only while it is still the holder, serves
  our socket and doesn't answer there (`still_stuck`), and SIGKILLs an old
  daemon that ignores SIGTERM. With a launchd
  or systemd unit (no child of ours to bow out), the wait looks for the
  holder each second and a confirmed one other than the old daemon that
  never answers is `HolderStuck` too (`verdict`, unit-tested; the real
  launchd job is never touched).
- `admin.reset` waits for the start's tmux pass (`wait_started`) before
  its own: never two passes at once.
- The overlord's bar after a light/dark flip (`overlord.style`) asks the
  appearance fresh (`system_is_dark_fresh`, which refreshes the cache);
  the 10 s cache serves only the overlay-open path.
- Tests can't reach the user's server: `tmux::socket_name` resolves
  `rlord` (default or set) to `rlord-test-<pid>` in a test binary
  (`cfg!(test)`, or the exe is cargo's `<crate>-<16 hex>` in `deps/` or
  the build-dir `<hash>/out/`). A test in each crate (core, daemon, tui,
  rlord) fails otherwise. Checked: the whole suite, gated and not, with
  no `RLORD_TMUX_SOCKET` and a logging `tmux` first on PATH: 680 calls,
  all on `rlord-test-*`, none on `rlord` or the default server. The
  fallback is exported into the test process's `RLORD_TMUX_SOCKET` (what
  it spawns inherits it) and its server killed at exit (`atexit`).
- Log: with `XDG_DATA_HOME` set to anything but `~/.local/share`, the
  daemon logs beside that data (`log_place_in`; `cargo xtask dev-daemon`
  mirrors it).
- `change_profiles` logs a session's failure and goes on with the rest;
  each batched command is owned by its session (`run_batch_report`), so a
  failure in what was flushed before a legacy session is never blamed on
  it. A session whose profile didn't go on gets rlord's own bar, not the
  user's with rlord's keys. The whole-profile bar is marked
  (`@rlord-bar-sig`) only once the keys are in it, and never while the
  bar is off.
- The hook spool is moved aside (`hooks.replaying.jsonl`) and removed
  only once its events are applied: a daemon killed mid-replay loses
  nothing (the next start replays it, then newer events).
- `admin.reset` runs `ensure` (fresh folder and launch flags) for every
  overlord that is up, without its tmux pass (`ensure_without_sync`):
  `sync_all` just did that. A stopped overlord stays stopped, as on main.
- A failed batch chunk is halved down to its failing commands
  (`bisect`), not rerun one command at a time.
- A whole-profile bar marked while its status is off (`:status-off`) is
  skipped while it stays off and its inputs are unchanged (`bar_current`).
- With a launchd or systemd unit installed, `log_path` names the file the
  unit logs to (plist `StandardErrorPath`, unit `StandardError=`).
- One appearance read per pass: `sync_all` asks it fresh once and
  restyles the overlords; `reload_config` and `admin.reset` no longer
  restyle after it.

Error texts:

- waiting: `rlord: another rlord daemon (pid N) holds the lock and is
  still starting; waiting for it`
- stuck (any client): `the rlord daemon holding the lock (pid N) started
  but hasn't answered on SOCK within 15s: it looks stuck (`rlord reset`
  stops it and starts a new one; see LOG)`
- reset on stuck: `rlord: the daemon holding the lock (pid N) is stuck;
  stopping it`, then `rlord: SIGTERM to pid N` / `SIGKILL to pid N`
- not an rlord daemon: `another process holds rlord's daemon lock (LOCK)
  but nothing answers on SOCK, and it isn't an rlord daemon that is
  starting; see LOG`
- another socket, answering: `rlord's daemon (pid N) is running on
  THEIRS, not OURS: your XDG_RUNTIME_DIR differs`
- another socket, silent: `rlord's daemon (pid N) holds the lock for
  THEIRS, not OURS (your XDG_RUNTIME_DIR differs), and doesn't answer
  there either; it is left running; see LOG`
- failed start: `the rlord daemon (pid N) took the lock and exited while
  starting, before answering on SOCK; see LOG`
- our own (or a newer) daemon at the deadline: `the daemon (pid N) is
  still starting after 15s; see LOG`

Checked on the scratch setup: a holder SIGSTOPped then continued after
5 s (reset waits, succeeds); one left stopped (reset stops it after 15 s,
SIGKILL, succeeds; `rlord ls` gives the stuck text); an old daemon that
ignores SIGTERM (SIGKILL, succeeds); a non-rlord process holding the lock
(the "not an rlord daemon" text after 3 s); a healthy daemon on another
`XDG_RUNTIME_DIR`, then the same daemon stopped (both reported, never
signalled, still alive after); our daemon dying on an unreadable DB (the
failed-start text at once).

Promoted already: `docs/architecture.md` (the tmux-spawn rule and socket
first, under "Why the daemon fixes the responsiveness problem"; the lock
race under "Failure model"; the log path; the bar thread's batch).

## Owed

- Confirm on the work Mac: after 1.26.1,
  `RUST_LOG=rlord_daemon=debug` shows each start step's time in the log;
  the 70 ms per spawn above is inferred from the field log.
- `ensure_daemon`'s first ping has no timeout: a daemon that accepts but
  never answers (stopped, wedged runtime) hangs every CLI call. A bounded
  ping there would route it through the stuck-holder path.
- A profile file with a line tmux rejects makes each batch chunk with it
  fall back to one call per command: correct, slow on slow spawns.
- A bar option changed by hand isn't repaired while its signature still
  matches: `rlord reset` (refresh) repairs it.
- `rlord reset` waits the full `START_TIMEOUT` before stopping a stuck
  holder.
- `change_profiles` repeats `apply_profile` and `profile_off` (and
  `ProfileFiles::read` their file and option-name logic): have those
  return command lists, and share one `list-panes` with `sessions_now`.
- With 70 ms spawns `rlord reset` is 4.4 s rather than 3.1 s: it now
  waits for the start's pass instead of running beside it.
- The pinned-pane choice (pinned, else first) is written in
  `window_pane_ids`, `parse_now`, `parse_shown` and `change_profiles`:
  one helper.
- `sync_all` repeats `any_full` inline (from its plan, sparing a DB
  read): share it.
- A daemon killed mid-replay replays its spooled events again (at least
  once): a hook event applied twice must stay harmless.
- `sync_tmux_names` still runs tmux under the DB lock for a legacy session
  that needs renaming (`tmux_name_for`'s has-session).

## Final review (fixed before merge, by the main session)
- `began` is taken before the service kick or spawn, with a 2 s margin for whole-second start times, so a daemon this call started never counts as stuck.
- `drain_spool` never fails startup: a spool it can't move or read is logged and left, and non-UTF-8 bytes are read lossily.
- A holder running far longer than START_TIMEOUT gets only the 3 s grace, not a fresh 15 s.
- The systemd unit's `%h` and `%%` are expanded in `log_path`.
- The architecture doc's run_batch failure text now says "bisect".

Owed (final review):
- overlord::migrate still runs `has-session`/`kill-session` before the socket binds.
- After a profile change, the window rename compares against the pre-change name, so a tmux auto-rename can slip through until the next refresh.
- Gated tests: socket_name/env race with the send test's set_var.
- `session_names_checked().unwrap_or_default()` duplicates `session_names()`; `keep_pane_cmds` and `nav_keys_bound` duplicate their single-call versions.
