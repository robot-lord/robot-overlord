// The compose card's Send, pure but for the pane it talks to: one paste,
// a short gap, then Enter, and the draft kept until the pane's screen
// shows the text arrived. Also the drafts themselves, one per session.
// components/InputDock.tsx uses it; compose.test.ts and the real Claude
// Code (test/app-term) check it.

import type { HapticKind } from "../proto";

/**
 * Between the paste and the Enter. A TUI that tells a paste from typing by
 * timing (Codex counts keys arriving in a burst as a paste) would take an
 * Enter in the same burst as a newline in the pasted text.
 */
export const PASTE_ENTER_GAP_MS = 40;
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
  const s = screen.replaceAll(/\s+/g, "");
  let n = 0;
  for (let i = s.indexOf(probe); i !== -1; i = s.indexOf(probe, i + probe.length)) n += 1;
  return n;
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
  /** The screen's text now. */
  screen(): string;
  /** The pane's link is open. */
  linked(): boolean;
}

export interface DeliverOpts {
  gapMs?: number;
  settleMs?: number;
  timeoutMs?: number;
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
}

const realSleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/**
 * Send `text`: paste, wait the gap, Enter, then watch the screen until the
 * text's first line shows more often than before (still there after the
 * settle: an echo the program then clears doesn't count). Refused when the
 * paste is; not sure when the Enter is refused, the link drops or the
 * time runs out.
 */
export async function deliver(text: string, io: DeliverIo, o: DeliverOpts = {}): Promise<Delivery> {
  const sleep = o.sleep ?? realSleep;
  const now = o.now ?? Date.now;
  const probe = probeOf(text);
  const before = probe === null ? 0 : occurrences(io.screen(), probe);
  if (!io.paste(text)) return "refused";
  await sleep(o.gapMs ?? PASTE_ENTER_GAP_MS);
  if (!io.enter()) return "unsure";
  if (probe === null) return "arrived";
  const end = now() + (o.timeoutMs ?? ARRIVAL_MS);
  await sleep(o.settleMs ?? SETTLE_MS);
  for (;;) {
    if (!io.linked()) return "unsure";
    if (occurrences(io.screen(), probe) > before) return "arrived";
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
