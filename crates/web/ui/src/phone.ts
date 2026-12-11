// The phone app's own state, from the engine's and shell's events: the
// connection, pairing, the outbox, the status screen's facts and the
// shell's settings. The words the screens use for them are here too,
// pure, so tests read them by event sequence.

import { signal } from "@preact/signals";
import type {
  AppEvent,
  ConnEvent,
  ConnKind,
  DictationEvent,
  Hello,
  OutboxItem,
  PairingEvent,
  SettingsEvent,
  StatusEvent,
  VoiceModel,
} from "./proto";

/** What the pairing screens show. */
export type PairScreen =
  /** Unpaired: how to start, and Scan. `reason`: why the last try ended. */
  | { kind: "start"; reason: string | null }
  /** The QR read: the relay's origin and a name, then Continue. */
  | { kind: "scanned"; relay: string; name: string }
  | { kind: "connecting" }
  /** The six digits to check on the computer. */
  | { kind: "waiting"; code: string }
  | { kind: "done" };

/** A device name: at most this many characters. */
export const NAME_MAX = 40;

/** The name as sent: trimmed, at most 40 characters. */
export function deviceName(s: string): string {
  // (By code points, as the engine counts.)
  return Array.from(s.trim()).slice(0, NAME_MAX).join("");
}

/** The pairing screen after `ev`. */
export function pairStep(ev: PairingEvent): PairScreen {
  switch (ev.state) {
    case "scanned":
      return { kind: "scanned", relay: ev.relay ?? "", name: deviceName(ev.name ?? "") };
    case "connecting":
      return { kind: "connecting" };
    case "waiting":
      return { kind: "waiting", code: ev.code ?? "" };
    case "done":
      return { kind: "done" };
    case "rejected":
      return { kind: "start", reason: ev.reason ?? "Your computer turned this device down." };
    case "failed":
      return { kind: "start", reason: ev.reason ?? "Pairing failed." };
  }
}

