// The messages between the page and rlord-web, as the plugin sends them
// (crates/web/src/http.rs, pane.rs). Hand-written: keep in step with the
// Rust side.

/** The control socket's first message after the token. */
export interface Hello {
  event: "hello";
  version: string;
  /**
   * The plugin's version plus a hash of its embedded page: a page from
   * another build reloads. A device's hello has none (its page is the app's).
   */
  build?: string;
  rev: string;
  /** This page's id (a device's id, for a device): the daemon addresses UI commands to it. */
  page: string;
  /** The remote API level (a device's hello only). */
  api?: number;
  /** The device's id (a device's hello only). */
  device?: string;
  /** Pane streams' limits (a device's hello only). */
  panes?: PaneLimits;
  /** This device may type into panes (false: view only; a device's hello only). */
  input?: boolean;
  /**
   * When this device's pairing ends, Unix seconds (null: never; a device's
   * hello only). The engine keeps it, to mark a later `revoked` `expired`.
   */
  expires_at?: number | null;
}

/** What a device's hello says of pane streams (credit is the host's to keep). */
export interface PaneLimits {
  /** Open panes per device. */
  max: number;
  /** Bytes the host sends on a stream before the device acknowledges them. */
  window: number;
  /** Frames, likewise. */
  frames: number;
}

/** Something in the daemon changed: ask for a new snapshot. */
export interface Changed {
  event: "changed";
  rev: string;
}

/**
 * The user switched this device's typing on the host (`device.input`): as
 * `hello.input`, at once (a device's only).
 */
export interface InputEvent {
  event: "input";
  input: boolean;
}

export type ErrorCode = "not_allowed" | "failed" | "bad_request" | "daemon_unavailable";

export interface Reply {
  id: number;
  ok?: unknown;
  error?: { code: ErrorCode; message: string };
}

/**
 * What a paired device gets on its control stream or by mailbox: the same
 * shape, with more codes (crates/web/src/remote/; docs/working/e2e-protocol.md,
 * "Delivery and recovery"). A device gives every request an id unique for
 * that device and reuses it when it resends: an op that changes something
 * runs at most once per id, and a resend gets the stored answer.
 */
export type RemoteErrorCode =
  | ErrorCode
  /** Over 20 requests a second (burst 40). */
  | "rate_limited"
  /** This id is still running; its answer follows, by every way it was asked. */
  | "in_progress"
  /** This id was running when the host stopped: it may or may not have happened. */
  | "interrupted"
  /** Done, but the answer was too large to keep or to send by mailbox. */
  | "too_large"
  /** `pane.open`: the target isn't running (opening never starts it). */
  | "not_running"
  /** `pane.open`: no such session (or no overlord yet). */
  | "not_found"
  /** `pane.open`: this device, or the host, has as many panes open as it may. */
  | "too_many";

export interface RemoteReply {
  id: string | number;
  ok?: unknown;
  error?: { code: RemoteErrorCode; message: string };
}

/** A UI command from the overlord, for this page (`UiCmd`). */
export interface UiEvent {
  event: "ui";
  cmd: UiCmd;
}

export type ControlMessage = Hello | Changed | UiEvent | Reply;

/**
 * The ops the daemon takes from the page: its allow-list
 * (`crates/daemon/src/web.rs` `OPS`; a daemon test holds this list to it).
 */
export const OPS = [
  "snapshot",
  "session.get",
  "overlord.ensure",
  "session.resume",
  "session.restart",
  "session.stop",
  "overlord.ask",
  "session.archive",
  "session.unarchive",
  "session.rename",
  "session.describe",
  "session.notes",
  "session.tag",
  "session.pin",
  "session.details",
  "tag.order",
  "tag.rename",
  "overlord.switch",
  "page.report",
  "page.pending",
  "view.default",
  "keys.list",
  "term.theme",
  "form.defaults",
  "form.repos",
  "form.setup",
  "overlord.new_session",
  "overlord.setup_request",
  "session.fork",
  "device.list",
  "device.pair",
  "device.pair_cancel",
  "device.confirm",
  "device.reject",
  "device.revoke",
  "session.messages",
  "device.leave",
  "pane.open",
  "pane.take",
  "device.input",
  "update.notice",
] as const;

