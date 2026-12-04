// The desktop page's keys, from the daemon's key config (op `keys.list`):
// the same keys as rlord in a terminal, so a user who knows the TUI knows
// the page, and a key moved in config.toml moves here too. Pure: the DOM
// side is nav.ts.
//
// - Page keys (rlord's tmux keys: `[tmux] back`, `overlord`, `take`,
//   `next`, `prev`) work anywhere on the page, the pane included: the
//   page takes them before xterm.js sees them, as tmux does before the
//   agent. Everything else typed in a pane goes to the agent. The page
//   has three of its own, `[web] switcher`, `previous_session` and
//   `next_waiting` (the terminal has no equivalent).
// - List keys (`[keys]`) work while focus is in the list (not in a pane,
//   a field or a form).
//
// Only the desktop page (main.tsx) imports this.

import type { KeyRow } from "../proto";

/** A key: one character (case matters: `R` is Shift-r) or a lowercase name (`enter`, `f5`). */
export interface Chord {
  key: string;
  ctrl: boolean;
  alt: boolean;
}

export type PageAction =
  | "back"
  | "overlord"
  | "take"
  | "next"
  | "prev"
  | "switcher"
  | "previous"
  | "needs";

export type ListAction =
  | "up"
  | "down"
  | "top"
  | "bottom"
  | "attach"
  | "new"
  | "new_manual"
  | "fork"
  | "restart"
  | "stop"
  | "archive"
  | "unarchive"
  | "rename"
  | "pin"
  | "toggle_archived"
  | "sort"
  | "reverse_sort"
  | "usage"
  | "filter"
  | "describe"
  | "notes"
  | "overlord"
  | "switch_tab"
  | "sessions_tab"
  | "groups_tab"
  | "tags"
  | "cancel"
  | "help"
  | "command"
  | "sidebar"
  | "toggle_log"
  | "details"
  | "fav_up"
  | "fav_down";

export interface Binding<A> {
  action: A;
  chord: Chord;
  /** As the daemon writes it for this system (`⌥d`, `Alt-d`). */
  label: string;
  does: string;
}

export interface Keymap {
  page: Binding<PageAction>[];
  list: Binding<ListAction>[];
}

const PAGE: Record<string, PageAction> = {
  "tmux.back": "back",
  "tmux.overlord": "overlord",
  "tmux.take": "take",
  "tmux.next": "next",
  "tmux.prev": "prev",
  "web.switcher": "switcher",
  "web.previous_session": "previous",
  "web.next_waiting": "needs",
};

/**
 * The list keys the page has (`quit` isn't here; `command`, the TUI's
 * launcher, opens the switcher; `toggle_log` opens the details panel on
 * the event log).
 */
const LIST: ReadonlySet<string> = new Set<ListAction>([
  "up",
  "down",
  "top",
  "bottom",
  "attach",
  "new",
  "new_manual",
  "fork",
  "restart",
  "stop",
  "archive",
  "unarchive",
  "rename",
  "pin",
  "toggle_archived",
  "sort",
  "reverse_sort",
  "usage",
  "filter",
  "describe",
  "notes",
  "overlord",
  "switch_tab",
  "sessions_tab",
  "groups_tab",
  "tags",
  "cancel",
  "help",
  "command",
  "toggle_log",
]);

/**
 * The agent's own "edit the prompt in `$EDITOR`" key (Claude Code's
 * Ctrl-G): never a page key, so a long prompt can be written in an editor
 * from every screen.
 */
export const EDITOR_KEY: Chord = { key: "g", ctrl: true, alt: false };

