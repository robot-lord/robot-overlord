// The phone's input, below the terminal, in one of two modes
// (term/inputMode.ts), kept per device:
//
// - The dock (the default): the keyboard stays down and a tap on the
//   terminal does nothing. Esc, ↑, ↓, the microphone (where the app
//   dictates), ⏎, ⋯ (the other keys, paste, text size, Copy screen, Type
//   in terminal) and ⌨, which opens the compose card on the iOS keyboard
//   (a plain text area: third-party keyboards work). Dictating shows the
//   card with the text so far; typing and dictating fill the same draft,
//   kept per session (term/compose.ts). Send is one paste, a short gap,
//   then Enter, and the draft stays until the pane's screen shows it
//   arrived ("Not sure it arrived" otherwise, to send again or clear; in
//   the app a haptic says so too, as it does a refused Send);
//   Paste (no Enter); Clear. The shell loads the speech model ahead of the
//   first tap; while it loads, the microphone wears a spinning ring (still
//   tappable: it records at once and the preview starts when the model is
//   ready) and a slim line says so, with Retry if the load fails.
// - Terminal typing: the iOS keyboard types straight into the terminal,
//   with a key row above it (Dock, back to the dock, first; then Esc, Tab,
//   ⇧Tab, sticky Ctrl and Alt, the arrows, ⏎, ^C, ⋯, and hide or show the
//   keyboard).
//
// Bytes come from term/keys.ts; the terminal sends them only while this
// screen holds the pane (another screen holding it: components/Pane.tsx
// shows ControlDock instead).

import type { ComponentChildren } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { appendDictated, type VoiceStatus } from "../phone";
import type { DictationEvent, HapticKind } from "../proto";
import type { TermHandle } from "../term";
import { deliverFelt, draftOf, keepDraft } from "../term/compose";
import { cardFor, type InputMode, previewWaits, voiceLine } from "../term/inputMode";
import { type Key, keyBytes, type Mods, PASTE_MAX, tooLong } from "../term/keys";
import { FONT_MAX, FONT_MIN } from "../term/layout";
import { ICON, Icon } from "./icons";

/** Buttons that keep the keyboard up: no focus change on press. */
const keep = (e: Event): void => e.preventDefault();

/** How long after a touch's pointerup its click is swallowed. */
const GHOST_CLICK_MS = 800;

/**
 * Swallow the click that follows a touch already acted on: by then the
 * keyboard may have gone down and moved the dock, and the click would land
 * on whatever moved under the finger (a key, Clear).
 */
function swallowNextClick(x: number, y: number): void {
  const stop = (e: MouseEvent): void => {
    // (Only the touch's own click, where it ended: the next tap elsewhere
    // is the user's.)
    if (Math.abs(e.clientX - x) > 24 || Math.abs(e.clientY - y) > 24) return;
    e.preventDefault();
    e.stopPropagation();
    done();
  };
  const done = (): void => {
    window.removeEventListener("click", stop, true);
    clearTimeout(timer);
  };
  const timer = setTimeout(done, GHOST_CLICK_MS);
  window.addEventListener("click", stop, true);
}

/**
 * A card button's handlers. A touch acts on its own pointerup, which goes
 * to the button it began on (implicit capture), so a tap still lands when
 * the keyboard goes down meanwhile and the card moves under the finger;
 * the click after it is swallowed. A mouse or a keyboard acts on click.
 * The press never takes the focus.
 */
function tap(act: () => void) {
  return {
    onPointerDown: keep,
    onMouseDown: keep,
    onPointerUp: (e: PointerEvent) => {
      if (e.pointerType === "mouse" || (e.currentTarget as HTMLButtonElement).disabled) return;
      swallowNextClick(e.clientX, e.clientY);
      act();
    },
    onClick: act,
  };
}

/** On-device dictation, by the app's shell (only where it can dictate). */
export interface Dictate {
  /** The shell's last event (null: nothing under way). */
  state: DictationEvent | null;
  /** The speech model's state (null: not heard yet). */
  voice: VoiceStatus | null;
  start(): void;
  stop(): void;
  cancel(): void;
  /** Forget a handled `done` or `error`. */
  clear(): void;
  /** Load the model again after a failed load. */
  warm(): void;
}

/** How long "Voice ready" shows after a load the user saw. */
const READY_NOTE_MS = 1500;

