// A session's conversation as text (`session.messages`; the overlord's by
// its id): the latest page, and earlier ones on request. Pure logic and
// signals: views/Transcript.tsx draws it.

import { batch, signal } from "@preact/signals";
import type { Status, TranscriptMessage } from "./proto";
import type { Requester } from "./store";

/** While the agent is working and the transcript is on screen, ask this often. */
export const POLL_MS = 3000;

/** Messages from one side less than this far apart are one run. */
export const RUN_MS = 5 * 60_000;

/** How a message sits among its neighbours (the Transcript tab's rhythm). */
export interface Placed {
  /** It starts a run: more space above it. */
  first: boolean;
  /** It ends a run: its time shows under it. */
  last: boolean;
  /** The day changes before it: "Today", "Yesterday" or the date. */
  day: string | null;
}

/** Midnight of `d`'s day (ms). */
function dayOf(d: Date): number {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

/** The agent's side (its tool lines too) or yours. */
function sideOf(m: { who: string }): "you" | "agent" {
  return m.who === "you" ? "you" : "agent";
}

/** A message's time (ms), if it has a readable one. */
function timeOf(m: { at: string | null }): number | null {
  const t = m.at ? Date.parse(m.at) : Number.NaN;
  return Number.isNaN(t) ? null : t;
}

/** "Today", "Yesterday", else the date, for a day separator (`now`: ms). */
export function dayWords(t: Date, now: number): string {
  const day = dayOf;
  const today = day(new Date(now));
  const that = day(t);
  if (that === today) return "Today";
  // (Calendar days, so a change of daylight saving time doesn't matter.)
  const y = new Date(now);
  y.setDate(y.getDate() - 1);
  if (that === day(y)) return "Yesterday";
  const sameYear = t.getFullYear() === new Date(now).getFullYear();
  return t.toLocaleDateString([], {
    weekday: "short",
    month: "short",
    day: "numeric",
    ...(sameYear ? {} : { year: "numeric" }),
  });
}

/**
 * Runs and day changes over `msgs` (oldest first). A run is consecutive
 * messages from one side (you, or the agent and its tools) less than
 * RUN_MS apart; a message without a time ends its run. The first message
 * gets its day only if the list holds more than one day.
 */
export function place(msgs: Pick<TranscriptMessage, "who" | "at">[], now: number): Placed[] {
  const side = sideOf;
  const time = timeOf;
  const days = msgs.map((m) => {
    const t = time(m);
    return t === null ? null : dayWords(new Date(t), now);
  });
  const manyDays = new Set(days.filter((d) => d !== null)).size > 1;
  const together = (a: number, b: number): boolean => {
    const x = msgs[a];
    const y = msgs[b];
    if (!x || !y || side(x) !== side(y)) return false;
    const tx = time(x);
    const ty = time(y);
    return tx !== null && ty !== null && ty - tx < RUN_MS && days[a] === days[b];
  };
  return msgs.map((_, i) => {
    let day: string | null = null;
    const d = days[i] ?? null;
    if (d !== null) {
      let prev: string | null = null;
      for (let j = i - 1; j >= 0 && prev === null; j--) prev = days[j] ?? null;
      if (prev === null ? manyDays : prev !== d) day = d;
    }
    return { first: !together(i - 1, i), last: !together(i, i + 1), day };
  });
}

/** How often to look again, or null (only on `changed`). */
export function pollEvery(status: Status | null | undefined, visible: boolean): number | null {
  return status === "working" && visible ? POLL_MS : null;
}

/** `latest` (the newest page) after the earlier messages already shown. */
export function mergeLatest(
  have: TranscriptMessage[],
  latest: TranscriptMessage[],
): TranscriptMessage[] {
  const first = latest[0]?.line;
  if (first === undefined) return have;
  return [...have.filter((m) => m.line < first), ...latest];
}

/** `older` (a page from before the first shown) before what is shown. */
export function mergeOlder(
  have: TranscriptMessage[],
  older: TranscriptMessage[],
): TranscriptMessage[] {
  const first = have[0]?.line ?? Number.POSITIVE_INFINITY;
  return [...older.filter((m) => m.line < first), ...have];
}

/** The answer's own name for its conversation (a new one replaces what is shown). */
function convKey(r: object): string {
  return JSON.stringify((r as { session?: unknown }).session ?? null);
}

interface Page {
  messages: TranscriptMessage[];
  more: boolean;
}

/** One conversation's messages, fetched by plain look-ups. */
export class MessageLog {
  readonly messages = signal<TranscriptMessage[]>([]);
  /** Earlier ones are left. */
  readonly more = signal(false);
  /** Nothing asked back yet. */
  readonly loaded = signal(false);
  readonly error = signal<string | null>(null);
  readonly loadingOlder = signal(false);

  private key: string | null = null;
  private inFlight = false;
  private again = false;
  private readonly api: Requester;
  private readonly args: Record<string, unknown>;

  /** `ref`: the session's id (the overlord's for its own). */
  constructor(api: Requester, ref: string) {
    this.api = api;
    this.args = { ref };
  }

  /** The newest page. One at a time: one asked for meanwhile runs after. */
  async refresh(): Promise<void> {
    if (this.inFlight) {
      this.again = true;
      return;
    }
    this.inFlight = true;
    try {
      const r = await this.api.request<Page>("session.messages", this.args);
      const key = convKey(r);
      batch(() => {
        if (key !== this.key) {
          this.key = key;
          this.messages.value = r.messages;
          this.more.value = r.more;
        } else {
          const merged = mergeLatest(this.messages.value, r.messages);
          // More earlier ones only if what was shown before had them.
          if (merged.length === r.messages.length) this.more.value = r.more;
          this.messages.value = merged;
        }
        this.error.value = null;
        this.loaded.value = true;
      });
    } catch (e) {
      this.error.value = e instanceof Error ? e.message : String(e);
    } finally {
      this.inFlight = false;
    }
    if (this.again) {
      this.again = false;
      await this.refresh();
    }
  }

  /** The page before the first shown. */
  async older(): Promise<void> {
    const first = this.messages.value[0]?.line;
    if (first === undefined || !this.more.value || this.loadingOlder.value) return;
    this.loadingOlder.value = true;
    const key = this.key;
    try {
      const r = await this.api.request<Page>("session.messages", { ...this.args, before: first });
      // The conversation changed meanwhile: this page is another's.
      if (convKey(r) !== key || this.key !== key) return;
      batch(() => {
        this.messages.value = mergeOlder(this.messages.value, r.messages);
        this.more.value = r.more;
      });
    } catch (e) {
      this.error.value = e instanceof Error ? e.message : String(e);
    } finally {
      this.loadingOlder.value = false;
    }
  }
}
