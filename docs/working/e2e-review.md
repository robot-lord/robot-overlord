**Status:** in progress (internal review written 2026-12-11 against `origin/feat/mac-app` at `a34c663`, PR #110; on `review/e2e-crypto`: the fixes with no user-visible change, and H1, M1 and M2 as the maintainer decided them; M3 accepted as a risk; M4, L8, L9, L10 and the items under "Owed" remain; a second, independent review and a paid external review are still owed)

# Security review of rlord's remote-access encryption

An internal review by Claude agents (one lead, four parallel deep dives:
relay, host, device and key storage, dependencies and TLS). Every finding
below was checked against the code at the lines named. It is not a
substitute for the external review `e2e-protocol.md` asks for.

Scope: `crates/e2e`, `e2e-client`, `e2e-device`, `e2e-ffi`, `e2e-wasm`,
`relay-proto`, `relay`, `crates/web/src/remote`, the daemon's remote op
table (`crates/daemon/src/web.rs`, `control.rs`), the `rlord relay` CLI,
the key storage in `apps/ios` and `apps/macos`, and the docs
(`e2e-protocol.md`, `e2e-crypto.md`, `docs/relay.md`,
`docs/architecture.md`).

## Verdict

**The cryptographic core is sound. The weak points are above it: what a
paired device is allowed to ask for, how a pairing is confirmed, and how
much a device believes the relay.**

- No critical finding. Nothing lets the relay or a network attacker read
  or forge content, pair a device, or bring a revoked device back.
- One high finding: a device the user made view-only can still start an
  agent on the host with its own prompt (H1). Fixed: such a device is
  now read-only.
- Revocation and expiry are enforced on the host by cryptography, not by
  the relay's allow-list. A relay that ignores the allow-list gains
  nothing: the host no longer has the device's key to run the handshake
  with.
- The hybrid construction (ML-KEM-768 shared secret hashed with its
  ciphertext into Noise's `psk2`) is a sound combiner and protects
  content against harvest-now-decrypt-later. Authentication is classical
  only, which the spec already says.
- The relay is the least trusted party and holds up as a blind
  forwarder, but it can be made to use unbounded memory by a tenant (M5)
  and its pre-auth limit is weak over IPv6 (M6).

## Findings

Each has a "User experience" line: whether the fix changes what the user
sees or does. Fixes marked **none** are to be applied without asking;
the others wait for the maintainer's decision.

### High

#### H1. A view-only device can start agents with its own text and change sessions

- **Where:** `crates/daemon/src/web.rs:451-459` is the only view-only
  gate on ops and names three: `overlord.ask`, `overlord.new_session`,
  `overlord.setup_request`. `pane.take` is gated in `control.rs`.
  `session.fork` is a remote op taking `prompt` (`web.rs:286-290`), and
  `fork.rs:489,766-771` hands that prompt to the new agent as its first
  prompt. `session.resume`, `session.restart`, `session.stop`,
  `session.archive`, `session.unarchive`, `session.rename`,
  `session.describe`, `session.notes`, `session.tag`, `session.pin`,
  `tag.order`, `tag.rename` and `overlord.switch` (`web.rs:185-220`)
  all fall through to `call_op` for a view-only device.
- **Attack:** the user sets a lost or lent phone to view only (`rlord
  relay input <device> off`). Its holder sends `session.fork` with a
  `prompt`. An agent with a shell starts on the host under the holder's
  instructions; it can turn input back on or pair another device (M1).
- **Impact:** code execution on the host from a device the user believes
  is read-only. `docs/architecture.md:1760-1767` and `e2e-protocol.md`
  ("View only") describe such a device as read-only.
- **Fix:** decide view-only per op, default deny: a view-only device may
  call the look-ups (`idempotent` ops, `page.report`, `page.pending`,
  `pane.open`, `device.leave`) and nothing else. Add a test that walks
  `OPS` so a new op is refused until someone decides.
- **User experience:** refusing `session.fork` is **none** (it is typing
  by another name). Refusing stop, restart, resume, archive and the
  metadata edits changes what a view-only phone can do: **needs a
  decision** (recommended: look-ups only, as the docs already say).
- **Decision (the maintainer, 2026-12-11):** "View-only means read-only:
  it can watch panes and lists, nothing else. Stop, restart, resume,
  archive, rename, tag and pin are refused and greyed out on the
  device."
- **Fixed:** `session.fork` first (`0b0fd96`), then the rest
  (`cc72484`). Each op in `web::OPS` says whether a view-only device may
  call it (`.view_only()`), default deny: the look-ups, `overlord.ensure`
  (it only starts the user's own overlord so its pane can be watched),
  `page.report` (it delivers no text), `page.pending`, `pane.open` and
  `device.leave`. Every other remote op is refused `not_allowed` ("this
  device is view-only"), `pane.take` included. A unit test spells out
  both sets, so a new op fails it until someone decides. The mailbox
  path goes through the same `web.call`. The page greys out every
  control that calls a refused op (session buttons, the actions menu,
  the details panel's fields, the group edits, the overlord's agents),
  with "View only" beside them. No API bump: no shape changed.

### Medium

#### M1. Any process on the host can pair a device without the user

- **Where:** `crates/rlord/src/relay_cmd.rs:256-265`: `rlord relay
  confirm` without a terminal confirms the waiting device unasked.
  `relay_cmd.rs:193-195`: `pair --text` prints the QR payload.
  `crates/daemon/src/overlord.md` has no rule about `rlord relay`.
- **Attack:** an agent session on the host (driven by a paired device,
  or by a prompt injection in something it read) runs `rlord relay pair
  --text`, sends the text out or leaves it in a pane the attacker can
  read, then runs `rlord relay confirm`.
- **Impact:** a new device that never expires and survives the revoke of
  the first. "Pairing is user-only" (`docs/architecture.md:1770-1776`)
  holds for MCP tools and remote ops but not for the CLI an agent can
  run. A process running as the user can do worse already (read
  `remote/host.key`), so this is about containment: lifetime and revoke
  stop being a way to end someone's access, and an injected agent gains
  a remote way back in.
- **Fix:** `relay.confirm` only from an interactive terminal, the TUI or
  the local page; refuse the no-terminal path (a pseudo-terminal can
  fake it, so it raises the bar and no more). Tell every surface when a
  device is paired, so a pairing the user did not make is seen. Add an
  `overlord.md` rule never to pair, confirm or change a device's input.
- **Decision (the maintainer, 2026-12-11):** "Confirm works only from a
  real terminal, the TUI or the local page; the no-terminal path is
  refused. Every surface shows a notice when a device is paired. The
  overlord is told never to pair or confirm. Scripts can no longer
  confirm."
- **Fixed** (`1b494e4`): `rlord relay confirm` without a terminal is
  refused, naming the Devices screen and the local page; `pair` without
  one leaves the device waiting and says where to confirm it; `reject`
  still works anywhere. The daemon compares device ids across the
  plugin's reports and puts "paired a device: <name>" on the terminal,
  every page and the other paired devices (live only), whatever path
  paired it; not on the first report after a start. `overlord.md`, the
  sessions' rlord section and the session MCP server's instructions say
  never to run `rlord relay pair`, `confirm`, `input` or `setup`. Limit,
  stated in the code and the docs: a process running as the user can
  still fake a terminal or call the daemon's socket; the notice makes
  that visible. `cargo xtask app test-term` now confirms on the demo
  daemon's socket.

#### M2. Confirming a pairing does not require the code

- **Where:** `crates/web/src/remote/pairing.rs:290-337` (`confirm` takes
  nothing); `relay_cmd.rs:238-250` asks "Pair it? [y/N]".
- **Attack:** someone who photographs the QR (a screen share, a camera
  behind the user) connects first. The host allows one pairing link, so
  the user's phone is refused and shows no code. The host shows the
  attacker's chosen name and a code. A user who answers `y` without
  comparing pairs the attacker, with typing allowed.
- **Impact:** the six-digit code is the only defence against a leaked QR
  and the flow lets the user skip it. The relay cannot do this (it never
  sees the QR), and the attacker cannot make the user's phone show a
  matching code (it would need the host's private key).
- **Fix:** have the user type the code the device shows into the host
  (CLI, TUI, page) instead of answering yes. The attacker's device is
  not in the user's hand, so the user has no code to type.
- **User experience:** six digits typed at every pairing.
- **Decision (the maintainer, 2026-12-11):** keep yes or no; "state
  plainly that the code must match the device in hand, and say when
  another device tried the same QR."
- **Done** (`bbb0aee`): every host prompt (CLI, TUI, page, notice) says
  the device in hand must show the same code, and that another code or
  none means a different device scanned the QR: answer no
  (`rlord_core::pair_words`; the page's copy in `Devices.tsx`). The
  pending device carries `failed`: earlier links on the QR that ended
  without proving the secret, shown as "1 earlier try with this code
  failed." **Not seen by the host:** a device the relay refuses (4429)
  because another holds the rendezvous, which is exactly this attack
  (the attacker first, the user's phone refused). Seeing it needs a
  relay change: the relay tells the host about pairing connections it
  refused on an open rendezvous (an additive message or a count on the
  host's `link`). Any such connection means someone has the QR: the
  rendezvous id is only in it. Not done: it changes the relay protocol.

#### M3. The relay can make a device delete its keys

- **Where:** `crates/e2e-client/src/machine/mod.rs:1015` (`close::
  NOT_ALLOWED => self.revoked()`), `:1047-1071`, `:1079-1098`
  (`forget`: deletes the record file and the signer key).
- **Attack:** the relay closes a paired device's link with 4403.
- **Impact:** availability only, but lasting: the device unpairs itself,
  its outbox is lost, and the user must pair again, which also trains
  them to pair on request. Nothing from the host authenticates the
  revoke. A relay can always refuse service; it should not be able to
  destroy state.
- **Fix:** on 4403 stop dialling and say the relay refused the device,
  but keep the keys. Delete them on what the host itself said: the
  `device.leave` answer, the stored `expires_at` passing, or the user's
  "forget this computer". A revoked device then shows "refused" until
  the user removes it.
- **User experience:** a revoked phone would no longer return to the
  unpaired screen by itself.
- **Decision (the maintainer, 2026-12-11): accepted risk, left as is.**
  A hostile relay denying service is a low concern next to unauthorized
  access. Not owed.

#### M4. The Mac app ships without the hardened runtime

- **Where:** `apps/macos/Config/Base.xcconfig:17,19`
  (`ENABLE_HARDENED_RUNTIME = NO`, `ENABLE_APP_SANDBOX = NO`);
  `apps/macos/Config/rlord.entitlements` ("Round E adds the hardened
  runtime's"); `apps/macos/rlord/MacKeys.swift:94` (`.privateKeyUsage`
  only).
- **Attack:** a process running as the user starts the app with an
  injected library. That code has the app's keychain access group, asks
  the Secure Enclave to sign and to unwrap the vault, and reads the
  X25519 static key from the unsealed record.
- **Impact:** the device's identity leaves the Mac; the Secure Enclave
  then protects nothing. Planned work, not a regression, but it must
  land before anyone else runs the app.
- **Fix:** hardened runtime with library validation, no
  `get-task-allow`, before any release. Record it as a release blocker
  in `mac-app.md`.
- **User experience:** none for the user; a signing and notarization
  change. **Not applied here** (it needs the release signing set-up).

#### M5. A tenant can make the relay buffer mailbox frames without bound

- **Where:** `crates/relay/src/hub.rs:76` (unbounded channel), `:103-105`
  (`Outbox::frame` counts nothing), `:908-916` and the host-to-device
  twin (mailbox frames sent with no permit), `:743-750` (an `ack` with
  any `seq` empties the queue). The writer has no write timeout.
- **Attack:** an attacker registers a host and one device of its own.
  The device stops reading its socket but keeps acknowledging; the host
  sends mailbox frames. Each is copied into the device's unbounded
  outbox. Only 1024 unread text messages close the connection.
- **Impact:** about 128 MiB per device connection, 16 devices per host,
  and more hosts in `open` mode: memory exhaustion for every tenant.
- **Fix:** count the bytes of binary frames waiting in an outbox and
  close the connection past a cap; refuse an `ack` above the highest
  `seq` delivered.
- **User experience:** **none**.
- **Fixed:** unwritten mailbox bytes are counted per connection and
  capped at twice the peer's queues (from the limits), and an ack above
  the highest seq handed out is refused `bad` (`c5534ae`, `4d233c7`).
  Found then and fixed since: the sweep dropped an emptied queue, so its
  next message was numbered from 1 again and both receivers' `(boot,
  seq)` watermarks dropped it. A queue's numbers now never go back while
  the relay runs (`307ca8e`).

#### M6. The relay's limit on unauthenticated connections is per exact address

- **Where:** `crates/relay/src/hub.rs:401-413` (keyed by `IpAddr`).
- **Attack:** a client with an IPv6 /64 opens connections from many
  addresses, each holding a slot until the auth timeout.
- **Impact:** `max_connections` fills; hosts and devices get 503.
- **Fix:** count IPv6 by /64; keep a cap on unauthenticated connections
  below `max_connections`.
- **User experience:** **none**.
- **Fixed (part):** counted by /64, an IPv4-mapped address as its IPv4
  one (`5e95127`). A global cap on unauthenticated connections below
  `max_connections` is not done.

#### M7. A device's name may carry bidirectional and invisible characters

- **Where:** `crates/web/src/remote/devices.rs:174-182` (`clean_name`
  removes only `char::is_control`).
- **Attack:** the name reaches the confirm prompt, the Devices screens,
  the audit log and the `control` holder shown to the overlord. U+202E
  and friends can reorder or hide text there.
- **Impact:** helps M2 (a prompt that reads as the user's own phone).
- **Fix:** also drop format, line and paragraph separators and private
  use characters.
- **User experience:** **none**.
- **Fixed:** `clean_name` drops Cf, Zl, Zp, private use and
  noncharacters from an explicit table (`13bf1a2`).

#### M8. View-only fails open when the device is not in the daemon's mirror

- **Where:** `crates/daemon/src/control.rs:683` (`input:
  me.is_none_or(|p| p.input)`); the same shape in
  `crates/web/src/remote/session.rs:227` and `panes.rs`.
- **Attack:** between a daemon restart and the plugin's first
  `web.remote_state`, a connected view-only device counts as allowed to
  type. Whether the window is reachable was not confirmed (the plugin
  reports as it starts).
- **Fix:** an unknown device may not type.
- **User experience:** **none** expected (a device unknown to the
  plugin is revoked; one unknown to the daemon is reported within a
  moment).
- **Fixed:** the daemon's `who`, the hello and `pane.open` fail closed
  (`c93cc41`). Checked: the plugin reports its state as it starts and
  exits with the daemon, so a live device is never missing from the
  mirror for longer than one local report.

### Low

- **L1. A restored mailbox state reuses a key and nonce.**
  `crates/e2e/src/mailbox.rs:214-246`: the exported state is a key and a
  counter. A host or phone restored from a backup or a VM snapshot
  seals new messages under keys already used, and ChaCha20-Poly1305
  with a repeated key and nonce leaks the XOR of the plaintexts and
  allows forgeries. The Mac app's folder is not excluded from Time
  Machine (`apps/macos/rlord/Servers.swift:23-24`; the phone's is). Fix:
  key a new mailbox on every live session (cheap, and it also gives
  L2), and exclude the Mac folder from backups. User experience: none.
- **L2. A mailbox has no post-compromise recovery.** It ratchets forward
  by hash only and is keyed once. A stolen `mailbox-<id>.json` reads
  every later mailbox message until something re-keys it. Only
  `overlord.new_session` and its answer travel there. Fix: as L1.
- **L3. One forged lane-2 frame discards a mailbox.**
  `crates/web/src/remote/mailbox.rs:418-428`: a frame with the right
  8-byte id (sent in clear) that fails to decrypt discards the mailbox.
  Availability only; the next live link re-keys. By design
  (`mailbox.rs` "Order, gaps and failure"); noted because it is cheap
  and repeatable for a relay.
- **L4. Work before authentication is not bounded on the host.**
  `crates/web/src/remote/session.rs:172-179`: a `Link` per relay `link`
  message, no cap, and no timeout for a link that never sends message 1
  or `hello`. `session.rs:336-343`: `mailbox_key`, `mailbox_ready` and
  `pane` events return before the rate limit, so a paired device can
  ask for unlimited ML-KEM and X25519 work. Fix: cap links per device
  and in all, time out unfinished ones, count `mailbox_key` against the
  bucket. User experience: none.
  **Fixed (part):** `mailbox_key` costs a token (past the limit the link
  is dropped), 4 links per device and 64 in all, and a link whose
  `hello` hasn't come 30 s after message 2 is dropped (`4d23a9f`). A
  link that never sends message 1 is not timed: a device may sit linked
  without a session (the cheap check).
- **L5. "At most once" does not survive a power loss.**
  `crates/core/src/private.rs:71-80`: `write` does not sync and
  `write_synced` is test-only; `devices.json` and `mailbox-*.json` go
  through `write`. A request recorded as running may be lost and run
  again. Fix: sync those files and their folder. User experience: none.
  **Fixed:** `write_synced` (file and folder) for `devices.json` and
  `mailbox-*.json` (`8bf3251`).
- **L6. Secrets are not wiped outside `crates/e2e`.**
  `crates/e2e-client/src/store.rs:31,44`: `Record` holds the X25519
  private key as a string and derives `Debug`; the crate has no
  `zeroize`. `crates/web/src/remote/keys.rs:43-62`: key bytes pass
  through plain arrays. `crates/e2e/src/session.rs:98`: the scratch
  buffer keeps the last plaintext. No log prints any of them today.
  Fix: a redacting `Debug`, `Zeroizing` holders. User experience: none.
  **Fixed (part):** `Record`'s `Debug` redacts the key and the mailbox
  (`63328f1`). `Zeroizing` holders in `keys.rs`, the engine and the
  scratch buffer are not done.
- **L7. The device's X25519 key is software-held.** It is sealed by a
  Secure Enclave key at rest (`apps/ios/rlord/Keys.swift:38-44`,
  `AfterFirstUnlockThisDeviceOnly`, `.privateKeyUsage` only) and in
  plain memory while the engine runs. Code running as the app after
  first unlock can take it and no longer needs the device.
  `docs/architecture.md` ("never extractable") reads stronger than
  that. Fix: say what is guaranteed.
- **L8. App lock is a screen, not a key policy.** iOS has one, on by
  default (`apps/ios/rlord/Shell.swift:93-94,375-392`), but the keys do
  not require user presence and the page can switch the lock off with a
  `settings` message (`Shell.swift:164-165`). The Mac app has none. An
  unlocked Mac with the app is a terminal on the host. Decide whether
  the Mac app locks; consider not letting page content alone turn the
  phone's lock off.
- **L9. A pasted code can pair a device with someone else's computer.**
  `apps/macos/rlord/RemoteMode.swift:41,264`, `apps/ios/rlord/
  Shell.swift:176`. The attacker's host confirms its own side; the
  user's prompts then go there. No URL scheme accepts a code, so it
  takes the user's paste or scan. Fix: name the computer being added
  and warn when one is already paired.
- **L10. Relay, smaller items.** `X-Forwarded-For` is trusted in proxy
  mode even on a non-loopback listener (`crates/relay/src/server.rs`
  `client_ip`; `config.rs:213`). No explicit header-read timeout before
  the upgrade (unverified whether axum sets one). The meter's identity
  map never shrinks (`meter.rs:93-110`). Devices of a removed or
  expired host keep their connection until they drop (`hub.rs:941-988`).
  `max_hosts` is checked then inserted, not atomically (`policy.rs`).
- **L11. `rlord-device bridge` accepts any local process** (`crates/
  e2e-device/src/bridge.rs`): no token, plain key files. A development
  tool; give it a token before it is used for anything else.
- **L12. An unreadable record reads as "not paired".**
  `crates/e2e-client/src/driver.rs:74-81`: a vault failure (a
  background launch before first unlock) drops the record without an
  error. Unverified whether a later save then overwrites the file.

### Informational

- **Authentication is classical.** A quantum attacker who is active
  during a handshake and can break X25519 can impersonate; recorded
  traffic stays safe. `e2e-protocol.md` ("Watch: ECDLP") says so. TLS
  to the relay is classical too and guards only metadata.
- **Traffic analysis.** Live frames are padded to 32 bytes
  (`crates/e2e/src/lib.rs:54`); the relay and the network see timing and
  rough sizes, enough to tell typing from output. The relay knows which
  device talks to which host and when.
- **`FixedRandom` is a parameter of the production handshake API**
  (`crates/e2e/src/handshake.rs:104-109`). Every production caller
  passes `None` (checked: `pairing.rs:176`, `session.rs:272,394`,
  `machine/mod.rs:1360,1581,2141`, `e2e-device/src/lib.rs:118,163,178`,
  `e2e-wasm/src/lib.rs:177-278`). A caller passing `Some` would reuse
  an ephemeral key. Move it behind the `vectors` feature.
  **Fixed:** the public handshakes take no randomness; `*_fixed`
  variants and `FixedRandom` exist only under `vectors` (`05fb0e0`).
- **snow does not reject an all-zero X25519 output**
  (`snow-0.10.3/src/resolvers/default.rs:261-268`). Harmless here: both
  static keys are known in advance or bound by the pairing secret, and
  `KKpsk2`/`IKpsk2` mix four or three DH results plus the PSK.
- **`short_code` has a modulo bias** of about 2^-12 relative
  (`lib.rs:187-190`). Negligible.
- **`QrPayload` derives `PartialEq`** over the pairing secret
  (`qr.rs:13`), not constant-time. It is compared only in tests.
- **High-S and DER ECDSA signatures are accepted** by the relay
  (`relay-proto/src/auth.rs`); signatures are never identifiers.
- **Spec and code disagree in wording only:** "the third attempt closes
  the rendezvous" (it is closed after the third ends,
  `hub.rs:575-577`); `e2e-crypto.md:466-481` describes optional mTLS
  and "no accounts" (neither is so); `e2e-crypto.md:411-427` describes
  browser key storage that is not built (nothing in `crates/web/ui/src`
  uses the WASM build outside tests). **Fixed:** reworded (`fa6ac9d`).

## Checked and found sound

**Protocol and core (`crates/e2e`)**

- Patterns and PSK placement: `IKpsk2` for pairing, `KKpsk2` for
  reconnect and mailbox keying, the PSK set at slot 2 before message 2
  is written or read (`handshake.rs:64,319,402`). No application data
  is sent before the PSK is mixed: message 1 carries only the ML-KEM
  encapsulation key, message 2 has an empty payload (`:322-324`), and
  the host treats nothing as a session until the device's first
  transport frame decrypts (`session.rs:196-232`, `pairing.rs:196-213`).
- The hybrid: `psk = SHA-256(label | [pairing secret] | ss | ct)`
  (`handshake.rs:93-99`), fixed-length fields, distinct labels. The
  encapsulation key is fresh per handshake and inside message 1's
  encrypted payload, so it is in the handshake hash; the ciphertext is
  outside Noise's message but inside the PSK, which Noise mixes into
  both the chaining key and the hash. Content keys need both the DH
  results and the ML-KEM secret. The encapsulation key is checked
  before use (`kem.rs:35`).
- Identity binding: the prologue carries version, direction, kind, the
  relay origin and key this connection proved, and the rendezvous or
  channel id (`handshake.rs:77-91`). A handshake replayed into another
  kind, relay or pairing fails.
- Key compromise impersonation: with the host's static key an attacker
  can forge message 1 but cannot read message 2 or send a transport
  frame without the device's static key (`se`), so no session forms.
  With a device's static key it cannot pose as the host to that device.
- Forward secrecy: fresh ephemerals and a fresh ML-KEM key pair per
  handshake; every reconnect is a new handshake; the live session
  rekeys every 2^20 frames each way (`session.rs:139-141,168-170`).
- Nonces: implicit counters, in snow for live sessions and a u64 with
  `REKEY` after every message in the mailbox (`mailbox.rs:62-114`),
  held to snow's transport by the vectors. Any decrypt failure poisons
  the session (`session.rs:153-162`, `mailbox.rs:176-185`); replayed,
  older and reordered frames fail.
- Framing: outer and inner lengths checked, padding checked for zeros,
  wire frames capped (`session.rs:67-89`); reassembly capped at 1 MiB
  on the one stream that fragments (`stream.rs:126-130`); reserved
  streams and flags refused. `#![forbid(unsafe_code)]`.
- Randomness: `getrandom` for keys, KEM seeds, encapsulation
  randomness, rendezvous ids and pairing secrets (`lib.rs:106-110`).

**Pairing**

- The QR carries 256 bits of pairing secret and a 128-bit rendezvous id
  (`qr.rs:38-48`), lives 300 s, serves one device, and is closed after
  three attempts that fail to prove the secret; the host counts them
  itself (`pairing.rs:22-26,264-287`). A waiting device is rejected
  after 120 s. Nothing is stored before the user confirms.
- The relay never sees the QR, so it cannot pair, cannot pose as the
  host to the pairing device, and cannot replay a pairing: a replayed
  message 1 gets a fresh message 2 and no session.
- A former device knows the host's static key and, with the relay's
  help, the rendezvous id, but not the pairing secret: its handshake
  fails at the PSK.
- The device's claimed relay key must match the one the relay linked
  (`pairing.rs:214-222`).

**Revocation and expiry, against a relay that lies**

- The host refuses a link for a fingerprint it does not hold
  (`session.rs:172-179`), looks the device up again at message 1
  (`:262`) and at mailbox keying (`:388`), and acknowledges and drops
  mailbox frames from an unknown device (`mailbox.rs:402-404`).
  `Devices::by_fp` leaves out a device whose lifetime ended, by the
  host's clock at the moment of use (`devices.rs:101-106`).
- Revoking deletes the record and the mailbox and drops the device's
  links (`mod.rs:1015-1029`); a lapsed device's links are dropped on
  the next one-second tick (`mod.rs:973-1011`). A revoked device with a
  colluding relay cannot handshake, drain a mailbox or be sent data.

**Remote ops**

- Ops are matched exactly against a fixed table; arguments are filtered
  per op; method families (`relay.`, `mcp.`, `config.`, `tmux.` and
  others) are refused whatever the table says (`web.rs:345-347,
  405-411`). `device.pair`, `confirm`, `reject`, `revoke`, `input` and
  `list` are local-only; no MCP tool touches the relay or devices.
  `device.leave` removes only its caller.
- The API level is the host's constant, sent in `hello`; nothing
  negotiates it, so there is nothing to downgrade.
- Non-idempotent ops need a request id and run at most once per id;
  mailbox frames are deduplicated by `(boot, seq)` and by the cipher's
  counter; only `overlord.new_session` is accepted by mailbox.
- The local page: exact `Host` and `Origin` checks, a 32-byte token
  compared in constant time, bound to `127.0.0.1`.

**Relay**

- Links no content crypto (`cargo tree -p robot-overlord-relay`: no
  snow, ML-KEM, X25519 or `rlord_e2e`).
- Auth: fresh nonces from both sides; transcripts with a label and
  length-prefixed role, origin, both keys, both nonces and the target;
  public keys validated as uncompressed points; fingerprints are full
  SHA-256.
- Routing is scoped to the caller's own host and devices at every step;
  a connection can be replaced only by a proof of the same key; a
  rendezvous cannot be touched by another host.
- Frame parsing uses checked offsets; 20 KiB binary and 4 KiB
  pre-auth text limits are enforced.
- TLS: rustls with ring, TLS 1.3 only, in files mode; plain `ws://`
  only for a loopback origin.
- On disk: the key file 0600 and refused if group- or world-readable;
  tokens stored hashed. A leaked database shows fingerprints, which
  device belongs to which host, accounts and times; no content keys.

**Host and device storage**

- Host: `remote/` 0700, files 0600, written beside and renamed
  (`keys.rs`). The `rlord` binary and the daemon depend on neither the
  e2e nor the relay crates.
- Devices: P-256 relay keys in the Secure Enclave, this device only,
  not synchronized; the record sealed to an Enclave key; the phone's
  folder excluded from backups; no secret key crosses the FFI boundary
  to Swift (`crates/e2e-ffi/src/lib.rs:29-49`); no URL scheme or
  universal link takes a pairing code.

## Dependencies, TLS and test vectors

Commands run: `cargo tree` in several forms, `cargo xtask check-deps`
(passed), `cargo xtask e2e vectors --check` (up to date), `cargo test -p
robot-overlord-e2e` (25 passed), `cargo deny check advisories` (ok).

### What is resolved

| Crate | Version | Notes |
| --- | --- | --- |
| snow | 0.10.3, pinned | No default features; `default-resolver`, `use-curve25519`, `use-chacha20poly1305`, `use-sha2`, `use-getrandom`, `risky-raw-split`. No `hfs`, no ring resolver. |
| curve25519-dalek | 5.1.0, one copy | No features on (so no `zeroize`). snow calls `MontgomeryPoint::mul_clamped`; x25519-dalek is not in the graph. |
| libcrux-ml-kem | 0.0.11, pinned | `mlkem768` only, portable code (no SIMD features). A 0.0.x crate. |
| chacha20poly1305 | 0.11.0 | In snow and in the mailbox cipher. |
| sha2 | 0.11.1 (crypto paths); 0.10.9 in `core` only | The duplicate is on no crypto path. |
| p256 / ecdsa | 0.14.0 / 0.17.1 | `relay-proto` only. |
| rustls | 0.23.46 | `ring`; no `tls12` feature anywhere in the workspace. |
| ring | 0.17.14 | The only TLS provider. No aws-lc-rs. |
| tungstenite | 0.29.0 | |
| getrandom | 0.2, 0.3 and 0.4 | All the OS source; `wasm_js` on WASM. |
| zeroize / subtle | 1.9.2 / 2.6.1 | |

No crypto crate is a pre-release. No known advisory against the resolved
versions. `deny.toml` ignores three "unmaintained" build-time crates;
the one for RUSTSEC-2024-0436 no longer matches anything and can go.

libcrux-ml-kem states, in its README, that its portable arithmetic is
formally verified with hax and F* and that constant time is checked by
inspecting the generated assembly. We know of no public third-party
audit of this version: treat it as verified for correctness, not for
timing.

### Findings

- **D1 (medium, an assurance gap). The vectors prove stability, not
  correctness.** `crates/e2e/vectors/v1.json` is written by the code it
  checks (`vectors.rs`); the WASM build replays it in CI and the Swift
  side links the same Rust. Nothing is checked against another Noise
  implementation, the Noise test vectors, or FIPS 203 known answers.
  The mailbox cipher is held to snow's own transport, which is a good
  internal oracle. Covered: both patterns, the PSK derivations, live
  frames with rekey, mailbox keying, frames, export and gaps, streams,
  and 31 failures (tampering, wrong secret, wrong relay, revoked
  device, wrong kind, reorder, replay, truncation, oversize, poison).
  Not covered: counter exhaustion, an invalid encapsulation key, a
  truncated or wrong-version handshake message, low-order points.
  There is no fuzzing or property testing anywhere. Fix: Noise's
  published vectors for `IKpsk2` and `KKpsk2` through snow as pinned,
  ML-KEM-768 known answers through `kem.rs`, the missing negative
  vectors, and fuzz targets for `QrPayload::decode`, the handshake
  header, `stream`, `Session::decrypt`, the mailbox, and
  `relay-proto`'s parsers. User experience: none.
- **D2 (low). Keys inside snow and libcrux are never wiped.** snow
  0.10.3 has no zeroize code at all: each handshake copies the static
  private key, the ephemeral and the PSK into plain arrays. `DecapKey`
  (`kem.rs:16`) wraps the ML-KEM private key with no wipe on drop. The
  core's own `Zeroizing` suggests more cover than there is. Fix: wipe
  `DecapKey` on drop; record the rest as a known limit of snow; turn
  core dumps off in the plugin and the engine.
  **Fixed (part):** `DecapKey` is zeroed on drop through libcrux's
  `IndexMut`, no unsafe (`63328f1`). snow's copies and core dumps are
  not done.
- **D3 (low). `check-deps` holds the crate rules only partly.**
  `xtask/src/check_deps.rs:162-173`: the relay's denied list names
  `robot-overlord-e2e`, `core`, `daemon` and `web` but not the `rlord`
  binary, the TUI, `e2e-client`, `e2e-device`, `e2e-wasm`, nor
  `chacha20`, `poly1305` or the other `libcrux-*` crates; and the tree
  is read with default features only (`:376-391`). The rules hold
  today. Fix: complete the list and check with `--all-features` too.
  **Fixed:** the list is complete and every tree is read with default
  and with all features; the stale `RUSTSEC-2024-0436` ignore is gone
  (`bc9ebba`).
- **D4 (low). The WASM build always turns the `vectors` feature on**
  (`crates/e2e-wasm/Cargo.toml:19`) and exports `run_vectors`
  (`lib.rs:458`). It runs on its own state and no shipped page loads
  the WASM, but with `FixedRandom` ungated (above) it is one export
  away from a fixed ephemeral. Fix: a test-only feature.
- **D5 (informational). No post-quantum key exchange in TLS.** ring
  offers X25519 and the NIST curves. Content does not depend on TLS. A
  recorded connection later reveals metadata: identity keys,
  rendezvous ids, enrolment tokens (spent by then), who talks to whom.

### Sound

- TLS: every client and the relay build their config with the ring
  provider and `TLS13` alone (`e2e-client/src/link.rs:38-55`,
  `web/src/remote/link.rs:91-112`, `e2e-device/src/client.rs:57`,
  `relay/src/server.rs:128-149`); roots are `webpki-roots` plus an
  optional CA file; no `dangerous()` or custom verifier outside tests;
  no setting turns verification off; redirects and extensions refused.
  There is no certificate pinning and none is needed: the relay is
  pinned by its key's fingerprint over a signed challenge, and that
  identity is in every Noise prologue.
- The apps name no network API of their own (`check-deps`); the Mac
  app's only transport security key is `NSAllowsLocalNetworking`.
- Randomness: every key, seed, nonce, id and token comes from
  `getrandom` (or the Secure Enclave for the apps' P-256 keys). The one
  deterministic generator is reconnect jitter, seeded from `getrandom`.
- The `rlord` binary's tree has no e2e, relay, TLS or crypto crate; the
  relay's has no content crypto; `rlord_e2e` has no IO crates.

## Decisions (2026-12-11)

1. A view-only device does look-ups only: it watches panes and lists,
   nothing else (H1).
2. `rlord relay confirm` needs a terminal; the overlord never pairs,
   confirms or changes a device (M1).
3. The pairing prompt stays yes or no, with stronger wording (M2).
4. A relay's 4403 may still delete a device's keys: an accepted risk
   (M3).

## Open questions for the maintainer

5. Is the hardened runtime a blocker for the first Mac build anyone
   else runs (M4)? Should the Mac app lock (L8)?
6. Are device relay identities always one per host? The relay keys its
   device connections by fingerprint alone (`hub.rs:519-524`), so one
   identity used with two hosts could hold only one connection.
7. Is proxy mode on a non-loopback listener meant to be supported
   (L10)?
8. Should a mailbox be keyed afresh on every live session (L1, L2)?
9. Is a dev-dependency on an independent oracle acceptable (Noise's
   vectors, FIPS 203 known answers, fuzz targets: D1)?
10. Is libcrux-ml-kem 0.0.x accepted without a third-party audit, and
    is portable-only code intended on every target?

## What a paid external review should focus on

1. **The hybrid handshake as a composition.** A proof sketch or a
   symbolic model (Tamarin or ProVerif) of `IKpsk2`/`KKpsk2` with the
   PSK derived from an ML-KEM exchange carried inside the same
   handshake: secrecy against a later quantum attacker, authentication,
   key compromise impersonation, unknown key-share, and the binding of
   the ciphertext, which travels outside Noise's own message.
2. **The mailbox cipher.** Raw split keys from snow
   (`dangerously_get_raw_split`), a hand-kept counter, `REKEY` per
   message, the skip-ahead of 64 and the saved state: nonce reuse under
   rollback, crash ordering on both ends, and whether skipping can be
   steered by a relay.
3. **Pairing as a ceremony.** The QR as the only authenticated channel,
   the short code's role, and the confirmation UX on each surface (M2,
   M7, L9).
4. **The trust placed in the relay by clients.** Close codes, `boot`,
   `signal`, `queued`, `enroll {url}`, `limits` and `retry_after`: what
   a hostile relay can make a device or host do (M3 is one instance).
5. **The remote op table as an authorization boundary.** Each op's
   reach from a device, view-only (H1), and the paths from an op to
   code execution on the host; then the same question for agents
   running on the host (M1).
6. **Implementation review of the primitives as pinned:** snow 0.10.3
   with `risky-raw-split`, curve25519-dalek 5.1, libcrux-ml-kem 0.0.11,
   constant-time behaviour on the targets shipped (arm64, WASM).
7. **Key storage on Apple platforms** with the hardened runtime in
   place: access groups, Enclave access control flags, the vault's
   ECIES construction, and what survives a device backup or migration.
8. **Relay denial of service** under load and hostile tenants (M5, M6,
   L10), with fuzzing of `relay-proto`'s parsers and of the e2e frame
   and QR decoders.

## Owed

- Waiting for the answers above: M4, L8, L9, L10.
- M2's relay half, if wanted: the relay telling the host about pairing
  connections it refused on an open rendezvous, so the prompt can say
  another device tried the QR (a relay protocol change).
- No user-visible change, not yet done: M6's global cap on
  unauthenticated connections; L4's timeout for a link that never sends
  message 1 (it would cut the cheap check: needs another signal, such as
  a cap on idle links); L6's `Zeroizing` holders; D2's snow limit noted
  and core dumps off; L7's wording; L11's bridge token; L12's check.
- Their own piece of work: D1 (oracles and fuzzing), L1 and L2
  (re-keying the mailbox), D4 (a test-only feature for the WASM build).
- `cargo xtask ui-shots`' demo fleet has no view-only device and no
  device waiting to pair, so the review page doesn't show H1's greyed
  controls or M2's prompt. `cargo xtask app test-e2e` shoots the Mac
  app's view-only page and its actions menu (`mac-view-only*.png`). A
  waiting device could be shot from `review.spec.ts` by sending the demo
  daemon a `web.remote_state` with a `pending`, once the spec can undo
  it after the shot.
- A second, independent review by another vendor's top model in its own
  rlord session, started only after this one, reporting its findings
  back to this session (the maintainer's request, 2026-12-11), so the
  two do not find the same things by reading each other.
