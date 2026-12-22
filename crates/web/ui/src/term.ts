// A pane's terminal: xterm.js drawing whichever link it is given (the
// local page's pane socket, pane.ts; the phone's bridge stream,
// remotePane.ts). Both bundles take this file; neither gets the other's
// link.
//
// - WebGL draws it. A lost context (iOS takes them from a backgrounded
//   app) gets a new WebGL addon, never the DOM renderer: the phone page's
//   CSP refuses the DOM renderer's inline styles.
// - As the pane's holder it is sized to its box; as a viewer it is drawn
//   at the window's size and scaled down to fit (components/Pane.tsx
//   decides which, from control.ts).
// - On the phone the keyboard never resizes it: its rows are laid out for
//   the whole view with the keyboard down; with the keyboard up it slides
//   (its bottom rows stay above the key row) and a drag shows the top. A
//   new size goes out only on a rotation or a font-size change, 200 ms
//   after it settles. A drag past the top is the wheel (SGR reports), when
//   the pane asked for the mouse.
// - On the phone a tap on the terminal brings the keyboard up only in
//   terminal typing (`setTapToType`, term/inputMode.ts); in the dock it
//   does nothing (no focus, no mouse report).
// - The desktop page extends it (`extend`, desktop/termx.ts): its own
//   scrollback filled with the pane's history, the agent's copy, links,
//   find, rlord's theme and the page's font. The phone has none of these.

import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import type { ControlView } from "./control";
import type { MakeLink, PaneLink, PaneState } from "./paneLink";
import { PASTE_ENTER_GAP_MS, pageText } from "./term/compose";
import { applyMods, type Mods, tooLong, wheel } from "./term/keys";
import { atEdge, Drag, EdgeGuard, fitScale, fullHeight } from "./term/layout";

/** The terminal's look. */
// The terminal's palette, on the desktop page and the phone alike. Its
// background is app.css's `.pane` / `.pane-note` (and phone.css's
// `--term-bg`): change them together.
const THEME = {
  background: "#0d0d10",
  foreground: "#ececf0",
  cursor: "#b9a2ff",
  cursorAccent: "#0d0d10",
  selectionBackground: "#3a3352",
  black: "#1c1c22",
  red: "#ff6b6b",
  green: "#4cc38a",
  yellow: "#f0b354",
  blue: "#6aa9ff",
  magenta: "#b9a2ff",
  cyan: "#5cc8d6",
  white: "#c9c9d1",
  brightBlack: "#6c6c78",
  brightRed: "#ff8f8f",
  brightGreen: "#7ddba8",
  brightYellow: "#f6c97a",
  brightBlue: "#93c1ff",
  brightMagenta: "#d0c1ff",
  brightCyan: "#8adbe6",
  brightWhite: "#f4f4f7",
};

/** The phone's font (gate 1c: Claude Code's glyphs are all there). */
const PHONE_FONT = "ui-monospace, Menlo, monospace";
const DESKTOP_FONT = 'Menlo, "SF Mono", "DejaVu Sans Mono", monospace';
/** The box's inset around the terminal (app.css `.term`). */
const INSET = 4;
/** A rotation or font change settles this long before a new size goes out. */
export const SETTLE_MS = 200;
/** New WebGL contexts at most this often in a row before giving up. */
const GL_RETRIES = 5;

export interface TermOpts {
  makeLink: MakeLink;
  onState: (s: PaneState) => void;
  /** The phone's layout and font size (px); none: the desktop's. */
  phone?: { fontSize: number } | undefined;
  /** A key was typed while viewing: point at Take over. */
  onBlocked?: (() => void) | undefined;
  /** The key row's sticky Ctrl and Alt changed (used up by a key). */
  onMods?: ((m: Mods) => void) | undefined;
  /** Milliseconds from the last key sent to the next output drawn (the debug read-out). */
  onEcho?: ((ms: number) => void) | undefined;
  /** The screen's text, after output (debug builds: a hidden mirror for UI tests). */
  mirror?: ((text: string) => void) | undefined;
  /** The terminal took or lost the keyboard's focus (the phone's keyboard is up or down). */
  onFocus?: ((focused: boolean) => void) | undefined;
  /**
   * The desktop page's own keys (desktop/keymap.ts): a keydown it takes
   * (true) never reaches xterm.js or the agent, as tmux takes rlord's
   * keys before an agent sees them. The phone has none.
   */
  pageKey?: ((e: KeyboardEvent) => boolean | "native") | undefined;
  /**
   * The desktop page's own terminal (desktop/termx.ts), set up once the
   * terminal is, before the link connects. The phone has none.
   */
  extend?: ((term: Terminal, ctx: TermCtx) => TermExt) | undefined;
}

