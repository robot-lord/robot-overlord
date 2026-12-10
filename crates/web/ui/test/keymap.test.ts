// The desktop page's keys from the daemon's key rows (keys.list; the
// fixture is the daemon's real answer, written by web_api.rs).

import { describe, expect, it } from "vitest";
import {
  type Chord,
  digit,
  EDITOR_KEY,
  eventChord,
  type KeyEventLike,
  keymap,
  listAction,
  pageAction,
  parseSpec,
  helpSections,
} from "../src/desktop/keymap";
import type { KeyRow } from "../src/proto";
import fixture from "./fixtures/keys_list.json";

const rows: KeyRow[] = fixture.keys;

const ev = (key: string, more: Partial<KeyEventLike> = {}): KeyEventLike => ({
  key,
  code: "",
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  shiftKey: false,
  ...more,
});
const c = (key: string, ctrl = false, alt = false): Chord => ({ key, ctrl, alt });

/** The rows with one key changed (as config.toml would). */
function moved(id: string, spec: string): KeyRow[] {
  return rows.map((r) => (r.id === id ? { ...r, spec, key: spec } : r));
}

describe("parseSpec", () => {
  it("reads both of the config's spellings", () => {
    expect(parseSpec("alt-d")).toEqual(c("d", false, true));
    expect(parseSpec("M-d")).toEqual(c("d", false, true));
    expect(parseSpec("ctrl-q")).toEqual(c("q", true));
    expect(parseSpec("C-Q")).toEqual(c("q", true));
    expect(parseSpec("M-C-x")).toEqual(c("x", true, true));
    expect(parseSpec("R")).toEqual(c("R"));
    expect(parseSpec("enter")).toEqual(c("enter"));
    expect(parseSpec("Escape")).toEqual(c("esc"));
    expect(parseSpec("tab")).toEqual(c("tab"));
    expect(parseSpec("#")).toEqual(c("#"));
    expect(parseSpec("F5")).toEqual(c("f5"));
    expect(parseSpec("PPage")).toEqual(c("pageup"));
  });
  it("is null when off or unknown", () => {
    expect(parseSpec("")).toBeNull();
    expect(parseSpec("  ")).toBeNull();
    expect(parseSpec("hyper-x")).toBeNull();
    expect(parseSpec("f13")).toBeNull();
  });
});

describe("eventChord", () => {
  it("reads a Mac's Option letters by the key, not the character typed", () => {
    expect(eventChord(ev("∂", { code: "KeyD", altKey: true }))).toEqual(c("d", false, true));
    expect(eventChord(ev("Î", { code: "KeyD", altKey: true, shiftKey: true }))).toEqual(
      c("D", false, true),
    );
    expect(eventChord(ev("d", { code: "KeyD", altKey: true }))).toEqual(c("d", false, true));
  });
  it("reads Ctrl letters lower case", () => {
    expect(eventChord(ev("g", { code: "KeyG", ctrlKey: true }))).toEqual(EDITOR_KEY);
    expect(eventChord(ev("G", { code: "KeyG", ctrlKey: true, shiftKey: true }))).toEqual(
      EDITOR_KEY,
    );
  });
  it("reads plain keys by the character", () => {
    expect(eventChord(ev("j", { code: "KeyJ" }))).toEqual(c("j"));
    expect(eventChord(ev("G", { code: "KeyG", shiftKey: true }))).toEqual(c("G"));
    expect(eventChord(ev("?", { code: "Slash", shiftKey: true }))).toEqual(c("?"));
    expect(eventChord(ev("#", { code: "Digit3", shiftKey: true }))).toEqual(c("#"));
    expect(eventChord(ev("Enter"))).toEqual(c("enter"));
    expect(eventChord(ev("Escape"))).toEqual(c("esc"));
    expect(eventChord(ev("ArrowDown"))).toEqual(c("down"));
    expect(eventChord(ev(" "))).toEqual(c("space"));
    expect(eventChord(ev("F2"))).toEqual(c("f2"));
  });
  it("leaves Cmd, lone modifiers and dead keys alone", () => {
    expect(eventChord(ev("w", { code: "KeyW", metaKey: true }))).toBeNull();
    expect(eventChord(ev("Shift", { shiftKey: true }))).toBeNull();
    expect(eventChord(ev("Alt", { altKey: true }))).toBeNull();
    expect(eventChord(ev("Dead", { code: "KeyE", altKey: false }))).toBeNull();
  });
});

