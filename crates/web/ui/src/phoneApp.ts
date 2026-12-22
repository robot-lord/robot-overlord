// The phone page's wiring, apart from drawing (app.tsx) so tests drive it
// by events: the bridge's transport feeds the store (the same as the
// local page's control socket does) and the phone's own state, and the
// overlord's UI commands run with a device's caps. The Mac app's remote
// page (macApp.tsx) is wired the same way, with its own caps.

import { runUi } from "./commands";
import { surfaceOf } from "./control";
import type { Phone } from "./phone";
import type { UiCmd } from "./proto";
import { type Bridge, RemoteTransport } from "./remote";
import type { Store } from "./store";
import type { Caps } from "./transport";

export interface Wiring {
  store: Store;
  phone: Phone;
  bridge: Bridge;
  /** Move to a hash route (in history). */
  go: (hash: string) => void;
  /** After each hello, once the store has the transport (report what is shown). */
  onHello?: () => void;
  firstId?: number;
  /** The transport's caps (default: the phone's). */
  caps?: Caps;
}

export function wirePhone(w: Wiring): RemoteTransport {
  const { store, phone } = w;
  const ui = (cmd: UiCmd) => runUi(cmd, store, t.caps, w.go);
  const t: RemoteTransport = new RemoteTransport(
    w.bridge,
    {
      state: (s) => {
        store.conn.value = s;
      },
      hello: (h) => {
        phone.hello.value = h;
        store.surface.value = surfaceOf(h);
        store.input.value = h.input !== false;
        store.connected(t);
        w.onHello?.();
        // A command meant for this phone while it was away.
        t.request<UiCmd | null>("page.pending")
          .then((c) => c && ui(c))
          .catch(() => {});
      },
      changed: (rev) => store.changed(rev),
      input: (on) => {
        store.input.value = on;
      },
      ui: (cmd) => {
        ui(cmd);
        // "Got it": the daemon won't hand it to another screen.
        t.request("page.report", {}).catch(() => {});
      },
      app: (ev) => {
        phone.apply(ev);
        // (The forms and the list read it from the store.)
        if (ev.event === "outbox") store.outbox.value = ev.items;
      },
    },
    w.firstId,
    w.caps,
  );
  return t;
}
