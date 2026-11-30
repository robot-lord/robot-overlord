// The compose card's Send (term/compose.ts): paste, a gap, Enter, and the
// draft kept until the screen shows the text arrived; the drafts per
// session.

import { describe, expect, it } from "vitest";
import {
  type DeliverIo,
  deliver,
  deliverFelt,
  deliveryHaptic,
  draftOf,
  keepDraft,
  occurrences,
  PASTE_ENTER_GAP_MS,
  probeOf,
} from "../src/term/compose";

/** A pane whose screen is a string; `after` runs on each step. */
function pane(o: { screen?: string; paste?: boolean; enter?: boolean } = {}) {
  const sent: string[] = [];
  let screen = o.screen ?? "";
  let linked = true;
  let clock = 0;
  const waits: number[] = [];
  const io: DeliverIo = {
    paste: (t) => {
      if (o.paste === false) return false;
      sent.push(`paste:${t}`);
      return true;
    },
    enter: () => {
      if (o.enter === false) return false;
      sent.push("enter");
      return true;
    },
    screen: () => screen,
    linked: () => linked,
  };
  const opts = {
    sleep: async (ms: number) => {
      waits.push(ms);
      clock += ms;
    },
    now: () => clock,
    timeoutMs: 1000,
  };
  return {
    io,
    opts,
    sent,
    waits,
    show: (s: string) => {
      screen = s;
    },
    drop: () => {
      linked = false;
    },
  };
}

describe("what Send looks for", () => {
  it("is the first non-blank line, white space removed, its start", () => {
    expect(probeOf("\n  run the tests\nand fix them")).toBe("runthetests");
    expect(probeOf("   \n\n")).toBeNull();
    expect(probeOf("a".repeat(100))).toHaveLength(24);
  });

  it("counts it on a screen however it wraps", () => {
    expect(occurrences("> run the\n  tests\n> run the tests", "runthetests")).toBe(2);
    expect(occurrences("nothing", "runthetests")).toBe(0);
  });
});

describe("Send", () => {
  it("pastes, waits the gap, presses Enter, and says arrived once the text shows", async () => {
    const p = pane({ screen: "> " });
    const io = { ...p.io, enter: () => p.io.enter() && (p.show("> run the tests\nok"), true) };
    expect(await deliver("run the tests", io, p.opts)).toBe("arrived");
    expect(p.sent).toEqual(["paste:run the tests", "enter"]);
    expect(p.waits[0]).toBe(PASTE_ENTER_GAP_MS);
  });

  it("doesn't count text that was on screen before (a line sent earlier)", async () => {
    const p = pane({ screen: "> run the tests\n> " });
    expect(await deliver("run the tests", p.io, p.opts)).toBe("unsure");
  });

  it("isn't sure when the text never shows, or shows and is cleared", async () => {
    const p = pane();
    expect(await deliver("lost in transit", p.io, p.opts)).toBe("unsure");
    // An echo cleared within the settle doesn't count: the screen is read after it.
    const q = pane();
    const io = {
      ...q.io,
      paste: (t: string) => (q.show(t), q.io.paste(t)),
      enter: () => (q.show(""), q.io.enter()),
    };
    expect(await deliver("cleared at once", io, q.opts)).toBe("unsure");
  });

  it("isn't sure when the link drops or the Enter is refused", async () => {
    const p = pane();
    p.drop();
    expect(await deliver("anything", p.io, p.opts)).toBe("unsure");
    const q = pane({ enter: false });
    expect(await deliver("anything", q.io, q.opts)).toBe("unsure");
  });

  it("is refused, sending nothing, when the paste is (another screen holds the pane)", async () => {
    const p = pane({ paste: false });
    expect(await deliver("anything", p.io, p.opts)).toBe("refused");
    expect(p.sent).toEqual([]);
  });
});

describe("Send's haptic", () => {
  it("is an error when refused, a warning when unsure, nothing when it arrived", async () => {
    expect(deliveryHaptic("refused")).toBe("error");
    expect(deliveryHaptic("unsure")).toBe("warning");
    expect(deliveryHaptic("arrived")).toBeNull();

    const felt: string[] = [];
    const feel = (k: string) => felt.push(k);
    const refused = pane({ paste: false });
    expect(await deliverFelt("x", refused.io, feel, refused.opts)).toBe("refused");
    expect(felt).toEqual(["error"]);
    const unsure = pane();
    expect(await deliverFelt("lost", unsure.io, feel, unsure.opts)).toBe("unsure");
    expect(felt).toEqual(["error", "warning"]);
    const ok = pane({ screen: "> " });
    const io = { ...ok.io, enter: () => ok.io.enter() && (ok.show("> sent\nok"), true) };
    expect(await deliverFelt("sent", io, feel, ok.opts)).toBe("arrived");
    // Silence means it worked.
    expect(felt).toEqual(["error", "warning"]);
    // No shell that plays them (the desktop bridge): nothing to call.
    expect(await deliverFelt("x", pane({ paste: false }).io, null)).toBe("refused");
  });
});

describe("drafts", () => {
  it("are kept per session, and an empty one is forgotten", () => {
    keepDraft("s1", "half a thought");
    keepDraft("s2", "another");
    expect(draftOf("s1")).toBe("half a thought");
    expect(draftOf("s2")).toBe("another");
    keepDraft("s1", "");
    expect(draftOf("s1")).toBe("");
    expect(draftOf(null)).toBe("");
    keepDraft(null, "nowhere");
    expect(draftOf(null)).toBe("");
  });
});
