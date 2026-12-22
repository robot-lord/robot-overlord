// What waits in a device's outbox (a described new session sent while the
// computer is away), under the overlord's row: one line each, with Cancel
// (Dismiss once it failed). The phone page and the Mac app's remote page.

import { waitingWords } from "../outbox";
import type { Store } from "../store";

export function Waiting({ store, cancel }: { store: Store; cancel: (id: string) => void }) {
  const items = store.outbox.value;
  if (items.length === 0) return null;
  return (
    <ul class="waiting">
      {items.map((i) => (
        <li key={i.id} class={`waiting-line${i.state === "failed" ? " failed" : ""}`}>
          <span class="waiting-text">{waitingWords(i)}</span>
          <button type="button" class="dim" onClick={() => cancel(i.id)}>
            {i.state === "failed" || i.state === "interrupted" ? "Dismiss" : "Cancel"}
          </button>
        </li>
      ))}
    </ul>
  );
}
