import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BACKOFF_FIRST } from "../src/api";
import { HIDE_CLOSE_MS, PaneSocket, type PaneState, type Screen } from "../src/pane";
import { TYPE_AHEAD_MAX } from "../src/paneLink";
import { CLOSE_UNAUTHORIZED } from "../src/proto";
import { FakeSock } from "./fake";

class FakeScreen implements Screen {
  cols = 100;
  rows = 30;
  resets = 0;
  out: number[] = [];
  reset(): void {
    this.resets++;
    this.out = [];
  }
  write(bytes: Uint8Array): void {
    this.out.push(...bytes);
  }
  histories: string[] = [];
  history(text: string): void {
    this.histories.push(text);
  }
}

function harness(target = "overlord", page: string | null = null, history = 0) {
  const socks: FakeSock[] = [];
  const states: PaneState["kind"][] = [];
  const screen = new FakeScreen();
  const p = new PaneSocket({
    url: "ws://127.0.0.1:47811/pane",
    token: "t".repeat(64),
    target,
    page: () => page,
    screen,
    onState: (s) => states.push(s.kind),
    history,
    open: (url) => {
      const s = new FakeSock(url);
      socks.push(s);
      return s;
    },
  });
  const last = () => {
    const s = socks.at(-1);
    if (!s) throw new Error("no socket");
    return s;
  };
  const opened = (id = "o1", more: object = {}) => {
    last().accept();
    last().push({ type: "opened", target, id, name: "overlord-1", ...more });
  };
  return { p, socks, states, screen, last, opened };
}

