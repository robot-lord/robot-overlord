// The Mac app's remote page's connection end to end, without the app: its
// store and `RemoteTransport` with the Mac's caps (wired as macApp.tsx
// wires them), over the dev bridge to `rlord-device bridge` (the app's
// engine), through the real relay to the loopback host (`cargo xtask app
// test-e2e` starts both and pairs a bridge for this file alone). What the
// desktop page asks of a host at remote API 4: its keys, its theme, a
// session's details, the Groups tab's edits, the code-folder form's
// look-up, the "tell the overlord" box, and a pane. The page itself runs
// in a browser in test/mac-e2e/.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { type DevSocket, installDevBridge } from "../../src/devBridge";
import type { PaneState, Screen } from "../../src/paneLink";
import { Phone } from "../../src/phone";
import { wirePhone } from "../../src/phoneApp";
import type { KeyRow, SessionDetails, SessionMessages, TermTheme } from "../../src/proto";
import { type BridgeHost, findBridge, type RemoteTransport } from "../../src/remote";
import { RemotePaneLink } from "../../src/remotePane";
import { Store } from "../../src/store";
import { MAC_API_MIN, MAC_REMOTE_CAPS } from "../../src/transport";

const BRIDGE = process.env.RLORD_BRIDGE_URL;
const CONTROL = process.env.RLORD_STACK_CONTROL;
const WAIT = 60_000;

type Maybe<T> = T | null | undefined | false;

async function until<T>(what: string, f: () => Maybe<T> | Promise<Maybe<T>>, ms = WAIT) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

let n = 0;
/** One command to the host stack (by its control folder); the event it said. */
async function stack(cmd: string): Promise<Record<string, unknown>> {
  if (!CONTROL) throw new Error("RLORD_STACK_CONTROL: run `cargo xtask app test-e2e`");
  n += 1;
  const name = `mac-${String(n).padStart(3, "0")}-${cmd.split(" ")[0]}`;
  const done = join(CONTROL, `${name}.done`);
  writeFileSync(join(CONTROL, `${name}.cmd`), cmd);
  await until(`the host's ${cmd}`, () => existsSync(done));
  const text = readFileSync(done, "utf8");
  const ev = (text ? JSON.parse(text) : {}) as Record<string, unknown>;
  if (ev.event === "error") throw new Error(`host stack: ${String(ev.message)}`);
  return ev;
}

