// The phone app's own screens: pairing (scan, name, the six digits) and
// the status screen (`#/status`: the computer, the relay, the connection,
// this phone's keys, notifications and app lock, Unpair, versions), and
// the header's connection line.

import { useEffect, useState } from "preact/hooks";
import { ConfirmButton } from "../components/Actions";
import { NavBar } from "./Session";
import type { ComponentChildren } from "preact";
import {
  connTone,
  connWords,
  deviceName,
  keysWords,
  NAME_MAX,
  type Phone,
  relayName,
  spaced,
} from "../phone";
import type { AppMessage } from "../proto";
import robot from "../assets/robot.png";

export type Send = (m: AppMessage) => void;

/**
 * An empty or waiting state on the phone: the robot (optional), one line,
 * one quieter line (optional), an action (optional), centred.
 */
export function Empty({
  robot: withRobot = false,
  title,
  line,
  action,
}: {
  robot?: boolean;
  title: string;
  line?: ComponentChildren;
  action?: ComponentChildren;
}) {
  return (
    <div class="empty-state">
      {withRobot && <img class="empty-robot" src={robot} alt="" width={72} height={72} />}
      <p class="empty-title">{title}</p>
      {line && <p class="empty-line">{line}</p>}
      {action}
    </div>
  );
}

/** The list's connection line: the state in words, with the host's name. */
export function ConnLine({ phone }: { phone: Phone }) {
  const c = phone.conn.value;
  return <span class={`conn conn-${connTone(c)}`}>{connWords(c)}</span>;
}

/** An inner screen's connection: a dot in its bar, its words for screen readers. */
export function ConnDot({ phone }: { phone: Phone }) {
  const c = phone.conn.value;
  return <span class={`conn-dot conn-${connTone(c)}`} role="img" aria-label={connWords(c)} />;
}

/** Under an inner screen's bar while the connection isn't live: its words. */
export function ConnStrip({ phone }: { phone: Phone }) {
  const c = phone.conn.value;
  const tone = connTone(c);
  if (tone === "ok") return null;
  return (
    <p class={`conn-strip conn-${tone}`} role="status">
      {connWords(c)}
    </p>
  );
}

function NameStep({
  relay,
  name,
  send,
  cancel,
}: {
  relay: string;
  name: string;
  send: Send;
  cancel: () => void;
}) {
  const [n, setN] = useState(name);
  return (
    <form
      class="pair-form"
      onSubmit={(e) => {
        e.preventDefault();
        send({ app: "pair_continue", name: deviceName(n) || name });
      }}
    >
      <p>
        This computer is reached through <strong>{relayName(relay)}</strong>.
      </p>
      <label class="field wide">
        <span class="field-name">A name for this phone</span>
        <input
          type="text"
          value={n}
          maxLength={NAME_MAX}
          autocomplete="off"
          onInput={(e) => setN(e.currentTarget.value)}
        />
      </label>
      <div class="buttons">
        <button type="submit" class="primary">
          Continue
        </button>
        <button type="button" onClick={cancel}>
          Cancel
        </button>
      </div>
    </form>
  );
}

/** Pairing, from the first screen to the six digits. */
export function Pairing({ phone, send }: { phone: Phone; send: Send }) {
  const p = phone.pairing.value;
  const cancel = () => {
    send({ app: "pair_cancel" });
    phone.pairing.value = { kind: "start", reason: null };
  };
  let body;
  switch (p.kind) {
    case "start":
    case "done":
      body = (
        <>
          <p>
            On your computer run <code>rlord relay pair</code> (or open Devices in rlord), then scan
            the code it shows.
          </p>
          {p.kind === "start" && p.reason && <p class="err-line">{p.reason}</p>}
          <button type="button" class="primary big" onClick={() => send({ app: "scan" })}>
            Scan
          </button>
        </>
      );
      break;
    case "scanned":
      body = <NameStep relay={p.relay} name={p.name} send={send} cancel={cancel} />;
      break;
    case "connecting":
      body = (
        <>
          <p>Reaching your computer…</p>
          <button type="button" onClick={cancel}>
            Cancel
          </button>
        </>
      );
      break;
    case "waiting":
      body = (
        <>
          <p>Check that your computer shows</p>
          <p class="code" aria-label={`code ${p.code.split("").join(" ")}`}>
            {spaced(p.code)}
          </p>
          <p>and confirm there.</p>
          <button type="button" onClick={cancel}>
            Cancel
          </button>
        </>
      );
      break;
  }
  return (
    <section class="pair">
      <img class="pair-robot" src={robot} alt="" width={128} height={128} />
      <h1>Pair this phone</h1>
      {body}
    </section>
  );
}

function Toggle({
  label,
  note,
  on,
  set,
}: {
  label: string;
  note: string;
  on: boolean | null;
  set: (v: boolean) => void;
}) {
  return (
    <label class="toggle">
      <span>
        {label}
        <span class="dim small toggle-note">{note}</span>
      </span>
      <input
        type="checkbox"
        role="switch"
        checked={on ?? false}
        disabled={on === null}
        onChange={(e) => set(e.currentTarget.checked)}
      />
    </label>
  );
}

/** This phone and its link to the computer (`#/status`). */
export function StatusScreen({
  phone,
  send,
  trail,
}: {
  phone: Phone;
  send: Send;
  /** The bar's end (the connection dot). */
  trail?: ComponentChildren;
}) {
  useEffect(() => {
    send({ app: "status" });
    // Sets nothing: the shell answers with its settings.
    send({ app: "settings" });
  }, []);
  const st = phone.status.value;
  const c = phone.conn.value;
  const set = phone.settings.value;
  const hello = phone.hello.value;
  const host = st?.host ?? c?.host;
  const relay = st?.relay ?? c?.relay;
  return (
    <section class="view status-screen">
      <NavBar title="This phone" trail={trail} />
      <h2 class="section-head">This computer</h2>
      <dl class="facts">
        <dt>Computer</dt>
        <dd>{host ?? "not paired"}</dd>
        <dt>Relay</dt>
        <dd>{relay ? relayName(relay) : "none"}</dd>
        <dt>Connection</dt>
        <dd>{connWords(c)}</dd>
      </dl>
      <h2 class="section-head">This phone</h2>
      <dl class="facts">
        <dt>Name</dt>
        <dd>
          {st?.device_name ?? "…"}
          {st?.device_id && <span class="dim device-id">{st.device_id}</span>}
        </dd>
        <dt>Keys</dt>
        <dd>{st ? keysWords(st.keys) : "…"}</dd>
      </dl>
      <div class="toggles">
        <Toggle
          label="Notifications"
          note="A count of sessions that need you, when the phone lets the app look (not at once)."
          on={set?.notifications ?? null}
          set={(v) => send({ app: "settings", notifications: v })}
        />
        <Toggle
          label="App lock"
          note={
            set?.platform === "android"
              ? "Your fingerprint, face or screen lock after 5 minutes away."
              : "Face ID, Touch ID or the passcode after 5 minutes away."
          }
          on={set?.app_lock ?? null}
          set={(v) => send({ app: "settings", app_lock: v })}
        />
      </div>
      <p class="versions">
        {st ? `app ${st.version} · API ${st.api.min}–${st.api.max}` : "…"}
        {hello && ` · rlord-web ${hello.version}`}
      </p>
      {host && (
        <div class="actions unpair">
          <ConfirmButton
            label="Unpair this phone"
            danger
            ask="Unpair? Pairing again needs a new code from your computer."
            onConfirm={() => send({ app: "unpair" })}
          />
        </div>
      )}
    </section>
  );
}
