// The desktop page's tree and the wiring both of its entries share: the
// local page (main.tsx: the token, the control socket, the pane socket)
// and the Mac app's remote page (macApp.tsx: a paired device's bridge to
// its engine). Wide screens show the list as a sidebar (resizable,
// hideable) beside the pane, which takes the rest under one slim line;
// narrow ones one at a time. The overlord (`#/overlord`) is a modal over
// whatever is shown.
//
// Nothing here names a transport or a pane link: the entry hands over
// its `Caps` and its `LinkFor`, and views ask those.

import { effect } from "@preact/signals";
import type { ComponentChildren } from "preact";
import { FormHost } from "../components/FormHost";
import { LocalForms } from "../components/LocalForms";
import { Toast } from "../components/Toast";
import { ViewOnly } from "../components/ViewOnly";
import { Waiting } from "../components/Waiting";
import { tick } from "../components/time";
import { runUi } from "../commands";
import type { LinkFor } from "../paneLink";
import type { UiCmd } from "../proto";
import { followHash, href, parse, route } from "../route";
import { listView, Store } from "../store";
import { type Caps, menu } from "../transport";
import { Reporter } from "../ui";
import { List, open as openForm } from "../views/List";
import { SessionPane } from "../views/panes";
import { Session } from "../views/Session";
import { Ask } from "./Ask";
import { Details } from "./Details";
import { FindBar } from "./Find";
import { Help } from "./Help";
import { Home } from "./Home";
import { SessionLine } from "./Line";
import { pageTokens } from "./look";
import { Menu } from "./Menu";
import { Nav } from "./nav";
import { OverlordModal } from "./OverlordModal";
import { RenameGroup } from "./RenameGroup";
import { findShell, PLACE_KEY, placeToRestore, type Shell } from "./shell";
import { Grip, HideSide } from "./Side";
import { Switcher } from "./Switcher";
import "../app.css";
import "./desktop.css";

function safeStorage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/** One desktop page: its store, keys and layout, and the Mac app's shell when there is one. */
export interface Desktop {
  readonly storage: Storage | null;
  readonly store: Store;
  readonly shell: Shell | null;
  readonly nav: Nav;
  readonly caps: Caps;
}

/**
 * The page's state, before any route: the store, the shell (the Mac
 * app's: notifications, the Dock's badge, the agent's copies), the keys
 * and the layout, and rlord's theme on the whole page.
 */
export function desktop(caps: Caps): Desktop {
  const storage = safeStorage();
  const store = new Store(storage, { defaultView: true });
  const shell = findShell();
  const nav = new Nav(store, storage, shell, caps);
  nav.install();
  // The sidebar's width, as a CSS variable (a CSSOM write: no inline style).
  effect(() => {
    document.documentElement.style.setProperty("--side-w", `${nav.side.value.width}px`);
  });
  // The whole page in rlord's theme (look.ts `pageTokens`): its colour
  // tokens on :root, CSSOM writes as --side-w's; the app window's title
  // bar takes the page's background (`theme-color`).
  effect(() => {
    const v = nav.colors.value;
    if (!v) return;
    const root = document.documentElement.style;
    for (const [k, val] of pageTokens(v)) root.setProperty(k, val);
    const bg = v.page?.bg;
    if (bg) document.querySelector('meta[name="theme-color"]')?.setAttribute("content", bg);
  });
  return { storage, store, shell, nav, caps };
}

/**
 * The route from the address (after the local page took its token out
 * of it), and in the Mac app the place it was at (its own storage; a
 * browser tab keeps its address).
 */
export function routes(d: Desktop): void {
  const { shell, storage, nav } = d;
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
}

/** Carry out an overlord's UI command (`ui.ts` decides), with this page's caps. */
export function onUi(d: Desktop, cmd: UiCmd): void {
  runUi(cmd, d.store, d.caps, (h) => {
    location.hash = h;
  });
}

/**
 * What this page shows, to the daemon (only what changed), through
 * `send` (the entry's transport, once it has one); input counts as use.
 * `report` again on every hello: a new page id is told everything.
 */
export function reports(d: Desktop, send: (args: object) => void): { reset(): void } {
  const reporter = new Reporter((args) => send(args));
  const report = (): void => {
    // (Read first: the effect follows what it read. The connection isn't
    // followed: on connecting, hello reports everything.)
    const shown = {
      route: route.value,
      view: listView(d.store.view.value),
      visible: document.visibilityState === "visible",
      form: d.store.form.value?.kind ?? null,
    };
    if (d.store.conn.peek() === "open") reporter.shown(shown);
  };
  effect(report);
  document.addEventListener("visibilitychange", report);
  // The keys (rlord's own, from the daemon's config) are desktop/nav.ts's.
  for (const ev of ["pointerdown", "keydown", "wheel"] as const) {
    document.addEventListener(ev, () => reporter.input(), { capture: true, passive: true });
  }
  return {
    reset: () => {
      reporter.reset();
      report();
    },
  };
}

export function DesktopApp({
  d,
  links,
  conn,
  hint,
  cancel,
}: {
  d: Desktop;
  /** The panes' links (null: none can open; `hint` says why). */
  links: LinkFor | null;
  /** The header's connection line. */
  conn: ComponentChildren;
  /** What the main area says when there are no links. */
  hint?: string;
  /**
   * Cancel a request waiting in the device's outbox (`caps.pending`: the
   * Mac app's remote page); the list shows them under the overlord's row.
   */
  cancel?: (id: string) => void;
}) {
  const { store, nav, caps } = d;
  const r = route.value;
  // Under the overlord's modal: what it opened over (nav.ts `place`).
  const at = nav.place.value;
  const open = store.conn.value === "open";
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
      <FormHost store={store} local={(f) => <LocalForms store={store} form={f} caps={caps} />} />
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
      {links && r.kind === "overlord" && <OverlordModal store={store} nav={nav} links={links} />}
      <div class="body">
        <aside class="side">
          <header class="bar">
            <a class="brand" href="#/">
              rlord
            </a>
            {conn}
            {store.error.value && open && <span class="err">{store.error.value}</span>}
            {open && (
              <span class="menu">
                {menu(caps).map((m) =>
                  m === "devices" ? (
                    <DevicesButton store={store} />
                  ) : m === "setup" ? (
                    <>
                      <button
                        type="button"
                        class="dim"
                        disabled={!store.input.value}
                        onClick={() => openForm(store, m, caps)}
                      >
                        Code folder
                      </button>
                      {!store.input.value && <ViewOnly />}
                    </>
                  ) : (
                    <button type="button" class="dim" onClick={() => openForm(store, m, caps)}>
                      Keys
                    </button>
                  ),
                )}
              </span>
            )}
            <HideSide nav={nav} />
          </header>
          <List
            store={store}
            route={r}
            caps={caps}
            usageSwitch
            waiting={caps.pending && cancel ? <Waiting store={store} cancel={cancel} /> : undefined}
          />
        </aside>
        <Grip nav={nav} />
        <main
          class={
            at.kind === "session" && nav.details.value?.id === at.id ? "main with-details" : "main"
          }
        >
          {!links ? (
            <p class="hint">{hint}</p>
          ) : at.kind !== "session" ? (
            <Home store={store} nav={nav} />
          ) : (
            <Session
              key={at.id}
              store={store}
              id={at.id}
              line={(s, act) => <SessionLine s={s} act={act} nav={nav} store={store} />}
              body={(s, act) => (
                <SessionPane store={store} s={s} act={act} links={links} nav={nav} />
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
function DevicesButton({ store }: { store: Store }) {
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