/** `alt-d`, `ctrl-q`, `R`, `enter`, `M-o` (the list's or tmux's spelling); null when off. */
export function parseSpec(spec: string): Chord | null {
  let rest = spec.trim();
  let ctrl = false;
  let alt = false;
  for (;;) {
    const lower = rest.toLowerCase();
    const strip = (p: string): boolean => lower.startsWith(p) && rest.length > p.length;
    if (strip("ctrl-")) {
      ctrl = true;
      rest = rest.slice(5);
    } else if (strip("c-")) {
      ctrl = true;
      rest = rest.slice(2);
    } else if (strip("alt-")) {
      alt = true;
      rest = rest.slice(4);
    } else if (strip("meta-")) {
      alt = true;
      rest = rest.slice(5);
    } else if (strip("m-")) {
      alt = true;
      rest = rest.slice(2);
    } else break;
  }
  if (!rest) return null;
  if (/^.$/u.test(rest)) {
    const key = rest === " " ? "space" : ctrl ? rest.toLowerCase() : rest;
    return { key, ctrl, alt };
  }
  const name = NAMES[rest.toLowerCase()];
  if (name) return { key: name, ctrl, alt };
  if (/^f([1-9]|1[0-2])$/i.test(rest)) return { key: rest.toLowerCase(), ctrl, alt };
  return null;
}

/** Key names, both spellings, to ours. */
const NAMES: Record<string, string> = {
  enter: "enter",
  return: "enter",
  esc: "esc",
  escape: "esc",
  tab: "tab",
  space: "space",
  backspace: "backspace",
  bspace: "backspace",
  up: "up",
  down: "down",
  left: "left",
  right: "right",
  home: "home",
  end: "end",
  pageup: "pageup",
  ppage: "pageup",
  pagedown: "pagedown",
  npage: "pagedown",
  delete: "delete",
  del: "delete",
  dc: "delete",
  insert: "insert",
  ic: "insert",
};

/** A browser's `KeyboardEvent.key` names, to ours. */
const EVENT_NAMES: Record<string, string> = {
  Enter: "enter",
  Escape: "esc",
  Tab: "tab",
  " ": "space",
  Backspace: "backspace",
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
  Home: "home",
  End: "end",
  PageUp: "pageup",
  PageDown: "pagedown",
  Delete: "delete",
  Insert: "insert",
};

/** What a keydown needs to be read. */
export type KeyEventLike = Pick<
  KeyboardEvent,
  "key" | "code" | "ctrlKey" | "altKey" | "metaKey" | "shiftKey"
>;

/**
 * A keydown as a chord; null for a lone modifier, a dead key, or anything
 * with Cmd (the browser's and the system's keys).
 *
 * With Ctrl or Alt the letter is read from the physical key (`code`): a
 * Mac's Option-d types `∂`, and the TUI's `alt-d` means the key.
 */
export function eventChord(e: KeyEventLike): Chord | null {
  if (e.metaKey) return null;
  const ctrl = e.ctrlKey;
  const alt = e.altKey;
  const named = EVENT_NAMES[e.key];
  if (named) return { key: named, ctrl, alt };
  if (/^F([1-9]|1[0-2])$/.test(e.key)) return { key: e.key.toLowerCase(), ctrl, alt };
  if (ctrl || alt) {
    const letter = /^Key([A-Z])$/.exec(e.code)?.[1];
    if (letter) {
      const key = e.shiftKey && !ctrl ? letter : letter.toLowerCase();
      return { key, ctrl, alt };
    }
    const num = /^Digit([0-9])$/.exec(e.code)?.[1];
    if (num) return { key: num, ctrl, alt };
  }
  if (!/^.$/u.test(e.key)) return null;
  return { key: ctrl ? e.key.toLowerCase() : e.key, ctrl, alt };
}

export function same(a: Chord, b: Chord): boolean {
  return a.key === b.key && a.ctrl === b.ctrl && a.alt === b.alt;
}

/**
 * A page key must have Ctrl or Alt, or be a function key: anything else
 * would be taken from typing in every pane. And never the editor key.
 */
export function canBePageKey(c: Chord): boolean {
  if (same(c, EDITOR_KEY)) return false;
  return c.ctrl || c.alt || /^f\d+$/.test(c.key);
}

/**
 * The bindings in the daemon's key rows (keys that are off, or unknown
 * here, are left out). Two page keys on one chord: the first row's
 * (`[tmux]` before `[web]`) wins; the key screen calls that taken.
 */
