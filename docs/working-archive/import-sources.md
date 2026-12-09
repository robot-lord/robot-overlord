**Status:** shipped (residue: owed items only)

# Import from other session managers: owed

Reconciled into `docs/architecture.md` ("Import from other session
managers") and `docs/guide.md` ("Coming from Agent Deck"). Code:
`crates/core/src/import_sources.rs`; instructions in
`crates/daemon/src/import.md` ("Coming from another session manager").

Owed, unscheduled:

- **More sources.** Agent Deck is the only `Source`. Another manager is a
  variant with its read-only listing command and a parser into `External`;
  matching, the scan's output and the instructions are already generic.
- **Resume guard.** A conversation still running in Agent Deck is only
  warned about at import (`warning`, `stop_first`). rlord doesn't check
  again when the imported session is first opened; a check there (the
  same listing, at restart) would stop a forked conversation outright.
- **Live check.** Tested with made-up listings and a parse of a real
  `agent-deck list --json -all` (v1.16.38, which leaves out `status`,
  `archived` and `viewers`: the tmux-session fallback decides `running`).
  Not yet run end to end through the overlord with a session running in
  Agent Deck.
- **Remote sessions.** Agent Deck rows on another machine (`ssh_host`) are
  listed as unmatched ("runs on <host>"); importing over SSH isn't planned.
- **Superseded rows.** `-include-superseded` (archived source rows kept for
  Agent Deck's cross-harness recovery) isn't read.
