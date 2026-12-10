**Status:** in progress (rounds 0–3's build list built; go-ahead item 1, haptics, approved and built; the rest of the go-ahead list waits for the user; the by-hand pass with real agents is still owed)

# Phone app visual polish

A visual pass on the phone page (`crates/web/ui`, shown by `apps/ios`). The
goal is that the app looks and feels like a considered iOS tool built
around a terminal, without changing what it does. This doc is the plan, the
review checklist, and the record of what each round changed and what is
still owed.

Roles: a planner wrote this and reviews screenshots after each round; an
implementer builds one round at a time and produces the screenshots in
"Screenshot checklist".

## Ground rules

- **Behaviour doesn't change.** No change to the bridge contract
  (`proto.ts` `AppMessage`, `remote.ts`, `phoneApp.ts`), the engine, the
  input logic (`term/inputMode.ts`, `term/keys.ts`, `term/layout.ts`), or
  what a tap does. Round 3's haptics is the one exception and needs the
  user's go-ahead first.
- **CSP stays `style-src 'self'`.** No `style="…"` attributes, no
  `<style>` elements, no external fonts or images. Everything is classes
  in `app.css` / `phone.css`, inline SVG in components, and the bundled
  `assets/robot.png`. (CSSOM writes such as `el.style.setProperty`, which
  `app.tsx` already uses for `--vvh`, are allowed; don't add more unless
  a value is truly dynamic.)
- **The desktop page shares `app.css` and every component.** Phone-only
  rules go in `phone.css`, scoped under `.phone` where a class also
  exists on the desktop page. `app.css` is not edited in rounds 1 and 2
  except where an item says so. A shared component gets new markup only
  if the desktop page renders the same with it (an added class, an SVG in
  place of a glyph with the same size and colour) or the new part is
  behind a prop the desktop page doesn't pass.
- **Keep what tests find.** `apps/ios/rlordUITests/PairAndAskUITests.swift`
  finds elements by accessible label. These must keep working, or the
  test is updated in the same commit:
  - text containing `: connected` (the connection line), `fixture session 0`,
    `fake overlord`, `Controlled by`, `Getting voice ready`,
    `preview starts when voice is ready`, `fix what fails`;
  - a link whose label contains `overlord`;
  - buttons `Continue`, `Take over`, `Done`, `Clear`, `Copy screen`, one
    labelled `⏎` or `Enter`, one beginning `Voice`, one beginning `Keys`;
  - the text view labelled `draft`;
  - `aria-label`s and `role`s in `InputDock.tsx`, `Pane.tsx`,
    `phonePanes.tsx` (`role="tab"`, `role="toolbar"`), `List.tsx`.
  An element that becomes `display: none` leaves the accessibility tree:
  if a label above moves or is hidden on some screen, an equivalent
  labelled element must be on that screen (see round 2, item 1).
- **Touch rules that already hold stay:** 16 px inputs (iOS zooms into
  smaller ones), 44 pt touch targets, `onPointerDown={keep}` on dock
  buttons, the dock rows' fixed heights (72 px, and 52 px for Keys with
  the keyboard up: a mode switch must not move the terminal).
- Run after each round: `cargo xtask web check`, `cargo xtask web build
  --app`, `cargo xtask web check-app`, `cargo xtask app test-e2e`,
  `cargo xtask app test-ios`.
- No time estimates in this doc or in reports about it.

## Where things stand (the "before" screenshots)

Screenshots are in the session scratchpad (temporary; they exist to
review against, not to keep):

- Simulator, the dock states:
  `/private/tmp/claude-501/-Users-brandon-ayers-ko-robot-overlord--worktrees-spike-web-ui/467fcea1-a832-437d-ba49-547b5bd4bcac/scratchpad/shots/`
  (`voice-idle`, `voice-listening`, `voice-draft`, `voice-more`, `keys`,
  `keys-hidden`, `viewer`, `voice-warming`, each `-light` / `-dark`).
- The other screens, from the dev page in Playwright WebKit at 402×874
  (no safe areas, otherwise the same CSS):
  `/private/tmp/claude-501/-Users-brandon-ayers-ko-robot-overlord--worktrees-spike-web-ui/467fcea1-a832-437d-ba49-547b5bd4bcac/scratchpad/before/`
  (`00-first` pairing name step, `10-list`, `11-list-groups`,
  `12-new-form`, `20-session`, `21-session-transcript`,
  `22-session-details`, `30-overlord`, `31-overlord-transcript`,
  `40-status`, each `-light` / `-dark`). The script that made them is
  `…/scratchpad/pw2/walk.mjs`, run against `cargo xtask app dev --port 4477`.

### What looks wrong

**Everywhere**

- It reads as a desktop web page at phone width: every control is the
  same 1 px outlined rectangle (`button, select, input` in `app.css`,
  stretched to 44 px by `phone.css`), so nothing has a hierarchy. Primary,
  secondary, destructive and navigation all look alike
  (`10-list-light`, `22-session-details-dark`).
- 14 px body text with 12 px secondary text is small for a phone, and
  sizes are ad hoc (11, 12, 13, 14, 15, 16, 17, 18, 20, 22, 24, 36).
- Spacing is ad hoc (2, 3, 4, 6, 8, 10, 12, 16); the page gutter is 12 px
  in some places and 16 px in others.
- Navigation is text glyphs: `‹` for back, `⋯` for settings (floating
  above the baseline of its row), `↓`, `▴`, `★`, `×`, `⎇`.
- The header is a row of coloured links: purple `rlord`, green
  `mb-personal02: connected`, purple `overlord`, purple `⋯`
  (`voice-idle-light`). Green body text as a permanent status is loud,
  and the row has no title.
- Two headers stack on every inner screen: the link row, then the view's
  own head. With the overlord's buttons and the tabs that is four bars,
  about 210 pt, before the terminal starts (`voice-idle-light`).
- The accent is used for outlines only, so the selected state of a tab is
  a thin purple border on a grey box.
- Hover styles (`button:hover`, `a.row:hover`) stick after a tap on
  touch.

**List** (`10-list-light`, `10-list-dark`)

- Four rows of controls before the first session: New session, tabs and
  filter, sort and reverse, live/archived. Native `select`s at three
  different widths.
- Rows are a desktop grid: a fixed 96 px status column, the name, the
  agent pushed right, the age. On a phone the name gets the least room
  and the eye lands on the status column of identical words.
- The overlord row is set apart only by a 2 px line and purple text.
- Nothing fills the empty space below a short list, and there is no
  pressed state.

**Session and overlord** (`voice-idle-*`, `20-session-light`,
`22-session-details-dark`, `31-overlord-transcript-light`)

- The back chevron is a small glyph far from the title; the title is
  15 px bold with the status and agent run on after it.
- The overlord's Restart and Stop sit permanently above its terminal,
  next to agent chips of a different shape; the active chip's text sits
  at the top of its box (`voice-idle-light`, "Claude Code").
- The tabs are two or three full-width outlined boxes with square
  corners in the middle of the screen.
- Light mode is a sandwich: light header, light bars, black terminal,
  light dock. The terminal's black (`#0b0b0d`) is also not the dark
  theme's background (`#121214`), so in dark mode the terminal is a
  slightly different black than the chrome around it.
- The terminal uses xterm.js's default 16 colours, which don't belong to
  the palette.
- Details is one line of dim text and a row of five identical boxes;
  Archive (destructive) looks like Pin.
- Transcript bubbles are fine in shape, but "you" differs from "agent"
  only by border colour, and the "This session isn't running. Resume"
  strip is a bare line of text with a box.

**Input dock** (`voice-idle-*`, `voice-more-light`, `keys-dark`,
`voice-draft-dark`, `viewer-light`). This is the best part of the app
today and sets the direction for the rest.

- The Keys switch is an outlined box among filled keys, so it looks like
  a different kind of control (`voice-idle-light`, far right).
- `Esc` is a word in the UI font among icons.
- The ⋯ sheet's last row ("Text size A− 12 A+ … 13 ms") is loose text
  and two keys with a stray latency figure (`voice-more-light`).
- In Keys mode the scrolling keys are cut mid-letter at the fade
  (`keys-dark`, "Ctrl").
- The filled accent button is lavender with dark text in dark mode and
  deep purple with white text in light mode: two different looks for one
  control (`voice-draft-dark` vs `viewer-light`).
- The dock's rounded top and shadow are the only elevation in the app,
  so it feels like it belongs to another design.

**Status** (`40-status-light`)

- A definition list and two bare checkboxes on the page background.
  "Unpair this phone" is an ordinary box. An iOS user expects grouped
  cards, switches and a red destructive row.

**Pairing** (`00-first-light`, and the older `…/scratchpad/app2.png`)

- The robot helps. Below it: an outlined "Scan"/"Continue" that doesn't
  look primary, a Cancel of equal weight beside it, a thin text field,
  and a six-digit code that is just large purple text.
- The robot (red, orange, black) and the UI accent (violet) are two
  palettes. That is acceptable (see "Colour"), but the pairing screen is
  where they meet and it needs to be deliberate.

**New session form** (`12-new-form-light`)

- Broken at phone width: the form is wider than the screen (fields and
  the Send button run off the right edge), the hint fields have lost
  their labels' alignment, and the dialog is a full-screen white page
  with a `×`.

## Design direction

One sentence: **a quiet, dense iOS tool whose chrome recedes behind a
terminal; violet marks what you can act on, colour otherwise means
status.** The input dock already looks like this. The rest of the app is
brought up to it.

### Principles

1. The terminal is the content. Chrome above it is one compact bar and
   one segmented control; everything else moves into Details.
2. Three kinds of surface, used consistently: the page (`--bg`), a card
   or bar on it (`--panel`), a control on a card (`--raise` / `--fill`).
   Borders are hairlines and only where two same-coloured surfaces meet.
3. One filled accent control per screen at most (Send, Take over, Scan,
   Continue). Secondary actions are tinted or plain; destructive ones are
   red text, never a red fill.
