// The compose card's Send (term/compose.ts): paste, a gap, Enter, and the
// draft kept until the screen shows the text arrived; the drafts per
// session.

import { Terminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";
import {
  after,
  type DeliverIo,
  deliver,
  deliverFelt,
  deliveryHaptic,
  draftOf,
  keepDraft,
  occurrences,
  PASTE_ENTER_GAP_MS,
  pageText,
  placeholder,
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

/** A Claude Code-like screen: history, an input box holding `input`, a footer. */
function tui(history: string[], input: string[], busy = false): string {
  return [
    ...history,
    ...(busy ? ["", "* Thinking... (esc to interrupt)"] : []),
    "",
    "-".repeat(40),
    ...input.map((l, i) => `${i === 0 ? ">" : " "} ${l}`),
    "-".repeat(40),
    "  ? for shortcuts",
  ].join("\n");
}

describe("the echo and the Enter", () => {
  it("reads what follows the last copy, white space ignored", () => {
    expect(after("a run it b\nrun it\n  c d", "runit")).toBe("cd");
    expect(after("nothing", "runit")).toBeNull();
  });

  it("finds the placeholder the paste added, not one already in the history", () => {
    const before = tui(["> [Pasted text #1 +30 lines]"], [""]);
    const box = tui(["> [Pasted text #1 +30 lines]"], ["[Pasted text #1 +12 lines]"]);
    expect(placeholder(before, box)).toBe("[Pastedtext#1+12lines]");
    expect(placeholder(before, before)).toBeNull();
    expect(placeholder("", "[Pasted Content 1234 chars]")).toBe("[PastedContent1234chars]");
  });

  it("reads the pane's bottom page however far back the view is", async () => {
    const t = new Terminal({ cols: 20, rows: 4, scrollback: 100, allowProposedApi: true });
    await new Promise<void>((r) =>
      t.write(Array.from({ length: 30 }, (_, i) => `line ${i}`).join("\r\n"), r),
    );
    t.scrollLines(-10);
    const b = t.buffer.active;
    expect(pageText(b, b.viewportY, t.rows)).not.toContain("line 29");
    expect(pageText(b, b.baseY, t.rows).split("\n")).toEqual([
      "line 26",
      "line 27",
      "line 28",
      "line 29",
    ]);
    t.dispose();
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

  it("presses Enter once the paste shows and has stopped changing", async () => {
    const p = pane({ screen: tui(["earlier"], [""]) });
    let polls = 0;
    const io = {
      ...p.io,
      // The echo comes in two draws, a poll apart.
      screen: () => {
        polls += 1;
        if (p.sent.length === 1 && polls === 3) p.show(tui(["earlier"], ["run the"]));
        if (p.sent.length === 1 && polls === 4) p.show(tui(["earlier"], ["run the tests"]));
        return p.io.screen();
      },
      enter: () => {
        expect(p.io.screen()).toBe(tui(["earlier"], ["run the tests"]));
        p.show(tui(["earlier", "> run the tests"], [""], true));
        return p.io.enter();
      },
    };
    expect(await deliver("run the tests", io, p.opts)).toBe("arrived");
  });

  it("says arrived when the Enter moves the echo into the history (no second copy)", async () => {
    const p = pane({ screen: tui(["earlier"], [""]) });
    const io = {
      ...p.io,
      paste: (t: string) => (
        p.show(tui(["earlier"], ["run the tests", "and fix them"])), p.io.paste(t)
      ),
      enter: () => (
        p.show(tui(["earlier", "> run the tests", "  and fix them"], [""], true)), p.io.enter()
      ),
    };
    expect(await deliver("run the tests\nand fix them", io, p.opts)).toBe("arrived");
  });

  it("isn't sure when the paste echoed but the Enter didn't submit it", async () => {
    // Taken as a newline: the box grows by an empty line, nothing else.
    const p = pane({ screen: tui(["earlier"], [""]) });
    const io = {
      ...p.io,
      paste: (t: string) => (p.show(tui(["earlier"], ["run the tests"])), p.io.paste(t)),
      enter: () => (p.show(tui(["earlier"], ["run the tests", ""])), p.io.enter()),
    };
    expect(await deliver("run the tests", io, p.opts)).toBe("unsure");
    // Or lost: the box still holds it as it was.
    const q = pane({ screen: tui(["earlier"], [""]) });
    const io2 = {
      ...q.io,
      paste: (t: string) => (q.show(tui(["earlier"], ["run the tests"])), q.io.paste(t)),
    };
    expect(await deliver("run the tests", io2, q.opts)).toBe("unsure");
  });

  it("follows the agent's placeholder for a long paste", async () => {
    const text = Array.from({ length: 12 }, (_, i) => `line ${i} of the plan`).join("\n");
    const box = tui(["earlier"], ["[Pasted text #1 +12 lines]"]);
    // Submitted, the history shows the placeholder too...
    const p = pane({ screen: tui(["earlier"], [""]) });
    const io = {
      ...p.io,
      paste: (t: string) => (p.show(box), p.io.paste(t)),
      enter: () => (
        p.show(tui(["earlier", "> [Pasted text #1 +12 lines]"], [""], true)), p.io.enter()
      ),
    };
    expect(await deliver(text, io, p.opts)).toBe("arrived");
    // ...or the text itself.
    const q = pane({ screen: tui(["earlier"], [""]) });
    const io2 = {
      ...q.io,
      paste: (t: string) => (q.show(box), q.io.paste(t)),
      enter: () => (q.show(tui(["earlier", "> line 0 of the plan"], [""], true)), q.io.enter()),
    };
    expect(await deliver(text, io2, q.opts)).toBe("arrived");
    // ...or the text itself, its first line already off the screen (the
    // real Claude Code with a long paste: test/app-term).
    const u = pane({ screen: tui(["earlier"], [""]) });
    const io4 = {
      ...u.io,
      paste: (t: string) => (u.show(box), u.io.paste(t)),
      enter: () => (
        u.show(tui(["  line 10 of the plan", "  line 11 of the plan"], [""], true)), u.io.enter()
      ),
    };
    expect(await deliver(text, io4, u.opts)).toBe("arrived");
    // Not submitted: the placeholder stays in the box.
    const r = pane({ screen: tui(["earlier"], [""]) });
    const io3 = { ...r.io, paste: (t: string) => (r.show(box), r.io.paste(t)) };
    expect(await deliver(text, io3, r.opts)).toBe("unsure");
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
