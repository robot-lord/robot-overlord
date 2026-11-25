// The phone's key row, above the keyboard: one scrolling row of 44-point
// keys (the microphone when the app can dictate, Esc, Tab, ⇧Tab, sticky
// Ctrl and Alt, the arrows, ⏎, ^C, Paste, the compose line, hide the
// keyboard; then the font steps and Copy screen). The compose line is an
// ordinary text field (autocorrect, dictation, emoji) sent as one paste,
// then Enter. The microphone dictates on the phone without the keyboard:
// a slim strip shows the text so far, and the text lands in the compose
// line, unfocused, to edit or send. Bytes come from term/keys.ts; the
// terminal sends them only while this screen holds the pane.

import { useEffect, useRef, useState } from "preact/hooks";
import { appendDictated, dictationWords } from "../phone";
import type { DictationEvent } from "../proto";
import type { TermHandle } from "../term";
import { type Key, keyBytes, type Mods, PASTE_MAX, tooLong } from "../term/keys";
import { FONT_MAX, FONT_MIN } from "../term/layout";

/** Buttons that keep the keyboard up: no focus change on press. */
const keep = (e: Event): void => e.preventDefault();

const KEYS: { key: Key; label: string; title: string }[] = [
  { key: "esc", label: "Esc", title: "Escape" },
  { key: "tab", label: "Tab", title: "Tab" },
  { key: "backtab", label: "⇧Tab", title: "Shift-Tab (Claude Code's mode)" },
];
const ARROWS: { key: Key; label: string; title: string }[] = [
  { key: "left", label: "←", title: "left" },
  { key: "down", label: "↓", title: "down" },
  { key: "up", label: "↑", title: "up" },
  { key: "right", label: "→", title: "right" },
];

/** On-device dictation, by the app's shell (only where it can dictate). */
export interface Dictate {
  /** The shell's last event (null: nothing under way). */
  state: DictationEvent | null;
  start(): void;
  stop(): void;
  cancel(): void;
  /** Forget a handled `done` or `error`. */
  clear(): void;
}

