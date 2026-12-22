// A described new session sent while the computer is away waits in the
// device's outbox: the form that sent it stops waiting for the answer
// (it closes and lands in the overlord), and the request shows under the
// overlord's row with Cancel. The Mac app's remote page as the phone's.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { queuedItem, sendForm, waitingWords } from "../src/outbox";
import { Phone } from "../src/phone";
import { wirePhone } from "../src/phoneApp";
import type { OutboxItem } from "../src/proto";
import { Store } from "../src/store";
import { MAC_REMOTE_CAPS } from "../src/transport";
import { FakeBridge } from "./fake";

const HELLO = { event: "hello", version: "1", build: "b", rev: "r-0", page: "mac1", api: 4 };
const ASK = { description: "while you were away", chosen: [], resolved: [] };

const item = (id: string, state: OutboxItem["state"], op = "overlord.new_session"): OutboxItem => ({
  id,
  op,
  text: "while you were away",
  at: 1,
  state,
});

function harness() {
  const bridge = new FakeBridge();
  const store = new Store();
  const phone = new Phone();
  const t = wirePhone({ store, phone, bridge, go: () => {}, firstId: 1, caps: MAC_REMOTE_CAPS });
  bridge.push({ event: "conn", state: "live", host: "laptop" });
  bridge.push(HELLO);
  /** The last request for `op`. */
  const last = (op: string) =>
    bridge
      .all()
      .toReversed()
      .find((m) => m.op === op);
  return { bridge, store, t, last };
}

const settle = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("a queued request", () => {
  it("is a new one for the op, not sent, or sent with no live session", () => {
    const none = new Set<string>();
    expect(queuedItem([item("a", "waiting")], none, "overlord.new_session", true)?.id).toBe("a");
    expect(queuedItem([item("a", "sent")], none, "overlord.new_session", false)?.id).toBe("a");
    // Sent on a live session: its answer comes at once.
    expect(queuedItem([item("a", "sent")], none, "overlord.new_session", true)).toBeNull();
    expect(queuedItem([item("a", "running")], none, "overlord.new_session", false)).toBeNull();
    // One that was there before, or another op's: not this one.
    expect(queuedItem([item("a", "waiting")], new Set(["a"]), "overlord.new_session", false)).toBe(
      null,
    );
    expect(
      queuedItem([item("a", "waiting", "session.stop")], none, "overlord.new_session", false),
    ).toBe(null);
    expect(waitingWords(item("a", "waiting"))).toBe(
      "New session: while you were away · waiting to be sent",
    );
  });

  it("frees the form while the computer is away, and shows with Cancel", async () => {
    const h = harness();
    h.bridge.push({ event: "conn", state: "host_offline", host: "laptop" });
    expect(h.store.conn.value).not.toBe("open");
    let got: string | null = null;
    void sendForm(h.store, "overlord.new_session", ASK).then((r) => (got = r));
    await settle();
    expect(h.last("overlord.new_session")).toBeTruthy();
    expect(got).toBeNull();
    // The engine keeps it for later.
    h.bridge.push({ event: "outbox", items: [item("e1", "waiting")] });
    await settle();
    expect(got).toBe("queued");
    expect(h.store.outbox.value.map((i) => i.id)).toEqual(["e1"]);
    // Cancel: the engine is told by the outbox's id.
    h.t.send({ app: "cancel", request: "e1" });
    expect(h.bridge.all().at(-1)).toEqual({ app: "cancel", request: "e1" });
    // The request's late failure (cancelled) is the outbox's to show.
    const m = h.last("overlord.new_session");
    h.bridge.push({ id: m?.id, error: { code: "cancelled", message: "cancelled" } });
    h.bridge.push({ event: "outbox", items: [] });
    await settle();
    expect(h.store.outbox.value).toEqual([]);
  });

  it("waits for the answer on a live session", async () => {
    const h = harness();
    let got: string | null = null;
    void sendForm(h.store, "overlord.new_session", ASK).then((r) => (got = r));
    await settle();
    h.bridge.push({ event: "outbox", items: [item("e2", "sent")] });
    await settle();
    expect(got).toBeNull();
    const m = h.last("overlord.new_session");
    h.bridge.push({ id: m?.id, ok: { ok: true } });
    await settle();
    expect(got).toBe("done");
  });

  it("fails the form when refused before it waits", async () => {
    const h = harness();
    // One already waiting doesn't free this form.
    h.bridge.push({ event: "outbox", items: [item("old", "waiting")] });
    const sent = sendForm(h.store, "overlord.new_session", ASK);
    await settle();
    const m = h.last("overlord.new_session");
    h.bridge.push({ id: m?.id, error: { code: "outbox_full", message: "too many waiting" } });
    await expect(sent).rejects.toThrow("too many waiting");
  });
});
