// The overlord's UI commands on this page, and what the page tells the
// daemon it shows. Pure: main.tsx carries the effects out.
//
// A command lands here when this page is the screen the user used last
// (crates/daemon/src/ui.rs `target`). As in the TUI, a form command never
// replaces a form the user has typed into: it is parked, and a banner
// offers to open it.

import type { ListView, SessionBase, UiCmd } from "./proto";
import type { Route } from "./route";
import { type Caps, LOCAL_CAPS } from "./transport";

/** The forms a page can have open (`page.report`'s `form`). */
export type FormKind = "describe" | "fork" | "setup" | "keys" | "devices";

/** What a view-only device shows by a control it can't use (and the pane's bar, `controlWords`). */
export const VIEW_ONLY = "View only";

/**
 * Whether this screen may open a form of `kind`: the two whose requests
 * are text for the overlord (a new session, the code folder) need a
 * screen that may type (`store.input`; the host refuses a view-only
 * device them too). The rest open anywhere.
 */
export function mayOpen(kind: FormKind, input: boolean): boolean {
  return input || (kind !== "describe" && kind !== "setup");
}

/**
 * Whether this connection has a form of `kind` at all: the code-folder,
 * key and Devices screens only where `caps` says so (the Mac app's remote
 * page has no Devices: pairing is the host's). The others everywhere.
 */
export function hasForm(kind: FormKind, caps: Caps): boolean {
  switch (kind) {
    case "setup":
      return caps.setup;
    case "keys":
      return caps.keys;
    case "devices":
      return caps.devices;
    case "describe":
    case "fork":
      return true;
  }
}

/** What a screen says when asked for a form this connection doesn't have. */
export const NOT_HERE = "Not on this page: use the computer rlord runs on.";

/** The open form: its kind, the command that opened it, and whether the user typed into it. */
export interface OpenForm {
  kind: FormKind;
  cmd: UiCmd | null;
  touched: boolean;
  /** The session a fork form forks. */
  session?: SessionBase;
}

/** Ids for the commands forms are opened from (by identity). */
const cmdIds = new WeakMap<object, number>();
let lastCmdId = 0;

/**
 * Which form this is, for its component's key: the same while the user
 * types in it (`touched` changes, the command doesn't), new for a form
 * opened from another command (a parked one's "open it now"), so the
 * form starts from that command rather than keeping the last one's state.
 */
export function formKey(f: OpenForm): string {
  if (!f.cmd) return f.kind;
  let id = cmdIds.get(f.cmd);
  if (id === undefined) {
    id = ++lastCmdId;
    cmdIds.set(f.cmd, id);
  }
  return `${f.kind}:${id}`;
}

/** What to do for a command. */
export type Effect =
  | { do: "route"; to: Route; closeForm: boolean }
  | { do: "view"; view: ListView; select: string | null }
  | { do: "open"; form: OpenForm }
  | { do: "park"; cmd: UiCmd }
  | { do: "toast"; text: string };

/** The form a command opens, if it opens one. */
export function formOf(cmd: UiCmd): FormKind | null {
  switch (cmd.cmd) {
    case "keys":
      return "keys";
    case "goto":
    case "show_list":
    case "set_view":
    case "notice":
      return null;
  }
}

/**
 * What the page does for `cmd`, given the form open now. A form this
 * connection can't use (a phone has no key screen; the daemon never
 * sends one there) is only a notice.
 */
export function decide(cmd: UiCmd, open: OpenForm | null, caps: Caps = LOCAL_CAPS): Effect[] {
  if (cmd.cmd === "keys" && !caps.keys) {
    return [
      { do: "toast", text: "The overlord opened the key screen: it opens on your computer." },
    ];
  }
  switch (cmd.cmd) {
    case "goto":
      return [
        {
          do: "route",
          to: cmd.overlord ? { kind: "overlord" } : { kind: "session", id: cmd.id },
          closeForm: false,
        },
      ];
    case "show_list":
      return [{ do: "route", to: { kind: "list" }, closeForm: !open?.touched }];
    case "set_view":
      return [{ do: "view", view: cmd.view, select: cmd.select ?? null }];
    case "notice":
      return [{ do: "toast", text: cmd.text }];
    case "keys": {
      const kind = formOf(cmd);
      if (!kind) return [];
      if (open?.touched) return [{ do: "park", cmd }];
      return [{ do: "open", form: { kind, cmd, touched: false } }];
    }
  }
}

/** The route as `page.report` sends it. */
export function routeReport(r: Route): { kind: Route["kind"]; id?: string } {
  return r.kind === "session" ? { kind: r.kind, id: r.id } : { kind: r.kind };
}

/** What a page reports it shows. */
export interface Shown {
  route: Route;
  view: ListView;
  visible: boolean;
  form: FormKind | null;
}

/** Input is reported at most this often. */
export const INPUT_EVERY_MS = 5000;

/**
 * Sends `page.report`: what changed of what the page shows, and that the
 * user did something (pointer or key input, at most every 5 s). `reset`
 * after a reconnect: the next `shown` sends everything.
 */
export class Reporter {
  private last: Record<string, string> | null = null;
  private lastInput = Number.NEGATIVE_INFINITY;
  private readonly send: (args: Record<string, unknown>) => void;
  private readonly now: () => number;

  constructor(send: (args: Record<string, unknown>) => void, now: () => number = Date.now) {
    this.send = send;
    this.now = now;
  }

  reset(): void {
    this.last = null;
    this.lastInput = Number.NEGATIVE_INFINITY;
  }

  shown(s: Shown): void {
    const fields: Record<string, unknown> = {
      route: routeReport(s.route),
      view: s.view,
      visible: s.visible,
      form: s.form,
    };
    const out: Record<string, unknown> = {};
    const seen: Record<string, string> = {};
    for (const [k, v] of Object.entries(fields)) {
      const j = JSON.stringify(v);
      seen[k] = j;
      if (this.last?.[k] !== j) out[k] = v;
    }
    this.last = seen;
    if (Object.keys(out).length > 0) this.send(out);
  }

  input(): void {
    const t = this.now();
    if (t - this.lastInput < INPUT_EVERY_MS) return;
    this.lastInput = t;
    this.send({ input: true });
  }
}
