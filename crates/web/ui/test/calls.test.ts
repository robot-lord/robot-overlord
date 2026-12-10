// The page calls you (desktop/calls.ts): what needs you, the tab's title
// and icon, the notify rule (one per change of state, none for what is on
// screen, only while the page is away) and the keys the browser keeps.

import { describe, expect, it } from "vitest";
import {
  iconFor,
  APP_KEPT_LINE,
  keptKeys,
  needsYou,
  NotifyRule,
  notifying,
  notifyText,
  pageTitle,
  type Waiter,
} from "../src/desktop/calls";
import type { Overlord, Row, Snapshot } from "../src/proto";
import snapshot from "./fixtures/snapshot.json";

const snap = snapshot as unknown as Snapshot;
const base = snap.rows[0] as Row;

function row(id: string, status: Row["status"], extra: Partial<Row> = {}): Row {
  return { ...base, id, name: id, status, shown_status: status, archived_at: null, ...extra };
}

const w = (id: string): Waiter => ({ id, name: id, reason: null, overlord: false });

describe("what needs you", () => {
  it("counts sessions blocked on you, not ones whose turn it is", () => {
    const rows = [
      row("a", "waiting_input", { attention_reason: "permission" }),
      row("b", "idle"),
      row("c", "working"),
      row("d", "waiting_input", { archived_at: 1 }),
      // A usage limit laid over a waiting one: not blocked on you.
      row("e", "waiting_input", { shown_status: "limited" }),
    ];
    expect(needsYou({ rows, overlord: null })).toEqual([
      { id: "a", name: "a", reason: "permission", overlord: false },
    ]);
  });
  it("counts the overlord when it needs you", () => {
    const o = { ...(snap.overlord as Overlord), id: "o1", status: "waiting_input" as const };
    expect(needsYou({ rows: [], overlord: o })).toEqual([
      { id: "o1", name: "overlord", reason: o.attention_reason, overlord: true },
    ]);
    expect(needsYou({ rows: [], overlord: { ...o, status: "idle" } })).toEqual([]);
  });
});

describe("the tab", () => {
  it("names the count, then what is open", () => {
    expect(pageTitle(0, null)).toBe("rlord");
    expect(pageTitle(2, null)).toBe("(2) rlord");
    expect(pageTitle(0, "checkout-redesign")).toBe("checkout-redesign · rlord");
    expect(pageTitle(3, "overlord")).toBe("(3) overlord · rlord");
  });
  it("marks the icon while anything needs you", () => {
    expect(iconFor(0)).toBe("/icon.svg");
    expect(iconFor(1)).toBe("/icon-alert.svg");
  });
});

describe("the notify rule", () => {
  it("learns what already waits on the first look", () => {
    const r = new NotifyRule();
    expect(r.next([w("a")], [], true)).toEqual([]);
    expect(r.next([w("a"), w("b")], [], true)).toEqual([w("b")]);
  });
  it("notifies once per change of state", () => {
    const r = new NotifyRule();
    r.next([], [], true);
    expect(r.next([w("a")], [], true)).toEqual([w("a")]);
    // Still waiting: nothing new.
    expect(r.next([w("a")], [], true)).toEqual([]);
    // Answered, then waiting again: a new change.
    expect(r.next([], [], true)).toEqual([]);
    expect(r.next([w("a")], [], true)).toEqual([w("a")]);
  });
  it("never for the one on screen, and not while the page is in front", () => {
    const r = new NotifyRule();
    r.next([], [], true);
    expect(r.next([w("a"), w("b")], ["a"], true)).toEqual([w("b")]);
    const front = new NotifyRule();
    front.next([], [], false);
    expect(front.next([w("c")], [], false)).toEqual([]);
    // It started while the page was in front: leaving doesn't notify it later.
    expect(front.next([w("c")], [], true)).toEqual([]);
  });
  it("starts over on a new connection", () => {
    const r = new NotifyRule();
    r.next([], [], true);
    r.reset();
    expect(r.next([w("a")], [], true)).toEqual([]);
  });
  it("goes out only when the user turned it on and the browser allows it", () => {
    expect(notifying(null, "granted")).toBe(false);
    expect(notifying("on", "default")).toBe(false);
    expect(notifying("on", "denied")).toBe(false);
    expect(notifying("on", "granted")).toBe(true);
  });
  it("says why it waits", () => {
    expect(notifyText({ ...w("api"), reason: "permission" })).toEqual({
      title: "api needs you",
      body: "api asks for permission",
    });
    expect(notifyText({ ...w("api"), reason: "question" }).body).toBe("api has a question");
    expect(notifyText(w("api")).body).toBe("api is waiting for you");
  });
});

describe("the keys the browser keeps", () => {
  it("names them, and how to get them, where Keyboard Lock exists", () => {
    const tab = keptKeys({ mac: true, app: false, lockable: true, locked: false });
    expect(tab).toContain("The browser keeps Cmd-W");
    expect(tab).toContain('"keys to the agent"');
    const app = keptKeys({ mac: false, app: true, lockable: true, locked: false });
    expect(app).toContain("This window keeps Ctrl-W");
  });
  it("says when this browser can't, and when every key goes to the agent", () => {
    expect(keptKeys({ mac: true, app: false, lockable: false, locked: false })).toContain(
      "can't give them to the page",
    );
    expect(keptKeys({ mac: false, app: true, lockable: true, locked: true })).toContain(
      "hold Esc to leave full screen",
    );
  });
  it("in the Mac app, names the app menu's keys", () => {
    const line = keptKeys({ mac: true, app: false, lockable: false, locked: false, shell: true });
    expect(line).toBe(APP_KEPT_LINE);
    expect(line).toContain("every other key goes to the agent");
    expect(line).not.toContain("keys to the agent");
  });
});