export type Op = (typeof OPS)[number];

/** The close code for a missing or wrong token. */
export const CLOSE_UNAUTHORIZED = 4401;

// The `snapshot` op's answer (crates/daemon/src/web.rs `snapshot`),
// checked against test/fixtures/snapshot.json, which a daemon test keeps
// in step with the real answer (crates/daemon/tests/web_api.rs).

/** A session's stored status (`rlord_core::types::Status`). */
export type Status = "starting" | "working" | "waiting_input" | "idle" | "stopped" | "error";

/** Every session field (`rlord_core::types::Session`), as listed. */
export interface SessionBase {
  id: string;
  name: string;
  name_locked: boolean;
  agent: string;
  agent_session: string | null;
  agent_session_trust: string;
  project_path: string;
  tmux_session: string | null;
  status: Status;
  /** How the status is shown to people ("needs you", "your turn"). */
  status_label: string | null;
  group_path: string;
  pinned: boolean;
  /** Times are milliseconds since the epoch. */
  created_at: number;
  archived_at: number | null;
  last_user_msg_at: number | null;
  last_agent_msg_at: number | null;
  last_state_change_at: number | null;
  last_rlord_msg_at: number | null;
  repo_path: string | null;
  workspace_path: string | null;
  branch: string | null;
  description: string;
  notes: string;
  model: string | null;
  tags: string[];
  agents_running: number;
  agents_total: number;
  /** "" for a session, "overlord" for the overlord. */
  role: string;
  summary: string;
  summary_at: number | null;
  codex_daemon: boolean;
  forked_from: string | null;
  forked_from_name: string | null;
  /** When a person's terminal last showed it (the attention queue). */
  last_viewed_at: number | null;
  /** Why it waits: "permission" or "question" (needs you), "finished" or
   * "failed" (your turn); null when not known. */
  attention_reason: string | null;
  fork_count: number;
  live_fork_count: number;
  /** Subagents still running after the turn ended (status idle), else null. */
  async_tasks: number | null;
  /** Each such subagent, oldest first (at most 5), else null. */
  async_work: BackgroundTask[] | null;
  /** Background shells, any status, else null. */
  async_shells: { count: number; tasks: BackgroundTask[] } | null;
  /** What the list shows: a usage limit, then background work, else the status. */
  shown_status: Status | "limited" | "background";
  /** Which screen holds its pane: null when none does. */
  control: Control | null;
  /** The overlord's messages waiting for it, else null. */
  mail: Mail | null;
  /** A draft rlord set aside in Claude Code's prompt stash: "pending"
   * (messages hold), "stale" (it may still be stashed), else null. */
  draft_stash: "pending" | "stale" | null;
  /** A failed start (stored stopped, shown as error): what its pane
   * showed when it died. Only on such rows. */
  start_error?: { at: number; exit: number | null; text: string };
  /** true while rlord holds its messages for a compaction it asked for
   * (`compact_session`), else null. */
  compacting: true | null;
}

/** Messages from the overlord waiting for a session (`send::annotate`). */
export interface Mail {
  /** Why they're held, else null (they wait for its turn to end). */
  held: string | null;
  kind: string | null;
  /** Its first prompt waits to go in. */
  first: boolean;
  /** A draft in its input holds them. */
  draft: boolean;
}

/** The screen that holds a pane (decision 3 of slice 5): only its keys reach it. */
export interface Control {
  /** `terminal`, `page:<id>` or `device:<id>`: compare with this page's surface. */
  holder: string;
  /** (`device` a paired phone or Mac: `phone` from a host at API 3.) */
  by: "terminal" | "web" | "device" | "phone";
  /** How other screens name it ("laptop's terminal", "a browser on laptop", the phone's name). */
  name: string;
  /** It left; it keeps control a while (30 s) before passing it on. */
  away: boolean;
  /** The holder's size: the window's. */
  cols: number;
  rows: number;
}

