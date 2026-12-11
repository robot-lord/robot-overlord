// The phone entry's wiring, by bridge events: hello hands the store its
// transport and pulls a parked command; the overlord's UI commands run
// with a device's caps (a code-folder or key command is only a notice).

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Phone } from "../src/phone";
import { wirePhone } from "../src/phoneApp";
import type { UiCmd } from "../src/proto";
import { Store } from "../src/store";
import { decide, mayOpen } from "../src/ui";
import { type Caps, MAC_REMOTE_CAPS, REMOTE_CAPS } from "../src/transport";
import cmds from "./fixtures/ui_cmds.json";
import { FakeBridge } from "./fake";

const fx = cmds as unknown as Record<string, UiCmd>;
const cmd = (name: string): UiCmd => {
  const c = fx[name];
  if (!c) throw new Error(`no ${name} in the fixture`);
  return c;
};

const HELLO = { event: "hello", version: "1", build: "b", rev: "r-0", page: "dev1", api: 3 };

function harness(caps?: Caps) {
  const bridge = new FakeBridge();
  const store = new Store();
  const phone = new Phone();
  const went: string[] = [];
  let hellos = 0;
  const t = wirePhone({
    store,
    phone,
    bridge,
    go: (h) => went.push(h),
    onHello: () => hellos++,
    firstId: 1,
    ...(caps ? { caps } : {}),
  });
  /** The requests sent, by op. */
  const ops = () => bridge.all().flatMap((m) => (typeof m.op === "string" ? [m.op] : []));
  /** Answer the last request with `op`. */
  const answer = (op: string, ok: unknown) => {
    const m = bridge
      .all()
      .toReversed()
      .find((x) => x.op === op);
    if (!m) throw new Error(`no ${op} sent`);
    bridge.push({ id: m.id, ok });
  };
  return { bridge, store, phone, went, t, ops, answer, hellos: () => hellos };
}

const settle = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("the phone entry", () => {
  it("at hello: the store connects, and a parked command is pulled", async () => {
    const h = harness();
    expect(h.store.conn.value).toBe("connecting");
    h.bridge.push({ event: "conn", state: "live", host: "laptop" });
    h.bridge.push(HELLO);
    expect(h.store.conn.value).toBe("open");
    expect(h.phone.hello.value?.page).toBe("dev1");
    expect(h.hellos()).toBe(1);
    expect(h.ops()).toContain("page.pending");
    expect(h.ops()).toContain("snapshot");
    h.answer("page.pending", { cmd: "goto", id: "a1", overlord: false });
    await settle();
    expect(h.went).toEqual(["#/s/a1"]);
  });

  it("runs the commands a device handles", async () => {
    const h = harness();
    h.bridge.push(HELLO);
    const push = (c: UiCmd) => h.bridge.push({ event: "ui", cmd: c });
    push(cmd("goto"));
    push({ cmd: "goto", id: "o", overlord: true });
    push(cmd("show_list"));
    expect(h.went.slice(-2)).toEqual(["#/overlord", "#/"]);
    push(cmd("set_view"));
    expect(h.store.view.value.search).toBe("tag:web");
    expect(h.store.selected.value).toBe("alpha");
    push(cmd("notice"));
    expect(h.store.toast.value).toContain("code folder");
    // Each one is acknowledged ("got it": no other screen gets it).
    await settle();
    const acks = h.bridge
      .all()
      .filter((m) => m.op === "page.report" && JSON.stringify(m.args) === "{}");
    expect(acks).toHaveLength(5);
  });

  it("a command for a screen the phone hasn't opens nothing", () => {
    const h = harness();
    h.bridge.push(HELLO);
    h.bridge.push({ event: "ui", cmd: cmd("keys") });
    expect(h.store.form.value).toBeNull();
    expect(h.store.toast.value).toContain("key screen");
    // The local page still opens it.
    expect(decide(cmd("keys"), null)[0]?.do).toBe("open");
    expect(decide(cmd("keys"), null, REMOTE_CAPS)[0]?.do).toBe("toast");
  });

  it("the engine's events reach the phone's state", () => {
    const h = harness();
    h.bridge.push({ event: "conn", state: "unpaired" });
    h.bridge.push({ event: "pairing", state: "waiting", code: "654321" });
    expect(h.phone.conn.value?.state).toBe("unpaired");
    expect(h.phone.pairing.value).toEqual({ kind: "waiting", code: "654321" });
    expect(h.store.conn.value).toBe("closed");
  });

  it("the Mac's remote page greys out what a view-only device can't send", () => {
    const h = harness(MAC_REMOTE_CAPS);
    h.bridge.push(HELLO);
    expect(h.store.input.value).toBe(true);
    expect(mayOpen("describe", h.store.input.value)).toBe(true);
    // The user made this Mac view-only on the host: the next hello says so.
    // The box and forms stay (caps), disabled by `store.input`.
    h.bridge.push({ ...HELLO, input: false });
    expect(h.store.input.value).toBe(false);
    expect(h.t.caps.tell && h.t.caps.setup).toBe(true);
    expect(mayOpen("describe", h.store.input.value)).toBe(false);
    expect(mayOpen("setup", h.store.input.value)).toBe(false);
    expect(mayOpen("keys", h.store.input.value)).toBe(true);
    h.bridge.push({ ...HELLO, input: true });
    expect(mayOpen("setup", h.store.input.value)).toBe(true);
    // Switched on the host while connected: the event, no new hello.
    h.bridge.push({ event: "input", input: false });
    expect(h.store.input.value).toBe(false);
    h.bridge.push({ event: "input", input: true });
    expect(h.store.input.value).toBe(true);
  });

  it("the phone's new session is greyed out on a view-only device", () => {
    const h = harness();
    h.bridge.push({ ...HELLO, input: false });
    expect(h.store.input.value).toBe(false);
    expect(mayOpen("describe", h.store.input.value)).toBe(false);
    expect(mayOpen("fork", h.store.input.value)).toBe(true);
  });
});
