// The one slim line over a pane on the desktop page (round 2 of
// docs/working/web-desktop.md: the terminal first): what it is, its status
// and a few facts, then the overlord's modal and the `⋯` menu with the
// actions (desktop/Menu.tsx). The pane takes everything below it. The
// overlord's modal has a line of its own atop its pane.

import type { ComponentChildren } from "preact";
import { type Runner, RunnerNote } from "../components/Actions";
import { Icon, ICON } from "../components/icons";
import { Status } from "../components/Status";
import { ViewOnly } from "../components/ViewOnly";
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
          title={`the overlord, over this${key ? ` (${key})` : ""}`}
          onClick={() => nav.openOverlord()}
        >
          overlord
        </button>
        <More nav={nav} of={{ kind: "session", s }} label="session actions" />
      </span>
    </Line>
  );
}

/**
 * The overlord's line atop its modal: its name, status, agent (each
 * installed agent as a chip to switch to, when there is more than one,
 * as the TUI overlay's top row), model, `⋯` and close.
 */
export function OverlordLine({
  o,
  r,
  nav,
  store,
}: {
  o: Overlord | null;
  r: Runner | null;
  nav: Nav;
  store: Store;
}) {
  const key = nav.keys.value?.page.find((b) => b.action === "overlord")?.label;
  const back = nav.keys.value?.page.find((b) => b.action === "back")?.label;
  const keys = [key, back].filter(Boolean).join(" or ");
  const agents = o?.overlords.filter((a) => a.installed) ?? [];
  const active = o?.overlords.find((a) => a.active);
  const busy = r?.busy != null;
  return (
    <Line>
      <h1 class="overlord-name">overlord</h1>
      {o && <Status s={o} full />}
      {o && (
        <span class="facts">
          {agents.length > 1 && r ? (
            <span class="roster" title="the overlord's agents: pick one to make it the overlord">
              {agents.map((a) =>
                a.active ? (
                  <span class="agent-chip on">{a.label}</span>
                ) : (
                  <button
                    type="button"
                    class="agent-chip"
                    disabled={busy || r.viewOnly}
                    title={`switch the overlord to ${a.label}`}
                    onClick={() =>
                      void r.run(`switching to ${a.label}…`, [
                        { op: "overlord.switch", args: { agent: a.agent } },
                      ])
                    }
                  >
                    {a.label}
                  </button>
                ),
              )}
              {r.viewOnly && <ViewOnly />}
            </span>
          ) : (
            <span class="dim">{active?.label ?? store.agentLabel(o.agent)}</span>
          )}
          {o.model && <span class="dim">{o.model}</span>}
        </span>
      )}
      {r && (
        <span class="line-note">
          <RunnerNote r={r} />
        </span>
      )}
      <span class="line-end">
        <Conn store={store} />
        {o && <More nav={nav} of={{ kind: "overlord", o }} label="overlord actions" />}
        <button
          type="button"
          class="icon-button"
          aria-label="close the overlord"
          title={`close${keys ? ` (${keys})` : ""}`}
          onClick={() => nav.closeOverlord()}
        >
          <Icon d={ICON.close} size={16} />
        </button>
      </span>
    </Line>
  );
}
