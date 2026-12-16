// The phone app's page (app.html, built into dist-app/ by `cargo xtask
// web build --app`). The same store, list, forms and session buttons as
// the local page, over `RemoteTransport` to the app's engine: live panes
// as streams over the bridge (with the input dock), the read-only
// transcript, no local-only screens, and the app's own pairing and
// status screens. It has no network of its own.

import { effect, signal } from "@preact/signals";
import { render } from "preact";
import { FormHost } from "./components/FormHost";
import { Icon, ICON } from "./components/icons";
import { Toast } from "./components/Toast";
import { ViewOnly } from "./components/ViewOnly";
import { tick } from "./components/time";
import type { PhoneExtras } from "./components/Pane";
import {
  canDictate,
  canHaptic,
  connWords,
  debugBuild,
  keyboardUp,
  Phone,
  screen,
  viewportVars,
  waitingWords,
} from "./phone";
import { wirePhone } from "./phoneApp";
import { type BridgeHost, findBridge, type RemoteTransport } from "./remote";
import { followHash, parse, route } from "./route";
import { parseMode } from "./term/inputMode";
import { listView, Store } from "./store";
import { Reporter } from "./ui";
import { type EmptyWhy, List, open as openForm } from "./views/List";
import { Overlord } from "./views/Overlord";
import { ConnDot, ConnLine, ConnStrip, Empty, Pairing, StatusScreen } from "./views/Phone";
import { OverlordBody, SessionBody } from "./views/phonePanes";
import { NavBar, Session } from "./views/Session";
import robot from "./assets/robot.png";
import "./app.css";
import "./phone.css";

function safeStorage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

const store = new Store(safeStorage(), { defaultView: true });
const phone = new Phone();
// The shell's back swipe from the screen's left edge (it wins over the
// terminal's touches): back to the list, as an inner screen's back link.
phone.onBack = () => {
  if (location.hash !== "" && location.hash !== "#/") location.hash = "#/";
};
/** The status screen (`#/status`): the phone's own, not a route the daemon knows. */
const statusOpen = signal(location.hash === "#/status");

route.value = parse(location.hash);
followHash();
window.addEventListener("hashchange", () => {
  statusOpen.value = location.hash === "#/status";
});
tick();

// The app over the part of the screen the keyboard leaves.
const vv = window.visualViewport;
if (vv) {
  const fit = () => {
    for (const [k, v] of Object.entries(viewportVars(vv))) {
      document.documentElement.style.setProperty(k, v);
    }
    document.documentElement.classList.toggle("kb-up", keyboardUp(window.innerHeight, vv.height));
  };
  vv.addEventListener("resize", fit);
  vv.addEventListener("scroll", fit);
  fit();
}

const reporter = new Reporter((args) => {
  transport?.request("page.report", args).catch(() => {});
});

/** What this page shows, to the daemon (only what changed). */
function report(): void {
  const shown = {
    route: route.value,
    view: listView(store.view.value),
    visible: document.visibilityState === "visible",
    form: store.form.value?.kind ?? null,
  };
  if (store.conn.peek() === "open") reporter.shown(shown);
}

const bridge = findBridge(window as unknown as BridgeHost);
const transport: RemoteTransport | null = bridge
  ? wirePhone({
      store,
      phone,
      bridge,
      go: (h) => {
        location.hash = h;
      },
      onHello: () => {
        reporter.reset();
        report();
      },
    })
  : null;
if (!transport) store.conn.value = "closed";
// The shell's settings (a debug build mirrors panes' text for UI tests).
transport?.send({ app: "settings" });

effect(report);
document.addEventListener("visibilitychange", report);
for (const ev of ["pointerdown", "keydown"] as const) {
  document.addEventListener(ev, () => reporter.input(), { capture: true, passive: true });
}

/** The overlord's button in the header, marked when it waits for you. */
function OverlordLink() {
  const o = store.snapshot.value?.overlord;
  const waits = o?.status === "waiting_input";
  return (
    <a
      class={`overlord-link${waits ? " attention" : ""}`}
      href="#/overlord"
      title={waits ? "the overlord waits for you" : "the overlord"}
    >
      overlord
    </a>
  );
}

/** The list with no rows: none yet, none that match, or no computer yet. */
function ListEmpty({ why }: { why: EmptyWhy }) {
  if (why === "nomatch") {
    const q = store.view.value.search;
    return (
      <Empty
        title="Nothing matches"
        line={`“${q}”`}
        action={
          <button type="button" class="ghost" onClick={() => store.setView({ search: "" })}>
            Clear filter
          </button>
        }
      />
    );
  }
  if (why === "none") {
    return <Empty robot title="No sessions yet" line="Tap + to describe one to the overlord." />;
  }
  return <Empty robot title="Waiting for your computer" line={connWords(phone.conn.value)} />;
}

