// The details panel (round 5 of docs/working/web-desktop.md): the TUI
// card's fields over the right of the open session (its pane keeps its
// size), opened by a key (`i`; the log
// key on the Events tab), the line's button or the menu. The daemon words
// the card (op `session.details`: the status, shells, Remote Control,
// lineage, sub-agents) and keeps the event log; the panel edits the name,
// the description, the notes and the tags in place, each straight to its
// op as the TUI's keys do. An edit that someone else (likely the overlord)
// changed meanwhile asks before writing over it. A view-only device sees
// the fields greyed out, with "View only" under the name.

import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { ago, now } from "../components/time";
import { Icon, ICON } from "../components/icons";
import { Status } from "../components/Status";
import { ViewOnly } from "../components/ViewOnly";
import { compact } from "../components/usage";
import type { SessionBase, SessionDetails } from "../proto";
import type { Store } from "../store";
import { type Field, hasTag, normalizeTag, saveStep, type TagChoice, tagChoices } from "./edits";
import type { DetailsAt, Nav } from "./nav";

/** The card's keys in the TUI card's words. */
const CARD_LABEL: Record<string, string> = {
  status: "status",
  shells: "shells",
  remote: "remote",
  codex: "codex",
  forked: "forked",
  forks: "forks",
  agents: "agents",
};

export function Details({ store, nav, at }: { store: Store; nav: Nav; at: DetailsAt }) {
  const [data, setData] = useState<SessionDetails | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const rev = store.snapshot.value?.rev ?? "";
  // Asked on opening and on every change rlord reports (an edit, a status).
  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const d = await store.request<SessionDetails>("session.details", { ref: at.id });
        if (!live) return;
        setData(d);
        setErr(null);
      } catch (e) {
        if (live) setErr(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => {
      live = false;
    };
  }, [at.id, rev]);
  // The list's row is the freshest; the details' own copy for a session the list doesn't show.
  const s: SessionBase | undefined = store.row(at.id) ?? (data?.session as SessionBase | undefined);
  const close = () => nav.closeDetails();
  return (
    // biome-ignore lint/a11y/noNoninteractiveElementInteractions: Escape closes the panel.
    <aside
      class="details-panel"
      aria-label="details"
      onKeyDown={(e) => {
        if (e.key === "Escape" && !e.defaultPrevented) {
          e.preventDefault();
          close();
        }
      }}
    >
      <header class="line details-head">
        <div class="tabs" role="tablist">
          {(["card", "events"] as const).map((t) => (
            <button
              type="button"
              role="tab"
              aria-selected={at.tab === t}
              class={at.tab === t ? "on" : ""}
              onClick={() => {
                nav.details.value = { ...at, tab: t, edit: null };
              }}
            >
              {t === "card" ? "Details" : "Events"}
            </button>
          ))}
        </div>
        <span class="line-end">
          <button
            type="button"
            class="icon-button"
            aria-label="close the details"
            title="close (Escape, or i in the list)"
            onClick={close}
          >
            <Icon d={ICON.close} size={16} />
          </button>
        </span>
      </header>
      <div class="details-body">
        {!s ? (
          <p class="hint">{err ?? "loading…"}</p>
        ) : at.tab === "events" ? (
          <Events data={data} err={err} />
        ) : (
          <Card store={store} nav={nav} at={at} s={s} data={data} />
        )}
      </div>
    </aside>
  );
}

