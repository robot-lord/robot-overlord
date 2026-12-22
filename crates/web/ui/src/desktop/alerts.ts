// The page calls you (round 4 of docs/working/web-desktop.md), the DOM
// side of calls.ts: the tab's title and icon carry what needs you, an
// opt-in notification goes out when a session starts needing you while
// the page is away, and "keys to the agent" (full screen with Keyboard
// Lock, where the browser has it). Driven from snapshots of every live
// session (its own view, as the switcher's): no op of its own. Only nav.ts
// (the desktop page) makes one. In the Mac app (shell.ts) the same rule
// drives the shell instead: its native notifications, the Dock's badge,
// and no Keyboard Lock (every key but the app menu's reaches the page).

import { computed, effect, type ReadonlySignal, signal } from "@preact/signals";
import type { Snapshot, Unchanged } from "../proto";
import { type Route, route } from "../route";
import type { Store } from "../store";
import {
  iconFor,
  keptKeys,
  NOTIFY_KEY,
  NotifyRule,
  needsYou,
  notifying,
  notifyText,
  pageTitle,
  type Waiter,
} from "./calls";
import { Badge, noticeFor, onShellEvent, readSettings, type Shell, shellTooOld } from "./shell";

/** Keyboard Lock (Chromium's `navigator.keyboard`), where the browser has it. */
interface KeyboardLock {
  lock(keys?: string[]): Promise<void>;
  unlock(): void;
}

function keyboard(): KeyboardLock | null {
  const k = (navigator as Navigator & { keyboard?: Partial<KeyboardLock> }).keyboard;
  return k && typeof k.lock === "function" && typeof k.unlock === "function"
    ? (k as KeyboardLock)
    : null;
}

function permission(): string | null {
  return typeof Notification === "undefined" ? null : Notification.permission;
}

export class Alerts {
  /** What needs you now, across every live session (the list's filter aside). */
  readonly waiting = signal<Waiter[]>([]);
  /** The user turned notifications on (`localStorage`); they go out only once the browser allows them too. */
  readonly notifyOn = signal(false);
  /** The browser's notification permission ("default", "granted", "denied"; null: none). */
  readonly permission = signal<string | null>(null);
  readonly notifies: ReadonlySignal<boolean> = computed(() =>
    notifying(this.notifyOn.value ? "on" : null, this.permission.value),
  );
  /** Full screen with the keys locked to the page. */
  readonly locked = signal(false);
  /** An installed app's window. */
  readonly app = signal(false);
  /** In the Mac app: every key but its menu's already reaches the page. */
  readonly inApp: boolean;
  /** In the Mac app: its shell is older than this page needs (`shellTooOld`). */
  readonly appTooOld = signal(false);
  /** The browser has Keyboard Lock (Chromium), and the page needs it (not in the Mac app). */
  readonly lockable: boolean;
  /** Every live session's names, by id (the title's open session, past the list's filter). */
  private names = new Map<string, string>();
  private rev: string | null = null;
  private busy = false;
  private again = false;
  private readonly rule = new NotifyRule();

  private readonly store: Store;
  private readonly storage: Storage | null;
  private readonly go: (r: Route) => void;
  /** The ids the page shows: the open session, or the overlord while its modal is open. */
  private readonly shown: () => string[];
  /** The Mac app's shell, when the page runs in it. */
  private readonly shell: Shell | null;

  constructor(
    store: Store,
    storage: Storage | null,
    go: (r: Route) => void,
    shown: () => string[],
    shell: Shell | null = null,
  ) {
    this.store = store;
    this.storage = storage;
    this.go = go;
    this.shown = shown;
    this.shell = shell;
    this.inApp = shell !== null;
    this.lockable = !shell && typeof navigator !== "undefined" && keyboard() !== null;
    try {
      this.notifyOn.value = storage?.getItem(NOTIFY_KEY) === "on";
    } catch {
      // Storage off: off.
    }
    // (The shell's answer comes later: `install`.)
    this.permission.value = shell ? "default" : permission();
  }

