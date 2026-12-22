import { describe, expect, it } from "vitest";
import {
  Badge,
  copyText,
  findShell,
  noticeFor,
  onShellEvent,
  placeToRestore,
  Reauth,
  readSettings,
  SHELL_BRIDGE_MIN,
  type ShellEvent,
  shellTooOld,
  type ShellMessage,
} from "../src/desktop/shell";

function harness() {
  const sent: ShellMessage[] = [];
  const timers: { f: () => void; ms: number; live: boolean }[] = [];
  const shell = { post: (m: ShellMessage) => sent.push(m), ask: () => Promise.resolve(null) };
  const later = (f: () => void, ms: number) => {
    timers.push({ f, ms, live: true });
    return (timers.length - 1) as unknown as ReturnType<typeof setTimeout>;
  };
  const cancel = (t: ReturnType<typeof setTimeout>) => {
    const x = timers[t as unknown as number];
    if (x) x.live = false;
  };
  const r = new Reauth(shell, 5000, later, cancel);
  const badge = new Badge(shell, 5000, later, cancel);
  const fire = () => {
    for (const t of timers) {
      if (t.live) {
        t.live = false;
        t.f();
      }
    }
  };
  return { r, badge, sent, timers, fire };
}

describe("the Mac app's shell", () => {
  it("is found only under its own handler name", () => {
    expect(findShell({})).toBeNull();
    expect(findShell({ webkit: { messageHandlers: { rlord: { postMessage() {} } } } })).toBeNull();
    const got: string[] = [];
    const s = findShell({
      webkit: { messageHandlers: { rlordShell: { postMessage: (t: string) => got.push(t) } } },
    });
    s?.post({ type: "reauth", why: "closed" });
    expect(got).toEqual(['{"type":"reauth","why":"closed"}']);
  });

  it("asks at once when the token is refused, once", () => {
    const h = harness();
    h.r.state("connecting");
    h.r.state("unauthorized");
    h.r.state("unauthorized");
    expect(h.sent).toEqual([{ type: "reauth", why: "unauthorized" }]);
  });

  it("asks when the socket stays closed, not when it comes back", () => {
    const h = harness();
    h.r.state("closed");
    h.r.state("connecting");
    h.r.state("closed");
    expect(h.timers.length).toBe(1);
    h.r.state("open");
    h.fire();
    expect(h.sent).toEqual([]);
    h.r.state("closed");
    h.fire();
    expect(h.sent).toEqual([{ type: "reauth", why: "closed" }]);
    // Once per episode: open again first.
    h.r.state("closed");
    h.fire();
    expect(h.sent.length).toBe(1);
    h.r.state("open");
    h.r.state("unauthorized");
    expect(h.sent.length).toBe(2);
  });

  it("asks for a page with no token", () => {
    const h = harness();
    h.r.state("no_token");
    expect(h.sent).toEqual([{ type: "reauth", why: "unauthorized" }]);
  });
});

