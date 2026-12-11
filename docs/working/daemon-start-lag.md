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

## Measured

Scratch rlord: 35 stand-in sessions plus the overlord, `profile = "keys"`
with an imported profile, macOS, tmux 3.8. Measurement scripts live in
the session scratchpad (not committed): a counting `tmux` wrapper first
on the daemon's PATH, optionally sleeping before exec to stand in for a
slow process spawn.

Before (1.26.0):

| | normal spawn | 70 ms per tmux spawn |
| --- | --- | --- |
| lock to socket answering | 1.35 s (3.0 s with busy panes) | 41.6 s |
| tmux calls before the socket | 487 | 487 |
| `rlord nav overlord` | 195 ms, 18 tmux calls | 1.55 s |
| overlay to first frame | 120 ms, 10 tmux calls | 0.86 s |

Cause: every tmux command is its own `tmux` process, and startup ran
about 14 per live session before binding the socket (`sync_tmux_names`:
has-session, list-panes, 2 set-option; `reconcile`: has-session;
`profile::sync_all`: has-session, show-options, 2 list-keys for the bar's
hints, the bar's set-option, list-panes, rename-window, set-option).
A spawn on this Mac costs about 3-7 ms; at about 70 ms per spawn (what
the field report's 37 s implies, plausible on a managed work Mac with
endpoint security) the same 487 calls take 37-42 s. Opening the overlord
is the same story at a smaller scale (about 28 spawns).

## Plan

1. Timings (`tracing`, debug; info over 1 s) around each startup step.
2. Bind the socket before any tmux work; the tmux part of startup runs
   on a thread after it.
3. Batch: one `list-sessions`/`list-panes -a` snapshot instead of
   per-session reads; writes joined with `;` into a few tmux calls
   (chunked under tmux's 16 KB message limit); skip what is unchanged
   (window name, the bar via a signature option).
4. Reset race: pid in `daemon.lock`; `wait_for_new` waits for a lock
   holder that is still starting, stops one that is stuck.
5. Overlord open: fewer tmux calls on the key's path and the overlay's
   start.
6. Log path follows a scratch data dir.

## Progress

- [ ] timings
- [ ] bind first
- [ ] batching
- [ ] reset race
- [ ] overlord open
- [ ] log path

## Owed

(none yet)
