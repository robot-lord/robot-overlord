// The switcher (round 2 of docs/working/web-desktop.md): the page's `:`
// and `/` in one, opened from anywhere (the pane included) by its page
// key. What is typed filters sessions as the list's filter does (the
// daemon reads it: words, `tag:`, `status:`…) and the commands by name;
// Enter goes to the top match. With nothing typed, "previous" and "needs
// you" lead (Enter goes back to the session you were in).

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { Status } from "../components/Status";
import type { Row, Snapshot } from "../proto";
import { route } from "../route";
import { query, type Store } from "../store";
import type { Nav } from "./nav";
import { results, type SwitchItem } from "./switch";

/** The commands that lead with nothing typed. */
const LEAD: ReadonlySet<string> = new Set(["previous", "needs"]);
/** Sessions drawn at most. */
const MAX_ROWS = 60;
/** Typing waits this long before asking the daemon. */
const WAIT_MS = 60;

export function Switcher({ nav, store }: { nav: Nav; store: Store }) {
  const [text, setText] = useState("");
  const [rows, setRows] = useState<Row[]>([]);
  /** The text the rows answer (Enter waits for the answer to what was typed). */
  const [answered, setAnswered] = useState<string | null>(null);
  const [sel, setSel] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  /** Enter was pressed before the daemon answered what was typed. */
  const pending = useRef(false);
  const cmds = useMemo(() => nav.commands(), []);

  // The keyboard at once (a layout effect: what is typed right after the key lands here).
  useLayoutEffect(() => {
    input.current?.focus();
  }, []);

  // The sessions for what is typed: the daemon's filter, live ones, in the list's order.
  useEffect(() => {
    let live = true;
    const t = setTimeout(() => {
      const v = store.view.peek();
      store
        .request<Snapshot>("snapshot", {
          view: query({ ...v, search: text, archived: "live" }),
        })
        .then((s) => {
          if (live) {
            setRows(s.rows.slice(0, MAX_ROWS));
            setAnswered(text);
          }
          return null;
        })
        .catch(() => {
          if (!live) return;
          setRows([]);
          setAnswered(text);
        });
    }, WAIT_MS);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [text]);

  const items = results(text, answered === text ? rows : [], cmds, LEAD);
  const at = Math.min(sel, Math.max(0, items.length - 1));

  // Enter before the answer came: the top match once it has.
  useEffect(() => {
    if (answered !== text || !pending.current) return;
    pending.current = false;
    pick(items[0]);
  }, [answered, text, rows]);

  useEffect(() => {
    list.current
      ?.querySelector<HTMLElement>(`[data-i="${at}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [at, items.length]);

  const pick = (it: SwitchItem | undefined): void => {
    if (!it) return;
    if (it.kind === "session") {
      nav.closeSwitcher(true);
      nav.openSession(it.row);
      return;
    }
    nav.closeSwitcher();
    nav.command(it.cmd.id);
  };

  const onKey = (e: KeyboardEvent): void => {
    const n = items.length;
    const move = (by: number) => {
      e.preventDefault();
      if (n > 0) setSel((((at + by) % n) + n) % n);
    };
    const ctrl = e.ctrlKey && !e.altKey && !e.metaKey;
    if (e.key === "ArrowDown" || (ctrl && (e.key === "n" || e.key === "j"))) {
      move(1);
      return;
    }
    if (e.key === "ArrowUp" || (ctrl && (e.key === "p" || e.key === "k"))) {
      move(-1);
      return;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      nav.closeSwitcher();
      return;
    }
    if (e.key === "Enter" && !e.isComposing) {
      e.preventDefault();
      // The top match of what was typed, once the daemon answered it.
      if (answered !== text && text.trim()) {
        pending.current = true;
        return;
      }
      pick(items[at]);
    }
  };

  const r = route.value;
  const openId = r.kind === "session" ? r.id : null;

  return (
    <div
      class="switch-back"
      onClick={(e) => {
        if (e.target === e.currentTarget) nav.closeSwitcher();
      }}
    >
      <div class="switcher" role="dialog" aria-modal="true" aria-label="switcher">
        <input
          ref={input}
          class="switch-input"
          type="text"
          role="combobox"
          aria-expanded="true"
          aria-controls="switch-list"
          aria-activedescendant={items.length > 0 ? `switch-${at}` : undefined}
          aria-label="go to a session or run a command"
          placeholder="go to a session, or run a command…"
          spellcheck={false}
          autocomplete="off"
          value={text}
          onInput={(e) => {
            setText(e.currentTarget.value);
            setSel(0);
          }}
          onKeyDown={onKey}
        />
        <ul class="switch-list" id="switch-list" role="listbox" ref={list}>
          {items.length === 0 && <li class="switch-none dim">nothing matches</li>}
          {items.map((it, i) => (
            <li
              id={`switch-${i}`}
              data-i={i}
              role="option"
              aria-selected={i === at}
              class={`switch-item${i === at ? " on" : ""}${it.kind === "command" ? " cmd" : ""}`}
              onMouseMove={() => i !== at && setSel(i)}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => pick(it)}
            >
              {it.kind === "session" ? (
                <>
                  <Status s={it.row} />
                  <span class="switch-name">{it.row.name}</span>
                  <span class="dim switch-more">
                    {store.agentLabel(it.row.agent)}
                    {it.row.tags.map((t) => ` #${t}`).join("")}
                    {it.row.description ? ` · ${it.row.description}` : ""}
                  </span>
                  {it.row.id === openId && <span class="dim switch-key">open</span>}
                </>
              ) : (
                <>
                  <span class="switch-cmd">{it.cmd.label}</span>
                  {it.cmd.words && <span class="dim switch-more">{it.cmd.words}</span>}
                  {it.cmd.key && <kbd class="switch-key">{it.cmd.key}</kbd>}
                </>
              )}
            </li>
          ))}
        </ul>
        <p class="switch-foot dim">
          ↑ ↓ move · enter go · esc close · words filter as the list does (tag:x, status:needs)
        </p>
      </div>
    </div>
  );
}
