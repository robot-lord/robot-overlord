// The actions menu (round 2 of docs/working/web-desktop.md): a session's
// actions from the line's `⋯` or a list row's right-click (or the menu
// key), each with its key from the user's config, doing exactly what the
// key does (nav.ts `rowAction`); the overlord's restart, stop and agents;
// a group's (its right-click on the Groups tab: nav.ts `groupAction`).
// Arrows (or j/k) move, Enter picks, an item's own key picks it, Escape
// closes and focus goes back to what opened it. On a view-only device the
// items that change something stay, greyed out, with "View only" below.

import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { isRunning } from "../actions";
import { ViewOnly } from "../components/ViewOnly";
import type { Group, SessionBase } from "../proto";
import { href, route } from "../route";
import type { Store } from "../store";
import { eventChord, type ListAction, parseSpec, same } from "./keymap";
import type { MenuAt, Nav, RowAction } from "./nav";

interface Item {
  label: string;
  /** The list key that does the same (shown, and picks it while the menu is open). */
  action?: ListAction;
  /** A fixed key to show (one the config doesn't hold, such as K and J on a group). */
  kbd?: string;
  danger?: boolean;
  /** It changes something: greyed out on a view-only device (picking it does nothing). */
  changes?: boolean;
  run: () => void;
}

/** A session's items: what the TUI's row keys do, in its words. */
function sessionItems(nav: Nav, store: Store, given: SessionBase): Item[] {
  const s = store.row(given.id) ?? given;
  const item = (label: string, a: RowAction, action: ListAction, danger = false): Item => ({
    label,
    action,
    danger,
    changes: a !== "fork",
    run: () => nav.rowAction(a, s),
  });
  const out: Item[] = [];
  const shown = route.value;
  const open = shown.kind === "session" && shown.id === s.id;
  if (!open && (s.archived_at || isRunning(s))) {
    out.push({
      label: "Open",
      action: "attach",
      run: () => {
        location.hash = href({ kind: "session", id: s.id });
      },
    });
  }
  if (s.archived_at) {
    out.push(item("Unarchive", "unarchive", "unarchive"));
    return out;
  }
  if (isRunning(s)) {
    out.push(item("Restart", "restart", "restart"), item("Stop", "stop", "stop"));
  } else {
    out.push(item("Resume", "resume", "attach"));
  }
  out.push(
    item(nav.pinnedOf(s) ? "Unpin" : "Pin", "pin", "pin"),
    item("Rename…", "rename", "rename"),
    item("Describe…", "describe", "describe"),
    item("Notes…", "notes", "notes"),
    item("Tags…", "tags", "tags"),
    {
      label: "Details",
      action: "details",
      kbd: "i",
      run: () => nav.toggleDetails(s),
    },
    {
      label: "Event log",
      action: "toggle_log",
      run: () => nav.openDetails(s, null, "events"),
    },
    item("Fork…", "fork", "fork"),
    item("Archive…", "archive", "archive", true),
  );
  return out;
}

/** A group's items (the TUI's group-column keys): favourite, move, rename. */
function groupItems(nav: Nav, g: Group): Item[] {
  if (!g.tag) return [];
  const out: Item[] = [
    {
      label: g.favourite ? "Not a favourite" : "Favourite",
      action: "pin",
      changes: true,
      run: () => void nav.groupAction("favourite", g),
    },
  ];
  if (g.favourite) {
    out.push(
      { label: "Move up", kbd: "K", changes: true, run: () => void nav.groupAction("up", g) },
      { label: "Move down", kbd: "J", changes: true, run: () => void nav.groupAction("down", g) },
    );
  }
  out.push({
    label: "Rename…",
    action: "rename",
    changes: true,
    run: () => void nav.groupAction("rename", g),
  });
  return out;
}

/** The overlord's items: restart and stop (each asks), its other agents. */
function overlordItems(nav: Nav, store: Store): Item[] {
  const o = store.snapshot.value?.overlord;
  if (!o) return [];
  const op = (done: string, method: "session.restart" | "session.stop") => () => {
    nav.ask.value = {
      question: `${done === "restarted" ? "Restart" : "Stop"} the overlord?`,
      yes: () => nav.run(done, method, { id: o.id, name: "overlord" }),
    };
  };
  const out: Item[] = [];
  if (isRunning(o)) {
    out.push(
      { label: "Restart…", changes: true, run: op("restarted", "session.restart") },
      { label: "Stop…", changes: true, run: op("stopped", "session.stop") },
    );
  } else {
    out.push({
      label: "Start",
      run: () => {
        store.request("overlord.ensure").catch((e: unknown) => {
          store.toast.value = e instanceof Error ? e.message : String(e);
        });
      },
    });
  }
  for (const a of o.overlords) {
    if (a.active || !a.installed) continue;
    out.push({
      label: `Switch to ${a.label}`,
      changes: true,
      run: () => {
        store.request("overlord.switch", { agent: a.agent }).catch((e: unknown) => {
          store.toast.value = e instanceof Error ? e.message : String(e);
        });
      },
    });
  }
  return out;
}

