# Land in the overlord (residue)

Reconciled into `docs/architecture.md` (the overlord's requests, after
"`rlord overlord ask` is the CLI"), `docs/guide.md` ("Creating
sessions", the code folder, the import offer) and `CLAUDE.md` ("Input:
describe, then confirm"). The full doc is in git history (PR #103).

## Owed

- The daemon's forced reopen (`ui.overlord` with `show: true` closes
  this terminal's popup, then opens it again) has no test: it needs tmux.
- The overlay polls `overlord.outbox` twice a second while a request is
  on its way. It could be a push on `events.subscribe` instead.