export function keymap(rows: readonly KeyRow[]): Keymap {
  const page: Binding<PageAction>[] = [];
  const list: Binding<ListAction>[] = [];
  for (const r of rows) {
    const chord = parseSpec(r.spec);
    if (!chord) continue;
    const onPage = PAGE[r.id];
    if (onPage) {
      if (canBePageKey(chord)) page.push({ action: onPage, chord, label: r.key, does: r.does });
      continue;
    }
    const field = r.id.startsWith("keys.") ? r.id.slice("keys.".length) : null;
    if (field && LIST.has(field)) {
      list.push({ action: field as ListAction, chord, label: r.key, does: r.does });
    }
  }
  return { page, list };
}

/** The page key for a chord. */
export function pageAction(km: Keymap, c: Chord): PageAction | null {
  return km.page.find((b) => same(b.chord, c))?.action ?? null;
}

/**
 * The list key for a chord: the config's, then the fixed ones the TUI
 * also has (arrows, `h`/`l` between the group column and its sessions).
 */
export function listAction(km: Keymap, c: Chord): ListAction | null {
  const bound = km.list.find((b) => same(b.chord, c));
  if (bound) return bound.action;
  if (c.ctrl || c.alt) return null;
  return FIXED[c.key] ?? null;
}

const FIXED: Record<string, ListAction> = {
  up: "up",
  down: "down",
  home: "top",
  end: "bottom",
  h: "sessions_tab",
  l: "groups_tab",
  // The page's own: hide or show the list (a sidebar here).
  b: "sidebar",
  // The page's own: the details panel (the TUI shows its card always).
  i: "details",
  // The TUI's fixed keys on the group column: move a favourite.
  K: "fav_up",
  J: "fav_down",
};

/** A digit 1 to 9 (open that row), or null. */
export function digit(c: Chord): number | null {
  if (c.ctrl || c.alt || !/^[1-9]$/.test(c.key)) return null;
  return Number(c.key);
}

/** One line of the help: a key, and what it does. */
export interface HelpLine {
  keys: string;
  does: string;
}

/** The help's sections, from the bindings (one table: the keys can't drift from it). */
export function helpSections(km: Keymap, mac: boolean): { title: string; lines: HelpLine[] }[] {
  return [
    {
      title: "Anywhere, a pane included",
      lines: km.page.map((b) => ({ keys: b.label, does: PAGE_WORDS[b.action] })),
    },
    {
      title: "In the list",
      lines: [
        ...km.list.map((b) => ({ keys: b.label, does: LIST_WORDS[b.action] ?? b.does })),
        { keys: "1–9", does: "open that row" },
        { keys: "↑ ↓", does: "up, down" },
        { keys: "h l", does: "group column, its sessions (Groups tab)" },
        { keys: "b", does: "hide or show the list" },
        { keys: "i", does: "details: status, notes, tags, sub-agents, event log" },
        { keys: "K J", does: "move a favourite group up, down (group column)" },
        { keys: mac ? "right-click, ≣" : "right-click, Menu", does: "the row's actions" },
      ],
    },
    {
      title: "In a pane",
      lines: [
        { keys: "everything else", does: "goes to the agent" },
        {
          keys: mac ? "⌃G" : "Ctrl-G",
          does: "the agent's own: write the prompt in $EDITOR (Claude Code); never a page key",
        },
      ],
    },
  ];
}

/** What a page key does, in the page's words. */
const PAGE_WORDS: Record<PageAction, string> = {
  back: "back to the list",
  overlord: "the overlord over the session (a drawer), and back",
  take: "take over a pane another screen holds",
  next: "next session in the list",
  prev: "previous session in the list",
  switcher: "the switcher: go to a session or run a command by typing",
  previous: "the session you were in before this one",
  needs: "the next session waiting on you",
};

/** A list key whose meaning on the page differs from the TUI's words. */
const LIST_WORDS: Partial<Record<ListAction, string>> = {
  command: "the switcher (sessions and commands)",
  toggle_log: "the event log (in the details panel)",
  pin: "pin; on the group column, favourite",
  rename: "rename (details panel); on the group column, the group",
};
