// The desktop page's terminal, beyond what the phone's has (round 3 of
// docs/working/web-desktop.md): term.ts calls `DesktopTerm` through its
// `extend` hook (the desktop's Pane passes it), so none of this, nor the
// addons it loads, reaches the phone's bundle. The rules are look.ts's.
//
// - History: the page keeps the pane's scrollback. The plugin sends the
//   pane's inline history ahead of the live screen (`prefill`), and the
//   alternate screen the pane's tmux client asks for is ignored, so what
//   scrolls off afterwards lands below it. The wheel scrolls it (the view
//   leaves the mouse to the page unless the agent asked for it).
// - The agent's own copy (OSC 52, tmux's copy-mode copy too): written to
//   the clipboard only while this page holds the pane and has the focus;
//   never read (a query gets no answer).
// - Links open in a new tab, http and https only, without an opener.
// - Find over the buffer (the search addon); theme, font and size.
// - Unicode 11 widths (emoji are two columns, as tmux draws them).

import { effect, type ReadonlySignal, signal } from "@preact/signals";
import { SearchAddon } from "@xterm/addon-search";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import type { Terminal } from "@xterm/xterm";
import type { TermVariant } from "../proto";
import type { TermCtx, TermExt } from "../term";
import {
  fontStack,
  isWebLink,
  type Look,
  mayCopy,
  onlyAltScreen,
  osc52Text,
  prefill,
} from "./look";
import { copyText } from "./shell";

/** Lines of scrollback the page keeps (history plus what scrolls off after it). */
export const SCROLLBACK = 5000;
/** Lines of history asked for when a pane opens (views/panes.tsx). */
export const HISTORY_LINES = 3000;

/** A find's place among its matches (null: no find, or nothing found). */
export interface Found {
  index: number;
  count: number;
}

/** Open a web link in a new tab; anything else stays shut. */
export function openLink(uri: string): void {
  if (isWebLink(uri)) window.open(uri, "_blank", "noopener,noreferrer");
}

/** What the page's keys and find bar do to one pane's terminal (nav.ts holds them by slot). */
export class DesktopTerm implements TermExt {
  readonly found = signal<Found | null>(null);
  private readonly search = new SearchAddon();
  private readonly stops: (() => void)[] = [];
  private readonly term: Terminal;
  private readonly ctx: TermCtx;
  private readonly pausedBy: ReadonlySignal<boolean>;
  /** This pane is the page's focused one (nav.ts's slot). */
  private readonly focusedPane: () => boolean;
  /** Text to the clipboard (the Mac app's shell's, or the browser's: shell.ts `copyText`). */
  private readonly toClipboard: (text: string) => void;

  constructor(
    term: Terminal,
    ctx: TermCtx,
    look: ReadonlySignal<Look>,
    theme: ReadonlySignal<TermVariant | null>,
    paused: ReadonlySignal<boolean>,
    focusedPane: () => boolean,
    toClipboard: (text: string) => void = (text) => copyText(null, text),
  ) {
    this.term = term;
    this.focusedPane = focusedPane;
    this.toClipboard = toClipboard;
    this.ctx = ctx;
    this.pausedBy = paused;
    term.options.allowProposedApi = true;
    term.options.scrollback = SCROLLBACK;
    const unicode = new Unicode11Addon();
    term.loadAddon(unicode);
    term.unicode.activeVersion = "11";
    term.loadAddon(new WebLinksAddon((_e, uri) => openLink(uri)));
    term.options.linkHandler = {
      activate: (_e, text) => openLink(text),
      allowNonHttpProtocols: false,
    };
    term.loadAddon(this.search);
    const p = term.parser;
    const altOn = p.registerCsiHandler({ prefix: "?", final: "h" }, onlyAltScreen);
    const altOff = p.registerCsiHandler({ prefix: "?", final: "l" }, onlyAltScreen);
    const copy = p.registerOscHandler(52, (data) => {
      const text = osc52Text(data);
      if (text !== null && mayCopy(this.ctx.holding(), document.hasFocus(), this.focusedPane())) {
        this.toClipboard(text);
      }
      // Handled either way: nothing else answers or acts on it.
      return true;
    });
    const results = this.search.onDidChangeResults((r) => {
      this.found.value = r.resultCount > 0 ? { index: r.resultIndex, count: r.resultCount } : null;
    });
    this.stops.push(
      () => altOn.dispose(),
      () => altOff.dispose(),
      () => copy.dispose(),
      () => results.dispose(),
    );
    // The look: rlord's theme, the page's font and size.
    let wasPaused = paused.peek();
    this.stops.push(
      effect(() => {
        const v = theme.value;
        if (v) term.options.theme = v.colors;
      }),
      // The grip let go: one fit, at the width it was let go at (tmux
      // never sees the sizes in between, nor draws its dots for them).
      effect(() => {
        const now = paused.value;
        if (wasPaused && !now) this.ctx.relayout();
        wasPaused = now;
      }),
      effect(() => {
        const l = look.value;
        const family = fontStack(l.font);
        if (term.options.fontSize === l.size && term.options.fontFamily === family) return;
        term.options.fontSize = l.size;
        term.options.fontFamily = family;
        this.ctx.relayout();
      }),
    );
  }

  paused(): boolean {
    return this.pausedBy.peek();
  }

  /** The pane's history (the plugin's, right after it opened). */
  history(text: string): void {
    const fill = prefill(text, this.term.rows);
    if (fill) this.term.write(fill);
  }

  /** Copy the selection to the clipboard. False: nothing selected. */
  copy(): boolean {
    if (!this.term.hasSelection()) return false;
    this.toClipboard(this.term.getSelection());
    return true;
  }

  /** Find `text` upward from where the last find was (`back`: downward). */
  find(text: string, down = false): boolean {
    if (!text) {
      this.clearFind();
      return false;
    }
    const opts = {
      decorations: {
        matchBackground: "#4a4060",
        matchOverviewRuler: "#b9a2ff",
        activeMatchBackground: "#7a5cff",
        activeMatchColorOverviewRuler: "#ffffff",
      },
    };
    const hit = down ? this.search.findNext(text, opts) : this.search.findPrevious(text, opts);
    if (!hit) this.found.value = null;
    return hit;
  }

  clearFind(): void {
    this.search.clearDecorations();
    this.term.clearSelection();
    this.found.value = null;
  }

  dispose(): void {
    for (const s of this.stops) s();
    this.stops.length = 0;
  }
}
