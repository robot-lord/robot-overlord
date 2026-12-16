// The local page (index.html, served by rlord-web): the token, the
// control socket (`LocalTransport`) and the pane socket (`localLinks`)
// under the desktop page's tree (desktop/App.tsx, shared with the Mac
// app's remote page, macApp.tsx).

import { render } from "preact";
import { LocalTransport, takeToken, wsUrl } from "./api";
import { surfaceOf } from "./control";
import { DesktopApp, desktop, onUi, reports, routes } from "./desktop/App";
import { Reauth } from "./desktop/shell";
import { localLinks } from "./localPanes";
import type { UiCmd } from "./proto";
import { LOCAL_CAPS } from "./transport";

const d = desktop(LOCAL_CAPS);
const { store, nav, shell, storage } = d;
let build: string | null = null;
let version = "";

const token = takeToken(location, storage, (u) => history.replaceState(null, "", u));
// A refused token or a plugin gone a while asks the Mac app's shell for a
// fresh link.
const reauth = shell ? new Reauth(shell) : null;
// (After the token: the fragment was `#t=…` until then.)
routes(d);

const report = reports(d, (args) => {
  if (control) control.request("page.report", args).catch(() => {});
});

const control = token
  ? new LocalTransport(wsUrl("/ws"), token, {
      state: (s) => {
        store.conn.value = s;
        reauth?.state(s);
      },
      hello: (h) => {
        // A page from another build reloads (the plugin was updated).
        if (build !== null && build !== h.build) location.reload();
        build = h.build ?? null;
        version = h.version;
        store.surface.value = surfaceOf(h);
        if (!control) return;
        store.connected(control);
        void nav.load();
        // A new page id: tell the daemon everything again, and take any
        // command that was meant for this page before it reconnected.
        report.reset();
        control
          .request<UiCmd | null>("page.pending")
          .then((c) => c && onUi(d, c))
          .catch(() => {});
      },
      changed: (rev) => store.changed(rev),
      ui: (cmd) => {
        onUi(d, cmd);
        // "Got it": the daemon won't hand it to another page.
        control?.request("page.report", {}).catch(() => {});
      },
    })
  : null;
if (!token) {
  store.conn.value = "no_token";
  reauth?.state("no_token");
}

const words: Record<string, string> = {
  connecting: "connecting…",
  open: "connected",
  closed: "disconnected, retrying…",
  unauthorized: "this link has expired: run `rlord web` again",
  no_token: "no token: open the link `rlord web` prints",
};

const links = token ? localLinks(store, token) : null;

function App() {
  const conn = store.conn.value;
  return (
    <DesktopApp
      d={d}
      links={links}
      hint={words.no_token ?? ""}
      conn={
        <span class={`conn conn-${conn}`} title={version ? `rlord-web ${version}` : undefined}>
          {words[conn]}
        </span>
      }
    />
  );
}

const root = document.getElementById("app");
if (root) render(<App />, root);
