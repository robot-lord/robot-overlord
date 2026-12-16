# List dividers: residue

The effort (PR #114, 1.30.0) is reconciled into `docs/guide.md`
("Dividers") and `docs/architecture.md` ("List dividers", Configuration).
What follows was found in review and left for later; none of it is a bug
a user meets today.

## Owed

- **ui-shots ageing** (`xtask/src/ui_shots.rs` `age_sql`): moving
  sessions back and forward by fixed amounts can leave a time in the
  future if a demo session gets new activity between the two, and
  `last_rlord_msg_at` isn't moved (fine while the demo sets none).
- **`daemon/src/setup.rs` `apply`**: its comment on the reload after the
  write under `config_lock` says less than the code does; reword it.
- **Two word-wrap helpers**: `tui/src/dividers.rs` `wrap` and
  `tui/src/notice.rs`'s `wrap` do the same job; the dialog should reuse
  `notice::wrap`.
- **Row-step math repeated**: the dividers dialog's "next/previous row,
  wrapping" arithmetic is written out in several key handlers; reuse the
  list's `wrap_step` (`tui/src/lib.rs`) instead.
- **`normalized_ages` / `normalized_fulls`** (`core/src/dividers.rs`) are
  the same function for two element types; one generic helper would do.
- **`App::list_sort` per frame**: computed about three times per draw
  (list, toolbar, dividers); cheap, but could be once per frame.
- **`daemon/src/ui.rs` `dividers_at`** builds its `DividerEdit` twice
  (once without `enabled`, then again with it); build it once.
