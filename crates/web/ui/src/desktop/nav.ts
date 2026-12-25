// The desktop page's keyboard and layout state (rounds 1 and 2 of
// docs/working/web-desktop.md): page keys anywhere, the pane included
// (keymap.ts: rlord's tmux keys and the page's own), the TUI's keys in the
// list, focus that is never lost, the sidebar (width, hidden, a peek over
// the pane), the switcher, the actions menu, and the overlord as a modal
// over whatever is shown (`#/overlord`, the TUI's overlay). The keys come from the daemon (`keys.list`), so they are
// the user's own. Round 3: each pane's terminal (termx.ts, by slot), its
// look (rlord's theme from `term.theme`, the page's font and size) and the
// terminal's own keys (copy, paste, find, text size: look.ts `termKey`).
// Only main.tsx imports this.

import { computed, effect, type ReadonlySignal, type Signal, signal } from "@preact/signals";
import type { Terminal } from "@xterm/xterm";
import { isRunning } from "../actions";
import type { PaneApi } from "../components/Pane";
import type {
  Group,
  KeyRow,
  Overlord,
  Row,
  SessionBase,
  Snapshot,
  TermTheme,
  UpdateNotice,
  TermVariant,
} from "../proto";
import type { TermCtx, TermExt } from "../term";
import { href, parse, type Route, route } from "../route";
import { query, SORTS, type Store } from "../store";
import { type Caps, LOCAL_CAPS, menu } from "../transport";
import { type FormKind, VIEW_ONLY } from "../ui";
import { open as openForm } from "../views/List";
import { openFork } from "../views/Session";
import {
  type Chord,
  digit,
  eventChord,
  keymap,
  type Keymap,
  type ListAction,
  type PageAction,
  listAction,
  pageAction,
} from "./keymap";
import {
  cleanFont,
  type Look,
  LOOK_KEY,
  loadLook,
  loadTheme,
  pickTheme,
  stepSize,
  THEME_KEY,
  termKey,
} from "./look";
import { Alerts } from "./alerts";
import { copyText, type Shell } from "./shell";
import { type Field, groupName, moveFavourite, toggleFavourite } from "./edits";
import { DesktopTerm } from "./termx";
import {
  clampWidth,
  type Command,
  loadSide,
  nextWaiting,
  Recent,
  type Side,
  SIDE_KEY,
  Toggles,
} from "./switch";

/** A yes/no question before an action (archive asks, as in the TUI). */
export interface Ask {
  question: string;
  yes: () => void;
}

/** The switcher's commands for the local-only screens (`menu(caps)` picks them). */
const SCREEN_COMMANDS: Record<"setup" | "keys" | "devices", Command> = {
  setup: { id: "setup", label: "setup", words: "code folder: where repos live" },
  keys: { id: "keys", label: "keys", words: "key bindings (read-only here)" },
  devices: { id: "devices", label: "devices", words: "remote access relay paired phones" },
};

/** The usage measures, in the TUI's order (`U` steps through them). */
const USAGE = ["turns", "tokens", "context"];

/** Narrow screens show the list or a view, not both (app.css). */
const NARROW = "(max-width: 899px)";

/** Where focus may come back to: a list row, the filter, a group, a pane. */
const HOME = ".side a.row, .side .filter, .side .group, .pane .xterm-helper-textarea";

/** The page's panes: the open session's, and the overlord's in its modal over it. */
export type Slot = "main" | "overlord";

/** What the actions menu is for. */
export type MenuFor =
  | { kind: "session"; s: SessionBase }
  | { kind: "overlord"; o: Overlord }
  | { kind: "group"; g: Group };

/** The details panel over session `id` (round 5): its tab, and a field opened for editing. */
export interface DetailsAt {
  id: string;
  tab: "card" | "events";
  /** Opened on this field (a key or the menu); `n` tells one request from the next. */
  edit: Field | null;
  n: number;
}

/** A group's edit from a key or its menu (the TUI's `p`, `K`/`J`, `R` on the group column). */
export type GroupAction = "favourite" | "up" | "down" | "rename";

/** The actions menu (the line's `⋯`, a row's right-click), at a point on screen. */
export interface MenuAt {
  of: MenuFor;
  x: number;
  y: number;
  /** Focus goes back here when it closes. */
  from: HTMLElement | null;
}

/** A session action the menu and the keys share (the TUI's row actions). */
export type RowAction =
  | "resume"
  | "restart"
  | "stop"
  | "pin"
  | "rename"
  | "describe"
  | "notes"
  | "tags"
  | "fork"
  | "archive"
  | "unarchive";

const MAC = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

function narrow(): boolean {
  return window.matchMedia(NARROW).matches;
}

/** Shown on screen (not under a hidden sidebar). */
function shownEl(el: HTMLElement | null | undefined): el is HTMLElement {
  return Boolean(el?.isConnected && el.offsetParent !== null);
}

export class Nav {
  /** The keys, once the daemon said them. */
  readonly keys = signal<Keymap | null>(null);
  readonly help = signal(false);
  readonly ask = signal<Ask | null>(null);
  /** The details panel over the open session (round 5). */
  readonly details = signal<DetailsAt | null>(null);
  /** The group being renamed (its tag), in its dialog. */
  readonly renaming = signal<string | null>(null);
  /**
   * What is shown under the overlord's modal: the last place that wasn't
   * `#/overlord` (the overlord isn't a place: it opens over one).
   */
  readonly under = signal<Route>({ kind: "list" });
  /** What the main area shows: the route, or under the overlord, what it opened over. */
  readonly place: ReadonlySignal<Route> = computed(() => {
    const r = route.value;
    return r.kind === "overlord" ? this.under.value : r;
  });
  /** The page calls you: the title, notifications, keys to the agent (round 4). */
  readonly alerts: Alerts;
  /** The sidebar's width and whether the user hid it (kept). */
  readonly side: Signal<Side>;
  /** A hidden sidebar shown over the pane for a moment (the back key). */
  readonly peek = signal(false);
  readonly switcher = signal(false);
  readonly menu = signal<MenuAt | null>(null);
  /** The terminal's font and size (kept per page). */
  readonly look: Signal<Look>;
  /** rlord's theme as the terminal's and the page's colours (`term.theme`), once asked. */
  readonly theme = signal<TermTheme | null>(null);
  /** A newer rlord release and how to install it (`update.notice`), on this machine's page only. */
  readonly update = signal<UpdateNotice | null>(null);
  /** The browser's appearance (a theme family follows it). */
  private readonly dark = signal(true);
  /** The colours the terminals and the page draw with now. */
  readonly colors: ReadonlySignal<TermVariant | null> = computed(() => {
    const t = this.theme.value;
    return t ? pickTheme(t, this.dark.value) : null;
  });
  /** The find bar, over the pane in this slot. */
  readonly find = signal<Slot | null>(null);
  /** The sidebar's grip is being dragged: the panes keep their size until it's let go. */
  readonly dragging = signal(false);

