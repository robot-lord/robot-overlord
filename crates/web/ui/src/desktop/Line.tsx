// The one slim line over a pane on the desktop page (round 2 of
// docs/working/web-desktop.md: the terminal first): what it is, its status
// and a few facts, then the overlord's drawer and the `⋯` menu with the
// actions (desktop/Menu.tsx). The pane takes everything below it.

import type { ComponentChildren } from "preact";
import { type Runner, RunnerNote } from "../components/Actions";
import { Icon, ICON } from "../components/icons";
import { Status } from "../components/Status";
import type { Overlord, SessionBase } from "../proto";
import type { Store } from "../store";
import { Back } from "../views/Session";
import { SIDEBAR_ICON } from "./icons";
import type { MenuFor, Nav } from "./nav";

/** Show the list again, when it is hidden (the line's first button). */
function ShowSide({ nav }: { nav: Nav }) {
  if (!nav.side.value.hidden) return null;
  return (
    <button
      type="button"
      class="icon-button side-show"
      aria-label="show the list"
      title="show the list (b in the list)"
      onClick={() => nav.toggleSide()}
    >
      <Icon d={SIDEBAR_ICON} size={16} />
    </button>
  );
}

/** The `⋯` button: the actions menu under it. */
function More({ nav, of, label }: { nav: Nav; of: MenuFor; label: string }) {
  return (
    <button
      type="button"
      class="icon-button more"
      aria-label={label}
      aria-haspopup="menu"
      aria-expanded={nav.menu.value?.of.kind === of.kind && nav.menu.value !== null}
      title={label}
      onClick={(e) => {
        const b = e.currentTarget.getBoundingClientRect();
        nav.openMenu(of, b.right, b.bottom + 2, e.currentTarget);
      }}
    >
      <Icon d={ICON.more} size={18} />
    </button>
  );
}

/** The connection, only when it isn't open (the sidebar says it otherwise). */
function Conn({ store }: { store: Store }) {
  const c = store.conn.value;
  if (c === "open") return null;
  return (
    <span class={`conn conn-${c}`}>{c === "connecting" ? "connecting…" : "disconnected"}</span>
  );
}

function Line({ children }: { children: ComponentChildren }) {
  return <header class="line">{children}</header>;
}

/** A session's line. */
export function SessionLine({
  s,
  act,
  nav,
  store,
}: {
  s: SessionBase;
  act: Runner;
  nav: Nav;
  store: Store;
}) {
  const key = nav.keys.value?.page.find((b) => b.action === "overlord")?.label;
  return (
    <Line>
      <ShowSide nav={nav} />
      <Back />
      <h1 title={s.description || undefined}>{s.name}</h1>
      <Status s={s} full />
      <span class="facts">
        <span class="dim">{store.agentLabel(s.agent)}</span>
        {s.model && <span class="dim">{s.model}</span>}
        {s.branch && (
          <span class="dim branch">
            <Icon d={ICON.branch} size={12} /> {s.branch}
          </span>
        )}
        {s.tags.map((t) => (
          <span class="tag">#{t}</span>
        ))}
      </span>
      <span class="line-note">
        <RunnerNote r={act} />
      </span>
      <span class="line-end">
        <Conn store={store} />
        <button
          type="button"
          class="drawer-toggle details-toggle"
          aria-pressed={nav.details.value?.id === s.id}
          title="details: status, notes, tags, sub-agents, the event log (i in the list)"
          onClick={() => nav.toggleDetails(s)}
        >
          details
        </button>
        <button
          type="button"
          class="drawer-toggle"
          aria-pressed={nav.drawer.value}
          title={`the overlord over this session${key ? ` (${key})` : ""}`}
          onClick={() => nav.overlord()}
        >
          overlord
        </button>
        <More nav={nav} of={{ kind: "session", s }} label="session actions" />
      </span>
    </Line>
  );
}

/** The overlord's line: in its own view (`#/overlord`), or atop the drawer. */
export function OverlordLine({
  o,
  r,
  nav,
  store,
  drawer = false,
}: {
  o: Overlord;
  r: Runner | null;
  nav: Nav;
  store: Store;
  drawer?: boolean;
}) {
  const active = o.overlords.find((a) => a.active);
  const key = nav.keys.value?.page.find((b) => b.action === "overlord")?.label;
  return (
    <Line>
      {!drawer && <ShowSide nav={nav} />}
      {!drawer && <Back />}
      <h1 class="overlord-name">overlord</h1>
      <Status s={o} full />
      <span class="facts">
        <span class="dim">{active?.label ?? store.agentLabel(o.agent)}</span>
        {o.model && <span class="dim">{o.model}</span>}
      </span>
      {r && (
        <span class="line-note">
          <RunnerNote r={r} />
        </span>
      )}
      <span class="line-end">
        {!drawer && <Conn store={store} />}
        {drawer && (
          <a class="dim small" href="#/overlord" title="the overlord's own view">
            full view
          </a>
        )}
        <More nav={nav} of={{ kind: "overlord", o }} label="overlord actions" />
        {drawer && (
          <button
            type="button"
            class="icon-button"
            aria-label="close the overlord"
            title={`close${key ? ` (${key})` : ""}`}
            onClick={() => nav.closeDrawer()}
          >
            <Icon d={ICON.close} size={16} />
          </button>
        )}
      </span>
    </Line>
  );
}
