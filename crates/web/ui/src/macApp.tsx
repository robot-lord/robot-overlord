// The Mac app's remote page (mac.html, built into dist-mac/ by `cargo
// xtask web build --mac`): the desktop page (desktop/App.tsx) over a
// paired device's bridge to the app's engine, as the phone page is
// (`RemoteTransport`, `RemotePaneLink`), against a host at remote API 4
// (`MAC_API_MIN`). The app serves it from its bundle under the phone
// page's policy (`connect-src 'none'`): it has no network of its own.
// Before the list: the engine starting, pairing, or a host too old.

import { render } from "preact";
import { connWords, Phone, screen } from "./phone";
import { wirePhone } from "./phoneApp";
import { type BridgeHost, findBridge, type RemoteTransport } from "./remote";
import { RemotePaneLink } from "./remotePane";
import type { LinkFor } from "./paneLink";
import { DesktopApp, desktop, reports, routes } from "./desktop/App";
import { NoBridge, Pairing, Starting, TooOld } from "./desktop/Connect";
import { HISTORY_LINES } from "./desktop/termx";
import { MAC_API_MIN, MAC_REMOTE_CAPS } from "./transport";

const d = desktop(MAC_REMOTE_CAPS);
const { store, nav } = d;
const phone = new Phone();
routes(d);

const report = reports(d, (args) => {
  transport?.request("page.report", args).catch(() => {});
});

const bridge = findBridge(window as unknown as BridgeHost);
const transport: RemoteTransport | null = bridge
  ? wirePhone({
      store,
      phone,
      bridge,
      caps: MAC_REMOTE_CAPS,
      go: (h) => {
        location.hash = h;
      },
      onHello: () => {
        report.reset();
        void nav.load();
      },
    })
  : null;
if (!transport) store.conn.value = "closed";
// The shell's settings (the engine's bridge answers them in the app).
transport?.send({ app: "settings" });

/** Each pane a stream of the device's link. */
const links: LinkFor | null = transport
  ? (target) => (out, onState) =>
      new RemotePaneLink({
        bridge: transport,
        target,
        screen: out,
        onState,
        history: HISTORY_LINES,
      })
  : null;

/** Whether the host speaks the API this page needs (unknown until its hello). */
function hostApi(): number | null {
  const h = phone.hello.value;
  return h ? (h.api ?? 1) : null;
}

function App({ t }: { t: RemoteTransport }) {
  const send = (m: Parameters<RemoteTransport["send"]>[0]) => t.send(m);
  const sc = screen(phone.conn.value, phone.pairing.value);
  if (sc === "starting") return <Starting />;
  if (sc === "pair") return <Pairing phone={phone} send={send} />;
  const api = hostApi();
  if (api !== null && api < MAC_API_MIN) {
    return <TooOld host={phone.conn.value?.host ?? ""} api={api} />;
  }
  const conn = store.conn.value;
  return (
    <DesktopApp
      d={d}
      links={links}
      cancel={(request) => send({ app: "cancel", request })}
      conn={
        <span class={`conn conn-${conn}`} title={phone.hello.value?.version}>
          {connWords(phone.conn.value)}
        </span>
      }
    />
  );
}

const root = document.getElementById("app");
if (root) render(transport ? <App t={transport} /> : <NoBridge />, root);
