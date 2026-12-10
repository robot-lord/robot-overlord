// Find in a pane's history (round 3 of docs/working/web-desktop.md): a bar
// over the pane, searching the page's own buffer (the history it was handed
// and what scrolled off since; termx.ts). Enter finds the next match up
// (older), Shift-Enter down; Escape closes it and gives the pane the
// keyboard back.

import { useEffect, useRef, useState } from "preact/hooks";
import type { Nav, Slot } from "./nav";

export function FindBar({ nav, slot }: { nav: Nav; slot: Slot }) {
  const input = useRef<HTMLInputElement>(null);
  const [text, setText] = useState("");
  const [missed, setMissed] = useState(false);
  const term = nav.termIn(slot);
  const found = term?.found.value ?? null;
  useEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, []);

  const go = (down: boolean): void => {
    if (!term) return;
    setMissed(Boolean(text) && !term.find(text, down));
  };

  const onKey = (e: KeyboardEvent): void => {
    if (e.key === "Escape") {
      e.preventDefault();
      nav.closeFind();
    } else if (e.key === "Enter") {
      e.preventDefault();
      go(e.shiftKey);
    }
  };

  return (
    <div class={`find-bar find-${slot}`} role="search">
      <input
        ref={input}
        class={missed ? "missed" : ""}
        type="search"
        placeholder="find in the pane"
        aria-label="find in the pane"
        value={text}
        onInput={(e) => {
          const v = e.currentTarget.value;
          setText(v);
          if (!term) return;
          setMissed(Boolean(v) && !term.find(v));
        }}
        onKeyDown={onKey}
      />
      <span class="find-count" aria-live="polite">
        {found ? `${found.index + 1} of ${found.count}` : text ? "none" : ""}
      </span>
      <button type="button" class="dim" title="older (Enter)" onClick={() => go(false)}>
        ↑
      </button>
      <button type="button" class="dim" title="newer (Shift-Enter)" onClick={() => go(true)}>
        ↓
      </button>
      <button type="button" class="dim" title="close (Escape)" onClick={() => nav.closeFind()}>
        ✕
      </button>
    </div>
  );
}