/** One piece of background work. */
export interface BackgroundTask {
  label: string;
  started_at: number;
}

/** A session stopped on a usage limit. */
export interface Limit {
  resets_at: number;
  /** The reset time as a clock ("14:05"). */
  until: string;
  reset: boolean;
  kind: string | null;
  /** A job will resume it. */
  resume: boolean;
}

export interface Usage {
  turns: number;
  tokens: number;
  context: number;
  window: number | null;
  context_pct: number | null;
}

/** A list row: a session, with what the daemon adds to rows. */
export interface Row extends SessionBase {
  status_label: string;
  /** Still being read at daemon start. */
  loading: boolean;
  summarizing: boolean;
  remote: unknown;
  limit: Limit | null;
  usage: Usage | null;
  usage_metric: string;
  usage_loading?: boolean;
}

/** One folder a session lived in (`session.get`'s `folders`). */
export interface SessionFolder {
  path: string;
  repo_path: string | null;
  workspace_path: string | null;
  branch: string | null;
  head: string | null;
  /** The first commit seen there (`head` differs: its checkout moved). */
  first_head: string | null;
  /** When it came (ms; null: before rlord kept history). */
  from: number | null;
  /** When it left (ms; null: it is still there). */
  to: number | null;
  /** Why it left: `moved`, `recreated` or `relocated`. */
  why: string | null;
  /** Who moved it away: hook, restart, user, overlord or session. */
  by: string | null;
}

/**
 * Op `session.details` (crates/daemon/src/web.rs `session_details`;
 * test/fixtures/session_details.json): what the desktop page's details
 * panel shows beyond a list row, worded by the daemon.
 */
export interface SessionDetails {
  /** The session as `session.get` gives it (labelled; no `control`). */
  session: Omit<SessionBase, "control"> & {
    status_label: string;
    remote: unknown;
    limit: Limit | null;
    usage: Usage | null;
    /** Its forks, oldest first (left out when none). */
    forks?: { id: string; name: string; archived: boolean }[];
    /** Where it has lived, the current folder first (at most 20). */
    folders: SessionFolder[];
  };
  /** The card's rows in rlord's words (`status`, `shells`, `remote`, `codex`, `forked`, `forks`, `agents`). */
  card: { key: string; text: string }[];
  /** Its sub-agents, the latest first (at most 8); `result` is its first line. */
  subagents: {
    agent_type: string;
    description: string;
    started_at: number | null;
    finished_at: number | null;
    result: string;
  }[];
  /** Its event log, the latest first (at most 50); `text` is the payload in one line. */
  events: { ts: number; kind: string; text: string }[];
  /** Every tag in use, archived sessions' too, with how many sessions have it. */
  tags: { tag: string; count: number }[];
}

/** One of the overlord's agents (Claude Code, Codex, OpenCode). */
export interface RosterEntry {
  active: boolean;
  agent: string;
  /** Its overlord session exists (it may be stopped). */
  exists: boolean;
  id: string | null;
  installed: boolean;
  label: string;
  running: boolean;
  status: Status | null;
  status_label: string | null;
  tmux_session: string | null;
}

/** The active overlord and its roster. */
export interface Overlord extends SessionBase {
  effort: string;
  limit: Limit | null;
  conversations: {
    earlier: number;
    fresh_at: number | null;
    reason: string | null;
    why: string | null;
  } | null;
  overlords: RosterEntry[];
}

export interface Group {
  /** "" is the untagged sessions. */
  tag: string;
  label: string;
  count: number;
  favourite: boolean;
}

export interface Snapshot {
  rev: string;
  rows: Row[];
  groups: Group[];
  /** Null before the overlord is set up. */
  overlord: Overlord | null;
  /** Every status, in the list's order, with its label. */
  statuses: { status: Status; label: string }[];
  /** Remote access, for the header (a local page's snapshot only). */
  relay: RelaySummary;
}

