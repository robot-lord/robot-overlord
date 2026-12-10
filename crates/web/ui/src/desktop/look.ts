// The desktop terminal's own quality (round 3 of docs/working/web-desktop.md),
// pure: its look (rlord's theme from the daemon, font and size kept per
// page), the history the plugin hands it before the live screen, the
// agent's own copy (OSC 52), which links open, and the terminal keys a
// terminal app has (copy, paste, find, text size). The xterm.js side is
// termx.ts. Only the desktop page (main.tsx) imports this.

import type { TermTheme, TermVariant } from "../proto";

// --- the look: font and size per page, the theme from config.toml ---

/** The font and size the page keeps (`localStorage`). */
export interface Look {
  size: number;
  /** A font family the user named; "" for the default. */
  font: string;
}

export const LOOK_KEY = "rlord.term";
export const SIZE_DEFAULT = 13;
export const SIZE_MIN = 8;
export const SIZE_MAX = 32;
/** After the user's font (or alone): fonts every desktop has one of. */
export const FONT_FALLBACK = 'Menlo, "SF Mono", "DejaVu Sans Mono", monospace';

export const LOOK_DEFAULT: Look = { size: SIZE_DEFAULT, font: "" };

/** The kept look, or the default (bad or missing values fall back one by one). */
export function loadLook(raw: string | null): Look {
  if (!raw) return { ...LOOK_DEFAULT };
  try {
    const v = JSON.parse(raw) as Partial<Look>;
    return {
      size: typeof v.size === "number" ? clampSize(v.size) : SIZE_DEFAULT,
      font: typeof v.font === "string" ? cleanFont(v.font) : "",
    };
  } catch {
    return { ...LOOK_DEFAULT };
  }
}

export function clampSize(px: number): number {
  if (!Number.isFinite(px)) return SIZE_DEFAULT;
  return Math.min(SIZE_MAX, Math.max(SIZE_MIN, Math.round(px)));
}

/** A step of the text size: `+1`, `-1`, or back to the default (0). */
export function stepSize(px: number, by: -1 | 0 | 1): number {
  return by === 0 ? SIZE_DEFAULT : clampSize(px + by);
}

/**
 * A font family as the user typed it, made safe for a CSS font list: one
 * family, no quotes, commas or anything but name characters.
 */
export function cleanFont(name: string): string {
  return name
    .replace(/[^\p{L}\p{N} ._-]/gu, "")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 64);
}

/** The font list for xterm.js: the user's family first, quoted, then the fallbacks. */
export function fontStack(font: string): string {
  const f = cleanFont(font);
  return f ? `"${f}", ${FONT_FALLBACK}` : FONT_FALLBACK;
}

/** The variant of rlord's theme to draw: a family follows the browser's appearance. */
export function pickTheme(t: TermTheme, dark: boolean): TermVariant {
  if (!t.follows) return t.dark;
  return dark ? t.dark : t.light;
}

// --- the page around the terminal: the same theme ---

/**
 * The page's colour tokens (CSS custom properties, `desktop.css` names
 * them with their dark defaults) that the theme sets: `Palette::page`'s
 * names, and the terminal's background as `--term-bg`.
 */
export const PAGE_TOKENS = [
  "bg",
  "panel",
  "fg",
  "dim",
  "faint",
  "line",
  "accent",
  "info",
  "ok",
  "warn",
  "bad",
  "banner",
  // Each status in the TUI's colour (the `.st-*` classes, desktop.css).
  "st-working",
  "st-waiting",
  "st-idle",
  "st-error",
  "st-starting",
  "st-stopped",
  "st-limited",
  "st-background",
] as const;

/** Shadows and the dimming behind a dialog: the theme says only dark or light. */
const SHADE = {
  dark: { shadow: "rgb(0 0 0 / 50%)", scrim: "rgb(0 0 0 / 45%)" },
  light: { shadow: "rgb(0 0 0 / 18%)", scrim: "rgb(0 0 0 / 22%)" },
};

const HEX = /^#[0-9a-f]{6}$/i;

/**
 * What the desktop page sets on `:root` for a theme variant: each token
 * as `[--name, value]` (only the known names, only `#rrggbb` values:
 * nothing else from the wire reaches CSS), the shadows, and
 * `color-scheme` (the browser's own controls and scrollbars).
 */
export function pageTokens(v: TermVariant): [string, string][] {
  const out: [string, string][] = [];
  for (const name of PAGE_TOKENS) {
    const value = v.page?.[name];
    if (typeof value === "string" && HEX.test(value)) out.push([`--${name}`, value]);
  }
  const bg = v.colors.background;
  if (typeof bg === "string" && HEX.test(bg)) out.push(["--term-bg", bg]);
  const shade = v.dark ? SHADE.dark : SHADE.light;
  out.push(["--shadow-c", shade.shadow], ["--scrim", shade.scrim]);
  out.push(["color-scheme", v.dark ? "dark" : "light"]);
  return out;
}

/** The theme the page last drew with (`localStorage`), so a reload doesn't flash the default. */
export const THEME_KEY = "rlord.theme";

function isVariant(v: unknown): v is TermVariant {
  return (
    typeof v === "object" &&
    v !== null &&
    typeof (v as TermVariant).dark === "boolean" &&
    typeof (v as TermVariant).colors === "object" &&
    (v as TermVariant).colors !== null
  );
}

