// A pane on screen: the terminal, the control bar when another screen
// holds it, what to say when it isn't showing, and on the phone the input
// dock below it (the dock or terminal typing, components/InputDock.tsx; who holds the
// pane and Take over in its place while another screen does). One link while mounted (`mountTerm` with the
// entry's `makeLink`); the view remounts it (by `key`) for another target.

import type { Terminal } from "@xterm/xterm";
import type { ComponentChildren } from "preact";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { type ControlView, controlKey, controlView, controlWords, takenAway } from "../control";
import type { MakeLink, PaneOpen, PaneState } from "../paneLink";
import type { HapticKind, PaneTaken } from "../proto";
import type { Store } from "../store";
import { mountTerm, type TermCtx, type TermExt, type TermHandle } from "../term";
import { type InputMode, loadMode, modeFor, saveMode, tapTypes } from "../term/inputMode";
import type { Mods } from "../term/keys";
import { fontStep, loadFont, saveFont } from "../term/layout";
import { ControlDock, type Dictate, InputDock } from "./InputDock";

/** What only the phone has: the shell's pasteboard and dictation, the input dock, the font steps. */
export interface PhoneExtras {
  /** The pasteboard's text, by the shell (null: no answer). */
  paste(): Promise<string | null>;
  copy(text: string): void;
  /** A debug build: mirror the screen's text into a hidden element (UI tests read it). */
  debug: boolean;
  /** On-device dictation (the app only, when its model is bundled). */
  dictate: Dictate | null;
  /** The input mode the shell kept (null: none, or a shell that keeps none). */
  inputMode: InputMode | null;
  /** Keep the picked mode in the shell (the app's page storage ends with the app). */
  keepInputMode(m: InputMode): void;
  /** A haptic, by the shell (null: no shell that plays them, as the desktop bridge). */
  haptic: ((kind: HapticKind) => void) | null;
}

function safeStorage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

/** What the desktop page's keys do to the pane on screen (desktop/nav.ts). */
export interface PaneApi {
  /** Give the terminal the keyboard. */
  focus(): void;
  /** Take over, when another screen holds the pane. False: nothing to take. */
  take(): boolean;
}

/** How long "Take over to type" stays marked after a key press. */
const BLOCKED_MS = 2500;

