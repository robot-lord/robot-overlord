**Status:** in progress (plan written 2026-12-11 on `review/e2e-crypto`, from PR #110's `feat/mac-app`; phase 1, the formats in the core, is built (see "Phase 1 notes"); the spikes in phase 0 are not run; phases 2 to 8 are not started)

# Pairing approval and hardware-bound devices

Two features and one protocol change, decided by the maintainer after the
security review (`e2e-review.md`: M1, M2, L7, L8, M4).

1. **Approval key.** Admitting a device, letting it type again, and
   creating or replacing the approval key need the user at the host:
   Touch ID (or the login password) on a Mac, a passphrase on Linux.
2. **Hardware-bound device identity.** The host learns a device-bound
   P-256 key at pairing and checks a signature by it on every live
   connection.

The goal is to stop unauthorized access. A hostile relay that denies
service is a low concern (M3 was accepted).

No time estimates anywhere in this plan: phases are ordered, and each is
described by size and shape.

## 1. Threat statement

### What the approval key stops

- A process on the host (an agent session, a prompt injection) running
  `rlord relay confirm`, calling the daemon's socket (`relay.confirm`),
  or faking a terminal. Today only the terminal check stands in the way
  (`crates/rlord/src/relay_cmd.rs:252-257`, which says so itself).
- A process that edits `remote/devices.json` to add a device, to turn
  `input` on, or to lengthen `expires_at`. The plugin ignores an entry
  without a valid signature.
- A view-only device being given typing again by anyone but the user.
- A revoked device's old signed entry being pasted back, unless the
  attacker also removes its tombstone (see "What it does not stop").

### What the approval key does not stop

- **Same-user code that replaces the approval key file and the device
  list together.** Both are files the user can write. The plugin has no
  place to keep a verifying key that the user's own processes cannot
  replace: `rlord-web` is not team-signed, so it has no keychain access
  group. This holds for both holders.
- **Restoring the whole `remote/` folder from an older copy.** A revoked
  device comes back with it. No file-only design stops this: a counter
  or a tombstone is one more file to restore.
- **Same-user code that reads `remote/host.key`.** It can pose as the
  host to paired devices. Unchanged by this plan.
- **macOS holder:** the login password is accepted in place of Touch ID
  (`.userPresence`). Someone who knows that password and sits at the
  Mac can approve. Malware cannot answer the system dialog, but it can
  ask for it again and again until the user gives in; the dialog's text
  (device name and code) is the defence.
- **Linux holder:** a keylogger, or anything that reads the terminal or
  the page field, learns the passphrase and can approve from then on.
  The encrypted key file can be attacked offline; Argon2id only slows
  that. A process with a pseudo-terminal can run the
  forgotten-passphrase reset and choose its own passphrase; that
  unpairs every device and raises a notice on every surface, so it is
  loud, but it is not stopped.
- A leaked QR (M2). The attacker's device connects first; the approval
  dialog then shows the attacker's device name and code. The user must
  still compare the code. Unchanged, but the last step now needs a
  touch or a passphrase rather than `y`.

### What the device-bound key (A) stops and does not stop

- Stops: someone who has the device's X25519 static key (it is in
  memory while the engine runs: L7) and a relay that cooperates or is
  compromised. Today the relay alone checks the Enclave-held relay key;
  the host stores only its fingerprint (`devices.rs:29-30`). With A the
  host itself checks a signature by a non-extractable key on every live
  session and on every mailbox request.
- Does not stop: code running as the app on the device (it can ask the
  Enclave to sign); anyone holding the unlocked device, without B.

### B, D and C

- **B (presence):** the genuine app makes the bound key with an access
  control that needs Face ID or Touch ID, satisfied once per app
  unlock. The host cannot check this without attestation. What the
  setting promises: "the host asks the device for it, and an unmodified
  rlord app obeys". With C the host also knows the app is unmodified.
- **D (hardware only):** refuses a device that offers no bound key.
  Without C it stops honest software clients only (`rlord-device`); a
  modified client can offer a software key and call it bound.
- **C (App Attest):** Apple certifies that the key belongs to an
  unmodified build of an accepted App ID on real Apple hardware. It does
  not prove the phone is not jailbroken beyond what App Attest itself
  detects.

## 2. Decisions made on the maintainer's behalf

Each is flagged again where it applies. Open questions are in section 12.

| # | Decision | Why |
| --- | --- | --- |
| P1 | Per-entry signed grants with a serial, deletion on removal, and a tombstone set. Not a signed whole list. | Section 3. |
| P2 | No approval key means no device is admitted. An unsigned (existing) list is ignored. | Otherwise deleting the key file is a downgrade. |
| P3 | macOS: a Swift shim linked into `rlord-web` by `crates/web/build.rs`. | One binary; no change to the tarball, the installers or the tap. |
| P4 | A Mac without a Secure Enclave (and a CI virtual machine) uses the passphrase holder. | One fallback, already built for Linux. |
| P5 | The passphrase travels CLI or TUI to the daemon's socket to the plugin. The daemon forwards it and keeps nothing. | The `rlord` binary has no way to reach the plugin except through the daemon. |
| P6 | Approval is asynchronous in the plugin; `confirm` answers "waiting" for the Enclave holder. | The actor is one thread (`crates/web/src/remote/mod.rs:344-354`). |
| P7 | Reset needs the old key when it works; otherwise a terminal-only `--forgot-passphrase`. | "Forgotten passphrase means reset and re-pair." |
| P8 | The bound key is a separate Enclave key. | Section 5. |
| P9 | The Noise handshakes and prologue do not change. The proof is a signature over the handshake hash in the device's first frame. | Old clients keep working; handshake vectors stay. |
| P10 | Mailbox requests from a bound device carry a signed envelope. | Section 5. |
| P11 | B means presence once per app unlock. | Per signature would prompt on every reconnect. |
| P12 | `pair_device` is hidden from worker sessions. | A worker under prompt injection is the M1 threat. |
| P13 | `pair_device` returns nothing of the offer; the surface starts the pairing. | The pairing string never reaches the daemon's tool layer. |

## 3. The approval key

### Holders

One trait in a new module `crates/web/src/remote/approval/`:

    trait Holder {
        fn kind(&self) -> &'static str;          // "enclave" | "passphrase"
        fn public(&self) -> [u8; 65];            // SEC1 uncompressed P-256
        fn sign(&self, msg: &[u8], ask: &Ask) -> Result<[u8; 64], Refused>;
    }
    struct Ask { reason: String, passphrase: Option<Zeroizing<String>> }
    enum Refused { NeedsPassphrase, WrongPassphrase, Cancelled, NoUi, Failed(String) }