/** What waits in the outbox (a described new session): one line each, with Cancel. */
function Waiting({ cancel }: { cancel: (id: string) => void }) {
  const items = phone.outbox.value;
  if (items.length === 0) return null;
  return (
    <ul class="waiting">
      {items.map((i) => (
        <li key={i.id} class={`waiting-line${i.state === "failed" ? " failed" : ""}`}>
          <span class="waiting-text">{waitingWords(i)}</span>
          <button type="button" class="dim" onClick={() => cancel(i.id)}>
            {i.state === "failed" || i.state === "interrupted" ? "Dismiss" : "Cancel"}
          </button>
        </li>
      ))}
    </ul>
  );
}

function App({ t }: { t: RemoteTransport }) {
  const send = (m: Parameters<RemoteTransport["send"]>[0]) => t.send(m);
  const extras: PhoneExtras = {
    paste: () => t.paste(),
    copy: (text) => t.copy(text),
    debug: debugBuild(phone.settings.value),
    inputMode: parseMode(phone.settings.value?.input_mode),
    keepInputMode: (m) => send({ app: "settings", input_mode: m }),
    haptic: canHaptic(phone.settings.value) ? (kind) => t.haptic(kind) : null,
    dictate: canDictate(phone.settings.value)
      ? {
          state: phone.dictation.value,
          voice: phone.voice.value,
          start: () => t.dictate("start"),
          stop: () => t.dictate("stop"),
          cancel: () => t.dictate("cancel"),
          clear: () => {
            phone.dictation.value = null;
          },
          warm: () => t.dictate("warm"),
        }
      : null,
  };
  const sc = screen(phone.conn.value, phone.pairing.value);
  if (sc === "starting") {
    return (
      <div class="app">
        <section class="pair starting">
          <img class="pair-robot" src={robot} alt="" width={112} height={112} />
          <p class="hint">starting…</p>
        </section>
      </div>
    );
  }
  if (sc === "pair") {
    return (
      <div class="app">
        <Pairing phone={phone} send={send} />
      </div>
    );
  }
  const r = route.value;
  const status = statusOpen.value;
  const snap = store.snapshot.value;
  const cancel = (id: string) => send({ app: "cancel", request: id });
  // An inner screen's bar: the connection as a dot (and its words in a
  // strip while it isn't live).
  const dot = (
    <>
      <ConnDot phone={phone} />
      <ConnStrip phone={phone} />
    </>
  );
  return (
    <div class={`app at-${status ? "status" : r.kind}`}>
      <header class="bar">
        <a class="brand" href="#/">
          rlord
        </a>
        <ConnLine phone={phone} />
        {store.error.value && store.conn.value === "open" && (
          <span class="err">{store.error.value}</span>
        )}
        <OverlordLink />
        {!store.input.value && <ViewOnly />}
        <button
          type="button"
          class="new-button"
          aria-label="New session"
          title="describe it; the overlord sets it up"
          disabled={!store.input.value}
          onClick={() => openForm(store, "describe")}
        >
          <Icon d={ICON.plus} size={20} />
        </button>
        <a class="menu-link" href="#/status" aria-label="this phone">
          <Icon d={ICON.gear} size={22} />
        </a>
      </header>
      <FormHost store={store} />
      <Toast store={store} />
      <div class="body">
        <aside class="side">
          <List
            store={store}
            route={r}
            caps={t.caps}
            oneNew
            hideNew
            compact
            empty={(why) => <ListEmpty why={why} />}
            waiting={<Waiting cancel={cancel} />}
          />
        </aside>
        <main class="main">
          {status ? (
            <StatusScreen phone={phone} send={send} trail={dot} />
          ) : r.kind === "list" ? (
            <p class="hint">Pick the overlord or a session.</p>
          ) : r.kind === "overlord" ? (
            snap ? (
              <Overlord
                store={store}
                trail={dot}
                none={
                  <Empty
                    robot
                    title="No overlord yet"
                    line="Run rlord in a terminal to set one up."
                  />
                }
                body={(o, details) => (
                  <OverlordBody store={store} t={t} o={o} details={details} extras={extras} />
                )}
              />
            ) : (
              <section class="view">
                <NavBar title="overlord" trail={dot} />
                <Empty robot title="Waiting for your computer" line={connWords(phone.conn.value)} />
              </section>
            )
          ) : (
            <Session
              key={r.id}
              store={store}
              id={r.id}
              compact
              trail={
                <>
                  {dot}
                  <OverlordLink />
                </>
              }
              body={(s, act, details) => (
                <SessionBody
                  store={store}
                  t={t}
                  s={s}
                  act={act}
                  details={details}
                  extras={extras}
                />
              )}
            />
          )}
        </main>
      </div>
    </div>
  );
}

const root = document.getElementById("app");
if (root) {
  render(
    transport ? (
      <App t={transport} />
    ) : (
      <section class="pair starting">
        <img class="pair-robot" src={robot} alt="" width={112} height={112} />
        <p class="hint">This page runs inside the rlord app.</p>
      </section>
    ),
    root,
  );
}
