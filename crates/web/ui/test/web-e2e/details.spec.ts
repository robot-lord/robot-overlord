// Details, editing, groups (round 5 of docs/working/web-desktop.md): the
// details panel over the open session (the card in rlord's words, the
// event log), editing in place (a change made meanwhile asks first), the
// tags editor (suggestions, a new tag asks), the Groups tab's favourite,
// reorder and rename, the usage measure and one line per session.
// Screenshots of each, dark and light. Each test puts the demo back as it
// found it (the other specs share it), and works on sessions they don't
// open (onboarding-emails, the growth group).

import { expect, type Page, test } from "@playwright/test";
import { openPage, row, rpc, shot } from "./stack";

test.describe.configure({ mode: "serial" });

const PANEL = ".main > .details-panel";
const NAME = "onboarding-emails";

interface S {
  description: string;
  notes: string;
  tags: string[];
}

const get = (ref = NAME) => rpc<S>("session.get", { ref });

/** A switcher command, picked by its label. */
async function command(page: Page, label: string): Promise<void> {
  await page.keyboard.press("Alt+k");
  await page.keyboard.type(label);
  await page.locator(".switch-item", { hasText: label }).click();
}

/** Open the session from the list, then put the cursor back on its row. */
async function openThenList(page: Page, name = NAME): Promise<void> {
  await row(page, name).click();
  await expect(page.locator(".main > .view .line h1")).toHaveText(name);
  // (Once its pane is up: a pane that opens takes the keyboard.)
  await expect(page.locator(".main > .view .pane .xterm")).toBeVisible();
  await page.waitForTimeout(200);
  await page.keyboard.press("Alt+d");
  await expect(page.locator(".side a.row:focus")).toContainText(name);
}

test("the details panel: the card in rlord's words, the event log, over the pane", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openPage(page);
  await openThenList(page);
  const pane = page.locator(".main > .view .pane");
  await expect(pane).toBeVisible();
  const before = await pane.boundingBox();
  // `i` in the list: the panel, with the daemon's words for the status.
  await page.keyboard.press("i");
  const panel = page.locator(PANEL);
  await expect(panel).toBeVisible();
  await expect(panel.locator(".card-status")).toHaveText(/it finished; the next prompt is yours\./);
  await expect(panel.locator(".field-description")).toContainText("Welcome email sequence");
  await expect(panel.locator(".card")).toContainText("src/onboarding-emails");
  await expect(panel.locator(".card")).toContainText("#growth");
  // The pane keeps its size under it.
  expect(await pane.boundingBox()).toEqual(before);
  // `l`: its event log (the latest first).
  await page.keyboard.press("l");
  await expect(panel.getByRole("tab", { name: "Events" })).toHaveAttribute("aria-selected", "true");
  await expect(panel.locator(".events li").first()).toBeVisible();
  await expect(panel.locator(".events")).toContainText("described");
  // `i` again: back to the card; again: closed.
  await page.keyboard.press("i");
  await expect(panel.getByRole("tab", { name: "Details" })).toHaveAttribute(
    "aria-selected",
    "true",
  );
  await page.keyboard.press("i");
  await expect(panel).toHaveCount(0);
  // The line's button, and Escape inside the panel.
  await page.locator(".main > .view .line .details-toggle").click();
  await expect(panel).toBeVisible();
  await panel.getByRole("tab", { name: "Events" }).click();
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
  // (The pane takes the keyboard back on the next frame.)
  await expect(page.locator(".main > .view .pane .xterm-helper-textarea")).toBeFocused();
  // The overlord's modal opens over the panel, which is still there after.
  await page.keyboard.press("Alt+d");
  await expect(page.locator(".side a.row:focus")).toHaveCount(1);
  await page.keyboard.press("i");
  await expect(panel).toBeVisible();
  await page.keyboard.press("Alt+o");
  await expect(page.locator(".overlord-modal")).toBeVisible();
  await expect(panel).toBeVisible();
  await page.keyboard.press("Alt+o");
  await expect(page.locator(".overlord-modal")).toHaveCount(0);
  await expect(panel).toBeVisible();
});

