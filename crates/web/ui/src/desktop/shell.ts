// The Mac app's shell, when the desktop page runs in it: a message handler
// named `rlordShell` (not the phone engine's `rlord`, so the phone page's
// `findBridge` never sees it, and the Mac app's local window never has the
// engine's). In a browser there is none and nothing here does anything.
//
// docs/working/mac-app.md, rounds A and B. The page decides, the shell
// does what the OS gives no web page:
//
// - `reauth`: a fresh link, when the token was refused (the user ran
//   `rlord web new-token`) or the plugin has been gone a while. The shell
//   runs `rlord web url` again, which starts the plugin if needed, and
//   loads the page anew.
// - `settings` (answered): the platform, that every key reaches the page,
//   the OS's notification permission, and the bridge's version (`bridge`:
//   the app updates apart from the plugin that serves this page, so the
//   page says "update the app" when it needs a newer shell than it has). `notify.ask` asks the OS for it
//   (on the user's click) and answers the same.
// - `badge`: the Dock icon's count, mirroring the title's.
// - `notify`: a native notification in place of the web one (a web view
//   has no `Notification`). A click on it brings the window forward and
//   comes back as an `open` event (`rlordshell` on window) with the route.
// - `copy`: the agent's own copy (OSC 52). WebKit's clipboard wants the
//   user's gesture, which output from the pane never is.

import { href, parse, type Route } from "../route";
import type { ConnState } from "../transport";

/** The OS's notification permission, as a browser names it. */
export type Permission = "granted" | "denied" | "default";

/** Page to shell. */
export type ShellMessage =
  | { type: "reauth"; why: "unauthorized" | "closed" }
  | { type: "settings" }
  | { type: "notify.ask" }
  | { type: "badge"; count: number }
  | { type: "notify"; id: string; title: string; body: string; route: string }
  | { type: "copy"; text: string };

/** The shell's answer to `settings` and `notify.ask`. */
export interface ShellSettings {
  platform: string;
  /** Every key but the app menu's reaches the page. */
  keys: "all";
  notify: Permission;
  /** The bridge's version (1 when the shell doesn't say: the first one). */
  bridge: number;
}

/**
 * The oldest bridge this page works with: raise it when the page starts
 * relying on a message an older shell lacks (and the Swift side's
 * `bridgeVersion` with it).
 */
export const SHELL_BRIDGE_MIN = 1;

/** The shell is older than this page needs: the page asks for the app to be updated. */
export function shellTooOld(s: ShellSettings | null, min = SHELL_BRIDGE_MIN): boolean {
  return s !== null && s.bridge < min;
}

export interface Shell {
  /** Tell the shell; no answer. */
  post(msg: ShellMessage): void;
  /** Ask the shell; its answer (unchecked: see `readSettings`). */
  ask(msg: ShellMessage): Promise<unknown>;
}

interface Handler {
  postMessage(text: string): unknown;
}

interface ShellWindow {
  webkit?: { messageHandlers?: { rlordShell?: Handler } };
}

/** The Mac app's shell, or null (a browser). */
export function findShell(w: unknown = globalThis): Shell | null {
  const h = (w as ShellWindow).webkit?.messageHandlers?.rlordShell;
  if (!h || typeof h.postMessage !== "function") return null;
  // (A WebKit message handler, not window.postMessage: no target origin.
  // A handler that answers returns a promise.)
  const send = (msg: ShellMessage): Promise<unknown> => {
    try {
      // oxlint-disable-next-line unicorn/require-post-message-target-origin
      return Promise.resolve(h.postMessage(JSON.stringify(msg)));
    } catch (err) {
      return Promise.reject(err);
    }
  };
  return {
    post: (msg) => {
      send(msg).catch(() => {});
    },
    ask: send,
  };
}

/** The shell's answer to `settings` or `notify.ask`, if it is one. */
export function readSettings(x: unknown): ShellSettings | null {
  if (!x || typeof x !== "object") return null;
  const o = x as Record<string, unknown>;
  const notify = o.notify;
  if (notify !== "granted" && notify !== "denied" && notify !== "default") return null;
  return {
    platform: typeof o.platform === "string" ? o.platform : "",
    keys: "all",
    notify,
    bridge: typeof o.bridge === "number" && Number.isInteger(o.bridge) ? o.bridge : 1,
  };
}

/** Shell to page: a notification was clicked. */
export interface ShellEvent {
  type: "open";
  route: Route;
}