/** What the desktop's extension (`extend`) may ask of the terminal it extends. */
export interface TermCtx {
  /** This screen holds the pane now (its keys reach it). */
  holding(): boolean;
  /** Lay it out again (a new font or size). */
  relayout(): void;
}

/** The desktop's extension of a terminal. */
export interface TermExt {
  /** The pane's history, sent ahead of its live screen. */
  history(text: string): void;
  /**
   * While true the terminal doesn't follow its box (the sidebar's grip is
   * being dragged); the extension lays it out again when it turns false.
   */
  paused(): boolean;
  dispose(): void;
}

/** A mouse event (a tap's) at the left edge: the back swipe's, not the terminal's. */
function onEdgeMouse(e: MouseEvent): void {
  if (!atEdge(e.clientX)) return;
  e.stopPropagation();
  e.preventDefault();
}

export interface TermHandle {
  readonly link: PaneLink;
  focus(): void;
  /** Hide the keyboard. */
  blur(): void;
  /** Bytes from the key row, as the holder's input. False: not sent (viewing). */
  send(data: string): boolean;
  /**
   * Text as one paste (bracketed when the pane asked), then Enter if
   * `enter`, PASTE_ENTER_GAP_MS later (term/compose.ts: a TUI timing a
   * paste burst would take an Enter in it as a newline). Refused (false)
   * over 64 KiB or while viewing.
   */
  paste(text: string, enter: boolean): boolean;
  /** The sticky modifiers for the next key typed. */
  setMods(m: Mods): void;
  /** Holder or viewer (control.ts). */
  setMode(v: ControlView): void;
  /** The phone's font size, then a new size after it settles. */
  setFont(px: number): void;
  /** The size this terminal would hold the pane at (for Take over). */
  fitSize(): { cols: number; rows: number };
  /** The pane asked for application cursor keys. */
  appCursor(): boolean;
  /** The text on screen, one line per row. */
  text(): string;
  /**
   * The bottom page's text, one line per row: what the pane shows now,
   * however far back the user has scrolled (Send's arrival check).
   */
  bottomText(): string;
  /** A view-only device: no keyboard at all. */
  setReadOnly(ro: boolean): void;
  /** The phone: whether a tap on the terminal brings the keyboard up (the Keys mode). */
  setTapToType(on: boolean): void;
  dispose(): void;
}

/** A mouse report or focus report, which a viewer drops silently. */
function notTyping(d: string): boolean {
  return d.startsWith("\x1b[<") || d.startsWith("\x1b[M") || d === "\x1b[I" || d === "\x1b[O";
}

