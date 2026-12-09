**Status:** shipped (residue: owed items only)

# Import from other session managers: owed

Reconciled into `docs/architecture.md` ("Import from other session
managers") and `docs/guide.md` ("Coming from Agent Deck"). Code:
`crates/core/src/import_sources.rs`; instructions in
`crates/daemon/src/import.md` ("Migration workflow", "Other session managers").

Owed, unscheduled:

- **More sources.** Agent Deck is the only `Source`. Another manager is a
  variant with its read-only commands and a parser into `External`;
  matching, the setup summary, the scan's output and the migration
  workflow in `import.md` are already generic.
- **Resume guard.** A conversation running (or maybe running) in Agent
  Deck is only warned about at import (`warning`, `stop_first`). rlord
  doesn't check again when the imported session is first opened; a check
  there (the same listing, at restart) would stop a forked conversation
  outright.
- **Live check.** Tested with made-up listings, and the parsers run
  against a real v1.16.38 `list --json -all` (no `status`, `archived` or
  `viewers`) and `status --json -verbose` (has each session's status).
  Not yet run end to end through the overlord's migration workflow.
- **Favourites.** The workflow suggests favourite groups; applying them
  is the overlord's `set_group_order`, not part of the import.
- **Remote sessions.** Agent Deck rows on another machine (`ssh_host`) are
  listed as unmatched ("runs on <host>"); importing over SSH isn't planned.
- **Superseded rows.** `-include-superseded` (archived source rows kept for
  Agent Deck's cross-harness recovery) isn't read.
