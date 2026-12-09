import { describe, expect, it } from "vitest";
import {
  agentBlocker,
  fresh,
  owner,
  picked,
  pickerNote,
  request,
  setAgent,
  setLocation,
} from "../src/forms/hints";
import type { FormDefaults, FormRepos } from "../src/proto";
import defaultsFx from "./fixtures/form_defaults.json";
import reposFx from "./fixtures/form_repos.json";

const d = defaultsFx as unknown as FormDefaults;
const repos = reposFx as unknown as FormRepos;

describe("the new-session form", () => {
  it("opens on the default repo and agent, every hint a default", () => {
    const f = fresh(d, repos);
    expect(f.location).toEqual({ kind: "repo", path: "/scratch/home/src/demo" });
    expect([f.agent, f.model, f.defaultBase]).toEqual(["claude", "opus", "latest"]);
    expect(owner(f, "repo")).toBe("default");
    // Opened on a group: the session joins it, the user's choice.
    expect(fresh(d, repos, "web")).toMatchObject({ tags: "web", chosen: ["tags"] });
  });

  it("any pick is the user's, pinning the default too, and the request says so", () => {
    let f = fresh(d, repos);
    f = { ...f, prompt: "fix the footer" };
    f = picked(setAgent(f, "codex", d.agents), "agent");
    f = picked({ ...f, workspace: true }, "worktree");
    expect(picked(f, "agent")).toBe(f);
    expect(owner(f, "agent")).toBe("yours");
    const r = request(f);
    if ("error" in r) throw new Error(r.error);
    expect(r.op).toBe("overlord.new_session");
    expect(r.args).toEqual({
      description: "fix the footer",
      repo: "/scratch/home/src/demo",
      agent: "codex",
      model: "",
      workspace: true,
      base: "latest",
      tags: [],
      chosen: ["agent", "worktree"],
    });
    expect(request({ ...f, prompt: " " })).toEqual({
      error: "describe what the session should do first",
    });
  });

  it("another agent resets the model and the user's model pick", () => {
    const f = picked({ ...fresh(d, repos), model: "sonnet" }, "model");
    const g = setAgent(f, "codex", d.agents);
    expect(g.chosen).not.toContain("model");
    expect(setAgent(f, f.agent, d.agents)).toBe(f);
  });

  it("a plain folder: no worktree; tags typed with # are words", () => {
    let f = setLocation({ ...fresh(d, repos), prompt: "p" }, { kind: "folder", path: "/tmp" });
    expect(f.workspace).toBe(false);
    f = picked({ ...f, tags: "#web  ops" }, "tags");
    const r = request(f);
    if ("error" in r) throw new Error(r.error);
    expect(r.args).toMatchObject({ project: "/tmp", workspace: false, tags: ["web", "ops"] });
    expect(r.args.repo).toBeUndefined();
  });

  it("a base counts only with a worktree in a repo", () => {
    let f = setLocation({ ...fresh(d, repos), prompt: "p" }, { kind: "repo", path: "/r" });
    f = { ...f, workspace: true, base: "main", prefer: "remote" };
    const r = request(f);
    if ("error" in r) throw new Error(r.error);
    expect(r.args).toMatchObject({ base: "main", prefer: "remote", repo: "/r" });
    const off = request({ ...f, workspace: false });
    if ("error" in off) throw new Error(off.error);
    expect([off.args.base, off.args.prefer]).toEqual(["latest", undefined]);
  });

  it("leaving a plain folder brings the worktree default back", () => {
    const f = setLocation(fresh(d, repos), { kind: "folder", path: "/tmp" });
    expect(f.workspace).toBe(false);
    expect(setLocation(f, { kind: "repo", path: "/r" }).workspace).toBe(true);
  });
});

describe("an agent that can't launch", () => {
  it("says why and what to run", () => {
    const b = agentBlocker(d.agents, "claude");
    expect(b?.why).toContain("isn't installed");
    expect(b?.why).toContain("rlord install-hooks");
    expect(b?.command).toContain("install.sh");
    expect(agentBlocker(d.agents, "opencode")?.why).not.toContain("install-hooks");
    const ok = d.agents.map((a) => ({ ...a, installed: true }));
    expect(agentBlocker(ok, "claude")).toBeNull();
  });
});

describe("the repo picker's note", () => {
  it("names the skipped folders by their path", () => {
    expect(pickerNote(null)).toBeNull();
    expect(pickerNote(repos)).toBeNull();
    expect(pickerNote({ ...repos, scanning: true })).toBe("still scanning your code folder…");
    const skipped = [
      { path: "/scratch/home/big", why: "too_deep", text: "deeper than the scan goes" },
      { path: "/scratch/home/old", why: "unreadable", text: "can't be read" },
    ];
    expect(pickerNote({ ...repos, skipped })).toBe("skipped: /scratch/home/big, /scratch/home/old");
    expect(pickerNote({ ...repos, skipped, skipped_more: 3 })).toBe(
      "skipped: /scratch/home/big, /scratch/home/old and 3 more",
    );
  });
});