4. Status colours are reserved for status: green, amber, red and blue
   never decorate.
5. Native where it is cheap, not imitated where it is not: iOS list rows,
   grouped cards, switches, segmented controls and bottom sheets are
   plain CSS. Large collapsing titles, swipe-back physics and blur behind
   bars are not attempted (they fight WebKit and the WebGL canvas).

### Tokens

Added to `phone.css` (phone only; the desktop page keeps its `app.css`
values). The existing names (`--bg`, `--panel`, `--fg`, `--dim`, `--line`,
`--accent`, `--bad`, `--ok`, `--warn`, `--info`) keep their meaning, so
shared components pick the new values up with no edits. Dark is the
default block in `phone.css`'s `:root`; light is in the existing
`prefers-color-scheme: light` block.

| Token | Dark | Light | Use |
| --- | --- | --- | --- |
| `--bg` | `#0d0d10` | `#f2f2f6` | page, grouped background |
| `--panel` | `#17171b` | `#ffffff` | cards, bars, the dock, sheets |
| `--raise` | `#222229` | `#ffffff` | selected segment, inputs on a card |
| `--fill` | `rgb(255 255 255 / 0.08)` | `rgb(24 24 48 / 0.06)` | secondary buttons, segmented track, pressed rows |
| `--fill-down` | `rgb(255 255 255 / 0.16)` | `rgb(24 24 48 / 0.12)` | pressed state of the above |
| `--line` | `#26262d` | `#e3e3ea` | hairlines |
| `--fg` | `#ececf0` | `#17171c` | text |
| `--dim` | `#9c9ca8` | `#62626e` | secondary text |
| `--faint` | `#6c6c78` | `#9a9aa5` | placeholders, disabled, chevrons |
| `--accent` | `#b9a2ff` | `#6541d8` | tint: links, icons, selected text |
| `--accent-solid` | `#7c5cf0` | `#6d4be6` | filled buttons, the microphone |
| `--on-accent` | `#ffffff` | `#ffffff` | text on `--accent-solid` |
| `--accent-soft` | `color-mix(in srgb, var(--accent) 18%, var(--panel))` | same | tinted buttons, "you" bubbles, sticky keys |
| `--ok` | `#4cc38a` | `#1f8f4e` | idle / connected |
| `--warn` | `#f0b354` | `#a8620a` | needs you, limited |
| `--bad` | `#ff6b6b` | `#d1343b` | errors, recording, destructive |
| `--info` | `#6aa9ff` | `#1f6fd6` | working |
| `--term-bg` | `#0d0d10` | `#0d0d10` | the terminal and what sits on it |
| `--shadow` | `0 8px 28px rgb(0 0 0 / 0.45)` | `0 8px 28px rgb(20 20 40 / 0.14)` | sheets, the dock, toasts |

Notes:

- `--term-bg` equals the dark `--bg`, so in dark mode the terminal is the
  page and the header and dock sit on one black. `term.ts`'s
  `THEME.background` and `app.css`'s `.pane` / `.pane-note` hard-code
  `#0b0b0d` today; round 2 changes them together (one comment in each
  naming the other).
- The terminal stays dark in light mode. Agents draw with colours chosen
  for a dark terminal; a light terminal would make them unreadable. Light
  mode softens the sandwich instead (round 2, item 4).
- The filled accent is the same violet with white text in both modes.
  `.dock-wrap button.fill`, `button.mic` and `.control-row button` move
  from `var(--accent)` / `var(--bg)` to `var(--accent-solid)` /
  `var(--on-accent)`.
- The `.banner` background literals (`#2a2333`, `#efe6f7`) become
  `var(--accent-soft)`.

**Colour and the robot.** The app icon and the pairing art are red,
orange and gold on black; the UI accent is violet, as in the TUI. Violet
stays: red is taken by errors and recording, and amber by "needs you".
The robot is brand art, shown on pairing, the starting screen and empty
states, always on its own dark rounded tile so it never sits against a
violet control.

### Type

`system-ui` (San Francisco on iOS) for the UI, `ui-monospace, Menlo,
monospace` for keys, code, the pairing code and tool output. Phone sizes,
as custom properties so later rounds can scale them:

| Token | Size / line | Weight | Use |
| --- | --- | --- | --- |
| `--t-large` | 28 / 34 | 700 | the list's title, pairing title |
| `--t-title` | 17 / 22 | 600 | nav titles, row names, sheet titles, button labels |
| `--t-body` | 16 / 22 | 400 | body, inputs, transcript |
| `--t-sub` | 14 / 19 | 400 | second lines, descriptions, facts |
| `--t-cap` | 12 / 16 | 500 | timestamps, section headers (uppercase, 0.04em), badges |
| `--t-mono` | 13 / 18 | 500 | key caps, code |

`.phone` sets the body to 16 / 22. Nothing on the phone is smaller than
12 px. `font-variant-numeric: tabular-nums` on ages, counts and the code.

### Space, radius, elevation

- 4 pt grid: `--s1` 4, `--s2` 8, `--s3` 12, `--s4` 16, `--s5` 20,
  `--s6` 24, `--s8` 32. The page gutter is 16 everywhere
  (`max(16px, env(safe-area-inset-left/right))` on the outer container).
- Radii: `--r-sm` 8 (chips, small tinted buttons), `--r-md` 12 (buttons,
  keys, inputs, segmented track), `--r-lg` 16 (cards, sheets, the dock's
  top), `--r-full` 999 (pills, the microphone, switches). The inner radius
  of a nested control is the outer radius minus the padding between them.
- Elevation is two levels only: flat (cards on the page: no shadow, the
  colour step is the separation; a hairline only in light mode where the
  step is small) and floating (`--shadow`: the dock, sheets, the modal,
  toasts).
- Row heights: 44 minimum for anything tappable, 56 for a two-line list
  row, 50 for the main button of a screen.

### Components

