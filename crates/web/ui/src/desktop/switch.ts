// The desktop page's pure rules for round 2 of docs/working/web-desktop.md
// (the DOM side is nav.ts and the components): the sidebar's width, the
// switcher's commands and matching, the page-side "previous session"
// stack, the "next that needs you" order, and toggles a key sent but the
// snapshot doesn't show yet. Only the desktop page imports this.

import type { Row } from "../proto";

// --- the sidebar ---

/** The list's width when nothing is saved, and its bounds (px). */
export const SIDE = { width: 420, min: 260, max: 720 } as const;

/** What the page keeps of the sidebar (localStorage). */
export interface Side {
  width: number;
  hidden: boolean;
  /** One line per session (round 5's denser rows). */
  dense: boolean;
}

export const SIDE_KEY = "rlord.side";

/** A width within bounds, leaving the pane at least 40% of the window. */
export function clampWidth(w: number, windowWidth: number): number {
  const max = Math.min(SIDE.max, Math.floor(windowWidth * 0.6));
  return Math.round(Math.max(SIDE.min, Math.min(Math.max(SIDE.min, max), w)));
}

/** The saved sidebar, or the default (a broken or missing value is the default). */
export function loadSide(raw: string | null): Side {
  const out: Side = { width: SIDE.width, hidden: false, dense: false };
  if (!raw) return out;
  try {
    const v = JSON.parse(raw) as Partial<Side>;
    if (typeof v.width === "number" && Number.isFinite(v.width)) {
      out.width = Math.max(SIDE.min, Math.min(SIDE.max, Math.round(v.width)));
    }
    if (typeof v.hidden === "boolean") out.hidden = v.hidden;
    if (typeof v.dense === "boolean") out.dense = v.dense;
  } catch {
    // The default.
  }
  return out;
}

// --- previous session ---

/**
 * Where the user has been (route hashes, newest first, each once): the
 * "previous session" key goes to the newest that isn't on screen, so
 * pressing it twice comes back (as Alt-Tab does).
 */
export class Recent {
  private seen: string[] = [];
  private readonly limit: number;

  constructor(limit = 20) {
    this.limit = limit;
  }

  /** `href` is on screen now. */
  visit(href: string): void {
    this.seen = [href, ...this.seen.filter((h) => h !== href)].slice(0, this.limit);
  }

  /** The newest place that isn't `current` and passes `ok` (it still exists). */
  previous(current: string, ok: (href: string) => boolean = () => true): string | null {
    return this.seen.find((h) => h !== current && ok(h)) ?? null;
  }

  /** Forget a place (a session that went away). */
  forget(href: string): void {
    this.seen = this.seen.filter((h) => h !== href);
  }

  list(): readonly string[] {
    return this.seen;
  }
}

// --- the next that needs you ---

/** The status a row shows (a limit or background work laid over the stored one). */
function shownStatus(r: Pick<Row, "status" | "shown_status">): string | null {
  return r.shown_status ?? r.status;
}

/** Waiting on the user: needs you (blocked mid-turn), then your turn. Null: not waiting. */
export function waitRank(r: Pick<Row, "status" | "shown_status" | "archived_at">): number | null {
  if (r.archived_at) return null;
  const s = shownStatus(r);
  if (s === "waiting_input") return 0;
  if (s === "idle") return 1;
  return null;
}

/**
 * The next session waiting on the user after `current`: every one that
 * needs you (in the list's order), then every one whose turn it is,
 * wrapping round, so pressing the key again visits each. Null: none (or
 * only the one on screen).
 */
export function nextWaiting(rows: readonly Row[], current: string | null): Row | null {
  const ranked = rows
    .map((r, i) => ({ r, i, rank: waitRank(r) }))
    .filter((x): x is { r: Row; i: number; rank: number } => x.rank !== null)
    .toSorted((a, b) => a.rank - b.rank || a.i - b.i)
    .map((x) => x.r);
  if (ranked.length === 0) return null;
  const at = ranked.findIndex((r) => r.id === current);
  if (at < 0) return ranked[0] ?? null;
  const next = ranked[(at + 1) % ranked.length];
  return next && next.id !== current ? next : null;
}

// --- the switcher's commands ---

/** A command the switcher offers; `id` names what nav.ts does. */
export interface Command {
  id: string;
  label: string;
  /** Other words it is found by. */
  words?: string | undefined;
  /** Its key, as the help writes it. */
  key?: string | undefined;
}

/**
 * The commands whose label or words hold every word typed (in any
 * order, any case); all of them for no words.
 */
export function matchCommands(cmds: readonly Command[], text: string): Command[] {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return [...cmds];
  return cmds.filter((c) => {
    const hay = `${c.label} ${c.words ?? ""}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/**
 * Commands made from what was typed: `font NAME` sets the terminal's font
 * family (the page keeps it).
 */
export function typedCommands(text: string): Command[] {
  const m = /^\s*font\s+(\S.*)$/i.exec(text);
  const name = m?.[1]?.trim();
  if (!name) return [];
  return [{ id: `font:${name}`, label: `terminal font ${name}`, words: "font family" }];
}

/** One result of the switcher: a session, or a command. */
export type SwitchItem = { kind: "session"; row: Row } | { kind: "command"; cmd: Command };

/**
 * The switcher's results: what the user typed picks sessions (the
 * daemon's filter, the list's syntax) and commands. Sessions come first
 * so a filter word and Enter opens the top match; with nothing typed,
 * the "previous session" and "next that needs you" commands lead, then
 * the sessions, then the other commands.
 */
export function results(
  text: string,
  sessions: readonly Row[],
  cmds: readonly Command[],
  lead: ReadonlySet<string>,
): SwitchItem[] {
  const matched = matchCommands(cmds, text).map((cmd) => ({ kind: "command" as const, cmd }));
  const rows = sessions.map((row) => ({ kind: "session" as const, row }));
  const typed = typedCommands(text).map((cmd) => ({ kind: "command" as const, cmd }));
  if (text.trim()) return [...typed, ...rows, ...matched];
  const first = matched.filter((m) => lead.has(m.cmd.id));
  const rest = matched.filter((m) => !lead.has(m.cmd.id));
  return [...first, ...rows, ...rest];
}

// --- toggles sent but not yet shown ---

/**
 * A toggle key acts on what the user last asked for, not on the
 * snapshot as drawn: two quick `p` presses pin, then unpin (the second
 * arrives before the snapshot shows the first). A value is dropped once
 * the snapshot shows it, or when its request fails.
 */
export class Toggles {
  private want = new Map<string, boolean>();

  /** The value to act on: the one asked for, else the snapshot's. */
  value(id: string, shown: boolean): boolean {
    return this.want.get(id) ?? shown;
  }

  /** Asked for `v` (the request is out). */
  asked(id: string, v: boolean): void {
    this.want.set(id, v);
  }

  /** The request failed: what the snapshot shows is right again. */
  failed(id: string, v: boolean): void {
    if (this.want.get(id) === v) this.want.delete(id);
  }

  /** A snapshot: drop what it now shows. */
  seen(id: string, shown: boolean): void {
    if (this.want.get(id) === shown) this.want.delete(id);
  }
}
