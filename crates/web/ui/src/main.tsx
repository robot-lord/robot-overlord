// The page: the token, the control socket, the store, and the routes.
// Wide screens show the list as a sidebar (resizable, hideable) beside the
// pane, which takes the rest under one slim line; narrow ones one at a
// time. The overlord (`#/overlord`) is a modal over whatever is shown.

import { effect } from "@preact/signals";
import { render } from "preact";
import { LocalTransport, takeToken, wsUrl } from "./api";
import { runUi } from "./commands";
import { FormHost } from "./components/FormHost";
import { LocalForms } from "./components/LocalForms";
import { Toast } from "./components/Toast";
import { tick } from "./components/time";
import type { UiCmd } from "./proto";
import { followHash, href, parse, route } from "./route";
import { listView, Store } from "./store";
import { surfaceOf } from "./control";
import { LOCAL_CAPS, menu } from "./transport";
import { Reporter } from "./ui";
import { List, open as openForm } from "./views/List";
import { SessionPane } from "./views/panes";
import { Session } from "./views/Session";
import { Ask } from "./desktop/Ask";
import { Details } from "./desktop/Details";
import { FindBar } from "./desktop/Find";
import { Help } from "./desktop/Help";
import { pageTokens } from "./desktop/look";
import { Home } from "./desktop/Home";
import { SessionLine } from "./desktop/Line";
import { Menu } from "./desktop/Menu";
import { Nav } from "./desktop/nav";
import { OverlordModal } from "./desktop/OverlordModal";
import { RenameGroup } from "./desktop/RenameGroup";
import { findShell, PLACE_KEY, placeToRestore, Reauth } from "./desktop/shell";
import { Grip, HideSide } from "./desktop/Side";
import { Switcher } from "./desktop/Switcher";
import "./app.css";
import "./desktop/desktop.css";

function safeStorage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

const storage = safeStorage();
const store = new Store(storage, { defaultView: true });
// In the Mac app: its shell (desktop/shell.ts) takes the notifications,
// the Dock's badge, the agent's copies, and a fresh link when this one
// stops working.
const shell = findShell();
const nav = new Nav(store, storage, shell);
nav.install();
// The sidebar's width, as a CSS variable (a CSSOM write: no inline style).
effect(() => {
  document.documentElement.style.setProperty("--side-w", `${nav.side.value.width}px`);
});
// The whole page in rlord's theme (look.ts `pageTokens`): its colour
// tokens on :root, CSSOM writes as --side-w's; the app window's title bar
// takes the page's background (`theme-color`).
effect(() => {
  const v = nav.colors.value;
  if (!v) return;
  const root = document.documentElement.style;
  for (const [k, val] of pageTokens(v)) root.setProperty(k, val);
  const bg = v.page?.bg;
  if (bg) document.querySelector('meta[name="theme-color"]')?.setAttribute("content", bg);
});
let build: string | null = null;
let version = "";

const token = takeToken(location, storage, (u) => history.replaceState(null, "", u));
// A refused token or a plugin gone a while asks the shell for a fresh link.
const reauth = shell ? new Reauth(shell) : null;
// (After the token: the fragment was `#t=…` until then.) The app's window
// opens where it was (its own storage; a browser tab keeps its address).
if (shell) {
  let kept: string | null = null;
  try {
    kept = storage?.getItem(PLACE_KEY) ?? null;
  } catch {
    // Storage off: the list.
  }
  const to = placeToRestore(location.hash, kept);
  if (to) history.replaceState(null, "", to);
}
route.value = parse(location.hash);
followHash();
if (shell) {
  effect(() => {
    const at = href(nav.place.value);
    try {
      storage?.setItem(PLACE_KEY, at);
    } catch {
      // Storage off: not kept.
    }
  });
}
tick();

/** Carry out an overlord's UI command (`ui.ts` decides). */
function onUi(cmd: UiCmd): void {
  runUi(cmd, store, LOCAL_CAPS, (h) => {
    location.hash = h;
  });
}

const reporter = new Reporter((args) => {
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
        reporter.reset();
        report();
        control
          .request<UiCmd | null>("page.pending")
          .then((c) => c && onUi(c))
          .catch(() => {});
      },
      changed: (rev) => store.changed(rev),
      ui: (cmd) => {
        onUi(cmd);
        // "Got it": the daemon won't hand it to another page.
        control?.request("page.report", {}).catch(() => {});
      },
    })
  : null;
if (!token) {
  store.conn.value = "no_token";
  reauth?.state("no_token");
}