export function InputDock({
  term,
  mods,
  paste,
  copy,
  font,
  changeFont,
  echo,
  dictate,
  haptic,
  mode,
  setMode,
  typing,
  draftKey,
}: {
  /** None until the pane is open: the dock is there, its keys do nothing. */
  term: TermHandle | null;
  mods: Mods;
  paste: () => Promise<string | null>;
  copy: (text: string) => void;
  font: number;
  changeFont: (by: -1 | 1) => void;
  /** The last key-to-echo time (ms), for the read-out. */
  echo: number | null;
  /** Null where the app can't dictate (and on the desktop bridge): the dock without the microphone. */
  dictate: Dictate | null;
  /** A haptic, by the app's shell (null: none, as on the desktop bridge). */
  haptic: ((kind: HapticKind) => void) | null;
  mode: InputMode;
  setMode: (m: InputMode) => void;
  /** The terminal has the keyboard (it is up, typing into the pane). */
  typing: boolean;
  /** Whose draft this is (the pane's session): it outlives the pane. */
  draftKey: string | null;
}) {
  const [draft, setDraft] = useState(() => draftOf(draftKey));
  useEffect(() => keepDraft(draftKey, draft), [draftKey, draft]);
  // The card's text field has the keyboard (tapped to edit, or ⌨).
  const [editing, setEditing] = useState(false);
  // ⌨ opened the card (maybe empty): focus it on showing.
  const [writeOpen, setWriteOpen] = useState(false);
  // The last Send: under way, not sure it arrived, or refused.
  const [sending, setSending] = useState<"idle" | "sending" | "unsure" | "refused">("idle");
  // Focused in ⌨'s tap, so iOS brings the keyboard up; the card's field
  // takes the focus over as it shows.
  const proxy = useRef<HTMLTextAreaElement>(null);
  const mounted = useRef(true);
  useEffect(
    () => () => {
      mounted.current = false;
    },
    [],
  );
  const [more, setMore] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const said = dictate?.state ?? null;
  const listening = said?.state === "listening";
  const working = said?.state === "working";
  // Tapped, before the shell's first answer (the microphone permission's
  // prompt the first time).
  const [starting, setStarting] = useState(false);
  const live = starting || listening || working;
  const voice = dictate?.voice ?? null;
  const warming = voice?.model === "loading";

  // "Voice ready" for a moment after a load the dock showed.
  const [justReady, setJustReady] = useState(false);
  const lastModel = useRef(voice?.model);
  useEffect(() => {
    const was = lastModel.current;
    lastModel.current = voice?.model;
    if (was !== "loading" || voice?.model !== "ready") return;
    setJustReady(true);
    const t = setTimeout(() => setJustReady(false), READY_NOTE_MS);
    return () => clearTimeout(t);
  }, [voice?.model]);
  const line = mode === "dock" ? voiceLine({ voice, live, justReady }) : { kind: "none" as const };

  // What dictation made lands in the draft; an error is a note.
  useEffect(() => {
    if (!dictate || !said) return;
    setStarting(false);
    if (said.state === "done") {
      if (said.text.trim()) setDraft((t) => appendDictated(t, said.text));
      dictate.clear();
    } else if (said.state === "error") {
      setNote(said.message);
      dictate.clear();
    }
  }, [said]);
  // Leaving the pane while it listens drops what was said.
  const liveRef = useRef(false);
  useEffect(() => {
    liveRef.current = live;
  }, [live]);
  useEffect(
    () => () => {
      if (liveRef.current) dictate?.cancel();
    },
    [],
  );

  // The live text keeps its end in view as it grows.
  const liveText = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    const el = liveText.current;
    if (el) el.scrollTop = el.scrollHeight;
  });

  const blurAll = (): void => {
    term?.blur();
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
  };

  const mic = (): void => {
    if (!dictate || working || starting) return;
    if (listening) {
      dictate.stop();
      return;
    }
    setNote(null);
    setMore(false);
    setStarting(true);
    // The keyboard goes down (the terminal's or the card's): the card and
    // the terminal keep the screen.
    blurAll();
    dictate.start();
  };
  const cancel = (): void => {
    setStarting(false);
    dictate?.cancel();
  };

  const press = (key: Key): void => {
    if (!term) return;
    const bytes = keyBytes(key, { ...mods, appCursor: term.appCursor() });
    // ^C stands alone; the others use the sticky modifiers up.
    if (key !== "ctrl_c" && (mods.ctrl || mods.alt)) term.setMods({ ctrl: false, alt: false });
    term.send(bytes);
  };
  const toggle = (m: keyof Mods): void => term?.setMods({ ...mods, [m]: !mods[m] });

  const pasteNow = async (): Promise<void> => {
    setNote(null);
    if (!term) return;
    const t = await paste();
    if (t === null) setNote("Couldn't read the clipboard.");
    else if (!t) setNote("The clipboard is empty.");
    else if (tooLong(t)) setNote(`Too long to paste (over ${PASTE_MAX / 1024} KiB).`);
    else term.paste(t, false);
  };

  /**
   * Paste (no Enter): the draft into the terminal as one paste, gone from
   * the card once handed over.
   */
  const pasteDraft = (): void => {
    if (!draft || !term) return;
    if (tooLong(draft)) {
      setNote(`Too long to paste (over ${PASTE_MAX / 1024} KiB).`);
      return;
    }
    if (term.paste(draft, false)) {
      setDraft("");
      setNote(null);
      setSending("idle");
      setWriteOpen(false);
      if (mode === "dock") blurAll();
    }
  };

  /**
   * Send: paste, a short gap, Enter (term/compose.ts). The draft stays
   * until the screen shows it arrived; not sure, it stays with Send again.
   */
  const sendDraft = async (): Promise<void> => {
    if (!draft || !term || sending === "sending") return;
    if (tooLong(draft)) {
      setNote(`Too long to paste (over ${PASTE_MAX / 1024} KiB).`);
      return;
    }
    const text = draft;
    const t = term;
    setNote(null);
    setSending("sending");
    if (mode === "dock") blurAll();
    const r = await deliverFelt(
      text,
      {
        paste: (x) => t.paste(x, false),
        enter: () => t.send("\r"),
        screen: () => t.bottomText(),
        linked: () => t.link.state.kind === "open",
      },
      haptic,
    );
    if (!mounted.current) return;
    if (r === "arrived") {
      // (Unless it was edited meanwhile.)
      setDraft((d) => (d === text ? "" : d));
      setSending("idle");
      setWriteOpen(false);
    } else {
      setSending(r);
    }
  };

  /** ⌨: the compose card, focused, with the keyboard up (in this tap). */
  const compose = (): void => {
    setMore(false);
    proxy.current?.focus();
    setWriteOpen(true);
  };

  // The switch: terminal typing brings the keyboard up on the terminal (in
  // this tap, so iOS shows it); the dock takes it down. Dictating carries
  // on into the card either way.
  const switchTo = (m: InputMode): void => {
    setMore(false);
    if (m === "terminal") {
      term?.setTapToType(true);
      term?.focus();
    } else {
      term?.setTapToType(false);
      blurAll();
    }
    setMode(m);
  };

  const card = cardFor({
    draft,
    said: live ? (said?.state === "listening" || said?.state === "working" ? said.text : "") : null,
    listening: listening || starting,
    editing: editing || writeOpen,
  });
  // Typing into the card in the dock: the card sits right on the keyboard.
  const rowHidden = mode === "dock" && editing;

  return (
    <div class={`dock-wrap mode-${mode}${term ? "" : " off"}`}>
      {card.kind === "live" && (
        <div class="card live" role="status" aria-live="polite">
          <div class="card-head">
            <span class={`card-dot${listening || starting ? "" : " working"}`} aria-hidden="true" />
            <span class="card-title">{working ? "Making text…" : "Listening"}</span>
            {!working && previewWaits(listening || starting, voice) && (
              <span class="card-wait">— preview starts when voice is ready</span>
            )}
          </div>
          <p class="card-text" ref={liveText}>
            {card.draft && <span>{card.draft} </span>}
            <span class={card.said ? "said" : "said placeholder"}>
              {card.said || waitWords(said)}
            </span>
          </p>
          <div class="card-actions">
            <button type="button" class="ghost" aria-label="cancel dictation" onClick={cancel}>
              <Icon d={ICON.close} size={18} />
              <span>Cancel</span>
            </button>
            <span class="spacer" />
            <button
              type="button"
              class="primary fill"
              disabled={!listening}
              onClick={() => dictate?.stop()}
            >
              Done
            </button>
          </div>
        </div>
      )}
      {card.kind === "draft" && (
        <Draft
          text={card.text}
          setText={(t) => {
            setDraft(t);
            setNote(null);
          }}
          focus={writeOpen}
          setEditing={setEditing}
          canSend={term !== null}
          sending={sending}
          send={() => void sendDraft()}
          pasteIt={pasteDraft}
          clear={() => {
            setDraft("");
            setSending("idle");
            setWriteOpen(false);
            blurAll();
          }}
          hide={() => {
            blurAll();
            if (!draft) setWriteOpen(false);
          }}
        />
      )}
      {more && (
        <More
          mode={mode}
          mods={mods}
          press={press}
          toggle={toggle}
          font={font}
          changeFont={changeFont}
          echo={echo}
          act={(what) => {
            setMore(false);
            if (what === "paste") void pasteNow();
            else if (what === "copy") {
              if (term) copy(term.text());
            } else {
              switchTo("terminal");
            }
          }}
        />
      )}
      {note && (
        <p class="err dock-note" role="status">
          {note}
        </p>
      )}
      {line.kind !== "none" && (
        <div class={`voice-line ${line.kind}`} role="status">
          {line.kind === "loading" && (
            <p>
              Getting voice ready…
              {line.first && (
                <span class="dim"> First time on this phone takes a little longer.</span>
              )}
            </p>
          )}
          {line.kind === "ready" && <p>Voice ready</p>}
          {line.kind === "failed" && (
            <>
              <p class="err">Voice didn't load.</p>
              <button type="button" class="ghost" onClick={() => dictate?.warm()}>
                Retry
              </button>
            </>
          )}
        </div>
      )}
      {/* (Focused by ⌨'s tap, for the keyboard; never seen.) */}
      {mode === "dock" && (
        <textarea class="focus-proxy" ref={proxy} tabIndex={-1} aria-hidden="true" />
      )}
      {!rowHidden &&
        (mode === "dock" ? (
          <div
            class={`dock-row row-voice${dictate ? "" : " no-mic"}`}
            role="toolbar"
            aria-label="input dock"
          >
            <KeyButton label="Esc" title="Escape" onPress={() => press("esc")} />
            <KeyButton title="up" onPress={() => press("up")}>
              <Icon d={ICON.up} />
            </KeyButton>
            <KeyButton title="down" onPress={() => press("down")}>
              <Icon d={ICON.down} />
            </KeyButton>
            {dictate && (
              <button
                type="button"
                class={`mic${listening ? " rec" : ""}${starting || working ? " busy" : ""}${
                  warming && !live ? " warming" : ""
                }`}
                aria-pressed={listening}
                aria-label={listening ? "stop dictating" : working ? "making text" : "dictate"}
                disabled={working || starting}
                onClick={mic}
              >
                <Icon d={listening ? ICON.stop : ICON.mic} size={listening ? 24 : 28} />
              </button>
            )}
            <KeyButton title="Enter" onPress={() => press("enter")}>
              <Icon d={ICON.enter} />
            </KeyButton>
            <KeyButton title="more keys" on={more} onPress={() => setMore(!more)} pressed={more}>
              <Icon d={ICON.more} />
            </KeyButton>
            <button
              type="button"
              class="key compose"
              aria-label="Compose: type a message"
              onClick={compose}
            >
              <Icon d={ICON.keyboard} />
            </button>
          </div>
        ) : (
          <div class="dock-row row-keys" role="toolbar" aria-label="terminal keys">
            <button
              type="button"
              class="switch voice-switch"
              aria-label="Dock: back to compose and voice"
              onClick={() => switchTo("dock")}
            >
              <Icon d={ICON.back} size={18} />
              <span>Dock</span>
            </button>
            <div class="keys-scroll">
              <KeyButton label="Esc" title="Escape" keepFocus onPress={() => press("esc")} />
              <KeyButton label="Tab" title="Tab" keepFocus onPress={() => press("tab")} />
              <KeyButton
                label="⇧Tab"
                title="Shift-Tab (Claude Code's mode)"
                keepFocus
                onPress={() => press("backtab")}
              />
              <KeyButton
                label="Ctrl"
                title="Ctrl for the next key"
                keepFocus
                on={mods.ctrl}
                pressed={mods.ctrl}
                onPress={() => toggle("ctrl")}
              />
              <KeyButton
                label="Alt"
                title="Alt for the next key"
                keepFocus
                on={mods.alt}
                pressed={mods.alt}
                onPress={() => toggle("alt")}
              />
              <KeyButton title="left" keepFocus onPress={() => press("left")}>
                <Icon d={ICON.left} />
              </KeyButton>
              <KeyButton title="down" keepFocus onPress={() => press("down")}>
                <Icon d={ICON.down} />
              </KeyButton>
              <KeyButton title="up" keepFocus onPress={() => press("up")}>
                <Icon d={ICON.up} />
              </KeyButton>
              <KeyButton title="right" keepFocus onPress={() => press("right")}>
                <Icon d={ICON.right} />
              </KeyButton>
              <KeyButton title="Enter" keepFocus onPress={() => press("enter")}>
                <Icon d={ICON.enter} />
              </KeyButton>
              <KeyButton label="^C" title="Ctrl-C" keepFocus onPress={() => press("ctrl_c")} />
            </div>
            <KeyButton
              title="more"
              keepFocus
              on={more}
              pressed={more}
              onPress={() => setMore(!more)}
            >
              <Icon d={ICON.more} />
            </KeyButton>
            {/* Both keep the focus on press: a blur on touch would swap
                this button for the other before its click lands. */}
            {typing ? (
              <KeyButton
                key="hide"
                title="hide the keyboard"
                keepFocus
                onPress={() => term?.blur()}
              >
                <Icon d={ICON.hide} />
              </KeyButton>
            ) : (
              <KeyButton
                key="show"
                title="show the keyboard"
                keepFocus
                onPress={() => term?.focus()}
              >
                <Icon d={ICON.keyboard} />
              </KeyButton>
            )}
          </div>
        ))}
    </div>
  );
}

