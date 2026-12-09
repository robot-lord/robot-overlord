**Status:** in progress (built on `feat/web-ui-6`; real runs on each agent's overlord owed to the user, "Owed")

# Forms hand off to the overlord

The plan below is Fable's; "The user's calls" overrides it where they
differ. It replaces the "propose" and "confirm" steps of
CLAUDE.md's "Input: describe, then confirm" with a hand-off: the form
sends what the user typed to the overlord, the user lands in the
overlord, and any back-and-forth happens there in conversation. The
overlord then acts through a cheap rlord tool.

The user's direction (2026-12-09):

> Rather than editing the form we pass off the editing to the overlord
> with guidance instructions, probably lightly in the form and in more
> detail in the instructions for the overlord as part of rlord, and the
> overlord can go back and forth with the user from there if needed.

> this form updating should also be mediated by the overlord. You'd fill
> out the form, that and the user gets sent to the overlord and it would
> do the actual config editing and confirmation the folder exists + back
> and forth with the user.

> the whole point of the project is to have things go to the overlord,
> not be done manually.

## The user's calls (2026-12-09)

These override the plan below where they differ.

1. **Fork stays plain code** (open question 1: no). The list's fork
   action forks directly, with no overlord turn. Forking is easy for the
   overlord too: `fork_session` (MCP, a worker tool that asks) and
   `rlord fork` (CLI) already existed, and `overlord.md` routes "fork X"
   to `fork_session`. Nothing added.
2. **No picked-hint guard** (open question 3: no). `create_session`
   takes no `request_id` or `overrides`; the `request_provenance` kv row
   and `request_id:` line are gone. The user: the form's request, with
   which hints were picked or defaulted, shows in the overlord's own
   conversation as the prompt it was sent, and that is enough;
   `overlord.md` ("Requests from a form") tells it how to treat picked
   hints.
3. **No summary of the sent request.** The request appears in the
   overlord session as the message it received; the outbox line stays
   as it was (sending, delivered, failed). Section 5's "outbox line
   gains a plain-code summary" is dropped, and with it open question 7.
4. **Rollout: the old path goes in this same change** (open question
   8): `confirm_new_session`, `confirm_setup`, `propose_session`, the
   reopened forms on TUI, web and phone, `form.setup_save` and
   `session.new` on the page. `setup.apply` stays only for the first
   run's skip. Real runs on Claude Code, Codex and OpenCode overlords
   are owed to the user ("Owed").
5. **`propose_session` goes** (open question 2: as recommended).
6. Open questions 4 and 5 as recommended: the auto-resume row stays
   saved by plain code as the form is sent; one tool for the code
   folder (`set_code_folder` without a folder suggests).
7. **Form copy, final** (the user: don't choke forms with verbose copy;
   minimal labels):
   - New session: the description field is labelled "Prompt", with the
     placeholder `Describe the session you want to create: "Make me a
     session named data-analytics for working on our KPI pipeline in my
     data-science repo"`. Hint fields are simply labelled optional. The
     explanatory paragraph ("Optional hints: leave them as they are and
     the overlord works them out… Your description wins…") is removed,
     and Fable's "Skip any of these…" line is not added. The approved
     line under the title stays: "Sends this to the overlord, which
     starts the session. You can also ask the overlord or any of your
     sessions to start one."
   - Code folder: only the approved line under the title ("Sends this
     to the overlord, which checks the folder and updates your
     settings."); Fable's "If the folder doesn't exist or something is
     unclear, the overlord asks you there." is dropped. Field labels
     short, with the same "optional" marker (no "(optional, for the
     overlord)").
   - Fork: no copy line (Fable's "Forks this session right away. You
     can also ask the overlord to fork one." is dropped).

It builds on `docs/working/web-desktop.md`, Decisions 2026-12-09 (no
manual form anywhere; the code-folder form and `rlord setup PATH` go
through the overlord) and settles two items that doc lists as owed:
`propose_session`, and the code-folder form's save path.

## What exists today

- **New session (`n`)**: `tui/src/newform.rs`, `web/ui/src/forms/NewSession.tsx`
  (shared with the phone). Sends `overlord.new_session`, formatted by
  `ask::format_request` as a `[rlord new-session request]` with
  `confirmed:`, `request_id:`, hints labelled picked/default/"your
  earlier pick", and the description. On a contradiction the overlord
  calls `confirm_new_session`, which reopens the form pre-filled
  (`ui::confirm_new_session`, the `request_provenance` and
  `confirm_pending` kv rows, the `confirm_new_session` UI command on
  TUI, web and phone); the user sends it back `confirmed: yes`.
- **Overlord's proposal**: `propose_session` opens the old full form
  filled in by the overlord (`FormKind::Proposal`, the page's `manual`
  kind, `session.new`, `Daemon::proposals`).
- **Code folder**: `tui/src/setupform.rs`, `forms/CodeFolder.tsx` and
  `forms/setup.ts`, `rlord setup`. Sends `overlord.setup_request`
  (`ask::format_setup_request`, which already says by plain code whether
  the folder exists). The overlord answers with `confirm_setup`, which
  reopens the form with its proposal; the user's confirm is saved by
  plain code (`setup.apply`, the page's `form.setup_save`), asking twice
  before creating a folder or taking `$HOME`.
- **Fork (`f`)**: `tui/src/forkform.rs`, `forms/Fork.tsx`. Plain code
  (`session.fork`), no overlord turn.
- **Landing**: every send already lands the user in the overlord
  (`App::land_in_overlord`, the page's `#/overlord` modal, the phone's
  overlord view), and the overlay's top row says a form sent a message
  (`ask::Outbox`: "Your new-session form", sending, delivered, failed).

## 1. The new loop

Describe, then hand off:

1. **Describe.** As today: the user's words, with option fields below as
   optional hints.
2. **Send.** The form sends the description and each hint with whether
   the user picked it or left the default, then closes. The user lands
   in the overlord with the request in view.
3. **The overlord resolves it, in conversation.** The description wins
   over a hint left at its default. Where the description contradicts a
   hint the user picked, or something that changes the outcome is
   unknown, the overlord asks in one short message and waits. It never
   reopens a form.
4. **The overlord acts** through a cheap rlord tool that does the
   deterministic checks, then says in one line what it did and anything
   it changed from the hints.

What goes away: the reopened pre-filled form, "changed" markers, the
`confirmed:` round, the `confirm_*` tools, and the code-folder form's
plain-code save.

### Proposed CLAUDE.md wording

Replaces the whole "Input: describe, then confirm" section.

```markdown
## Input: describe, then hand off to the overlord

rlord takes config-style input (a new session, the code folder; any
form with options tomorrow) as a request to the overlord, not a
terminal form that edits settings:

1. **Describe.** The user says what they want in their own words. Option
   fields sit below as *optional hints*: shown with their defaults,
   visibly secondary, and labelled so the user knows they can skip them.
   One muted line under the title says the form goes to the overlord.
2. **Send.** The form sends the description plus each hint and whether
   the user picked it or left the default, closes, and lands the user in
   the overlord (the TUI's overlay, the web page's modal, the phone's
   overlord view) with the request in view.
3. **The overlord resolves it in its own conversation.** The description
   wins over a default. If it contradicts a hint the user picked, or
   something that changes the outcome is unknown, the overlord asks
   there, briefly, and waits. No form is reopened.
4. **The overlord acts through a cheap rlord tool** that does the
   deterministic part (the folder exists, the config write, the launch)
   and returns what changed, then says in one line what it did.

A form never saves by itself and never comes back pre-filled. A new
form follows this loop: a describe field, hint fields with defaults, a
`[rlord … request]` message (`ask.rs`), a plain-code tool for the
overlord to act with, and `overlord.md` rules for when to ask and when
to act. Reference: `n` in the list (`tui/src/newform.rs`,
`ask::format_request`, `create_session`) and the code-folder form
(`tui/src/setupform.rs`, `ask::format_setup_request`,
`set_code_folder`).

The exception is a direct action on one session the user selected, with
a few options that each have a safe default: the fork form (`f`,
`tui/src/forkform.rs`) forks by plain code (`session.fork`), as stop
and archive do. The overlord forks too (`fork_session`) when asked in
words.
```

(The last paragraph follows the recommendation on fork below; drop it
if the user decides fork goes through the overlord.)

## 2. Per form

### New session (`n`)

**Sends** `overlord.new_session` as today, minus `resolved` and
`confirmed`. The message loses its `confirmed:` and `request_id:` lines
and the "your earlier pick" label; each hint says `picked by the user`
or `default`, or `(you choose)`.

```
[rlord new-session request]
hints (optional; the description wins over a default; ask before overriding one the user picked):
- repo: /r/web (picked by the user)
- agent: claude (default)
- model: opus (default)
- worktree: yes (default)
- base: (the configured default)
- tags: (you choose)
description:
fix the login flake
```

**In-form guidance** (*superseded by call 7*; copy for the user to approve, except the first):

- Under the title, approved 2026-12-09, unchanged: "Sends this to the
  overlord, which starts the session. You can also ask the overlord or
  any of your sessions to start one."
- Under "Optional hints", one muted line, new: "Skip any of these. The
  overlord decides from your description and asks you if something is
  unclear."
- Send button and key hint: "Send to the overlord" (as today).
- Removed: "Check the hints below, then send to launch it as shown."
  and the reopened form's titles ("Your new session, as the overlord
  would launch it", "The overlord's proposal").

**The overlord** resolves hints (rules in section 4), may do the quick
groundwork it does today (`find_repos`, `list_sessions`), launches with
`create_session` (prompt verbatim, `context`, `related`), files it
(`update_session`), and replies in one line: name, repo, and anything
it changed or assumed. Then it asks whether to go there, as today.

### Code folder (`:setup`, first run, the page's Code folder, `rlord setup`)

**Sends** `overlord.setup_request` as today: description (optional),
the folder with its source, the roots choice with its source. The
message keeps its plain-code facts and gains one: whether the folder is
`$HOME`.

```
[rlord setup request]
hints (optional; the description wins over a default; ask before overriding one the user picked):
- code folder: /h/ko (picked by the user; doesn't exist yet)
- repo finder scans: the code folder only (rlord's default; to keep this: repo_roots: [])
description: (none: the user sent the hints as they are)
```

Folder states, all by plain code: `exists`, `doesn't exist yet`,
`not checked: macOS guards it`, `your whole home folder`. Sources:
`picked by the user`, `suggested by rlord`, `current setting` (the
`proposed by the overlord` source goes: no form carries a proposal).

**In-form guidance** (*superseded by call 7*; copy for the user to approve):

- Under the title, the placeholder from decision 4, still awaiting
  approval: "Sends this to the overlord, which checks the folder and
  updates your settings."
- Under it, new: "If the folder doesn't exist or something is unclear,
  the overlord asks you there."
- Describe field label (as today): "Where is your code? (optional, for
  the overlord)".
- No overlord: "No overlord yet. Set one up first (rlord asks on
  start), then send this." Nothing is saved (decision 4 stands).
- Removed: the form's own "create it?" and "use your whole home
  folder?" second-press prompts (`confirm_create`, `confirm_home`,
  `SaveCall::AskCreate`/`AskHome`, the page's `ask` state): the overlord
  asks instead, and the tool refuses without the user's yes.

**The overlord** calls `set_code_folder` (section 3). A folder that
exists and isn't contradicted: it saves and says what changed in one
line. A folder that doesn't exist, is `$HOME`, or that the description
contradicts: it asks first, then saves with `create` or `allow_home`
only after the user's yes. A refusal from the tool (a git repo, a
system folder) it passes on in one line and asks which folder they
meant.

**Auto-resume row** (shown while `[limits] auto_resume` is unset): stays
saved by plain code as the form is sent (`limits.auto_resume`, as
today). It is the user's own explicit pick of a yes/no setting with
nothing to check. Open question 4.

**First run**: Esc still records the skip by plain code (`setup.apply
{skip: true}`: the user declining, not a save). Sending lands in the
overlord, which is where the first-run sequence ended anyway
(`then_overlord`); `setup_reply_flags` and the reopen-as-first-run path
go.

### Fork (`f`)

**Recommendation: keep it plain code, no overlord turn.** It isn't
config-style input: it is a direct action on the one session the user
selected, like stop, restart or archive. Its options (a first prompt, a
name, a new worktree) each have a safe default and nothing in them can
contradict anything: the prompt is the fork's first prompt, not a
description for the overlord to interpret. An overlord turn would add
tokens and a wait and decide nothing ("Plain code is the overlord's
backbone"). The overlord already forks on a request in words
(`fork_session`).

One muted line under the title, for approval: "Forks this session right
away. You can also ask the overlord to fork one." *Dropped (call 7): no
copy line.*

If the user wants it through the overlord for consistency (open
question 1): the form sends a `[rlord fork request]` (session, prompt,
name, worktree, each picked or default), lands in the overlord, and the
overlord calls `fork_session` as is. No new tool; the cost is an
overlord turn per fork.

## 3. MCP tools

### Removed

- `confirm_new_session`: the reopened form.
- `confirm_setup`: the reopened code-folder form.
- `propose_session`: **recommended to go too** (open question 2). It is
  the last form the overlord fills in for the user to edit and launch,
  which is exactly what the new direction replaces: the overlord now
  says what it would launch in one line and launches on the user's
  word. `create_session`'s description loses "prefer propose_session
  unless told to just do it"; `overlord.md` says when to state the plan
  first (section 4).

### Added: `set_code_folder`

Wraps `setup::apply` (all its checks stay, unchanged) and
`setup::suggest`.

- `code_dir` (optional). **Omitted: nothing is saved**; it returns the
  current setting and rlord's own suggestion with alternatives and what
  each rests on (`setup::suggest`, bounded, plain code), for the
  overlord to offer. This replaces `confirm_setup` with no arguments
  ("the form then shows rlord's suggestion").
- `repo_roots` (optional array): omitted leaves the configured ones;
  `[]` scans only the code folder. Same meaning as `confirm_setup`'s.
- `create` (bool): create the folder if it doesn't exist. "Only after
  the user said to create it."
- `allow_home` (bool): accept `$HOME` itself. "Only after the user
  agreed the finder will scan their whole home folder."

Returns `{saved, code_dir, repo_roots (what the finder scans now),
was: {code_dir, repo_roots}, changed: [...], checked, created}`. Its
refusals are the ones `setup.apply` has today, worded so the overlord
can pass them on: doesn't exist (create it?), is the whole home folder,
is a git repo (its parent?), is a system or mount folder. A folder
macOS guards is saved unchecked (`checked: false`) and the answer says
to tell the user it wasn't looked at.

It also pushes a one-line notice to the user's screen by plain code
(`{"cmd": "notice"}`, as `ui::notice_others` does): "code folder: ~/ko ·
the repo finder scans it", the TUI's status line of today.

### Changed

- `create_session`: arguments unchanged. Description drops the
  `propose_session` preference.
- `get_session_defaults`: its description, `methods.rs`'s `scan_note`
  and `find_repos`' note name `set_code_folder` instead of
  `confirm_setup`.
- *Not built (call 2).* Optional guard, **recommended** (open question 3): the daemon keeps
  the last form request's picked hints (the `request_provenance` kv
  row, cut down to `chosen` and the picked values; the message keeps
  its `request_id:` line for this). `create_session` takes an optional
  `request_id`; if a launch argument differs from a hint the user
  picked, it refuses, naming the hint, unless the call lists it in
  `overrides` ("only after the user agreed in conversation"). That
  makes "never silently override what the user picked" a plain-code
  rule instead of a hope, which is the one protection the reopened form
  gave. Without the guard, `request_id` and the kv row go entirely.

### Classification and tests (`mcp.rs`)

- `set_code_folder`: in `MUTATING`; in `WORKER_HIDDEN` ("a user setting
  the overlord changes only on the user's word", as `set_auto_resume`).
  Not pre-approved, not offered to workers.
- Remove the three tools from `WORKER_HIDDEN` and `MUTATING`
  (`every_tool_is_classified_for_workers`,
  `read_only_tools_are_an_explicit_allow_list` then pass).
- `the_worker_tool_list_stays_small`: unaffected (all four are hidden).
- Delete `confirm_new_session_forwards_base_and_prefer`, `confirm_params`.
- `overlord.rs` tests: `instructions_mention_every_tool` needs
  `` `set_code_folder` `` in `overlord.md`;
  `instructions_name_only_tools_that_exist` gains `confirm_setup`,
  `confirm_new_session`, `propose_session` in its `gone` list, so stale
  mentions fail.
- New tests: `set_code_folder` without `code_dir` writes nothing;
  refuses a missing folder without `create`, `$HOME` without
  `allow_home`, a git repo, a system folder (reuse `setup.rs`'s
  `apply_with` tests through the tool); returns `was` and `changed`.
  `format_request` and `format_setup_request` tests updated for the new
  header line and the dropped fields. An `overlord.md` test that both
  request headers and "ask before overriding" are present (as
  `import_offer.rs` does for its header).

## 4. `overlord.md`

Short, agent-neutral, and inside "do only light work yourself": the
overlord reads a request, asks at most one short question, calls one
tool. No digging, no design.

Routing table: the "Set up rlord" row becomes

```
| "Set up rlord", "my code is in X", work that needs a new repo while no code folder is set | `set_code_folder` (see "Where the user's code lives") |
```

Tool list: drop the three tools; add

```
- `set_code_folder` — save where the user keeps repos, after rlord's
  own checks; without a folder it saves nothing and returns rlord's
  suggestion. See "Where the user's code lives".
```

One new section, shared by every form request (replaces the
`confirm_*` bullets under "New-session requests" and the setup-request
bullet):

```markdown
## Requests from a form

A message that starts with `[rlord … request]` comes from a form the
user just sent; they are now looking at you. Its `hints:` say whether
the user picked each one or left the default.

- **The description wins over a default.** Follow it, and say what you
  changed in your reply.
- **Never silently override what the user picked.** If the description
  contradicts a picked hint, ask which they meant.
- **Ask only when the answer changes what happens** (which repo, which
  of two readings, a folder that doesn't exist). Everything in one
  short message, then wait. Don't ask about what you can look up or
  what a session can work out itself.
- **Before anything hard to undo, say it in one line and wait for a
  yes**: creating a folder, scanning the whole home folder, starting
  several sessions. A single session the request clearly describes
  needs no yes.
- **Otherwise act at once**, then reply in one line: what you did, and
  anything you changed or assumed. "Started `login-flake` in web, on
  Codex as you said (the form had Claude)."
- "Launch as is", "no questions" in the description: do that.
```

"New-session requests" keeps its launch rules (prompt verbatim,
`context`, `related`, filing, "go there?") and loses the `confirmed:`
and `confirm_new_session` bullets. A request in conversation ("start a
session on the auth bug") follows the same section; where the old text
said to prefer `propose_session`, it says: unsure of the repo or the
shape, state the plan in one line and wait.

"Where the user's code lives" becomes:

```markdown
- `code_dir` is "" and you need it, or the user wants to set or change
  it: `set_code_folder`. They named a folder: pass it. They didn't:
  call it with nothing, offer its suggestion in one line, and save on
  their yes. Never guess a folder, and don't launch into a made-up one
  while you wait.
- A `[rlord setup request]` says whether the folder exists. It does
  and nothing conflicts: save it. It doesn't exist, or it is the whole
  home folder: ask first, and pass `create` or `allow_home` only after
  their yes. Pass the roots choice as the request's roots line says
  unless the description asks otherwise.
- Pass on a refusal in one line and ask which folder they meant. Reply
  with what changed, from the tool's answer.
```

The paragraph near the top ("The code-folder form, the key screen and
your overlay never open on a phone") stays true for the form; add that
`set_code_folder` works from any screen.

## 5. UI

**After sending**: the form closes once the request is delivered and
the user is in the overlord. Undelivered (the overlord is waiting on a
permission prompt, or didn't start): the form stays with what was
typed and shows why, as today (`setup_send`/`poll_setup_send`, the
page's `await` before `close()`).

**The request in view.** *Dropped (call 3): the request shows only as
the message the overlord received.* The agents fold a multi-line paste into a
placeholder, so the pasted message itself doesn't read as the request.
Extend the outbox line (`ask::Outbox`, `overlord.outbox`) with a
plain-code summary, built where the message is formatted:

- New session: `New session: "fix the login flake…" · repo web · codex`
  (the description's first line clipped, then only the picked hints).
- Code folder: `Code folder: ~/ko (doesn't exist yet)`.

Shown where the outbox line is shown today: the TUI overlay's top row,
the web modal's line, the phone's overlord card. It stays until the
overlord's next turn ends (its Stop hook) or the existing timeout,
whichever is later, then goes. States as today: sending, delivered,
failed with the reason.

- **TUI**: `land_in_overlord` (unchanged). Status line after the
  overlay closes: "sent to the overlord".
- **Web**: `#/overlord` opens the modal (unchanged).
- **Phone**: the new-session form lands in the overlord view; a request
  made offline waits in the phone's outbox as today. The code-folder
  form still never opens on a phone, but the user can now set the
  folder by asking the overlord there.

**The outcome** is the overlord's one-line reply, in the conversation
the user is looking at. Plain code backs it: a new session appears in
the list (and the overlord offers to go there); a saved code folder
raises the one-line notice from `set_code_folder`.

**Gone from every screen**: the reopened new-session form (its note,
"changed" markers, "overlord's" owner labels, the confirm state that
clears on edit), the overlord's proposal form, the code-folder form "as
the overlord would save it", the proposal parked for `:setup`
(`pending_setup`), and "another screen opened a form" notices for them.

## 6. Plain code versus judgment

Plain code (deterministic, no AI call inside rlord):

- Whether the folder exists, is `$HOME`, is guarded by macOS: stated in
  the request (`format_setup_request`) and enforced again on save.
- The save itself and every refusal (`setup::apply`): a git repo, a
  system or mount folder, `$HOME` without `allow_home`, a missing
  folder without `create`; the config write (`Config::set_setup_at`);
  the `done` kv row; the reload; the notice.
- rlord's suggestion and alternatives (`setup::suggest`).
- Hint provenance (picked or default), and with the guard, the refusal
  to launch against a picked hint.
- Repo resolution (`find_repos`, `repo.find`), branch base and its
  `diverged` answer, agent installed or not, model validity: all in
  `create_session` and `session.defaults` today.
- Delivery, the outbox line and its summary, landing in the overlord.
- The auto-resume pick and the first-run skip.

Judgment (the overlord):

- Whether the description contradicts a hint, and which reading is
  meant.
- Whether to ask or act, and the wording of the one question.
- Which repo, name, tags and related sessions fit a description.
- Relaying a refusal and asking which folder was meant.

## 7. Migration

Order: tools and daemon, then `overlord.md` in the same change, then
the three front ends, then docs.

### Daemon (`crates/daemon`)

- `mcp.rs`: remove the three tools, `confirm_params`, their dispatch
  arms; add `set_code_folder`; classification as in section 3.
- `ui.rs`: remove `confirm_new_session`, `propose_session`,
  `apply_provenance`, `keep_base`, `provenance_tests`, the proposals
  store. `lib.rs`: `Daemon::proposals`, the `ui.confirm_new_session`,
  `ui.propose_session`, `ui.confirm_setup` methods.
- `setup.rs`: remove `confirm`, `queue_confirm`; `apply` stays (the
  tool and the first-run skip call it); module doc.
- `ask.rs`: `format_request` (no `confirmed`, `resolved`; `request_id`
  only with the guard), `format_setup_request` (new header, the home
  state, no `proposed by the overlord`), `new_session` (no
  `confirm_pending`; provenance cut down or gone), the outbox summary.
- `overlord.rs`: `waiting_on_user` loses the `confirm_pending` hour;
  its "last reply ends with ?" check now covers the overlord's
  questions. Tests' `gone` list.
- `web.rs`: remove `form.setup_save`, `session.new` and the `proposal`
  argument; `overlord.new_session` loses `resolved`, `confirmed`.
- `overlord.md` as in section 4.
- Tests: `tests/web_api.rs` (the many `propose_session`,
  `confirm_new_session`, `confirm_setup`, `form.setup_save` cases),
  `tests/fixtures/remote_api.json`.

### TUI (`crates/tui`)

- `newform.rs`: `FormKind::Proposal`, `prefill`, `prefill_confirm`,
  `resolved`, `reopened`, `confirmed`, `changed`, `note`, `proposed`,
  `description_changed`, `mark_picked`'s reopened branch,
  `submit_proposal` and its poll, the reopened drawing and its tests.
- `setupform.rs`: `prefill`, `proposal`, `proposed_roots`, `changed`,
  `confirmed`, `confirm_create`, `confirm_home`, `SaveCall::Apply`,
  `AskCreate`, `AskHome`, the `setup.apply` save arm, `pending_setup`,
  `setup_reply_flags`, their tests. The module doc.
- `overlord.rs`: the `setup` (with prefill), `confirm_new_session` and
  `new_session` UI commands. `lib.rs`: the fields above.

### Web page and phone (`crates/web`, `apps/ios`)

- `proto.ts`: the `confirm_new_session`, proposal `new_session` and
  `setup`-with-prefill `UiCmd`s, `ConfirmPrefill`, the proposal types,
  `form.setup_save`, `session.new`.
- `ui.ts`: routing of those commands. `forms/hints.ts`:
  `prefillConfirm`, `prefill`, `reopened`, `resolved`, `changed`, the
  "overlord's" owner. `forms/NewSession.tsx`: the `manual` kind and its
  launch. `forms/setup.ts` and `CodeFolder.tsx`: `prefill`, `proposal`,
  the `form.setup_save` branch of `saveCall`, `askFor`, the `ask`
  state.
- Tests: `hints.test.ts`, `ui.test.ts`, `phoneApp.test.ts`,
  `fixture.test.ts`, `forms.test.ts`, `fixtures/ui_cmds.json`,
  `fixtures/form_defaults.json` (`scan_note`), the e2e specs that drive
  a reopened form.
- `crates/web/tests/engine_surface.rs` uses `confirm_new_session` as
  its sample UI command to a device: switch to one that stays (a
  `notice`). `tests/remote.rs` (`form.setup_save`),
  `examples/remote_stack.rs`.
- `apps/ios/rlordUITests/PairAndAskUITests.swift`: the screenshot that
  calls `ui.confirm_new_session`.

### CLI (`crates/rlord`)

- `rlord setup [PATH] [--describe]` already goes to the overlord:
  unchanged but for its closing line. `--allow-home`, if still parsed,
  goes (the overlord asks). Remove any `setup.apply` call left in
  `main.rs` (another agent is editing it now: check at the time).

### Docs

- CLAUDE.md: the section in section 1.
- `docs/architecture.md`: the overlord-only tools list (973), where
  tool calls land (1583 to 1634, 1796), the `overlord.new_session`
  paragraph (2440 on), "Where the user's code lives" (2755 on), session
  creation's proposal form (2818 to 2853), the worker-tool paragraph
  (1088).
- `docs/guide.md` 49 and 367.
- `docs/working/web-desktop.md`: mark its two owed items (keep or drop
  `propose_session`; the code-folder line's copy) as settled here, and
  decision 4's save path as superseded.
- `docs/working/setup-import-offer.md`, `phone-polish.md`,
  `web-ui-remote.md`: their mentions of the confirm round.

### Risks

- **The remote API shrinks.** `session.new` is pinned in
  `remote_api.json` and `overlord.new_session` loses two arguments; the
  `confirm_new_session` command no longer reaches a phone. That bumps
  `web::API` (2 to 3). The branch is dark, so the cost is the bump and
  the phone app's `caps` checks.
- **The overlord overrides a picked hint anyway.** The reopened form
  made that impossible; now it rests on `overlord.md` unless the guard
  (open question 3) is built.
- **The overlord acts when it should have asked, or asks too much.**
  The rules are short and the tool refuses the irreversible cases
  (create, home) without an explicit flag. Check with real runs on
  Claude Code, Codex and OpenCode before the old path is deleted.
- **More overlord turns.** A contradiction is now a question and an
  answer in conversation instead of one form press. Fewer round trips
  through tools, though, and no second formatted request.
- **The overlord is busy or blocked on send.** As today the form stays
  with the reason. A user who never answers the overlord's question has
  launched nothing; the outbox line and the overlord's `needs you`
  status are the only reminders.
- **No overlord, no code folder from the form** (decision 4): the only
  other way is editing `config.toml`. The form's message should say so.
- **Tests that pin UI commands** span four suites; remove them with the
  code they cover, not before.
- **Another agent is committing on this branch.** Rebase the removal on
  its form changes (`newform.rs`, `setupform.rs`, `main.rs`) before
  starting.

## Open questions for the user

All answered 2026-12-09: see "The user's calls" at the top.

1. **Fork through the overlord?** Recommend no: keep `f` plain code, as
   a direct action on one session, and add the one guidance line. The
   overlord already forks when asked in words.
2. **Drop `propose_session`?** Recommend yes: it is a form the overlord
   fills in for the user to edit, which this direction replaces with
   "say the plan in one line, launch on a yes". It also removes the
   last full form, `session.new` from the page, and a tool from every
   overlord turn.
3. **Build the picked-hint guard on `create_session`?** Recommend yes,
   small: it turns "never silently override what the user picked" into
   a refusal by plain code. Without it the rule is instructions only.
4. **Auto-resume on the code-folder form**: keep saving the user's pick
   by plain code as the form is sent (recommended: nothing to check or
   discuss), or pass it as a hint for the overlord to set with
   `set_auto_resume`?
5. **One tool or two for the code folder?** Recommend one:
   `set_code_folder` without a folder returns rlord's suggestion and
   saves nothing. A separate read-only `suggest_code_folder` is cleaner
   to classify but is one more tool to describe.
6. **Copy to approve**: the hints line ("Skip any of these. The
   overlord decides from your description and asks you if something is
   unclear."), the code-folder lines ("Sends this to the overlord,
   which checks the folder and updates your settings." and "If the
   folder doesn't exist or something is unclear, the overlord asks you
   there."), the fork line ("Forks this session right away. You can
   also ask the overlord to fork one."), and the outbox summaries.
7. **How long the request summary stays on the overlord's top row**:
   recommend until the overlord's next turn ends.
8. **Old path during the change**: recommend removing it in the same
   PR (no installs to migrate, the branch is dark), after real runs on
   all three agents.

## Progress

- 2026-12-09: plan written.
- 2026-12-09: the user's calls (above); built on `feat/web-ui-6`:
  - Daemon: the three tools, their `ui.*` methods, the proposal store,
    the `request_provenance` and `confirm_pending` kv rows, the page's
    `form.setup_save` and `session.new` ops are gone. Form requests open
    with one hints line (`ask::HINTS_LINE`) and lose `confirmed:` and
    `request_id:`; the setup request says when the folder is the whole
    home folder. `set_code_folder` added (`setup::set_code_folder`,
    `MUTATING`, `WORKER_HIDDEN`), with a one-line notice on the user's
    screen and `on`, `was`, `changed` in its answer. `waiting_on_user`
    lost the reopened-form hour.
  - `overlord.md`: "Requests from a form", the setup bullets, the tool
    list and routing row; tests check both headers and that the three
    tools are never named again.
  - Remote API level 3 (`web::API`, the engine's `API_MIN`/`API_MAX`,
    `remote_api.json` without `session.new`).
  - TUI, web page, phone and the iOS UI test: the reopened forms and the
    proposal form removed; the copy in call 7.
  - CLAUDE.md "Input: describe, then hand off to the overlord";
    `docs/architecture.md`, `docs/guide.md`, `rlord setup`'s closing
    line.
  - Gates: fmt, clippy `-D warnings`, `RLORD_TMUX_TESTS=1 cargo test
    --workspace` (1414), check-deps, web check (265), web e2e (41), web
    build `--app` + check-app, app test-e2e (6), app test-ios (succeeded;
    3 of its 4 UI tests skip without `TEST_RUNNER_RLORD_SHOTS`, so the
    edited screenshot step wasn't run). Review page regenerated
    (`cargo xtask ui-shots --base origin/feature/web`).

## Owed

- **Real runs on each agent's overlord** (the user; no agent may run
  them). On a scratch rlord, once each with the active overlord on
  Claude Code, Codex and OpenCode:
  1. `n`, Prompt only ("fix the login flake in web"), hints left alone:
     it launches one session at once in the right repo and replies in
     one line; no question asked.
  2. `n`, pick the agent hint `claude`, and write "…on Codex" in the
     Prompt: it asks which agent you meant and launches nothing until
     you answer; after "Codex", it launches on Codex and says it
     changed the hint.
  3. `n`, Prompt with "launch as is": no question, launched as sent.
  4. Ask in words "start a session on the auth bug" with no repo it can
     find: it says its plan in one line and waits for a yes.
  5. Code folder form (`:setup`), pick an existing folder: it saves at
     once (`set_code_folder`), the list's status line shows "code
     folder: … · the repo finder scans it", and its reply says what
     changed.
  6. Code folder form, type a folder that doesn't exist: it asks
     whether to create it; on yes it saves with `create` and the folder
     exists.
  7. Code folder form, pick your home folder: it asks first; on yes it
     saves with `allow_home`.
  8. Code folder form, pick a git repo: it passes on the refusal in one
     line and asks which folder you meant.
  9. `rlord setup ~/somewhere` from a plain terminal: the overlord
     handles it as in 5 or 6.
  10. "Set up rlord" in words with no folder: it calls `set_code_folder`
      with nothing, offers the suggestion in one line, saves on yes.
  11. "Fork X to try another approach": it forks with `fork_session`;
      the list's `f` still forks at once with no overlord turn.
  Watch for: asking when nothing is unclear, acting on a picked hint
  the Prompt contradicts, or calling a removed tool.
- Reconcile when the user calls this effort done: CLAUDE.md and
  `docs/architecture.md` already describe the loop, so this doc goes
  to the archive (residue only if a real run turns something up).
