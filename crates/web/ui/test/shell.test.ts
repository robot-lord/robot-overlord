import { describe, expect, it } from "vitest";
import { findShell, Reauth, type ShellMessage } from "../src/desktop/shell";

function harness() {
  const sent: ShellMessage[] = [];
  const timers: { f: () => void; ms: number; live: boolean }[] = [];
  const r = new Reauth(
    { post: (m) => sent.push(m) },
    5000,
    (f, ms) => {
      timers.push({ f, ms, live: true });
      return (timers.length - 1) as unknown as ReturnType<typeof setTimeout>;
    },
    (t) => {
      const x = timers[t as unknown as number];
      if (x) x.live = false;
    },
  );
  const fire = () => {
    for (const t of timers) {
      if (t.live) {
        t.live = false;
        t.f();
      }
    }
  };
  return { r, sent, timers, fire };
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