export function Menu({ at, nav, store }: { at: MenuAt; nav: Nav; store: Store }) {
  const km = nav.keys.value;
  const binding = (a: ListAction | undefined) =>
    a ? km?.list.find((b) => b.action === a) : undefined;
  const items =
    at.of.kind === "session"
      ? sessionItems(nav, store, at.of.s)
      : at.of.kind === "group"
        ? groupItems(nav, at.of.g)
        : overlordItems(nav, store);
  const box = useRef<HTMLDivElement>(null);
  const [sel, setSel] = useState(0);
  const viewOnly = !store.input.value;
  const off = (it: Item): boolean => viewOnly && it.changes === true;

  // Placed at the point, kept on screen (a CSSOM write: the phone's CSP
  // rule for shared code, kept here too), with the keyboard before the
  // next key arrives (a layout effect: before paint).
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    // The line's `⋯` passes its right edge: the menu ends there.
    const fromRight = Boolean(at.from?.closest(".line"));
    let x = fromRight ? at.x - w : at.x;
    let y = at.y;
    x = Math.max(4, Math.min(x, window.innerWidth - w - 4));
    if (y + h > window.innerHeight - 4) y = Math.max(4, y - h);
    el.style.left = `${x}px`;
    el.style.top = `${y}px`;
    el.querySelector<HTMLElement>("[role=menuitem]")?.focus();
  }, [at]);

  useEffect(() => {
    box.current?.querySelectorAll<HTMLElement>("[role=menuitem]")[sel]?.focus();
  }, [sel]);

  const pick = (i: number): void => {
    const it = items[i];
    if (!it || off(it)) return;
    nav.closeMenu();
    it.run();
  };

  const onKey = (e: KeyboardEvent): void => {
    const n = items.length;
    const move = (to: number) => {
      e.preventDefault();
      setSel(((to % n) + n) % n);
    };
    switch (e.key) {
      case "ArrowDown":
        move(sel + 1);
        return;
      case "ArrowUp":
        move(sel - 1);
        return;
      case "Home":
        move(0);
        return;
      case "End":
        move(n - 1);
        return;
      case "Enter":
      case " ":
        e.preventDefault();
        pick(sel);
        return;
      case "Escape":
      case "Tab":
        e.preventDefault();
        nav.closeMenu();
        return;
    }
    const c = eventChord(e);
    if (!c) return;
    // An item's own key picks it (the user's config), then j/k move.
    const i = items.findIndex((it) => {
      const b = binding(it.action);
      if (b) return same(b.chord, c);
      const k = it.kbd ? parseSpec(it.kbd) : null;
      return k ? same(k, c) : false;
    });
    if (i >= 0) {
      e.preventDefault();
      pick(i);
      return;
    }
    const down = parseSpec("j");
    const up = parseSpec("k");
    if (down && same(c, down)) move(sel + 1);
    else if (up && same(c, up)) move(sel - 1);
  };

  return (
    <div
      class="menu-back"
      onClick={(e) => {
        if (e.target === e.currentTarget) nav.closeMenu();
      }}
      onContextMenu={(e) => {
        if (e.target !== e.currentTarget) return;
        e.preventDefault();
        nav.closeMenu();
      }}
    >
      <div
        class="menu-pop"
        role="menu"
        aria-label={
          at.of.kind === "session"
            ? `${at.of.s.name}: actions`
            : at.of.kind === "group"
              ? `#${at.of.g.tag}: actions`
              : "overlord: actions"
        }
        ref={box}
        onKeyDown={onKey}
      >
        {items.length === 0 && <p class="dim menu-empty">nothing to do</p>}
        {items.map((it, i) => (
          <button
            type="button"
            role="menuitem"
            tabIndex={i === sel ? 0 : -1}
            class={`menu-item${it.danger ? " danger" : ""}${off(it) ? " off" : ""}`}
            aria-disabled={off(it) || undefined}
            onMouseEnter={() => setSel(i)}
            onClick={() => pick(i)}
          >
            <span>{it.label}</span>
            {(binding(it.action) || it.kbd) && <kbd>{binding(it.action)?.label ?? it.kbd}</kbd>}
          </button>
        ))}
        {items.some(off) && (
          <p class="menu-empty">
            <ViewOnly />
          </p>
        )}
      </div>
    </div>
  );
}
