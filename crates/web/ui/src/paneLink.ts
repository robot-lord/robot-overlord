// What a terminal (term.ts) needs of a pane's connection, whichever it
// is: the local page's pane socket (pane.ts) or a stream over the phone's
// bridge (remotePane.ts). Types and one constant only: both bundles take
// this file, and neither gets the other's link.

/** A pane on screen, as its link reports it when opened. */
export interface PaneOpen {
  kind: "open";
  /** The session shown (the overlord's id for `overlord`). */
  id: string | null;
  name: string | null;
  /**
   * This screen holds the pane (null: the host didn't say, as before
   * control existed: it does). The snapshot's `control` says it later.
   */
  control: boolean | null;
  /** This screen may type (false: a view-only device). */
  input: boolean;
  /** The size the view is attached at. */
  cols: number | null;
  rows: number | null;
  /** The window's size when opened. */
  window: { cols: number; rows: number } | null;
}

export type PaneState =
  | { kind: "connecting" }
  | PaneOpen
  /** It isn't running: the view offers Resume. */
  | { kind: "not_running" }
  /** No such session (or no overlord yet). */
  | { kind: "not_found"; message: string }
  /** Closed on purpose while the tab is hidden. */
  | { kind: "hidden" }
  | { kind: "unauthorized" }
  /** Lost or refused: retrying (or, on the phone, waiting for the computer). */
  | { kind: "retrying"; message: string };

/** What a link needs of the terminal (a fake in tests). */
export interface Screen {
  readonly cols: number;
  readonly rows: number;
  reset(): void;
  /** The pane's history, ahead of its live screen (the desktop page asks for it). */
  history?(text: string): void;
  /** Draw `bytes`; `parsed` runs once the terminal has taken them in. */
  write(bytes: Uint8Array, parsed?: () => void): void;
}

/**
 * A pane's connection, whichever it is: the local socket or a stream over
 * the phone's bridge. Knows nothing of xterm.js: it writes to a `Screen`
 * and is fed input by the terminal.
 */
export interface PaneLink {
  readonly state: PaneState;
  /** Open now (again), whatever the state: after Resume, or a change. */
  connect(): void;
  /** Bytes typed into the terminal. */
  input(data: string | Uint8Array<ArrayBuffer>): void;
  /** The terminal's new size (only the holder's matters). */
  resize(cols: number, rows: number): void;
  /** The tab or app was hidden or shown. */
  visible(v: boolean): void;
  /** For good (the view went away). */
  stop(): void;
}

/** Builds a link onto a terminal's screen (the entry decides which kind). */
export type MakeLink = (screen: Screen, onState: (s: PaneState) => void) => PaneLink;

/**
 * The desktop page's links, one maker per target (a session's id, or
 * `overlord`): the local pane socket (main.tsx) or a stream over a paired
 * device's bridge (macApp.tsx). The desktop's views take this, so neither
 * entry's bundle carries the other's link.
 */
export type LinkFor = (target: string) => MakeLink;

/** How long a hidden tab keeps its pane open. */
export const HIDE_CLOSE_MS = 3000;

/** At most this many bytes typed ahead of a pane's first open are kept. */
export const TYPE_AHEAD_MAX = 4096;

/**
 * What is typed into a pane before its link first opens (a key opened it,
 * its terminal took the keyboard at once, and the user typed on), to send
 * once it opens. Only the first open: a reconnect keeps nothing typed
 * meanwhile. Past `TYPE_AHEAD_MAX` the rest is dropped.
 */
export class TypeAhead {
  private held: Uint8Array<ArrayBuffer>[] | null = [];
  private size = 0;

  /** Keep `b` for the first open; false: that open has come (or failed). */
  hold(b: Uint8Array<ArrayBuffer>): boolean {
    if (!this.held) return false;
    if (this.size + b.length <= TYPE_AHEAD_MAX) {
      this.held.push(b);
      this.size += b.length;
    }
    return true;
  }

  /** The first open came (or won't): what was kept, once. */
  take(): Uint8Array<ArrayBuffer>[] {
    const h = this.held ?? [];
    this.held = null;
    this.size = 0;
    return h;
  }
}
