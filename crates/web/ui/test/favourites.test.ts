// The Groups tab's favourite edits (Nav.groupAction): they work on the
// whole stored order, not the snapshot's groups, which are only the
// shown rows' (a filter would otherwise drop a hidden favourite).

import { describe, expect, it } from "vitest";
import { Nav } from "../src/desktop/nav";
import type { Group, Snapshot } from "../src/proto";
import { type Requester, Store } from "../src/store";
import fixture from "./fixtures/snapshot.json";

const group = (tag: string, favourite: boolean): Group => ({
  tag,
  label: `#${tag}`,
  count: 1,
  favourite,
});

/** A daemon whose stored favourites are `stored`; the snapshot shows only `a` and `b`. */
function setup(stored: string[]) {
  const sets: string[][] = [];
  const api: Requester = {
    request<T>(op: string, args: object = {}) {
      const a = args as { order?: string[] };
      if (op === "tag.order") {
        if (a.order) {
          sets.push(a.order);
          stored = a.order;
        }
        return Promise.resolve({ order: stored } as T);
      }
      // The snapshot: a filter hides the rows tagged `hidden`.
      return Promise.resolve({
        ...(fixture as Snapshot),
        groups: [group("a", stored.includes("a")), group("b", stored.includes("b"))],
      } as T);
    },
  };
  const store = new Store();
  store.connected(api);
  return { nav: new Nav(store), store, sets };
}

describe("favourite groups", () => {
  it("keeps a favourite the filter hides", async () => {
    const { nav, sets } = setup(["a", "hidden"]);
    await nav.groupAction("favourite", group("b", false));
    expect(sets).toEqual([["a", "hidden", "b"]]);
    await nav.groupAction("favourite", group("a", true));
    expect(sets[1]).toEqual(["hidden", "b"]);
  });
  it("moves within the whole order", async () => {
    const { nav, sets } = setup(["a", "hidden", "b"]);
    await nav.groupAction("up", group("b", true));
    expect(sets).toEqual([["a", "b", "hidden"]]);
  });
  it("says so when the group isn't a favourite", async () => {
    const { nav, store, sets } = setup(["hidden"]);
    await nav.groupAction("down", group("a", false));
    expect(sets).toEqual([]);
    expect(store.toast.value).toContain("first makes it a favourite");
  });
});
