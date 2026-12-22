// A request that waits in a device's outbox (crates/e2e-client/src/outbox.rs):
// a described new session sent while the computer is away. The form that
// sent it doesn't wait for the answer then: it closes and lands in the
// overlord, as a sent form does, and the request shows under the
// overlord's row (components/Waiting.tsx) with Cancel until it goes.

import { effect } from "@preact/signals";
import type { OutboxItem, PageOp } from "./proto";
import type { Store } from "./store";

/**
 * The outbox item a request for `op` became, once it waits for the
 * computer: new since the request was made (an id not in `before`), and
 * not sent yet (`waiting`), or sent while there is no live session (to
 * the relay's mailbox). Null while it may still be answered at once.
 */
export function queuedItem(
  items: readonly OutboxItem[],
  before: ReadonlySet<string>,
  op: string,
  live: boolean,
): OutboxItem | null {
  return (
    items.find(
      (i) =>
        !before.has(i.id) &&
        i.op === op &&
        (i.state === "waiting" || (i.state === "sent" && !live)),
    ) ?? null
  );
}

/**
 * Send a form's request: "done" once the computer answered, "queued"
 * once it waits in the outbox instead (the answer comes later; its
 * failure shows on the outbox's line). A failure before either rejects.
 */
export async function sendForm(store: Store, op: PageOp, args: object): Promise<"done" | "queued"> {
  const before = new Set(store.outbox.peek().map((i) => i.id));
  const asked = store.request(op, args);
  let seen: (() => void) | null = null;
  const queued = new Promise<"queued">((resolve) => {
    seen = () => resolve("queued");
  });
  const stop = effect(() => {
    if (queuedItem(store.outbox.value, before, op, store.conn.value === "open")) seen?.();
  });
  try {
    const r = await Promise.race([asked.then(() => "done" as const), queued]);
    // Its later answer (or failure) is the outbox's to show.
    if (r === "queued") asked.catch(() => {});
    return r;
  } finally {
    stop();
  }
}

/** A request waiting in the outbox, as the list's line says it. */
export function waitingWords(i: OutboxItem): string {
  const what = i.op === "overlord.new_session" ? "New session" : i.op;
  const text = i.text ? `: ${i.text}` : "";
  switch (i.state) {
    case "waiting":
      return `${what}${text} · waiting to be sent`;
    case "sent":
      return `${what}${text} · sent, waiting for your computer`;
    case "running":
      return `${what}${text} · your computer has it`;
    case "interrupted":
      return `${what}${text} · may not have reached your computer`;
    case "failed":
      return `${what}${text} · ${i.error?.message ?? "failed"}`;
  }
}