test("describe and notes in place; a change made meanwhile asks first", async ({ page }) => {
  const was = await get();
  try {
    await openPage(page);
    await openThenList(page);
    // D: the panel, its description open for editing.
    await page.keyboard.press("D");
    const desc = page.locator(`${PANEL} #edit-description`);
    await expect(desc).toBeFocused();
    await desc.fill("Three welcome emails, reviewed");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await get()).description).toBe("Three welcome emails, reviewed");
    await expect(page.locator(`${PANEL} .field-description`)).toContainText("reviewed");
    // Again, while the overlord changes it meanwhile: the page asks.
    await page.keyboard.press("D");
    await expect(desc).toBeFocused();
    await desc.fill("Mine");
    await rpc("session.describe", { ref: NAME, description: "The overlord's" });
    // (Once the page has seen it: the check is against what the page knows.)
    await expect(row(page, NAME)).toContainText("The overlord's");
    await page.keyboard.press("Enter");
    const note = page.locator(`${PANEL} .field-note.warn`);
    await expect(note).toContainText("Changed while you edited");
    await expect(note).toContainText("The overlord's");
    await shot(page, "round5-conflict");
    await note.getByRole("button", { name: "Keep that" }).click();
    expect((await get()).description).toBe("The overlord's");
    // Save mine writes over it, when asked to.
    await page.keyboard.press("D");
    await expect(desc).toBeFocused();
    await desc.fill("Mine after all");
    await rpc("session.describe", { ref: NAME, description: "Theirs again" });
    await expect(row(page, NAME)).toContainText("Theirs again");
    await page.keyboard.press("Enter");
    await note.getByRole("button", { name: "Save mine" }).click();
    await expect.poll(async () => (await get()).description).toBe("Mine after all");
    // Notes: a textarea; Enter is a new line, Ctrl-Enter saves.
    await expect(page.locator(`${PANEL} .field.editing`)).toHaveCount(0);
    await expect(page.locator(".side a.row:focus")).toContainText(NAME);
    await page.keyboard.press("E");
    const notes = page.locator(`${PANEL} #edit-notes`);
    await expect(notes).toBeFocused();
    await notes.fill("");
    await page.keyboard.type("first line");
    await page.keyboard.press("Enter");
    await page.keyboard.type("second line");
    await page.keyboard.press("Control+Enter");
    await expect.poll(async () => (await get()).notes).toBe("first line\nsecond line");
    // Escape with a changed draft asks once, then drops it.
    await expect(page.locator(".side a.row:focus")).toContainText(NAME);
    await page.keyboard.press("E");
    await expect(notes).toBeFocused();
    await page.keyboard.type(" more");
    await page.keyboard.press("Escape");
    await expect(page.locator(`${PANEL} .field-notes .field-note`)).toContainText("Escape again");
    await page.keyboard.press("Escape");
    await expect(notes).toHaveCount(0);
    expect((await get()).notes).toBe("first line\nsecond line");
  } finally {
    await rpc("session.describe", { ref: NAME, description: was.description });
    await rpc("session.notes", { ref: NAME, notes: was.notes });
  }
});

/**
 * The page's answers to `op` held back until `release()`: a save on its
 * way for as long as the test wants.
 */
async function holdAnswers(page: Page, op: string): Promise<{ release: () => void }> {
  const ids = new Set<number>();
  const held: string[] = [];
  let send: ((m: string) => void) | null = null;
  let holding = true;
  await page.routeWebSocket(/\/ws$/, (ws) => {
    const server = ws.connectToServer();
    send = (m) => ws.send(m);
    ws.onMessage((m) => {
      if (typeof m === "string") {
        const r = JSON.parse(m) as { id?: number; op?: string };
        if (r.op === op && r.id !== undefined) ids.add(r.id);
      }
      server.send(m);
    });
    server.onMessage((m) => {
      if (holding && typeof m === "string") {
        const id = (JSON.parse(m) as { id?: number }).id;
        if (id !== undefined && ids.has(id)) {
          held.push(m);
          return;
        }
      }
      ws.send(m);
    });
  });
  return {
    release: () => {
      holding = false;
      for (const m of held.splice(0)) send?.(m);
    },
  };
}

