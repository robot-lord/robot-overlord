// The desktop page's keyboard (gap 1 and 2 of docs/working/web-desktop.md):
// page keys anywhere, the pane included (keymap.ts: rlord's tmux keys),
// the TUI's keys in the list, and focus that is never lost. The keys come
// from the daemon (`keys.list`), so they are the user's own. Only
// main.tsx imports this.

import { effect, signal } from "@preact/signals";
import type { EditRequest } from "../actions";
import type { PaneApi } from "../components/Pane";
import type { Row } from "../proto";
import { href, parse, type Route, route } from "../route";
import { SORTS, type Store } from "../store";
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
import type { KeyRow } from "../proto";

/** A yes/no question before an action (archive asks, as in the TUI). */
export interface Ask {
  question: string;
  yes: () => void;
}

/** The usage measures, in the TUI's order (`U` steps through them). */
const USAGE = ["turns", "tokens", "context"];

/** Narrow screens show the list or a view, not both (app.css). */
const NARROW = "(max-width: 899px)";

/** Where focus may come back to: a list row, the filter, a group, a pane. */
const HOME = ".side a.row, .side .filter, .side .group, .pane .xterm-helper-textarea";

export class Nav {
  /** The keys, once the daemon said them. */
  readonly keys = signal<Keymap | null>(null);
  readonly help = signal(false);
  readonly ask = signal<Ask | null>(null);
  /** Open the edit form of session `id` on a field. */
  readonly edit = signal<{ id: string; req: EditRequest } | null>(null);

  private pane: PaneApi | null = null;
  /** The next pane to open takes the keyboard (opened by a key). */
  private paneFocus = false;
  /** Where the overlord key goes back to. */
  private before: Route | null = null;
  /** The last place focus was at home (see HOME). */
  private home: HTMLElement | null = null;
  private editN = 0;

  private readonly store: Store;

  constructor(store: Store) {
    this.store = store;
  }

  /** Ask the daemon for the keys (on every hello: a config reload may have moved one). */
  async load(): Promise<void> {
    try {
      const r = await this.store.request<{ keys: KeyRow[] }>("keys.list");
      this.keys.value = keymap(r.keys);
      // (The browser tests wait for this before pressing keys.)
      document.documentElement.dataset.keys = "on";
    } catch {
      // Not answered: the next hello asks again.
    }
  }

  /** Listen on the document. */
  install(): void {
    // An edit request is for the session it named, once: leaving it ends it.
    effect(() => {
      const r = route.value;
      const e = this.edit.peek();
      if (e && !(r.kind === "session" && r.id === e.id)) this.edit.value = null;
    });
    document.addEventListener("keydown", (e) => this.onKey(e));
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
      if (t.matches(HOME)) this.home = t;
      if (t.matches(".modal-head .close")) toField(t);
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

  /** Bound by the pane on screen while it is mounted (views/panes.tsx). */
  bindPane(api: PaneApi | null): void {
    this.pane = api;
  }

  /** The pane's link opened: give it the keyboard if a key opened it. */
  paneOpened(api: PaneApi): void {
    if (!this.paneFocus) return;
    this.paneFocus = false;
    api.focus();
  }

  /** A keydown in the pane: page keys only (everything else is the agent's). */
  paneKey(e: KeyboardEvent): boolean {
    const km = this.keys.peek();
    const c = eventChord(e);
    if (!km || !c || this.store.form.peek()) return false;
    const a = pageAction(km, c);
    if (!a) return false;
    this.page(a);
    return true;
  }

  /** Focus back where it was, else the list's row for what is shown. */
  restore(): void {
    if (this.store.form.peek() || this.help.peek() || this.ask.peek()) return;
    const h = this.home;
    if (h?.isConnected && h.offsetParent !== null) {
      h.focus({ preventScroll: true });
      return;
    }
    const row = this.routeRow() ?? this.rows()[0];
    row?.focus({ preventScroll: true });
  }

  private onKey(e: KeyboardEvent): void {
    if (e.defaultPrevented || e.isComposing) return;
    const t = e.target instanceof HTMLElement ? e.target : null;
    // The pane's own keys went through paneKey (term.ts).
    if (t?.closest(".pane")) return;
    const km = this.keys.peek();
    const c = eventChord(e);
    if (!c) return;
    if (this.ask.peek()) {
      this.answer(c, e);
      return;
    }
    // A form (and the help) has the keyboard: Escape is the modal's.
    if (this.store.form.peek()) return;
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
      case "take":
        if (this.pane?.take()) this.pane.focus();
        return;
      case "next":
      case "prev":
        this.step(a === "next" ? 1 : -1);
        return;
    }
  }

  /** Back to the list, on the row of what was shown. */
  private back(): void {
    const r = route.peek();
    if (window.matchMedia(NARROW).matches && r.kind !== "list") {
      location.hash = "#/";
      requestAnimationFrame(() => this.focusRow(this.rowFor(r) ?? this.rows()[0]));
      return;
    }
    this.focusRow(this.routeRow() ?? this.rows()[0]);
  }

  /** The overlord, and back to where you were. */
  private overlord(): void {
    const r = route.peek();
    if (r.kind === "overlord") {
      const to = this.before ?? { kind: "list" };
      this.before = null;
      this.go(to);
      return;
    }
    this.before = r;
    this.go({ kind: "overlord" });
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
    const same = href(route.peek()) === href(r);
    this.paneFocus = true;
    if (same && this.pane) {
      this.paneFocus = false;
      this.pane.focus();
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
    if (s && s.status === "stopped" && !s.archived_at) {
      this.run("resuming…", "session.resume", s);
    }
    this.go(parse(a.getAttribute("href") ?? ""));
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
        openForm(store, "describe");
        return true;
      case "new_manual":
        openForm(store, "manual");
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
        return false;
      // The selected row's actions (not the overlord's row: the TUI's rule).
      case "fork":
        if (!s) return false;
        openFork(store, s);
        return true;
      case "restart":
        if (!s) return false;
        this.run("restarted", "session.restart", s);
        return true;
      case "stop":
        if (!s) return false;
        this.run("stopped", "session.stop", s);
        return true;
      case "unarchive":
        if (!s?.archived_at) return false;
        this.run("unarchived", "session.unarchive", s);
        return true;
      case "pin":
        if (!s || s.archived_at) return false;
        this.run(s.pinned ? "unpinned" : "pinned", "session.pin", s, { pinned: !s.pinned });
        return true;
      case "archive": {
        if (!s || s.archived_at) return false;
        // Focus goes to the next row once this one leaves the list.
        const rows = this.rows();
        const at = rows.indexOf(row as HTMLAnchorElement);
        const next = rows[at + 1] ?? rows[at - 1];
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
        if (!s || s.archived_at) return false;
        const field = a === "rename" ? "name" : a === "describe" ? "description" : a;
        this.editN += 1;
        this.edit.value = { id: s.id, req: { field, n: this.editN } };
        if (href(route.peek()) !== href({ kind: "session", id: s.id })) {
          location.hash = href({ kind: "session", id: s.id });
        }
        return true;
      }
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
  private run(
    done: string,
    op:
      | "session.restart"
      | "session.stop"
      | "session.unarchive"
      | "session.pin"
      | "session.archive"
      | "session.resume",
    s: Row,
    args: object = {},
  ): void {
    void (async () => {
      try {
        await this.store.request(op, { ref: s.id, ...args });
        if (!done.endsWith("…")) this.store.toast.value = `${s.name}: ${done}`;
      } catch (err) {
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