function Card({
  store,
  nav,
  at,
  s,
  data,
}: {
  store: Store;
  nav: Nav;
  at: DetailsAt;
  s: SessionBase;
  data: SessionDetails | null;
}) {
  const t = now.value;
  const archived = Boolean(s.archived_at);
  const viewOnly = !store.input.value;
  const editing = (f: Field) => (archived || viewOnly || at.edit !== f ? null : at.n);
  const done = (n?: number) => nav.editDone(n);
  const when = (label: string, v: number | null) => (
    <span title={v ? new Date(v).toLocaleString() : undefined}>
      {label} {v ? ago(v, t) : "–"}
    </span>
  );
  const usage = data?.session.usage;
  return (
    <>
      <Text
        store={store}
        s={s}
        field="name"
        label="name"
        value={s.name}
        edit={editing("name")}
        locked={viewOnly}
        done={done}
        start={() => nav.openDetails(s, "name")}
      />
      {viewOnly && <ViewOnly />}
      <div class="details-status">
        <Status s={s} full />
      </div>
      <Text
        store={store}
        s={s}
        field="description"
        label="description"
        value={s.description}
        empty={`no description: ${nav.keyOf("describe") ?? "D"} to add`}
        edit={editing("description")}
        locked={viewOnly}
        done={done}
        start={() => nav.openDetails(s, "description")}
      />
      <dl class="card">
        {(data?.card ?? []).map((c) => (
          <>
            <dt>{CARD_LABEL[c.key] ?? c.key}</dt>
            <dd class={`card-${c.key}`}>{c.text}</dd>
          </>
        ))}
        <dt>groups</dt>
        <dd>
          <Tags
            store={store}
            s={s}
            known={data?.tags ?? []}
            edit={editing("tags")}
            locked={viewOnly}
            done={done}
          />
        </dd>
        <dt>repo</dt>
        <dd>
          {s.repo_path ?? "none"}
          {s.branch && <span class="branch"> ⎇ {s.branch}</span>}
        </dd>
        <dt>folder</dt>
        <dd class="dim">{s.project_path}</dd>
        {s.workspace_path && s.workspace_path !== s.project_path && (
          <>
            <dt>worktree</dt>
            <dd class="dim">{s.workspace_path}</dd>
          </>
        )}
        <dt>agent</dt>
        <dd>
          {store.agentLabel(s.agent)} · {s.model ?? "default model"}{" "}
          <span class="faint">id {s.id}</span>
        </dd>
        <dt>activity</dt>
        <dd class="dim activity">
          {when("you", s.last_user_msg_at)} · {when("agent", s.last_agent_msg_at)} ·{" "}
          {when("status", s.last_state_change_at)} · {when("created", s.created_at)}
        </dd>
        {usage && (
          <>
            <dt>usage</dt>
            <dd class="dim">
              {usage.turns} {usage.turns === 1 ? "turn" : "turns"} · {compact(usage.tokens)} tokens
              {usage.context_pct !== null &&
                ` · ${usage.context_pct}% of ${usage.window ? compact(usage.window) : "?"} context`}
            </dd>
          </>
        )}
      </dl>
      {data && data.subagents.length > 0 && (
        <section class="subagents">
          <h3>sub-agents</h3>
          <ul>
            {data.subagents.map((a) => (
              <li>
                <span class="agent-type">{a.agent_type}</span> {a.description}{" "}
                <span class={a.finished_at ? "faint" : "running"}>
                  {a.finished_at
                    ? a.started_at
                      ? `done ${Math.round((a.finished_at - a.started_at) / 1000)}s`
                      : "done"
                    : a.started_at
                      ? `running ${ago(a.started_at, t)}`
                      : "running"}
                </span>
                {a.result && <span class="faint"> ↳ {a.result}</span>}
              </li>
            ))}
          </ul>
        </section>
      )}
      <Text
        store={store}
        s={s}
        field="notes"
        label="notes"
        value={s.notes}
        empty={`no notes: ${nav.keyOf("notes") ?? "E"} to write some`}
        multiline
        edit={editing("notes")}
        locked={viewOnly}
        done={done}
        start={() => nav.openDetails(s, "notes")}
      />
    </>
  );
}

function Events({ data, err }: { data: SessionDetails | null; err: string | null }) {
  const t = now.value;
  if (!data) return <p class="hint">{err ?? "loading…"}</p>;
  if (data.events.length === 0) return <p class="hint">no events yet</p>;
  return (
    <ol class="events">
      {data.events.map((e) => (
        <li>
          <span class="when" title={new Date(e.ts).toLocaleString()}>
            {ago(e.ts, t)}
          </span>
          <span class="kind">{e.kind}</span>
          {e.text && <span class="dim">{e.text}</span>}
        </li>
      ))}
    </ol>
  );
}

/** The op that saves a field. */
const SAVE: Record<
  "name" | "description" | "notes",
  { op: "session.rename" | "session.describe" | "session.notes"; arg: string }
> = {
  name: { op: "session.rename", arg: "name" },
  description: { op: "session.describe", arg: "description" },
  notes: { op: "session.notes", arg: "notes" },
};

/**
 * A text field shown as text and edited in place: Enter saves (Cmd/Ctrl-
 * Enter in the notes), Escape cancels (asking first when the draft
 * changed). `edit`: the request that opened it (a number per request).
 */
