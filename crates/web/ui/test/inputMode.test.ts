// The phone's input modes (term/inputMode.ts): Voice or Keys, kept per
// device, Voice only where the app dictates; when the draft card shows.

import { describe, expect, it } from "vitest";
import { cardFor, loadMode, modeFor, saveMode, tapTypes } from "../src/term/inputMode";

function memory() {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
  };
}

describe("input mode", () => {
  it("is Voice until picked where the app dictates, else Keys", () => {
    expect(modeFor(null, true)).toBe("voice");
    expect(modeFor(null, false)).toBe("keys");
  });

  it("keeps the picked mode, but never Voice without dictation", () => {
    expect(modeFor("keys", true)).toBe("keys");
    expect(modeFor("voice", true)).toBe("voice");
    expect(modeFor("voice", false)).toBe("keys");
  });

  it("is kept on the device across panes and restarts", () => {
    const s = memory();
    expect(loadMode(s)).toBeNull();
    saveMode(s, "keys");
    expect(loadMode(s)).toBe("keys");
    // A fresh read (a new pane, the app started again) sees the same.
    expect(modeFor(loadMode(s), true)).toBe("keys");
    saveMode(s, "voice");
    expect(modeFor(loadMode(s), true)).toBe("voice");
  });

  it("ignores what it can't read or keep", () => {
    const bad = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      },
    };
    expect(loadMode(bad)).toBeNull();
    expect(() => saveMode(bad, "keys")).not.toThrow();
    expect(loadMode(null)).toBeNull();
    expect(loadMode({ getItem: () => "loud", setItem: () => {} })).toBeNull();
  });

  it("lets a tap on the terminal type only in Keys", () => {
    expect(tapTypes("keys")).toBe(true);
    expect(tapTypes("voice")).toBe(false);
  });
});

describe("draft card", () => {
  const base = { draft: "", said: null, listening: false, editing: false };

  it("shows nothing with no draft and no dictation", () => {
    expect(cardFor(base)).toEqual({ kind: "none" });
  });

  it("shows the draft and what is being said while dictating", () => {
    expect(cardFor({ ...base, draft: "git", said: "status", listening: true })).toEqual({
      kind: "live",
      draft: "git",
      said: "status",
      listening: true,
    });
    expect(cardFor({ ...base, said: "", listening: false }).kind).toBe("live");
  });

  it("holds finished text, or opens empty to type into", () => {
    expect(cardFor({ ...base, draft: "run the tests" })).toEqual({
      kind: "draft",
      text: "run the tests",
    });
    expect(cardFor({ ...base, editing: true })).toEqual({ kind: "draft", text: "" });
  });
});
