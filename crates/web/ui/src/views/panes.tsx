// The local page's bodies for the overlord and session views: their live
// panes on the local pane socket (pane.ts), or Start / Resume when not
// running. Only main.tsx imports this, so the phone's bundle has no
// websocket.

import { useMemo } from "preact/hooks";
import { wsUrl } from "../api";
import { ResumeButton, type Runner, RunnerNote } from "../components/Actions";
import { Pane, type PaneApi } from "../components/Pane";
import { PaneSocket } from "../pane";
import type { MakeLink } from "../paneLink";
import type { Overlord, SessionBase } from "../proto";
import type { Store } from "../store";
import type { Nav, Slot } from "../desktop/nav";
import { HISTORY_LINES } from "../desktop/termx";
import { StartOverlord } from "./Overlord";

/** A pane socket for `target`, naming this page to the plugin (control). */
function useSocket(store: Store, target: string, token: string): MakeLink {
  return useMemo<MakeLink>(
    () => (screen, onState) =>
      new PaneSocket({
        url: wsUrl("/pane"),
        token,
        target,
        page: () => {
          const s = store.surface.peek();
          return s?.startsWith("page:") ? s.slice("page:".length) : null;
        },
        screen,
        onState,
        // The page keeps the pane's history (desktop/termx.ts).
        history: HISTORY_LINES,
      }),
    [store, target, token],
  );
}

/** The page's keys in a pane (desktop/nav.ts), for the pane in `slot`. */
function keys(nav: Nav, slot: Slot) {
  return {
    pageKey: (e: KeyboardEvent) => nav.paneKey(e),
    extend: nav.extendFor(slot),
    bind: (api: PaneApi | null, gone?: PaneApi) => nav.bindPane(slot, api, gone),
    onOpen: (api: PaneApi) => nav.paneOpened(slot, api),
  };
}

/** The overlord's pane; it follows a switch to another agent's overlord. */
export function OverlordPane({
  store,
  o,
  token,
  nav,
  slot = "main",
}: {
  store: Store;
  o: Overlord;
  token: string;
  nav: Nav;
  /** Its modal over the page (`#/overlord`, the `overlord` slot). */
  slot?: Slot;
}) {
  const makeLink = useSocket(store, "overlord", token);
  return (
    <Pane
      store={store}
      {...keys(nav, slot)}
      makeLink={makeLink}
      watch={`${o.id}:${o.status}`}
      expectId={o.id}
      notRunning={
        <>
          <p>The overlord isn't running.</p>
          <StartOverlord store={store} />
        </>
      }
    />
  );
}

/** A session's pane, or Resume. */
export function SessionPane({
  store,
  s,
  act,
  token,
  nav,
}: {
  store: Store;
  s: SessionBase;
  act: Runner;
  token: string;
  nav: Nav;
}) {
  const makeLink = useSocket(store, s.id, token);
  return (
    <Pane
      key={s.id}
      store={store}
      {...keys(nav, "main")}
      makeLink={makeLink}
      watch={`${s.status}:${s.tmux_session ?? ""}`}
      notRunning={
        <>
          <p>{s.archived_at ? "This session is archived." : "This session isn't running."}</p>
          <ResumeButton s={s} r={act} />
          <p>
            <RunnerNote r={act} />
          </p>
        </>
      }
    />
  );
}
