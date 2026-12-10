// The desktop terminal's own rules (desktop/look.ts): its look, the
// history handed to it, the agent's copy, links and the terminal keys. The
// history is checked in a real (headless) xterm.js: it must end up as
// scrollback, above whatever the pane's tmux client draws next.

import { Terminal } from "@xterm/headless";
import { describe, expect, it } from "vitest";
import {
  cleanFont,
  FONT_FALLBACK,
  fontStack,
  isWebLink,
  loadLook,
  loadTheme,
  mayCopy,
  onlyAltScreen,
  osc52Text,
  PAGE_TOKENS,
  pageTokens,
  pickTheme,
  prefill,
  SIZE_DEFAULT,
  SIZE_MAX,
  stepSize,
  type TermKeyEvent,
  termKey,
  trimEnd,
} from "../src/desktop/look";
import { typedCommands } from "../src/desktop/switch";
import type { TermTheme } from "../src/proto";
import theme from "./fixtures/term_theme.json";

const write = (t: Terminal, s: string): Promise<void> => new Promise((r) => t.write(s, r));

const line = (t: Terminal, y: number): string =>
  t.buffer.active.getLine(y)?.translateToString(true) ?? "";

describe("the look", () => {
  it("keeps the font and size, falling back one by one", () => {
    expect(loadLook(null)).toEqual({ size: SIZE_DEFAULT, font: "" });
    expect(loadLook("not json")).toEqual({ size: SIZE_DEFAULT, font: "" });
    expect(loadLook('{"size": 15, "font": "JetBrains Mono"}')).toEqual({
      size: 15,
      font: "JetBrains Mono",
    });
    expect(loadLook('{"size": 400}').size).toBe(SIZE_MAX);
    expect(loadLook('{"size": "big", "font": 3}')).toEqual({ size: SIZE_DEFAULT, font: "" });
  });
  it("steps the size and resets it", () => {
    expect(stepSize(13, 1)).toBe(14);
    expect(stepSize(13, -1)).toBe(12);
    expect(stepSize(SIZE_MAX, 1)).toBe(SIZE_MAX);
    expect(stepSize(20, 0)).toBe(SIZE_DEFAULT);
  });
  it("takes one font family, safely, before the fallbacks", () => {
    expect(fontStack("")).toBe(FONT_FALLBACK);
    expect(fontStack("Fira Code")).toBe(`"Fira Code", ${FONT_FALLBACK}`);
    expect(cleanFont('x", serif; } body { color: red')).toBe("x serif body color red");
    expect(cleanFont("  Iosevka   Term ")).toBe("Iosevka Term");
  });
  it("follows the browser's appearance for a theme family only", () => {
    const t = theme as TermTheme;
    expect(t.follows).toBe(true);
    expect(pickTheme(t, true).name).toBe("rlord-dark");
    expect(pickTheme(t, false).name).toBe("rlord-light");
    const fixed: TermTheme = { ...t, follows: false };
    expect(pickTheme(fixed, false).name).toBe("rlord-dark");
    // Every colour xterm.js is given is #rrggbb.
    for (const v of Object.values(t.dark.colors)) expect(v).toMatch(/^#[0-9a-f]{6}$/);
  });
});

describe("the page around the terminal", () => {
  const t = theme as TermTheme;
  it("takes every token from the daemon's palette, and the terminal's background", () => {
    const light = new Map(pageTokens(t.light));
    for (const name of PAGE_TOKENS) expect(light.get(`--${name}`)).toBe(t.light.page[name]);
    expect(light.get("--term-bg")).toBe(t.light.colors.background);
    expect(light.get("color-scheme")).toBe("light");
    const dark = new Map(pageTokens(t.dark));
    expect(dark.get("color-scheme")).toBe("dark");
    expect(dark.get("--bg")).toBe("#121214");
    // A light page has lighter shadows.
    expect(light.get("--shadow-c")).not.toBe(dark.get("--shadow-c"));
  });
  it("lets nothing but a known name with a #rrggbb value reach CSS", () => {
    const bad = {
      ...t.dark,
      colors: { background: "red; x: y" },
      page: { bg: "#000000", fg: "url(x)", "evil; a": "#ffffff", panel: "#12345" },
    };
    const got = pageTokens(bad);
    expect(
      got.filter(([k]) => k.startsWith("--") && !["--shadow-c", "--scrim"].includes(k)),
    ).toEqual([["--bg", "#000000"]]);
  });
  it("keeps the last theme across a reload, and drops a bad one", () => {
    expect(loadTheme(JSON.stringify(t))?.dark.name).toBe("rlord-dark");
    expect(loadTheme(null)).toBeNull();
    expect(loadTheme("nope")).toBeNull();
    expect(loadTheme('{"follows": true, "dark": 1, "light": {}}')).toBeNull();
  });
});

describe("history", () => {
  it("trims trailing blanks and keeps the escapes after them", () => {
    expect(trimEnd("abc   ")).toBe("abc");
    expect(trimEnd("\x1b[31mred   \x1b[0m")).toBe("\x1b[31mred\x1b[0m");
    expect(trimEnd("  ")).toBe("");
  });
  it("is nothing for no history, a blank line for one", () => {
    expect(prefill("", 24)).toBe("");
    // One blank line is a line of history.
    expect(prefill("\n", 3)).toBe("\x1b[0m\n\n\n\x1b[H");
  });
  it("lands above the screen the pane's client draws next", async () => {
    const t = new Terminal({ cols: 40, rows: 5, scrollback: 100, allowProposedApi: true });
    const lines = Array.from({ length: 12 }, (_, i) => `\x1b[32mline ${i + 1}\x1b[39m   `);
    await write(t, prefill(`${lines.join("\n")}\n`, t.rows));
    const b = t.buffer.active;
    // Twelve lines of scrollback, a blank screen under them, the cursor home.
    expect(b.baseY).toBe(12);
    expect(line(t, 0)).toBe("line 1");
    expect(line(t, 11)).toBe("line 12");
    expect(b.cursorY).toBe(0);
    // tmux attaches: the alternate screen (which the page ignores; here
    // it isn't), clear, draw. The history stays.
    await write(t, "\x1b[H\x1b[2Jscreen top");
    expect(line(t, 11)).toBe("line 12");
    expect(line(t, 12)).toBe("screen top");
    // A colour never runs on past a line.
    const cell = b.getLine(11)?.getCell(0);
    expect(cell?.getFgColor()).toBe(2);
    t.dispose();
  });
  it("ignores only the alternate screen", () => {
    expect(onlyAltScreen([1049])).toBe(true);
    expect(onlyAltScreen([1047])).toBe(true);
    expect(onlyAltScreen([47])).toBe(true);
    expect(onlyAltScreen([1049, 25])).toBe(false);
    expect(onlyAltScreen([1000])).toBe(false);
    expect(onlyAltScreen([])).toBe(false);
  });
});

describe("the agent's copy (OSC 52)", () => {
  it("decodes a write", () => {
    expect(osc52Text("c;aGVsbG8=")).toBe("hello");
    expect(osc52Text(";aGVsbG8=")).toBe("hello");
    expect(osc52Text(`c;${btoa(String.fromCharCode(...new TextEncoder().encode("é ✓")))}`)).toBe(
      "é ✓",
    );
  });
  it("never answers a read, and drops what is broken or too big", () => {
    expect(osc52Text("c;?")).toBeNull();
    expect(osc52Text("c;")).toBeNull();
    expect(osc52Text("c")).toBeNull();
    expect(osc52Text("c;not base64!")).toBeNull();
    expect(osc52Text("c;/w==")).toBeNull(); // not UTF-8
    expect(osc52Text(`c;${"A".repeat(2_000_000)}`)).toBeNull();
  });
  it("writes only for the holder with the focus, from the focused pane", () => {
    expect(mayCopy(true, true, true)).toBe(true);
    expect(mayCopy(false, true, true)).toBe(false);
    expect(mayCopy(true, false, true)).toBe(false);
    // The session under the overlord's modal, while the overlord has the keys.
    expect(mayCopy(true, true, false)).toBe(false);
  });
});

describe("links", () => {
  it("opens web links only", () => {
    expect(isWebLink("https://example.com/x?y=1")).toBe(true);
    expect(isWebLink("http://127.0.0.1:8080/")).toBe(true);
    expect(isWebLink("javascript:alert(1)")).toBe(false);
    expect(isWebLink("file:///etc/passwd")).toBe(false);
    expect(isWebLink("not a url")).toBe(false);
  });
});

const ev = (key: string, code: string, more: Partial<TermKeyEvent> = {}): TermKeyEvent => ({
  key,
  code,
  ctrlKey: false,
  altKey: false,
  metaKey: false,
  shiftKey: false,
  ...more,
});

describe("the terminal's keys", () => {
  it("are Cmd's on a Mac", () => {
    expect(termKey(ev("c", "KeyC", { metaKey: true }), true)).toBe("copy");
    expect(termKey(ev("v", "KeyV", { metaKey: true }), true)).toBe("paste");
    expect(termKey(ev("f", "KeyF", { metaKey: true }), true)).toBe("find");
    expect(termKey(ev("=", "Equal", { metaKey: true }), true)).toBe("bigger");
    expect(termKey(ev("-", "Minus", { metaKey: true }), true)).toBe("smaller");
    expect(termKey(ev("0", "Digit0", { metaKey: true }), true)).toBe("size_reset");
    // Ctrl-C is the agent's.
    expect(termKey(ev("c", "KeyC", { ctrlKey: true }), true)).toBeNull();
  });
  it("are Ctrl-Shift's elsewhere, leaving Ctrl-C and Ctrl-V to the agent", () => {
    expect(termKey(ev("C", "KeyC", { ctrlKey: true, shiftKey: true }), false)).toBe("copy");
    expect(termKey(ev("V", "KeyV", { ctrlKey: true, shiftKey: true }), false)).toBe("paste");
    expect(termKey(ev("F", "KeyF", { ctrlKey: true, shiftKey: true }), false)).toBe("find");
    expect(termKey(ev("c", "KeyC", { ctrlKey: true }), false)).toBeNull();
    expect(termKey(ev("v", "KeyV", { ctrlKey: true }), false)).toBeNull();
    expect(termKey(ev("+", "Equal", { ctrlKey: true, shiftKey: true }), false)).toBe("bigger");
    expect(termKey(ev("-", "Minus", { ctrlKey: true }), false)).toBe("smaller");
    // Ctrl-Shift-minus (Ctrl-_) is the agent's undo.
    expect(termKey(ev("_", "Minus", { ctrlKey: true, shiftKey: true }), false)).toBeNull();
    expect(termKey(ev("c", "KeyC", { ctrlKey: true, altKey: true, shiftKey: true }), false)).toBe(
      null,
    );
  });
});

describe("typed commands", () => {
  it("sets the terminal's font by name", () => {
    expect(typedCommands("font Fira Code")).toEqual([
      { id: "font:Fira Code", label: "terminal font Fira Code", words: "font family" },
    ]);
    expect(typedCommands("font")).toEqual([]);
    expect(typedCommands("fonts")).toEqual([]);
  });
});
