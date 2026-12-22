// The list (`#/`): the overlord on top (with a box to tell it something,
// on a desktop page; disabled on a view-only device), then the sessions. Sessions and Groups tabs, a filter, the sort, and
// live/archived. The daemon sorts and groups; this draws.

import { useSignal, useSignalEffect } from "@preact/signals";
import type { ComponentChildren } from "preact";
import { useEffect, useState } from "preact/hooks";
import { Tell } from "../components/Actions";
import { now, ago, lastUpdate } from "../components/time";
import { Icon, ICON } from "../components/icons";
import { Modal } from "../components/Modal";
import { Status } from "../components/Status";
import { ViewOnly } from "../components/ViewOnly";
import { usageFigure } from "../components/usage";
import type { Overlord, Row, Snapshot, Sort } from "../proto";
import { href, type Route } from "../route";
import { DEFAULT_VIEW, SORTS, type Store, type View } from "../store";
import { type Caps, LOCAL_CAPS } from "../transport";
import { type FormKind, hasForm, mayOpen, NOT_HERE, VIEW_ONLY } from "../ui";

/** "Claude Code" for "claude", from the overlord's roster. */
function agentLabels(s: Snapshot | null): Map<string, string> {
  return new Map((s?.overlord?.overlords ?? []).map((o) => [o.agent, o.label]));
}

/** Why the list has no rows: none at all, none match the filter, or no snapshot yet. */
export type EmptyWhy = "none" | "nomatch" | "loading" | "waiting";

export function List({
  store,
  route,
  caps,
  oneNew = false,
  hideNew = false,
  compact = false,
  usageSwitch = false,
  waiting,
  empty,
}: {
  store: Store;
  route: Route;
  caps: Caps;
  /** The New button tinted, for a page without the keyboard's `n` (the phone). */
  oneNew?: boolean;
  /** No New button here (the phone's is in its title bar). */
  hideNew?: boolean;
  /** The sort, the order and live/archived behind one button and a sheet (the phone). */
  compact?: boolean;
  /** A select for the Usage column's measure (the desktop page; the TUI's `U`). */
  usageSwitch?: boolean;
  /** Under the overlord's row: what waits in the phone's outbox. */
  waiting?: ComponentChildren;
  /** Drawn instead of the plain line when there are no rows (the phone's empty states). */
  empty?: (why: EmptyWhy) => ComponentChildren;
}) {
  const snap = store.snapshot.value;
  const view = store.view.value;
  const labels = agentLabels(snap);
  // The open session, else the row the overlord asked to highlight.
  const selected = route.kind === "session" ? route.id : store.selected.value;
  return (
    <div class="list">
      {!hideNew && (
        <div class="new">
          <button
            type="button"
            class={oneNew ? "tinted" : undefined}
            title={oneNew ? undefined : "describe it; the overlord sets it up (n)"}
            disabled={!store.input.value}
            onClick={() => open(store, "describe")}
          >
            + New session
          </button>
          {!store.input.value && <ViewOnly />}
        </div>
      )}
      <Controls store={store} view={view} compact={compact} usageSwitch={usageSwitch} />
      {snap && <OverlordRow o={snap.overlord} labels={labels} active={route.kind === "overlord"} />}
      {snap?.overlord && caps.tell && <Tell store={store} />}
      {waiting}
      {view.tab === "groups" && snap && <Groups store={store} snap={snap} />}
      {snap ? (
        <Rows
          rows={store.rows.value}
          labels={labels}
          selected={selected}
          view={view}
          empty={empty}
        />
      ) : empty ? (
        empty(store.conn.value === "open" ? "loading" : "waiting")
      ) : (
        <p class="empty">{store.conn.value === "open" ? "loading…" : "waiting for rlord…"}</p>
      )}
    </div>
  );
}

/**
 * Open a form of the user's own (not over one they are typing in). A
 * view-only device's key or command for a form it can't send says so,
 * and so does a form this connection doesn't have (`caps`): it would
 * open undrawn and take every key.
 */
export function open(store: Store, kind: FormKind, caps: Caps = LOCAL_CAPS): void {
  if (store.form.value?.touched) return;
  if (!hasForm(kind, caps)) {
    store.toast.value = NOT_HERE;
    return;
  }
  if (!mayOpen(kind, store.input.value)) {
    store.toast.value = VIEW_ONLY;
    return;
  }
  store.form.value = { kind, cmd: null, touched: false };
}

/** The usage measures, in the TUI's order. */
const USAGE = ["turns", "tokens", "context"] as const;