/** What this page shows, to the daemon (only what changed). */
function report(): void {
  // (Read first: the effect follows what it read. The connection isn't
  // followed: on connecting, hello reports everything.)
  const shown = {
    route: route.value,
    view: listView(store.view.value),
    visible: document.visibilityState === "visible",
    form: store.form.value?.kind ?? null,
  };
  if (store.conn.peek() === "open") reporter.shown(shown);
}
effect(report);
document.addEventListener("visibilitychange", report);
// The keys (rlord's own, from the daemon's config) are desktop/nav.ts's.
for (const ev of ["pointerdown", "keydown", "wheel"] as const) {
  document.addEventListener(ev, () => reporter.input(), { capture: true, passive: true });
}

const words: Record<string, string> = {
  connecting: "connecting…",
  open: "connected",
  closed: "disconnected, retrying…",
  unauthorized: "this link has expired: run `rlord web` again",
  no_token: "no token: open the link `rlord web` prints",
};

const caps = control?.caps ?? LOCAL_CAPS;

function App() {
  const r = route.value;
  // Under the overlord's modal: what it opened over (nav.ts `place`).
  const at = nav.place.value;
  const conn = store.conn.value;
  const side = nav.side.value;
  const cls = [
    "app",
    `at-${at.kind}`,
    r.kind === "overlord" ? "overlord-open" : "",
    side.hidden ? "side-hidden" : "",
    side.hidden && nav.peek.value ? "side-peek" : "",
    side.dense ? "dense" : "",
  ]
    .filter(Boolean)
    .join(" ");
  return (
    <div class={cls}>
      <FormHost store={store} local={(f) => <LocalForms store={store} form={f} />} />
      {nav.help.value && (
        <Help
          keys={nav.keys.value}
          kept={nav.alerts.keptLine.value}
          close={() => nav.closeHelp()}
        />
      )}
      {nav.ask.value && (
        <Ask q={nav.ask.value} yes={() => nav.confirmAsk()} no={() => nav.cancelAsk()} />
      )}
      {nav.switcher.value && <Switcher nav={nav} store={store} />}
      {nav.menu.value && <Menu at={nav.menu.value} nav={nav} store={store} />}
      {nav.renaming.value !== null && (
        <RenameGroup key={nav.renaming.value} nav={nav} store={store} from={nav.renaming.value} />
      )}
      <Toast store={store} />
      {token && r.kind === "overlord" && <OverlordModal store={store} nav={nav} token={token} />}
      <div class="body">
        <aside class="side">
          <header class="bar">
            <a class="brand" href="#/">
              rlord
            </a>
            <span class={`conn conn-${conn}`} title={version ? `rlord-web ${version}` : undefined}>
              {words[conn]}
            </span>
            {store.error.value && conn === "open" && <span class="err">{store.error.value}</span>}
            {conn === "open" && (
              <span class="menu">
                {menu(caps).map((m) =>
                  m === "devices" ? (
                    <DevicesButton />
                  ) : (
                    <button type="button" class="dim" onClick={() => openForm(store, m)}>
                      {m === "setup" ? "Code folder" : "Keys"}
                    </button>
                  ),
                )}
              </span>
            )}
            <HideSide nav={nav} />
          </header>
          <List store={store} route={r} caps={caps} usageSwitch />
        </aside>
        <Grip nav={nav} />
        <main class="main">
          {!token ? (
            <p class="hint">{words.no_token}</p>
          ) : at.kind !== "session" ? (
            <Home store={store} nav={nav} />
          ) : (
            <Session
              key={at.id}
              store={store}
              id={at.id}
              line={(s, act) => <SessionLine s={s} act={act} nav={nav} store={store} />}
              body={(s, act) => (
                <SessionPane store={store} s={s} act={act} token={token} nav={nav} />
              )}
            />
          )}
          {nav.find.value === "main" && <FindBar key="main" nav={nav} slot="main" />}
          {at.kind === "session" && nav.details.value?.id === at.id && (
            <Details store={store} nav={nav} at={nav.details.value} />
          )}
        </main>
      </div>
    </div>
  );
}

/** "Devices" (remote access), marked while a device waits for the user. */
function DevicesButton() {
  const relay = store.snapshot.value?.relay;
  const waiting = relay?.pending ?? null;
  return (
    <button
      type="button"
      class={waiting ? "attention" : "dim"}
      title={waiting ? `"${waiting.name}" wants to pair` : "remote access: paired devices"}
      onClick={() => openForm(store, "devices")}
    >
      Devices{waiting ? " •" : ""}
    </button>
  );
}

const root = document.getElementById("app");
if (root) render(<App />, root);
