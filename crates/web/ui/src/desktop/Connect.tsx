// The Mac app's remote page before the list: the engine starting, pairing
// with another computer (the engine's own steps, as the phone's pairing
// screens follow them: a code taken, a name, the six digits to confirm on
// that computer), and a host too old for this page. Desktop-styled; the
// phone's screens are views/Phone.tsx's.
//
// How a code reaches the engine is the shell's (`scan`): the Mac app takes
// it pasted (round D of docs/working/mac-app.md), the dev bridge asks the
// host stack for a fresh one.

import { useState } from "preact/hooks";
import { deviceName, NAME_MAX, type Phone, relayName, spaced } from "../phone";
import type { AppMessage } from "../proto";

type Send = (m: AppMessage) => void;

/** The engine is starting (no connection state yet). */
export function Starting() {
  return (
    <section class="connect">
      <p class="hint">starting…</p>
    </section>
  );
}

/** Not inside the app: nothing to connect with. */
export function NoBridge() {
  return (
    <section class="connect">
      <h1>rlord</h1>
      <p class="hint">This page runs inside the rlord app.</p>
    </section>
  );
}

/** The host's rlord is older than this page needs (`MAC_API_MIN`). */
export function TooOld({ host, api }: { host: string; api: number }) {
  return (
    <section class="connect">
      <h1>Update rlord on {host || "the other computer"}</h1>
      <p>
        Its rlord speaks remote API {api}; this app needs a newer one. Run <code>rlord update</code>{" "}
        there, then come back.
      </p>
    </section>
  );
}

/** Pairing with another computer, from the first step to the six digits. */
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
            On the computer you want to reach, run <code>rlord relay pair --text</code> (or open
            Devices in rlord there), then pair with the code it shows.
          </p>
          {p.kind === "start" && p.reason && <p class="err">{p.reason}</p>}
          <div class="buttons">
            <button type="button" class="primary" onClick={() => send({ app: "scan" })}>
              Pair
            </button>
          </div>
        </>
      );
      break;
    case "scanned":
      body = <NameStep relay={p.relay} name={p.name} send={send} cancel={cancel} />;
      break;
    case "connecting":
      body = (
        <>
          <p>Reaching the computer…</p>
          <div class="buttons">
            <button type="button" onClick={cancel}>
              Cancel
            </button>
          </div>
        </>
      );
      break;
    case "waiting":
      body = (
        <>
          <p>Check that the computer shows</p>
          <p class="pair-code" aria-label={`code ${p.code.split("").join(" ")}`}>
            {spaced(p.code)}
          </p>
          <p>and confirm there.</p>
          <div class="buttons">
            <button type="button" onClick={cancel}>
              Cancel
            </button>
          </div>
        </>
      );
      break;
  }
  return (
    <section class="connect">
      <h1>Pair with another computer</h1>
      {body}
    </section>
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
      onSubmit={(e) => {
        e.preventDefault();
        send({ app: "pair_continue", name: deviceName(n) || name });
      }}
    >
      <p>
        That computer is reached through <strong>{relayName(relay)}</strong>.
      </p>
      <label class="field">
        <span class="field-name">A name for this Mac</span>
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