describe("the shell's bridge", () => {
  it("answers through the handler's promise, and a failure is no throw", async () => {
    const s = findShell({
      webkit: {
        messageHandlers: {
          rlordShell: {
            postMessage: (t: string) =>
              JSON.parse(t).type === "settings"
                ? Promise.resolve({ platform: "macos", keys: "all", notify: "denied" })
                : Promise.reject(new Error("no")),
          },
        },
      },
    });
    expect(readSettings(await s?.ask({ type: "settings" }))).toEqual({
      platform: "macos",
      keys: "all",
      notify: "denied",
      bridge: 1,
    });
    // (A post's failure is swallowed.)
    s?.post({ type: "badge", count: 1 });
    await expect(s?.ask({ type: "notify.ask" })).rejects.toThrow("no");
  });

  it("takes only a real settings answer", () => {
    expect(readSettings(null)).toBeNull();
    expect(readSettings("granted")).toBeNull();
    expect(readSettings({ notify: "maybe" })).toBeNull();
    expect(readSettings({ notify: "granted" })).toEqual({
      platform: "",
      keys: "all",
      notify: "granted",
      bridge: 1,
    });
  });

  it("names the route a notification's click goes to", () => {
    const text = { title: "a needs you", body: "a has a question" };
    expect(noticeFor({ id: "s 1", overlord: false }, text)).toEqual({
      type: "notify",
      id: "s 1",
      ...text,
      route: "#/s/s%201",
    });
    expect(noticeFor({ id: "o", overlord: true }, text)).toMatchObject({ route: "#/overlord" });
  });

  it("hears only the shell's open events", () => {
    const got: ShellEvent[] = [];
    const t = new EventTarget();
    const off = onShellEvent((e) => got.push(e), t);
    t.dispatchEvent(new CustomEvent("rlordshell", { detail: { type: "open", route: "#/s/a" } }));
    t.dispatchEvent(new CustomEvent("rlordshell", { detail: { type: "open", route: 3 } }));
    t.dispatchEvent(new CustomEvent("rlordshell", { detail: { type: "other" } }));
    t.dispatchEvent(new CustomEvent("rlordshell", { detail: null }));
    off();
    t.dispatchEvent(new CustomEvent("rlordshell", { detail: { type: "open", route: "#/" } }));
    expect(got).toEqual([{ type: "open", route: { kind: "session", id: "a" } }]);
  });

  it("copies through the shell when there is one", () => {
    const sent: ShellMessage[] = [];
    copyText({ post: (m) => sent.push(m), ask: () => Promise.resolve(null) }, "hi");
    expect(sent).toEqual([{ type: "copy", text: "hi" }]);
  });
});

describe("the Dock's badge", () => {
  it("follows the count while connected, once per change", () => {
    const h = harness();
    h.badge.update(0, "open");
    h.badge.update(2, "open");
    h.badge.update(2, "open");
    h.badge.update(1, "open");
    expect(h.sent).toEqual([
      { type: "badge", count: 0 },
      { type: "badge", count: 2 },
      { type: "badge", count: 1 },
    ]);
  });

  it("goes blank once the connection has been lost a while, and comes back with it", () => {
    const h = harness();
    h.badge.update(3, "open");
    h.badge.update(3, "closed");
    h.badge.update(3, "connecting");
    expect(h.timers.length).toBe(1);
    // Back in time: nothing changes.
    h.badge.update(3, "open");
    h.fire();
    expect(h.sent).toEqual([{ type: "badge", count: 3 }]);
    h.badge.update(3, "closed");
    h.fire();
    expect(h.sent.at(-1)).toEqual({ type: "badge", count: 0 });
    // Already blank: no timer.
    h.badge.update(3, "closed");
    expect(h.timers.filter((t) => t.live).length).toBe(0);
    h.badge.update(3, "open");
    expect(h.sent.at(-1)).toEqual({ type: "badge", count: 3 });
  });
});

describe("the app's window opens where it was", () => {
  it("restores a session only, and only over the list", () => {
    expect(placeToRestore("", "#/s/abc")).toBe("#/s/abc");
    expect(placeToRestore("#/", "#/s/abc")).toBe("#/s/abc");
    expect(placeToRestore("#/s/other", "#/s/abc")).toBeNull();
    expect(placeToRestore("#/overlord", "#/s/abc")).toBeNull();
    expect(placeToRestore("", "#/overlord")).toBeNull();
    expect(placeToRestore("", "#/")).toBeNull();
    expect(placeToRestore("", null)).toBeNull();
  });
});

/** A shell's `settings` answer with this `bridge`, as the page reads it. */
const withBridge = (bridge: unknown) => readSettings({ notify: "granted", bridge });

describe("the bridge's version", () => {
  it("asks for a newer app only when its bridge is older than the page needs", () => {
    expect(withBridge(3)?.bridge).toBe(3);
    // A shell that doesn't say is the first bridge; a bad value too.
    expect(withBridge(undefined)?.bridge).toBe(1);
    expect(withBridge("2")?.bridge).toBe(1);
    expect(withBridge(1.5)?.bridge).toBe(1);
    expect(shellTooOld(withBridge(SHELL_BRIDGE_MIN))).toBe(false);
    expect(shellTooOld(withBridge(1), 2)).toBe(true);
    expect(shellTooOld(withBridge(2), 2)).toBe(false);
    // No answer (a browser, a busy shell): nothing to say.
    expect(shellTooOld(null, 2)).toBe(false);
  });
});
