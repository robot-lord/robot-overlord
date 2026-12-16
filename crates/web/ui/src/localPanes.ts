// The local page's pane links: one pane socket per pane (pane.ts), named
// to the plugin as this page (control), with the pane's history asked
// for (desktop/termx.ts keeps it). Only main.tsx imports this, so no
// other bundle has the pane socket.

import { wsUrl } from "./api";
import { HISTORY_LINES } from "./desktop/termx";
import { PaneSocket } from "./pane";
import type { LinkFor } from "./paneLink";
import type { Store } from "./store";

export function localLinks(store: Store, token: string): LinkFor {
  return (target) => (screen, onState) =>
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
      history: HISTORY_LINES,
    });
}
