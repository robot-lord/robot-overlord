// The phone's input, below the terminal, in one of two modes
// (term/inputMode.ts), kept per device:
//
// - Voice (where the app can dictate; the default there): the keyboard
//   stays down and a tap on the terminal does nothing. A dock: Esc, ↑, ↓,
//   the microphone, ⏎, ⋯ (the other keys, paste, text size, Copy
//   screen) and the switch to Keys. Dictating shows a draft card above
//   the dock with the text so far; on Done the text stays in it, to edit
//   (a tap brings the keyboard up for that edit only), Send (one paste,
//   then Enter), Paste (no Enter) or Clear. Dictating again appends.
//   The shell loads the speech model ahead of the first tap; while it
//   loads, the microphone wears a spinning ring (still tappable: it
//   records at once and the preview starts when the model is ready) and
//   a slim line says so, with Retry if the load fails.
// - Keys: the iOS keyboard types straight into the terminal, with a key
//   row above it (the switch back to Voice first, then Esc, Tab, ⇧Tab,
//   sticky Ctrl and Alt, the arrows, ⏎, ^C, ⋯, and hide or show the
//   keyboard).
//
// Bytes come from term/keys.ts; the terminal sends them only while this
// screen holds the pane (another screen holding it: components/Pane.tsx
// shows ControlDock instead).

import type { ComponentChildren } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { appendDictated, type VoiceStatus } from "../phone";
import type { DictationEvent } from "../proto";
import type { TermHandle } from "../term";
import { cardFor, type InputMode, previewWaits, voiceLine } from "../term/inputMode";
import { type Key, keyBytes, type Mods, PASTE_MAX, tooLong } from "../term/keys";
import { FONT_MAX, FONT_MIN } from "../term/layout";

/** Buttons that keep the keyboard up: no focus change on press. */
const keep = (e: Event): void => e.preventDefault();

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

// Icons: inline SVG paths (24-unit boxes), drawn in the text colour.
const ICON = {
  mic: "M12 14a3 3 0 0 0 3-3V5a3 3 0 0 0-6 0v6a3 3 0 0 0 3 3zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V21h2v-3.08A7 7 0 0 0 19 11h-2z",
  stop: "M7 7h10v10H7z",
  up: "M12 7.5l6.5 6.5-1.4 1.4L12 10.3l-5.1 5.1-1.4-1.4z",
  down: "M12 16.5L5.5 10l1.4-1.4 5.1 5.1 5.1-5.1 1.4 1.4z",
  left: "M7.5 12L14 5.5l1.4 1.4-5.1 5.1 5.1 5.1-1.4 1.4z",
  right: "M16.5 12L10 18.5l-1.4-1.4 5.1-5.1-5.1-5.1L10 5.5z",
  enter:
    "M19 6v5a3 3 0 0 1-3 3H8.8l3.1 3.1-1.4 1.4L5 13l5.5-5.5 1.4 1.4L8.8 12H16a1 1 0 0 0 1-1V6z",
  more: "M6 10.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zm6 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3zm6 0a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z",
  keyboard:
    "M4 6h16a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2zm0 2v8h16V8zm1.5 1.5h2v2h-2zm3.5 0h2v2H9zm3.5 0h2v2h-2zm3.5 0h2v2h-2zM8 13.5h8v1.5H8z",
  hide: "M4 3h16a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zm0 2v7h16V5zm2 1.5h2v2H6zm3.5 0h2v2h-2zm3.5 0h2v2h-2zm3.5 0h2v2h-2zM12 21.5l-3.5-3.5 1.4-1.4 2.1 2.1 2.1-2.1 1.4 1.4z",
  close:
    "M6.4 5l5.6 5.6L17.6 5 19 6.4 13.4 12l5.6 5.6-1.4 1.4-5.6-5.6L6.4 19 5 17.6l5.6-5.6L5 6.4z",
} as const;

function Icon({ d, size = 20 }: { d: string; size?: number }) {
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} aria-hidden="true">
      <path fill="currentColor" d={d} />
    </svg>
  );
}

