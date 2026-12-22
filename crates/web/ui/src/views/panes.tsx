// The desktop page's bodies for the overlord and session views: their live
// panes, or Start / Resume when not running. The link comes from the
// entry (`LinkFor`): the local pane socket (main.tsx's `localLinks`) or a
// stream over a paired device's bridge (macApp.tsx), so neither bundle
// carries the other's.

import { useMemo } from "preact/hooks";
import { ResumeButton, type Runner, RunnerNote } from "../components/Actions";
import { Pane, type PaneApi } from "../components/Pane";
import type { LinkFor, MakeLink } from "../paneLink";
import type { Overlord, SessionBase } from "../proto";
import type { Store } from "../store";
import type { Nav, Slot } from "../desktop/nav";
import { StartOverlord } from "./Overlord";

/** One link maker per target, kept while the target is. */
function useLink(links: LinkFor, target: string): MakeLink {
  return useMemo<MakeLink>(() => links(target), [links, target]);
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
  links,
  nav,
  slot = "main",
}: {
  store: Store;
  o: Overlord;
  links: LinkFor;
  nav: Nav;
  /** Its modal over the page (`#/overlord`, the `overlord` slot). */
  slot?: Slot;
}) {
  const makeLink = useLink(links, "overlord");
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
  links,
  nav,
}: {
  store: Store;
  s: SessionBase;
  act: Runner;
  links: LinkFor;
  nav: Nav;
}) {
  const makeLink = useLink(links, s.id);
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