/** A device that scanned a pairing code and waits for the user (times: Unix seconds). */
export interface PendingDevice {
  name: string;
  /** Six digits; the device shows the same. */
  code: string;
  expires: number | null;
  /** Earlier tries on this code that failed (absent from an older rlord). */
  failed?: number;
}

/** Remote access in a snapshot (crates/daemon/src/relay.rs `summary`). */
export interface RelaySummary {
  enabled: boolean;
  connected: boolean;
  /** How many devices are paired. */
  devices: number;
  pending: PendingDevice | null;
}

/** The answer when the asked `rev` is still current. */
export interface Unchanged {
  unchanged: true;
  rev: string;
}

/** The `snapshot` op's `view`: a `session.list` query. */
export interface Query {
  archived?: "live" | "only" | "all";
  sort?: Sort;
  reverse?: boolean;
  /** The filter box's text; the daemon reads its `tag:` / `status:` tokens. */
  query?: string;
  /** The usage measure; none: the user's own (or the configured one). */
  usage?: string;
}

export type Sort = "activity" | "user" | "state" | "created" | "name" | "usage";

// The overlord's UI commands for this page (crates/daemon/src/ui.rs; one
// of each in test/fixtures/ui_cmds.json, written by a daemon test).

/** A list view as the daemon and the TUI hold it (`ui::normalize_view`). */
export interface ListView {
  /** The filter box's text (the TUI's syntax: `tag:x status:needs …`). */
  query: string;
  /** A sort label (`updated`, `user`, `state`, `created`, `name`, `usage`). */
  sort: string;
  reverse: boolean;
  /** The usage measure (`turns`, `tokens`, `context`); null: the default. */
  usage: string | null;
  archived: string;
  tab: string;
  /** The picked group ("" untagged); null: none. */
  group: string | null;
}

/** The code folder as configured now (`setup.status`). */
export interface SetupStatus {
  code_dir: string;
  done: boolean;
  needed: boolean;
  repo_roots: string[];
  roots_default: string;
  skipped: boolean;
  /** `[limits] auto_resume`; null: not chosen yet (the form asks). */
  auto_resume: boolean | null;
}

export type UiCmd =
  | { cmd: "goto"; id: string; overlord: boolean }
  | { cmd: "show_list" }
  | { cmd: "set_view"; view: ListView; select?: string }
  | { cmd: "keys"; row: string }
  | { cmd: "notice"; text: string };

/** One agent the forms offer (`session.defaults`' `agents`). */
export interface AgentChoice {
  name: string;
  label: string;
  installed: boolean;
  /** rlord can run it (false: `too_old` says the version). */
  supported: boolean;
  too_old: string | null;
  hooks: boolean | null;
  model: string;
  models: string[];
  install: { command: string; docs: string; via: string; alternatives: unknown[] } | null;
}

/** The forms' defaults (op `form.defaults`). */
export interface FormDefaults {
  agent: string;
  agents: AgentChoice[];
  base: string;
  code_dir: string;
  default_repo: string;
  model: string;
  workspace: boolean;
}

/** One repo the finder knows. */
export interface RepoChoice {
  path: string;
  default: boolean;
  last_used_at: number | null;
}

/** The repo finder (op `form.repos`). */
export interface FormRepos {
  repos: RepoChoice[];
  /** The first disk scan is still running: ask again shortly. */
  scanning: boolean;
  /** Folders the scan left out, and why (`text`: the why in words). */
  skipped: { path: string; why: string; text: string }[];
  skipped_more: number;
  roots: string[];
  code_dir: string;
  depth: number;
}

/** A code folder rlord suggests, or an alternative. */
export interface Candidate {
  path: string;
  [k: string]: unknown;
}

