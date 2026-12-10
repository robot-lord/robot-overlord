// The Mac app's shell, when the desktop page runs in it: a message handler
// named `rlordShell` (not the phone engine's `rlord`, so the phone page's
// `findBridge` never sees it, and the Mac app's local window never has the
// engine's). In a browser there is none and nothing here does anything.
//
// Round A of docs/working/mac-app.md: the page asks the shell for a fresh
// link (`reauth`) when its token was refused (the user ran `rlord web
// new-token`) or the plugin has been gone a while (it was stopped, or the
// port changed). The shell runs `rlord web url` again, which starts the
// plugin if needed, and loads the page anew. Badge, notifications and the
// rest of the bridge come in round B.

import type { ConnState } from "../transport";

/** Page to shell. */
export type ShellMessage = { type: "reauth"; why: "unauthorized" | "closed" };

export interface Shell {
  post(msg: ShellMessage): void;
}

interface ShellWindow {
  webkit?: { messageHandlers?: { rlordShell?: { postMessage(text: string): void } } };
}

/** The Mac app's shell, or null (a browser). */
export function findShell(w: unknown = globalThis): Shell | null {
  const h = (w as ShellWindow).webkit?.messageHandlers?.rlordShell;
  if (!h || typeof h.postMessage !== "function") return null;
  return {
    // (A WebKit message handler, not window.postMessage: no target origin.)
    // oxlint-disable-next-line unicorn/require-post-message-target-origin
    post: (msg) => h.postMessage(JSON.stringify(msg)),
  };
}

/** How long the control socket may stay closed before the shell is asked. */
export const CLOSED_WAIT = 5000;

/**
 * When to ask the shell for a fresh link: at once when the token is
 * refused; after `CLOSED_WAIT` of a closed socket (a daemon restart comes
 * back sooner and needs nothing). Once per episode: the next ask needs an
 * open socket first, or the shell's new page.
 */
type Timer = ReturnType<typeof setTimeout>;

export class Reauth {
  private timer: Timer | null = null;
  private asked = false;
  private readonly shell: Shell;
  private readonly wait: number;
  private readonly later: (f: () => void, ms: number) => Timer;
  private readonly cancel: (t: Timer) => void;

  constructor(
    shell: Shell,
    wait = CLOSED_WAIT,
    later: (f: () => void, ms: number) => Timer = (f, ms) => setTimeout(f, ms),
    cancel: (t: Timer) => void = (t) => clearTimeout(t),
  ) {
    this.shell = shell;
    this.wait = wait;
    this.later = later;
    this.cancel = cancel;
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