  private panes: Record<Slot, PaneApi | null> = { main: null, overlord: null };
  private terms: Record<Slot, DesktopTerm | null> = { main: null, overlord: null };
  /** The next pane to open in this slot takes the keyboard (opened by a key). */
  private paneFocus: Slot | null = null;
  /** What had the keyboard when the overlord's modal opened (it goes back there on close). */
  private overlordFrom: HTMLElement | null = null;
  /** Keys pressed on the page so far (a restore waiting a frame yields to one). */
  private keysSeen = 0;
  /** The last place focus was at home (see HOME). */
  private home: HTMLElement | null = null;
  /** Focus goes back here when the switcher closes without going anywhere. */
  private switchFrom: HTMLElement | null = null;
  private detailsN = 0;
  /** What had the keyboard when the details panel opened (an edit hands it back). */
  private detailsFrom: HTMLElement | null = null;
  private readonly recent = new Recent();
  private readonly pins = new Toggles();

  private readonly store: Store;
  private readonly storage: Storage | null;
  /** The Mac app's shell, when the page runs in it. */
  private readonly shell: Shell | null;
  /** What the page's connection can do (the local page's, or the Mac app's remote page's). */
  readonly caps: Caps;

  constructor(
    store: Store,
    storage: Storage | null = null,
    shell: Shell | null = null,
    caps: Caps = LOCAL_CAPS,
  ) {
    this.store = store;
    this.storage = storage;
    this.shell = shell;
    this.caps = caps;
    let raw: string | null = null;
    try {
      raw = storage?.getItem(SIDE_KEY) ?? null;
    } catch {
      // Storage off: the default.
    }
    this.side = signal(loadSide(raw));
    let look: string | null = null;
    try {
      look = storage?.getItem(LOOK_KEY) ?? null;
    } catch {
      // Storage off: the default.
    }
    this.look = signal(loadLook(look));
    this.alerts = new Alerts(
      store,
      storage,
      (r) => this.go(r),
      () => this.shownIds(),
      shell,
    );
    try {
      // The theme last drawn with, until the daemon answers (no flash of the default).
      this.theme.value = loadTheme(storage?.getItem(THEME_KEY) ?? null);
    } catch {
      // Storage off: the CSS defaults until the daemon answers.
    }
    if (typeof window !== "undefined" && window.matchMedia) {
      const m = window.matchMedia("(prefers-color-scheme: dark)");
      this.dark.value = m.matches;
      m.addEventListener("change", (e) => {
        this.dark.value = e.matches;
      });
    }
  }

  /** Ask the daemon for the keys (on every hello: a config reload may have moved one). */
  async load(): Promise<void> {
    if (this.caps.keys) {
      try {
        const r = await this.store.request<{ keys: KeyRow[] }>("keys.list");
        this.keys.value = keymap(r.keys);
        // (The browser tests wait for this before pressing keys.)
        document.documentElement.dataset.keys = "on";
      } catch {
        // Not answered: the next hello asks again.
      }
    }
    if (this.caps.updates) {
      try {
        this.update.value = await this.store.request<UpdateNotice | null>("update.notice");
      } catch {
        // Not answered (an older daemon): no notice.
      }
    }
    if (!this.caps.theme) return;
    try {
      const t = await this.store.request<TermTheme>("term.theme");
      this.theme.value = t;
      try {
        this.storage?.setItem(THEME_KEY, JSON.stringify(t));
      } catch {
        // Storage off: asked again on the next load.
      }
    } catch {
      // Not answered: the page keeps its colours until the next hello.
    }
  }

  /** The terminal's font and size changed: kept, and every pane redraws. */
  setLook(l: Look): void {
    this.look.value = l;
    try {
      this.storage?.setItem(LOOK_KEY, JSON.stringify(l));
    } catch {
      // Storage off: for this page only.
    }
  }

  /** The text size: a step bigger, smaller, or back to the default. */
  textSize(by: -1 | 0 | 1): void {
    const l = this.look.peek();
    this.setLook({ ...l, size: stepSize(l.size, by) });
  }

  /** The desktop's terminal for the pane in `slot` (term.ts `extend`, by views/panes.tsx). */
  extendFor(slot: Slot): (term: Terminal, ctx: TermCtx) => TermExt {
    return (term, ctx) => {
      const t = new DesktopTerm(
        term,
        ctx,
        this.look,
        this.colors,
        this.dragging,
        () => this.focusedSlot() === slot,
        (text) => copyText(this.shell, text),
      );
      this.terms[slot] = t;
      return {
        history: (text) => t.history(text),
        paused: () => t.paused(),
        dispose: () => {
          t.dispose();
          if (this.terms[slot] === t) {
            this.terms[slot] = null;
            if (this.find.peek() === slot) this.find.value = null;
          }
        },
      };
    };
  }

  /** The terminal in `slot`, while its pane is mounted (the find bar's). */
  termIn(slot: Slot): DesktopTerm | null {
    return this.terms[slot];
  }

  /** Open the find bar over the pane that has the keyboard. */
  openFind(): void {
    const slot = this.focusedSlot();
    if (this.terms[slot]) this.find.value = slot;
  }

  /** Close the find bar; the pane it searched gets the keyboard back. */
  closeFind(): void {
    const slot = this.find.peek();
    if (!slot) return;
    this.terms[slot]?.clearFind();
    this.find.value = null;
    this.panes[slot]?.focus();
  }

