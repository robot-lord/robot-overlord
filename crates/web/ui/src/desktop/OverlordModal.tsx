// The overlord as a modal over whatever is shown (`#/overlord`), as the
// TUI's overlay (crates/tui/src/overlay.rs): the overlord is its own
// overarching session, not tied to the session under it. Centred and
// large (the TUI's popup is 90% by 85% of the screen), over a dimmed
// list and session; a narrow window it fills. The session under it keeps
// its pane and its size. The overlord key or the back key (the overlay's
// two), the close button, or a click on the backdrop close it. The page
// then holds two panes; each is its own pane socket and its own slot in
// nav.ts, and Control treats them as the two panes they are (on the
// Mac app's remote page, two streams of the device's link).

import { useRef } from "preact/hooks";
import { useRunner } from "../components/Actions";
import type { LinkFor } from "../paneLink";
import type { Store } from "../store";
import { OverlordPane } from "../views/panes";
import { FindBar } from "./Find";
import { OverlordLine } from "./Line";
import type { Nav } from "./nav";

export function OverlordModal({ store, nav, links }: { store: Store; nav: Nav; links: LinkFor }) {
  const o = store.snapshot.value?.overlord ?? null;
  const r = useRunner(store);
  // A click on the backdrop closes it, but not the end of a drag that began
  // in the pane (a selection let go outside it).
  const down = useRef(false);
  return (
    <div
      class="overlord-back"
      onPointerDown={(e) => {
        down.current = e.target === e.currentTarget;
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget && down.current) nav.closeOverlord();
        down.current = false;
      }}
    >
      <section class="overlord-modal" role="dialog" aria-modal="true" aria-label="the overlord">
        {o ? (
          <>
            <OverlordLine o={o} r={r} nav={nav} store={store} />
            <OverlordPane store={store} o={o} links={links} nav={nav} slot="overlord" />
            {nav.find.value === "overlord" && <FindBar nav={nav} slot="overlord" />}
          </>
        ) : (
          <>
            <OverlordLine o={null} r={null} nav={nav} store={store} />
            <p class="hint">
              {store.snapshot.value
                ? "No overlord yet: run rlord in a terminal to set one up."
                : "loading…"}
            </p>
          </>
        )}
      </section>
    </div>
  );
}
