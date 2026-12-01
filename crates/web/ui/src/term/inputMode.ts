// The phone's two ways to type into a pane, pure: the dock (the default:
// the few keys a prompt needs, the microphone where the app dictates, and
// ⌨, which opens the compose card on the iOS keyboard; dictation and
// typing fill the same draft, sent as one paste and Enter) and terminal
// typing (the iOS keyboard types straight into the terminal, a key row
// above it; from the ⋯ sheet's "Type in terminal"). The mode is the
// device's, kept across panes and restarts. The line about the speech
// model (loading, ready, failed) is here too. components/InputDock.tsx
// draws it; inputMode.test.ts checks it.

import type { VoiceStatus } from "../phone";

export type InputMode = "dock" | "terminal";

/**
 * A kept mode as this page reads it: the dock or terminal typing. The
 * older Voice and Keys both mean the dock, which now has the compose card
 * (Keys was the only way to type before it).
 */
export function parseMode(v: unknown): InputMode | null {
  if (v === "terminal") return "terminal";
  if (v === "dock" || v === "voice" || v === "keys") return "dock";
  return null;
}

const MODE_KEY = "rlord.inputMode";

type ModeStorage = Pick<Storage, "getItem" | "setItem">;

/** The mode last picked on this device (null: never picked, or unreadable). */
export function loadMode(storage: ModeStorage | null): InputMode | null {
  try {
    return parseMode(storage?.getItem(MODE_KEY));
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

/** The mode in use: the one picked, the dock until one is (with or without dictation). */
export function modeFor(picked: InputMode | null): InputMode {
  return picked ?? "dock";
}

/** Whether a tap on the terminal brings the keyboard up (terminal typing only). */
export function tapTypes(mode: InputMode): boolean {
  return mode === "terminal";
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
  /** Open to type into (⌨, or tapped to edit), even when empty. */
  editing: boolean;
}): Card {
  if (o.said !== null) {
    return { kind: "live", draft: o.draft, said: o.said, listening: o.listening };
  }
  if (o.draft || o.editing) return { kind: "draft", text: o.draft };
  return { kind: "none" };
}

/** The slim line above the Voice dock about the speech model. */
export type VoiceLine =
  | { kind: "none" }
  /** "Getting voice ready…" (`first`: and that the first time takes longer). */
  | { kind: "loading"; first: boolean }
  /** "Voice ready", briefly, after a load the user saw. */
  | { kind: "ready" }
  /** The load failed: a short error and Retry. */
  | { kind: "failed" };

/**
 * What the line says. Nothing while dictating (the live card says it),
 * nothing for a model that is ready (after its brief note) or not loaded.
 */
export function voiceLine(o: {
  voice: VoiceStatus | null;
  /** Dictating: the live card shows. */
  live: boolean;
  /** The model turned ready a moment ago, while the dock showed. */
  justReady: boolean;
}): VoiceLine {
  if (o.live || !o.voice) return { kind: "none" };
  switch (o.voice.model) {
    case "loading":
      return { kind: "loading", first: o.voice.first };
    case "failed":
      return { kind: "failed" };
    case "ready":
      return o.justReady ? { kind: "ready" } : { kind: "none" };
    case "cold":
      return { kind: "none" };
  }
}

/** Listening before the model is ready: recording, the preview waits for it. */
export function previewWaits(listening: boolean, voice: VoiceStatus | null): boolean {
  return listening && voice?.model === "loading";
}
