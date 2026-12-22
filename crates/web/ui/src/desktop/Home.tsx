// The main area with nothing open (round 2 of docs/working/web-desktop.md):
// what is waiting on you, and the keys that get you anywhere from here;
// round 4: notifications (off until the user turns them on, here or in the
// switcher) and the keys the browser keeps.

import { ago, lastUpdate, now } from "../components/time";
import { Status } from "../components/Status";
import type { Row } from "../proto";
import { href } from "../route";
import type { Store } from "../store";
import type { Keymap, ListAction, PageAction } from "./keymap";
import type { Nav } from "./nav";
import { waitRank } from "./switch";

/** At most this many of each kind. */
const SHOW = 8;

function Waiting({ title, rows, store }: { title: string; rows: Row[]; store: Store }) {
  if (rows.length === 0) return null;
  const at = now.value;
  return (
    <section>
      <h3>{title}</h3>
      <ul class="home-rows">
        {rows.slice(0, SHOW).map((r) => (
          <li key={r.id}>
            <a href={href({ kind: "session", id: r.id })}>
              <Status s={r} at={at} />
              <span class="name">{r.name}</span>
              <span class="dim">{store.agentLabel(r.agent)}</span>
              <span class="dim when">{ago(lastUpdate(r), at)}</span>
            </a>
          </li>
        ))}
      </ul>
      {rows.length > SHOW && <p class="dim small">and {rows.length - SHOW} more</p>}
    </section>
  );
}

/**
 * This page: notifications, and the keys the browser keeps (round 4). In
 * the Mac app only the notifications' switch, in the app's words: the app
 * keeps no browser keys, and its notifications are macOS's.
 */
function Calls({ nav }: { nav: Nav }) {
  const a = nav.alerts;
  const on = a.notifyOn.value;
  const denied = a.permission.value === "denied";
  if (a.inApp) {
    return (
      <section class="calls">
        <p>
          <button type="button" class="notify" onClick={() => void nav.toggleNotify()}>
            {on ? "Notifications on: turn off" : "Notify me when a session needs you"}
          </button>{" "}
          <span class="dim">
            {denied
              ? "macOS blocks them: allow rlord in System Settings, Notifications."
              : on
                ? "While the window is closed or behind another, once per session that starts needing you."
                : "Off unless you turn them on."}
          </span>
        </p>
      </section>
    );
  }
  return (
    <section class="calls">
      <h2>This page</h2>
      <p>
        {a.permission.value === null ? (
          <span class="dim">This browser has no notifications.</span>
        ) : (
          <>
            <button type="button" class="notify" onClick={() => void nav.toggleNotify()}>
              {on ? "Notifications on: turn off" : "Notify me when a session needs you"}
            </button>{" "}
            <span class="dim">
              {denied
                ? "The browser blocks them for this page: allow them in its site settings."
                : on
                  ? "While the page is away, once per session that starts needing you."
                  : "Off unless you turn them on."}
            </span>
          </>
        )}
      </p>
      <p class="dim kept">
        {a.keptLine.value}{" "}
        {a.lockable && !a.locked.value && (
          <button type="button" class="lock-keys" onClick={() => void nav.toggleKeys()}>
            Keys to the agent
          </button>
        )}
      </p>
    </section>
  );
}

/** The keys worth knowing first, from the user's own bindings. */
function keyLines(km: Keymap): { keys: string; does: string }[] {
  const page = (a: PageAction) => km.page.find((b) => b.action === a)?.label;
  const list = (a: ListAction) => km.list.find((b) => b.action === a)?.label;
  const lines: [string | undefined, string][] = [
    [page("switcher"), "the switcher: type a session's name, Enter"],
    [page("needs"), "the next session waiting on you"],
    [page("previous"), "back to the session you were in"],
    [page("overlord"), "the overlord, over anything (again: close)"],
    [page("back"), "back to the list, from anywhere"],
    [list("filter"), "filter the list"],
    [list("new"), "new session"],
    ["b", "hide or show the list"],
    [list("help"), "every key"],
  ];
  return lines
    .filter((l): l is [string, string] => Boolean(l[0]))
    .map(([keys, does]) => ({ keys, does }));
}

/**
 * A newer rlord is out (the daemon's check, as the terminal's bars say
 * it), and in the Mac app, a shell older than this page needs. The app
 * updates with rlord when `rlord app install` put it there, or with
 * Homebrew's cask.
 */
function Updates({ nav }: { nav: Nav }) {
  const u = nav.update.value;
  const old = nav.alerts.appTooOld.value;
  if (!u && !old) return null;
  return (
    <section class="updates">
      {u && (
        <p>
          rlord {u.version} is out: <code>{u.command}</code>
        </p>
      )}
      {old && (
        <p>
          This app is older than this page needs: update it with <code>rlord app install</code> (or{" "}
          <code>brew upgrade --cask rlord-app</code>), then open it again.
        </p>
      )}
    </section>
  );
}

export function Home({ store, nav }: { store: Store; nav: Nav }) {
  const snap = store.snapshot.value;
  const km = nav.keys.value;
  if (!snap)
    return <p class="hint">{store.conn.value === "open" ? "loading…" : "waiting for rlord…"}</p>;
  const needs = snap.rows.filter((r) => waitRank(r) === 0);
  const turn = snap.rows.filter((r) => waitRank(r) === 1);
  return (
    <section class="home">
      <h2>Waiting on you</h2>
      {needs.length + turn.length === 0 && <p class="dim">Nothing is waiting on you.</p>}
      <Waiting title="Needs you" rows={needs} store={store} />
      <Waiting title="Your turn" rows={turn} store={store} />
      <Updates nav={nav} />
      <Calls nav={nav} />
      {km && (
        <section>
          <h2>Keys</h2>
          <table class="keys">
            <tbody>
              {keyLines(km).map((l) => (
                <tr>
                  <td>
                    <kbd>{l.keys}</kbd>
                  </td>
                  <td>{l.does}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      )}
    </section>
  );
}
