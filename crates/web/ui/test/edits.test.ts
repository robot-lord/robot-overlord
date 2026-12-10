// The details panel's rules (src/desktop/edits.ts): the tags editor's,
// the TUI's (`tagsform.rs` tests), an edit changed meanwhile, the
// favourite groups.

import { describe, expect, it } from "vitest";
import {
  changedMeanwhile,
  groupName,
  moveFavourite,
  normalizeTag,
  saveStep,
  suggestTags,
  tagChoices,
  toggleFavourite,
} from "../src/desktop/edits";

const known = [
  { tag: "web", count: 5 },
  { tag: "webui", count: 2 },
  { tag: "infra", count: 9 },
  { tag: "wip", count: 1 },
  { tag: "newsweb", count: 3 },
];

describe("the tags editor", () => {
  it("normalizes as rlord stores a tag", () => {
    expect(normalizeTag("  #Web UI, ")).toBe("webui");
    expect(normalizeTag("##x")).toBe("x");
  });
  it("ranks exact, prefix, substring, then in-order matches", () => {
    expect(suggestTags("web", known, [])).toEqual(["web", "webui", "newsweb"]);
    expect(suggestTags("wb", known, [])).toEqual(["web", "newsweb", "webui"]);
    // What the session has is left out.
    expect(suggestTags("web", known, ["WEB"])).toEqual(["webui", "newsweb"]);
    expect(suggestTags("", known, [])).toEqual([]);
  });
  it("puts a new tag first, and asks for it", () => {
    expect(tagChoices("we", [], known)[0]).toEqual({ tag: "we", fresh: true });
    // A known tag isn't new.
    expect(tagChoices("web", [], known)[0]).toEqual({ tag: "web", fresh: false });
    // One the session has: nothing to add.
    expect(tagChoices("Web", ["web"], known)).toEqual([]);
    expect(tagChoices("  ", [], known)).toEqual([]);
  });
});

describe("an edit changed meanwhile", () => {
  it("saves when nobody else changed it", () => {
    expect(changedMeanwhile("a", "a", "b")).toBeNull();
    // Someone made the same change: nothing to ask.
    expect(changedMeanwhile("a", "b", "b")).toBeNull();
  });
  it("asks when it changed to something else", () => {
    expect(changedMeanwhile("a", "c", "b")).toBe("c");
    expect(changedMeanwhile("a", "", "b")).toBe("");
  });
  it("saves nothing, and asks nothing, when the draft is unchanged", () => {
    // The overlord changed it meanwhile: no false conflict, and its edit stays.
    expect(saveStep("a", "c", "a", false)).toBe("done");
    expect(saveStep("a", "c", "a", true)).toBe("done");
    expect(saveStep("a", "c", "b", false)).toEqual({ conflict: "c" });
    expect(saveStep("a", "c", "b", true)).toBe("save");
    expect(saveStep("a", "a", "b", false)).toBe("save");
    expect(saveStep("a", "b", "b", false)).toBe("done");
  });
});

describe("the favourite groups", () => {
  it("toggles one at the end; untagged never", () => {
    expect(toggleFavourite(["a"], "b")).toEqual(["a", "b"]);
    expect(toggleFavourite(["a", "b"], "a")).toEqual(["b"]);
    expect(toggleFavourite(["a"], "")).toBeNull();
  });
  it("moves a favourite, clamped; not a favourite: null", () => {
    expect(moveFavourite(["a", "b", "c"], "c", -1)).toEqual(["a", "c", "b"]);
    expect(moveFavourite(["a", "b"], "a", -1)).toEqual(["a", "b"]);
    expect(moveFavourite(["a", "b"], "a", 1)).toEqual(["b", "a"]);
    expect(moveFavourite(["a"], "z", 1)).toBeNull();
  });
  it("renames to one word", () => {
    expect(groupName(" #Site ")).toEqual({ tag: "site" });
    expect(groupName("two words")).toHaveProperty("error");
    expect(groupName("")).toHaveProperty("error");
  });
});
