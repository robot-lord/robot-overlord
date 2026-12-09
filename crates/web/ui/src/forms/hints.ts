// The new-session form's rules, as the TUI has them (crates/tui/src/
// newform.rs): which hints are the user's own picks (`chosen`), the rest
// defaults, and the request the form sends to the overlord. Pure:
// forms/NewSession.tsx draws them.
//
// Drift from the TUI shows up as a wrong label, not a wrong launch: the
// overlord resolves the request and the daemon checks every launch
// argument again.

import type { AgentChoice, FormDefaults, FormRepos, Op } from "../proto";

/** The repo picker's note: still scanning, or the folders the scan skipped. */
export function pickerNote(repos: FormRepos | null): string | null {
  if (!repos) return null;
  if (repos.scanning) return "still scanning your code folder…";
  if (repos.skipped.length === 0) return null;
  const more = repos.skipped_more > 0 ? ` and ${repos.skipped_more} more` : "";
  return `skipped: ${repos.skipped.map((s) => s.path).join(", ")}${more}`;
}

/** The hints the describe form sends, by the names the daemon uses. */
export type Hint = "repo" | "agent" | "model" | "worktree" | "base" | "tags";
export const HINTS: Hint[] = ["repo", "agent", "model", "worktree", "base", "tags"];

/** Where the session runs: a repo, a plain folder, or the overlord's pick. */
export type Location =
  | { kind: "repo"; path: string }
  | { kind: "folder"; path: string }
  | { kind: "auto" };

export interface NewForm {
  location: Location;
  agent: string;
  model: string;
  workspace: boolean;
  /** Where a new branch starts: "" is the configured default (`defaultBase`). */
  base: string;
  /** With a base that had diverged: the side chosen (`local`, `remote`). */
  prefer: string;
  /** `[session] base`: "latest" or "head". */
  defaultBase: string;
  defaultWorkspace: boolean;
  /** The description: the prompt the overlord works from. */
  prompt: string;
  /** Space-separated tags. */
  tags: string;
  chosen: Hint[];
}

/** A fresh form, from the forms' defaults and the repo finder. */
export function fresh(
  d: Pick<FormDefaults, "agent" | "agents" | "base" | "workspace">,
  repos: Pick<FormRepos, "repos"> | null,
  group: string | null = null,
): NewForm {
  const list = repos?.repos ?? [];
  const def = list.find((r) => r.default) ?? list[0];
  const f: NewForm = {
    location: def ? { kind: "repo", path: def.path } : { kind: "auto" },
    agent: "",
    model: "",
    workspace: d.workspace,
    base: "",
    prefer: "",
    defaultBase: d.base.trim().toLowerCase() === "head" ? "head" : "latest",
    defaultWorkspace: d.workspace,
    prompt: "",
    // Opened on a group: the new session joins it, the user's choice.
    tags: group ?? "",
    chosen: group ? ["tags"] : [],
  };
  return setAgent(f, d.agent, d.agents);
}

/** An agent's choices: its default model first, then the rest. */
export function modelsOf(agents: AgentChoice[], name: string): string[] {
  const a = agents.find((x) => x.name === name);
  if (!a) return [];
  return a.model && !a.models.includes(a.model) ? [a.model, ...a.models] : a.models;
}

/**
 * Another agent: the model becomes its default (one agent's model means
 * nothing to another). The same agent again changes nothing.
 */
export function setAgent(f: NewForm, name: string, agents: AgentChoice[]): NewForm {
  if (f.agent === name) return f;
  const a = agents.find((x) => x.name === name);
  return {
    ...f,
    agent: name,
    model: a?.model ?? "",
    chosen: f.chosen.filter((h) => h !== "model"),
  };
}

/** The user picked hint `h`: it is theirs now (pinning the default counts). */
export function picked(f: NewForm, h: Hint): NewForm {
  return f.chosen.includes(h) ? f : { ...f, chosen: [...f.chosen, h] };
}

/** Whose a hint's value is, as the form labels it. */
export function owner(f: NewForm, h: Hint): "yours" | "default" {
  return f.chosen.includes(h) ? "yours" : "default";
}

/** A new location; a plain folder has no worktree. */
export function setLocation(f: NewForm, loc: Location): NewForm {
  const wasFolder = f.location.kind === "folder";
  let workspace = f.workspace;
  if (loc.kind === "folder") workspace = false;
  else if (wasFolder && !f.chosen.includes("worktree")) workspace = f.defaultWorkspace;
  return { ...f, location: loc, workspace };
}

/** The base typed, when it counts: a worktree on, not a plain folder. */
export function typedBase(f: NewForm): string | null {
  const b = f.base.trim();
  return b && f.workspace && f.location.kind !== "folder" ? b : null;
}

/** Tags as typed: words, a leading `#` dropped. */
export function tagList(text: string): string[] {
  return text
    .split(/\s+/)
    .map((t) => t.replace(/^#+/, ""))
    .filter((t) => t);
}

/** One request to send. */
export interface Send {
  op: Op;
  args: Record<string, unknown>;
}

/**
 * The form's request to the overlord (`submit_request`): the description
 * and every hint with whose it is.
 */
export function request(f: NewForm): Send | { error: string } {
  if (!f.prompt.trim()) return { error: "describe what the session should do first" };
  const tags = tagList(f.tags);
  const chosen = HINTS.filter((h) => f.chosen.includes(h) && (h !== "tags" || tags.length > 0));
  const base = typedBase(f);
  const args: Record<string, unknown> = {
    description: f.prompt,
    agent: f.agent,
    model: f.model,
    workspace: f.workspace,
    // Empty: the configured default, sent as one (never over `[session] base`).
    base: base ?? f.defaultBase,
    tags,
    chosen,
  };
  if (base && f.prefer) args.prefer = f.prefer;
  if (f.location.kind === "repo") args.repo = f.location.path;
  if (f.location.kind === "folder") {
    args.project = f.location.path;
    args.workspace = false;
  }
  return { op: "overlord.new_session", args };
}

/** Why the agent can't launch, and the install command to suggest (rlord never runs it). */
export function agentBlocker(
  agents: AgentChoice[],
  name: string,
): { why: string; command: string | null } | null {
  const a = agents.find((x) => x.name === name);
  if (!a) return null;
  const command = a.install?.command ?? null;
  if (!a.supported) {
    const have = a.installed ? "" : "isn't installed, and ";
    return { why: `${a.label} ${have}can't run rlord sessions yet (support coming)`, command };
  }
  if (a.too_old) return { why: `${a.too_old}. Upgrade it yourself:`, command };
  if (!a.installed) {
    return {
      why:
        a.hooks === false
          ? `${a.label} isn't installed. Install it yourself:`
          : `${a.label} isn't installed. Install it yourself, then \`rlord install-hooks\`:`,
      command,
    };
  }
  return null;
}