export function InputDock({
  term,
  mods,
  paste,
  copy,
  font,
  changeFont,
  echo,
  dictate,
  mode,
  setMode,
  typing,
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
  /** Null where the app can't dictate (and on the desktop bridge): Keys only. */
  dictate: Dictate | null;
  mode: InputMode;
  setMode: (m: InputMode) => void;
  /** The terminal has the keyboard (it is up, typing into the pane). */
  typing: boolean;
}) {
  const [draft, setDraft] = useState("");
  // The card's text field has the keyboard (tapped to edit, or Write).
  const [editing, setEditing] = useState(false);
  // Write opened an empty card: focus it on showing.
  const [writeOpen, setWriteOpen] = useState(false);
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
  const line = mode === "voice" ? voiceLine({ voice, live, justReady }) : { kind: "none" as const };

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

  /** The draft into the terminal, as one paste (then Enter if `enter`). */
  const sendDraft = (enter: boolean): void => {
    if (!draft || !term) return;
    if (tooLong(draft)) {
      setNote(`Too long to paste (over ${PASTE_MAX / 1024} KiB).`);
      return;
    }
    if (term.paste(draft, enter)) {
      setDraft("");
      setNote(null);
      setWriteOpen(false);
      if (mode === "voice") blurAll();
    }
  };

  // The switch: Keys brings the keyboard up on the terminal (in this tap,
  // so iOS shows it); Voice takes it down. Dictating carries on into the
  // card either way.
  const switchTo = (m: InputMode): void => {
    setMore(false);
    if (m === "keys") {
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
  // Typing into the card in Voice: the card sits right on the keyboard.
  const rowHidden = mode === "voice" && editing;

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
          send={sendDraft}
          clear={() => {
            setDraft("");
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
              setWriteOpen(true);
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
      {!rowHidden &&
        (mode === "voice" ? (
          <div class="dock-row row-voice" role="toolbar" aria-label="voice input">
            <KeyButton label="Esc" title="Escape" onPress={() => press("esc")} />
            <KeyButton title="up" onPress={() => press("up")}>
              <Icon d={ICON.up} />
            </KeyButton>
            <KeyButton title="down" onPress={() => press("down")}>
              <Icon d={ICON.down} />
            </KeyButton>
            <button
              type="button"
              class={`mic${listening ? " rec" : ""}${starting || working ? " busy" : ""}${
                warming && !live ? " warming" : ""
              }`}
              aria-pressed={listening}
              aria-label={listening ? "stop dictating" : working ? "making text" : "dictate"}
              disabled={working || starting || !dictate}
              onClick={mic}
            >
              <Icon d={listening ? ICON.stop : ICON.mic} size={listening ? 24 : 28} />
            </button>
            <KeyButton title="Enter" onPress={() => press("enter")}>
              <Icon d={ICON.enter} />
            </KeyButton>
            <KeyButton title="more keys" on={more} onPress={() => setMore(!more)} pressed={more}>
              <Icon d={ICON.more} />
            </KeyButton>
            <button
              type="button"
              class="key switch"
              aria-label="Keys: type with the keyboard"
              onClick={() => switchTo("keys")}
            >
              <Icon d={ICON.keyboard} />
            </button>
          </div>
        ) : (
          <div class="dock-row row-keys" role="toolbar" aria-label="terminal keys">
            {dictate && (
              <button
                type="button"
                class="switch voice-switch"
                aria-label="Voice: dictate instead of typing"
                onClick={() => switchTo("voice")}
              >
                <Icon d={ICON.mic} size={18} />
                <span>Voice</span>
              </button>
            )}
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
  act: (what: "paste" | "copy" | "write") => void;
}) {
  const keepFocus = mode === "keys";
  return (
    <div class="sheet" role="group" aria-label="more keys and actions">
      {mode === "voice" && (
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
      <div class="sheet-actions">
        <button
          type="button"
          class="key wide"
          onPointerDown={keepFocus ? keep : undefined}
          onClick={() => act("paste")}
        >
          Paste
        </button>
        <button type="button" class="key wide" onClick={() => act("write")}>
          Write a line
        </button>
        <button
          type="button"
          class="key wide"
          onPointerDown={keepFocus ? keep : undefined}
          onClick={() => act("copy")}
        >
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
  send,
  clear,
  hide,
}: {
  text: string;
  setText: (t: string) => void;
  /** Focus it on showing (Write: the keyboard comes up). */
  focus: boolean;
  setEditing: (on: boolean) => void;
  canSend: boolean;
  send: (enter: boolean) => void;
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
  useEffect(() => () => setEditing(false), []);
  return (
    <form
      class="card draft"
      onSubmit={(e) => {
        e.preventDefault();
        send(true);
      }}
    >
      <textarea
        ref={field}
        rows={1}
        // Filled by dictation: unfocused (the keyboard stays down until
        // a tap). Opened by Write: focused.
        autoFocus={focus}
        placeholder="Type a line, then send"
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
      <div class="card-actions">
        <button type="button" class="ghost" onPointerDown={keep} onClick={clear}>
          Clear
        </button>
        {focused && (
          <button
            type="button"
            class="ghost"
            aria-label="done editing"
            onPointerDown={keep}
            onClick={hide}
          >
            <Icon d={ICON.hide} size={18} />
          </button>
        )}
        <span class="spacer" />
        <button
          type="button"
          title="paste it without Enter"
          disabled={!text || !canSend}
          onPointerDown={keep}
          onClick={() => send(false)}
        >
          Paste
        </button>
        <button
          type="submit"
          class="primary fill"
          disabled={!text || !canSend}
          onPointerDown={keep}
        >
          Send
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