/** The shell's events (`rlordshell` on window); a remover. */
export function onShellEvent(f: (e: ShellEvent) => void, w: EventTarget = window): () => void {
  const listen = (ev: Event): void => {
    const d = (ev as CustomEvent<unknown>).detail as Record<string, unknown> | null;
    if (d && d.type === "open" && typeof d.route === "string") {
      f({ type: "open", route: parse(d.route) });
    }
  };
  w.addEventListener("rlordshell", listen);
  return () => w.removeEventListener("rlordshell", listen);
}

/** A notification for the shell: the route its click goes to (`#/s/<id>`, `#/overlord`). */
export function noticeFor(
  w: { id: string; overlord: boolean },
  text: { title: string; body: string },
): ShellMessage {
  const r: Route = w.overlord ? { kind: "overlord" } : { kind: "session", id: w.id };
  return { type: "notify", id: w.id, title: text.title, body: text.body, route: href(r) };
}

/** Text to the clipboard: the shell's when there is one (no gesture needed), else the browser's. */
export function copyText(shell: Shell | null, text: string): void {
  if (shell) shell.post({ type: "copy", text });
  else void navigator.clipboard?.writeText(text).catch(() => {});
}

/** How long the control socket may stay closed before the shell is asked. */
export const CLOSED_WAIT = 5000;

type Timer = ReturnType<typeof setTimeout>;
type Later = (f: () => void, ms: number) => Timer;
type Cancel = (t: Timer) => void;

const later: Later = (f, ms) => setTimeout(f, ms);
const cancel: Cancel = (t) => clearTimeout(t);

/**
 * When to ask the shell for a fresh link: at once when the token is
 * refused; after `CLOSED_WAIT` of a closed socket (a daemon restart comes
 * back sooner and needs nothing). Once per episode: the next ask needs an
 * open socket first, or the shell's new page.
 */
export class Reauth {
  private timer: Timer | null = null;
  private asked = false;
  private readonly shell: Shell;
  private readonly wait: number;
  private readonly later: Later;
  private readonly cancel: Cancel;

  constructor(shell: Shell, wait = CLOSED_WAIT, l: Later = later, c: Cancel = cancel) {
    this.shell = shell;
    this.wait = wait;
    this.later = l;
    this.cancel = c;
  }

  state(s: ConnState | "no_token"): void {
    if (s === "open") {
      this.clear();
      this.asked = false;
      return;
    }
    if (s === "unauthorized" || s === "no_token") {
      this.clear();
      this.ask("unauthorized");
      return;
    }
    if (s === "closed" && this.timer === null) {
      this.timer = this.later(() => {
        this.timer = null;
        this.ask("closed");
      }, this.wait);
    }
  }

  private ask(why: "unauthorized" | "closed"): void {
    if (this.asked) return;
    this.asked = true;
    this.shell.post({ type: "reauth", why });
  }

  private clear(): void {
    if (this.timer !== null) this.cancel(this.timer);
    this.timer = null;
  }
}

/**
 * The Dock icon's count: what needs you, sent when it changes while
 * connected. A connection lost for `CLOSED_WAIT` makes the count stale:
 * the shell is told zero (no number rather than a wrong one) until the
 * page is connected again.
 */
export class Badge {
  private sent: number | null = null;
  private timer: Timer | null = null;
  private readonly shell: Shell;
  private readonly wait: number;
  private readonly later: Later;
  private readonly cancel: Cancel;

  constructor(shell: Shell, wait = CLOSED_WAIT, l: Later = later, c: Cancel = cancel) {
    this.shell = shell;
    this.wait = wait;
    this.later = l;
    this.cancel = c;
  }

  update(count: number, conn: ConnState | "no_token"): void {
    if (conn === "open") {
      if (this.timer !== null) this.cancel(this.timer);
      this.timer = null;
      this.send(count);
      return;
    }
    if (this.timer === null && this.sent !== 0) {
      this.timer = this.later(() => {
        this.timer = null;
        this.send(0);
      }, this.wait);
    }
  }

  private send(count: number): void {
    const n = Math.max(0, Math.floor(count));
    if (n === this.sent) return;
    this.sent = n;
    this.shell.post({ type: "badge", count: n });
  }
}

/** The app's last place (`localStorage`): its window opens there again. */
export const PLACE_KEY = "rlord.app.place";

/**
 * Where the app's page opens: the last place it showed, when it was
 * loaded on the list (a new launch, or a new page after a fresh link).
 * Only a session: the list is where it is already, and the overlord isn't
 * a place (its modal opens over one). Null: stay.
 */
export function placeToRestore(hash: string, kept: string | null): string | null {
  if (!kept || parse(hash).kind !== "list") return null;
  const r = parse(kept);
  return r.kind === "session" ? href(r) : null;
}