/** The code-folder form's look-up (op `form.setup`). */
export interface FormSetup {
  status: SetupStatus;
  suggest: {
    suggestion: Candidate | null;
    alternatives: Candidate[];
    code_dir: string;
    needed: boolean;
    done: boolean;
    roots: { configured: string[]; effective: string[] };
    roots_default: string;
    sources: Record<string, unknown>;
  };
}

/** One key rlord binds (op `keys.list`). */
export interface KeyRow {
  id: string;
  does: string;
  where: string;
  /** How it reads on this system (`⌥d`, `Alt-d`; "off"). */
  key: string;
  /** The key in the list's spelling (`alt-d`, `R`, `enter`; "" when off). */
  spec: string;
  default: string;
  findings: { level: string; text: string }[];
}

/** Op `update.notice`: a newer rlord release and the command that installs it, or null. */
export interface UpdateNotice {
  version: string;
  command: string;
}

/** One variant of the terminal's colours (`term.theme`): xterm.js's names, each `#rrggbb`. */
export interface TermVariant {
  /** The palette's name (`rlord-dark`, `catppuccin-latte`). */
  name: string;
  dark: boolean;
  colors: Record<string, string>;
  /** The desktop page around the terminal (`Palette::page`): its CSS tokens, without `--`. */
  page: Record<string, string>;
}

/** Op `term.theme`: rlord's `theme` as the terminal's and the desktop page's colours (test/fixtures/term_theme.json). */
export interface TermTheme {
  /** As set in config.toml. */
  theme: string;
  /** A family: the page follows the browser's light or dark appearance. */
  follows: boolean;
  dark: TermVariant;
  light: TermVariant;
}

// Remote access (crates/daemon/src/relay.rs; test/fixtures/device_*.json,
// written by a daemon test).

/** A paired device (times: Unix seconds). */
export interface Device {
  /** 16 hex characters. */
  id: string;
  name: string;
  paired_at: number | null;
  /** Null: never seen since pairing. */
  last_seen: number | null;
  /** Connected through the relay now. */
  linked: boolean;
  /** May type into panes (false: view only). */
  input: boolean;
  /** When its lifetime ends (chosen when it was paired); null: never. */
  expires_at: number | null;
  /** Its lifetime has ended: the computer refuses it until it pairs again. */
  expired: boolean;
}

/** Remote access as it is now (op `device.list`). */
export interface DeviceList {
  enabled: boolean;
  /** The relay's origin ("" before `rlord relay setup`). */
  relay: string;
  relay_key: string;
  plugin: { installed: boolean; state: string; problem: string | null };
  /** The rest is the plugin's word (false: it isn't running, or hasn't said). */
  reported: boolean;
  connected: boolean;
  error: string | null;
  devices: Device[];
  /** A pairing code is open (until `expires`). */
  pairing: { expires: number | null } | null;
  pending: PendingDevice | null;
}

/** A pairing offer (op `device.pair`): the QR's text, and its modules to draw. */
export interface PairOffer {
  qr: string;
  /** Unix seconds. */
  expires: number;
  /** Seconds the device stays paired once confirmed; null: never. */
  lifetime: number | null;
  /** Rows of "1" (dark) and "0" (light), square, without the quiet zone. */
  qr_rows: string[];
}

/** One message of a session's conversation (op `session.messages`). */
export interface TranscriptMessage {
  /** Its place in the transcript: pass as `before` for the ones before it. */
  line: number;
  who: "you" | "agent" | "tool";
  at: string | null;
  text: string;
}

// ---------------------------------------------------------------------
// The phone app (slice 4): the messages between the page and the app's
// native side (docs/working/web-ui-remote.md, "The bridge and
// RemoteTransport"). Kept in this block, apart from the rest.

/** Every op the page may send (`session.messages` is in `OPS` now). */
export type PageOp = Op;

/** A session's recent conversation (op `session.messages {ref, before, limit}`); the overlord's by its id. */
export interface SessionMessages {
  session: { id: string; name: string; agent: string; conversation: string | null };
  messages: TranscriptMessage[];
  /** Earlier ones are left. */
  more: boolean;
}

