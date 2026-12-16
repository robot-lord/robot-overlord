// The Mac app's remote page before the list: the engine starting, pairing
// with another computer (the engine's own steps, as the phone's pairing
// screens follow them: a code taken, a name, the six digits to confirm on
// that computer), and a host too old for this page. Desktop-styled; the
// phone's screens are views/Phone.tsx's.
//
// The code is pasted (`rlord relay pair --text` on the host prints it):
// the page hands it to the shell (`pair_code`), which gives it to the
// engine with this Mac's name as the default device name. The Mac has no
// camera to scan with (docs/working/mac-app.md, call 5).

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
      body = <CodeStep reason={p.kind === "start" ? p.reason : null} send={send} />;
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

/** A code (`RLORD1:…`) pasted in: the first step. */
function CodeStep({ reason, send }: { reason: string | null; send: Send }) {
  const [code, setCode] = useState("");
  const c = code.trim();
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (c) send({ app: "pair_code", code: c });
      }}
    >
      <p>
        On the computer you want to reach, run <code>rlord relay pair --text</code> (or open Devices
        in rlord there), and paste the code it shows.
      </p>
      {reason && <p class="err">{reason}</p>}
      <label class="field">
        <span class="field-name">Pairing code</span>
        <input
          type="text"
          value={code}
          placeholder="RLORD1:…"
          spellcheck={false}
          autocomplete="off"
          onInput={(e) => setCode(e.currentTarget.value)}
        />
      </label>
      <div class="buttons">
        <button type="submit" class="primary" disabled={!c}>
          Pair
        </button>
      </div>
    </form>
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
