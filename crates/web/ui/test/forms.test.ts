import { describe, expect, it } from "vitest";
import { canWorktree, forkArgs } from "../src/forms/Fork";
import { fromSetup, rootsOptions, saveCall, setFolder } from "../src/forms/setup";
import type { FormSetup } from "../src/proto";
import setupFx from "./fixtures/form_setup.json";

const answer = setupFx as unknown as FormSetup;

describe("the code-folder form", () => {
  it("goes to the overlord, with or without a description; never saved without it", () => {
    const f = fromSetup(answer, true);
    expect(f.codeDir).toBe("");
    expect(f.describe).toBe("");
    expect(saveCall(setFolder(f, "/h/code"))).toEqual({
      op: "overlord.setup_request",
      args: {
        description: "",
        code_dir: "/h/code",
        code_dir_source: "picked by the user",
        roots: "follow",
        roots_source: "user",
      },
    });
    expect(saveCall(f)).toMatchObject({
      op: "overlord.setup_request",
      args: { code_dir: "", code_dir_source: "not set" },
    });
    // No overlord: nothing to send it to, and no save either.
    const none = setFolder(fromSetup(answer, false), "/h/code");
    expect(none.describe).toBeNull();
    expect(saveCall(none)).toMatchObject({ error: expect.stringContaining("no overlord yet") });
  });

  it("with a description: asks the overlord, saying whose each hint is", () => {
    const f = {
      ...setFolder(fromSetup(answer, true), "/h/src"),
      describe: " my code is in ~/src ",
    };
    expect(saveCall(f)).toEqual({
      op: "overlord.setup_request",
      args: {
        description: "my code is in ~/src",
        code_dir: "/h/src",
        code_dir_source: "picked by the user",
        roots: "follow",
        roots_source: "user",
      },
    });
  });

  it("names where the folder came from, and the finder's roots as configured", () => {
    const f = { ...fromSetup(answer, true), current: "/h/ko", codeDir: "/h/ko" };
    expect(saveCall(f)).toMatchObject({ args: { code_dir_source: "current setting" } });
    expect(saveCall({ ...f, codeDir: "/h/other" })).toMatchObject({
      args: { code_dir_source: "suggested by rlord" },
    });
    const kept = { ...f, configured: ["/h/work"], roots: { kind: "keep", list: ["/h/work"] } };
    expect(rootsOptions(kept as typeof f)).toEqual([
      { kind: "follow" },
      { kind: "keep", list: ["/h/work"] },
    ]);
    expect(saveCall(kept as typeof f)).toMatchObject({
      args: { roots: ["/h/work"], roots_source: "config" },
    });
  });
});

describe("the fork form", () => {
  const s = { id: "a1", agent: "claude", repo_path: "/r" };
  it("offers a worktree only for an agent that forks elsewhere, in a repo", () => {
    expect(canWorktree(s)).toBe(true);
    expect(canWorktree({ ...s, agent: "opencode" })).toBe(false);
    expect(canWorktree({ ...s, repo_path: null })).toBe(false);
  });
  it("sends only what was filled in", () => {
    expect(forkArgs(s, " ", "", false)).toEqual({ ref: "a1" });
    expect(forkArgs(s, "try X", "a1-x", true)).toEqual({
      ref: "a1",
      prompt: "try X",
      name: "a1-x",
      workspace: true,
    });
    expect(forkArgs({ ...s, agent: "opencode" }, "", "", true)).toEqual({ ref: "a1" });
  });
});