  /** Listen on the document. */
  install(): void {
    // The details panel is for the session it named: leaving it closes it
    // (the overlord's modal over it doesn't). A new place also closes the
    // peek and the menu; a session is remembered for the "previous
    // session" key. `#/overlord` opens the modal over the place shown,
    // which keeps its pane; leaving it hands the keyboard back.
    let was = "";
    let wasOverlord = false;
    effect(() => {
      const r = route.value;
      const under = this.under.peek();
      if (r.kind !== "overlord") this.under.value = r;
      const place = r.kind === "overlord" ? under : r;
      const d = this.details.peek();
      if (d && !(place.kind === "session" && place.id === d.id)) this.details.value = null;
      const h = href(r);
      if (h === was) return;
      was = h;
      this.peek.value = false;
      this.menu.value = null;
      if (r.kind === "session") this.recent.visit(h);
      const opened = r.kind === "overlord" && !wasOverlord;
      const closed = r.kind !== "overlord" && wasOverlord;
      wasOverlord = r.kind === "overlord";
      if (opened) {
        // (A key set these already; a link, a notification or the overlord's command didn't.)
        const a = document.activeElement;
        this.overlordFrom ??= a instanceof HTMLElement && a !== document.body ? a : null;
        this.paneFocus = "overlord";
      } else if (closed) {
        if (this.paneFocus === "overlord") this.paneFocus = null;
        const from = this.overlordFrom;
        this.overlordFrom = null;
        // Back to what it opened over: the keyboard goes back where it was
        // (unless a key pressed meanwhile already moved it on).
        if (h === href(under)) {
          const keys = this.keysSeen;
          requestAnimationFrame(() => {
            if (this.keysSeen !== keys) return;
            if (shownEl(from)) from.focus({ preventScroll: true });
            else this.restore();
          });
        }
      }
    });
    // A toggle the snapshot now shows is no longer pending.
    effect(() => {
      for (const r of this.store.snapshot.value?.rows ?? []) this.pins.seen(r.id, r.pinned);
    });
    document.addEventListener("keydown", () => this.keysSeen++, true);
    document.addEventListener("keydown", (e) => this.onKey(e));
    this.alerts.install();
    // A form opens with the cursor in its first field. (The shared Modal
    // starts on its close button, which the phone wants; a form may show
    // "loading…" in it first, so this waits a moment for the field.)
    let openedAt = Number.NEGATIVE_INFINITY;
    effect(() => {
      if (this.store.form.value) openedAt = performance.now();
    });
    const toField = (close: HTMLElement): void => {
      if (document.activeElement !== close || performance.now() - openedAt > 1500) return;
      const field = close
        .closest(".modal")
        ?.querySelector<HTMLElement>(
          "textarea, input:not([type=checkbox]):not([type=radio]):not([type=hidden]), select",
        );
      if (field) field.focus();
      else setTimeout(() => toField(close), 50);
    };
    document.addEventListener("focusin", (e) => {
      const t = e.target;
      if (!(t instanceof HTMLElement)) return;
      if (t.matches(HOME) && !t.closest(".overlord-modal")) this.home = t;
      if (t.matches(".modal-head .close")) toField(t);
      // Into the pane: the peeking list goes away again.
      if (this.peek.peek() && t.closest(".main")) this.peek.value = false;
    });
    // A row's actions on right-click (and the menu key on a focused row);
    // a group's on the Groups tab.
    document.addEventListener("contextmenu", (e) => {
      const g =
        e.target instanceof Element ? e.target.closest<HTMLElement>(".side .groups .group") : null;
      const group = g ? this.groupOf(g) : undefined;
      if (g && group) {
        e.preventDefault();
        this.openMenu({ kind: "group", g: group }, e.clientX, e.clientY, g);
        return;
      }
      const a =
        e.target instanceof Element ? e.target.closest<HTMLAnchorElement>(".side a.row") : null;
      if (!a) return;
      const of = this.menuFor(a);
      if (!of) return;
      e.preventDefault();
      this.openMenu(of, e.clientX, e.clientY, a);
    });
    // Focus fell to nothing (a form closed, a row was archived or moved
    // by a new sort): it comes back home.
    document.addEventListener("focusout", () => {
      setTimeout(() => {
        const a = document.activeElement;
        if (a && a !== document.body) return;
        this.restore();
      }, 0);
    });
  }

  /**
   * Bound by a pane while it is mounted (views/panes.tsx), one per slot.
   * Unbinding names the pane that went, so a new pane bound first stays.
   */
  bindPane(slot: Slot, api: PaneApi | null, gone?: PaneApi): void {
    if (api) this.panes[slot] = api;
    else if (!gone || this.panes[slot] === gone) this.panes[slot] = null;
    // Opened by a key: the keyboard at once, not when its link opens (what
    // is typed meanwhile is sent then, pane.ts), so a key pressed elsewhere
    // in between keeps the keyboard where it went.
    if (api) this.paneOpened(slot, api);
  }

  /** A pane is up or its link opened: give it the keyboard if a key opened it. */
  paneOpened(slot: Slot, api: PaneApi): void {
    if (this.paneFocus !== slot) return;
    this.paneFocus = null;
    api.focus();
  }

  /**
   * A keydown in the pane: page keys, and the terminal's own (copy,
   * paste, find, text size); everything else is the agent's. "native":
   * the browser's own (its paste), not xterm.js's.
   */
  paneKey(e: KeyboardEvent): boolean | "native" {
    const tk = termKey(e, MAC);
    if (tk) return this.termKey(tk);
    const km = this.keys.peek();
    const c = eventChord(e);
    if (!km || !c || this.store.form.peek()) return false;
    const a = pageAction(km, c);
    if (!a) return false;
    this.page(a);
    return true;
  }

  private termKey(k: NonNullable<ReturnType<typeof termKey>>): boolean | "native" {
    const t = this.terms[this.focusedSlot()];
    switch (k) {
      case "copy":
        // Nothing selected: Cmd-C does nothing either way; Ctrl-Shift-C
        // must never reach the agent as Ctrl-C.
        return t?.copy() || !MAC;
      case "paste":
        // The browser's paste (bracketed by xterm.js when the agent asked).
        return "native";
      case "find":
        this.openFind();
        return true;
      case "bigger":
        this.textSize(1);
        return true;
      case "smaller":
        this.textSize(-1);
        return true;
      case "size_reset":
        this.textSize(0);
        return true;
    }
  }

  /** Focus back where it was, else the list's row for what is shown, else the pane. */
  restore(): void {
    if (this.store.form.peek() || this.help.peek() || this.ask.peek()) return;
    if (this.switcher.peek() || this.menu.peek() || this.renaming.peek()) return;
    if (route.peek().kind === "overlord") {
      this.panes.overlord?.focus();
      return;
    }
    const h = this.home;
    if (shownEl(h)) {
      h.focus({ preventScroll: true });
      return;
    }
    const row = this.routeRow() ?? this.rows()[0];
    if (shownEl(row)) {
      row.focus({ preventScroll: true });
      return;
    }
    this.panes.main?.focus();
  }

