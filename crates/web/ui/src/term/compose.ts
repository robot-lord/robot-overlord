// The compose card's Send, pure but for the pane it talks to: one paste,
// its echo, then Enter, and the draft kept until the pane's screen shows
// the Enter submitted it. Also the drafts themselves, one per session.
// components/InputDock.tsx uses it; compose.test.ts and the real Claude
// Code (test/app-term) check it.

import type { HapticKind } from "../proto";

/**
 * Between the paste and the Enter, at least. A TUI that tells a paste from
 * typing by timing (Codex counts keys arriving in a burst as a paste)
 * would take an Enter in the same burst as a newline in the pasted text.
 */
export const PASTE_ENTER_GAP_MS = 40;
/**
 * How long the paste has to show (its echo in the input box) before the
 * Enter goes anyway. The screen is read again once it stops changing, and
 * that is what the Enter has to change.
 */
export const ECHO_MS = 1500;
/** After the Enter, before the screen counts: the text must still be there (not just echoed). */
export const SETTLE_MS = 300;
/** How long the screen has to show the text before Send says it isn't sure. */
export const ARRIVAL_MS = 6000;
const POLL_MS = 100;
/** How much of the first line is looked for (a long line wraps, a TUI may cut it). */
const PROBE_CHARS = 24;

/**
 * What to look for on the screen: the text's first non-blank line, white
 * space removed (wrapping and a TUI's own spacing move it), its start
 * only. Null for blank text.
 */
export function probeOf(text: string): string | null {
  const line = text.split(/\r?\n/).find((l) => l.trim() !== "");
  if (line === undefined) return null;
  return line.replaceAll(/\s+/g, "").slice(0, PROBE_CHARS);
}

/** How often `probe` shows on `screen` (white space ignored). */
export function occurrences(screen: string, probe: string): number {
  const s = squeeze(screen);
  let n = 0;
  for (let i = s.indexOf(probe); i !== -1; i = s.indexOf(probe, i + probe.length)) n += 1;
  return n;
}

const squeeze = (s: string): string => s.replaceAll(/\s+/g, "");

/**
 * What the screen shows after the last `probe` (white space ignored), or
 * null if it isn't there. Text sitting in a TUI's input box is followed by
 * the box's edge and its footer; once submitted, the same text is in the
 * history, followed by the answer starting and an empty box. An Enter
 * taken as a newline adds only white space.
 */
export function after(screen: string, probe: string): string | null {
  const s = squeeze(screen);
  const i = s.lastIndexOf(probe);
  return i === -1 ? null : s.slice(i + probe.length);
}

/**
 * The placeholder an agent shows in its input for a large or multi-line
 * paste: Claude Code `[Pasted text #1 +30 lines]`, OpenCode `[Pasted ~30
 * lines]`, Codex `[Pasted Content 1234 chars]` (white space removed). The
 * last one on `screen` that `before` shows fewer of, or null.
 */
export function placeholder(before: string, screen: string): string | null {
  const found = squeeze(screen).match(/\[Pasted[^\]]{0,40}\]/g) ?? [];
  for (let i = found.length - 1; i >= 0; i--) {
    const p = found[i] as string;
    if (occurrences(screen, p) > occurrences(before, p)) return p;
  }
  return null;
}

/**
 * The rows from `top` down, one page, one line per row. term.ts reads the
 * page the user sees (`viewportY`) or the pane's own (`baseY`).
 */
export function pageText(
  b: { getLine(y: number): { translateToString(trimRight: boolean): string } | undefined },
  top: number,
  rows: number,
): string {
  const lines: string[] = [];
  for (let i = 0; i < rows; i++) lines.push(b.getLine(top + i)?.translateToString(true) ?? "");
  return lines.join("\n");
}

/** How a Send went: on screen, not sure (timed out, the link dropped), or not sent at all. */
export type Delivery = "arrived" | "unsure" | "refused";

/**
 * The haptic for how a Send went: the answer comes seconds after the tap,
 * when the user may have looked away. Nothing when it arrived (silence
 * means it worked).
 */
export function deliveryHaptic(d: Delivery): HapticKind | null {
  switch (d) {
    case "arrived":
      return null;
    case "unsure":
      return "warning";
    case "refused":
      return "error";
  }
}

