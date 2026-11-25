// The phone's two ways to type into a pane, pure: Voice (the keyboard
// stays down; a dock with the microphone, the few keys a prompt needs,
// and a draft card for what was said) and Keys (the iOS keyboard types
// straight into the terminal, a key row above it). The mode is the
// device's, kept across panes and restarts; Voice exists only where the
// app can dictate. components/InputDock.tsx draws it; inputMode.test.ts
// checks it.

export type InputMode = "voice" | "keys";

const MODE_KEY = "rlord.inputMode";

type ModeStorage = Pick<Storage, "getItem" | "setItem">;

/** The mode last picked on this device (null: never picked, or unreadable). */
export function loadMode(storage: ModeStorage | null): InputMode | null {
  try {
    const v = storage?.getItem(MODE_KEY);
    return v === "voice" || v === "keys" ? v : null;
  } catch {
    return null;
  }
}

export function saveMode(storage: ModeStorage | null, mode: InputMode): void {
  try {
    storage?.setItem(MODE_KEY, mode);
  } catch {
    // Private mode: this session only.
  }
}

/**
 * The mode in use: the one picked, Voice until one is; always Keys where
 * the app can't dictate (the desktop bridge, a build without the model).
 */
export function modeFor(picked: InputMode | null, dictation: boolean): InputMode {
  if (!dictation) return "keys";
  return picked ?? "voice";
}

/** Whether a tap on the terminal brings the keyboard up (Keys only). */
export function tapTypes(mode: InputMode): boolean {
  return mode === "keys";
}

/** What the draft card holds while it shows (and whether it shows at all). */
export type Card =
  | { kind: "none" }
  /** Listening or making text: the draft so far, then what is being said. */
  | { kind: "live"; draft: string; said: string; listening: boolean }
  /** Text to edit, send or paste (or an empty one being typed into). */
  | { kind: "draft"; text: string };

/**
 * The draft card: shown while dictating, while it holds text, or while
 * it is open to type into; otherwise only the dock shows.
 */
export function cardFor(o: {
  draft: string;
  /** Dictation's words so far (null: not dictating). */
  said: string | null;
  listening: boolean;
  /** Open to type into (Write, or tapped to edit), even when empty. */
  editing: boolean;
}): Card {
  if (o.said !== null) {
    return { kind: "live", draft: o.draft, said: o.said, listening: o.listening };
  }
  if (o.draft || o.editing) return { kind: "draft", text: o.draft };
  return { kind: "none" };
}