/** The phone's connection, as its engine reports it. */
export type ConnKind =
  | "unpaired"
  /** No network. */
  | "offline"
  | "connecting"
  /** Linked to the relay, no session with the host yet. */
  | "relay"
  | "host_offline"
  | "live"
  | "wrong_relay"
  | "revoked"
  | "update_app"
  | "update_host"
  | "suspended";

export type PairingKind = "scanned" | "connecting" | "waiting" | "done" | "rejected" | "failed";

export type OutboxState = "waiting" | "sent" | "running" | "failed" | "interrupted";

/** A request the engine keeps until it is answered (a described new session, as the page sees it). */
export interface OutboxItem {
  /** The engine's id for it (pass to `cancel`). */
  id: string;
  op: string;
  /** Its text, when the engine names one (`args.text`). */
  text?: string;
  /** When it was asked (Unix ms). */
  at: number;
  state: OutboxState;
  error?: { code: string; message: string };
}

export interface ConnEvent {
  event: "conn";
  state: ConnKind;
  host?: string;
  /** The relay's origin. */
  relay?: string;
  /** One line more. */
  detail?: string;
  /** `revoked` because the pairing's lifetime ended (the hello's `expires_at`). */
  expired?: boolean;
}

export interface PairingEvent {
  event: "pairing";
  state: PairingKind;
  relay?: string;
  /** The default device name (`scanned`). */
  name?: string;
  /** Six digits (`waiting`). */
  code?: string;
  reason?: string;
}

export interface OutboxEvent {
  event: "outbox";
  items: OutboxItem[];
}

export interface StatusEvent {
  event: "status";
  host?: string;
  relay?: string;
  state: ConnKind;
  device_id?: string;
  device_name?: string;
  keys: "hardware" | "software";
  /** The engine's version. */
  version: string;
  api: { min: number; max: number };
}

/** The shell's own settings (answers every `settings` message). */
export interface SettingsEvent {
  event: "settings";
  app_lock: boolean;
  notifications: boolean;
  /** (`bridge`: `rlord-device bridge`, the desktop stand-in for development.) */
  platform: "ios" | "android" | "bridge";
  /** A debug build: the page mirrors a terminal's text into a hidden element (UI tests read it). */
  debug?: boolean;
  /** The shell can dictate (its speech model is bundled): the Voice input mode exists. */
  dictation?: boolean;
  /** The input mode picked last (the page's own storage doesn't outlive the app). */
  input_mode?: "dock" | "terminal" | "voice" | "keys";
}

/**
 * The shell's: the user swiped right from the screen's left edge (its own
 * edge gesture, which wins over the terminal's touches). The page goes
 * back, as its back link does.
 */
export interface BackEvent {
  event: "back";
}

/** The shell's answer to `{"app":"paste"}`: the pasteboard's text ("" when it has none). */
export interface PasteEvent {
  event: "paste";
  text: string;
}

/** The shell's speech model: not loaded, loading, ready, or its load failed. */
export type VoiceModel = "cold" | "loading" | "ready" | "failed";

/**
 * On-device dictation, from the shell: `listening` with the text so far
 * (none until the model is ready), `working` while the last pass runs,
 * `done` with the text, `idle` after a cancel, `error`, and `model` when
 * only the model's state changed. Each carries the model's state
 * (`first`: the load under way is the first of this install, the slow one).
 */
export type DictationEvent = (
  | { event: "dictation"; state: "listening"; text: string }
  | { event: "dictation"; state: "working"; text: string }
  | { event: "dictation"; state: "done"; text: string }
  | { event: "dictation"; state: "idle" }
  | {
      event: "dictation";
      state: "error";
      /** `denied`: no microphone access; `no_model`: none bundled. */
      error: "denied" | "no_model" | "failed";
      message: string;
    }
  | { event: "dictation"; state: "model" }
) & { model?: VoiceModel; first?: boolean };

