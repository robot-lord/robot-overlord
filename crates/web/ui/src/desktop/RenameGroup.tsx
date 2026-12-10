// Rename a group (the TUI's `R` on the group column, or a group's menu):
// one field, Enter renames it on every session (op `tag.rename`), Escape
// closes. A name some group already has merges the two, as the daemon
// does; the dialog says so before.

import { useEffect, useRef, useState } from "preact/hooks";
import { Modal } from "../components/Modal";
import type { Store } from "../store";
import { normalizeTag } from "./edits";
import type { Nav } from "./nav";

export function RenameGroup({ nav, store, from }: { nav: Nav; store: Store; from: string }) {
  const [to, setTo] = useState(from);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  // The field, not the dialog's close button (after the Modal's own first focus).
  useEffect(() => {
    const id = requestAnimationFrame(() => {
      field.current?.focus();
      field.current?.select();
    });
    return () => cancelAnimationFrame(id);
  }, []);
  const target = normalizeTag(to);
  const merges =
    target !== from && (store.snapshot.value?.groups ?? []).some((g) => g.tag === target);
  const submit = async () => {
    setBusy(true);
    const e = await nav.renameGroup(from, to);
    setBusy(false);
    setErr(e);
  };
  return (
    <Modal title={`Rename #${from}`} onClose={() => nav.closeRename()} busy={busy}>
      <form
        class="rename-group"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <label>
          <span class="dim">new name (one word)</span>
          <input
            ref={field}
            value={to}
            aria-label="the group's new name"
            onInput={(e) => {
              setTo(e.currentTarget.value);
              setErr(null);
            }}
          />
        </label>
        <p class="faint">
          {merges
            ? `#${target} is a group already: its sessions and #${from}'s become one group.`
            : "Renamed on every session that has it."}
        </p>
        {err && <p class="bad">{err}</p>}
        <div class="ask-buttons">
          <button type="submit" class="primary" disabled={busy}>
            Rename
          </button>
          <button type="button" onClick={() => nav.closeRename()}>
            Cancel
          </button>
        </div>
      </form>
    </Modal>
  );
}