- **Buttons** (`.phone button` base): no border, `--r-md`, `--t-title` at
  16 px, 44 high, `--fill` background, `--fg` text; `:active` uses
  `--fill-down` and `transform: scale(0.98)`.
  - `.primary` (the one filled action): `--accent-solid`, `--on-accent`,
    weight 600. A screen's main button (`.big`, form submit) is 50 high
    and full width.
  - `.tinted` (new class; secondary accent actions such as "+ New
    session", Resume): `--accent-soft` background, `--accent` text.
  - `.ghost` / `.link` / `.dim`: no background, `--accent` or `--dim`
    text, still a 44 pt target.
  - `.danger`: no fill, `--bad` text; inside a card it is a row.
  - `:disabled`: 40% opacity, no press state.
- **Inputs** (`input`, `textarea`, `select`): no border, `--fill`
  background (`--raise` when on a `--panel` card in dark), `--r-md`,
  12 px side padding, 44 high, 16 px text; focus is a 2 px `--accent`
  ring (`box-shadow: 0 0 0 2px`), not an outline change. `select` gets
  `appearance: none` and a chevron drawn with a CSS mask or background
  SVG data URI (allowed: `img-src 'self' data:`).
- **Segmented control** (`.tabs`, `.view-tabs`): a `--fill` track,
  `--r-md`, 2 px padding, 36 high (inside a 44 pt target area via
  vertical margin); segments are borderless, `--t-sub` at weight 500,
  `--dim`; `.on` is `--raise` (white in light, with a small
  `0 1px 3px rgb(0 0 0 / 0.12)` shadow), `--fg`, weight 600. `.view-tabs`
  sits inset by the 16 px gutter with 8 px above and below, not edge to
  edge.
- **List row** (`.phone .row`): 16 px gutter, 12 px vertical padding,
  hairline separators inset to the text edge
  (`box-shadow: inset 0 -1px` on the row's text column or a `::after`),
  `:active` background `--fill`. Layout in "Round 1, item 5".
- **Status chip** (`.status`): the 8 px dot plus label stays; label is
  `--t-sub`, `--dim` for calm states and the state colour for
  `waiting_input`, `error`, `limited`. Working gets a slow pulse on the
  dot (opacity, 1.6 s; off under reduced motion).
- **Card** (new utility `.group`-style; named `.card-group` to avoid the
  existing `.group` and `.card`): `--panel`, `--r-lg`, 16 px side margin,
  rows inside separated by inset hairlines, an optional `--t-cap`
  uppercase header above and `--t-sub` dim footer below.
- **Switch** (`.toggle input[type="checkbox"]`): `appearance: none`,
  51×31, `--r-full`, track `--fill-down` → `--ok` when checked, the knob
  drawn as a `radial-gradient` background (27 px white circle) whose
  `background-position` moves from left to right, 180 ms. No pseudo
  elements, no extra markup.
- **Sheet** (the phone's `.modal`): slides up from the bottom, `--panel`,
  top corners `--r-lg`, a 36×5 `--faint` grabber drawn with
  `.modal::before`, `max-height: calc(var(--vvh, 100dvh) - env(safe-area-inset-top) - 12px)`,
  scrolls inside, scrim `rgb(0 0 0 / 0.45)`. Title centred in
  `--t-title`; the close button is an SVG `×` in a 30 px `--fill` circle
  at the right. The form's buttons are a sticky bottom bar with the
  safe-area inset.
- **Toast**: `--panel`, `--r-md`, `--shadow`, no accent border, centred
  above the home indicator, max width `calc(100vw - 32px)`.
- **Dock**: keeps its structure and sizes. It adopts the tokens
  (`--key` becomes `var(--fill)`, `--key-down` `var(--fill-down)`), and
  the details in round 1, item 9.

### Icons

One module, `crates/web/ui/src/components/icons.tsx`: the `ICON` path map
and the `Icon` component moved out of `InputDock.tsx` (which then imports
them), plus the new paths. All are single-path, 24-unit, `fill:
currentColor`, drawn in the same weight as the existing ones (about a
1.9-unit stroke, square joins as in `up` / `down`), always with
`aria-hidden="true"` next to a real label or inside a control that has an
`aria-label`.

New: `back` (chevron, the existing `left`), `chevron` (the existing
`right`, used at 16 px in `--faint` as a row disclosure), `gear`, `plus`,
`search`, `sort` (two arrows), `pin`, `star`, `branch`, `tag`, `phone`,
`link` (relay), `lock`, `bell`, `trash`, `archive`, `fork`, `edit`,
`play` (resume), `restart`, `stop` (exists), `copy`, `paste`, `text`
(write a line), `check`. No emoji and no text glyphs as icons after round
1: `‹`, `⋯` (as the settings link), `↑`/`↓`, `▴`, `★`, `×`, `⎇` are
replaced. Text that is text stays text (`Esc`, `Tab`, `Ctrl`, `^C`).

### Motion

- Durations: 120 ms for press feedback, 180 ms for small reveals (the
  draft card, voice line, switch), 240 ms for sheets. Easing
  `cubic-bezier(0.2, 0.8, 0.2, 1)` in, `ease-in` out.
- Only `transform` and `opacity` animate. Nothing animates over the
  terminal except the dock's own reveals (they exist today).
- `@media (prefers-reduced-motion: reduce)`: every animation and
  transition added by this work is off or reduced to an opacity fade; the
  existing block in `phone.css` grows to cover them. The warming ring and
  the recording pulse keep their existing reduced behaviour.
- No route transition in rounds 1 and 2 (see round 3).

### iOS fit

- Safe areas: the top bar pads `env(safe-area-inset-top)`; the last
  scrollable element of each screen pads `env(safe-area-inset-bottom)`;
  the dock keeps its own rule.
- `.phone` gets `-webkit-tap-highlight-color: transparent`,
  `-webkit-touch-callout: none` and `user-select: none`, with
  `user-select: text` kept on `.msg-text`, `.notes`, `.facts dd`,
  `.code`, inputs and textareas.
- Hover rules from `app.css` are neutralised on the phone
  (`@media (hover: none)` overrides for `button:hover`, `a.row:hover`,
  `.brand:hover`, `.choices button:hover`).
- Scroll containers (`.side`, `.msgs`, `.details`, `.status-screen`, the
  sheet) keep momentum scrolling and `overscroll-behavior: contain`.
- The shell is not changed in rounds 1 and 2.

## Rounds

Each round is one or more commits on `feat/web-ui-5`, followed by the
screenshot set and a planner review. Review findings are appended under
"Review log" and fixed before the next round starts.

### Round 0: something to look at

The fixtures are three identical rows ("starting", no tags, an age of
"2968w"), and the simulator walk only shoots the dock. A design can't be
judged on that.

1. `crates/web/examples/remote_stack.rs` `fixtures()`: keep the ids and
   names `fixture-{i}` / `fixture session {i}` (tests look for them), and
   give the rows variety after insert, with the `Db` calls the daemon
   already has: recent `created_at` / update times (minutes to days ago),
   a description on some, tags on some (one row with three tags), a
   branch on one, notes on one, one pinned, and statuses covering
   working, waiting for input, idle and error if the in-memory daemon
   lets a fixture hold a status without a pane. Raise the default count
   if that helps (the tests pass `--sessions` or rely on the first rows
   only; check `app.rs` and the e2e tests before changing the default).
   One row gets a long name and a long description (truncation).
2. `apps/ios/rlordUITests/PairAndAskUITests.swift`: a second screenshot
   test beside `testShowsTheInputDock` (same `RLORD_SHOTS` guard, same
   `-rlordAppearance` loop) that shoots the screens in "Screenshot
   checklist" that the dock test doesn't: pairing (the name step and the
   six-digit step if the stack can hold a pairing unconfirmed; otherwise
   the name step only), the list, the list on Groups, the new-session
   sheet, a session's Transcript and Details, the overlord's Transcript,
   the status screen. Names as in the checklist.
3. Shoot the "before" set with it into
   `…/scratchpad/round-0/` so round 1 has a like-for-like comparison.

Not in this round: any CSS.

### Round 1: the foundation, in CSS

The biggest visual change for the least risk: `phone.css` plus glyph →
SVG swaps. No layout logic, no moved components, no `app.css` edits.

1. **Tokens.** Add the dark token block to `phone.css` `:root` and
   replace the light block's values (tables above). Add the type, space
   and radius properties. Replace colour literals in `phone.css` with
   tokens (`#0b0b0d` → `var(--term-bg)`, the banner colours, shadow
   literals → `--shadow`).
2. **Base.** `.phone` body text 16 / 22; tap highlight, callout and
   selection rules; hover neutralised; `:focus-visible` ring
   (`0 0 0 2px var(--accent)`) on buttons and links, none on plain
   `:focus`.
3. **Buttons, inputs, selects, textareas** as in "Components", scoped
   `.phone`. Map the existing classes: `.primary` → filled; `.danger` →
   red text; `.dim` and `.link` → ghost; `.big` → 50 high, full width in
   `.pair`. Add `.tinted` to "+ New session" (`List.tsx`: class only),
   `ResumeButton` and "Start it" (class only; on the desktop page the
   class has no rule, so nothing changes there).
   `.confirm` (the inline "Restart? Yes No"): a `--fill` pill holding the
   question in `--t-sub` and two 36-high buttons, Yes in `--bad` text.
4. **The top bar, interim** (`.phone .bar`; markup changes in `app.tsx`
   only, which is phone-only). One 44 pt line under the safe area, no
   bottom border, `--bg`:
   - `rlord` is the title: `--t-title`, `--fg`, weight 700 (still a link
     to `#/`).
   - The connection line becomes a quiet pill: `--t-cap`, `--dim` text, a
     6 px dot before it (`.conn::before`, coloured by `conn-open` `--ok`,
     `conn-connecting` `--warn`, `conn-closed` `--bad`); the text keeps
     its words (the test reads them) and truncates. Only `conn-closed`
     colours the text.
   - The overlord link is a pill: `--fill`, `--r-full`, `--t-sub`, 32
     high inside its 44 pt target; with `.attention` it is `--accent-soft`
     with `--accent` text and the `•` replaced by a 6 px `--warn` dot
     (`::after`; remove the literal " •" from the text and keep the
     `title`).
   - `⋯` becomes the `gear` icon, 22 px, `--dim`, vertically centred,
     `aria-label="this phone"` kept.
5. **List.**
   - Controls (`.phone .new`, `.phone .controls`): "+ New session" is a
     tinted pill at the right of the title row if it fits the interim bar
     cleanly, else it stays a row of its own, full width, 44 high (round
     2 moves it into the nav bar). The filter is a full-width search
     field on its own row (`search` icon as a background data-URI at the
     left, 36 px left padding, placeholder "Filter"; the `title` hint
     stays). Sessions/Groups is a segmented control. Sort, reverse and
     live/archived share one row of compact pill selects (`--t-sub`, 32
     high in a 44 target, `--fill`), the `sort` label hidden visually
     (kept for screen readers with a `.visually-hidden` utility), reverse
     an icon button (`sort` icon, rotated by class for `aria-pressed`).
     Target: two rows of controls under the bar instead of four.
   - Rows, by grid areas on the existing markup (no `List.tsx` change
     beyond icon swaps): columns `1fr auto`; line 1 is `.name`
     (`--t-title`) and `.when` (`--t-cap`, `--faint`, right); line 2 is
     `.status` and `.agent` side by side (`--t-sub`, `--dim`, a `·`
     between them via `.agent::before`); line 3 is `.more` (tags as
     `--accent-soft` chips at `--t-cap` with `--r-sm`, then the
     description, one line, ellipsis). `.usage` stays hidden.
   - The overlord row: same shape, in its own card (`--panel`, `--r-lg`,
     16 px side margin, 8 px below) with the name in `--fg` weight 600
     and a 28 px rounded robot thumbnail at the left if the bundle
     already carries `robot.png` at a size that makes that free
     (otherwise the crown-less row with an accent dot; don't add an
     asset). `.waiting` lines sit inside the same card as inset rows.
   - `.row.selected`: `--fill`. `.row.archived`: 55% opacity. Pin → `pin`
     icon at 14 px in `--accent`; favourite `★` → `star`.
   - Groups (`.groups`): pill chips, `--fill`, `.on` `--accent-soft` with
     `--accent` text, count in `--faint`.
   - `.empty` / `.hint`: centred, `--dim`, 32 px top padding.
6. **View head and tabs** (`.phone .view-head`, `.view-tabs`). The head
   is a 44 pt row: the back link is the `back` icon (24 px, `--accent`,
   a 44×44 target flush with the gutter; `aria-label` kept), then `h1`
   in `--t-title`, then the status chip; on the overlord the agent and
   model follow in `--t-sub` `--dim`, truncating. No bottom border.
   `.work-line` / `.desc-line` in `--t-sub`. Tabs become the segmented
   control. `.phone .actions` (the overlord's row, until round 2 moves
   it): buttons 36 high, `--t-sub`; `.agent-chip` a pill with
   `display: inline-flex; align-items: center` (fixes the top-aligned
   label), `.on` `--accent-soft` + `--accent`, no border.
7. **Transcript.** `.msg-text`: no border, `--r-lg` with the corner
   nearest its sender at 6 px; agent `--panel`; you `--accent-soft`;
   tool: `--t-mono`, `--dim`, no bubble, a 2 px `--line` left rule and
   8 px indent. `.msg-at` `--t-cap` `--faint`. `.not-running.inline`: a
   card (`--panel`, `--r-lg`, 16 px margin, 12 px padding) with the text
   left and a tinted Resume right. "Earlier messages": ghost button.
8. **Details, status, pairing.**
   - `.details`: the facts row becomes a card (each fact on its own line
     in `--t-sub`, tags as chips, branch with the `branch` icon); notes a
     card with a `--t-cap` "Notes" header (CSS `::before` content);
     `.actions` a wrapping grid of equal buttons, two per row, with
     Archive last and in `--bad` text. (Archive is a `ConfirmButton`
     with no class today: add an optional `danger` prop to
     `ConfirmButton` that sets a class on the first button; the desktop
     page has no rule for it.) `.edit`: single column, labels above
     fields in `--t-cap` `--dim`, full-width inputs, Save primary.
   - Status screen: `.facts` a card of rows (label left `--dim`, value
     right-aligned `--fg`, wrapping under the label when long; the
     device id in `--t-mono` `--faint`); `.toggles` a card with switches
     and the note in `--t-sub` `--dim` under the label; `.unpair` a card
     with one centred `--bad` row (the `ConfirmButton` again, with
     `danger`). Section headers ("This computer", "This phone") are not
     added in this round: that is markup for round 2.
   - Pairing: robot tile 112 px with `--r-lg` + 8 and `--shadow`;
     `h1` `--t-large`; body `--t-body` `--dim`, max 300 px wide, `code`
     in `--t-mono` on `--fill` with `--r-sm`; the primary button filled,
     50 high, full width (max 320); Cancel a ghost button below it, not
     beside it (`.pair-form .buttons` becomes a column on the phone);
     the name field as in "Inputs"; `.code` 34 px `--t-mono` weight 600
     in `--fg` on a `--panel` card with 6 px letter spacing; `.err-line`
     `--t-sub`. The "starting…" screen: centred, with the robot.
9. **Dock alignment** (`phone.css` only, plus one class):
   - `--key` / `--key-down` from the tokens; filled accent from
     `--accent-solid` / `--on-accent` (the microphone, Send, Done, Take
     over); the microphone's shadow from `--accent-solid`.
   - `.key.switch` (to Keys): a filled key like its neighbours with the
     icon in `--accent`, no outline.
   - Key caps that are words (`Esc`, `Tab`, `Ctrl`, `Alt`, `^C`, `Del`):
     `--t-mono` in both rows, so Voice's `Esc` matches Keys'.
   - Keys row: the fade mask widens to 20 px at the right so a cut key
     reads as "more", and the scroller gets `scroll-snap-type: x
     proximity` with `scroll-snap-align: start` on keys.
   - ⋯ sheet: the font row becomes one `--fill` pill holding `A−`, the
     size, `A+` (a stepper), with "Text size" as a `--t-cap` label above
     or left; the echo read-out moves to the far right in `--t-cap`
     `--faint`. `.sheet .key.wide` gets its icon (`paste`, `text`,
     `copy`) before the label, if adding an `Icon` child is all it takes.
   - Draft and live cards: `--r-lg`, `--panel`-on-`--bg` kept, the
     "LISTENING" head in `--t-cap`; no other change.
   - `.control-row`: who in `--t-sub`, two lines at most; Take over
     filled, 44 high, `--r-full`.
   - The dock's shadow uses `--shadow` (flipped: `0 -8px 28px`).
10. **Sheet and form** (`.phone .modal`, `.phone .form`): the sheet as in
    "Components" (CSS only: `align-items: flex-end` on `.modal-back`,
    slide-up keyframes, grabber). Fix the overflow: on the phone
    `.form` is one column (`grid-template-columns: minmax(0, 1fr)`),
    `.field` / `.hints` are blocks, `.field-name` sits above its value
    in `--t-cap` `--dim`, every input is `width: 100%; min-width: 0`,
    `.pick` (a folder path) truncates with an ellipsis, `.buttons` is the
    sticky bottom bar with the primary full width. `.hints-note` in
    `--t-sub`. `.note` a `--accent-soft` card without the left rule.
    `.close`: the SVG `close` icon in a `--fill` circle (`Modal.tsx`:
    swap `×` for `<Icon>`; on the desktop page give `.modal-head .close
    svg` the size the glyph had, or leave the desktop glyph by passing
    nothing: the implementer picks whichever leaves `app.css` untouched
    and the desktop dialog looking the same).
11. **Toast and banner** as in "Components".

**Not in round 1:** `app.css`; `term.ts`; `Session.tsx` / `Overlord.tsx`
structure; `phonePanes.tsx` logic; `InputDock.tsx` beyond moving the
icons out and adding icon children; any `aria-label`, `role` or visible
label in "Keep what tests find"; the dock rows' heights; the shell.

**Done when:** the checklist's screenshots exist for light and dark, the
commands in "Ground rules" pass, `git diff --stat` shows `app.css`
untouched, and the desktop page (`cargo xtask web build`, open the local
page) looks as it did, checked by one before/after screenshot of its
list and a session.

### Round 2: structure, and what the round 1 review found

Markup moves that round 1 avoided, plus the fixes from "Round 1 review"
(below, in the review log). Items are in priority order: 1 and 2 remove
most of the chrome above the terminal and are the point of the round.
Each move is small, but they touch shared components, so the desktop
before/after pair is part of "done".

1. **One navigation bar per screen.** Under 900 px on the phone, the
   global `.bar` shows only on the list; inner screens use their
   `view-head` as the bar.
   - `Session.tsx`, `Overlord.tsx`: an optional `trail?: ComponentChildren`
     prop, rendered last in `view-head` inside `<span class="nav-trail">`.
     The desktop page passes nothing. `StatusScreen` (phone-only) takes
     the same.
   - `app.tsx` passes a trail holding (a) a connection dot: `<span
     class="conn-dot conn-…" role="img" aria-label={connWords(c)} />`,
     which keeps `: connected` findable on inner screens; (b) on session
     screens the overlord pill (so the test's "link containing overlord"
     exists wherever it does today; confirm against the test's flow and
     adjust the test if a screen no longer needs it). The overlord's own
     screen and the status screen get the dot only.
   - `phone.css`: `@media (max-width: 899px) { .phone .app:not(.at-list)
     > .bar { display: none } }`; `.view-head` takes the safe-area top
     padding there; `.nav-trail` is hidden at 900 px and up (the global
     bar is visible there).
   - The inner bar's layout: back chevron (44×44), then a two-line title
     block that takes the remaining width: the name in `--t-title`
     (one line, ellipsis), under it the status chip and, on the overlord,
     the agent and model in `--t-cap` `--dim`. Then the trail. This puts
     everything the head shows today in one 52 pt bar and lets a long
     session name truncate instead of wrapping.
   - Whenever the connection is not live, an inner screen also shows a
     slim strip under the bar with `connWords` (tone colours as in item
     3), so the state is never only a dot.
   - The list's bar becomes a title header: `rlord` in `--t-large` on its
     own line under the safe area, the connection pill beside or under it
     in `--t-cap`, and at the right the `plus` button (a 36 px
     `--accent-soft` circle in a 44 pt target, `aria-label="New
     session"`, opening the same form) and the gear. The overlord pill
     leaves the list's bar: the overlord's card is the first thing under
     it. The "+ New session" row from round 1 goes away on the phone
     (`List.tsx` takes a `hideNew` prop from `app.tsx`; the desktop page
     keeps its buttons).
2. **The overlord gets a Details tab.** `Overlord.tsx` takes `compact`
   like `Session.tsx` does and hands its actions (Restart, Stop, the
   roster, `Work`) to the body as `details`; `phonePanes.tsx`
   `OverlordBody` shows tabs Terminal / Transcript / Details. With item
   1 the overlord's terminal starts under two bars (the nav bar and the
   tabs) instead of the five it has after round 1. The roster in Details
   is a card of rows: agent label, its status in `--dim`, a `check` on
   the active one, the others tappable (same `overlord.switch` call,
   same disabled rule). Restart and Stop are a two-button grid under it,
   as a session's actions are.
3. **Connection tone** (decided: yes, a red offline state, as a
   display-only classification). Add `connTone(c): "ok" | "wait" |
   "down" | "bad"` to `phone.ts`, used only to pick a class:
   - `ok`: live. Green dot.
   - `wait`: no event yet, `connecting`, `relay`. Amber dot with the
     slow pulse.
   - `down`: `offline` (no network), `host_offline`. Red dot; the words
     stay `--dim` in the pill. Nothing works in this state, so it must
     not look like "still trying".
   - `bad`: what `connBad` returns true for (wrong relay, revoked,
     update needed, suspended). Red dot and red words.
   `ConnLine`, the inner screens' dot and the strip use it
   (`conn-ok` / `conn-wait` / `conn-down` / `conn-bad`; the strip is
   `--warn`-tinted for `wait`, `--bad`-tinted for `down` and `bad`).
   `connBad` and `connWords` are not changed, and nothing that reads
   `connBad` for behaviour changes. The dot's colour transitions over
   300 ms so a short `host_offline` during a reconnect doesn't flash.
   A unit test in `test/phone.test.ts` covers every `ConnKind`. The
   desktop page's `conn-open` / `conn-closed` classes in `app.css` are
   untouched.
4. **List controls: two rows** (decided; replaces round 1's three).
   - Row 1: the search field, full width.
   - Row 2: the Sessions / Groups segmented control at the left, sized
     to its labels, and at the right one summary button that says the
     view in words, `last update ↓ · live` (the `sort` icon, then the
     sort's label, the order arrow, and the live/archived choice; `--t-sub`
     `--dim`, a `--fill` pill, truncating from the right). It opens a
     small sheet (the phone's `.modal` sheet, titled "View") with three
     groups of rows: Sort (the `SORTS`, a `check` on the chosen one),
     Order (Newest first / Oldest first, or the words the sort calls
     for), Show (Live, Archived, Both). Each tap calls the same
     `store.setView` and the sheet stays open; Done closes it.
   - One button instead of three pills, so nothing wraps on a narrow
     screen or with a long sort label. When any of the three is not the
     default the summary's text is `--accent`.
   - The desktop page keeps its inline controls: `List.tsx`'s `Controls`
     takes a `compact` prop from `app.tsx`, and the sheet is a phone-only
     component beside it.
   - With item 1 the list is: title bar, search, one control row, then
     the overlord's card. Round 1's was: bar, New session, search,
     control row.
5. **Status screen sections.** Wrap `.facts` rows in two cards with
   `--t-cap` headers ("This computer": Computer, Relay, Connection;
   "This phone": name and id, Keys; then the toggles card; then a
   footer in `--t-cap` `--faint` holding the versions line, centred;
   then Unpair). Add `role="switch"` to the toggle inputs.
6. **Terminal theme** (`term.ts`, shared with the desktop page: the
   desktop terminal also gets the palette, which is the intent, since
   one terminal look serves both; say so in the commit):
   - `THEME`: background `#0d0d10`, foreground `#ececf0`, cursor
     `#b9a2ff`, cursorAccent `#0d0d10`, selectionBackground `#3a3352`;
     ANSI black `#1c1c22`, red `#ff6b6b`, green `#4cc38a`, yellow
     `#f0b354`, blue `#6aa9ff`, magenta `#b9a2ff`, cyan `#5cc8d6`, white
     `#c9c9d1`; bright black `#6c6c78`, red `#ff8f8f`, green `#7ddba8`,
     yellow `#f6c97a`, blue `#93c1ff`, magenta `#d0c1ff`, cyan `#8adbe6`,
     white `#f4f4f7`.
   - `app.css` `.pane` and `.pane-note` to the same background (the one
     `app.css` edit of the pass), with a comment in each file naming the
     other.
   - Check the palette against a real Claude Code, Codex and OpenCode
     pane (the by-hand pass), not only the fake overlord: dim text and
     diff colours must stay readable. Adjust values, not the approach.
   - Light mode's sandwich (still the weakest thing in the round 1
     shots, `voice-idle-light`): on the phone the terminal box gets
     `border-radius: 14px 14px 0 0` at its top with the page's `--bg`
     showing in the corners, and the tabs sit 8 px above it, so the
     terminal reads as a screen set into the page and the dock's rounded
     top meets it at the bottom. The `.term` inset stays 4 px (the
     column maths in `term/layout.ts` depends on `INSET`). In dark mode
     the radius is invisible (same colour), which is right.
7. **Carry-over fixes from the round 1 review** (all `phone.css` unless
   said):
   - Segmented control, dark: the selected segment is told apart only by
     its weight (`list-dark`, `session-details-dark`,
     `voice-idle-dark`). Give it its own token, `--seg-on`: `#3a3a45`
     dark, `#ffffff` light, with the small shadow in both looks.
   - `--accent-soft` in dark reads muddy on the tinted buttons (Resume,
     the agent chip): mix 26% in dark, keep 18% in light. Check the
     "you" bubble and the tag chips still read as quieter than a button;
     if not, give bubbles and chips their own 18% mix.
   - Keys row: the last scrolling key is still cut hard (`keys-dark`,
     `keys-hidden-light`: "Ctr"). The fade is there but too short to
     see. Widen the right fade to 32 px, and pad the scroller's end by
     the same so the last key can scroll clear of it.
   - Keys row: the Voice pill is taller than the keys beside it
     (`keys-hidden-light`). One visual height for both, 40 px, with the
     44 pt target kept by the row's own padding (a transparent
     `::after` inset of -2 px, or the row's height as it is today; the
     row's heights, 72 and 52, don't change).
   - ⋯ sheet: the echo read-out is uppercased by the label style
     ("7 MS"). `text-transform: none` on `.echo`: "7 ms".
   - New-session sheet: the worktree checkbox is the system's blue
     (`new-session-light`). `accent-color: var(--accent-solid)` on
     `.phone input[type="checkbox"]` that isn't a `.toggle` switch, 22 px.
   - New-session sheet: the sticky button bar has no edge, so the last
     visible field touches Send. Give the bar the sheet's `--panel`
     background, 12 px top padding and a hairline (or a 16 px fade to
     transparent above it).
   - Details actions: with an odd count the last button sits alone at
     half width (`session-details-light`, Archive). The last odd child
     spans both columns; a destructive one gets 8 px extra space above.
   - Toast, dark: the shadow doesn't show on a dark page
     (`toast-dark`). Add a 1 px `--line` border in dark only.
   - The filter's placeholder is lowercase ("filter") beside title-case
     labels. `::placeholder { text-transform: capitalize }` on the
     phone (the shared markup stays).
8. **Empty and waiting states.** "Waiting for your computer", "no
   sessions", "nothing matches", "This session isn't running", "No
   messages yet", the non-app fallback ("This page runs inside the rlord
   app"): a centred block with the robot tile at 72 px (not for
   "nothing matches"), one `--t-title` line, one `--t-sub` `--dim` line,
   and the action if there is one. A small shared `Empty` component in
   `views/Phone.tsx`, used only by phone views. Lowest priority of the
   round: it can slip to round 3 without holding the review.

