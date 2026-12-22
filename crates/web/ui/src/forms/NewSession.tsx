// The new-session form, as in the TUI's list (`n`): the user says what
// they want; the hints below (repo, agent, model, worktree, base, tags)
// are optional, each shown with whose it is. Sent to the overlord, which
// resolves it in its own conversation (the page lands there).

import { useEffect, useState } from "preact/hooks";
import { Modal } from "../components/Modal";
import { type Choice, Picker } from "../components/Picker";
import { ViewOnly } from "../components/ViewOnly";
import type { FormDefaults, FormRepos } from "../proto";
import { sendForm } from "../outbox";
import { href } from "../route";
import type { Store } from "../store";
import {
  agentBlocker,
  fresh,
  type Hint,
  type Location,
  modelsOf,
  type NewForm,
  owner,
  picked,
  pickerNote,
  request,
  setAgent,
  setLocation,
} from "./hints";

/** The repo finder's choices, and choices for a typed path. */
export function repoChoices(repos: FormRepos | null): Choice[] {
  return (repos?.repos ?? []).map((r) => ({
    value: r.path,
    label: r.path,
    ...(r.default ? { note: "★ default" } : {}),
  }));
}

/** The prompt's placeholder: what to say, with an example. */
export const PLACEHOLDER =
  'Describe the session you want to create: "Make me a session named data-analytics for working on our KPI pipeline in my data-science repo"';

function locLabel(l: Location): string {
  if (l.kind === "repo") return l.path;
  if (l.kind === "folder") return `${l.path} (plain folder, no repo)`;
  return "the overlord picks";
}

function typedPath(text: string): Choice[] {
  const t = text.trim();
  if (!t.startsWith("/") && !t.startsWith("~")) return [];
  return [
    { value: `repo:${t}`, label: t, note: "(typed: a repo)" },
    { value: `folder:${t}`, label: t, note: "(typed: a plain folder, no repo)" },
  ];
}