function Text({
  store,
  s,
  field,
  label,
  value,
  empty,
  multiline = false,
  edit,
  locked,
  done,
  start,
}: {
  store: Store;
  s: SessionBase;
  field: "name" | "description" | "notes";
  label: string;
  value: string;
  empty?: string;
  multiline?: boolean;
  edit: number | null;
  /** A view-only device: shown, greyed out. */
  locked: boolean;
  /** The edit opened by request `n` is over. */
  done: (n: number) => void;
  start: () => void;
}) {
  const [draft, setDraft] = useState(value);
  const base = useRef(value);
  const [conflict, setConflict] = useState<string | null>(null);
  const [discard, setDiscard] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const box = useRef<HTMLInputElement & HTMLTextAreaElement>(null);
  // A new request starts from what is stored now.
  useLayoutEffect(() => {
    if (edit === null) return;
    base.current = value;
    setDraft(value);
    setConflict(null);
    setDiscard(false);
    setErr(null);
    const el = box.current;
    if (el) {
      el.focus();
      el.select();
    }
  }, [edit]);
  if (edit === null) {
    return (
      <div class={`field field-${field}`}>
        <button
          type="button"
          class={`field-show${value ? "" : " faint"}`}
          title={`edit the ${label}`}
          onClick={start}
          disabled={Boolean(s.archived_at) || locked}
        >
          {value || empty || `no ${label}`}
        </button>
      </div>
    );
  }
  const n = edit;
  const save = async (force: boolean) => {
    if (busy) return;
    const norm = (v: string) => (field === "notes" ? v.replace(/\s+$/, "") : v.trim());
    const text = norm(draft);
    if (field === "name" && !text) {
      setErr("a name can't be empty");
      return;
    }
    const step = saveStep(norm(base.current), norm(value), text, force);
    if (step === "done") {
      done(n);
      return;
    }
    if (step !== "save") {
      setConflict(step.conflict);
      return;
    }
    setBusy(true);
    try {
      const { op, arg } = SAVE[field];
      await store.request(op, { ref: s.id, [arg]: text });
      // (Only this request's edit: one opened meanwhile stays open.)
      done(n);
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      if (conflict !== null) {
        setConflict(null);
        return;
      }
      if (draft !== base.current && !discard) {
        setDiscard(true);
        return;
      }
      done(n);
      return;
    }
    const submit = multiline ? e.key === "Enter" && (e.metaKey || e.ctrlKey) : e.key === "Enter";
    if (submit) {
      e.preventDefault();
      void save(false);
    }
  };
  return (
    <div class={`field field-${field} editing`}>
      <label class="field-label" for={`edit-${field}`}>
        {label}
      </label>
      {multiline ? (
        <textarea
          id={`edit-${field}`}
          ref={box}
          rows={6}
          value={draft}
          readOnly={busy}
          onInput={(e) => {
            setDraft(e.currentTarget.value);
            setDiscard(false);
          }}
          onKeyDown={onKey}
        />
      ) : (
        <input
          id={`edit-${field}`}
          ref={box}
          value={draft}
          readOnly={busy}
          onInput={(e) => {
            setDraft(e.currentTarget.value);
            setDiscard(false);
          }}
          onKeyDown={onKey}
        />
      )}
      {conflict !== null ? (
        <div class="field-note warn" role="alert">
          Changed while you edited (the overlord, or another screen): “{conflict || "empty"}”.
          <button type="button" onClick={() => void save(true)}>
            Save mine
          </button>
          <button
            type="button"
            onClick={() => {
              setConflict(null);
              done(n);
            }}
          >
            Keep that
          </button>
        </div>
      ) : (
        <div class="field-note faint">
          {discard
            ? "Escape again drops your changes"
            : multiline
              ? "⌘/Ctrl-Enter saves · Escape cancels"
              : "Enter saves · Escape cancels"}
          {err && <span class="bad"> · {err}</span>}
        </div>
      )}
    </div>
  );
}

/**
 * The tags editor in place (the TUI's `#`): the session's tags, each
 * removed by its ×; an input that suggests every tag in use and asks
 * before creating a new one, so a half-typed tag isn't added by accident.
 * Each add or remove goes straight to `session.tag` as a change (never
 * the whole list), so a tag the overlord added meanwhile stays.
 */