/** What the live card says before any words. */
function waitWords(said: DictationEvent | null): string {
  if (said?.state === "listening") return "Say it, then Done.";
  if (said?.state === "working") return "…";
  return "Starting…";
}

/** One key: a label or an icon (then `title` is its accessible name). */
function KeyButton({
  label,
  title,
  onPress,
  keepFocus = false,
  on = false,
  pressed,
  children,
}: {
  label?: string;
  title: string;
  onPress: () => void;
  /** Keep the keyboard up when pressed (Keys). */
  keepFocus?: boolean;
  /** Shown as on (a sticky modifier, an open sheet). */
  on?: boolean;
  /** For a toggle: aria-pressed. */
  pressed?: boolean;
  children?: ComponentChildren;
}) {
  return (
    <button
      type="button"
      class={`key${on ? " on" : ""}`}
      title={title}
      aria-label={label ? undefined : title}
      aria-pressed={pressed}
      onPointerDown={keepFocus ? keep : undefined}
      onClick={onPress}
    >
      {label ?? children}
    </button>
  );
}

/** The ⋯ sheet: what doesn't fit the row. */
function More({
  mode,
  mods,
  press,
  toggle,
  font,
  changeFont,
  echo,
  act,
}: {
  mode: InputMode;
  mods: Mods;
  press: (k: Key) => void;
  toggle: (m: keyof Mods) => void;
  font: number;
  changeFont: (by: -1 | 1) => void;
  echo: number | null;
  act: (what: "paste" | "copy" | "terminal") => void;
}) {
  const keepFocus = mode === "terminal";
  return (
    <div class="sheet" role="group" aria-label="more keys and actions">
      {mode === "dock" && (
        <div class="sheet-grid">
          <KeyButton label="Tab" title="Tab" onPress={() => press("tab")} />
          <KeyButton label="⇧Tab" title="Shift-Tab" onPress={() => press("backtab")} />
          <KeyButton title="left" onPress={() => press("left")}>
            <Icon d={ICON.left} />
          </KeyButton>
          <KeyButton title="right" onPress={() => press("right")}>
            <Icon d={ICON.right} />
          </KeyButton>
          <KeyButton
            label="Ctrl"
            title="Ctrl for the next key"
            on={mods.ctrl}
            pressed={mods.ctrl}
            onPress={() => toggle("ctrl")}
          />
          <KeyButton
            label="Alt"
            title="Alt for the next key"
            on={mods.alt}
            pressed={mods.alt}
            onPress={() => toggle("alt")}
          />
          <KeyButton label="^C" title="Ctrl-C" onPress={() => press("ctrl_c")} />
          <KeyButton label="Del" title="Delete (backspace)" onPress={() => press("backspace")} />
        </div>
      )}
      <div class={`sheet-actions${mode === "dock" ? "" : " two"}`}>
        <button
          type="button"
          class="key wide"
          onPointerDown={keepFocus ? keep : undefined}
          onClick={() => act("paste")}
        >
          <Icon d={ICON.paste} size={18} />
          Paste
        </button>
        {mode === "dock" && (
          <button type="button" class="key wide" onClick={() => act("terminal")}>
            <Icon d={ICON.keyboard} size={18} />
            Type in terminal
          </button>
        )}
        <button
          type="button"
          class="key wide"
          onPointerDown={keepFocus ? keep : undefined}
          onClick={() => act("copy")}
        >
          <Icon d={ICON.copy} size={18} />
          Copy screen
        </button>
      </div>
      <div class="sheet-font">
        <span class="dim">Text size</span>
        <button
          type="button"
          class="key"
          aria-label="smaller text"
          disabled={font <= FONT_MIN}
          onPointerDown={keepFocus ? keep : undefined}
          onClick={() => changeFont(-1)}
        >
          A−
        </button>
        <span class="font-px">{font}</span>
        <button
          type="button"
          class="key"
          aria-label="larger text"
          disabled={font >= FONT_MAX}
          onPointerDown={keepFocus ? keep : undefined}
          onClick={() => changeFont(1)}
        >
          A+
        </button>
        {echo !== null && <span class="dim echo">{echo} ms</span>}
      </div>
    </div>
  );
}

