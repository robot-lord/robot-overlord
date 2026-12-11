// The phone's own screens by event sequence: pairing from the first
// screen to the list (and its failures), the connection in words, and
// the status screen's facts.

import { describe, expect, it } from "vitest";
import {
  appendDictated,
  canDictate,
  canHaptic,
  connBad,
  connTone,
  connWords,
  debugBuild,
  deviceName,
  dictationTail,
  dictationWords,
  keyboardUp,
  keysWords,
  Phone,
  relayName,
  screen,
  spaced,
  viewportVars,
  waitingWords,
} from "../src/phone";
import type { AppEvent, ConnKind } from "../src/proto";

function run(events: AppEvent[]): Phone {
  const p = new Phone();
  for (const e of events) p.apply(e);
  return p;
}

const shown = (p: Phone) => screen(p.conn.value, p.pairing.value);

describe("pairing", () => {
  it("goes from Scan to the list", () => {
    const p = new Phone();
    expect(shown(p)).toBe("starting");
    p.apply({ event: "conn", state: "unpaired" });
    expect([shown(p), p.pairing.value]).toEqual(["pair", { kind: "start", reason: null }]);
    p.apply({
      event: "pairing",
      state: "scanned",
      relay: "https://relay.example.com",
      name: "Brandon's iPhone with a name much longer than forty characters",
    });
    expect(p.pairing.value).toEqual({
      kind: "scanned",
      relay: "https://relay.example.com",
      name: "Brandon's iPhone with a name much longer",
    });
    expect(relayName("https://relay.example.com/")).toBe("relay.example.com");
    p.apply({ event: "pairing", state: "connecting" });
    expect([shown(p), p.pairing.value.kind]).toEqual(["pair", "connecting"]);
    p.apply({ event: "pairing", state: "waiting", code: "123456" });
    expect(p.pairing.value).toEqual({ kind: "waiting", code: "123456" });
    expect(spaced("123456")).toBe("123 456");
    // Still unpaired until the engine says otherwise: the code stays up.
    p.apply({ event: "conn", state: "unpaired" });
    expect(shown(p)).toBe("pair");
    p.apply({ event: "pairing", state: "done" });
    p.apply({ event: "conn", state: "connecting", host: "laptop" });
    expect(shown(p)).toBe("main");
    p.apply({ event: "conn", state: "live", host: "laptop" });
    expect(shown(p)).toBe("main");
  });

  it("back to the first screen with the reason when it fails", () => {
    const rejected = run([
      { event: "conn", state: "unpaired" },
      { event: "pairing", state: "scanned", relay: "https://r.example", name: "phone" },
      { event: "pairing", state: "waiting", code: "123456" },
      { event: "pairing", state: "rejected" },
    ]);
    expect(shown(rejected)).toBe("pair");
    expect(rejected.pairing.value).toEqual({
      kind: "start",
      reason: "Your computer turned this device down.",
    });
    const failed = run([
      { event: "conn", state: "unpaired" },
      { event: "pairing", state: "connecting" },
      { event: "pairing", state: "failed", reason: "the code has expired: make a new one" },
    ]);
    expect(failed.pairing.value).toEqual({
      kind: "start",
      reason: "the code has expired: make a new one",
    });
  });

  it("revoked: says so, and offers to pair again", () => {
    const p = run([
      { event: "conn", state: "live", host: "laptop" },
      { event: "conn", state: "revoked" },
    ]);
    expect(shown(p)).toBe("pair");
    expect(p.pairing.value).toEqual({
      kind: "start",
      reason: "This device is no longer paired with laptop. Pair it again to use it.",
    });
  });

  it("revoked once its lifetime ended: says the pairing expired", () => {
    const p = run([
      { event: "conn", state: "live", host: "laptop" },
      { event: "conn", state: "revoked", expired: true },
    ]);
    expect(shown(p)).toBe("pair");
    expect(p.pairing.value).toEqual({
      kind: "start",
      reason: "This device's pairing with laptop expired. Pair it again to use it.",
    });
    expect(connWords({ event: "conn", state: "revoked", host: "laptop", expired: true })).toBe(
      "this device's pairing with laptop expired",
    );
    expect(connWords({ event: "conn", state: "revoked", host: "laptop" })).toBe(
      "laptop no longer knows this device",
    );
  });

  it("unpaired after being paired: the first screen, no old reason", () => {
    const p = run([
      { event: "conn", state: "unpaired" },
      { event: "pairing", state: "done" },
      { event: "conn", state: "live", host: "laptop" },
      { event: "conn", state: "unpaired" },
    ]);
    expect(p.pairing.value).toEqual({ kind: "start", reason: null });
    expect(shown(p)).toBe("pair");
  });

  it("names are trimmed and at most 40 characters", () => {
    expect(deviceName("  pixel  ")).toBe("pixel");
    expect(deviceName("é".repeat(50))).toBe("é".repeat(40));
  });
});