function Controls({
  store,
  view,
  compact,
  usageSwitch,
}: {
  store: Store;
  view: View;
  compact: boolean;
  usageSwitch: boolean;
}) {
  const [viewing, setViewing] = useState(false);
  // Typing waits a moment before asking the daemon.
  const text = useSignal(view.search);
  useSignalEffect(() => {
    const t = text.value;
    if (t === store.view.peek().search) return;
    const id = setTimeout(() => store.setView({ search: t }), 200);
    return () => clearTimeout(id);
  });
  // A view set from elsewhere (the overlord, the default) shows its filter.
  useEffect(() => {
    if (text.peek() !== view.search) text.value = view.search;
  }, [view.search]);
  return (
    <div class="controls">
      <div class="tabs" role="tablist">
        {(["sessions", "groups"] as const).map((t) => (
          <button
            type="button"
            role="tab"
            aria-selected={view.tab === t}
            class={view.tab === t ? "on" : ""}
            onClick={() => store.setView({ tab: t })}
          >
            {t === "sessions" ? "Sessions" : "Groups"}
          </button>
        ))}
      </div>
      <input
        class="filter"
        type="search"
        placeholder="filter"
        title="words match name, project, tags, description · status:needs|turn|bg|working|limited · tag:x · proj:x · agent:x"
        aria-label="filter sessions"
        value={text.value}
        onInput={(e) => {
          text.value = e.currentTarget.value;
        }}
      />
      {compact ? (
        <>
          <ViewButton view={view} show={() => setViewing(true)} />
          {viewing && <ViewSheet store={store} view={view} close={() => setViewing(false)} />}
        </>
      ) : (
        <>
          <label class="sort">
            <span class="dim">sort</span>
            <select
              value={view.sort}
              onChange={(e) => {
                const v = SORTS.find((s) => s.sort === e.currentTarget.value);
                if (v) store.setView({ sort: v.sort });
              }}
            >
              {SORTS.map((s) => (
                <option value={s.sort}>{s.label}</option>
              ))}
            </select>
          </label>
          <button
            type="button"
            class="reverse"
            title="reverse the order"
            aria-pressed={view.reverse}
            onClick={() => store.setView({ reverse: !view.reverse })}
          >
            <Icon d={view.reverse ? ICON.arrowUp : ICON.arrowDown} size={13} />
          </button>
          <select
            class="archived"
            aria-label="live or archived"
            value={view.archived}
            onChange={(e) => {
              const v = e.currentTarget.value;
              if (v === "live" || v === "only" || v === "all") store.setView({ archived: v });
            }}
          >
            <option value="live">live</option>
            <option value="only">archived</option>
            <option value="all">live and archived</option>
          </select>
          {usageSwitch && (
            <select
              class="usage-measure"
              aria-label="the Usage column's measure"
              title="the Usage column: turns, tokens or context used"
              value={view.usage ?? store.rows.value[0]?.usage_metric ?? "turns"}
              onChange={(e) => store.setView({ usage: e.currentTarget.value })}
            >
              {USAGE.map((u) => (
                <option value={u}>{u}</option>
              ))}
            </select>
          )}
        </>
      )}
    </div>
  );
}

const SHOW: { archived: View["archived"]; label: string; short: string }[] = [
  { archived: "live", label: "Live", short: "live" },
  { archived: "only", label: "Archived", short: "archived" },
  { archived: "all", label: "Both", short: "live and archived" },
];

/** The order's two directions, in the words the sort calls for (the daemon's first). */
function orderWords(sort: Sort): [string, string] {
  if (sort === "name") return ["A to Z", "Z to A"];
  if (sort === "usage") return ["Most first", "Least first"];
  return ["Newest first", "Oldest first"];
}

/** The phone's sort, order and live/archived in words: one button that opens the View sheet. */
function ViewButton({ view, show: showSheet }: { view: View; show: () => void }) {
  const sort = SORTS.find((s) => s.sort === view.sort)?.label ?? view.sort;
  const show = SHOW.find((s) => s.archived === view.archived)?.short ?? view.archived;
  const changed =
    view.sort !== DEFAULT_VIEW.sort ||
    view.reverse !== DEFAULT_VIEW.reverse ||
    view.archived !== DEFAULT_VIEW.archived;
  return (
    <button
      type="button"
      class={`view-button${changed ? " changed" : ""}`}
      aria-label={`View: ${sort}, ${orderWords(view.sort)[view.reverse ? 1 : 0]}, ${show}`}
      onClick={showSheet}
    >
      <Icon d={ICON.sort} size={16} />
      <span class="view-words">
        {sort} {view.reverse ? "↑" : "↓"} · {show}
      </span>
    </button>
  );
}

/** One choice in the View sheet: a row with a check when chosen. */
function Choice({ on, label, pick }: { on: boolean; label: string; pick: () => void }) {
  return (
    <button type="button" role="menuitemradio" aria-checked={on} class="choice" onClick={pick}>
      <span>{label}</span>
      {on && <Icon d={ICON.check} size={18} />}
    </button>
  );
}

