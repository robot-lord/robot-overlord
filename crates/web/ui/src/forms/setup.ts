// The code-folder form's rules, as the TUI has them (crates/tui/src/
// setupform.rs): the folder (rlord's suggestion, its alternatives, or
// one typed), what the repo finder scans, and what sending does. The
// form goes to the overlord (description optional, the rest as hints),
// which checks the folder, asks the user there if it must (a folder to
// create, the home folder), and saves it (`set_code_folder`). There is
// no save without the overlord (the user's call, 2026-12-09). Pure:
// forms/CodeFolder.tsx draws it.

import type { FormSetup } from "../proto";

/** What the repo finder scans, as the form sends it. */
export type Roots = { kind: "follow" } | { kind: "keep"; list: string[] };

export interface SetupForm {
  /** The description for the overlord; null when there is no overlord. */
  describe: string | null;
  codeDir: string;
  codeDirChosen: boolean;
  /** rlord's suggestion, then alternatives. */
  choices: string[];
  roots: Roots;
  /** `repo_roots` as configured. */
  configured: string[];
  rootsFromDefault: boolean;
  /** The folder as configured now ("" when unset). */
  current: string;
}

/** The form for a `form.setup` answer. `overlord`: one exists. */
export function fromSetup(a: FormSetup, overlord: boolean): SetupForm {
  const s = a.suggest;
  const choices = [s.suggestion, ...s.alternatives]
    .map((c) => (c && typeof c.path === "string" ? c.path : ""))
    .filter((p) => p);
  const configured = s.roots.configured.map((r) => r.trim()).filter((r) => r);
  const current = a.status.code_dir || s.code_dir || "";
  const follow = configured.length === 0 || s.roots_default === "follow";
  return {
    describe: overlord ? "" : null,
    codeDir: current || choices[0] || "",
    codeDirChosen: false,
    choices,
    roots: follow ? { kind: "follow" } : { kind: "keep", list: configured },
    configured,
    rootsFromDefault: configured.length > 0 && s.roots_default === "follow",
    current,
  };
}

/** The finder's choices the form offers: only the folder, or as configured. */
export function rootsOptions(f: SetupForm): Roots[] {
  const v: Roots[] = [{ kind: "follow" }];
  if (f.configured.length > 0) v.push({ kind: "keep", list: f.configured });
  return v;
}

/** What a roots choice says. */
export function rootsLabel(r: Roots): string {
  switch (r.kind) {
    case "follow":
      return "only the code folder";
    case "keep":
      return `the code folder and ${r.list.join(", ")} (as configured)`;
  }
}

/** The folder, as the user typed or picked it. */
export function setFolder(f: SetupForm, dir: string): SetupForm {
  return { ...f, codeDir: dir, codeDirChosen: true };
}

export type SaveCall =
  | { op: "overlord.setup_request"; args: Record<string, unknown> }
  | { error: string };

/** What sending does (`save_call`): a request to the overlord, or why not. */
export function saveCall(f: SetupForm): SaveCall {
  if (f.describe === null) {
    return { error: "no overlord yet: run rlord in a terminal to set one up, then send this" };
  }
  const dir = f.codeDir.trim();
  let source = "suggested by rlord";
  if (!dir) source = "not set";
  else if (f.codeDirChosen) source = "picked by the user";
  else if (dir === f.current) source = "current setting";
  const [roots, rootsSource] =
    f.roots.kind === "follow"
      ? ["follow", f.rootsFromDefault ? "default" : "user"]
      : [f.roots.list, "config"];
  return {
    op: "overlord.setup_request",
    args: {
      description: f.describe.trim(),
      code_dir: dir,
      code_dir_source: source,
      roots,
      roots_source: rootsSource,
    },
  };
}