const words = (state: ConnKind, detail?: string) =>
  connWords({ event: "conn", state, host: "laptop", ...(detail ? { detail } : {}) });

describe("the connection in words", () => {
  it("names the host in each state", () => {
    expect(connWords(null)).toBe("starting…");
    expect(words("live")).toBe("laptop: connected");
    expect(words("connecting")).toBe("connecting to laptop…");
    expect(words("relay")).toBe("reached the relay, waiting for laptop…");
    expect(words("host_offline")).toBe("laptop is offline");
    expect(words("offline")).toBe("no network");
    expect(words("update_app")).toBe("update this app to talk to laptop");
    expect(words("update_host")).toBe("update rlord on laptop");
    expect(words("wrong_relay", "pin mismatch")).toBe(
      "the relay isn't the one laptop uses: pair again (pin mismatch)",
    );
    expect(connWords({ event: "conn", state: "connecting" })).toBe("connecting to your computer…");
    expect(connBad("suspended")).toBe(true);
    expect(connBad("host_offline")).toBe(false);
  });
});

describe("the connection's tone", () => {
  it("is one of four looks for every state", () => {
    expect(connTone(null)).toBe("wait");
    const want: Record<ConnKind, string> = {
      unpaired: "wait",
      offline: "down",
      connecting: "wait",
      relay: "wait",
      host_offline: "down",
      live: "ok",
      wrong_relay: "bad",
      revoked: "bad",
      update_app: "bad",
      update_host: "bad",
      suspended: "bad",
    };
    for (const [k, v] of Object.entries(want)) {
      expect(connTone({ event: "conn", state: k as ConnKind })).toBe(v);
    }
  });
});

describe("the status screen", () => {
  it("keeps the engine's status and the shell's settings", () => {
    const p = run([
      { event: "conn", state: "live", host: "laptop", relay: "https://relay.example.com" },
      {
        event: "status",
        host: "laptop",
        relay: "https://relay.example.com",
        state: "live",
        device_id: "ab12cd34ef560789",
        device_name: "iPhone",
        keys: "software",
        version: "1.3.0",
        api: { min: 1, max: 1 },
      },
      { event: "settings", app_lock: true, notifications: false, platform: "ios" },
    ]);
    expect(p.status.value?.device_id).toBe("ab12cd34ef560789");
    expect(keysWords(p.status.value?.keys ?? "hardware")).toContain("software");
    expect(keysWords("hardware")).toBe("in the phone's secure hardware");
    expect(p.settings.value).toMatchObject({ app_lock: true, notifications: false });
  });

  it("lays the app over what the keyboard leaves", () => {
    expect(viewportVars({ height: 512.4, offsetTop: 0 })).toEqual({
      "--vvh": "512px",
      "--vvtop": "0px",
    });
    expect(viewportVars({ height: 300, offsetTop: -3 })["--vvtop"]).toBe("0px");
  });

  it("tells the keyboard from the browser's own bars", () => {
    expect(keyboardUp(844, 844)).toBe(false);
    expect(keyboardUp(844, 790)).toBe(false);
    expect(keyboardUp(844, 508)).toBe(true);
  });
});