**Not in round 2:** the bridge, the shell, the input logic, `INSET`, the
dock's structure and row heights, `connBad`'s meaning.

**Round 2 shots, beyond the checklist:** `overlord-details`; `offline`
on the list and on an inner screen (`offline-inner`), plus `no-network`
if `network down` can be driven from the UI test's stack (else owed);
`list-view-sheet` (the View sheet open); `session-long-name` (fixture 5
open, to show the bar truncating); a real agent's pane for the palette
if one can be shot by hand.

### Round 3: finish

Two lists. The build list needs no decision and is next. The go-ahead
list is not built until the user says so, item by item.

#### Build list

In priority order. Everything here is visual; where a shared component
is touched, the new part is behind a prop the desktop page doesn't pass,
and the desktop before/after pair is part of "done" again.

1. **Empty and waiting states**, built so the desktop page is not
   affected.
   - A phone-only `Empty` component in `views/Phone.tsx`: an optional
     robot tile (72 px, `--r-lg`, the bundled `robot.png`), one
     `--t-title` line, one optional `--t-sub` `--dim` line (max 280 px
     wide), an optional action. Centred in its container, 32 px above
     the optical middle.
   - Shared components don't import it. Each takes an optional render
     slot and falls back to what it draws today, so the desktop page,
     which passes nothing, is byte-for-byte the same markup:
     `List`'s `Rows` gets `empty?: (why: "none" | "nomatch" | "loading"
     | "waiting") => ComponentChildren`; `MessageList` gets
     `emptyView?: (text: string) => ComponentChildren` (`text` is the
     words it would have shown: the error, "loading…", or `empty`);
     `Pane` keeps `notRunning` as it is (the phone already passes its
     own).
   - Where, and what they say (sentence case, a full stop only on the
     second line):
     - List, no sessions: robot; "No sessions yet"; "Tap + to describe
       one to the overlord."
     - List, nothing matches: no robot; "Nothing matches"; the filter's
       text in quotes; a ghost "Clear filter" (sets the search to "").
     - List, before the first snapshot: robot; "Waiting for your
       computer"; `connWords`.
     - Transcript, no messages: no robot; "No messages yet".
     - Transcript, an error or offline (`offline-inner-*`: today a
       lowercase "the computer is offline" floating under the Resume
       card): no robot; the words with their first letter capitalized
       by CSS (`::first-letter`), `--t-sub` `--dim`. When the connection
       strip already says it, this is the only line.
     - Terminal tab, pane not running (`session-long-name-*`: today a
       grey line in the middle of a black screen): the state sits on the
       page's `--bg`, not on `--term-bg` (a class on `.pane-view` while
       the note shows), with "This session isn't running" and the same
       tinted Resume the Transcript card has (`ResumeButton` and its
       runner are already in `phonePanes.tsx`'s reach through `act`;
       the overlord's has "Start it"). No dock under it.
     - Overlord, no snapshot / none set up: robot; the existing words
       split into a title and a line.
     - The starting screen and the non-app fallback: robot, centred, the
       words under it, as the pairing screens are.
   - The pairing screens keep their layout; the start step ("Scan")
     gets its shot (see checklist).
2. **The inner bar's connection dot.** A lone green dot at the right of
   the overlord's and the status screen's bar, or beside the overlord
   pill on a session's, reads as noise or as the overlord's own status
   (`voice-idle-*`, `session-*`, `status-*`). When the tone is `ok` the
   dot is visually hidden: clipped as `.term-mirror` is, not `display:
   none`, so its `aria-label` stays in the accessibility tree and the UI
   test still finds `: connected`. It shows for `wait`, `down` and
   `bad`, where the strip is under it. The list's pill is unchanged.
3. **Transcript rhythm** (`views/Transcript.tsx`, phone-only in
   practice; the grouping is a pure function in `transcript.ts` with a
   unit test).
   - A time under every bubble is noise (`session-transcript-*`). Show
     `.msg-at` only on the last message of a run: consecutive messages
     from the same side less than five minutes apart are a run. Bubbles
     inside a run sit 2 px apart, runs 12 px apart.
   - Tool lines have not been seen in a shot: the fixture's tool call is
     inside an agent message. Give `fixture-0`'s transcript a real tool
     message and check the round 1 style (mono, dim, a left rule, no
     bubble); fix what is off.
   - A day separator (`--t-cap`, `--faint`, centred: "Today",
     "Yesterday", or the date) where the day changes between two
     messages.
4. **Screens no round has shot.** Shoot each, light and dark, then fix
   what breaks the language (tokens, gutter, one filled action). Expect
   small `phone.css` work in each; list what was changed.
   - `pair-start` (launch without `-rlordQR`: the Scan screen) and
     `pair-connecting` if it can be held.
   - `session-edit` (Details, Edit open: name, description, tags,
     notes, Save).
   - `new-session-manual` ("Fill in every field yourself"), scrolled to
     the top and to the bottom; `new-session-proposal` if the stack can
     raise a `confirm_new_session` (the `.note`, the `owner` badges, a
     `.blocker`; gone since 2026-12-09: no form is reopened,
     `overlord-forms.md`); `fork` (the fork form from Details).
   - `picker` (the repo picker inside the form: `.picker`, `.choices`).
   - `list-waiting` (a described session waiting in the outbox under
     the overlord's card: `.waiting`), and a failed one if it can be
     made.
   - `banner` (a parked form's banner) if the stack can raise one.
   - `list-archived` (Show: Archived or Both; the 55% rows) and
     `list-empty` / `list-nomatch` for item 1.
   - `terminal-landscape`, if the app rotates: the safe-area insets left
     and right of the bar, the tabs and the dock. If it doesn't rotate,
     say so here and drop it.
5. **Small things from the round 2 review** (`phone.css`):
   - The form's checkbox in dark is a pale lavender with a white tick
     (`new-session-dark`): `accent-color: var(--accent-solid)` in both
     looks.
   - The Keys row's last visible key still ends in a clipped glyph in
     light (`keys-light`, "Ctr"). Keep the fade; make the fade's colour
     stops reach full transparency 4 px before the scroller's edge so
     the key's fill is gone by the time it meets the ⋯ button.
   - The View sheet's rows are 43 px; make them 44 and give the sheet's
     Done the same sticky bar the form has.
   - The New session sheet's Cancel under Send repeats the close
     button. Keep both (Cancel is the shared form's), but make Cancel a
     36 px ghost so the bar is shorter and the last field isn't cut in
     half at the default height (`new-session-*`, the worktree row).
6. **The shell's own surfaces match the page** (`apps/ios/rlord`,
   colours and type only; no logic, no bridge).
   - The web view's and the root view's background are
     `.systemBackground` (white, or pure black), while the page is
     `#f2f2f6` / `#0d0d10`: a flash at launch and at the edges during
     the swipe-back gesture. Use one named colour in the asset catalog
     ("PageBackground", light `#f2f2f6`, dark `#0d0d10`) for both, and
     for the launch screen.
   - Shoot the app-lock cover and, as far as a simulator shows it, the
     scanner (`lock-*`, `scanner-*`). Bring their type and colours to
     the tokens: the robot tile, a `--t-title` line, the filled violet
     button (`#6d4be6` / `#7c5cf0`, 50 high, radius 12) for Unlock, a
     ghost Cancel on the scanner over a dimmed frame.