  private onKey(e: KeyboardEvent): void {
    if (e.defaultPrevented || e.isComposing) return;
    const t = e.target instanceof HTMLElement ? e.target : null;
    // The pane's own keys went through paneKey (term.ts).
    if (t?.closest(".pane")) return;
    // The switcher and the menu read their own keys.
    if (t?.closest(".switcher, .menu-pop")) return;
    const km = this.keys.peek();
    // The menu key (or Shift-F10) on a focused row: its actions, under it.
    const menuKey = e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey);
    if (menuKey && t instanceof HTMLElement && t.matches(".side .groups .group")) {
      const g = this.groupOf(t);
      if (g) {
        e.preventDefault();
        const b = t.getBoundingClientRect();
        this.openMenu({ kind: "group", g }, b.left + 24, b.bottom, t);
      }
      return;
    }
    if (menuKey && t instanceof HTMLAnchorElement && t.matches(".side a.row")) {
      const of = this.menuFor(t);
      if (of) {
        e.preventDefault();
        const b = t.getBoundingClientRect();
        this.openMenu(of, b.left + 24, b.bottom, t);
      }
      return;
    }
    const c = eventChord(e);
    if (!c) return;
    // The menu is open but hasn't the keyboard yet: Escape still closes it.
    if (this.menu.peek()) {
      if (c.key === "esc") {
        e.preventDefault();
        this.closeMenu();
      }
      return;
    }
    if (this.ask.peek()) {
      this.answer(c, e);
      return;
    }
    // A form (and the help, a group's rename) has the keyboard: Escape is the modal's.
    if (this.store.form.peek() || this.renaming.peek()) return;
    // (Escape here too, not only in the Modal: its listener comes after
    // the first paint, and a fast Escape would miss it.)
    if (this.help.peek()) {
      if (c.key === "esc" || (km && listAction(km, c) === "help")) {
        e.preventDefault();
        this.closeHelp();
      }
      return;
    }
    if (!km) return;
    const p = pageAction(km, c);
    if (p) {
      e.preventDefault();
      this.page(p);
      return;
    }
    // The list's keys don't reach the list under the overlord's modal.
    if (route.peek().kind === "overlord") return;
    if (t?.closest("input, textarea, select, [contenteditable]")) {
      if (t.closest(".side")) this.inField(t, c, e);
      return;
    }
    // The list's keys only from the list or from nowhere in particular;
    // a button keeps its own Enter and Space.
    if (t && t !== document.body && !t.closest(".side")) return;
    if (t instanceof HTMLButtonElement && !t.closest(".groups")) {
      if (c.key === "enter" || c.key === "space") return;
    }
    const n = digit(c);
    if (n !== null) {
      const row = this.sessionRows()[n - 1];
      if (row) {
        e.preventDefault();
        this.openRow(row);
      }
      return;
    }
    const a = listAction(km, c);
    if (!a) return;
    if (this.list(a)) e.preventDefault();
  }

  // --- page keys ---

  private page(a: PageAction): void {
    switch (a) {
      case "back":
        this.back();
        return;
      case "overlord":
        this.overlord();
        return;
      case "take": {
        const p = this.focusedPane();
        if (p?.take()) p.focus();
        return;
      }
      case "next":
      case "prev":
        this.step(a === "next" ? 1 : -1);
        return;
      case "switcher":
        if (this.switcher.peek()) this.closeSwitcher();
        else this.openSwitcher();
        return;
      case "previous":
        this.previous();
        return;
      case "needs":
        void this.needs();
        return;
    }
  }

  /** The pane that has the keyboard, else the overlord's when its modal is open, else the main one. */
  private focusedPane(): PaneApi | null {
    return this.panes[this.focusedSlot()];
  }

  private focusedSlot(): Slot {
    const a = document.activeElement;
    if (a?.closest(".overlord-modal")) return "overlord";
    if (a?.closest(".main")) return "main";
    return route.peek().kind === "overlord" ? "overlord" : "main";
  }

  /** Back to the list, on the row of what was shown (a hidden list peeks over the pane). */
  back(): void {
    const r = route.peek();
    // Over the overlord's modal it closes it, as in the TUI's overlay.
    if (r.kind === "overlord") {
      this.closeOverlord();
      return;
    }
    if (narrow() && r.kind !== "list") {
      location.hash = "#/";
      requestAnimationFrame(() => this.focusRow(this.rowFor(r) ?? this.rows()[0]));
      return;
    }
    if (this.side.peek().hidden) {
      this.peek.value = true;
      requestAnimationFrame(() => this.focusRow(this.routeRow() ?? this.rows()[0]));
      return;
    }
    this.focusRow(this.routeRow() ?? this.rows()[0]);
  }

  /**
   * The overlord key: its modal over whatever is shown (the list, a
   * session, nothing), as the TUI's overlay; the key again closes it.
   */
  overlord(): void {
    if (route.peek().kind === "overlord") this.closeOverlord();
    else this.openOverlord();
  }

  /** Open the overlord's modal over what is shown; its pane takes the keyboard. */
  openOverlord(): void {
    if (route.peek().kind === "overlord") {
      this.panes.overlord?.focus();
      return;
    }
    const a = document.activeElement;
    this.overlordFrom = a instanceof HTMLElement && a !== document.body ? a : null;
    this.paneFocus = "overlord";
    this.peek.value = false;
    location.hash = href({ kind: "overlord" });
  }

  /** Close the overlord's modal: back to what it opened over, and the keyboard to where it was. */
  closeOverlord(): void {
    if (route.peek().kind !== "overlord") return;
    location.hash = href(this.under.peek());
  }

  /** The session the user was in before this one (and pressed again, back). */
  previous(): void {
    const to = this.recent.previous(href(route.peek()));
    if (!to) {
      this.store.toast.value = "no previous session yet";
      return;
    }
    this.go(parse(to));
  }

  /** The next session waiting on you (needs you first, then your turn), in the list's order. */
  async needs(): Promise<void> {
    const v = this.store.view.peek();
    let rows: Row[];
    try {
      const snap = await this.store.request<Snapshot>("snapshot", {
        view: query({ ...v, search: "", archived: "live" }),
      });
      rows = snap.rows;
    } catch (err) {
      this.store.toast.value = err instanceof Error ? err.message : String(err);
      return;
    }
    const r = route.peek();
    const next = nextWaiting(rows, r.kind === "session" ? r.id : null);
    if (!next) {
      this.store.toast.value = "nothing else is waiting on you";
      return;
    }
    this.openSession(next);
  }

  // --- the sidebar ---

  /** Hide or show the list (kept); hiding it gives the pane the keyboard. */
  toggleSide(): void {
    const hidden = !this.side.peek().hidden;
    this.saveSide({ ...this.side.peek(), hidden });
    this.peek.value = false;
    if (hidden) {
      const p = this.panes.main;
      if (p) p.focus();
      else this.restore();
    }
  }

  /** The list's width while dragging (`save`: and keep it). */
  setWidth(px: number, save: boolean): void {
    const width = clampWidth(px, window.innerWidth);
    if (save) this.saveSide({ ...this.side.peek(), width });
    else this.side.value = { ...this.side.peek(), width };
  }

  private saveSide(s: Side): void {
    this.side.value = s;
    try {
      this.storage?.setItem(SIDE_KEY, JSON.stringify(s));
    } catch {
      // Storage off: it lasts as long as the page.
    }
  }

  // --- the switcher ---

  openSwitcher(): void {
    if (this.store.form.peek()) return;
    const a = document.activeElement;
    this.switchFrom = a instanceof HTMLElement && a !== document.body ? a : null;
    this.menu.value = null;
    this.switcher.value = true;
  }

  /** Close it; focus goes back where it was (unless `goingOn`: a pick moves it). */
  closeSwitcher(goingOn = false): void {
    this.switcher.value = false;
    const from = this.switchFrom;
    this.switchFrom = null;
    if (goingOn) return;
    if (shownEl(from)) from.focus({ preventScroll: true });
    else requestAnimationFrame(() => this.restore());
  }

  /**
   * Open a session from the switcher or a key (a stopped one resumes first,
   * except on a view-only device: it only opens).
   */
  openSession(s: SessionBase): void {
    if (s.status === "stopped" && !s.archived_at && this.store.input.peek()) {
      this.run("resuming…", "session.resume", s);
    }
    this.go({ kind: "session", id: s.id });
  }

  /** The commands the switcher offers (the TUI launcher's that make sense here, and the page's). */
  commands(): Command[] {
    const km = this.keys.peek();
    const key = (a: ListAction): string | undefined => km?.list.find((b) => b.action === a)?.label;
    const pk = (a: PageAction): string | undefined => km?.page.find((b) => b.action === a)?.label;
    const v = this.store.view.peek();
    const r = route.peek();
    const prev = this.recent.previous(href(r));
    const prevName = prev ? this.placeName(parse(prev)) : null;
    const o = this.store.snapshot.peek()?.overlord ?? null;
    const out: Command[] = [
      {
        id: "previous",
        label: prevName ? `previous: ${prevName}` : "previous session",
        words: "back last recent",
        key: pk("previous"),
      },
      { id: "needs", label: "needs you", words: "next waiting your turn", key: pk("needs") },
      { id: "overlord", label: "overlord", words: "open it over this", key: pk("overlord") },
      { id: "list", label: "list", words: "back home sessions", key: pk("back") },
      {
        id: "sidebar",
        label: this.side.peek().hidden ? "show the list" : "hide the list",
        words: "sidebar",
        key: "b",
      },
      { id: "search", label: "search", words: "filter the list", key: key("filter") },
      {
        id: "new",
        label: "new",
        words: "new session: describe it to the overlord",
        key: key("new"),
      },
    ];
    if (r.kind === "session") {
      out.push(
        {
          id: "fork",
          label: "fork",
          words: "this session: a copy of its conversation",
          key: key("fork"),
        },
        {
          id: "archive",
          label: "archive",
          words: "this session (asks first)",
          key: key("archive"),
        },
        {
          id: "details",
          label: "details",
          words: "this session: status, notes, tags, sub-agents",
          key: "i",
        },
        {
          id: "events",
          label: "event log",
          words: "this session's events",
          key: key("toggle_log"),
        },
      );
    }
    const sortWords: Record<string, string> = {
      activity: "last message",
      user: "last prompt",
      state: "status change",
      created: "created",
      name: "name",
      usage: "usage",
    };
    for (const s of SORTS) {
      out.push({
        id: `sort:${s.sort}`,
        label: `sort ${sortWords[s.sort] ?? s.label}`,
        words: `${s.label}${s.sort === v.sort ? " (now)" : ""}`,
      });
    }
    out.push(
      { id: "reverse", label: "reverse", words: "reverse the sort", key: key("reverse_sort") },
      {
        id: "archived",
        label: "archived",
        words: v.archived === "live" ? "show archived sessions" : "show live sessions",
        key: key("toggle_archived"),
      },
    );
    for (const u of USAGE) {
      out.push({ id: `usage:${u}`, label: `usage ${u}`, words: "Usage column" });
    }
    out.push(
      { id: "tabs", label: "tabs", words: "sessions tab groups tab", key: key("switch_tab") },
      {
        id: "dense",
        label: this.side.peek().dense ? "two lines per session" : "one line per session",
        words: "dense list rows compact",
      },
      // The local-only screens this connection has (`caps`).
      ...menu(this.caps).map((m) => SCREEN_COMMANDS[m]),
      { id: "help", label: "help", words: "keys and symbols cheat sheet", key: key("help") },
      {
        id: "text:+",
        label: "bigger text",
        words: "terminal font size zoom in",
        key: MAC ? "⌘+" : "Ctrl-+",
      },
      {
        id: "text:-",
        label: "smaller text",
        words: "terminal font size zoom out",
        key: MAC ? "⌘-" : "Ctrl--",
      },
      {
        id: "text:0",
        label: "text size reset",
        words: "terminal font size default",
        key: MAC ? "⌘0" : "Ctrl-0",
      },
      {
        id: "font:",
        label: "terminal font default",
        words: `font family: type "font NAME" for another (now ${this.look.peek().font || "default"})`,
      },
      {
        id: "find",
        label: "find",
        words: "search the pane's history",
        key: MAC ? "⌘F" : "Ctrl-Shift-F",
      },
      {
        id: "notify",
        label: this.alerts.notifyOn.peek() ? "notifications off" : "notifications on",
        words: "notify me when a session needs you, while the page is away",
      },
    );
    // (The Mac app gives the page every key already.)
    if (!this.alerts.inApp) {
      out.push({
        id: "lock_keys",
        label: this.alerts.locked.peek() ? "keys back to the browser" : "keys to the agent",
        words: "full screen keyboard lock Ctrl-W Cmd-W reach the terminal",
      });
    }
    for (const a of o?.overlords ?? []) {
      if (a.active || !a.installed) continue;
      out.push({
        id: `switch:${a.agent}`,
        label: `overlord ${a.agent}`,
        words: `switch to the overlord on ${a.label}`,
      });
    }
    return out;
  }

  /** The ids the page shows: the open session, or the overlord while its modal covers it. */
  private shownIds(): string[] {
    const r = route.peek();
    const o = this.store.snapshot.peek()?.overlord?.id;
    const ids: string[] = [];
    if (r.kind === "session") ids.push(r.id);
    if (o && r.kind === "overlord") ids.push(o);
    return ids;
  }

  /** Notifications on or off (asked on this click or key). */
  async toggleNotify(): Promise<void> {
    this.store.toast.value = await this.alerts.toggleNotify();
  }

  /** Full screen with the browser's keys locked to the page, or back. */
  async toggleKeys(): Promise<void> {
    this.store.toast.value = await this.alerts.toggleKeys();
  }

  /** What a place is called (the switcher's "previous: …"). */
  private placeName(r: Route): string | null {
    if (r.kind === "overlord") return "overlord";
    if (r.kind === "session") return this.store.row(r.id)?.name ?? null;
    return null;
  }

  /** Run a switcher command. */
  command(id: string): void {
    const store = this.store;
    const form = (k: FormKind) => openForm(store, k, this.caps);
    if (id.startsWith("sort:")) {
      const s = SORTS.find((x) => `sort:${x.sort}` === id);
      if (s) store.setView({ sort: s.sort, reverse: false });
      return;
    }
    if (id.startsWith("usage:")) {
      store.setView({ usage: id.slice("usage:".length) });
      return;
    }
    if (id.startsWith("text:")) {
      this.textSize(id === "text:+" ? 1 : id === "text:-" ? -1 : 0);
      return;
    }
    if (id.startsWith("font:")) {
      this.setLook({ ...this.look.peek(), font: cleanFont(id.slice("font:".length)) });
      return;
    }
    if (id === "find") {
      // (After the switcher hands the keyboard back to the pane.)
      requestAnimationFrame(() => this.openFind());
      return;
    }
    if (id.startsWith("switch:")) {
      if (this.refused()) return;
      const agent = id.slice("switch:".length);
      store.request("overlord.switch", { agent }).catch((err: unknown) => {
        store.toast.value = err instanceof Error ? err.message : String(err);
      });
      return;
    }
    const r = route.peek();
    const s = r.kind === "session" ? (store.row(r.id) ?? null) : null;
    switch (id) {
      case "notify":
        void this.toggleNotify();
        return;
      case "lock_keys":
        void this.toggleKeys();
        return;
      case "previous":
        this.previous();
        return;
      case "needs":
        void this.needs();
        return;
      case "overlord":
        this.overlord();
        return;
      case "list":
        this.back();
        return;
      case "sidebar":
        this.toggleSide();
        return;
      case "search":
        if (this.side.peek().hidden) this.peek.value = true;
        requestAnimationFrame(() => this.list("filter"));
        return;
      case "new":
        form("describe");
        return;
      case "fork":
        if (s) this.rowAction("fork", s);
        return;
      case "archive":
        if (s) this.rowAction("archive", s);
        return;
      case "details":
        if (s) this.openDetails(s);
        return;
      case "events":
        if (s) this.openDetails(s, null, "events");
        return;
      case "dense":
        this.toggleDense();
        return;
      case "reverse":
        this.list("reverse_sort");
        return;
      case "archived":
        this.list("toggle_archived");
        return;
      case "tabs":
        this.list("switch_tab");
        return;
      case "setup":
        form("setup");
        return;
      case "keys":
        form("keys");
        return;
      case "devices":
        form("devices");
        return;
      case "help":
        this.help.value = true;
        return;
    }
  }

  // --- the actions menu ---

  /** What a list row's menu is for (a session; the overlord's row has none). */
  private menuFor(a: HTMLAnchorElement): MenuFor | null {
    const s = this.sessionOf(a);
    return s ? { kind: "session", s } : null;
  }

  openMenu(of: MenuFor, x: number, y: number, from: HTMLElement | null): void {
    this.menu.value = { of, x, y, from };
  }

  /** Close the menu; focus goes back to what opened it (unless an action moves it). */
  closeMenu(keepFocus = false): void {
    const m = this.menu.peek();
    this.menu.value = null;
    if (keepFocus) return;
    if (shownEl(m?.from)) m.from.focus({ preventScroll: true });
    else this.restore();
  }

  /** The list key for a menu item, as the help writes it. */
  keyOf(a: ListAction): string | undefined {
    return this.keys.peek()?.list.find((b) => b.action === a)?.label;
  }

  /** Pinned, as the user last asked (a pin key pressed twice quickly unpins). */
  pinnedOf(s: SessionBase): boolean {
    return this.pins.value(s.id, s.pinned);
  }

  /**
   * A session action, from a key or the menu (the TUI's rules: archive
   * asks; restart, stop, pin and unarchive act at once with a notice;
   * rename, describe, notes and tags open the details panel on that
   * field).
   * `row`: the list row it was pressed on (focus moves on after archive).
   */
  rowAction(a: RowAction, s: SessionBase, row?: HTMLAnchorElement): boolean {
    // A view-only device changes nothing: it opens, forks (the form says
    // so) and reads, and is told so for the rest.
    if (a !== "resume" && a !== "fork" && this.refused()) return true;
    switch (a) {
      case "resume":
        if (s.archived_at || isRunning(s)) return false;
        this.openSession(s);
        return true;
      case "fork":
        openFork(this.store, s);
        return true;
      case "restart":
        this.run("restarted", "session.restart", s);
        return true;
      case "stop":
        this.run("stopped", "session.stop", s);
        return true;
      case "unarchive":
        if (!s.archived_at) return false;
        this.run("unarchived", "session.unarchive", s);
        return true;
      case "pin": {
        if (s.archived_at) return false;
        const pinned = !this.pinnedOf(s);
        this.pins.asked(s.id, pinned);
        this.run(pinned ? "pinned" : "unpinned", "session.pin", s, { pinned }, () =>
          this.pins.failed(s.id, pinned),
        );
        return true;
      }
      case "archive": {
        if (s.archived_at) return false;
        // Focus goes to the next row once this one leaves the list.
        const rows = this.rows();
        const at = row ? rows.indexOf(row) : -1;
        const next = at >= 0 ? (rows[at + 1] ?? rows[at - 1]) : undefined;
        this.ask.value = {
          question: `Archive ${s.name}?`,
          yes: () => {
            if (next) this.home = next;
            this.run("archived", "session.archive", s);
          },
        };
        return true;
      }
      case "rename":
      case "describe":
      case "notes":
      case "tags": {
        if (s.archived_at) return false;
        this.openDetails(s, a === "rename" ? "name" : a === "describe" ? "description" : a);
        return true;
      }
    }
  }

  // --- the details panel and the groups (round 5) ---

  /**
   * Open the details panel over session `s` (its view opens first), on
   * `tab`, with `edit` opened for editing.
   */
  openDetails(
    s: Pick<SessionBase, "id">,
    edit: Field | null = null,
    tab: DetailsAt["tab"] = "card",
  ): void {
    if (!this.caps.details) {
      this.store.toast.value = "the details panel needs a newer rlord on the computer";
      return;
    }
    const a = document.activeElement;
    // (Not from inside the panel: an edit there hands focus back to where the panel was opened from.)
    if (a instanceof HTMLElement && a !== document.body && !a.closest(".details-panel")) {
      this.detailsFrom = a;
    }
    this.detailsN += 1;
    this.details.value = { id: s.id, tab, edit, n: this.detailsN };
    if (href(route.peek()) !== href({ kind: "session", id: s.id })) {
      location.hash = href({ kind: "session", id: s.id });
    }
  }

  /** The details key: open them over the session, or close them when they are open on it. */
  toggleDetails(s: Pick<SessionBase, "id">, tab: DetailsAt["tab"] = "card"): void {
    const d = this.details.peek();
    if (d && d.id === s.id && d.tab === tab) this.closeDetails();
    else this.openDetails(s, null, tab);
  }

  /**
   * An edit in the panel is over (saved or not): focus goes back to where
   * it was opened from. `n`: the request it was opened by; once a newer
   * one is open (a key pressed while a save was on its way), nothing.
   */
  editDone(n?: number): void {
    const d = this.details.peek();
    if (n !== undefined && d?.n !== n) return;
    if (d) this.details.value = { ...d, edit: null };
    const from = this.detailsFrom;
    requestAnimationFrame(() => {
      // (Unless something took the keyboard meanwhile: the next edit's field.)
      const a = document.activeElement;
      if (a && a !== document.body && !a.closest(".details-panel")) return;
      if (a?.closest(".details-panel .field.editing, .details-panel .tags-edit.editing")) return;
      if (shownEl(from)) from.focus({ preventScroll: true });
      else this.restore();
    });
  }

  /** Close the details panel; the session's pane takes the keyboard. */
  closeDetails(): void {
    this.details.value = null;
    const p = this.panes.main;
    if (p) requestAnimationFrame(() => p.focus());
    else requestAnimationFrame(() => this.restore());
  }

  /** The group a group-column button stands for (the snapshot's, in the same order). */
  groupOf(el: Element): Group | undefined {
    const all = [...document.querySelectorAll(".side .groups .group")];
    const i = all.indexOf(el);
    return i < 0 ? undefined : this.store.snapshot.peek()?.groups[i];
  }

  /**
   * The favourite groups, in order: the whole stored list (`tag.order`
   * read), not the snapshot's groups, which are only the shown rows'
   * (an edit from those would drop a favourite the filter hides).
   */
  private async favourites(): Promise<string[]> {
    const r = await this.store.request<{ order: string[] }>("tag.order");
    return r.order;
  }

  /**
   * A view-only device can't change anything (the host refuses it): true,
   * after saying so, on one.
   */
  refused(): boolean {
    if (this.store.input.peek()) return false;
    this.store.toast.value = VIEW_ONLY;
    return true;
  }

  /** A group's edit (the TUI's rules: untagged is no favourite and can't be renamed). */
  groupAction(a: GroupAction, g: Group): Promise<void> {
    const store = this.store;
    const say = (t: string) => {
      store.toast.value = t;
    };
    if (this.refused()) return Promise.resolve();
    if (!this.caps.groups) {
      say("group edits need a newer rlord on the computer");
      return Promise.resolve();
    }
    if (a === "rename") {
      if (!g.tag) say("untagged isn't a group you can rename");
      else this.renaming.value = g.tag;
      return Promise.resolve();
    }
    return (async () => {
      try {
        const now = await this.favourites();
        const order =
          a === "favourite"
            ? toggleFavourite(now, g.tag)
            : moveFavourite(now, g.tag, a === "up" ? -1 : 1);
        if (!order) {
          say(
            a === "favourite"
              ? "untagged can't be a favourite"
              : `${this.keyOf("pin") ?? "p"} first makes it a favourite`,
          );
          return;
        }
        await store.request("tag.order", { order });
        if (a !== "favourite") return;
        say(
          order.includes(g.tag)
            ? `#${g.tag} is a favourite (K/J to reorder)`
            : `#${g.tag} is no longer a favourite`,
        );
      } catch (err) {
        say(err instanceof Error ? err.message : String(err));
      }
    })();
  }

  /** Rename group `from` (its dialog's Enter). Resolves to an error to show, or null when done. */
  async renameGroup(from: string, to: string): Promise<string | null> {
    const n = groupName(to);
    if ("error" in n) return n.error;
    if (n.tag === from) {
      this.closeRename();
      return null;
    }
    try {
      const r = await this.store.request<{ sessions: number }>("tag.rename", { from, to: n.tag });
      if (this.store.view.peek().group === from) this.store.setView({ group: n.tag });
      this.store.toast.value = `#${from} is #${n.tag} now (${r.sessions} ${r.sessions === 1 ? "session" : "sessions"})`;
      this.closeRename();
      return null;
    } catch (err) {
      return err instanceof Error ? err.message : String(err);
    }
  }

  closeRename(): void {
    this.renaming.value = null;
    requestAnimationFrame(() => this.restore());
  }

  /** One line per session in the list, or two (kept). */
  toggleDense(): void {
    this.saveSide({ ...this.side.peek(), dense: !this.side.peek().dense });
  }

  /** The next or previous session in the list's order. */
  private step(by: 1 | -1): void {
    const rows = this.sessionRows();
    if (rows.length === 0) return;
    const at = rows.indexOf(this.routeRow() as HTMLAnchorElement);
    const i = at < 0 ? 0 : (at + by + rows.length) % rows.length;
    const row = rows[i];
    if (row) this.openRow(row);
  }

  /** Show `r`; its pane takes the keyboard. */
  private go(r: Route): void {
    if (r.kind === "list") {
      location.hash = "#/";
      requestAnimationFrame(() => this.back());
      return;
    }
    if (r.kind === "overlord") {
      this.openOverlord();
      return;
    }
    const now = route.peek();
    // The session the overlord's modal is over: close it (its pane is still there).
    if (now.kind === "overlord" && href(this.under.peek()) === href(r)) {
      this.closeOverlord();
      return;
    }
    const same = href(now) === href(r);
    this.paneFocus = "main";
    const p = this.panes.main;
    if (same && p) {
      this.paneFocus = null;
      p.focus();
      return;
    }
    location.hash = href(r);
  }

  // --- the list ---

  /** Every row: the overlord's, then the sessions (the open group's, on Groups). */
  private rows(): HTMLAnchorElement[] {
    return [...document.querySelectorAll<HTMLAnchorElement>(".side a.row")];
  }

  private sessionRows(): HTMLAnchorElement[] {
    return [...document.querySelectorAll<HTMLAnchorElement>(".side .rows a.row")];
  }

  private rowFor(r: Route): HTMLAnchorElement | undefined {
    const h = href(r);
    return this.rows().find((a) => a.getAttribute("href") === h);
  }

  /** The row of what is shown. */
  private routeRow(): HTMLAnchorElement | undefined {
    return this.rowFor(route.peek());
  }

  /** The row keys act on: the focused one, else what is shown. */
  private cursor(): HTMLAnchorElement | undefined {
    const a = document.activeElement;
    if (a instanceof HTMLAnchorElement && a.matches(".side a.row")) return a;
    return this.routeRow();
  }

  private focusRow(a: HTMLElement | undefined): void {
    if (!a) return;
    a.focus({ preventScroll: true });
    a.scrollIntoView({ block: "nearest" });
  }

  /** The session a row stands for (not the overlord's). */
  private sessionOf(a: HTMLAnchorElement | undefined): Row | undefined {
    if (!a) return undefined;
    const r = parse(a.getAttribute("href") ?? "");
    return r.kind === "session" ? this.store.row(r.id) : undefined;
  }

  /** Open a row; its pane takes the keyboard (a stopped session resumes first, as `enter` does in the TUI). */
  private openRow(a: HTMLAnchorElement): void {
    const s = this.sessionOf(a);
    if (s) this.openSession(s);
    else this.go(parse(a.getAttribute("href") ?? ""));
  }

  /** Move the cursor by `by` rows (or to an end). */
  private move(to: number | "top" | "bottom"): void {
    const inGroups = document.activeElement?.closest(".side .groups");
    if (inGroups) {
      this.moveGroup(to);
      return;
    }
    const rows = this.rows();
    if (rows.length === 0) return;
    let i: number;
    if (to === "top") i = 0;
    else if (to === "bottom") i = rows.length - 1;
    else {
      const at = rows.indexOf(this.cursor() as HTMLAnchorElement);
      i = at < 0 ? 0 : Math.min(rows.length - 1, Math.max(0, at + to));
    }
    this.focusRow(rows[i]);
  }

  /** The Groups tab's group column: move and pick. */
  private moveGroup(to: number | "top" | "bottom"): void {
    const groups = [...document.querySelectorAll<HTMLButtonElement>(".side .groups .group")];
    if (groups.length === 0) return;
    const at = groups.findIndex((g) => g === document.activeElement);
    const i =
      to === "top"
        ? 0
        : to === "bottom"
          ? groups.length - 1
          : Math.min(groups.length - 1, Math.max(0, at + to));
    const g = groups[i];
    if (!g) return;
    g.click();
    g.focus();
  }

  private focusGroups(): void {
    const g =
      document.querySelector<HTMLElement>(".side .groups .group.on") ??
      document.querySelector<HTMLElement>(".side .groups .group");
    g?.focus();
  }

  /** A list key. True when it did something. */
  private list(a: ListAction): boolean {
    const store = this.store;
    const view = store.view.peek();
    const row = this.cursor();
    const s = this.sessionOf(row);
    // On the group column, the group's own keys (the TUI's).
    const at = document.activeElement;
    const g =
      at instanceof HTMLElement && at.matches(".side .groups .group")
        ? this.groupOf(at)
        : undefined;
    if (g) {
      const ga: GroupAction | null =
        a === "pin"
          ? "favourite"
          : a === "rename"
            ? "rename"
            : a === "fav_up"
              ? "up"
              : a === "fav_down"
                ? "down"
                : null;
      if (ga) {
        void this.groupAction(ga, g);
        return true;
      }
      // `l` (the log key) on the group column goes into the group, as in the TUI.
      if (a === "toggle_log") return this.list("groups_tab");
    }
    switch (a) {
      case "up":
        this.move(-1);
        return true;
      case "down":
        this.move(1);
        return true;
      case "top":
        this.move("top");
        return true;
      case "bottom":
        this.move("bottom");
        return true;
      case "attach": {
        const focused = document.activeElement;
        if (focused instanceof HTMLButtonElement && focused.closest(".side .groups")) {
          this.focusRow(this.sessionRows()[0]);
          return true;
        }
        if (!row) return false;
        this.openRow(row);
        return true;
      }
      case "filter": {
        const f = document.querySelector<HTMLInputElement>(".side .filter");
        f?.focus();
        f?.select();
        return true;
      }
      case "new":
        openForm(store, "describe", this.caps);
        return true;
      case "help":
        this.help.value = true;
        return true;
      case "overlord":
        this.overlord();
        return true;
      case "sort": {
        const i = SORTS.findIndex((x) => x.sort === view.sort);
        const next = SORTS[(i + 1) % SORTS.length];
        if (next) store.setView({ sort: next.sort, reverse: false });
        store.toast.value = `sorted by ${next?.label ?? view.sort}`;
        return true;
      }
      case "reverse_sort":
        store.setView({ reverse: !view.reverse });
        return true;
      case "toggle_archived": {
        const archived = view.archived === "live" ? "only" : "live";
        store.setView({ archived });
        store.toast.value = archived === "only" ? "showing archived" : "showing live";
        return true;
      }
      case "usage": {
        const now = view.usage ?? store.snapshot.peek()?.rows[0]?.usage_metric ?? USAGE[0];
        const next = USAGE[(USAGE.indexOf(now ?? "") + 1) % USAGE.length] ?? "turns";
        store.setView({ usage: next });
        store.toast.value = `usage: ${next}`;
        return true;
      }
      case "switch_tab":
        store.setView({ tab: view.tab === "groups" ? "sessions" : "groups" });
        if (view.tab !== "groups") requestAnimationFrame(() => this.focusGroups());
        return true;
      case "sessions_tab": {
        // Step left: a group's sessions, its group column, the Sessions tab.
        if (view.tab !== "groups") return false;
        if (document.activeElement?.closest(".side .groups")) {
          store.setView({ tab: "sessions" });
          requestAnimationFrame(() => this.focusRow(this.routeRow() ?? this.sessionRows()[0]));
        } else this.focusGroups();
        return true;
      }
      case "groups_tab": {
        // Step right: the Sessions tab, the group column, its sessions.
        if (view.tab !== "groups") {
          store.setView({ tab: "groups" });
          requestAnimationFrame(() => this.focusGroups());
        } else if (document.activeElement?.closest(".side .groups")) {
          this.focusRow(this.sessionRows()[0]);
        } else this.focusGroups();
        return true;
      }
      case "cancel":
        if (view.search) {
          store.setView({ search: "" });
          return true;
        }
        if (this.peek.peek()) {
          // The peeking list goes; the pane has the keyboard again.
          this.peek.value = false;
          this.panes.main?.focus();
          return true;
        }
        return false;
      case "command":
        this.openSwitcher();
        return true;
      case "sidebar":
        this.toggleSide();
        return true;
      case "details":
      case "toggle_log": {
        // The row's session, else the open one.
        const r = route.peek();
        const target = s ?? (r.kind === "session" ? store.row(r.id) : undefined);
        if (!target) return false;
        this.toggleDetails(target, a === "details" ? "card" : "events");
        return true;
      }
      case "fav_up":
      case "fav_down":
        return false;
      // The selected row's actions (not the overlord's row: the TUI's rule).
      case "fork":
      case "restart":
      case "stop":
      case "unarchive":
      case "pin":
      case "archive":
      case "rename":
      case "describe":
      case "notes":
      case "tags":
        if (!s) return false;
        return this.rowAction(a, s, row);
    }
  }

  /** Open the top match, once the rows answer what was typed. */
  private async openTop(): Promise<void> {
    await this.store.settled();
    const row = this.sessionRows()[0];
    if (row) this.openRow(row);
  }

  /** A key in one of the list's fields (the filter, the overlord's box). */
  private inField(t: HTMLElement, c: Chord, e: KeyboardEvent): void {
    const filter = t.matches(".filter") ? (t as HTMLInputElement) : null;
    if (filter && c.key === "enter" && !c.ctrl && !c.alt) {
      e.preventDefault();
      // The top match, once the rows answer what was typed.
      this.store.setView({ search: filter.value });
      void this.openTop();
      return;
    }
    if (c.key !== "esc") return;
    e.preventDefault();
    if (filter?.value) {
      // Clear, then leave.
      filter.value = "";
      this.store.setView({ search: "" });
      return;
    }
    this.focusRow(this.routeRow() ?? this.rows()[0]);
  }

  /** Send one op for a session; a line says how it went. */
  run(
    done: string,
    op:
      | "session.restart"
      | "session.stop"
      | "session.unarchive"
      | "session.pin"
      | "session.archive"
      | "session.resume",
    s: Pick<SessionBase, "id" | "name">,
    args: object = {},
    onFail?: () => void,
  ): void {
    void (async () => {
      try {
        await this.store.request(op, { ref: s.id, ...args });
        if (!done.endsWith("…")) this.store.toast.value = `${s.name}: ${done}`;
      } catch (err) {
        onFail?.();
        this.store.toast.value = `${s.name}: ${err instanceof Error ? err.message : String(err)}`;
      }
    })();
  }

  /** The question's answer: `y` or `enter` is yes, any other key no (the TUI's rule). */
  private answer(c: Chord, e: KeyboardEvent): void {
    const q = this.ask.peek();
    if (!q) return;
    e.preventDefault();
    e.stopPropagation();
    this.ask.value = null;
    if (!c.ctrl && !c.alt && (c.key === "y" || c.key === "Y" || c.key === "enter")) q.yes();
    this.restore();
  }

  /** Yes, by its button. */
  confirmAsk(): void {
    const q = this.ask.peek();
    this.ask.value = null;
    q?.yes();
    this.restore();
  }

  /** Close the question without acting (its No button, a click outside). */
  cancelAsk(): void {
    this.ask.value = null;
    this.restore();
  }

  closeHelp(): void {
    this.help.value = false;
    this.restore();
  }
}