/** A kept `term.theme` answer, or null (bad or missing: the CSS defaults until the daemon answers). */
export function loadTheme(raw: string | null): TermTheme | null {
  if (!raw) return null;
  try {
    const t = JSON.parse(raw) as Partial<TermTheme>;
    if (typeof t.follows !== "boolean" || !isVariant(t.dark) || !isVariant(t.light)) return null;
    return t as TermTheme;
  } catch {
    return null;
  }
}

// --- history: the pane's inline history ahead of the live screen ---

/** SGR reset: each history line ends with it, so a colour never runs on. */
const RESET = "\x1b[0m";

/**
 * What to write into a fresh terminal so `history` (tmux's `capture-pane
 * -e -J` of the lines above the screen, oldest first) is its scrollback:
 * the lines, then a screen of blank lines, so the history sits wholly
 * above the screen the pane's client draws next, and the cursor home.
 * Empty for no history.
 */
export function prefill(history: string, rows: number): string {
  const lines = history.split("\n");
  if (lines.at(-1) === "") lines.pop();
  if (lines.length === 0) return "";
  const body = lines.map(trimEnd).join(`${RESET}\r\n`);
  return `${body}${RESET}${"\n".repeat(Math.max(1, rows))}\x1b[H`;
}

/**
 * A line without its trailing blanks (they would wrap a joined line onto
 * an empty row); colour escapes after them stay.
 */
export function trimEnd(line: string): string {
  let rest = line;
  let tail = "";
  for (;;) {
    const esc = rest.lastIndexOf("\x1b");
    if (esc < 0 || !/^\[[0-9;:]*m$/.test(rest.slice(esc + 1))) break;
    tail = rest.slice(esc) + tail;
    rest = rest.slice(0, esc);
  }
  return rest.replace(/ +$/, "") + tail;
}

/**
 * Whether a `CSI ? … h` / `l` from the pane's client only switches the
 * alternate screen (1049, 1047, 47): the desktop page ignores it, so tmux
 * draws on the normal screen and what scrolls off its top lands in the
 * page's scrollback, below the history.
 */
export function onlyAltScreen(params: readonly (number | number[])[]): boolean {
  return params.length > 0 && params.every((p) => p === 1049 || p === 1047 || p === 47);
}

// --- the agent's own copy (OSC 52) ---

/** An agent's copy larger than this is dropped. */
export const COPY_MAX = 1 << 20;

/**
 * The text an OSC 52 asks to put on the clipboard (`<targets>;<base64>`),
 * or null: a query (`?`, never answered: the page writes the clipboard,
 * never reads it), a clear, bad base64 or too much.
 */
export function osc52Text(data: string): string | null {
  const semi = data.indexOf(";");
  if (semi < 0) return null;
  const b64 = data.slice(semi + 1).replace(/\s/g, "");
  if (b64 === "" || b64 === "?" || b64.length > (COPY_MAX * 4) / 3 + 4) return null;
  if (!/^[A-Za-z0-9+/]*={0,2}$/.test(b64)) return null;
  try {
    const bin = atob(b64);
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}

/**
 * Whether an agent's copy may write the clipboard: only while this page
 * holds the pane (a viewer, or a page behind another window, must not
 * have its clipboard changed under it), has the focus, and the pane is
 * the focused one (the session under the overlord's modal must not copy
 * while the user works in the overlord).
 */
export function mayCopy(holding: boolean, pageFocused: boolean, paneFocused: boolean): boolean {
  return holding && pageFocused && paneFocused;
}

// --- links ---

/** Only web links open (in a new tab, without an opener). */
export function isWebLink(uri: string): boolean {
  try {
    const u = new URL(uri);
    return u.protocol === "http:" || u.protocol === "https:";
  } catch {
    return false;
  }
}

// --- the terminal's own keys ---

export type TermKey = "copy" | "paste" | "find" | "bigger" | "smaller" | "size_reset";

export interface TermKeyEvent {
  key: string;
  code: string;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
}

/**
 * A terminal app's own keys, as kitty or iTerm2 have them: on a Mac Cmd-C
 * copies the selection, Cmd-V pastes, Cmd-F finds, Cmd `+` `-` `0` size
 * the text. Elsewhere Ctrl-Shift-C, -V and -F (Ctrl-C stays the
 * interrupt, Ctrl-V the agent's image paste) and Ctrl `+` `-` `0`
 * (Ctrl-Shift-minus, the agent's undo, stays the agent's).
 */
export function termKey(e: TermKeyEvent, mac: boolean): TermKey | null {
  if (e.altKey) return null;
  const letter = /^Key([A-Z])$/.exec(e.code)?.[1];
  const primary = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (!primary) return null;
  if (letter && (mac ? !e.shiftKey : e.shiftKey)) {
    if (letter === "C") return "copy";
    if (letter === "V") return "paste";
    if (letter === "F") return "find";
    return null;
  }
  if (e.code === "Equal" || e.code === "NumpadAdd" || e.key === "+") return "bigger";
  if (e.shiftKey) return null;
  if (e.code === "Minus" || e.code === "NumpadSubtract") return "smaller";
  if (e.code === "Digit0" || e.code === "Numpad0") return "size_reset";
  return null;
}