function Tags({
  store,
  s,
  known,
  edit,
  locked,
  done,
}: {
  store: Store;
  s: SessionBase;
  known: { tag: string; count: number }[];
  edit: number | null;
  /** A view-only device: shown, greyed out. */
  locked: boolean;
  /** The edit opened by request `n` (none: clicked into) is over. */
  done: (n?: number) => void;
}) {
  const [input, setInput] = useState("");
  const [sel, setSel] = useState(0);
  const [fresh, setFresh] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const box = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    if (edit === null) return;
    setInput("");
    setFresh(null);
    box.current?.focus();
  }, [edit]);
  const choices: TagChoice[] = tagChoices(input, s.tags, known);
  const change = async (add: string[], remove: string[]) => {
    setErr(null);
    try {
      await store.request("session.tag", { ref: s.id, add, remove });
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    }
  };
  const take = (c: TagChoice | undefined) => {
    const typed = normalizeTag(input);
    if (!c || hasTag(s.tags, typed)) {
      setInput("");
      setSel(0);
      return;
    }
    if (c.fresh) {
      setFresh(c.tag);
      return;
    }
    setInput("");
    setSel(0);
    void change([c.tag], []);
  };
  const confirmFresh = (yes: boolean) => {
    const t = fresh;
    setFresh(null);
    if (yes && t) {
      setInput("");
      setSel(0);
      void change([t], []);
    }
    box.current?.focus();
  };
  const onKey = (e: KeyboardEvent) => {
    if (fresh !== null) {
      e.preventDefault();
      if (e.key === "y" || e.key === "Y") confirmFresh(true);
      else if (e.key === "n" || e.key === "N" || e.key === "Escape") {
        e.stopPropagation();
        confirmFresh(false);
      }
      return;
    }
    const typing = input !== "";
    switch (e.key) {
      case "Escape":
        e.preventDefault();
        e.stopPropagation();
        if (typing) {
          setInput("");
          setSel(0);
        } else {
          done(edit ?? undefined);
          box.current?.blur();
        }
        return;
      case "Enter":
      case ",":
      case " ":
        if (!typing) {
          if (e.key === "Enter") {
            e.preventDefault();
            done(edit ?? undefined);
          }
          return;
        }
        e.preventDefault();
        take(choices[sel]);
        return;
      case "Tab":
        if (typing && choices[sel]) {
          e.preventDefault();
          setInput(choices[sel]?.tag ?? input);
          setSel(0);
        }
        return;
      case "ArrowDown":
        if (typing) {
          e.preventDefault();
          setSel((i) => Math.min(choices.length - 1, i + 1));
        }
        return;
      case "ArrowUp":
        if (typing) {
          e.preventDefault();
          setSel((i) => Math.max(0, i - 1));
        }
        return;
    }
  };
  return (
    <div class={`tags-edit${edit !== null ? " editing" : ""}`}>
      <span class="chips">
        {s.tags.length === 0 && edit === null && <span class="faint">none</span>}
        {s.tags.map((t) => (
          <span class="tag chip">
            #{t}
            {!s.archived_at && (
              <button
                type="button"
                class="chip-x"
                aria-label={`remove #${t}`}
                title={`remove #${t}`}
                disabled={locked}
                onClick={() => void change([], [t])}
              >
                ×
              </button>
            )}
          </span>
        ))}
      </span>
      {!s.archived_at && (
        <span class="tags-input">
          <input
            ref={box}
            class="tag-input"
            aria-label="add a tag"
            placeholder="add a tag"
            disabled={locked}
            value={input}
            onInput={(e) => {
              setInput(e.currentTarget.value.replace(/[\s,]/g, ""));
              setSel(0);
              setFresh(null);
            }}
            onKeyDown={onKey}
          />
          {fresh !== null ? (
            <span class="tag-new" role="alert">
              #{fresh} is a new tag. Create it?{" "}
              <button type="button" onClick={() => confirmFresh(true)}>
                Yes <kbd>y</kbd>
              </button>
              <button type="button" onClick={() => confirmFresh(false)}>
                No <kbd>n</kbd>
              </button>
            </span>
          ) : (
            choices.length > 0 && (
              <ul class="tag-choices" role="listbox" aria-label="tags">
                {choices.map((c, i) => (
                  <li
                    role="option"
                    aria-selected={i === sel}
                    class={i === sel ? "on" : ""}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      take(c);
                    }}
                  >
                    #{c.tag}
                    {c.fresh && <span class="faint"> (new tag)</span>}
                  </li>
                ))}
              </ul>
            )
          )}
          {err && <span class="bad">{err}</span>}
        </span>
      )}
    </div>
  );
}
