// The overlord as a drawer over the open session (round 2 of
// docs/working/web-desktop.md; question 4): its own line and its pane,
// laid over the session's right side so the session's pane keeps its
// size. The overlord key opens and closes it, as the terminal's overlay.
// The page then holds two panes; each is its own pane socket and its own
// slot in nav.ts, and Control treats them as the two panes they are.

import type { Store } from "../store";
import { OverlordPane } from "../views/panes";
import { FindBar } from "./Find";
import { OverlordLine } from "./Line";
import type { Nav } from "./nav";

export function Drawer({ store, nav, token }: { store: Store; nav: Nav; token: string }) {
  const o = store.snapshot.value?.overlord ?? null;
  return (
    <aside class="drawer" aria-label="the overlord">
      {o ? (
        <>
          <OverlordLine o={o} r={null} nav={nav} store={store} drawer />
          <OverlordPane store={store} o={o} token={token} nav={nav} slot="drawer" />
          {nav.find.value === "drawer" && <FindBar nav={nav} slot="drawer" />}
        </>
      ) : (
        <p class="hint">
          {store.snapshot.value
            ? "No overlord yet: run rlord in a terminal to set one up."
            : "loading…"}
        </p>
      )}
    </aside>
  );
}
