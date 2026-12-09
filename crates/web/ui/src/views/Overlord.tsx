// The phone's overlord (`#/overlord`): its bar, then what the entry puts
// below it (views/phonePanes.tsx). The desktop page shows the overlord as
// a modal instead (desktop/OverlordModal.tsx).

import type { ComponentChildren } from "preact";
import { useState } from "preact/hooks";
import { OverlordDetails, useRunner } from "../components/Actions";
import { Status, Work } from "../components/Status";
import type { Overlord as OverlordRow } from "../proto";
import type { Store } from "../store";
import { NavBar } from "./Session";

/** Start the overlord (`overlord.ensure`), saying how it went. */
export function StartOverlord({ store }: { store: Store }) {
  const [starting, setStarting] = useState<string | null>(null);
  const start = () => {
    setStarting("starting…");
    store
      .request("overlord.ensure")
      .then(() => setStarting(null))
      .catch((e: unknown) => setStarting(e instanceof Error ? e.message : String(e)));
  };
  return (
    <>
      <button type="button" class="tinted" onClick={start} disabled={starting === "starting…"}>
        Start it
      </button>
      {starting && <p class="dim">{starting}</p>}
    </>
  );
}

export function Overlord({
  store,
  body,
  trail,
  none,
}: {
  store: Store;
  /**
   * Below the bar: the pane and the transcript. `details`: the buttons
   * and agents, for it to place.
   */
  body: (o: OverlordRow, details: ComponentChildren) => ComponentChildren;
  /** The bar ends with this. */
  trail?: ComponentChildren;
  /** The body when there is no overlord yet. */
  none?: ComponentChildren;
}) {
  const o = store.snapshot.value?.overlord ?? null;
  const r = useRunner(store);
  if (!store.snapshot.value) return <p class="hint">loading…</p>;
  if (!o) {
    return (
      <section class="view">
        <NavBar title="overlord" trail={trail} />
        {none ?? <p class="hint">No overlord yet: run rlord in a terminal to set one up.</p>}
      </section>
    );
  }
  const active = o.overlords.find((a) => a.active);
  const sub = (
    <>
      <Status s={o} full />
      <span class="dim">{active?.label ?? o.agent}</span>
      {o.model && <span class="dim">{o.model}</span>}
    </>
  );
  const details = (
    <div class="details">
      <Work s={o} />
      <OverlordDetails o={o} r={r} />
    </div>
  );
  return (
    <section class="view">
      <NavBar title="overlord" sub={sub} trail={trail} />
      {body(o, details)}
    </section>
  );
}
