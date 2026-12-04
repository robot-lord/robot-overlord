// The main area with nothing open (round 2 of docs/working/web-desktop.md):
// what is waiting on you, and the keys that get you anywhere from here.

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

/** The keys worth knowing first, from the user's own bindings. */
function keyLines(km: Keymap): { keys: string; does: string }[] {
  const page = (a: PageAction) => km.page.find((b) => b.action === a)?.label;
  const list = (a: ListAction) => km.list.find((b) => b.action === a)?.label;
  const lines: [string | undefined, string][] = [
    [page("switcher"), "the switcher: type a session's name, Enter"],
    [page("needs"), "the next session waiting on you"],
    [page("previous"), "back to the session you were in"],
    [page("overlord"), "the overlord (over a session, as a drawer)"],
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