`sign` blocks; the actor calls it on `tokio::task::spawn_blocking`.
Signatures are ECDSA P-256 over SHA-256, 64 bytes `r || s` (a DER
signature from CryptoKit is converted with
`rlord_relay_proto::auth::raw_signature`, `crates/relay-proto/src/auth.rs:132`).
Verification is `auth::verify` (`auth.rs:82`); `crates/web` already
depends on `rlord-relay-proto`.

**Enclave holder (macOS with a Secure Enclave).**
`SecureEnclave.P256.Signing.PrivateKey(accessControl:)` with
`kSecAttrAccessibleWhenUnlockedThisDeviceOnly` and
`[.privateKeyUsage, .userPresence]`, as the spike did
(`/private/tmp/claude-501/s/980629979918/scratchpad/se-spike/main.swift`).
The key's `dataRepresentation` is kept in the key file and reloaded with
an `LAContext` whose `localizedReason` is the dialog text. The shim
(`crates/web/approval/approval.swift`) exports three C functions:
`rlord_approval_available() -> bool`,
`rlord_approval_create(out_blob, out_public) -> status`,
`rlord_approval_sign(blob, msg, reason, no_ui, out_sig) -> status`.
It names no network API.

**Passphrase holder (Linux; any Mac without an Enclave).** A P-256
private scalar from the OS random source, sealed with
ChaCha20-Poly1305 under an Argon2id key (64 MiB, 3 passes, 1 lane,
16-byte salt). Associated data: `"rlord-approval/1 key" | public`. After
opening, the derived public key must equal the stored one. Five wrong
passphrases in a row lock approvals for 60 seconds (in memory).

**Test holder.** A plain key file with no secret, selected by
`RLORD_APPROVAL_HOLDER=test`. The override and the holder are compiled
only under `debug_assertions`; a release build has neither.
`RLORD_APPROVAL_HOLDER=passphrase` (debug only) forces the passphrase
holder on a Mac, and `RLORD_APPROVAL_KDF=fast` (debug only) lowers the
Argon2 cost for tests.

### The key file: `remote/approval.json` (0600)

    {"v":1,"holder":"enclave","public":"<b64 65>","blob":"<b64>","made":<unix s>}
    {"v":1,"holder":"passphrase","public":"<b64 65>","made":<unix s>,
     "kdf":{"alg":"argon2id","m_kib":65536,"t":3,"p":1,"salt":"<b64 16>"},
     "nonce":"<b64 12>","sealed":"<b64 48>"}

`keys::reset` (`crates/web/src/remote/keys.rs:119-126`) deletes it with
the rest of the folder. An Enclave key lives nowhere else, so deleting
the blob destroys it.

### What needs an approval

| Command | Gated | Notes |
| --- | --- | --- |
| `relay.confirm`, `device.confirm` | yes | signs the new device's grant |
| `relay.input` on, `device.input` on | yes | signs a new grant with typing |
| first `relay.setup` (no approval key yet) | yes | makes the key, then one signature to prove the user is there |
| `relay.setup` with `reset` | yes | old key signs when it can; see P7 |
| `relay.setup <address>` with a key already there | no | |
| `relay.pair`, `relay.pair_cancel` | no | |
| `relay.revoke`, `relay.reject`, `relay.input` off, `relay.disable`, `device.leave`, expiry | no | never gated |

### The device list: `remote/devices.json`, version 2

    {"v":2,"next_serial":9,"revoked":[3,5],
     "devices":[{
       "serial":8,"id":"…","name":"…","static":"<b64 32>","relay_fp":"<b64 32>",
       "bound":"<b64 65>",          // absent: software-key device
       "flags":3,                   // bit0 hardware declared, bit1 presence asked, bit2 attested
       "paired_at":…, "expires_at":…,   // expires_at absent: never
       "input_commit":"<b64 32>",   // all zero: can never type under this grant
       "attest":"<b64 32>",         // phase 7; absent before
       "sig":"<b64 64>",
       "input_open":"<b64 32>",     // unsigned; absent: view-only
       "last_seen":…                // unsigned
     }]}

**Signed bytes of a grant.** Label, then each field as a `u16`
big-endian length and its bytes (the relay transcripts' encoding,
`e2e-protocol.md` §1):

    "rlord-approval/1 device"
    approval public key (65)
    host static public key (32)
    relay pin fingerprint (32)
    serial (u64 big-endian, 8)
    device static (32)
    relay_fp (32)
    bound public key (65, or empty)
    flags (1)
    paired_at (u64, 8)
    expires_at (u64, 8; 0 for never)
    input_commit (32)
    attest digest (32, or empty)
    name (UTF-8, as stored)

`input_commit = SHA-256("rlord-approval/1 input" | serial (8) | input_open)`.

**An entry is admitted only when all of these hold:**

1. an approval key file exists and `sig` verifies under its public key
   over the bytes above, built with this host's static key and pin;
2. `serial < next_serial` and `serial` is not in `revoked`;
3. its lifetime has not ended (`Device::lapsed`, `devices.rs:60-62`);
4. no other admitted entry has the same `id` or `relay_fp` with a higher
   serial.

It may type only when, in addition, `input_open` is present and hashes
to `input_commit`. An entry that fails rule 1 or 2 is reported with
`approved: false`, is on no allow-list, and is found by neither
`by_fp` nor `may_type`.

**Operations.**

- *Confirm:* serial = `next_serial`, a fresh `input_open`, sign, add,
  `next_serial += 1`, save (synced, as today: `devices.rs:91-99`).
- *Revoke, `device.leave`, unused-device expiry:* delete the entry and
  add its serial to `revoked` (the newest 256 are kept).
- *Input off:* delete `input_open`. No signature.
- *Input on:* a new grant for the same device: new serial, new
  `input_open`, new signature; the old serial goes to `revoked`.
- *Lifetime:* signed. There is no command that lengthens one (pair
  again); an edited `expires_at` breaks the signature and the device is
  refused.

**Why per-entry grants and not a signed whole list (P1).** Removals are
never gated, so they cannot be signed. Under a whole-list signature a
revoked device stays inside a valid signed list, and the revoke is an
unsigned mark beside it: deleting the mark brings the device back, with
no old copy needed. With per-entry grants the revoke deletes the
signature itself. Bringing the device back then needs a copy of the
entry made before the revoke, and the tombstone makes that copy
insufficient by itself. The same reasoning gives the input commitment:
a view-only switch stored as an unsigned flag over a grant that says
"may type" could be flipped back by an edit; deleting the opening
cannot. A signed revocation was rejected because it would gate
removals.

**What still gets through:** an old entry pasted back together with an
edit that removes its serial from `revoked`; and the whole folder
restored. Section 1 says so.

### An existing, unsigned list (P2)