/** Text to search: escape sequences and all white space dropped. */
function plain(x: string): string {
  // (Escape sequences are control characters, on purpose.)
  /* oxlint-disable no-control-regex */
  return x
    .replaceAll(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "")
    .replaceAll(/\x1b\[[0-9;?<>=]*[ -/]*[@-~]/g, "")
    .replaceAll(/\x1b[()][0-9A-Za-z]/g, "")
    .replaceAll(/\x1b[=>78DEHMNOZc]/g, "")
    .replaceAll(/\s+/g, "");
  /* oxlint-enable no-control-regex */
}

/** A screen that keeps what was written, as text without escapes or white space. */
class TextScreen implements Screen {
  cols = 160;
  rows = 40;
  private dec = new TextDecoder();
  text = "";
  reset(): void {
    this.text = "";
    this.dec = new TextDecoder();
  }
  write(bytes: Uint8Array, parsed?: () => void): void {
    this.text += this.dec.decode(bytes, { stream: true });
    parsed?.();
  }
  has(s: string): boolean {
    return plain(this.text).includes(plain(s));
  }
}

describe("the Mac app's remote page's connection", () => {
  const store = new Store();
  const phone = new Phone();
  let t: RemoteTransport;
  let ws: DevSocket;
  let pane: RemotePaneLink | null = null;
  const screen = new TextScreen();

  beforeAll(() => {
    if (!BRIDGE) throw new Error("RLORD_BRIDGE_URL: run `cargo xtask app test-e2e`");
    const w: BridgeHost = {};
    ws = installDevBridge(w, BRIDGE, WebSocket);
    const bridge = findBridge(w);
    if (!bridge) throw new Error("the dev bridge isn't the shell's");
    t = wirePhone({ store, phone, bridge, caps: MAC_REMOTE_CAPS, go: () => {} });
  });

  let failed = false;
  beforeEach((ctx) => {
    if (failed) ctx.skip();
  });
  afterEach((ctx) => {
    if (ctx.task.result?.state === "fail") failed = true;
  });
  afterAll(() => {
    pane?.stop();
    t?.stop();
    ws?.close();
  });

  it("pairs, and the host speaks the API the page needs", async () => {
    await until("the scanned code", () => phone.pairing.value.kind === "scanned");
    t.send({ app: "pair_continue", name: "e2e mac" });
    await until("paired", () => phone.pairing.value.kind === "done");
    await until("the store connected", () => store.conn.value === "open" && store.snapshot.value);
    expect(t.caps).toBe(MAC_REMOTE_CAPS);
    expect(phone.hello.value?.api ?? 0).toBeGreaterThanOrEqual(MAC_API_MIN);
  });

  it("reads the host's keys and theme", async () => {
    const k = await t.request<{ keys: KeyRow[] }>("keys.list");
    expect(k.keys.length).toBeGreaterThan(10);
    expect(k.keys.some((r) => r.id === "tmux.overlord")).toBe(true);
    const th = await t.request<TermTheme>("term.theme");
    expect(th.dark.colors.background).toMatch(/^#[0-9a-f]{6}$/i);
    expect(th.light.page?.bg).toMatch(/^#[0-9a-f]{6}$/i);
  });

  it("opens a session's details and edits a group", async () => {
    const snap = store.snapshot.value;
    const row = snap?.rows.find((r) => r.name.startsWith("fixture session 7"));
    if (!row) throw new Error("no fixture session 7");
    const d = await t.request<SessionDetails>("session.details", { ref: row.id });
    expect(d.session.id).toBe(row.id);
    expect(d.tags.some((x) => x.tag === "tui")).toBe(true);
    const r = await t.request<{ sessions: number }>("tag.rename", { from: "tui", to: "term" });
    expect(r.sessions).toBe(1);
    const back = await t.request<{ sessions: number }>("tag.rename", { from: "term", to: "tui" });
    expect(back.sessions).toBe(1);
    const o = await t.request<{ order: string[] }>("tag.order");
    expect(Array.isArray(o.order)).toBe(true);
    // The code-folder form's look-up.
    const setup = await t.request<{ status: { needed: boolean } }>("form.setup");
    expect(typeof setup.status.needed).toBe("boolean");
  });

  it("tells the overlord, and types into its pane", async () => {
    await t.request("overlord.ask", { text: "hello from the mac" });
    const id = store.snapshot.value?.overlord?.id;
    const answer = 'Fake overlord here: you said "hello from the mac".';
    await until("the answer in the transcript", async () => {
      const m = await t.request<SessionMessages>("session.messages", { ref: id });
      return m.messages.some((x) => x.text === answer);
    });
    const states: PaneState["kind"][] = [];
    pane = new RemotePaneLink({
      bridge: t,
      target: "overlord",
      screen,
      onState: (s) => states.push(s.kind),
    });
    pane.connect();
    await until("the overlord's pane open", () => pane?.state.kind === "open");
    await until("the fake overlord's prompt", () => screen.has("fake overlord"));
    pane.input("typed on the mac\r");
    await until("its answer on screen", () =>
      screen.has('Fake overlord here: you said "typed on the mac".'),
    );
    expect(states).toContain("open");
    pane.stop();
    pane = null;
    // The host lists this Mac among its devices (the browser run that
    // follows pairs one more).
    const st = (await stack("status")).status as { devices?: { name?: string }[] };
    expect((st.devices ?? []).map((d) => d.name)).toContain("e2e mac");
  });
});