7. **Press and focus states, by hand.** A screenshot can't show them.
   On a simulator or a phone, tap and hold each kind of control (a list
   row, a segmented tab, a filled, tinted, ghost and destructive
   button, a dock key, the microphone, a sheet row, a switch) in both
   looks, and record in the review log any that give no feedback or
   stick after release. Fix those.

**Not in the build list:** the bridge, the engine, input logic, the
dock's structure and heights, `app.css`, anything on the go-ahead list.

**Done when:** the checklist and the item 4 shots exist in
`…/scratchpad/round-3/`, the desktop pairs show no change, and the
commands in "Ground rules" pass.

#### Go-ahead list (not built without the user's yes)

Each changes behaviour or scope, so each waits. The planner's
recommendation is given for each.

1. **Haptics. Approved (a, b and c), built** (see Progress). The first plan (every dock
   key, mode switches, sticky Ctrl/Alt, dictation start and stop, Send
   and Take over succeeding, refusals) is withdrawn: the user doesn't
   want decorative haptics. The test for what is left: the haptic says
   something the user can't easily get otherwise (eyes off the screen,
   a change that is easy to miss, an async result, a failure that
   needs them). Three pass it. Any subset can be built; none is also a
   fine answer.

   **a. Dictation is recording, and dictation ended on its own.**
   - *Trigger.* In the shell only (`apps/ios/rlord/Dictation.swift`).
     Recording live: where `start()` emits `listening`, after
     `mic.start` succeeded. Ended without the user: the `maxSeconds`
     branch of `partialLoop` that calls `stop()`, and the failures
     that end a dictation in progress (`mic.start` throwing, the
     transcribe error in `stop()`). Not the user's own Done or cancel.
   - *Generator.* Live: `UIImpactFeedbackGenerator(style: .medium)`,
     `prepare()` at the tap so it lands on time. Ended at the limit:
     `UINotificationFeedbackGenerator` `.warning`. Failed: `.error`.
   - *Why.* The tap and the moment recording starts are apart (the
     permission prompt the first time, the audio engine otherwise),
     and people who dictate look away or hold the phone to speak.
     Without it they talk before the microphone is on, or keep
     talking after it stopped at five minutes. This is the system's
     own convention for a recording starting.
   - *Needs.* `AVAudioSession.setAllowHapticsAndSystemSoundsDuringRecording(true)`
     next to the `setCategory(.record)` call; iOS mutes haptics during
     a record session otherwise.
   - *Bridge.* None. The shell already knows all of it.

   **b. Send didn't get through.**
   - *Trigger.* `sendDraft` in `components/InputDock.tsx`, when
     `deliver` (`term/compose.ts`) returns `"unsure"` or `"refused"`.
     Nothing on `"arrived"`.
   - *Generator.* `UINotificationFeedbackGenerator`: `.error` for
     `refused` (not sent), `.warning` for `unsure` (may not have been).
   - *Why.* The answer comes up to 6 s (`ARRIVAL_MS`) after the tap,
     by which time the user has looked away or pocketed the phone
     believing the agent has its instructions. The card's note is easy
     to miss; a session that never got its prompt costs real time.
   - *Bridge.* One page-to-shell message, see below.

   **c. Another screen took this pane while it was open.**
   - *Trigger.* `components/Pane.tsx`: `view.kind` goes from
     `"holder"` to `"viewer"` on a mounted pane (not on opening one
     that is already held, and not after this screen's own Take over).
   - *Generator.* `UINotificationFeedbackGenerator` `.warning`.
   - *Why.* From that moment keys and Send go nowhere, and the only
     sign is a bar appearing above the dock while the user is looking
     at the keyboard or the terminal's output.
   - *Bridge.* The same message as b.

   **Rejected** (one line each):
   - Dock key presses: the iOS keyboard's own haptic is off by
     default, and a key's echo on the terminal is the feedback.
   - Mode switch, sticky Ctrl/Alt: the control itself shows its state
     under the finger that changed it.
   - The user's own Done and cancel in dictation: they did it and the
     card changes; only what happens without them gets a haptic.
   - Send arrived: the usual case, and the card closing shows it.
     Silence means it worked, which is what keeps b meaningful. (The
     one to add if the user wants a confirmation: `.success`, no new
     contract beyond b's.)
   - Take over succeeding: the bar goes away at once, under the
     finger.
   - A key pressed while another screen holds the pane (`blocked`):
     the bar already flashes where the user is looking; c covers the
     moment that matters.
   - Paste and clipboard notes, text size, Copy screen: the result is
     on screen at once, and iOS shows its own paste banner.
   - The edge back swipe, route changes, pull or scroll: decoration.
   - An agent finishing or asking for input: that is a notification's
     job (the shell's `notify`), with the system's own haptic.

   **Norms.** Only `UIFeedbackGenerator` subclasses, with the meaning
   UIKit gives them (notification types for a task's result, impact
   for a physical event), so the Settings switch "System Haptics"
   turns all of it off and rlord needs no setting of its own. No Core
   Haptics patterns, no `AudioServicesPlaySystemSound` vibration, no
   sound, never two for one event. Nothing fires in the background.

   **Bridge contract (b and c only).** One additive, one-way message,
   `{ app: "haptic", kind: "warning" | "error" }`, no answer. Touch
   points: `AppMessage` in `proto.ts`; `Shell.shellMessage` and its
   handler in `apps/ios/rlord/Shell.swift` (an unknown `kind` is
   dropped); `rlord-device bridge` ignores it as it does the other
   shell-answered messages; "The bridge contract" in
   `docs/architecture.md`. The kinds name outcomes, not gestures, so
   the page can't grow a key click through it without a contract
   change. Building only a changes no contract at all.
   **Recommendation: a and b; c if the user uses two screens on one
   pane often enough to have been caught by it.** The user approved all
   three.
2. **Route transition** (`document.startViewTransition` on list →
   inner screen).
   **Recommendation: no, for now.** The shell already has the native
   swipe-back gesture (`allowsBackForwardNavigationGestures`), which
   gives the motion that matters. A forward slide over a screen that
   mounts a WebGL terminal in the same frame is the likeliest thing in
   this plan to stutter, and a stuttering transition is worse than
   none. Revisit only if the by-hand pass says navigation feels abrupt.
3. **Dynamic Type** (`font: -apple-system-body`, the type tokens in
   `rem`).
   **Recommendation: yes, but as its own effort after this one.** It
   is an accessibility feature more than polish, it needs a layout pass
   at the largest sizes on every screen, and it would double this
   round's screenshots. The tokens are already custom properties, so
   nothing done now gets in its way.
4. **Wide screens** (two columns at 900 px and up: iPad, a Max phone
   in landscape).
   **Recommendation: defer until iPad is a target.** One cheap check
   belongs in the build list's item 4 instead: if the phone rotates, a
   landscape shot must not be broken. A designed two-column layout is
   separate work.

## Screenshot checklist

After every round the implementer saves PNGs from the simulator
(iPhone 18 Pro, the UI tests with `TEST_RUNNER_RLORD_SHOTS=<dir>`,
`-rlordAppearance light|dark`) into
`…/scratchpad/round-N/` and reports the folder. Every screen in both
looks; file names `<screen>-<light|dark>.png`.

| # | Screen | State to show |
| --- | --- | --- |
| 1 | `pair-name` | pairing, the name step |
| 2 | `pair-code` | pairing, the six digits (if the stack can hold it; else note it as owed) |
| 3 | `list` | Sessions, the varied fixtures, the overlord row on top |
| 4 | `list-groups` | Groups tab |
| 5 | `list-filter` | the search field focused with text, keyboard up |
| 6 | `new-session` | the describe form, top of the sheet |
| 7 | `session-transcript` | a stopped fixture session, Transcript (with the Resume card) |
| 8 | `session-details` | Details: facts, notes, actions |
| 9 | `session-confirm` | Details with one confirm open (Archive?) |
| 10 | `overlord-transcript` | at least one message each way |
| 11 | `overlord-details` | from round 2 on |
| 12 | `voice-idle` | the overlord's terminal, Voice dock |
| 13 | `voice-listening` | recording, live card |
| 14 | `voice-draft` | draft card with Send |
| 15 | `voice-more` | the ⋯ sheet |
| 16 | `voice-warming` | the ring and the model line (dark is enough) |
| 17 | `keys` | Keys, keyboard up |
| 18 | `keys-hidden` | Keys, keyboard down |
| 19 | `viewer` | "Controlled by …" with Take over |
| 20 | `status` | the status screen, scrolled to the top |
| 22 | `toast` | any toast over the list (if one can be raised from the stack; else owed) |
| 23 | `offline` | the list with the relay stopped (`restart-relay` mid-way or the plugin stopped): the connection state |

Also, once per round: the desktop page's list and one session
(`cargo xtask web build`, the local page in a browser), before and
after, to show it didn't move.

What the planner checks on each: the gutter is 16 px on every screen;
one filled accent control at most; no text under 12 px; nothing clipped
or overflowing at 402 pt wide; light and dark are the same layout; the
safe areas (status bar, home indicator) are clear; pressed and selected
states are visible in at least one shot; the terminal's first row sits
directly under the tabs with no stray band.

## Decisions

- Violet stays the accent; the robot's reds and golds are brand art only
  (red and amber are status colours here).
- The terminal is dark in both looks; its background is the dark theme's
  page colour.
- Round 1 is CSS in `phone.css` plus icon swaps; structure waits for
  round 2; anything touching the bridge or shell waits for round 3 and a
  go-ahead.
- No blur behind bars, no large collapsing titles, no swipe-back
  imitation.
- The list's controls are two rows: search, then the segmented control
  with one summary button that opens a View sheet (sort, order,
  live/archived). New session is a `+` in the list's bar.
- "Computer offline" and "no network" show a red dot, by a display-only
  `connTone`; `connBad` keeps its meaning (the user and the coordinator
  leaned yes; it changes no behaviour).

## Open questions

- The ANSI palette against real agents (round 2's by-hand check).

Answered in round 0:

- The stack holds a pairing on its six digits: `hold-pairing` stops
  `--auto-confirm` until `confirm`.
- It raises a toast: `notice TEXT` sends a notice to the most recently
  used phone (`ui::test_notice`, `test-helpers` only).
- In-memory fixtures keep a status with no pane: the stack's daemon runs
  no background pass, so `set_status` holds (working, waiting, idle,
  error, stopped all show).

## Progress

- Round 0: done (`1a933bd`). Eight varied fixtures by default (statuses,
  ages, tags, one with three, a description, a branch, notes, a pin, a
  long name, a transcript on `fixture-0`); the fake overlord's transcript
  has a message each way. `testShowsTheScreens` shoots checklist items
  1–10 and 20–23 (not 11, which is round 2); `testShowsTheInputDock`
  shoots 12–19. `cargo xtask app test-ios --only CLASS/TEST` runs one UI
  test. `remote_stack`'s `web-url` gives the local page's URL for the
  desktop before/after.
- Round 1: done (`ca1c6c9`, `7020153`). Shots in `…/scratchpad/round-1/`,
  desktop before/after there too (`desktop-{list,session}-{before,after}`).

Where round 1 differs from the plan, and why:

- The list has the New session row plus two rows of controls (the
  search field; then the segmented control with the sort, reverse and
  live/archived pills), not two rows in all: New doesn't fit the interim
  bar. The pills size to their text (`field-sizing: content`); on a
  narrower screen, or with a long sort chosen, the last pill wraps.
- Reverse is an arrow icon, down or up as the order (the glyphs it
  replaces), not a `sort` icon rotated by class: the desktop page has no
  rotation rule and must look the same.
- `ConfirmButton`'s `danger` sets the class `destructive`, not `danger`:
  app.css styles `button.danger` (a red border), so the desktop page
  would change.
- Save in the edit form is filled by `.edit-buttons button[type=submit]`
  rather than a `primary` class (app.css styles `.primary` too).
- The overlord row's robot is `robot.png` as a CSS background (the same
  bundled file, no markup). The "sort" word is hidden by a rule on
  `.sort > .dim`, not a `.visually-hidden` utility (List.tsx unchanged).
- Icons added now are the ones round 1 uses (plus `plus`, `check`,
  `chevron`); `search`, `sort`, `tag`, `phone`, `link`, `lock`, `bell`,
  `trash`, `archive`, `fork`, `edit`, `play`, `restart` come with the
  round that uses them. The filter's magnifier and the selects' chevron
  are data-URI backgrounds, one per look.
- On the desktop page an icon in place of a glyph shifts its neighbours
  by a pixel or two (the reverse button, a pinned name, the branch);
  nothing else moved (`desktop-*-before/after`).

Owed after round 1 (the round 1 review settled these): `status-bottom`
left the checklist; the red offline came in round 2 as `connTone`; the
blank terminal under the sheet and keyboard is for the by-hand pass.

- Round 2: built (`3b4cf36` connTone, `5573520` terminal palette,
  `aa26f4e` structure and the review fixes, and a follow-up for the
  bar's height with the strip). Items 1–7 done; item 8 (empty states)
  slipped to round 3, as the plan allows. Shots in
  `…/scratchpad/round-2/`: the checklist (without `status-bottom`),
  plus `overlord-details`, `list-view-sheet`, `session-long-name`,
  `offline-inner`, and the desktop before/after
  (`desktop-{list,session,overlord}-{before,after}`: only the
  terminal's colours changed). The UI test now taps `New session` (the
  `+`), opens the View sheet, Details on the overlord, fixture 5, and a
  session while the computer is offline.

Where round 2 differs from the plan, and why:

- Item 8 (empty states) is not built: lowest priority, allowed to slip.
  Most of its places are in shared components (`List`'s rows,
  `MessageList`), which need props of their own; better done with
  round 3's other polish than squeezed in here.
- The inner bar is a `NavBar` component in `Session.tsx` (used by the
  compact session, the compact overlord, the status screen and the
  overlord's waiting screen), rendered only on the compact path, so the
  desktop page's heads are untouched. The trail is rendered with
  `display: contents` so the strip can take the bar's last row.
- The overlord's agents in Details are buttons (the active one disabled
  and checked) with `aria-pressed`; Stop is not red (as a session's Stop
  isn't).
- The View sheet's Order words follow the sort: "A to Z" for name, "Most
  first" for usage, "Newest first" otherwise (the daemon's first is
  descending except for name). Its sort labels are the desktop's,
  capitalized by CSS.
- `--accent-quiet` (18% in both looks) for the "you" bubble and the tag
  chips, so they stay quieter than a tinted button at the new 26%.
- The filter's placeholder is capitalized only on `.filter` (a general
  `::placeholder` capitalize would turn "latest (default)" into "Latest
  (Default)").
- `no-network` is owed: `network down` belongs to `cargo xtask app dev`'s
  bridge, not to the simulator's stack. The real-agent palette check is
  owed to the by-hand pass (the fake overlord only prints plain text).

- Round 3, build list: built (`6376c77` the page, `9136d5d` the shell,
  `0de5fad` the stack and the shots test, and a follow-up of fixes from
  the shots). Items 1–7 done. Shots in `…/scratchpad/round-3/`: the
  checklist, and the new `lock`, `pair-start`, `scanner`, `list-empty`,
  `list-nomatch`, `list-archived`, `session-edit`, `fork`,
  `new-session-manual` (and `-bottom`), `picker`, `banner`,
  `new-session-proposal`; the desktop before/after
  (`desktop-{list,session,overlord}-{before,after}`: no change).
  `testShowsMoreScreens` shoots the new ones; `remote_stack` takes
  `rpc METHOD JSON` (the overlord's forms).

Where round 3 differs from the plan, and why:

- Empty states: the list's "before the first snapshot" replaces the
  phone's old "overlord · waiting for your computer" row above it (both
  said the same). `Pane` takes no slot: it adds a `stopped` class (only
  when it has the phone's extras, so the desktop markup is the same) and
  the phone's `notRunning` is the Empty with Resume or Start it.
- The shell's robot is a copy of `robot.png` in the asset catalog
  (`Robot`), and the colours are named colours there (`PageBackground`,
  `AccentColor`, `AccentSolid`); the launch screen takes
  `PageBackground` through `INFOPLIST_KEY_UILaunchScreen_UIColorName`.
  Debug builds apply `-rlordAppearance` to the shell's own views as the
  web view already did (screenshot plumbing only). The cover's title
  ("rlord is locked") shows only while locked, not when merely covered.
- The form's checkbox is drawn (`appearance: none`, a tick as a data-URI
  background): `accent-color` is lightened by WebKit in dark, so it
  couldn't give the same violet in both looks.
- Not shot: `pair-connecting` (it can't be held: the code arrives at
  once), `list-waiting` (a described session waits in the outbox only
  while the computer is away, and the form stays open, busy, until it
  is back: the outbox line can't be seen under it), `terminal-landscape`
  (the app is portrait only: `UISupportedInterfaceOrientations` is
  portrait; dropped).

- Go-ahead item 1, haptics: built, all three (the user's go-ahead for
  a, b and c). (a) `Dictation.swift`: a `Cue` hook (`recording`,
  `limit`, `failed`), played by `DictationHaptics` (medium impact; the
  notification generator's `.warning` and `.error`; nothing unless the
  app is active), readied at the tap; `setAllowHapticsAndSystemSoundsDuringRecording(true)`
  after `setCategory(.record)`. (b) `deliverFelt` in `term/compose.ts`
  (`deliveryHaptic`: refused `error`, unsure `warning`, arrived
  nothing), used by `sendDraft`. (c) `takenAway` in `control.ts`, felt
  from `Pane.tsx`. The bridge: `{ app: "haptic", kind }` in `proto.ts`,
  `RemoteTransport.haptic`, `PhoneExtras.haptic` set only when
  `canHaptic` (the shell's `settings` say `platform: "ios"`; null on the
  desktop bridge and the desktop page has no `PhoneExtras`);
  `Shell.ShellMessage.haptic` (an unknown kind is the shell's and
  dropped, never the engine's); `rlord-device bridge` drops it; "The
  bridge contract" in `docs/architecture.md` updated. Tests: Swift
  (`DictationModelTests`: recording felt only once the microphone is
  on, the user's Done and cancel and a denied prompt not felt, the
  limit, a microphone that doesn't start, a failed last pass, a failed
  load while listening; `BridgeTests`: the mapping), TS (`compose`,
  `control`, `phone`, `remote`), Rust (`bridge::tests::shell_messages`).

  Where it differs from the pitch, and why:
  - A failed model load also counts as a failure that ends a dictation
    without the user (`.error`): while listening (`partialLoop`, which
    then cancels) and at Done (`stop()`'s `model == .failed` branch).
    What was said is lost either way; the page's Retry line is easy to
    miss with the phone held up to speak.
  - Send's haptic fires even when the pane was left before the answer
    came (the card's note can't show then; the draft stays for the
    session).
  - c is felt only for a viewer that may take it back (`canTake`): a
    view-only device never held the pane.
  - No `prepare()` for b and c: the page's message comes after a wait
    anyway, and an unprepared generator is only a little late.

  Owed: feeling them on the phone by hand (the simulator plays no
  haptics): the recording cue's timing against the first words, and
  that a record session doesn't mute them.

Found in round 3 and fixed after it (the user's go-ahead; both pages):

- The repo picker's note said `skipped: [object Object], …`: it now
  lists the skipped folders' paths (`pickerNote` in `forms/hints.ts`).
- A parked form's "open it now" kept the form already open: `FormHost`
  now keys the form by its command (`formKey` in `ui.ts`), so the
  overlord's proposal replaces it.

## Review log

One dated entry per round: what was shot, what the planner found, what
was fixed, what is owed.

- 2026-11-24, rounds 0 and 1 (implementer). Shot the checklist into
  `…/scratchpad/round-0/` (before) and `…/scratchpad/round-1/` (after),
  light and dark, with the desktop before/after. Fixed while reviewing
  the round 1 shots: the form and edit fields not stretching (app.css's
  `align-items: start`), the controls' third row, the overlord row's
  gaps, icon sizes on the desktop page. Waiting for the planner's
  review.
- 2026-11-24, round 1 review (planner). Looked at every shot in
  `…/scratchpad/round-1/`, light and dark, and the desktop pairs.

  **Verdict.** The foundation landed: the app now has one visual
  language and the dock no longer looks like it came from another
  design. Round 1 is accepted as built, including its deviations
  (the `destructive` class, the arrow for reverse, the background-image
  robot, icons added as needed). The desktop page is unchanged apart
  from the icon swaps (`desktop-*-before/after`).

  **Fixed, as planned.** Buttons have a hierarchy (one filled violet
  action per screen: Continue, Send, Take over, Send to the overlord).
  List rows lead with the name, then status and agent, then tags and
  description, and truncate well (`list-*`, fixture 5). The status
  screen is grouped cards with switches and a red Unpair (`status-*`).
  Pairing has a primary button and a real code card (`pair-*`). The
  new-session form fits the screen as a sheet (`new-session-*`).
  Transcript bubbles tell "you" from the agent by fill
  (`session-transcript-*`). Details is cards and a button grid, and the
  confirm reads as one control (`session-confirm-*`). Glyph icons are
  gone. The filled accent is the same in light and dark. Gutter is 16
  on every screen; nothing is under 12 px; nothing overflows at 402 pt.

  **Still off, structural (round 2 items 1, 2, 4, 6).**
  - The overlord's screen has five bars before its terminal: the global
    bar, the head, Restart/Stop, the agent chips, the tabs
    (`voice-idle-*`). Round 1 made each bar nicer and the stack one row
    taller. This is the app's main screen and the first thing to fix.
  - Every inner screen still carries the global bar above its own head
    (`session-*`, `status-*`).
  - The list has three rows of controls and a full-width tinted "New
    session" bar that outweighs the content (`list-*`).
  - Light mode is still a light/black/light sandwich with a hard edge
    under the tabs (`voice-idle-light`, `viewer-light`).

  **Still off, small (round 2 item 7).** The dark segmented control's
  selected segment is too faint; `--accent-soft` is muddy in dark; the
  Keys row's last key is cut hard and the Voice pill is taller than the
  keys; "7 MS" is uppercased; the form's checkbox is system blue; the
  form's sticky button bar has no edge; Archive sits alone at half
  width; the dark toast has no visible edge; the filter's placeholder is
  lowercase.

  **Decided.** (a) List controls: two rows, with sort, order and
  live/archived behind one summary button and New session as a `+` in
  the bar (round 2 items 1 and 4). (b) Offline: red, through a
  display-only `connTone`; `connBad` unchanged (round 2 item 3).

  **Owed, not round 2's.** The terminal shows blank under the ⋯ sheet
  and the keyboard in the shots because the fake overlord has six lines
  at the top and the pane keeps its bottom rows in view; it predates
  this work. Check on the by-hand pass with a full screen from a real
  agent that the prompt stays visible; if it does, nothing to fix.
  `status-bottom` equals `status` at this size and can leave the
  checklist.
- 2026-11-24, round 2 (implementer). Shot the checklist and the extra
  shots into `…/scratchpad/round-2/`, light and dark, with the desktop
  before/after. Fixed while reviewing: the inner bar shrinking when the
  connection strip shows under it; the View sheet's labels capitalized.
  Owed: empty states (round 3), `no-network`, the palette against real
  agents (by hand). Waiting for the planner's review.
- 2026-11-24, round 2 review (planner). Looked at every shot in
  `…/scratchpad/round-2/`, light and dark, and the three desktop pairs.

  **Verdict.** Accepted as built, deviations included (`NavBar` on the
  compact path only, `--accent-quiet`, the Order words following the
  sort, the placeholder rule on `.filter` only). The desktop page
  differs only in the terminal's colours (`desktop-overlord-*`), as
  intended. This round did what it was for: the overlord's terminal
  starts under two bars instead of five (`voice-idle-*`), and the app
  now reads as one design from pairing to the dock.

  **Fixed, as planned.** One bar per screen with a two-line title that
  truncates (`session-long-name-*`). The overlord's Details tab with its
  agents as a card (`overlord-details-*`). The list is a title bar,
  search and one control row, with `+` and the gear in the bar
  (`list-*`); the View sheet is clear (`list-view-sheet-*`). Offline is
  red on the list and a strip on inner screens (`offline-*`,
  `offline-inner-*`). The status screen has its sections and a quiet
  versions footer (`status-*`). The terminal's rounded top makes light
  mode read as a screen set into the page rather than a sandwich
  (`voice-idle-light`, `viewer-light`). The dark segmented control's
  selection is visible. Archive spans the row. The Voice pill and the
  keys are one height. "10 ms" is lowercase.

  **Still off (round 3's build list).**
  - Empty states are the weakest screens now: a grey line in a black
    void for a pane that isn't running (`session-long-name-*`), a
    lowercase "the computer is offline" floating in the transcript
    (`offline-inner-*`). Item 1.
  - The lone green dot in inner bars is noise, and beside the overlord
    pill it reads as the overlord's status. Item 2.
  - A timestamp under every bubble (`session-transcript-*`). Item 3.
  - Not yet seen at all: the Scan screen, the edit form, the manual and
    fork forms, the picker, the outbox lines, the banner, archived rows,
    landscape, the shell's lock and scanner. Item 4 and 6.
  - Small: the dark checkbox's contrast, the clipped last key in light,
    the form's bottom bar cutting the last field. Item 5.

  **How close it is.** Close. Judged on these shots, the screens a user
  spends time in (list, session, overlord terminal with the dock,
  status, pairing) look good, in both looks, and consistent with each
  other; nobody would call them ugly. What separates this from finished
  is not on those screens: the states nobody has shot (item 4 is likely
  to find a rough form or two), empty states, and feel, which
  screenshots can't show (press feedback, the missing haptics, how a
  real agent's colours sit on the new palette). The by-hand pass on a
  phone with a real Claude Code, Codex and OpenCode pane is still the
  largest unknown.

  **Owed.** `no-network` (needs the dev bridge's `network down`; shoot
  it from `cargo xtask app dev` in a browser instead and accept the
  missing safe areas). The palette against real agents and the blank
  terminal under the keyboard: the by-hand pass.
- 2026-11-24, round 3 build list (implementer). Shot the checklist and
  the item 4 screens into `…/scratchpad/round-3/`, light and dark, with
  the desktop pair (unchanged). Fixed from the shots: the stopped pane's
  terminal still drawing its black over the page, the backdrop
  scrolling a sheet up when its first control took focus, the tool
  line's rule invisible in light, the summary button wrapping to a row
  of its own with a long view ("live and archived"), the fork form's
  note out of line, and on iOS the View sheet clipped to the list's box
  (no grabber, no dimmed bar: `-webkit-overflow-scrolling` on `.side`
  made the list the fixed sheet's clip; dropped, momentum scrolling is
  iOS's default).

  **Item 7, press and focus by hand** (WebKit on the dev page at 402 pt,
  touch emulated, both looks: each control held 250 ms, its computed
  background, transform and opacity read while held and after a release
  off it; the held crops are in `…/scratchpad/press/`). Gave feedback
  and released clean: the overlord card, a segmented tab, the `+`, the
  View button, a View sheet row, Done (filled), the sheet's close, Resume
  (tinted), Edit (plain), Archive (destructive), Unpair, a dock key.
  Found and fixed: list rows gave none (the hover-off rule for touch
  outranked `:active`, and a tap is a hover); the back chevron and the
  gear gave none (now 50% while held); the switch gave none (its knob
  now stretches while held, as iOS's does); the tinted buttons' pressed
  tint was too close to their rest tint in dark (26% to 28%: now 40%).
  Nothing stuck after release. Not exercised there: the microphone and
  the Voice pill (the dev page can't dictate; both have their own
  `:active` rules: scale 0.94, a 30% tint). Focus: `:focus-visible`
  draws the 2 px accent ring on buttons and links (keyboard only, so no
  ring after a tap); inputs ring on focus. Owed: the same pass on a
  phone, by hand, with a real agent's pane.