/** What the native side sends the page beyond the control socket's messages. */
export type AppEvent =
  | ConnEvent
  | PairingEvent
  | OutboxEvent
  | StatusEvent
  | SettingsEvent
  | PasteEvent
  | DictationEvent
  | BackEvent;

// Panes over the bridge (docs/working/web-ui-remote.md, "Slice 5 build",
// "Engine and page (the bridge)"). A pane is a stream of the device's
// session: `pane.open` (an ordinary request) opens it, these carry it.

/** `pane.open {stream, target, cols, rows}`'s answer. */
export interface PaneOpened {
  stream: number;
  /** The session's id (the overlord's, for `overlord`). */
  id: string;
  name: string;
  overlord: boolean;
  /** This device may type (false: view only). */
  input: boolean;
  /** This device holds the pane. */
  control: boolean;
  /** The size the view is attached at: this device's when it holds the pane, else the window's. */
  cols: number;
  rows: number;
  window: { cols: number; rows: number };
  /**
   * The pane's inline history (oldest first, at most 128 KiB, the newest
   * lines kept), when the open asked for `history` lines: the desktop
   * page's scrollback, written ahead of the live screen.
   */
  history?: string;
}

/** `pane.take {target, cols, rows}`'s answer. */
export interface PaneTaken {
  control: boolean;
  cols: number;
  rows: number;
}

/** Why a stream closed: the host's reasons, and `link` (the engine's: the session ended). */
export type PaneCloseReason = "ended" | "closed" | "revoked" | "overflow" | "failed" | "link";

/** The engine to the page, for one stream. */
export type PaneEvent =
  | { event: "pane"; stream: number; type: "data"; b: string }
  | { event: "pane"; stream: number; type: "closed"; reason: PaneCloseReason; message?: string };

/** The page to the engine, for one stream (events, not ops: no rate limit). */
export type PaneMessage =
  | { pane: "input"; stream: number; b: string }
  | { pane: "resize"; stream: number; cols: number; rows: number }
  /** Cumulative: what xterm.js has parsed of this stream. */
  | { pane: "ack"; stream: number; bytes: number; frames: number }
  | { pane: "close"; stream: number };

/** What the page sends the native side beyond requests. */
export type AppMessage =
  | { app: "ready" }
  | { app: "status" }
  | { app: "pair_continue"; name: string }
  | { app: "pair_cancel" }
  | { app: "unpair" }
  | { app: "cancel"; request: string }
  /** The shell's: opens the native scanner. */
  | { app: "scan" }
  /**
   * The shell's (the Mac app, which has no scanner): a pairing code the
   * user pasted (`rlord relay pair --text` on the host), handed to the
   * engine as a scan with the shell's default device name.
   */
  | { app: "pair_code"; code: string }
  /** The shell's: sets what is given, answers `settings` either way. */
  | {
      app: "settings";
      app_lock?: boolean;
      notifications?: boolean;
      /** The input mode under a pane, kept by the shell across restarts. */
      input_mode?: "dock" | "terminal" | "voice" | "keys";
    }
  /** The shell's: answered `paste` with the pasteboard's text (iOS shows its paste notice). */
  | { app: "paste" }
  /** The shell's: puts `text` on the pasteboard. */
  | { app: "copy"; text: string }
  /** The shell's: on-device dictation, answered by `dictation` events. */
  | { app: "dictate_start" }
  | { app: "dictate_stop" }
  | { app: "dictate_cancel" }
  /** The shell's: load the speech model now (Retry after a failed load). */
  | { app: "dictate_warm" }
  /** The shell's (the iOS app only): one haptic for a result the user may have missed; no answer. */
  | { app: "haptic"; kind: HapticKind };

/**
 * A haptic's meaning: outcomes, not gestures (a Send that may not have
 * arrived, the pane taken by another screen: `warning`; a Send refused:
 * `error`). A key click can't come through it without a contract change.
 */
export type HapticKind = "warning" | "error";

/** Everything the native side sends the page. */
export type BridgeMessage = ControlMessage | InputEvent | RemoteReply | AppEvent | PaneEvent;