`Devices::load` (`devices.rs:79-89`) reads a version 1 file (a bare
array) as entries with no signature. None is admitted: the relay gets
an empty allow-list, each device is closed with 4403, and its engine
forgets the pairing (M3's behaviour, accepted). The Devices screens
list them as "not approved"; `revoke` removes them. `relay.status`
carries `approval_key: null` and the error line reads "no approval key
yet: run `rlord relay setup <address>`, then pair your devices again".
No migration code. There are only the maintainer's two installs.

### Flow in the plugin (P6)

- `Actor` (`mod.rs:201-249`) gains `approval: Option<Box<dyn Holder>>`
  (loaded in `start`, `mod.rs:264-271`) and
  `approving: Option<Approving>` (one at a time: what, the entry to
  sign, the command's reply id).
- `command` (`mod.rs:1036-1095`) no longer answers a gated command
  itself. It builds the bytes, starts the holder on a blocking thread
  and returns. `Input::Command` (`mod.rs:345-353`) replies at once with
  `{"approval":{"state":"waiting","holder":"enclave"}}` for the Enclave
  holder; for the passphrase holder it replies when the signature is
  done (`{"device":…}` or the error), or at once with
  `{"approval":{"state":"needs_passphrase"}}` when none was sent.
- A new `Input::Approved { n, result }` applies the signature: it
  checks the thing approved is still there (the same pending device by
  static key and code; the device still listed for `input on`),
  verifies the signature, saves, and for a pairing runs the rest of
  today's `confirm` (`pairing.rs:309-336`). If the pending device left
  or timed out meanwhile (`CONFIRM_TTL`, `pairing.rs:24`), the
  signature is dropped and nothing is stored.
- `state()` (`mod.rs:1139-1177`) adds `approval_key`
  (`{"holder","fingerprint"}` or null), `approval`
  (`{"what":"pair"|"input"|"setup"|"reset","device","state":
  "waiting"|"refused"|"failed","message"}` or null), and per device
  `approved`, `hardware`, `presence`, `attested`.
- A gated command that arrives while another approval waits is refused:
  "another approval is waiting".

### Flow in the daemon

- `forward` (`crates/daemon/src/relay.rs:347-371`) keeps `REPLY_WAIT`
  (10 s, `relay.rs:45`) for everything but a command carrying a
  passphrase, which waits 30 s (Argon2 plus disk).
- `confirm` and `input` (`relay.rs:252-254`, `:293-302`) pass
  `passphrase` through when present and never log it. The daemon does
  no crypto and links no crypto crate; `check-deps` still holds that.
- `normalize` (`relay.rs:504-546`) keeps the new fields, clipped.
- `remote_state` (`relay.rs:395-463`) raises a notice when `approval`
  becomes `waiting` ("approve at this computer"), and when the approval
  key's fingerprint changes between two reports ("remote access was
  reset: every device was unpaired").
- `plugin::WEB_PROTOCOL` goes from 5 to 6: the reply to `confirm`
  changed shape.

### The passphrase on its way (P5)

- CLI: read from `/dev/tty` with echo off. Never from stdin, an
  argument or the environment. No controlling terminal: refuse, as
  today.
- TUI: a masked field on the Devices screen.
- Local page and the Mac app in local mode: a password field in the
  confirm dialog; the page sends it as `device.confirm`'s `passphrase`.
- It crosses the daemon's Unix socket (0600) and the `web.subscribe`
  stream to the plugin. Nothing stores or logs it; the plugin holds it
  in a `Zeroizing` string until the key is opened.

## 4. The robot may start a pairing

### The tool

`pair_device` in `crates/daemon/src/mcp.rs`, one optional argument
`expires` (the CLI's durations). It calls a new `ui.pair` in
`crates/daemon/src/ui.rs`, modelled on `ui.keys`:

- It picks a screen on the computer (a terminal or a local page), never
  a paired device. With none: an error, "no rlord screen is open on the
  computer: open rlord there, or run `rlord relay pair`".
- It sends that screen the UI command
  `{"cmd":"devices","pair":{"lifetime":<s>|null}}`. The TUI opens its
  Devices screen and does what `p` does (`Act::Pair`,
  `crates/tui/src/relay.rs:41-53`, `:347`); the page opens Devices and
  calls `device.pair` (`Devices.tsx:321`).
- It answers `{"opened":"devices","on":"terminal"|"web"}`. The daemon's
  tool layer never holds the offer, so the pairing string cannot be in
  the answer (P13). `get_ui_state` gains nothing about the offer.
- `relay.*` stays unreachable through `Daemon::rpc`; `ui.pair` is a
  `ui.` method and sends a command, it does not call `relay::pair`.

### Classification

- Not in `READ_ONLY_TOOLS` (`mcp.rs:40`); added to the mutating list the
  tests walk.
- In `WORKER_HIDDEN` (`mcp.rs:75`), reason: "pairing is started on the
  user's word to the overlord; a worker has no call to" (P12).
- Mentioned in `overlord.md` (a test fails otherwise).

### Wording

`crates/daemon/src/overlord.md:543-546` becomes:

> - When the user asks in words to pair a phone or another computer,
>   call `pair_device`: it opens the Devices screen on the computer with
>   a new code. You never see the code. The user scans it and approves
>   the device at the computer (Touch ID or their approval passphrase).
>   You cannot approve a device and must not try: never run `rlord relay
>   pair`, `confirm`, `input` or `setup`.

`session_tools::lookup_section` (`crates/daemon/src/session_tools.rs:350-351`)
and the session server's `instructions`
(`crates/rlord/src/main.rs:2843`) keep their rule unchanged: workers
still never pair.

### CLAUDE.md, proposed rewording

Replace "Pairing, confirming and revoking devices are user-only: never
an MCP tool, never a remote op (the one exception: a device may unpair
itself, `device.leave`)." with:

> Approving a device (`confirm`), letting one type again (`input on`),
> and creating or replacing the approval key take an approval-key
> operation by the user at the host (Touch ID or a passphrase): never
> an MCP tool, never a remote op, and the plugin admits no device whose
> grant the approval key did not sign. Revoking is user-only too (the
> one exception: a device may unpair itself, `device.leave`). Starting
> a pairing is the user's, or the overlord's when asked in words
> (`pair_device`): the tool only opens the Devices screen on the
> computer and never returns the pairing string.

## 5. Hardware-bound device identity

### A separate key (P8)

The bound key is a new Enclave P-256 key per paired host, not the relay
identity key.

- B's access control is fixed when a key is made. The relay key must
  sign at every relay connect, including a background check while the
  phone is locked (`AfterFirstUnlock`, `apps/ios/rlord/Keys.swift:38-44`).
  A key that needs presence cannot do that.
- Key separation: one key, one protocol. The relay key signs
  `"rlord-relay/1 peer"` transcripts; the bound key signs only
  `"rlord-e2e/1 bound …"` ones.
- That the relay sees the relay key's public half is no reason either
  way; a public key signs nothing.

### Pairing (additive; the QR does not change)

1. The device's first frame gains a marker:
   `{"event":"pair","name","key","bound":true}` (engine,
   `crates/e2e-client/src/machine/mod.rs:2160`). An old host ignores it.
2. The host's answer gains `want`:
   `{"event":"pair","state":"waiting","code","want":{"bound":true,
   "presence":<B>,"attest":"none"|"optional"|"required"}}`
   (`pairing.rs:242-245`). An old device ignores it. A new state is not
   possible: an old engine treats any unknown state as a rejection
   (`machine/mod.rs:2186`).
3. A device that sent the marker makes the bound key as `want` says and
   sends, on the same session:
   `{"event":"pair_bound","key":"<b64 65>","flags":<u8>,"sig":"<b64 64>",
   "attest":"<b64>"?}`. `sig` is by the bound key over:

       "rlord-e2e/1 bound pair"
       handshake hash (32)
       bound public key (65)
       device relay public key (65)
       flags (1)

4. The host (`Phase::PairWaiting`, `pairing.rs:247-255`, which today
   only decrypts and discards) verifies it and puts the key and flags
   on `Pending` (`pairing.rs:42-50`). The pending device is reported to
   the daemon only then, so the prompt can say what kind of key it has.
   A device that sent the marker and no `pair_bound` within 10 s (30 s
   when `want.attest` is not `none`) is rejected. A device without the
   marker is a software-key device and is reported at once.
5. The approval signs the grant with the bound key and flags in it.
   `pair_done` on the device (`machine/mod.rs:2190-2227`) stores the
   bound key's label and flags in its `Record`
   (`crates/e2e-client/src/store.rs:46-75`; `RECORD_VERSION` goes up).

### Live sessions (kind 2)

The Noise handshake and its prologue
(`crates/e2e/src/handshake.rs:77-91`) are unchanged (P9). The device's
first frame becomes:

    {"event":"hello","bound_sig":"<b64 64>"}

signed by the bound key over:

    "rlord-e2e/1 bound live"
    handshake hash (32)
    bound public key (65)

- Device: `machine/mod.rs:1290-1298` keeps `Established.handshake_hash`
  (public, `handshake.rs:177`) before `into_session`, signs, then sends.
  A signing failure (locked, under B) closes the link and reports
  "unlock to connect"; nothing is retried until the app says it is
  unlocked.
- Host: `reconnect` (`crates/web/src/remote/session.rs:310-337`) keeps
  the hash in `Phase::AwaitHello`. In the hello arm
  (`session.rs:240-283`), when the device's grant has `bound`, a missing
  or wrong `bound_sig` drops the link ("no bound-key proof") and is
  audited. This is the downgrade rule: the requirement comes from the
  signed grant, so nobody can strip it by editing a file or a frame.
- The hash covers the prologue (version, kind, relay, channel id), both
  ephemerals, and the PSK made from the ML-KEM exchange; a signature
  cannot be replayed into another session, kind or relay. The three
  labels keep the bound key's signatures apart.
- The protocol version byte stays 1. Nothing about the handshake bytes
  changes, so the existing vectors stand.

### Mailbox (kind 3) (P10)

- Mailbox keying runs inside a live session that has already proved the
  bound key (`session.rs:448-470`). It needs no signature of its own.
- Mailbox requests arrive later, with no live session, sealed under
  keys the device keeps in software. Without a check, stolen mailbox
  state and a cooperating relay could send `overlord.new_session`,
  which starts an agent with the sender's text. So a bound device wraps
  each mailbox request:

      {"signed":"<b64 of the request's JSON bytes>","sig":"<b64 64>"}

  signed over:

      "rlord-e2e/1 bound request"
      channel id (16)
      SHA-256 of the request's JSON bytes (32)

  The request id inside those bytes, with the request store, makes it
  run at most once. The signature is made when the request enters the
  outbox (the app is open and unlocked then), stored with it, and
  reused when the frame is sealed again
  (`machine/mod.rs:1601`, `:1674`).
- Host: `mailbox_frame` (`crates/web/src/remote/mailbox.rs:397`, parse
  at `:440`) requires the envelope from a device whose grant has
  `bound`, and answers a bare request from one `not_allowed`.

### B: presence (host setting, default off)

- `[remote] device_presence = false` in `RemoteConfig`
  (`crates/core/src/config.rs:917-945`). Read at pairing and sent as
  `want.presence`; recorded in the grant's flags. Changing it later
  affects new pairings only (a key's access control is fixed): the
  Devices screens say which devices have it.
- App: the bound key is made with
  `[.privateKeyUsage, .biometryCurrentSet]` and
  `WhenUnlockedThisDeviceOnly`. The app lock's unlock
  (`apps/ios/rlord/Shell.swift:375-392`) evaluates the key's access
  control on an `LAContext`, and that context is passed to every
  signature until the app locks or leaves the foreground (P11). Phase 0
  checks that this reuse works as expected.
- The lock becomes a key policy (L8): with presence set, the page's
  `settings` message cannot switch the lock off (`Shell.swift:164-165`),
  and the Mac app gains the same unlock before remote mode connects.
- Background refresh cannot sign. It does the cheap check only and
  posts "something is waiting" without a count.
- What it promises: section 1. The Devices screens label it "asked",
  and "attested" only with C.

### D: hardware-bound devices only (host setting, default off)

- `[remote] hardware_only = false`. When on, `confirm` is refused for a
  pending device with no bound key, and the plugin rejects such a
  device as soon as it knows (no marker, or no `pair_bound` in time),
  so the user is never asked. `rlord-device` gains `--bound` (a software
  key standing in) for tests only.
- A future browser client is a software-key device and falls under D.
  None is built; nothing else is planned for it.

### C: App Attest (last phase, droppable)

- iPhone app: one new file, `apps/ios/rlord/Attest.swift`, the only one
  that names `DCAppAttestService`. At pairing, when `want.attest` is
  not `none` and the service is supported: `generateKey`, then
  `attestKey` with

      clientDataHash = SHA-256("rlord-e2e/1 attest" | handshake hash |
                               bound public key | flags)

  The attestation object goes in `pair_bound.attest`. The OS contacts
  Apple once (the maintainer accepts this). The attested key certifies
  the bound key and its flags; it is not used again.
- Host: `crates/web/src/remote/attest.rs` verifies offline. CBOR
  decode; the certificate chain to Apple's App Attest root (embedded);
  the nonce extension equals `SHA-256(authData | clientDataHash)`; the
  RP id hash is one of `[remote] attest_app_ids`; the key id matches;
  the environment is production unless a debug build. The digest of
  the object and the "attested" flag go into the signed grant.
- `want.attest`: `none` when `attest_app_ids` is empty; `optional` when
  it is set; `required` when it is set and `hardware_only` is on.
- Rules: CLAUDE.md's "one network path" sentence for the phone app
  gains "except the one request iOS makes to Apple when a pairing asks
  for attestation (`Attest.swift`)". `check-deps` gains a check that
  `DCAppAttestService` and `DeviceCheck` are named in that file only.
  The iOS entitlements gain
  `com.apple.developer.devicecheck.appattest-environment`.
- macOS: Apple's documents disagree on whether App Attest works there.
  Phase 7 starts with a spike on the Mac app
  (`DCAppAttestService.shared.isSupported` in a team-signed build with
  the entitlement). Do not assume either answer.
- New dependencies in `crates/web` (a CBOR reader, an X.509 reader,
  P-384 verification). They must stay out of the `rlord` binary's tree
  (`check-deps`, `xtask/src/check_deps.rs:76-112`).

## 6. Edits to `docs/working/e2e-protocol.md`

- Parties table: the host also holds the approval key (or its wrapped
  form) and signed grants; a device also holds a bound key.
- §3 Pairing: the `bound` marker, `want`, `pair_bound`, its transcript,
  the wait before the user is asked; step 4 rewritten for the approval.
- §3 A live session: `bound_sig`, its transcript, the refusal rule.
- §3 Requests by mailbox: the signed envelope.
- §5: the approval key (holders, `approval.json`), `devices.json`
  version 2 with the grant's signed bytes and the admission rules, what
  is gated, the `approval` and `approval_key` fields of the mirror,
  `confirm`'s new replies, `WEB_PROTOCOL` 6, and "Confirming is a
  person's" rewritten (the terminal check is no longer the defence).
- A new subsection listing every signature label in one place.
- Vectors (`cargo xtask e2e vectors`, `crates/e2e/src/vectors.rs`,
  `crates/e2e/vectors/v1.json`), all additive: the grant's bytes for
  three cases (software device, bound device with presence, a
  never-typing grant); `input_commit`; the three bound transcripts; the
  attestation `clientDataHash`. Negative cases: each field changed in
  turn gives other bytes. Bytes only: `rlord_e2e` has no P-256 and
  stays that way. A pinned signature (RFC 6979 is deterministic) is
  checked in `crates/web` and `crates/relay-proto` tests.

## 7. Build, release and `check-deps` for the shim (P3)

- **How `rlord-web` reaches CryptoKit.** Three ways were weighed.
  - *The Security framework from Rust:* rejected. A Secure Enclave key
    made with `SecKeyCreateRandomKey` must be stored in the data
    protection keychain to be used again, and that needs a keychain
    access group, which an ad hoc signed binary lacks. CryptoKit's
    `dataRepresentation` has no public `SecKey` equivalent.
  - *A helper binary:* works, but adds a file to the plugin tarball,
    `rlord web install`, the install hash, `scripts/install.sh`,
    `update.sh` and the tap, and a second program to locate and trust.
  - *A Swift shim linked in:* chosen. `crates/web/build.rs` runs, only
    when `CARGO_CFG_TARGET_OS` is `macos`, `swiftc -parse-as-library
    -emit-library -static` on `crates/web/approval/approval.swift`,
    links the archive, adds the SDK's Swift library path and an rpath
    of `/usr/lib/swift`. The Swift runtime is the system's.
- **Fallback.** If phase 0 shows the link is fragile across Xcode
  versions, switch to the helper binary; the `Holder` trait hides the
  difference.
- **Build.** A Mac build of the workspace needs `swiftc`. The Xcode
  command line tools, already needed to link Rust on a Mac, carry it.
  Linux and cross builds from a Mac skip the shim (the target decides,
  not the host). `cargo test --workspace` on a Mac compiles it.
- **Release.** `cargo xtask build-release` (`xtask/src/build.rs:290-302`)
  builds the plugin as before; the macOS runner has Xcode. Signing is
  unchanged (`build.rs:404-405`, `:422`): the spike showed an ad hoc
  signature is enough for this kind of Enclave key. The release
  preflight gains a check that `swiftc` is present on macOS.
- **`check-deps`.** New checks: the only Swift outside `apps/` is
  `crates/web/approval/`; it names nothing on `APP_DENIED`
  (`check_deps.rs:127-142`) and no URL; `argon2` joins the crates the
  `rlord` binary must not link; the plugin's listener rule is
  unchanged.

## 8. Phases

Each leaves the tree green: `cargo fmt`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask
check-deps`, `cargo xtask e2e vectors --check`, `cargo xtask web check`.
Tests use scratch sockets and scratch data folders, never `tmux -L
rlord` or the default server. Each phase that ships bumps the version
as CLAUDE.md says.

### Phase 0: spikes (no product code)

Small; three throwaway programs in the scratchpad.

1. A Rust binary with the Swift shim linked in, ad hoc signed: make a
   key, sign with the dialog. Run it as a child of a detached process
   started inside a scratch tmux server, and once from an SSH login, to
   learn where the dialog can and cannot appear. Needs the maintainer's
   finger once.
2. iOS: one `LAContext`, authenticated once, satisfying several
   signatures by a `.biometryCurrentSet` key (B).
3. (May wait for phase 7.) `DCAppAttestService.isSupported` in the Mac
   app.

Outcome recorded here before phase 3, 6 or 7 starts.

### Phase 1: formats in the core

Small, additive, nothing uses it yet.

- New `crates/e2e/src/approval.rs` (grant bytes, `input_commit`) and
  `crates/e2e/src/bound.rs` (the three transcripts, the attestation
  hash); exported from `crates/e2e/src/lib.rs`.
- `crates/e2e/src/vectors.rs` and `v1.json`: the vectors of section 6.
  `crates/e2e-wasm`'s replay learns the new sections.
- `e2e-protocol.md`: the label list and byte layouts.
- Tests: unit tests per layout; `vectors --check`; the WASM replay.

### Phase 1 notes

Built: `crates/e2e/src/approval.rs`, `crates/e2e/src/bound.rs`, the
vectors' new sections, and "Labels and signed layouts" in
`e2e-protocol.md` (§6 there). Where the plan was open, the safer
reading was taken:

- **Encodings.** Everything a key signs (the grant and the three bound
  transcripts) uses the length-prefixed transcript encoding; the plan
  said so for the grant only, and §6 calls the bound ones transcripts.
  The two values written with `|` (`input_commit` and the attestation's
  client data hash) concatenate their parts as they are, like
  `channel_id`: every part has a fixed length.
- **`expires_at`.** 0 means never, so a set time of 0 is refused: it
  would give the same bytes as "never".
- **Flags.** Reserved bits (3 to 7) are refused; any flag needs a bound
  key; bit 2 (attested) is set exactly when the attestation digest is
  there. A bound key without bit 0 is allowed (a software key standing
  in, such as `rlord-device --bound`, need not claim hardware). A
  device's own flags (`pair_bound`, the pair transcript, the attestation
  hash) carry bits 0 and 1 only: bit 2 is the host's to set in the grant
  once it verified the attestation.
- **Keys.** Only the encoding is checked (65 bytes, first byte 4); the
  curve check stays with the verifier (`auth::check_public`).
- **Name.** Any UTF-8 up to 65 535 bytes, as stored; clipping stays the
  host's (`pairing.rs`).
- **Request transcript.** It takes the request's JSON bytes and hashes
  them itself, so a caller cannot pass a digest of other bytes.
- **Beyond the list.** A fourth grant vector (`attested`) covers the
  digest field. `check-deps` now refuses `p256` in `rlord_e2e`'s tree.
  The pinned signatures are in `crates/relay-proto/tests/e2e_vectors.rs`
  (approval key seed `0x91…`, bound key `0x92…`, device relay key
  `0x93…`); `crates/web`'s pinned check comes with phase 2, which has
  the verifier.

**Owed by later phases** (found while building phase 1):

- **Phase 2: the approval key's other signatures have no layout.** The
  first `setup` signs "to prove the user is there" and a `reset` has the
  old key sign, but neither says over what bytes. Give each its own
  label and transcript (for example `rlord-approval/1 setup` and
  `rlord-approval/1 reset`, over the host static key, the pin and the
  new approval key), add them to the label list and its prefix test, and
  never let a holder sign bytes that are not a labelled transcript. The
  key file's sealing label (`rlord-approval/1 key`) joins the list too.
- **Phase 2: tombstones run out.** `revoked` keeps the newest 256
  serials, and every revoke and every `input on` adds one. After 256
  more, an old revoked grant pasted back is admitted with no edit to
  `revoked`. Keep every revoked serial (8 bytes each), or bound the list
  some other way that cannot forget a revoked grant.
- **Phase 5: a signed mailbox request can run twice.** "At most once"
  rests on the request store, which keeps the last 64 ids and drops the
  oldest answered one (`crates/web/src/remote/mailbox.rs`). Once an
  envelope's id has left the store, whoever holds the mailbox keys and a
  cooperating relay (P10's threat) can seal it again and it runs again.
  Put a time inside the signed request JSON and have the host refuse an
  envelope older than the outbox's 24 hours while it keeps ids at least
  that long. The transcript needs no change: it hashes the JSON whole.

### Phase 2: the approval key with the passphrase holder, and signed grants

The largest phase: the plugin's list, every surface's prompt, and every
test that pairs. On a Mac this phase uses the passphrase holder too.

- `crates/web/Cargo.toml`: `argon2`, `chacha20poly1305`, `zeroize`.
- New `crates/web/src/remote/approval/{mod.rs,passphrase.rs,test.rs}`.
- `crates/web/src/remote/devices.rs`: `Device` (`:22-44`) gains
  `serial`, `flags`, `input_commit`, `sig`, `input_open` (and `bound`,
  `attest`, unused yet); `Devices` gains `next_serial`, `revoked` and
  the verifying key; `load` (`:79-89`) reads both versions; `by_fp`
  (`:103-108`), `any_active`, `may_type` (`:122-124`), `allow`
  (`:138-145`) apply the admission rules; `set_input` (`:127-134`)
  splits into `input_off` and a signed `input_on`; `add` (`:149-159`)
  takes a signed grant; `remove` (`:162-169`) writes the tombstone.
- `crates/web/src/remote/pairing.rs`: `confirm` (`:290-337`) splits
  into "start approval" and "apply".
- `crates/web/src/remote/mod.rs`: `Actor` fields; `handle`
  (`:345-353`); `Input::Approved`; `command` (`:1036-1095`), with the
  `input` arm (`:1055-1086`) gated when turning on; `setup`
  (`:1097-1136`) makes the key on first use and gates `reset`;
  `state` (`:1139-1177`).
- `crates/web/src/remote/keys.rs`: the module comment (`:1-13`) lists
  `approval.json`.
- `crates/core/src/plugin.rs`: `WEB_PROTOCOL` 6.
- `crates/daemon/src/relay.rs`: `setup` (`:181-211`), `confirm`,
  `input`, `forward`, `remote_state`, `normalize` as in section 3.
- `crates/daemon/src/web.rs`: `device.confirm` (`:321`) and
  `device.input` (`:349`) take `passphrase`. Both stay local-only.
- `crates/rlord/src/relay_cmd.rs`: `Setup` (`:79-108`) asks for a new
  passphrase twice on first use, and for the old one on `--reset`; a
  new `--forgot-passphrase`; `answer` (`:261-275`) and the `Input` arm
  (`:128-139`) ask for the passphrase; `devices_table` (`:346-375`)
  gains a KEY column and "not approved" rows; `status_text` (`:404`)
  gains the approval key line. `may_confirm` (`:252-257`) stays.
- `crates/core/src/pair_words.rs`: the new shared wording.
- `crates/tui/src/relay.rs`: a masked passphrase field after `y` and
  after "let it type"; `handle_devices` (`:340-368`) handles the
  `needs_passphrase` and `waiting` replies; "not approved" rows.
- `crates/web/ui/src/views/Devices.tsx` (`:148`, `:204`) and
  `proto.ts` (`:565`): the password field, the new device fields, the
  approval state.
- `xtask`: `app test-term`, `ui-shots` and the demo daemon confirm with
  the test holder.
- Docs: `e2e-protocol.md` §5; `docs/architecture.md` "Remote access".
- Tests added: grant admitted only with a valid signature (each field
  tampered in turn); an entry added by hand is ignored; `input: true`
  by hand does nothing; a longer `expires_at` by hand refuses the
  device; a revoked entry pasted back is refused by its tombstone; a
  version 1 file admits nobody and lists its devices "not approved";
  no approval key admits nobody; wrong passphrase, lockout, and the
  key file's tamper check; a pending device that leaves during the
  approval is not stored; `confirm` without a passphrase through the
  daemon's socket pairs nothing (`crates/web/tests/remote.rs`,
  `hostile.rs`); the daemon never logs a passphrase; CLI refuses
  without a terminal.

### Phase 3: the Secure Enclave holder on macOS

Medium: one Swift file, a build script, release and `check-deps` rules,
and the "waiting for Touch ID" state on each surface.

- `crates/web/approval/approval.swift`, `crates/web/build.rs`,
  `crates/web/src/remote/approval/enclave.rs` (macOS only).
- Holder choice at key creation: Enclave when available, else
  passphrase.
- `xtask/src/check_deps.rs`, `xtask/src/preflight.rs`: section 7.
- CLI, TUI, page: the "approve with Touch ID on this Mac" line while
  `approval.state` is `waiting`; "refused" and "no dialog could be
  shown" messages. The CLI polls `relay.status`, as `pair` does
  (`relay_cmd.rs:225-234`).
- Docs: `mac-app.md` (local mode approves through the plugin's dialog),
  `e2e-protocol.md`.
- **Testing the Touch ID path without a person.** Everything above the
  holder is tested with the test holder. The Enclave holder has one
  automated test, macOS only and skipped when
  `SecureEnclave.isAvailable` is false (CI machines): make a key, check
  the public key parses, ask for a signature with the debug-only
  `RLORD_APPROVAL_NO_UI=1` (the shim sets `interactionNotAllowed`),
  expect `Refused::NoUi`, and check through the plugin that the pending
  device was not stored. That proves the path fails closed. The
  success path needs a finger: `cargo xtask approval try` makes a
  scratch key, asks for one touch and verifies the signature. It is
  run by the maintainer before a release that touches the shim, never
  in CI.

### Phase 4: the robot starts a pairing

Small.

- `crates/daemon/src/mcp.rs` (the tool, `WORKER_HIDDEN`, the mutating
  list), `crates/daemon/src/ui.rs` (`ui.pair`),
  `crates/daemon/src/lib.rs` (dispatch, beside `ui.keys` at `:1464`).
- `crates/tui/src/overlord.rs` (`:692-711`): the `devices` UI command.
  The page's UI command handler: the same.
- `crates/daemon/src/overlord.md`, CLAUDE.md, `docs/architecture.md`
  ("The overlord", "Remote access").
- Tests: the tool's answer holds no `qr`, `RLORD1:` or rows; it fails
  with no screen on the computer; it never targets a device; a worker
  session neither lists nor can call it; the existing tests that walk
  the tool lists pass.

### Phase 5: the bound key (A)

Large: engine, FFI, both apps, host.

- `crates/e2e-client/src/lib.rs` (`Signers`, `:58-71`): add
  `create_bound(label, presence) -> public`, and `attest(label, hash)
  -> Option<bytes>` (returns none until phase 7). Signing reuses
  `sign` with the bound key's label.
- `crates/e2e-ffi/src/lib.rs` (`:30-39`, adapters `:176-190`),
  `crates/e2e-client/src/soft.rs` (no bound key unless asked).
- `crates/e2e-client/src/machine/mod.rs`: `pair_msg2` (`:2150-2169`),
  `pair_event` (`:2171-2188`), `pair_done` (`:2190-2227`), the hello
  (`:1290-1298`), the mailbox seals (`:1601`, `:1674`), `forget`
  (`:1075-1079`, delete the bound key too), the status's `keys` field
  (`:710`). `store.rs`: `Record` gains the bound label and flags.
- `apps/ios/rlord/Keys.swift` (`:26-51`, `:97-126`) and
  `apps/macos/rlord/MacKeys.swift` (`:77-106`, `:171-212`): the bound
  key, always made for the Apple apps.
- `crates/e2e-device`: `--bound`.
- Host: `pairing.rs` (`Pending`, `PairWaiting`, the wait),
  `session.rs` (`:240-283`, `:310-337`), `mailbox.rs` (`:397`, `:440`),
  `devices.rs` (the `bound` field in use), `mod.rs` `state`.
- Surfaces: the prompt and the lists say "hardware key" or "software
  key".
- Docs: `e2e-protocol.md` §3; `docs/architecture.md` "The phone app"
  (and L7's wording: what "never extractable" covers).
- Tests: a bound device pairs and connects; a hello without the
  signature, with a wrong one, or with one from another session is
  dropped; a grant edited to drop `bound` is refused; a bare mailbox
  request from a bound device is refused and a signed one runs once;
  an old-style device (no marker) pairs as software and connects; a
  new device against a host without `want` pairs as before
  (`crates/web/tests/engine.rs`, `hostile.rs`,
  `crates/e2e-client/src/machine/tests.rs`).

### Phase 6: presence (B) and hardware only (D)

Medium; mostly the apps.

- `crates/core/src/config.rs`: the two settings; the plugin's
  `RemoteConfig`.
- `pairing.rs`: `want.presence`; D's refusals.
- `apps/ios/rlord/Shell.swift`, `Keys.swift`; the Mac app's unlock
  before remote mode (`apps/macos/rlord/RemoteMode.swift`).
- The engine: "unlock to connect"; background check without a session.
- Tests: with D on, `rlord-device` without `--bound` is rejected and
  the user is not asked; with B on, the grant's flag is set and shown;
  a signing failure leaves the engine waiting and not retrying; app
  tests through `cargo xtask app test-e2e`.

### Phase 7: App Attest (C), droppable

Medium, with new dependencies and one outside party (Apple).

- The macOS spike first.
- `apps/ios/rlord/Attest.swift`, entitlements;
  `crates/web/src/remote/attest.rs`; `attest_app_ids`; `check-deps`;
  CLAUDE.md's exception.
- Tests: a recorded attestation object and its chain verified offline;
  each check failing in turn (wrong app id, wrong nonce, broken chain,
  development environment in a release build). The live call to Apple
  is tested by hand on a phone.

### Phase 8: reconcile

Small. Promote what lasts into `docs/architecture.md` and CLAUDE.md,
update `e2e-review.md` (M1, L7, L8 and what stays owed), and trim this
document.

## 9. User-visible changes (each needs the maintainer's approval)

**CLI**

- `rlord relay setup <address>`, first time on a Mac with an Enclave:
  "Remote access needs an approval key: you approve each new device
  with Touch ID or your password on this Mac." Then one system dialog:
  "rlord-web wants to create rlord's approval key".
- The same on Linux: "Choose an approval passphrase. You type it each
  time you approve a device. If you forget it you must reset and pair
  every device again." Asked twice, no echo.
- `setup --reset`: one approval by the old key (dialog or old
  passphrase). `--yes` skips the question but not the approval. New
  `--forgot-passphrase`: terminal only, the user types the word
  `reset`.
- `rlord relay pair` and `confirm`, after `y`: on a Mac, "Approve with
  Touch ID (or your password) on this Mac…", and the system dialog
  reads `approve pairing "<name>" (code 123 456)`. On Linux: "Approval
  passphrase: ".
- `rlord relay input <device> on`: the same approval; dialog text
  `let "<name>" type into sessions`. `off` is unchanged.
- `rlord relay devices`: a KEY column (`software`, `hardware`,
  `hardware, Face ID`, `attested`); a device without a valid grant
  shows "not approved".
- `rlord relay status`: "approval key: Touch ID on this Mac" or
  "passphrase" or "none (run `rlord relay setup <address>`)".
- New errors: "wrong passphrase", "too many wrong passphrases: wait a
  minute", "approval refused", "no dialog could be shown: run rlord
  from this Mac's own terminal", "another approval is waiting", "this
  device offers no hardware key and this computer accepts only those".

**TUI Devices screen**

- A masked passphrase field after `y` and after "let it type"; or the
  line "approve with Touch ID on this Mac…" while the dialog is up.
- "not approved" rows; the key kind beside each device; the pending
  device's key kind in the prompt.
- It can be opened, with a pairing started, by the overlord.

**Local page and the Mac app in local mode**

- The confirm dialog gains a passphrase field (Linux) or a "waiting for
  Touch ID" state (Mac). The same for "allow typing".
- The device rows gain the key kind and "not approved".

**Notices**

- "approve at this computer: <name>" when an approval starts.
- "remote access was reset: every device was unpaired".
- "no approval key yet: run `rlord relay setup <address>`, then pair
  your devices again" after the upgrade.

**Settings** (`config.toml`, `[remote]`)

- `device_presence = false`
- `hardware_only = false`
- `attest_app_ids = []` (phase 7)

**The overlord**

- It opens the pairing screen when asked in words, and says the user
  approves at the computer. It no longer answers "run `rlord relay
  pair`".

**The apps**

- Pairing shows the code, then "making this device's key…" while the
  bound key (and the attestation) is made.
- With presence: Face ID at app unlock is required to connect; the lock
  setting is shown as fixed; "unlock to connect" when a session cannot
  be signed; background notifications say something is waiting, with
  no count. The Mac app asks for Touch ID before remote mode connects.
- With attestation: the first pairing needs the internet for a moment
  beyond the relay.

**After the upgrade**

- Every device paired before it stops working and must be paired again.

## 10. Remote API and compatibility

- `web::OPS`: no remote op is added, removed or reshaped.
  `device.confirm` and `device.input` gain a `passphrase` argument and
  stay local-only. `crates/daemon/tests/fixtures/remote_api.json` does
  not change. `web::API` stays 4 (`crates/daemon/src/web.rs:126`).
- The engine's `API_MIN` and `API_MAX`
  (`crates/e2e-client/src/lib.rs:123-124`) do not change.
- `plugin::WEB_PROTOCOL` goes to 6; a daemon and plugin of different
  versions refuse each other as they do today.
- The device protocol's changes are additive JSON fields.
  - *Old app, new host:* it sends no marker, so it pairs as a
    software-key device and connects without a signature. With
    `hardware_only` on it is rejected, and shows its usual "the
    computer did not confirm this device".
  - *New app, old host:* the host sends no `want`; the app makes no
    bound key, sends no `pair_bound` and no `bound_sig`.
  - *A bound device against a host that lost its grant:* refused, as
    any unknown device.
- The relay protocol and `rlord-relay` do not change.

## 11. Risks

- **The dialog cannot appear.** A plugin whose daemon was started over
  SSH, or outside the user's login session, may get "user interaction
  is required". Phase 0 measures it. If it is common, the fallback is a
  foreground `rlord-web approve` run by the CLI on the user's terminal.
- **Linking Swift into the plugin** may break with an Xcode update.
  Fallback: the helper binary.
- **Everyone must pair again** at the upgrade, and a relay's 4403 makes
  each device forget its pairing (M3, accepted).
- **A lost approval key.** A Mac restored from a backup or migrated
  loses its Enclave key: the blob no longer opens. The grants stop
  verifying only after a reset; until then the devices keep working but
  nothing new can be approved. The error must say "reset and pair
  again".
- **The passphrase crosses the daemon.** A future debug log of
  forwarded commands would leak it. A test greps the daemon's and the
  plugin's logs for it.
- **Approval fatigue.** A process can ask for the dialog repeatedly.
  One approval at a time and the dialog's text are the limits; a
  cool-down after a refusal (30 s) is cheap and proposed.
- **B's context reuse** may not behave as expected on iOS; then B
  becomes "per connection" (a prompt on each reconnect) or is dropped.
- **App Attest** adds a certificate chain parser and P-384 to the
  plugin, an Apple root to embed, and a dependency on Apple's service
  at pairing. It is last and droppable for that reason.
- **The Mac app is still without the hardened runtime (M4).** Until it
  has it, an injected library can ask the Enclave to sign with the
  bound key; A's value on the Mac waits on M4.

## 12. Open questions for the maintainer

1. Worker sessions: is `pair_device` hidden (proposed), or allowed
   behind the agent's permission prompt?
2. Is the passphrase passing through the daemon's socket acceptable
   (proposed), or should the CLI and TUI run a foreground `rlord-web
   approve` so the daemon never sees it?
3. Reset with a forgotten passphrase is terminal-only and loud
   (proposed). A process with a pseudo-terminal can use it. Accept?
4. Mailbox requests from a bound device carry a signed envelope
   (proposed). The alternative is to refuse mailbox requests from bound
   devices, which removes "new session while the computer is offline".
5. B is presence once per app unlock, and background refresh loses its
   count (proposed). Accept?
6. Once C exists, D has to mean "attested only" to prove anything, or a
   software client can claim to be a Mac. Is the Mac app then refused
   under D when macOS has no App Attest?
7. Does `rlord relay pair --text` stay? The Mac app's paste pairing
   uses it; it prints the pairing string to whoever runs it.
8. A plugin that cannot show the dialog: an error asking the user to
   restart rlord at the Mac (proposed), or build the foreground
   fallback now?
9. Should a paired device show a warning when the host's approval key
   changes (a tripwire for a silent key swap)? Left out for now.

## 13. Deliberately left out

- Migration of an existing device list.
- Any defence against a same-user process that replaces the key file
  and the list, or restores the folder.
- Typing the pairing code on the host (M2's first proposal; the
  maintainer kept yes or no).
- The relay telling the host about a refused pairing connection (M2's
  relay half).
- M3 (a relay's 4403 deletes a device's keys): accepted.
- M4 (the hardened runtime): its own work, but named as a risk above.
- Moving the X25519 static key into hardware: the Enclave has no
  X25519. A is the answer to L7.
- Post-quantum signatures for the approval or bound keys.
- A browser client.
- Android.
- A change to the QR format or the Noise prologue.
