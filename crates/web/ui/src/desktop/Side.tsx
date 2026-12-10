// The list as a sidebar (round 2 of docs/working/web-desktop.md): the grip
// between it and the pane (drag, or arrow keys when focused; a double
// click puts the default back), and its hide button. Both are kept
// (nav.ts, localStorage). While the grip is dragged the panes keep their
// size, and fit once when it is let go: tmux never draws the sizes between.

import { useRef } from "preact/hooks";
import { Icon } from "../components/icons";
import { SIDEBAR_ICON } from "./icons";
import type { Nav } from "./nav";
import { SIDE } from "./switch";

/** Arrow keys move the grip this far. */
const STEP = 16;

export function Grip({ nav }: { nav: Nav }) {
  const drag = useRef<{ x: number; w: number } | null>(null);
  const w = nav.side.value.width;
  return (
    // biome-ignore lint/a11y/useSemanticElements: a focusable splitter has no element of its own.
    <div
      class="grip"
      role="separator"
      aria-orientation="vertical"
      aria-label="the list's width"
      aria-valuenow={w}
      aria-valuemin={SIDE.min}
      aria-valuemax={SIDE.max}
      tabIndex={0}
      title="drag to resize the list; double-click for its default width"
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX, w: nav.side.peek().width };
        document.documentElement.classList.add("dragging");
        nav.dragging.value = true;
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (d) nav.setWidth(d.w + e.clientX - d.x, false);
      }}
      onPointerUp={(e) => {
        const d = drag.current;
        drag.current = null;
        document.documentElement.classList.remove("dragging");
        if (d) nav.setWidth(d.w + e.clientX - d.x, true);
        // (After the last width: the panes fit once, to it.)
        nav.dragging.value = false;
      }}
      onPointerCancel={() => {
        drag.current = null;
        document.documentElement.classList.remove("dragging");
        nav.dragging.value = false;
      }}
      onDblClick={() => nav.setWidth(SIDE.width, true)}
      onKeyDown={(e) => {
        if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
          e.preventDefault();
          nav.setWidth(w + (e.key === "ArrowLeft" ? -STEP : STEP), true);
        }
      }}
    />
  );
}

/** Hide the list (its header's last button). */
export function HideSide({ nav }: { nav: Nav }) {
  return (
    <button
      type="button"
      class="icon-button side-hide"
      aria-label="hide the list"
      title="hide the list (b)"
      onClick={() => nav.toggleSide()}
    >
      <Icon d={SIDEBAR_ICON} size={16} />
    </button>
  );
}