/** The pane, as Send needs it. */
export interface DeliverIo {
  /** The text as one paste. False: not sent (another screen holds the pane, too long). */
  paste(text: string): boolean;
  /** Enter. False: not sent. */
  enter(): boolean;
  /** The pane's screen now (its bottom page, wherever the user scrolled). */
  screen(): string;
  /** The pane's link is open. */
  linked(): boolean;
}

export interface DeliverOpts {
  gapMs?: number;
  echoMs?: number;
  settleMs?: number;
  timeoutMs?: number;
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
}

const realSleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** One thing Send looks for, counted before the paste and once it has shown. */
interface Mark {
  probe: string;
  before: number;
  echoed: number;
  tail: string | null;
  /** A placeholder: its going counts (only a submit takes it from the input). */
  held: boolean;
}

/**
 * Whether the screen shows the Enter submitted what `m` looks for: a copy
 * more than the paste's echo left, or the echoed copy still there with
 * something else after it (the input box it sat in cleared, the answer
 * starting). A placeholder also counts when it's gone: Claude Code shows
 * the text itself in the history, whose first line a long paste pushes
 * off the screen.
 */
function submitted(screen: string, m: Mark): boolean {
  const n = occurrences(screen, m.probe);
  if (n > m.echoed) return true;
  if (m.echoed <= m.before) return false;
  if (m.held && n < m.echoed) return true;
  return n > 0 && after(screen, m.probe) !== m.tail;
}

/**
 * Send `text`: paste, wait at least the gap and until the screen shows the
 * paste and stops changing (up to `ECHO_MS`), Enter, then watch the screen
 * until it shows the Enter submitted it (`submitted`, for the text's first
 * line and, if one showed, the agent's placeholder for it), read from the
 * settle on (an echo the program then clears doesn't count). Refused when
 * the paste is; not sure when the Enter is refused, the link drops or the
 * time runs out.
 */
export async function deliver(text: string, io: DeliverIo, o: DeliverOpts = {}): Promise<Delivery> {
  const sleep = o.sleep ?? realSleep;
  const now = o.now ?? Date.now;
  const probe = probeOf(text);
  const first = io.screen();
  if (!io.paste(text)) return "refused";
  await sleep(o.gapMs ?? PASTE_ENTER_GAP_MS);
  let echoed = first;
  if (probe !== null) {
    // The paste's echo, settled: changed from before, then the same twice.
    const end = now() + (o.echoMs ?? ECHO_MS);
    let last = io.screen();
    for (;;) {
      if (!io.linked()) return "unsure";
      if (now() >= end) break;
      await sleep(POLL_MS);
      const s = io.screen();
      if (s !== first && s === last) break;
      last = s;
    }
    echoed = last;
  }
  if (!io.enter()) return "unsure";
  if (probe === null) return "arrived";
  const marks: Mark[] = [];
  const mark = (p: string, held: boolean): void => {
    marks.push({
      probe: p,
      before: occurrences(first, p),
      echoed: occurrences(echoed, p),
      tail: after(echoed, p),
      held,
    });
  };
  mark(probe, false);
  const held = placeholder(first, echoed);
  if (held !== null) mark(held, true);
  const end = now() + (o.timeoutMs ?? ARRIVAL_MS);
  await sleep(o.settleMs ?? SETTLE_MS);
  for (;;) {
    if (!io.linked()) return "unsure";
    const s = io.screen();
    if (marks.some((m) => submitted(s, m))) return "arrived";
    if (now() >= end) return "unsure";
    await sleep(POLL_MS);
  }
}

/**
 * `deliver`, then its haptic (`deliveryHaptic`, by the app's shell; null:
 * none). Felt even if the pane was left meanwhile: the answer comes
 * seconds after the tap, when the user may have looked away.
 */
export async function deliverFelt(
  text: string,
  io: DeliverIo,
  haptic: ((kind: HapticKind) => void) | null,
  o: DeliverOpts = {},
): Promise<Delivery> {
  const r = await deliver(text, io, o);
  const feel = deliveryHaptic(r);
  if (feel) haptic?.(feel);
  return r;
}

/**
 * The drafts, one per session (by the pane's session id): what was typed
 * or said and not yet sent survives leaving the pane. In memory only: the
 * app's page storage ends with the app (as the input mode's does), and a
 * draft isn't worth a round trip to the shell on every key.
 */
const drafts = new Map<string, string>();

export function draftOf(id: string | null): string {
  return (id && drafts.get(id)) || "";
}

export function keepDraft(id: string | null, text: string): void {
  if (!id) return;
  if (text) drafts.set(id, text);
  else drafts.delete(id);
}