export function NewSession({ store }: { store: Store }) {
  const [defaults, setDefaults] = useState<FormDefaults | null>(null);
  const [repos, setRepos] = useState<FormRepos | null>(null);
  const [f, setF] = useState<NewForm | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [finding, setFinding] = useState(false);
  const close = () => {
    store.form.value = null;
  };
  // The defaults and the repos, then the form.
  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const [d, r] = await Promise.all([
          store.request<FormDefaults>("form.defaults"),
          store.request<FormRepos>("form.repos"),
        ]);
        if (!live) return;
        setDefaults(d);
        setRepos(r);
        const group =
          store.view.value.tab === "groups" && store.group.value ? store.group.value : null;
        setF(fresh(d, r, group));
      } catch (e) {
        if (live) setError(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => {
      live = false;
    };
  }, []);
  // The finder's first disk scan: ask again until it is done.
  useEffect(() => {
    if (!repos?.scanning) return;
    const id = setTimeout(() => {
      store
        .request<FormRepos>("form.repos")
        .then((r) => setRepos(r))
        .catch(() => {});
    }, 1000);
    return () => clearTimeout(id);
  }, [repos]);

  const title = "New session";
  if (!f || !defaults) {
    return (
      <Modal title={title} onClose={close}>
        <p class="hint">{error ?? "loading…"}</p>
      </Modal>
    );
  }
  const agents = defaults.agents;
  /** A change the user made: the form is theirs now (a command won't replace it). */
  const edit = (next: NewForm) => {
    setF(next);
    setError(null);
    const open = store.form.value;
    if (open && !open.touched) store.form.value = { ...open, touched: true };
  };
  const hint = (h: Hint, next: NewForm) => edit(picked(next, h));
  const blocker = agentBlocker(agents, f.agent);
  // Made view-only while open: it stays, and can't send.
  const viewOnly = !store.input.value;
  const send = async () => {
    if (viewOnly) return;
    const s = request(f);
    if ("error" in s) {
      setError(s.error);
      return;
    }
    if (!store.snapshot.value?.overlord) {
      setError("no overlord yet: run rlord in a terminal to set one up");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      // Answered, or waiting in the device's outbox for the computer
      // (shown under the overlord's row, with Cancel): either way, sent.
      await sendForm(store, s.op, s.args);
      close();
      location.hash = href({ kind: "overlord" });
    } catch (e) {
      // The form stays, with what the user typed.
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const label = (h: Hint) => <span class={`owner owner-${owner(f, h)}`}>{owner(f, h)}</span>;
  const models = modelsOf(agents, f.agent);
  const repoField = (
    <div class="field">
      <span class="field-name">Repo {label("repo")}</span>
      <div class="field-value">
        <button type="button" class="pick" onClick={() => setFinding(!finding)}>
          {locLabel(f.location)}
        </button>
        {f.location.kind !== "auto" && (
          <button
            type="button"
            class="dim link"
            onClick={() => hint("repo", setLocation(f, { kind: "auto" }))}
          >
            let the overlord pick
          </button>
        )}
        {finding && (
          <Picker
            items={repoChoices(repos)}
            placeholder="find a repo, or type a path"
            note={pickerNote(repos)}
            typed={typedPath}
            onPick={(c) => {
              setFinding(false);
              const loc: Location = c.value.startsWith("folder:")
                ? { kind: "folder", path: c.value.slice(7) }
                : { kind: "repo", path: c.value.replace(/^repo:/, "") };
              hint("repo", setLocation(f, loc));
            }}
          />
        )}
      </div>
    </div>
  );
  const agentField = (
    <label class="field">
      <span class="field-name">Agent {label("agent")}</span>
      <select
        value={f.agent}
        onChange={(e) => {
          const v = e.currentTarget.value;
          hint("agent", setAgent(f, v, agents));
        }}
      >
        {agents.map((a) => (
          <option value={a.name}>
            {a.label}
            {a.installed ? "" : " (not installed)"}
          </option>
        ))}
      </select>
    </label>
  );
  const modelField = (
    <label class="field">
      <span class="field-name">Model {label("model")}</span>
      <select
        value={f.model}
        onChange={(e) => {
          const v = e.currentTarget.value;
          hint("model", { ...f, model: v });
        }}
      >
        <option value="">agent default</option>
        {[...new Set([...(f.model ? [f.model] : []), ...models])].map((m) => (
          <option value={m}>{m}</option>
        ))}
      </select>
    </label>
  );
  const worktreeField = (
    <label class="field">
      <span class="field-name">Worktree {label("worktree")}</span>
      <span class="field-value">
        <input
          type="checkbox"
          checked={f.workspace}
          disabled={f.location.kind === "folder"}
          onChange={(e) => {
            const v = e.currentTarget.checked;
            hint("worktree", { ...f, workspace: v });
          }}
        />
        <span class="dim small">
          {f.location.kind === "folder" ? "a plain folder has none" : "its own git worktree"}
        </span>
      </span>
    </label>
  );
  const baseField = (
    <label class="field">
      <span class="field-name">Base {label("base")}</span>
      <input
        type="text"
        value={f.base}
        placeholder={`${f.defaultBase} (default)`}
        disabled={!f.workspace || f.location.kind === "folder"}
        onInput={(e) => {
          const v = e.currentTarget.value;
          // A side chosen for the old base isn't for the new one.
          hint("base", { ...f, base: v, prefer: "" });
        }}
      />
    </label>
  );
  return (
    <Modal title={title} onClose={close} busy={busy}>
      <p class="dim small form-lead">
        Sends this to the overlord, which starts the session. You can also ask the overlord or any
        of your sessions to start one.
      </p>
      <form
        class="form"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        <label class="field wide">
          <span class="field-name">Prompt</span>
          <textarea
            rows={4}
            value={f.prompt}
            placeholder={PLACEHOLDER}
            onInput={(e) => edit({ ...f, prompt: e.currentTarget.value })}
          />
        </label>
        <p class="dim small hints-note">Optional</p>
        <div class="hints">
          {repoField}
          {agentField}
          {modelField}
          {worktreeField}
          {baseField}
          <label class="field">
            <span class="field-name">Tags {label("tags")}</span>
            <input
              type="text"
              value={f.tags}
              placeholder="none"
              onInput={(e) => {
                const v = e.currentTarget.value;
                hint("tags", { ...f, tags: v });
              }}
            />
          </label>
        </div>
        {blocker && (
          <div class="blocker">
            <p>{blocker.why}</p>
            {blocker.command && <code>{blocker.command}</code>}
          </div>
        )}
        {error && <p class="err">{error}</p>}
        <div class="buttons">
          <button type="submit" class="primary" disabled={viewOnly || busy || blocker !== null}>
            {busy ? "sending…" : "Send to the overlord"}
          </button>
          <button type="button" onClick={close} disabled={busy}>
            Cancel
          </button>
          {viewOnly && <ViewOnly />}
        </div>
      </form>
    </Modal>
  );
}
