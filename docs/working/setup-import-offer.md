**Status:** in progress

# First-run import offer

Guide new users to importing their existing agent conversations, which
until now only the overlord offered when asked.

## Flow

1. When the code-folder form closes (first run or `:setup`; saved or Ctrl-D;
   not Esc; a description sent to the overlord closes nothing yet: the
   offer follows when the form it reopens is closed), or at startup when
   setup is already answered, the TUI calls `setup.import_offer` off the UI thread (errors: no offer, asked again at the next trigger).
2. The daemon offers only while kv `setup_import_offer` is unset, an
   overlord exists, there are no sessions besides overlords (archived ones
   count), and `import::has_claude_conversations` finds one the overlord's
   scan would list in its first 30 days (same file, mtime, cwd and
   exclusion checks; newest 500 dirs, rlord's own and temp ones skipped by name;
   at most 50 transcripts read, true if that budget runs out on rejects; stops at
   the first). Claude Code and Codex can be imported (Codex since 1.12.0).
3. The dialog explains import: `y` import my sessions, `d` don't ask
   again, Esc later. Keys in its first 800ms are dropped; quitting and
   staying brings it back. On first run the overlay waits until the offer
   closes, so the offer never opens under it.
4. `y`: the overlay opens and, in the background, `setup.import_answer
   {answer:"yes"}` sends the overlord the fixed `[rlord import request]`
   text, then records `yes:`. A failed send records nothing and the offer
   reopens with the error. An answer already `yes` sends nothing again.
   `d` records `no:`; if that fails, the offer reopens with the error.
5. `overlord.md` routes `[rlord import request]` to "Importing existing
   work": `rlord-import` proposes, the user approves, then it imports. If
   nothing is found, the overlord says only Claude Code and Codex
   import are supported so far.

## Decisions (user's)

- Trigger only during initial setup (no sessions besides the overlord).
- The request text is short and agent-neutral; `overlord.md` carries the
  procedure.

## Owed / untested live

- The `y` path (overlay + delivery to a live overlord) and the dialog's
  look are untested against a live daemon and overlord.
- A UI push (e.g. the overlord's `open_keys`; `confirm_setup` is gone
  since 2026-12-09, `overlord-forms.md`) can replace the open offer; it
  closes unrecorded and asks again next start.
- The offer is checked once per run; if the overlord is created after that
  check, it waits for the next start.
- `offer` lists sessions instead of a COUNT query; `y`/`d` could share a
  `spawn_call` helper with the other background sends.