const bytes = (s: string) => new TextEncoder().encode(s).buffer;
/** The bytes a socket was sent (not its JSON), as text. */
const typed = (s: FakeSock) =>
  s.sent.filter((x) => typeof x !== "string").map((x) => new TextDecoder().decode(x));

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("pane socket", () => {
  it("sends the token, then what to open at the screen's size, naming the page", () => {
    const h = harness("01SESSION", "pg1");
    h.p.connect();
    h.last().accept();
    expect(h.last().binaryType).toBe("arraybuffer");
    expect(h.last().json(0)).toEqual({ auth: "t".repeat(64) });
    expect(h.last().json(1)).toEqual({
      type: "open",
      target: "01SESSION",
      cols: 100,
      rows: 30,
      page: "pg1",
    });
    // Before the control socket's hello there is no page id to name.
    const n = harness("01SESSION");
    n.p.connect();
    n.last().accept();
    expect(n.last().json(1)).toEqual({ type: "open", target: "01SESSION", cols: 100, rows: 30 });
  });

  it("asks for the pane's history, and hands it to the screen before the live bytes", () => {
    const h = harness("01SESSION", "pg1", 3000);
    h.p.connect();
    h.last().accept();
    expect(h.last().json(1)).toMatchObject({ type: "open", history: 3000 });
    h.opened("01SESSION");
    h.last().push({ type: "history", text: "one\ntwo\n" });
    h.last().push(bytes("live"));
    expect(h.screen.histories).toEqual(["one\ntwo\n"]);
    expect(new TextDecoder().decode(Uint8Array.from(h.screen.out))).toBe("live");
    // None asked: none in the open (the phone, an older page).
    const n = harness("01SESSION");
    n.p.connect();
    n.last().accept();
    expect(n.last().json(1)).not.toHaveProperty("history");
  });

  it("takes control, the attached size and the window's from opened", () => {
    const h = harness();
    h.p.connect();
    h.opened("o1", { control: false, cols: 120, rows: 40, window: { cols: 120, rows: 40 } });
    expect(h.p.state).toEqual({
      kind: "open",
      id: "o1",
      name: "overlord-1",
      control: false,
      input: true,
      cols: 120,
      rows: 40,
      window: { cols: 120, rows: 40 },
    });
  });

  it("resets the screen at opened, then writes output and sends input", () => {
    const h = harness();
    h.p.connect();
    h.opened();
    expect(h.screen.resets).toBe(1);
    // (A plugin that doesn't say who controls: this page does.)
    expect(h.p.state).toEqual({
      kind: "open",
      id: "o1",
      name: "overlord-1",
      control: null,
      input: true,
      cols: null,
      rows: null,
      window: null,
    });
    h.last().push(bytes("hi"));
    expect(new TextDecoder().decode(new Uint8Array(h.screen.out))).toBe("hi");
    h.p.input("ls\r");
    h.p.input(new Uint8Array([0x1b, 0x80]));
    h.p.resize(120, 40);
    const sent = h.last().sent.slice(2);
    expect(new TextDecoder().decode(sent[0] as Uint8Array)).toBe("ls\r");
    expect(sent[1]).toEqual(new Uint8Array([0x1b, 0x80]));
    expect(JSON.parse(sent[2] as string)).toEqual({ type: "resize", cols: 120, rows: 40 });
    expect(sent).toHaveLength(3);
  });

  it("sends what was typed before the first open once it opens, and only then", () => {
    const h = harness();
    h.p.connect();
    h.p.input("typed ");
    h.p.input("ahead");
    expect(h.last().sent).toHaveLength(0);
    h.opened();
    expect(typed(h.last())).toEqual(["typed ", "ahead"]);
    // Lost and back: what is typed while it is away is not kept.
    h.last().serverClose(1006);
    h.p.input("lost");
    vi.advanceTimersByTime(BACKOFF_FIRST);
    h.p.input("lost too");
    h.opened();
    expect(typed(h.last())).toEqual([]);
  });

  it("keeps nothing typed ahead of an open that fails, and at most TYPE_AHEAD_MAX", () => {
    const h = harness();
    h.p.connect();
    h.p.input("x".repeat(TYPE_AHEAD_MAX));
    h.p.input("over");
    h.last().accept();
    h.last().push({ type: "closed", reason: "not_running", message: "" });
    h.last().serverClose(1000);
    h.p.connect();
    h.opened();
    expect(h.last().sent.filter((x) => typeof x !== "string")).toHaveLength(0);

    const k = harness();
    k.p.connect();
    k.p.input("x".repeat(TYPE_AHEAD_MAX));
    k.p.input("over");
    k.opened();
    const sent = k.last().sent.filter((x) => typeof x !== "string");
    expect(sent).toHaveLength(1);
  });

  it("stops at not_running and not_found; connect tries again", () => {
    const h = harness();
    h.p.connect();
    h.last().accept();
    h.last().push({ type: "closed", reason: "not_running", message: "it isn't running" });
    h.last().serverClose(1000);
    expect(h.p.state.kind).toBe("not_running");
    vi.advanceTimersByTime(60_000);
    expect(h.socks).toHaveLength(1);

    h.p.connect();
    h.last().accept();
    h.last().push({ type: "closed", reason: "not_found", message: "no such session" });
    h.last().serverClose(1000);
    expect(h.p.state).toEqual({ kind: "not_found", message: "no such session" });
    vi.advanceTimersByTime(60_000);
    expect(h.socks).toHaveLength(2);
  });

  it("retries with backoff when lost or ended, and resets the screen again", () => {
    const h = harness();
    h.p.connect();
    h.opened();
    h.last().push({ type: "closed", reason: "ended", message: "" });
    h.last().serverClose(1000);
    expect(h.p.state.kind).toBe("retrying");
    vi.advanceTimersByTime(BACKOFF_FIRST);
    expect(h.socks).toHaveLength(2);
    h.last().serverClose(1006);
    vi.advanceTimersByTime(BACKOFF_FIRST);
    expect(h.socks).toHaveLength(2);
    vi.advanceTimersByTime(BACKOFF_FIRST);
    expect(h.socks).toHaveLength(3);
    h.opened();
    expect(h.screen.resets).toBe(2);
  });

  it("stops for good when the token is refused", () => {
    const h = harness();
    h.p.connect();
    h.last().accept();
    h.last().serverClose(CLOSE_UNAUTHORIZED);
    expect(h.p.state.kind).toBe("unauthorized");
    vi.advanceTimersByTime(60_000);
    expect(h.socks).toHaveLength(1);
  });

  it("closes shortly after the tab is hidden, and reopens when shown", () => {
    const h = harness();
    h.p.connect();
    h.opened();
    h.p.visible(false);
    vi.advanceTimersByTime(HIDE_CLOSE_MS - 1);
    // Shown again in time: nothing happens.
    h.p.visible(true);
    vi.advanceTimersByTime(HIDE_CLOSE_MS);
    expect(h.p.state.kind).toBe("open");

    h.p.visible(false);
    vi.advanceTimersByTime(HIDE_CLOSE_MS);
    expect(h.p.state.kind).toBe("hidden");
    // It said close before going.
    expect(h.socks[0]?.sent.map((s) => (typeof s === "string" ? JSON.parse(s) : s)).at(-1)).toEqual(
      { type: "close" },
    );
    expect(h.socks[0]?.readyState).toBe(3);
    vi.advanceTimersByTime(60_000);
    expect(h.socks).toHaveLength(1);
    h.p.visible(true);
    expect(h.socks).toHaveLength(2);
    expect(h.p.state.kind).toBe("connecting");
  });

  it("a new connect replaces the old socket; stop ends it", () => {
    const h = harness();
    h.p.connect();
    h.opened("o1");
    h.p.connect();
    expect(h.socks[0]?.readyState).toBe(3);
    h.opened("o2");
    expect(h.p.state).toMatchObject({ kind: "open", id: "o2" });
    h.p.stop();
    expect(h.last().readyState).toBe(3);
    h.p.connect();
    expect(h.socks).toHaveLength(2);
  });
});