describe("the outbox's line and debug builds", () => {
  it("a described new session waiting says where it is", () => {
    const at = 1;
    expect(waitingWords({ id: "a", op: "overlord.new_session", at, state: "waiting" })).toBe(
      "New session · waiting to be sent",
    );
    expect(
      waitingWords({ id: "b", op: "overlord.new_session", text: "fix it", at, state: "running" }),
    ).toBe("New session: fix it · your computer has it");
    expect(
      waitingWords({
        id: "c",
        op: "overlord.new_session",
        at,
        state: "failed",
        error: { code: "expired", message: "not answered in 24 hours" },
      }),
    ).toBe("New session · not answered in 24 hours");
  });

  it("panes mirror their text only in a debug build or the desktop bridge", () => {
    const s = { event: "settings", app_lock: false, notifications: false } as const;
    expect(debugBuild(null)).toBe(false);
    expect(debugBuild({ ...s, platform: "ios" })).toBe(false);
    expect(debugBuild({ ...s, platform: "ios", debug: true })).toBe(true);
    expect(debugBuild({ ...s, platform: "bridge" })).toBe(true);
  });

  it("shows the microphone only when the shell says it can dictate", () => {
    const s = { event: "settings", app_lock: false, notifications: false } as const;
    expect(canDictate(null)).toBe(false);
    expect(canDictate({ ...s, platform: "ios" })).toBe(false);
    expect(canDictate({ ...s, platform: "bridge" })).toBe(false);
    expect(canDictate({ ...s, platform: "ios", dictation: true })).toBe(true);
  });

  it("asks for haptics only in the iOS app (not the desktop bridge)", () => {
    const s = { event: "settings", app_lock: false, notifications: false } as const;
    expect(canHaptic(null)).toBe(false);
    expect(canHaptic({ ...s, platform: "bridge" })).toBe(false);
    expect(canHaptic({ ...s, platform: "android" })).toBe(false);
    expect(canHaptic({ ...s, platform: "ios" })).toBe(true);
  });
});

describe("dictation", () => {
  it("keeps the shell's last event, and nothing after a cancel", () => {
    const p = run([{ event: "dictation", state: "listening", text: "", model: "loading" }]);
    expect(p.dictation.value && dictationWords(p.dictation.value)).toBe(
      "Listening (voice is getting ready)…",
    );
    p.apply({ event: "dictation", state: "listening", text: "run the tests", model: "ready" });
    expect(p.dictation.value && dictationWords(p.dictation.value)).toBe("run the tests");
    p.apply({ event: "dictation", state: "working", text: "run the tests" });
    expect(p.dictation.value && dictationWords(p.dictation.value)).toBe("run the tests …");
    p.apply({ event: "dictation", state: "idle" });
    expect(p.dictation.value).toBeNull();
    p.apply({ event: "dictation", state: "error", error: "denied", message: "no mic" });
    expect(p.dictation.value && dictationWords(p.dictation.value)).toBe("no mic");
  });

  it("keeps the model's state apart from what is under way", () => {
    const p = run([]);
    expect(p.voice.value).toBeNull();
    p.apply({ event: "dictation", state: "model", model: "loading", first: true });
    expect(p.voice.value).toEqual({ model: "loading", first: true });
    expect(p.dictation.value).toBeNull();
    // Tapped while it loads: listening at once, the model still loading.
    p.apply({ event: "dictation", state: "listening", text: "", model: "loading", first: true });
    expect(p.dictation.value?.state).toBe("listening");
    // Ready mid-recording: the recording carries on.
    p.apply({ event: "dictation", state: "model", model: "ready" });
    expect(p.voice.value).toEqual({ model: "ready", first: false });
    expect(p.dictation.value?.state).toBe("listening");
    p.apply({ event: "dictation", state: "listening", text: "hi", model: "ready" });
    expect(p.dictation.value && dictationWords(p.dictation.value)).toBe("hi");
    // A failed load (then a cancel): the model says failed, nothing under way.
    p.apply({ event: "dictation", state: "model", model: "failed" });
    p.apply({ event: "dictation", state: "idle", model: "failed" });
    expect(p.voice.value).toEqual({ model: "failed", first: false });
    expect(p.dictation.value).toBeNull();
    // An event without the field leaves the model's state as it was.
    p.apply({ event: "dictation", state: "idle" });
    expect(p.voice.value?.model).toBe("failed");
  });

  it("shows the end of a long text, cut at a word", () => {
    expect(dictationTail("short")).toBe("short");
    const long = `${"word ".repeat(60)}the end`;
    const t = dictationTail(long, 40);
    expect(t.startsWith("…")).toBe(true);
    expect(t.endsWith("the end")).toBe(true);
    expect(t.length).toBeLessThanOrEqual(41);
    expect(t.slice(1).startsWith("word")).toBe(true);
  });

  it("adds dictated text after what the draft holds", () => {
    expect(appendDictated("", " hello ")).toBe("hello");
    expect(appendDictated("git", "status")).toBe("git status");
    expect(appendDictated("git ", "status")).toBe("git status");
    expect(appendDictated("keep", "  ")).toBe("keep");
  });
});

describe("the shell's back swipe", () => {
  it("calls the page's back, and nothing else changes", () => {
    const p = new Phone();
    let backs = 0;
    p.apply({ event: "back" });
    p.onBack = () => {
      backs += 1;
    };
    p.apply({ event: "back" });
    expect(backs).toBe(1);
    expect(p.conn.value).toBeNull();
  });
});