test("a save on its way keeps the keyboard; an edit opened meanwhile stays open", async ({
  page,
}) => {
  const was = await get();
  try {
    const notesSave = await holdAnswers(page, "session.notes");
    await openPage(page);
    await openThenList(page);
    await page.keyboard.press("E");
    const notes = page.locator(`${PANEL} #edit-notes`);
    await expect(notes).toBeFocused();
    await notes.fill("saved slowly");
    await page.keyboard.press("Control+Enter");
    await expect.poll(async () => (await get()).notes).toBe("saved slowly");
    // Saved, not yet answered: the field keeps the keyboard (a key
    // pressed now doesn't land in the list).
    await expect(notes).toBeFocused();
    // Another field opened before the answer comes: the answer closes
    // only the notes' edit.
    await page.locator(`${PANEL} .field-description .field-show`).click();
    const desc = page.locator(`${PANEL} #edit-description`);
    await expect(desc).toBeFocused();
    notesSave.release();
    // (A change pushed after the answer, seen: the answer is in.)
    await rpc("session.tag", { ref: NAME, add: ["slow-save"] });
    await expect(page.locator(`${PANEL} .tags-edit`)).toContainText("#slow-save");
    await expect(page.locator(`${PANEL} .field-notes .field-show`)).toContainText("saved slowly");
    await expect(desc).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(desc).toHaveCount(0);
  } finally {
    await rpc("session.tag", { ref: NAME, remove: ["slow-save"] });
    await rpc("session.notes", { ref: NAME, notes: was.notes });
  }
});

test("the tags editor: suggestions, a new tag asks, each change alone", async ({ page }) => {
  const was = await get();
  try {
    await openPage(page);
    await openThenList(page);
    // #: the panel, the tags input focused.
    await page.keyboard.press("#");
    const input = page.locator(`${PANEL} .tag-input`);
    await expect(input).toBeFocused();
    // Suggestions from every tag in use, the archived session's too.
    await page.keyboard.type("sea");
    const choices = page.locator(`${PANEL} .tag-choices li`);
    await expect(choices.first()).toContainText("#sea");
    await expect(choices.first()).toContainText("(new tag)");
    await expect(choices.nth(1)).toHaveText("#search");
    await shot(page, "round5-tags-suggest");
    // A known one: Down, Enter adds it at once.
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await get()).tags).toContain("search");
    await expect(input).toHaveValue("");
    // A new one asks; only y creates it.
    await page.keyboard.type("emails");
    await page.keyboard.press("Enter");
    const ask = page.locator(`${PANEL} .tag-new`);
    await expect(ask).toContainText("#emails is a new tag. Create it?");
    await shot(page, "round5-tags-new");
    await page.keyboard.press("Enter");
    await expect(ask).toBeVisible();
    // Meanwhile the overlord tags it too: a change, never the whole list.
    await rpc("session.tag", { ref: NAME, add: ["review"] });
    await page.keyboard.press("y");
    await expect
      .poll(async () => (await get()).tags.toSorted())
      .toEqual([...was.tags, "emails", "review", "search"].toSorted());
    // Its ×: removed alone.
    await page.locator(`${PANEL} .chip-x[aria-label="remove #search"]`).click();
    await expect.poll(async () => (await get()).tags).not.toContain("search");
    expect((await get()).tags).toContain("review");
  } finally {
    const now = await get();
    await rpc("session.tag", {
      ref: NAME,
      add: was.tags,
      remove: now.tags.filter((t) => !was.tags.includes(t)),
    });
  }
});

/** The group column's button for `tag` (its label). */
function group(page: Page, label: string) {
  return page.locator(".side .groups .group", { hasText: label });
}

