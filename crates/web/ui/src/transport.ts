// What the page needs of its connection to rlord, whichever it has: the
// local page's control socket (`LocalTransport`, api.ts) or the phone
// app's bridge to its native engine (`RemoteTransport`, remote.ts). The
// requests and answers are the control socket's shapes either way, so
// nothing above a `Transport` knows which one it has; views ask `caps`,
// never the user agent.
//
// This file names no implementation: each entry (main.tsx, app.tsx,
// macApp.tsx) imports only its own, so the local page's bundle carries no
// remote code and the phone's and the Mac app's remote page's no
// websocket.

import type { ErrorCode, Hello, PageOp, RemoteErrorCode, UiCmd } from "./proto";

/** What this connection can do: views hide what it can't. */
export interface Caps {
  /** Live terminal panes (xterm.js on the local pane socket, or the bridge's streams). */
  panes: boolean;
  /** The "tell the overlord" box (`overlord.ask`). */
  tell: boolean;
  /** The code-folder form (`form.setup*`, `overlord.setup_request`). */
  setup: boolean;
  /** The key screen (`keys.list`). */
  keys: boolean;
  /** Remote access: paired devices, pairing (`device.*`). */
  devices: boolean;
  /** Requests can wait in an outbox (a described new session, shown on the list). */
  pending: boolean;
  /** The desktop page's details panel (`session.details`). */
  details: boolean;
  /** The Groups tab's edits: favourites and renames (`tag.order`, `tag.rename`). */
  groups: boolean;
  /** rlord's theme for the page and its terminals (`term.theme`). */
  theme: boolean;
  /** A pane opens with its history ahead of the live screen (`history` on the pane socket's open or `pane.open`). */
  history: boolean;
}

/** The local page: everything but an outbox. */
export const LOCAL_CAPS: Caps = {
  panes: true,
  tell: true,
  setup: true,
  keys: true,
  devices: true,
  pending: false,
  details: true,
  groups: true,
  theme: true,
  history: true,
};

/** The phone: panes over its bridge and state; its own screens, none of the desktop's. */
export const REMOTE_CAPS: Caps = {
  panes: true,
  tell: false,
  setup: false,
  keys: false,
  devices: false,
  pending: true,
  details: false,
  groups: false,
  theme: false,
  history: false,
};

/**
 * The Mac app's remote page (macApp.tsx): the desktop page over a paired
 * device's bridge, against a host at API 4. Everything the local page has
 * but device management (the user's, on the host). A pane's history comes
 * in `pane.open`'s answer (its `history` argument).
 */
export const MAC_REMOTE_CAPS: Caps = {
  panes: true,
  tell: true,
  setup: true,
  keys: true,
  devices: false,
  pending: true,
  details: true,
  groups: true,
  theme: true,
  history: true,
};

/** The remote API level the Mac app's remote page needs of the host (`hello.api`). */
export const MAC_API_MIN = 4;

/** The engine's own error codes (a device's requests only). */
export type EngineErrorCode =
  /** No live session, and the op can't wait. */
  | "disconnected"
  | "host_offline"
  /** A 17th waiting request. */
  | "outbox_full"
  | "cancelled"
  /** 24 hours without an answer. */
  | "expired";

/** A failed request: the daemon's or plugin's code, or `disconnected`. */
export class ApiError extends Error {
  readonly code: ErrorCode | RemoteErrorCode | EngineErrorCode;
  constructor(code: ErrorCode | RemoteErrorCode | EngineErrorCode, message: string) {
    super(message);
    this.code = code;
  }
}

/** The connection as the store shows it. */
export type ConnState = "connecting" | "open" | "closed" | "unauthorized";

export interface TransportEvents {
  state(s: ConnState): void;
  hello(h: Hello): void;
  changed(rev: string): void;
  /** A UI command from the overlord, for this page. */
  ui?(cmd: UiCmd): void;
}

export interface Transport {
  readonly caps: Caps;
  /** Ask the daemon (an op on its allow-list). */
  request<T = unknown>(op: PageOp, args?: object): Promise<T>;
  stop(): void;
}

/**
 * Whether the "tell the overlord" box shows: the connection has it and
 * this screen may type (`store.input`, from the device's `hello.input`
 * on the phone and the Mac app's remote page). A view-only device is
 * refused `overlord.ask`, so it never sees the box.
 */
export function tells(caps: Caps, input: boolean): boolean {
  return caps.tell && input;
}

/**
 * The header's menu: the buttons for local-only screens, in order,
 * for what `caps` allows.
 */
export function menu(caps: Caps): ("setup" | "keys" | "devices")[] {
  return (["setup", "keys", "devices"] as const).filter((m) => caps[m]);
}