/** The View sheet (the phone): Sort, Order, Show. Each tap applies; Done closes. */
function ViewSheet({ store, view, close }: { store: Store; view: View; close: () => void }) {
  const [first, second] = orderWords(view.sort);
  return (
    <Modal title="View" onClose={close}>
      <div class="view-sheet">
        <p class="choice-head">Sort</p>
        <div class="choices-card" role="group" aria-label="sort">
          {SORTS.map((s) => (
            <Choice
              on={view.sort === s.sort}
              label={s.label}
              pick={() => store.setView({ sort: s.sort })}
            />
          ))}
        </div>
        <p class="choice-head">Order</p>
        <div class="choices-card" role="group" aria-label="order">
          <Choice on={!view.reverse} label={first} pick={() => store.setView({ reverse: false })} />
          <Choice on={view.reverse} label={second} pick={() => store.setView({ reverse: true })} />
        </div>
        <p class="choice-head">Show</p>
        <div class="choices-card" role="group" aria-label="show">
          {SHOW.map((s) => (
            <Choice
              on={view.archived === s.archived}
              label={s.label}
              pick={() => store.setView({ archived: s.archived })}
            />
          ))}
        </div>
        <div class="sheet-bar">
          <button type="button" class="primary done" onClick={close}>
            Done
          </button>
        </div>
      </div>
    </Modal>
  );
}

function OverlordRow({
  o,
  labels,
  active,
}: {
  o: Overlord | null;
  labels: Map<string, string>;
  active: boolean;
}) {
  if (!o) {
    return (
      <div class="row overlord">
        <span class="name">overlord</span>
        <span class="dim">not set up yet: run rlord in a terminal</span>
      </div>
    );
  }
  return (
    <a class={`row overlord${active ? " selected" : ""}`} href={href({ kind: "overlord" })}>
      <Status s={o} at={now.value} />
      <span class="name">overlord</span>
      <span class="agent">{labels.get(o.agent) ?? o.agent}</span>
    </a>
  );
}

function Groups({ store, snap }: { store: Store; snap: Snapshot }) {
  const picked = store.group.value;
  if (snap.groups.length === 0) return <p class="empty">no groups</p>;
  return (
    <div class="groups" role="listbox" aria-label="groups">
      {snap.groups.map((g) => (
        <button
          key={g.tag}
          type="button"
          role="option"
          aria-selected={g.tag === picked}
          class={`group${g.tag === picked ? " on" : ""}`}
          onClick={() => store.setView({ group: g.tag })}
        >
          {g.favourite && (
            <span class="fav" title="favourite">
              <Icon d={ICON.star} size={12} />
            </span>
          )}
          <span class={g.tag === "" ? "dim" : ""}>{g.label}</span>
          <span class="count">{g.count}</span>
        </button>
      ))}
    </div>
  );
}

function UsageFigure({ r }: { r: Row }) {
  const f = usageFigure(r);
  if (!f) return null;
  return (
    <span class="usage" title={f[1]}>
      {" · "}
      {f[0]}
    </span>
  );
}

function Rows({
  rows,
  labels,
  selected,
  view,
  empty,
}: {
  rows: Row[];
  labels: Map<string, string>;
  selected: string | null;
  view: View;
  empty?: ((why: EmptyWhy) => ComponentChildren) | undefined;
}) {
  if (rows.length === 0) {
    if (empty) return empty(view.search ? "nomatch" : "none");
    return <p class="empty">{view.search ? "nothing matches" : "no sessions"}</p>;
  }
  const at = now.value;
  return (
    <ul class="rows">
      {rows.map((r) => (
        <li key={r.id}>
          <a
            class={`row${r.id === selected ? " selected" : ""}${r.archived_at ? " archived" : ""}`}
            href={href({ kind: "session", id: r.id })}
          >
            <Status s={r} at={at} />
            <span class="name">
              {r.pinned && (
                <span class="pin" title="pinned">
                  <Icon d={ICON.pin} size={10} />
                </span>
              )}
              {r.name}
            </span>
            <span class="agent">
              {labels.get(r.agent) ?? r.agent}
              <UsageFigure r={r} />
            </span>
            <span class="when" title={new Date(lastUpdate(r)).toLocaleString()}>
              {ago(lastUpdate(r), at)}
            </span>
            {(r.tags.length > 0 || r.description) && (
              <span class="more">
                {r.tags.map((t) => (
                  <span class="tag">#{t}</span>
                ))}
                {r.description && <span class="desc">{r.description}</span>}
              </span>
            )}
          </a>
        </li>
      ))}
    </ul>
  );
}