describe("keymap", () => {
  const km = keymap(rows);
  it("takes rlord's tmux keys as page keys", () => {
    expect(pageAction(km, c("d", false, true))).toBe("back");
    expect(pageAction(km, c("o", false, true))).toBe("overlord");
    expect(pageAction(km, c("t", false, true))).toBe("take");
    // next and prev are off by default; `[web]` has the page's own three.
    expect(km.page.map((b) => b.action).toSorted()).toEqual([
      "back",
      "needs",
      "overlord",
      "previous",
      "switcher",
      "take",
    ]);
  });
  it("takes the page's own keys from [web]", () => {
    expect(pageAction(km, c("k", false, true))).toBe("switcher");
    expect(pageAction(km, c("l", false, true))).toBe("previous");
    expect(pageAction(km, c("j", false, true))).toBe("needs");
    // (The fixture is written on macOS or Linux: either label.)
    expect(["Alt-k", "⌥k"]).toContain(km.page.find((b) => b.action === "switcher")?.label);
    // Moved in config.toml, they move; off, they're gone.
    const m = keymap(moved("web.switcher", "alt-y"));
    expect(pageAction(m, c("y", false, true))).toBe("switcher");
    expect(pageAction(m, c("k", false, true))).toBeNull();
    expect(keymap(moved("web.next_waiting", "")).page.some((b) => b.action === "needs")).toBe(
      false,
    );
    // A tmux key on the same chord wins (it comes first).
    const k = keymap(moved("tmux.back", "alt-k"));
    expect(pageAction(k, c("k", false, true))).toBe("back");
  });
  it("never takes the agent's $EDITOR key", () => {
    expect(pageAction(km, EDITOR_KEY)).toBeNull();
    expect(pageAction(keymap(moved("tmux.back", "ctrl-g")), EDITOR_KEY)).toBeNull();
  });
  it("never takes a plain key from typing in a pane", () => {
    const k = keymap(moved("tmux.next", "n"));
    expect(pageAction(k, c("n"))).toBeNull();
    expect(pageAction(keymap(moved("tmux.next", "F6")), c("f6"))).toBe("next");
  });
  it("takes the TUI's list keys", () => {
    expect(listAction(km, c("j"))).toBe("down");
    expect(listAction(km, c("k"))).toBe("up");
    expect(listAction(km, c("g"))).toBe("top");
    expect(listAction(km, c("G"))).toBe("bottom");
    expect(listAction(km, c("enter"))).toBe("attach");
    expect(listAction(km, c("/"))).toBe("filter");
    expect(listAction(km, c("x"))).toBe("archive");
    expect(listAction(km, c("S"))).toBe("stop");
    expect(listAction(km, c("#"))).toBe("tags");
    expect(listAction(km, c("?"))).toBe("help");
    expect(listAction(km, c("tab"))).toBe("switch_tab");
    expect(listAction(km, c("o", false, true))).toBe("overlord");
    // Fixed ones beside them.
    expect(listAction(km, c("down"))).toBe("down");
    expect(listAction(km, c("h"))).toBe("sessions_tab");
    // The log key (nav.ts reads it as "into the group" on the group column).
    expect(listAction(km, c("l"))).toBe("toggle_log");
    // The launcher opens the switcher; b hides the list, i the details (the page's own).
    expect(listAction(km, c(":"))).toBe("command");
    expect(listAction(km, c("b"))).toBe("sidebar");
    expect(listAction(km, c("i"))).toBe("details");
    // The TUI's fixed keys on the group column.
    expect(listAction(km, c("K"))).toBe("fav_up");
    expect(listAction(km, c("J"))).toBe("fav_down");
    // Not on the page: quit.
    expect(listAction(km, c("l", true))).toBeNull();
    expect(listAction(km, c("Q"))).toBeNull();
  });
  it("follows a key the user moved", () => {
    const k = keymap(moved("keys.archive", "X"));
    expect(listAction(k, c("X"))).toBe("archive");
    expect(listAction(k, c("x"))).toBeNull();
    const b = keymap(moved("tmux.back", "alt-b"));
    expect(pageAction(b, c("b", false, true))).toBe("back");
    expect(pageAction(b, c("d", false, true))).toBeNull();
  });
  it("leaves out keys that are off", () => {
    const k = keymap(moved("keys.stop", ""));
    expect(k.list.some((b) => b.action === "stop")).toBe(false);
  });
  it("reads digits", () => {
    expect(digit(c("1"))).toBe(1);
    expect(digit(c("9"))).toBe(9);
    expect(digit(c("0"))).toBeNull();
    expect(digit(c("1", false, true))).toBeNull();
  });
  it("lists every key in the help, from the same bindings", () => {
    const help = helpSections(km, true);
    const all = help.flatMap((s) => s.lines.map((l) => l.keys));
    for (const b of [...km.page, ...km.list]) expect(all).toContain(b.label);
    expect(all).toContain("⌃G");
    expect(helpSections(km, false).flatMap((s) => s.lines.map((l) => l.keys))).toContain("Ctrl-G");
  });
});