test("groups: favourite, reorder and rename by key and by menu", async ({ page }) => {
  const order = (await rpc<{ order: string[] }>("tag.order", {})).order;
  try {
    await openPage(page);
    await page.locator(".side .tabs button", { hasText: "Groups" }).click();
    // The group column, on growth.
    await group(page, "growth").click();
    await expect(group(page, "growth")).toBeFocused();
    // p: a favourite (at the end), with its star.
    await page.keyboard.press("p");
    await expect
      .poll(async () => (await rpc<{ order: string[] }>("tag.order", {})).order)
      .toEqual([...order, "growth"]);
    await expect(group(page, "growth").locator(".fav")).toHaveCount(1);
    // K: up among the favourites (when there is one above).
    if (order.length > 0) {
      await expect(group(page, "growth")).toBeFocused();
      await page.keyboard.press("K");
      await expect
        .poll(async () => (await rpc<{ order: string[] }>("tag.order", {})).order.indexOf("growth"))
        .toBe(order.length - 1);
    }
    // R: rename it, in its dialog.
    await group(page, "growth").focus();
    await page.keyboard.press("R");
    const dialog = page.getByRole("dialog", { name: "Rename #growth" });
    const field = dialog.getByRole("textbox");
    await expect(field).toBeFocused();
    await field.fill("two words");
    await page.keyboard.press("Enter");
    await expect(dialog).toContainText("one word");
    await field.fill("Marketing");
    await shot(page, "round5-group-rename");
    await page.keyboard.press("Enter");
    await expect(dialog).toHaveCount(0);
    await expect.poll(async () => (await get()).tags).toContain("marketing");
    await expect(group(page, "marketing")).toBeVisible();
    // Its menu (right-click): the same, by mouse.
    await group(page, "marketing").click({ button: "right" });
    const menu = page.getByRole("menu", { name: "#marketing: actions" });
    await expect(menu.getByRole("menuitem", { name: "Not a favourite" })).toBeVisible();
    await expect(menu.getByRole("menuitem", { name: /Move up/ })).toContainText("K");
    await shot(page, "round5-group-menu");
    await menu.getByRole("menuitem", { name: "Rename…" }).click();
    const again = page.getByRole("dialog", { name: "Rename #marketing" });
    await expect(again.getByRole("textbox")).toBeFocused();
    await again.getByRole("textbox").fill("growth");
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await get()).tags).toContain("growth");
    await group(page, "growth").click({ button: "right" });
    await page.getByRole("menuitem", { name: "Not a favourite" }).click();
    await expect
      .poll(async () => (await rpc<{ order: string[] }>("tag.order", {})).order)
      .toEqual(order);
    // Untagged is no group to rename (when there is one).
    if ((await group(page, "untagged").count()) > 0) {
      await group(page, "untagged").focus();
      await page.keyboard.press("R");
      await expect(page.getByRole("dialog")).toHaveCount(0);
    }
  } finally {
    const tags = (await get()).tags;
    if (tags.includes("marketing")) await rpc("tag.rename", { from: "marketing", to: "growth" });
    await rpc("tag.order", { order });
    await page.locator(".side .tabs button", { hasText: "Sessions" }).click();
  }
});

test("the usage measure and one line per session, kept", async ({ page }) => {
  await openPage(page);
  const usage = page.locator(".side .usage-measure");
  await usage.selectOption("tokens");
  await expect(row(page, "checkout-redesign").locator(".usage")).toContainText("k");
  await usage.selectOption("turns");
  await expect(row(page, "checkout-redesign").locator(".usage")).toContainText("38");
  // One line per session (the switcher's command), kept across a reload.
  const desc = row(page, "checkout-redesign").locator(".desc");
  await expect(desc).toBeVisible();
  await command(page, "one line per session");
  await expect(page.locator(".app.dense")).toHaveCount(1);
  await expect(desc).toBeHidden();
  await page.reload();
  await openPage(page);
  await expect(page.locator(".app.dense")).toHaveCount(1);
  await command(page, "two lines per session");
  await expect(page.locator(".app.dense")).toHaveCount(0);
});

/** The round's screens, named `round5-<look>-<screen>`. */
async function screens(page: Page, look: string): Promise<void> {
  await page.goto("about:blank");
  await openPage(page);
  await page.waitForTimeout(300);
  await shot(page, `round5-${look}-statuses`);
  await openThenList(page, "checkout-redesign");
  await page.keyboard.press("i");
  await expect(page.locator(`${PANEL} .card-status`)).toBeVisible();
  await page.waitForTimeout(300);
  await shot(page, `round5-${look}-details`);
  await page.keyboard.press("l");
  await expect(page.locator(`${PANEL} .events li`).first()).toBeVisible();
  await shot(page, `round5-${look}-events`);
  await page.keyboard.press("i");
  await page.keyboard.press("#");
  await page.keyboard.type("we");
  await expect(page.locator(`${PANEL} .tag-choices li`).first()).toBeVisible();
  await shot(page, `round5-${look}-tags`);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await page.locator(".side .tabs button", { hasText: "Groups" }).click();
  await command(page, "one line per session");
  await page.waitForTimeout(200);
  await shot(page, `round5-${look}-groups-dense`);
  await command(page, "two lines per session");
  await page.locator(".side .tabs button", { hasText: "Sessions" }).click();
}

test("screenshots, dark and light", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ colorScheme: "dark" });
  await screens(page, "dark");
  await page.emulateMedia({ colorScheme: "light" });
  await screens(page, "light");
});
