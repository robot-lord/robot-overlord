// The page calls you (round 4 of docs/working/web-desktop.md), pure: what
// needs you, the tab's title and icon, when a notification goes out, and
// which keys the browser keeps from the page. The DOM side is alerts.ts.
// Only the desktop page (main.tsx) imports this.

import type { Snapshot } from "../proto";
import { waitRank } from "./switch";

/** A session (or the overlord) that needs you: blocked mid-turn on the user. */
export interface Waiter {
  id: string;
  name: string;
  /** Why ("permission", "question"), when known. */
  reason: string | null;
  overlord: boolean;
}

/**
 * What needs you in a snapshot of every live session: the rows whose
 * shown status is "needs you" (in the list's order), then the overlord
 * when it does. "Your turn" isn't counted: an agent that finished waits
 * for the next prompt, not for an answer.
 */
export function needsYou(snap: Pick<Snapshot, "rows" | "overlord">): Waiter[] {
  const out: Waiter[] = snap.rows
    .filter((r) => waitRank(r) === 0)
    .map((r) => ({ id: r.id, name: r.name, reason: r.attention_reason, overlord: false }));
  const o = snap.overlord;
  if (o && !o.archived_at && o.status === "waiting_input") {
    out.push({ id: o.id, name: "overlord", reason: o.attention_reason, overlord: true });
  }
  return out;
}

/**
 * The tab's title: how many need you (when any), then what is open, then
 * rlord. `(2) checkout-redesign · rlord`, `overlord · rlord`, `rlord`.
 */
export function pageTitle(count: number, open: string | null): string {
  const place = open ? `${open} · rlord` : "rlord";
  return count > 0 ? `(${count}) ${place}` : place;
}

/** The tab's icon: marked while anything needs you. */
export function iconFor(count: number): string {
  return count > 0 ? "/icon-alert.svg" : "/icon.svg";
}

/** A notification's words for a waiter. */
export function notifyText(w: Waiter): { title: string; body: string } {
  const body =
    w.reason === "permission"
      ? "asks for permission"
      : w.reason === "question"
        ? "has a question"
        : "is waiting for you";
  return { title: `${w.name} needs you`, body: `${w.name} ${body}` };
}

/**
 * When a notification goes out: once per change of state, when a session
 * starts needing you, never for the one on screen, and only while the
 * page is away (hidden, or another window has the focus). The first look
 * only learns what already waits (opening the page notifies nothing), and
 * one that waited while the page was in front doesn't notify later.
 */
export class NotifyRule {
  private seen: Set<string> | null = null;

  /**
   * The waiters to notify about now. `onScreen`: the ids the page shows
   * while visible (none while it is hidden); `away`: the user isn't
   * looking at the page.
   */
  next(now: readonly Waiter[], onScreen: readonly string[], away: boolean): Waiter[] {
    const before = this.seen;
    this.seen = new Set(now.map((w) => w.id));
    if (!before || !away) return [];
    return now.filter((w) => !before.has(w.id) && !onScreen.includes(w.id));
  }

  /** Forget what was seen (a new connection: the next look is a first look again). */
  reset(): void {
    this.seen = null;
  }
}

/** The page's notification setting (`localStorage`): off unless the user turned it on. */
export const NOTIFY_KEY = "rlord.notify";

/** Whether notifications go out: the user turned them on and the browser allows them. */
export function notifying(kept: string | null, permission: string | null): boolean {
  return kept === "on" && permission === "granted";
}

// --- the keys the browser keeps ---

/** Where the page runs: what the browser lets it have. */
export interface Where {
  mac: boolean;
  /** An installed app's window (`display-mode: standalone`). */
  app: boolean;
  /** The browser has Keyboard Lock (Chromium). */
  lockable: boolean;
  /** Full screen with the keys locked to the page. */
  locked: boolean;
  /** In the Mac app, whose menu keeps only its standard keys. */
  shell?: boolean;
}

/**
 * The keys the Mac app keeps: its main menu's key equivalents
 * (`apps/macos/rlord/MainMenu.swift`, whose test lists them). Change both
 * together.
 */
export const APP_KEPT_LINE =
  "This app keeps Cmd-Q, Cmd-W, Cmd-H, Cmd-M, Ctrl-Cmd-F and the Edit menu's Cmd-C, Cmd-V, Cmd-X, Cmd-A, Cmd-Z (macOS keeps its own, such as Cmd-Tab); every other key goes to the agent.";

/**
 * One line on which keys the browser keeps from the agent, and how to get
 * them, for the help and the empty screen. Keyboard Lock works only in
 * full screen the page asked for (Chromium), so the app window alone
 * doesn't give the keys back: it takes "full screen" (the switcher's
 * `keys to the agent`).
 */
export function keptKeys(w: Where): string {
  if (w.shell) return APP_KEPT_LINE;
  const mod = w.mac ? "Cmd" : "Ctrl";
  const kept = w.mac ? "Cmd-W, Cmd-T, Cmd-N, Cmd-Q" : "Ctrl-W, Ctrl-T, Ctrl-N, Ctrl-Tab";
  if (w.locked) {
    return `Every key goes to the agent (the system still keeps its own, such as ${w.mac ? "Cmd-Tab" : "Alt-Tab"}); hold Esc to leave full screen.`;
  }
  const where = w.app ? "This window" : "The browser";
  if (!w.lockable) {
    return `${where} keeps ${kept} and other ${mod} keys; this browser can't give them to the page (Keyboard Lock is Chrome's and Edge's).`;
  }
  return `${where} keeps ${kept} and other ${mod} keys; "keys to the agent" (full screen) gives them to the agent.`;
}