/** A relay's origin as people read it: without its scheme. */
export function relayName(origin: string): string {
  return origin.replace(/^[a-z][a-z0-9+.-]*:\/\//i, "").replace(/\/$/, "");
}

/** "123 456". */
export function spaced(code: string): string {
  return /^\d{6}$/.test(code) ? `${code.slice(0, 3)} ${code.slice(3)}` : code;
}

/** Which screen the app shows. */
export type Screen = "starting" | "pair" | "main";

export function screen(conn: ConnEvent | null, pair: PairScreen): Screen {
  if (pair.kind === "scanned" || pair.kind === "connecting" || pair.kind === "waiting") {
    return "pair";
  }
  if (!conn) return "starting";
  if (conn.state === "unpaired" || conn.state === "revoked") return "pair";
  return "main";
}

/** The host's name, or a stand-in. */
function hostName(c: { host?: string } | null): string {
  return c?.host || "your computer";
}

/** The connection in words, with the host's name (the header). */
export function connWords(c: ConnEvent | null): string {
  if (!c) return "starting…";
  const host = hostName(c);
  const base = ((): string => {
    switch (c.state) {
      case "unpaired":
        return "not paired";
      case "offline":
        return "no network";
      case "connecting":
        return `connecting to ${host}…`;
      case "relay":
        return `reached the relay, waiting for ${host}…`;
      case "host_offline":
        return `${host} is offline`;
      case "live":
        return `${host}: connected`;
      case "wrong_relay":
        return `the relay isn't the one ${host} uses: pair again`;
      case "revoked":
        return c.expired
          ? `this device's pairing with ${host} expired`
          : `${host} no longer knows this device`;
      case "update_app":
        return `update this app to talk to ${host}`;
      case "update_host":
        return `update rlord on ${host}`;
      case "suspended":
        return "the relay suspended this device";
    }
  })();
  return c.detail ? `${base} (${c.detail})` : base;
}

/** A state the user has to act on (the header shows it as an error). */
export function connBad(k: ConnKind): boolean {
  return (
    k === "wrong_relay" ||
    k === "revoked" ||
    k === "update_app" ||
    k === "update_host" ||
    k === "suspended"
  );
}

/**
 * How the connection looks (a class only, never behaviour): `ok` live;
 * `wait` still trying (no event yet, connecting, at the relay); `down`
 * nothing works until something outside the app changes (no network,
 * the computer offline); `bad` what `connBad` is (pair again, update).
 */
export type ConnTone = "ok" | "wait" | "down" | "bad";

export function connTone(c: ConnEvent | null): ConnTone {
  if (!c) return "wait";
  if (connBad(c.state)) return "bad";
  if (c.state === "live") return "ok";
  return c.state === "offline" || c.state === "host_offline" ? "down" : "wait";
}

/** Where the keys are, in words. */
export function keysWords(k: StatusEvent["keys"]): string {
  return k === "hardware"
    ? "in the phone's secure hardware"
    : "in software (no secure hardware: a simulator or debug build)";
}

/**
 * The page's box, from the visual viewport: the part of the screen the
 * keyboard leaves. phone.css lays the app over it, so the key row stays
 * above the keyboard.
 */
export function viewportVars(vv: { height: number; offsetTop: number }): Record<string, string> {
  return {
    "--vvh": `${Math.max(0, Math.round(vv.height))}px`,
    "--vvtop": `${Math.max(0, Math.round(vv.offsetTop))}px`,
  };
}

/**
 * The keyboard is up: it takes more of the screen than the browser's own
 * bars could (the app sits over what it leaves; the dock drops its
 * home-indicator padding then).
 */
export function keyboardUp(inner: number, visible: number): boolean {
  return inner - visible > 120;
}

/** A request waiting in the outbox, as the list's line says it. */
export function waitingWords(i: OutboxItem): string {
  const what = i.op === "overlord.new_session" ? "New session" : i.op;
  const text = i.text ? `: ${i.text}` : "";
  switch (i.state) {
    case "waiting":
      return `${what}${text} · waiting to be sent`;
    case "sent":
      return `${what}${text} · sent, waiting for your computer`;
    case "running":
      return `${what}${text} · your computer has it`;
    case "interrupted":
      return `${what}${text} · may not have reached your computer`;
    case "failed":
      return `${what}${text} · ${i.error?.message ?? "failed"}`;
  }
}

/** The speech model's state, as the input dock shows it. */
export interface VoiceStatus {
  model: VoiceModel;
  /** The first load of this install (it takes longer). */
  first: boolean;
}

/** The shell can dictate on the phone (its speech model is bundled). */
export function canDictate(s: SettingsEvent | null): boolean {
  return s?.dictation === true;
}

/**
 * The shell plays haptics (`{app: "haptic"}`): the iOS app. Not the
 * desktop bridge, nor a browser.
 */
export function canHaptic(s: SettingsEvent | null): boolean {
  return s?.platform === "ios";
}

/** How much of the text so far the listening strip shows: its end. */
export const DICTATION_TAIL = 140;

/** The end of `text`, cut at a word, for the two-line listening strip. */
export function dictationTail(text: string, max = DICTATION_TAIL): string {
  if (text.length <= max) return text;
  const cut = text.slice(text.length - max);
  const space = cut.indexOf(" ");
  return `…${space >= 0 && space < max / 4 ? cut.slice(space + 1) : cut}`;
}

/** Dictated text after what the draft card already holds. */
export function appendDictated(have: string, said: string): string {
  const t = said.trim();
  if (!t) return have;
  if (!have) return t;
  return /\s$/.test(have) ? have + t : `${have} ${t}`;
}

/** What the listening strip says while nothing has been heard yet. */
export function dictationWords(ev: DictationEvent): string {
  switch (ev.state) {
    case "listening":
      if (ev.text) return dictationTail(ev.text);
      return ev.model === "loading" ? "Listening (voice is getting ready)…" : "Listening…";
    case "working":
      return ev.text ? `${dictationTail(ev.text)} …` : "Making text…";
    case "error":
      return ev.message;
    case "done":
    case "idle":
    case "model":
      return "";
  }
}

/** A debug build of the app (or the desktop bridge): panes mirror their text for UI tests. */
export function debugBuild(s: SettingsEvent | null): boolean {
  return s?.debug === true || s?.platform === "bridge";
}

/** The phone's own state, as signals. */
export class Phone {
  readonly conn = signal<ConnEvent | null>(null);
  readonly pairing = signal<PairScreen>({ kind: "start", reason: null });
  readonly outbox = signal<OutboxItem[]>([]);
  readonly status = signal<StatusEvent | null>(null);
  readonly settings = signal<SettingsEvent | null>(null);
  /** The host's last hello (its version, for the status screen). */
  readonly hello = signal<Hello | null>(null);
  /** On-device dictation's last event (null: nothing under way or to show). */
  readonly dictation = signal<DictationEvent | null>(null);
  /** The shell's speech model, from the last event that said (null: not yet heard). */
  readonly voice = signal<VoiceStatus | null>(null);

  /** The shell's back swipe (`back`): set by the page to go back. */
  onBack: (() => void) | null = null;

  apply(ev: AppEvent): void {
    switch (ev.event) {
      case "conn": {
        const was = this.conn.peek();
        this.conn.value = ev;
        if (ev.state === "revoked") {
          const host = hostName(ev.host ? ev : was);
          this.pairing.value = {
            kind: "start",
            reason: ev.expired
              ? `This device's pairing with ${host} expired. Pair it again to use it.`
              : `This device is no longer paired with ${host}. Pair it again to use it.`,
          };
        } else if (ev.state === "unpaired" && this.pairing.peek().kind === "done") {
          this.pairing.value = { kind: "start", reason: null };
        }
        if (ev.state === "unpaired") this.hello.value = null;
        return;
      }
      case "pairing":
        this.pairing.value = pairStep(ev);
        return;
      case "outbox":
        this.outbox.value = ev.items;
        return;
      case "status":
        this.status.value = ev;
        return;
      case "settings":
        this.settings.value = ev;
        return;
      case "paste":
        // (RemoteTransport answers its `paste()` with it.)
        return;
      case "back":
        this.onBack?.();
        return;
      case "dictation":
        if (ev.model) this.voice.value = { model: ev.model, first: ev.first === true };
        // (A model event changes nothing under way.)
        if (ev.state !== "model") this.dictation.value = ev.state === "idle" ? null : ev;
        return;
    }
  }
}