/** The draft card: dictated (or written) text to edit, send or paste. */
function Draft({
  text,
  setText,
  focus,
  setEditing,
  canSend,
  sending,
  send,
  pasteIt,
  clear,
  hide,
}: {
  text: string;
  setText: (t: string) => void;
  /** Focus it on showing (⌨: the keyboard comes up). */
  focus: boolean;
  setEditing: (on: boolean) => void;
  canSend: boolean;
  /** The last Send: under way, not sure it arrived, refused. */
  sending: "idle" | "sending" | "unsure" | "refused";
  send: () => void;
  pasteIt: () => void;
  clear: () => void;
  /** Put the keyboard away (keep the text). */
  hide: () => void;
}) {
  const field = useRef<HTMLTextAreaElement>(null);
  const [focused, setFocused] = useState(false);
  // Grows with its text, up to the CSS max-height.
  useEffect(() => {
    const el = field.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, [text]);
  // Opened by ⌨: the field takes the focus (and the keyboard ⌨'s tap
  // brought up). Filled by dictation: unfocused, the keyboard stays down.
  useEffect(() => {
    if (focus) field.current?.focus();
  }, [focus]);
  useEffect(() => () => setEditing(false), []);
  const busy = sending === "sending";
  return (
    <form
      class={`card draft${sending === "unsure" || sending === "refused" ? " unsure" : ""}`}
      onSubmit={(e) => {
        e.preventDefault();
        send();
      }}
    >
      <textarea
        ref={field}
        rows={1}
        placeholder="Type a message, then Send"
        aria-label="draft"
        value={text}
        onFocus={() => {
          setFocused(true);
          setEditing(true);
        }}
        onBlur={() => {
          setFocused(false);
          setEditing(false);
        }}
        onInput={(e) => setText(e.currentTarget.value)}
      />
      {sending === "unsure" && (
        <p class="draft-note" role="status">
          Not sure it arrived. Send again, or Clear.
        </p>
      )}
      {sending === "refused" && (
        <p class="draft-note" role="status">
          Another screen holds this pane: Take over to send.
        </p>
      )}
      <div class="card-actions">
        <button type="button" class="ghost" {...tap(clear)}>
          Clear
        </button>
        {focused && (
          <button type="button" class="ghost" aria-label="done editing" {...tap(hide)}>
            <Icon d={ICON.hide} size={18} />
          </button>
        )}
        <span class="spacer" />
        <button
          type="button"
          title="paste it without Enter"
          disabled={!text || !canSend || busy}
          {...tap(pasteIt)}
        >
          Paste
        </button>
        <button
          type="button"
          class="primary fill"
          disabled={!text || !canSend || busy}
          {...tap(send)}
        >
          {busy ? "Sending…" : sending === "unsure" ? "Send again" : "Send"}
        </button>
      </div>
    </form>
  );
}

/** Another screen holds the pane: who, and Take over, where the input goes. */
export function ControlDock({
  words,
  canTake,
  taking,
  blocked,
  error,
  take,
}: {
  words: string;
  canTake: boolean;
  taking: boolean;
  blocked: boolean;
  error: string | null;
  take: () => void;
}) {
  return (
    <div class={`dock-wrap control${blocked ? " attention" : ""}`}>
      <div class="dock-row control-row" role="status">
        <span class="control-who">
          {words}
          {blocked && canTake && <span class="dim"> · Take over to type here.</span>}
          {error && <span class="err"> · {error}</span>}
        </span>
        {canTake && (
          <button type="button" class="primary fill" disabled={taking} onClick={take}>
            {taking ? "Taking…" : "Take over"}
          </button>
        )}
      </div>
    </div>
  );
}