/** A terminal in `el` (inside its box, `el.parentElement`) on the link `opts.makeLink` builds. */
export function mountTerm(el: HTMLElement, opts: TermOpts): TermHandle {
  const phone = opts.phone ?? null;
  const box = el.parentElement ?? el;
  const term = new Terminal({
    cursorBlink: true,
    fontFamily: phone ? PHONE_FONT : DESKTOP_FONT,
    fontSize: phone ? phone.fontSize : 13,
    // tmux keeps the history (copy mode, by the wheel); the page draws
    // only the screen. (The desktop keeps its own: `extend`.)
    scrollback: 0,
    // Option is Meta (Option-D and friends reach the agent); Option-click
    // selects text past tmux's mouse mode.
    macOptionIsMeta: true,
    macOptionClickForcesSelection: true,
    theme: THEME,
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(el);
  // On the phone, text comes only from `input` events, read here. When a
  // keyboard inserts a whole phrase at once (dictation, Wispr Flow, a
  // third-party keyboard), WebKit fires a keypress carrying just its
  // first character, and xterm.js drops an input event that follows a
  // keydown: one letter arrived. So keypress is ignored, and the text of
  // every insert (typed, dictated, a keyboard's phrase) goes in here,
  // before xterm.js sees the event. Keys that aren't text (Enter, arrows,
  // ctrl combinations) still go through xterm.js on keydown; a
  // composition (an IME) and a paste are still xterm.js's.
  if (phone) {
    term.attachCustomKeyEventHandler((ev) => ev.type !== "keypress");
    const TEXT = new Set(["insertText", "insertFromVoice", "insertReplacementText"]);
    const onInput = (ev: Event): void => {
      const e = ev as InputEvent;
      if (e.target !== term.textarea || !e.data || !TEXT.has(e.inputType)) return;
      e.stopPropagation();
      term.input(e.data, true);
      if (term.textarea) term.textarea.value = "";
    };
    el.addEventListener("input", onInput, true);
  }

  if (!phone && opts.pageKey) {
    const pageKey = opts.pageKey;
    term.attachCustomKeyEventHandler((ev) => {
      if (ev.type !== "keydown") return true;
      const taken = pageKey(ev);
      if (!taken) return true;
      // "native": not xterm.js's, but the browser's own (its paste).
      if (taken === true) {
        ev.preventDefault();
        ev.stopPropagation();
      }
      return false;
    });
  }

  // The Voice mode: a tap reaches neither xterm.js's focus on mousedown
  // nor the textarea, so the keyboard stays down.
  let tapToType = true;
  const onTapDown = (e: Event): void => {
    if (tapToType) return;
    e.stopPropagation();
    e.preventDefault();
  };
  const onFocusIn = (): void => {
    if (!tapToType) {
      term.blur();
      return;
    }
    opts.onFocus?.(true);
  };
  const onFocusOut = (): void => opts.onFocus?.(false);
  if (phone) {
    el.addEventListener("mousedown", onTapDown, true);
    el.addEventListener("focusin", onFocusIn);
    el.addEventListener("focusout", onFocusOut);
  }

  let ext: TermExt | null = null;
  let disposed = false;
  let glFails = 0;
  const loadGl = (): void => {
    if (disposed || glFails >= GL_RETRIES) return;
    try {
      const gl = new WebglAddon();
      gl.onContextLoss(() => {
        gl.dispose();
        glFails++;
        // A new addon, a new context (never the DOM renderer).
        setTimeout(loadGl, 0);
      });
      term.loadAddon(gl);
    } catch {
      // No WebGL at all: the desktop has xterm.js's DOM renderer.
      glFails = GL_RETRIES;
    }
  };
  loadGl();

  let holding = true;
  let viewing: Extract<ControlView, { kind: "viewer" }> | null = null;
  let mods: Mods = { ctrl: false, alt: false };
  let pasting = false;
  let keyAt = 0;
  const drag = new Drag();

  /** The cell's size on screen, from the renderer's screen element. */
  const cell = (): { w: number; h: number } => {
    const s = el.querySelector<HTMLElement>(".xterm-screen");
    if (!s || term.cols === 0 || term.rows === 0) return { w: 0, h: 0 };
    return { w: s.clientWidth / term.cols, h: s.clientHeight / term.rows };
  };

  /** The phone's holder layout: the full view's height, anchored at the bottom. */
  const phoneHeight = (): number => {
    const vv = window.visualViewport;
    const full = fullHeight(box.clientHeight, window.innerHeight, vv?.height ?? window.innerHeight);
    return Math.max(0, full - 2 * INSET);
  };

  const clearStyles = (): void => {
    for (const k of ["top", "bottom", "height", "width", "transform", "transformOrigin"] as const) {
      el.style[k] = "";
    }
  };

  /** The phone's box had a size when last laid out (else lay out again when it has). */
  let laidOut = false;

  /** Lay the holder out and fit (a new size goes to the link from `onResize`). */
  const holdLayout = (): void => {
    clearStyles();
    if (phone) {
      laidOut = box.clientHeight > 0;
      el.style.top = "auto";
      el.style.height = `${phoneHeight()}px`;
      drag.pan = 0;
      slide();
    }
    fit.fit();
  };

  /** With the keyboard up the phone's terminal is taller than its box: slide it. */
  const slide = (): void => {
    if (!phone || !holding) return;
    const over = el.offsetHeight + 2 * INSET - box.clientHeight;
    drag.pan = Math.min(drag.pan, Math.max(0, over));
    el.style.transform = drag.pan ? `translateY(${drag.pan}px)` : "";
  };

  /** A viewer: the window's size, scaled down into the box (once the renderer has it). */
  let viewFrame = 0;
  const viewLayout = (): void => {
    if (!viewing) return;
    const { cols, rows } = viewing;
    if (cols && rows && (cols !== term.cols || rows !== term.rows)) term.resize(cols, rows);
    cancelAnimationFrame(viewFrame);
    viewFrame = requestAnimationFrame(scaleView);
  };
  const scaleView = (): void => {
    if (!viewing) return;
    const s = el.querySelector<HTMLElement>(".xterm-screen");
    const w = s?.offsetWidth ?? 0;
    const h = s?.offsetHeight ?? 0;
    const k = fitScale(box.clientWidth - 2 * INSET, box.clientHeight - 2 * INSET, w, h);
    el.style.top = `${INSET}px`;
    el.style.bottom = "auto";
    el.style.width = `${w}px`;
    el.style.height = `${h}px`;
    el.style.transformOrigin = "0 0";
    el.style.transform = k < 1 ? `scale(${k})` : "";
  };

  const send = (d: string | Uint8Array<ArrayBuffer>): void => {
    keyAt = performance.now();
    link.input(d);
  };

  // (Desktop) the keyboard went somewhere else after this pane was mounted,
  // or a key was pressed somewhere else: the user is busy there. (A key
  // counts too: a row clicked keeps the keyboard while its pane mounts, so
  // the list's keys pressed before the pane opens move no focus.)
  let moved = false;
  const onPageFocus = (e: Event): void => {
    if (!(e.target instanceof Node && el.contains(e.target))) moved = true;
  };
  if (!phone) {
    document.addEventListener("focusin", onPageFocus);
    document.addEventListener("keydown", onPageFocus, true);
  }
  const link = opts.makeLink(
    {
      get cols() {
        return term.cols;
      },
      get rows() {
        return term.rows;
      },
      reset: () => term.reset(),
      history: (t) => ext?.history(t),
      write: (b, parsed) => {
        term.write(b, parsed);
        if (keyAt && opts.onEcho) opts.onEcho(Math.round(performance.now() - keyAt));
        keyAt = 0;
      },
    },
    (s) => {
      // The desktop's pane takes the keyboard when it opens, unless the
      // user moved it elsewhere since (a field, the list, the details
      // panel) or typed elsewhere: a slow open or a reconnect doesn't take
      // it from them.
      if (s.kind === "open" && !phone) {
        const a = document.activeElement;
        if (!moved || !a || a === document.body || el.contains(a)) term.focus();
        moved = true;
      }
      opts.onState(s);
    },
  );

  const setMods = (m: Mods): void => {
    mods = m;
    opts.onMods?.(m);
  };

  const subs = [
    term.onData((d) => {
      if (!holding) {
        if (!notTyping(d)) opts.onBlocked?.();
        return;
      }
      if (!pasting && (mods.ctrl || mods.alt)) {
        const m = mods;
        setMods({ ctrl: false, alt: false });
        send(applyMods(d, m));
        return;
      }
      send(d);
    }),
    // Mouse reports in X10 encoding can carry bytes over 127: sent raw.
    term.onBinary((d) => {
      if (holding) send(Uint8Array.from(d, (c) => c.charCodeAt(0)));
    }),
    term.onResize(({ cols, rows }) => {
      if (holding) link.resize(cols, rows);
    }),
  ];

  let mirrorTimer: ReturnType<typeof setTimeout> | null = null;
  /** What the user sees (scrolled back or not). */
  const text = (): string => pageText(term.buffer.active, term.buffer.active.viewportY, term.rows);
  /** The pane's own screen: the bottom page, wherever the view is. */
  const bottomText = (): string =>
    pageText(term.buffer.active, term.buffer.active.baseY, term.rows);
  if (opts.mirror) {
    const mirror = opts.mirror;
    subs.push(
      term.onWriteParsed(() => {
        if (mirrorTimer) return;
        mirrorTimer = setTimeout(() => {
          mirrorTimer = null;
          if (!disposed) mirror(text());
        }, 100);
      }),
    );
  }

  // Sizing. The desktop fits on every change of the box; the phone only
  // slides (or rescales a viewer), and fits again on a rotation.
  let frame = 0;
  let settle: ReturnType<typeof setTimeout> | null = null;
  const later = (): void => {
    if (settle) clearTimeout(settle);
    settle = setTimeout(() => {
      settle = null;
      if (holding) holdLayout();
      else viewLayout();
    }, SETTLE_MS);
  };
  const ro = new ResizeObserver(() => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      if (!holding) viewLayout();
      else if (phone && !laidOut) holdLayout();
      else if (phone) slide();
      else if (!ext?.paused()) fit.fit();
    });
  });
  ro.observe(box);
  let width = window.innerWidth;
  const onWindow = (): void => {
    if (window.innerWidth === width) return;
    width = window.innerWidth;
    later();
  };
  if (phone) window.addEventListener("resize", onWindow);

  // A vertical drag: slide the terminal, then the wheel.
  let lastY: number | null = null;
  const onTouchStart = (e: TouchEvent): void => {
    lastY = e.touches.length === 1 ? (e.touches[0]?.clientY ?? null) : null;
  };
  const onTouchMove = (e: TouchEvent): void => {
    const t = e.touches[0];
    if (lastY === null || !t || !holding) return;
    const dy = t.clientY - lastY;
    lastY = t.clientY;
    const c = cell();
    const over = el.offsetHeight + 2 * INSET - box.clientHeight;
    const r = drag.move(dy, over, c.h);
    el.style.transform = drag.pan ? `translateY(${drag.pan}px)` : "";
    e.preventDefault();
    if (r.wheel === 0 || term.modes.mouseTrackingMode === "none") return;
    const rect = el.getBoundingClientRect();
    const col = c.w ? Math.floor((t.clientX - rect.left) / c.w) + 1 : 1;
    const row = c.h ? Math.floor((t.clientY - rect.top) / c.h) + 1 : 1;
    const one = wheel(r.wheel > 0, Math.min(col, term.cols), Math.min(Math.max(row, 1), term.rows));
    send(one.repeat(Math.abs(r.wheel)));
  };
  const onTouchEnd = (): void => {
    lastY = null;
    drag.end();
  };
  // A touch from the left edge is the back swipe's: it reaches neither
  // xterm.js (a mouse report, a selection) nor the drag above (a wheel
  // report: tmux's copy mode). Capture on the terminal's element runs
  // before both.
  const edge = new EdgeGuard();
  const onEdgeStart = (e: TouchEvent): void => {
    const t = e.touches[0];
    if (e.touches.length === 1 && t && edge.start(t.clientX)) e.stopPropagation();
  };
  const onEdgeMove = (e: TouchEvent): void => {
    if (edge.active) e.stopPropagation();
  };
  const onEdgeEnd = (e: TouchEvent): void => {
    if (edge.end()) e.stopPropagation();
  };
  if (phone) {
    el.addEventListener("touchstart", onEdgeStart, { capture: true, passive: true });
    el.addEventListener("touchmove", onEdgeMove, { capture: true, passive: true });
    el.addEventListener("touchend", onEdgeEnd, { capture: true, passive: true });
    el.addEventListener("touchcancel", onEdgeEnd, { capture: true, passive: true });
    el.addEventListener("mousedown", onEdgeMouse, true);
    el.addEventListener("touchstart", onTouchStart, { passive: true });
    el.addEventListener("touchmove", onTouchMove, { passive: false });
    el.addEventListener("touchend", onTouchEnd, { passive: true });
    el.addEventListener("touchcancel", onTouchEnd, { passive: true });
  }

  const onVisibility = (): void => link.visible(document.visibilityState === "visible");
  document.addEventListener("visibilitychange", onVisibility);

  if (!phone && opts.extend) {
    ext = opts.extend(term, {
      holding: () => holding,
      relayout: () => {
        if (holding) holdLayout();
        else viewLayout();
      },
    });
  }

  // Sized before the link opens: the open carries the size.
  holdLayout();
  link.connect();
  onVisibility();

  return {
    link,
    focus: () => term.focus(),
    blur: () => term.blur(),
    send: (d) => {
      if (!holding) {
        opts.onBlocked?.();
        return false;
      }
      send(d);
      return true;
    },
    paste: (t, enter) => {
      if (!holding) {
        opts.onBlocked?.();
        return false;
      }
      if (tooLong(t)) return false;
      pasting = true;
      try {
        term.paste(t);
      } finally {
        pasting = false;
      }
      if (enter) {
        setTimeout(() => {
          if (holding) send("\r");
        }, PASTE_ENTER_GAP_MS);
      }
      return true;
    },
    setMods,
    setMode: (v) => {
      if (v.kind === "holder") {
        const was = holding;
        holding = true;
        viewing = null;
        if (!was) {
          holdLayout();
          // The size it holds at now. A take measured its box with the
          // control bar (the phone's control dock) still in it; the fit
          // after it went came while still a viewer, and a viewer's sizes
          // are never sent. (The same size again changes nothing.)
          link.resize(term.cols, term.rows);
        }
        return;
      }
      holding = false;
      viewing = v;
      drag.pan = 0;
      viewLayout();
    },
    setFont: (px) => {
      term.options.fontSize = px;
      later();
    },
    fitSize: () => {
      if (holding) return { cols: term.cols, rows: term.rows };
      // Laid out as the holder for a moment, to measure. (Kept and put
      // back through CSSOM: an app page's `style-src 'self'` refuses a
      // `style` attribute.)
      const saved = el.style.cssText;
      clearStyles();
      if (phone) {
        el.style.top = "auto";
        el.style.height = `${phoneHeight()}px`;
      }
      const d = fit.proposeDimensions();
      el.style.cssText = saved;
      return { cols: d?.cols ?? term.cols, rows: d?.rows ?? term.rows };
    },
    appCursor: () => term.modes.applicationCursorKeysMode,
    text,
    bottomText,
    setReadOnly: (only) => {
      term.options.disableStdin = only;
      if (term.textarea) term.textarea.readOnly = only;
      if (only) term.blur();
    },
    setTapToType: (on) => {
      tapToType = on;
      if (!on) term.blur();
    },
    dispose: () => {
      disposed = true;
      link.stop();
      document.removeEventListener("visibilitychange", onVisibility);
      document.removeEventListener("focusin", onPageFocus);
      document.removeEventListener("keydown", onPageFocus, true);
      if (phone) window.removeEventListener("resize", onWindow);
      ro.disconnect();
      cancelAnimationFrame(frame);
      cancelAnimationFrame(viewFrame);
      if (settle) clearTimeout(settle);
      if (mirrorTimer) clearTimeout(mirrorTimer);
      el.removeEventListener("touchstart", onEdgeStart, true);
      el.removeEventListener("touchmove", onEdgeMove, true);
      el.removeEventListener("touchend", onEdgeEnd, true);
      el.removeEventListener("touchcancel", onEdgeEnd, true);
      el.removeEventListener("mousedown", onEdgeMouse, true);
      el.removeEventListener("touchstart", onTouchStart);
      el.removeEventListener("touchmove", onTouchMove);
      el.removeEventListener("touchend", onTouchEnd);
      el.removeEventListener("touchcancel", onTouchEnd);
      el.removeEventListener("mousedown", onTapDown, true);
      el.removeEventListener("focusin", onFocusIn);
      el.removeEventListener("focusout", onFocusOut);
      for (const d of subs) d.dispose();
      ext?.dispose();
      term.dispose();
    },
  };
}