  /** The line on the keys the browser keeps, for where the page runs now. */
  readonly keptLine: ReadonlySignal<string> = computed(() =>
    keptKeys({
      mac: typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform),
      app: this.app.value,
      lockable: this.lockable,
      locked: this.locked.value,
      shell: this.inApp,
    }),
  );

  install(): void {
    // Every change the list sees (a new rev) is a reason to look again.
    effect(() => {
      const rev = this.store.snapshot.value?.rev;
      if (rev) void this.refresh();
    });
    // A new connection: the next look only learns what waits.
    effect(() => {
      if (this.store.conn.value !== "open") {
        this.rule.reset();
        this.rev = null;
      }
    });
    // The title and the icon.
    effect(() => {
      const n = this.waiting.value.length;
      const r = route.value;
      document.title = pageTitle(n, this.placeName(r));
      const link = document.querySelector<HTMLLinkElement>('link[rel="icon"]');
      const icon = iconFor(n);
      if (link && link.getAttribute("href") !== icon) link.setAttribute("href", icon);
      document.documentElement.dataset.waiting = String(n);
    });
    const standalone = window.matchMedia?.("(display-mode: standalone)");
    if (standalone) {
      this.app.value = standalone.matches;
      standalone.addEventListener("change", (e) => {
        this.app.value = e.matches;
      });
    }
    document.addEventListener("fullscreenchange", () => {
      if (!document.fullscreenElement) {
        keyboard()?.unlock();
        this.locked.value = false;
      }
    });
    // The browser's permission can change in its site settings (the OS's
    // in System Settings).
    document.addEventListener("visibilitychange", () => {
      if (this.shell) void this.askShell("settings");
      else this.permission.value = permission();
    });
    if (this.shell) this.installShell(this.shell);
  }

  /** The Mac app: its permission, the Dock's badge, a notification's click. */
  private installShell(shell: Shell): void {
    void this.askShell("settings");
    const badge = new Badge(shell);
    effect(() => badge.update(this.waiting.value.length, this.store.conn.value));
    onShellEvent((e) => {
      if (e.type === "open") this.go(e.route);
    });
  }

  /** The OS's notification permission, from the shell (`notify.ask` asks the user first). */
  private async askShell(type: "settings" | "notify.ask"): Promise<string | null> {
    if (!this.shell) return null;
    let got = null;
    try {
      got = readSettings(await this.shell.ask({ type }));
    } catch {
      // An older or busy shell: as it was.
    }
    if (got) this.permission.value = got.notify;
    this.appTooOld.value = shellTooOld(got);
    return got?.notify ?? null;
  }

  private placeName(r: Route): string | null {
    if (r.kind === "overlord") return "overlord";
    if (r.kind === "session") return this.names.get(r.id) ?? this.store.row(r.id)?.name ?? null;
    return null;
  }

  /** Look at every live session again (one look at a time; a change during one asks again). */
  async refresh(): Promise<void> {
    if (this.busy) {
      this.again = true;
      return;
    }
    this.busy = true;
    try {
      do {
        this.again = false;
        const args: { view: object; rev?: string } = { view: { archived: "live" } };
        if (this.rev) args.rev = this.rev;
        let snap: Snapshot | Unchanged;
        try {
          snap = await this.store.request<Snapshot | Unchanged>("snapshot", args);
        } catch {
          return;
        }
        this.rev = snap.rev;
        if ("unchanged" in snap) continue;
        this.names = new Map(snap.rows.map((r) => [r.id, r.name]));
        this.seen(needsYou(snap));
      } while (this.again);
    } finally {
      this.busy = false;
    }
  }

  /** What needs you now: the title, and a notification for each that just started. */
  private seen(now: Waiter[]): void {
    this.waiting.value = now;
    const visible = document.visibilityState === "visible";
    const away = !visible || !document.hasFocus();
    const onScreen = visible ? this.shown() : [];
    const fresh = this.rule.next(now, onScreen, away);
    if (!this.notifies.peek()) return;
    for (const w of fresh) this.notify(w);
  }

  private notify(w: Waiter): void {
    const { title, body } = notifyText(w);
    if (this.shell) {
      this.shell.post(noticeFor(w, { title, body }));
      return;
    }
    try {
      const n = new Notification(title, { body, tag: `rlord-${w.id}`, icon: "/icon-192.png" });
      n.addEventListener("click", () => {
        window.focus();
        this.go(w.overlord ? { kind: "overlord" } : { kind: "session", id: w.id });
        n.close();
      });
    } catch {
      // The browser refused it (permission taken back): nothing to do.
    }
  }

  /**
   * Turn notifications on or off (asked on a click: the browser's prompt
   * needs one). A one-line answer for the page's notice.
   */
  async toggleNotify(): Promise<string> {
    if (this.notifyOn.peek()) {
      this.keep(false);
      return "notifications off";
    }
    if (this.shell) {
      const p = await this.askShell("notify.ask");
      if (p !== "granted") {
        return "macOS blocks rlord's notifications: allow them in System Settings, Notifications";
      }
      this.keep(true);
      return "notifications on: a session that starts needing you while the window is away";
    }
    if (typeof Notification === "undefined") return "this browser has no notifications";
    let p = Notification.permission;
    if (p === "default") {
      try {
        p = await Notification.requestPermission();
      } catch {
        p = Notification.permission;
      }
    }
    this.permission.value = p;
    if (p !== "granted") {
      return "the browser blocks notifications from this page: allow them in its site settings";
    }
    this.keep(true);
    return "notifications on: a session that starts needing you while the page is away";
  }

  private keep(on: boolean): void {
    this.notifyOn.value = on;
    try {
      if (on) this.storage?.setItem(NOTIFY_KEY, "on");
      else this.storage?.removeItem(NOTIFY_KEY);
    } catch {
      // Storage off: for this page only.
    }
  }

  /**
   * "Keys to the agent": full screen, then Keyboard Lock (Chromium takes
   * the keys only in full screen the page asked for), so Ctrl-W, Cmd-W
   * and the like reach the terminal. Again: back out. A one-line answer.
   */
  async toggleKeys(): Promise<string> {
    const kb = keyboard();
    if (document.fullscreenElement) {
      kb?.unlock();
      this.locked.value = false;
      await document.exitFullscreen().catch(() => {});
      return "the browser has its keys back";
    }
    if (!kb)
      return "this browser can't give its keys to the page (Keyboard Lock is Chrome's and Edge's)";
    try {
      await document.documentElement.requestFullscreen({ navigationUI: "hide" });
      await kb.lock();
      this.locked.value = true;
      return "every key goes to the agent: hold Esc to leave full screen";
    } catch (err) {
      if (document.fullscreenElement) await document.exitFullscreen().catch(() => {});
      this.locked.value = false;
      return `the browser said no: ${err instanceof Error ? err.message : String(err)}`;
    }
  }
}
