// The desktop page's round-2 rules (src/desktop/switch.ts): the sidebar's
// width, "previous session", "next that needs you", the switcher's
// results, and toggles a key sent before the snapshot shows them.

import { describe, expect, it } from "vitest";
import {
  clampWidth,
  type Command,
  loadSide,
  matchCommands,
  nextWaiting,
  Recent,
  results,
  SIDE,
  Toggles,
  waitRank,
} from "../src/desktop/switch";
import type { Row } from "../src/proto";

const row = (id: string, status: string, more: Partial<Row> = {}): Row =>
  ({
    id,
    name: id,
    status,
    shown_status: null,
    archived_at: null,
    pinned: false,
    tags: [],
    ...more,
  }) as unknown as Row;

describe("the sidebar", () => {
  it("keeps its width within bounds and leaves the pane room", () => {
    expect(clampWidth(100, 1440)).toBe(SIDE.min);
    expect(clampWidth(500, 1440)).toBe(500);
    expect(clampWidth(2000, 1440)).toBe(SIDE.max);
    // 60% of a narrow window at most.
    expect(clampWidth(700, 1000)).toBe(600);
    // Never under the minimum, however narrow.
    expect(clampWidth(700, 300)).toBe(SIDE.min);
  });
  it("loads what was kept, or the default", () => {
    const d = { width: SIDE.width, hidden: false, dense: false };
    expect(loadSide(null)).toEqual(d);
    expect(loadSide("not json")).toEqual(d);
    expect(loadSide('{"width": 500, "hidden": true}')).toEqual({ ...d, width: 500, hidden: true });
    expect(loadSide('{"width": 9999}')).toEqual({ ...d, width: SIDE.max });
    expect(loadSide('{"width": "wide", "hidden": 1, "dense": "y"}')).toEqual(d);
    expect(loadSide('{"dense": true}')).toEqual({ ...d, dense: true });
  });
});

describe("previous session", () => {
  it("goes back, and back again (Alt-Tab)", () => {
    const r = new Recent();
    expect(r.previous("#/s/a")).toBeNull();
    r.visit("#/s/a");
    r.visit("#/s/b");
    expect(r.previous("#/s/b")).toBe("#/s/a");
    r.visit("#/s/a");
    expect(r.previous("#/s/a")).toBe("#/s/b");
    r.visit("#/overlord");
    expect(r.previous("#/overlord")).toBe("#/s/a");
  });
  it("skips places that are gone", () => {
    const r = new Recent();
    r.visit("#/s/a");
    r.visit("#/s/b");
    r.visit("#/s/c");
    expect(r.previous("#/s/c", (h) => h !== "#/s/b")).toBe("#/s/a");
    r.forget("#/s/b");
    expect(r.list()).toEqual(["#/s/c", "#/s/a"]);
  });
  it("keeps a bounded list, each place once", () => {
    const r = new Recent(3);
    for (const h of ["a", "b", "c", "b", "d"]) r.visit(h);
    expect(r.list()).toEqual(["d", "b", "c"]);
  });
});

describe("the next that needs you", () => {
  const rows = [
    row("w1", "working"),
    row("t1", "idle"),
    row("n1", "waiting_input"),
    row("t2", "idle"),
    row("bg", "idle", { shown_status: "background" }),
    row("n2", "waiting_input"),
    row("old", "waiting_input", { archived_at: 1 }),
  ];
  it("ranks needs you, then your turn; not background work or archived", () => {
    expect(rows.map(waitRank)).toEqual([null, 1, 0, 1, null, 0, null]);
  });
  it("visits each in turn: needs you first, in the list's order, wrapping", () => {
    expect(nextWaiting(rows, null)?.id).toBe("n1");
    expect(nextWaiting(rows, "w1")?.id).toBe("n1");
    expect(nextWaiting(rows, "n1")?.id).toBe("n2");
    expect(nextWaiting(rows, "n2")?.id).toBe("t1");
    expect(nextWaiting(rows, "t1")?.id).toBe("t2");
    expect(nextWaiting(rows, "t2")?.id).toBe("n1");
  });
  it("is null when nothing (else) waits", () => {
    expect(nextWaiting([row("w1", "working")], null)).toBeNull();
    expect(nextWaiting([row("t1", "idle")], "t1")).toBeNull();
  });
});

describe("the switcher", () => {
  const cmds: Command[] = [
    { id: "previous", label: "previous session" },
    { id: "needs", label: "needs you" },
    { id: "sort:name", label: "sort name", words: "by name" },
    { id: "new", label: "new", words: "new session: describe it" },
  ];
  it("matches commands by every word typed, any order and case", () => {
    expect(matchCommands(cmds, "").map((c) => c.id)).toEqual(cmds.map((c) => c.id));
    expect(matchCommands(cmds, "SORT").map((c) => c.id)).toEqual(["sort:name"]);
    expect(matchCommands(cmds, "name sort").map((c) => c.id)).toEqual(["sort:name"]);
    expect(matchCommands(cmds, "describe").map((c) => c.id)).toEqual(["new"]);
    expect(matchCommands(cmds, "zzz")).toEqual([]);
  });
  it("puts matching sessions first, so a word and Enter opens one", () => {
    const got = results("new", [row("news-feed", "idle")], cmds, new Set(["previous"]));
    expect(got.map((x) => (x.kind === "session" ? x.row.id : x.cmd.id))).toEqual([
      "news-feed",
      "new",
    ]);
  });
  it("leads with previous and needs you when nothing is typed", () => {
    const got = results("", [row("a", "idle")], cmds, new Set(["previous", "needs"]));
    expect(got.map((x) => (x.kind === "session" ? x.row.id : x.cmd.id))).toEqual([
      "previous",
      "needs",
      "a",
      "sort:name",
      "new",
    ]);
  });
});

describe("toggles", () => {
  it("acts on what was asked, not on the snapshot as drawn (p p unpins)", () => {
    const t = new Toggles();
    expect(t.value("a", false)).toBe(false);
    t.asked("a", true);
    // The second press, before the snapshot shows the first.
    expect(t.value("a", false)).toBe(true);
    t.asked("a", false);
    // The snapshot after the first: still the second's.
    t.seen("a", true);
    expect(t.value("a", true)).toBe(false);
    // The snapshot after the second: the snapshot's again.
    t.seen("a", false);
    expect(t.value("a", true)).toBe(true);
  });
  it("forgets a request that failed", () => {
    const t = new Toggles();
    t.asked("a", true);
    t.failed("a", true);
    expect(t.value("a", false)).toBe(false);
  });
});