export function Pane({
  store,
  makeLink,
  watch,
  expectId,
  notRunning,
  phone,
  pageKey,
  extend,
  bind,
  onOpen,
}: {
  store: Store;
  makeLink: MakeLink;
  /** When this changes and the pane isn't showing, try again (the target may be running now). */
  watch: string;
  /** The session the pane should show: reopen when it shows another (the overlord was switched). */
  expectId?: string | null;
  /** What to offer when the target isn't running. */
  notRunning: ComponentChildren;
  phone?: PhoneExtras;
  /** The desktop page's keys, taken before the agent sees them (term.ts `pageKey`). */
  pageKey?: (e: KeyboardEvent) => boolean | "native";
  /** The desktop page's own terminal (term.ts `extend`). */
  extend?: (term: Terminal, ctx: TermCtx) => TermExt;
  /** The desktop page's handle on this pane while it is mounted (null, and the one going, when it goes). */
  bind?: (api: PaneApi | null, gone?: PaneApi) => void;
  /** The link opened (the desktop page may give the terminal the keyboard). */
  onOpen?: (api: PaneApi) => void;
}) {
  const el = useRef<HTMLDivElement>(null);
  const handle = useRef<TermHandle | null>(null);
  const [state, setState] = useState<PaneState>({ kind: "connecting" });
  const [mods, setMods] = useState<Mods>({ ctrl: false, alt: false });
  const [blocked, setBlocked] = useState(false);
  const [echo, setEcho] = useState<number | null>(null);
  const [mirror, setMirror] = useState("");
  const [font, setFont] = useState(() => loadFont(safeStorage()));
  const [took, setTook] = useState<string | null>(null);
  const [takeError, setTakeError] = useState<string | null>(null);
  const [taking, setTaking] = useState(false);
  // The device's input mode: the dock until terminal typing is picked.
  const [picked, setPicked] = useState<InputMode | null>(
    () => phone?.inputMode ?? loadMode(safeStorage()),
  );
  const mode = modeFor(picked);
  const [typing, setTyping] = useState(false);

  useEffect(() => {
    if (!el.current) return;
    let blockTimer: ReturnType<typeof setTimeout> | null = null;
    const h = mountTerm(el.current, {
      makeLink,
      onState: setState,
      phone: phone ? { fontSize: font } : undefined,
      onMods: setMods,
      onBlocked: () => {
        setBlocked(true);
        if (blockTimer) clearTimeout(blockTimer);
        blockTimer = setTimeout(() => setBlocked(false), BLOCKED_MS);
      },
      onEcho: phone ? setEcho : undefined,
      mirror: phone?.debug ? setMirror : undefined,
      onFocus: phone ? setTyping : undefined,
      pageKey: phone ? undefined : pageKey,
      extend: phone ? undefined : extend,
    });
    handle.current = h;
    return () => {
      if (blockTimer) clearTimeout(blockTimer);
      handle.current = null;
      h.dispose();
    };
    // (Once per mount: the view remounts by `key` for another target.)
  }, [makeLink]);

  useEffect(() => {
    const l = handle.current?.link;
    if (!l) return;
    const st = l.state;
    if (st.kind === "not_running" || st.kind === "not_found" || st.kind === "retrying") {
      l.connect();
    } else if (st.kind === "open" && expectId && st.id && st.id !== expectId) {
      l.connect();
    }
  }, [watch, expectId]);

  useEffect(() => {
    if (phone) handle.current?.setTapToType(tapTypes(mode));
  }, [mode]);
  const pickMode = (m: InputMode): void => {
    setPicked(m);
    saveMode(safeStorage(), m);
    phone?.keepInputMode(m);
  };

  const open: PaneOpen | null = state.kind === "open" ? state : null;
  const snapControl = store.controlOf(open?.id ?? null);
  const snapKey = controlKey(snapControl);
  // The latest, for a take's answer (a snapshot may land while it's out).
  const snapKeyNow = useRef(snapKey);
  snapKeyNow.current = snapKey;
  const input = store.input.value && (open?.input ?? true);
  const view: ControlView = controlView({
    control: snapControl,
    me: store.surface.value,
    opened: open?.control ?? null,
    input,
    window: open?.window ?? null,
    took,
  });
  // A take counts until the snapshot moves on; a new open starts over.
  useEffect(() => {
    if (took !== null && took !== snapKey) setTook(null);
  }, [snapKey]);
  useEffect(() => setTook(null), [open]);

  const viewKey = JSON.stringify(view);
  // In the same commit as the control bar: keys typed as soon as it goes
  // (a take just answered) reach the agent, not a viewer's terminal.
  useLayoutEffect(() => {
    handle.current?.setMode(view);
  }, [viewKey]);
  useEffect(() => {
    handle.current?.setReadOnly(!input);
  }, [input]);
  // Another screen took it: the phone's keyboard goes down.
  useEffect(() => {
    if (phone && view.kind === "viewer") handle.current?.blur();
  }, [view.kind]);
  // ...and, taken while this screen held it, the phone feels it.
  const lastView = useRef<{ kind: ControlView["kind"]; open: PaneOpen | null }>({
    kind: view.kind,
    open,
  });
  useEffect(() => {
    const was = lastView.current;
    lastView.current = { kind: view.kind, open };
    if (open && takenAway(was.kind, view, was.open === open)) phone?.haptic?.("warning");
  }, [view.kind, open]);

  // The desktop page's handle: its calls read this render's state.
  const latest = useRef<{ take: () => boolean }>({ take: () => false });
  latest.current = {
    take: () => {
      if (!open || view.kind !== "viewer" || !view.canTake || taking) return false;
      void take();
      return true;
    },
  };
  const api = useRef<PaneApi>({
    focus: () => handle.current?.focus(),
    take: () => latest.current.take(),
  });
  useEffect(() => {
    bind?.(api.current);
    return () => bind?.(null, api.current);
  }, []);
  useEffect(() => {
    if (open) onOpen?.(api.current);
  }, [open]);

  const take = async (): Promise<void> => {
    const h = handle.current;
    if (!h || !open?.id) return;
    setTaking(true);
    setTakeError(null);
    const size = h.fitSize();
    try {
      const r = await store.request<PaneTaken>("pane.take", { target: open.id, ...size });
      // The snapshot as it is now, not at the tap: one that landed while
      // the take was out would never match an older key.
      if (r.control) setTook(snapKeyNow.current);
      setBlocked(false);
    } catch (e) {
      setTakeError(e instanceof Error ? e.message : String(e));
    } finally {
      setTaking(false);
    }
  };

  const changeFont = (by: -1 | 1): void => {
    const px = fontStep(font, by);
    if (px === font) return;
    setFont(px);
    saveFont(safeStorage(), px);
    handle.current?.setFont(px);
  };

  return (
    <div
      class={`pane-view${view.kind === "viewer" ? " viewing" : ""}${phone ? " on-phone" : ""}${
        phone && state.kind === "not_running" ? " stopped" : ""
      }`}
    >
      {open && view.kind === "viewer" && !phone && (
        <div class={`control-bar${blocked ? " attention" : ""}`} role="status">
          <span class="control-who">{controlWords(view)}</span>
          {view.canTake && (
            <button
              type="button"
              class={blocked ? "primary" : ""}
              disabled={taking}
              onClick={() => void take()}
            >
              {taking ? "taking…" : "Take over"}
            </button>
          )}
          {blocked && view.canTake && <span class="dim">Take over to type here.</span>}
          {takeError && <span class="err">{takeError}</span>}
        </div>
      )}
      <div class="pane">
        <div class="term" ref={el} />
        {state.kind !== "open" && (
          <div class="pane-note">
            <Note state={state} notRunning={notRunning} />
          </div>
        )}
      </div>
      {/* (From the first render, so the terminal is laid out above it.) */}
      {phone && state.kind !== "not_running" && open && view.kind === "viewer" && (
        <ControlDock
          words={controlWords(view)}
          canTake={view.canTake}
          taking={taking}
          blocked={blocked}
          error={takeError}
          take={() => void take()}
        />
      )}
      {phone && view.kind === "holder" && input && state.kind !== "not_running" && (
        <InputDock
          term={open ? handle.current : null}
          mods={mods}
          paste={() => phone.paste()}
          copy={(t) => phone.copy(t)}
          font={font}
          changeFont={changeFont}
          echo={echo}
          dictate={phone.dictate}
          haptic={phone.haptic}
          mode={mode}
          setMode={pickMode}
          typing={typing}
          draftKey={open?.id ?? null}
        />
      )}
      {phone?.debug && (
        <pre class="term-mirror" aria-label="terminal text">
          {mirror}
        </pre>
      )}
    </div>
  );
}

function Note({ state, notRunning }: { state: PaneState; notRunning: ComponentChildren }) {
  switch (state.kind) {
    case "open":
      return null;
    case "connecting":
      return <p>connecting…</p>;
    case "not_running":
      return <div class="not-running">{notRunning}</div>;
    case "not_found":
      return <p>{state.message || "not found"}</p>;
    case "hidden":
      return <p>closed while hidden</p>;
    case "unauthorized":
      return <p>this link has expired: run `rlord web` again</p>;
    case "retrying":
      return <p>{state.message}: trying again…</p>;
  }
}
