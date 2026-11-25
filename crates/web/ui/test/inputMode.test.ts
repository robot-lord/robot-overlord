// The phone's input modes (term/inputMode.ts): the dock or terminal
// typing, kept per device, the dock by default; when the draft card shows.

import { describe, expect, it } from "vitest";
import {
  cardFor,
  loadMode,
  modeFor,
  parseMode,
  previewWaits,
  saveMode,
  tapTypes,
  voiceLine,
} from "../src/term/inputMode";
import type { VoiceModel } from "../src/proto";

function memory() {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
  };
}

describe("input mode", () => {
  it("is the dock until terminal typing is picked, with or without dictation", () => {
    expect(modeFor(null)).toBe("dock");
    expect(modeFor("terminal")).toBe("terminal");
    expect(modeFor("dock")).toBe("dock");
  });

  it("reads the older Voice and Keys as the dock", () => {
    expect(parseMode("voice")).toBe("dock");
    expect(parseMode("keys")).toBe("dock");
    expect(parseMode("dock")).toBe("dock");
    expect(parseMode("terminal")).toBe("terminal");
    expect(parseMode("loud")).toBeNull();
    expect(parseMode(null)).toBeNull();
  });

  it("is kept on the device across panes and restarts", () => {
    const s = memory();
    expect(loadMode(s)).toBeNull();
    saveMode(s, "terminal");
    expect(loadMode(s)).toBe("terminal");
    // A fresh read (a new pane, the app started again) sees the same.
    expect(modeFor(loadMode(s))).toBe("terminal");
    saveMode(s, "dock");
    expect(modeFor(loadMode(s))).toBe("dock");
    s.setItem("rlord.inputMode", "keys");
    expect(modeFor(loadMode(s))).toBe("dock");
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
    expect(() => saveMode(bad, "terminal")).not.toThrow();
    expect(loadMode(null)).toBeNull();
    expect(loadMode({ getItem: () => "loud", setItem: () => {} })).toBeNull();
  });

  it("lets a tap on the terminal type only in terminal typing", () => {
    expect(tapTypes("terminal")).toBe(true);
    expect(tapTypes("dock")).toBe(false);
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

const at = (model: VoiceModel, first = false) => ({ model, first });

describe("the speech model's line", () => {
  it("says voice is getting ready, and that the first time takes longer", () => {
    expect(voiceLine({ voice: at("loading"), live: false, justReady: false })).toEqual({
      kind: "loading",
      first: false,
    });
    expect(voiceLine({ voice: at("loading", true), live: false, justReady: false })).toEqual({
      kind: "loading",
      first: true,
    });
  });

  it("says ready only for a moment, and nothing for a model not loaded", () => {
    expect(voiceLine({ voice: at("ready"), live: false, justReady: true })).toEqual({
      kind: "ready",
    });
    expect(voiceLine({ voice: at("ready"), live: false, justReady: false })).toEqual({
      kind: "none",
    });
    expect(voiceLine({ voice: at("cold"), live: false, justReady: false })).toEqual({
      kind: "none",
    });
    expect(voiceLine({ voice: null, live: false, justReady: false })).toEqual({ kind: "none" });
  });

  it("offers Retry after a failed load", () => {
    expect(voiceLine({ voice: at("failed"), live: false, justReady: false })).toEqual({
      kind: "failed",
    });
  });

  it("steps aside while dictating: the live card says it", () => {
    expect(voiceLine({ voice: at("loading", true), live: true, justReady: false })).toEqual({
      kind: "none",
    });
  });

  it("tells the listening card the preview waits for the model", () => {
    expect(previewWaits(true, at("loading"))).toBe(true);
    expect(previewWaits(true, at("ready"))).toBe(false);
    expect(previewWaits(false, at("loading"))).toBe(false);
    expect(previewWaits(true, null)).toBe(false);
  });
});