export function KeyRow({
  term,
  mods,
  paste,
  copy,
  font,
  changeFont,
  echo,
  dictate,
}: {
  /** None until the pane is open: the row is there, its keys do nothing. */
  term: TermHandle | null;
  mods: Mods;
  paste: () => Promise<string | null>;
  copy: (text: string) => void;
  font: number;
  changeFont: (by: -1 | 1) => void;
  /** The last key-to-echo time (ms), for the read-out. */
  echo: number | null;
  /** Null where the app can't dictate (and on the desktop bridge). */
  dictate: Dictate | null;
}) {
  const [composing, setComposing] = useState(false);
  const [composeText, setComposeText] = useState("");
  // Opened by ✎ to type: focused. Filled by dictation: the keyboard stays down.
  const [composeFocus, setComposeFocus] = useState(true);
  const [note, setNote] = useState<string | null>(null);
  const said = dictate?.state ?? null;
  const listening = said?.state === "listening";
  const working = said?.state === "working";
  // Tapped, before the shell's first answer (the microphone permission's
  // prompt the first time).
  const [starting, setStarting] = useState(false);

  // What dictation made lands in the compose line; an error is a note.
  useEffect(() => {
    if (!dictate || !said) return;
    setStarting(false);
    if (said.state === "done") {
      if (said.text.trim()) {
        setComposeText((t) => appendDictated(t, said.text));
        setComposeFocus(false);
        setComposing(true);
      }
      dictate.clear();
    } else if (said.state === "error") {
      setNote(said.message);
      dictate.clear();
    }
  }, [said]);
  // Leaving the pane while it listens drops what was said.
  const live = useRef(false);
  live.current = starting || listening || working;
  useEffect(
    () => () => {
      if (live.current) dictate?.cancel();
    },
    [],
  );

  const mic = (): void => {
    if (!dictate || working || starting) return;
    if (listening) {
      dictate.stop();
      return;
    }
    setNote(null);
    setStarting(true);
    // The keyboard goes down (the terminal's or the compose line's): the
    // strip and the terminal keep the screen.
    term?.blur();
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    dictate.start();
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

  return (
    <div class="keys-wrap">
      {dictate && (starting || listening || working) && (
        <div class="dictation" role="status" aria-live="polite">
          <span class={`dictation-dot${listening ? "" : " working"}`} aria-hidden="true" />
          <span class="dictation-text">{said ? dictationWords(said) : "Starting…"}</span>
          {listening && (
            <button type="button" class="primary" onClick={() => dictate.stop()}>
              Done
            </button>
          )}
          <button
            type="button"
            aria-label="cancel dictation"
            onClick={() => {
              setStarting(false);
              dictate.cancel();
            }}
          >
            ✕
          </button>
        </div>
      )}
      {composing && term && (
        <Compose term={term} text={composeText} setText={setComposeText} focus={composeFocus} />
      )}
      {note && (
        <p class="err keys-note" role="status">
          {note}
        </p>
      )}
      <div
        class={`keys${term ? "" : " off"}`}
        role="toolbar"
        aria-label="terminal keys"
        aria-disabled={!term}
      >
        {dictate && (
          <button
            type="button"
            class={`mic${listening ? " on rec" : ""}`}
            aria-pressed={listening}
            aria-label={listening ? "stop dictating" : "dictate"}
            title="dictate on this phone"
            disabled={working || starting}
            onPointerDown={keep}
            onClick={mic}
          >
            <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">
              <path
                fill="currentColor"
                d="M12 14a3 3 0 0 0 3-3V5a3 3 0 0 0-6 0v6a3 3 0 0 0 3 3zm5-3a5 5 0 0 1-10 0H5a7 7 0 0 0 6 6.92V21h2v-3.08A7 7 0 0 0 19 11h-2z"
              />
            </svg>
          </button>
        )}
        {KEYS.map((k) => (
          <button type="button" title={k.title} onPointerDown={keep} onClick={() => press(k.key)}>
            {k.label}
          </button>
        ))}
        <button
          type="button"
          class={mods.ctrl ? "on" : ""}
          aria-pressed={mods.ctrl}
          title="Ctrl for the next key"
          onPointerDown={keep}
          onClick={() => toggle("ctrl")}
        >
          Ctrl
        </button>
        <button
          type="button"
          class={mods.alt ? "on" : ""}
          aria-pressed={mods.alt}
          title="Alt for the next key"
          onPointerDown={keep}
          onClick={() => toggle("alt")}
        >
          Alt
        </button>
        {ARROWS.map((k) => (
          <button
            type="button"
            title={k.title}
            aria-label={k.title}
            onPointerDown={keep}
            onClick={() => press(k.key)}
          >
            {k.label}
          </button>
        ))}
        <button type="button" title="Enter" onPointerDown={keep} onClick={() => press("enter")}>
          ⏎
        </button>
        <button type="button" title="Ctrl-C" onPointerDown={keep} onClick={() => press("ctrl_c")}>
          ^C
        </button>
        <button type="button" onPointerDown={keep} onClick={() => void pasteNow()}>
          Paste
        </button>
        <button
          type="button"
          class={composing ? "on" : ""}
          aria-pressed={composing}
          title="type a line in a text field, sent as one paste"
          onClick={() => {
            setComposeFocus(true);
            setComposing(!composing);
          }}
        >
          ✎
        </button>
        <button type="button" aria-label="hide the keyboard" onClick={() => term?.blur()}>
          ⌄
        </button>
        <button
          type="button"
          aria-label="smaller text"
          disabled={font <= FONT_MIN}
          onPointerDown={keep}
          onClick={() => changeFont(-1)}
        >
          A−
        </button>
        <button
          type="button"
          aria-label="larger text"
          disabled={font >= FONT_MAX}
          onPointerDown={keep}
          onClick={() => changeFont(1)}
        >
          A+
        </button>
        <button type="button" onPointerDown={keep} onClick={() => term && copy(term.text())}>
          Copy screen
        </button>
        {echo !== null && <span class="dim echo">{echo} ms</span>}
      </div>
    </div>
  );
}

/** The compose line: a text field, sent as one paste then Enter (or without). */
function Compose({
  term,
  text,
  setText,
  focus,
}: {
  term: TermHandle;
  text: string;
  setText: (t: string) => void;
  /** Focus it on opening (the keyboard comes up). */
  focus: boolean;
}) {
  const [error, setError] = useState<string | null>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  // Grows with its text (typed or dictated), up to the CSS max-height.
  useEffect(() => {
    const el = field.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, [text]);
  const send = (enter: boolean): void => {
    if (!text) return;
    if (tooLong(text)) {
      setError(`Too long to paste (over ${PASTE_MAX / 1024} KiB).`);
      return;
    }
    if (term.paste(text, enter)) {
      setText("");
      setError(null);
    }
  };
  return (
    <form
      class="compose"
      onSubmit={(e) => {
        e.preventDefault();
        send(true);
      }}
    >
      <textarea
        ref={field}
        rows={1}
        // Opened to be typed in: the keyboard comes up (not when the
        // microphone filled it).
        autoFocus={focus}
        placeholder="type or dictate, then send"
        aria-label="compose a line"
        value={text}
        onInput={(e) => {
          setText(e.currentTarget.value);
          setError(null);
        }}
      />
      <button type="submit" class="primary" disabled={!text}>
        Send
      </button>
      <button
        type="button"
        title="paste it without Enter"
        disabled={!text}
        onClick={() => send(false)}
      >
        Paste
      </button>
      {error && <p class="err compose-err">{error}</p>}
    </form>
  );
}
