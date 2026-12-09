// Round 2 of docs/working/web-desktop.md: the terminal first. The pane's
// size against a terminal window the same size, the sidebar (resize,
// hide, peek, all kept), the switcher (any session by a filter word and
// Enter; commands), previous session and the next that needs you, the
// actions menu (the line's ⋯ and a row's right-click), the overlord as a
// modal over a session, the empty state, and two quick `p` presses.

import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, type Page, test } from "@playwright/test";
import {
  MODAL,
  hold,
  openPage,
  paneOpen,
  paneShows,
  rpc,
  row,
  screenOf,
  stack,
  tmuxOf,
  VIEW,
} from "./stack";

test.describe.configure({ mode: "serial" });

const title = (page: Page) => page.locator(`${VIEW} .line h1`);
const paneFocused = (page: Page, where = VIEW) =>
  expect(page.locator(`${where} .pane .xterm-helper-textarea`)).toBeFocused();
const cursor = (page: Page) => page.locator(".side a.row:focus");

/** A tmux window's size in the demo (`cols rows`). */
function windowSize(tmuxSession: string): { cols: number; rows: number } {
  const out = execFileSync(
    process.env.RLORD_E2E_TMUX ?? "tmux",
    [
      "-L",
      process.env.RLORD_E2E_SOCKET ?? "",
      "display-message",
      "-p",
      "-t",
      `=${tmuxSession}:`,
      "#{window_width} #{window_height}",
    ],
    { encoding: "utf8" },
  ).trim();
  const [cols, rows] = out.split(" ").map(Number);
  return { cols: cols ?? 0, rows: rows ?? 0 };
}

/** Open a session through the switcher: its page key, a word, Enter. */
async function switchTo(page: Page, word: string, name: string): Promise<void> {
  await page.keyboard.press("Alt+k");
  const input = page.locator(".switcher .switch-input");
  await expect(input).toBeFocused();
  await page.keyboard.type(word);
  await page.keyboard.press("Enter");
  await expect(page.locator(".switcher")).toHaveCount(0);
  await expect(title(page)).toHaveText(name);
  await paneOpen(page);
  await paneFocused(page);
}

test("the pane is about a terminal window's size", async ({ page }) => {
  const W = 1440;
  const H = 900;
  await page.setViewportSize({ width: W, height: H });
  await openPage(page);
  await row(page, "checkout-redesign").click();
  await hold(page);
  const t = await tmuxOf("checkout-redesign");
  const measure = async () => {
    // The pane's window follows its holder's box (after a resize settles).
    await page.waitForTimeout(600);
    const size = windowSize(t);
    const box = await page.locator(`${VIEW} .pane .xterm-screen`).boundingBox();
    return { ...size, cellW: (box?.width ?? 0) / size.cols, cellH: (box?.height ?? 0) / size.rows };
  };
  const shown = await measure();
  // Hide the list (its button): the pane takes the window but for the line.
  await page.getByRole("button", { name: "hide the list" }).click();
  const hidden = await measure();
  // A terminal window this size, in the same cells: the whole window.
  const term = {
    cols: Math.floor(W / hidden.cellW),
    rows: Math.floor(H / hidden.cellH),
  };
  const report = { viewport: `${W}x${H}`, terminal: term, listShown: shown, listHidden: hidden };
  console.warn(`pane size: ${JSON.stringify(report)}`);
  mkdirSync(stack.shots, { recursive: true });
  writeFileSync(join(stack.shots, "pane-size.json"), `${JSON.stringify(report, null, 2)}\n`);
  // Within a few: the line above, the box's inset.
  expect(term.cols - hidden.cols).toBeLessThanOrEqual(3);
  expect(term.rows - hidden.rows).toBeLessThanOrEqual(3);
  expect(hidden.cols).toBeGreaterThan(shown.cols);
});

test("the sidebar: drag to resize, hide by key, peek, all kept", async ({ page }) => {
  await openPage(page);
  const side = page.locator(".side");
  const before = (await side.boundingBox())?.width ?? 0;
  // Drag the grip 100 px to the right.
  const grip = page.locator(".grip");
  const g = await grip.boundingBox();
  if (!g) throw new Error("no grip");
  await page.mouse.move(g.x + g.width / 2, g.y + 200);
  await page.mouse.down();
  await page.mouse.move(g.x + g.width / 2 + 50, g.y + 200, { steps: 4 });
  await page.mouse.move(g.x + g.width / 2 + 100, g.y + 200, { steps: 4 });
  await page.mouse.up();
  await expect.poll(async () => (await side.boundingBox())?.width).toBeCloseTo(before + 100, -1);
  // Kept across a reload.
  await page.reload();
  await openPage(page);
  await expect.poll(async () => (await side.boundingBox())?.width).toBeCloseTo(before + 100, -1);
  // `b` in the list hides it; kept too.
  await page.keyboard.press("j");
  await page.keyboard.press("b");
  await expect(side).toBeHidden();
  await page.reload();
  await expect(page.locator(".conn").first()).toHaveCount(1);
  await expect(page.locator("html[data-keys=on]")).toHaveCount(1);
  await expect(side).toBeHidden();
  // From a pane, the back key shows it over the pane (which keeps its size),
  // on the open session's row; Escape puts the pane back in front.
  await switchTo(page, "terraform", "terraform-upgrade");
  const t = await tmuxOf("terraform-upgrade");
  await hold(page);
  await page.waitForTimeout(500);
  const size = windowSize(t);
  await page.keyboard.press("Alt+d");
  await expect(side).toBeVisible();
  await expect(cursor(page)).toContainText("terraform-upgrade");
  await page.waitForTimeout(500);
  expect(windowSize(t)).toEqual(size);
  await page.keyboard.press("Escape");
  await expect(side).toBeHidden();
  await paneFocused(page);
  // The line's button shows it again (and keeps it shown).
  await page.getByRole("button", { name: "show the list" }).click();
  await expect(side).toBeVisible();
  await page.reload();
  await expect(page.locator("html[data-keys=on]")).toHaveCount(1);
  await expect(side).toBeVisible();
});

test("the switcher reaches any session by a filter word and Enter", async ({ page }) => {
  await openPage(page);
  const names = (await page.locator(".side .rows a.row .name").allTextContents()).map((n) =>
    n.trim(),
  );
  expect(names.length).toBeGreaterThan(3);
  // From the pane each time (the switcher's key works there too).
  for (const name of names) await switchTo(page, name, name);
  // A filter word, not the name: the daemon's filter, as the list's.
  await switchTo(page, "stripe", "billing-webhooks");
  // Typing reaches the agent afterwards.
  await page.keyboard.type("after the switcher");
  await paneShows("billing-webhooks", "after the switcher");
  // A command: sort by name (the list's sort follows).
  await page.keyboard.press("Alt+k");
  await page.keyboard.type("sort name");
  await page.keyboard.press("Enter");
  await expect(page.locator(".side select").first()).toHaveValue("name");
  await paneFocused(page);
  // Escape closes it and gives the keyboard back.
  await page.keyboard.press("Alt+k");
  await expect(page.locator(".switcher")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".switcher")).toHaveCount(0);
  await paneFocused(page);
  // `:` in the list opens it too.
  await page.keyboard.press("Alt+d");
  await page.keyboard.press(":");
  await expect(page.locator(".switcher .switch-input")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(cursor(page)).toHaveCount(1);
});

test("previous session, and the next that needs you", async ({ page }) => {
  await openPage(page);
  await switchTo(page, "terraform", "terraform-upgrade");
  await switchTo(page, "docs", "docs-navigation");
  // Back and forth.
  await page.keyboard.press("Alt+l");
  await expect(title(page)).toHaveText("terraform-upgrade");
  await paneFocused(page);
  await page.keyboard.press("Alt+l");
  await expect(title(page)).toHaveText("docs-navigation");
  // From a working session, the next waiting on you; again, another one.
  await switchTo(page, "checkout", "checkout-redesign");
  const waiting = async () => {
    const t = (await title(page).textContent())?.trim() ?? "";
    const st = await rpc<{ status: string }>("session.get", { ref: t });
    return { name: t, status: st.status };
  };
  await page.keyboard.press("Alt+j");
  await expect(title(page)).not.toHaveText("checkout-redesign");
  const first = await waiting();
  expect(["waiting_input", "idle"]).toContain(first.status);
  await page.keyboard.press("Alt+j");
  await expect(title(page)).not.toHaveText(first.name);
  const second = await waiting();
  expect(["waiting_input", "idle"]).toContain(second.status);
  await paneFocused(page);
});

test("the actions menu: the line's ⋯ and a row's right-click", async ({ page }) => {
  await openPage(page);
  await switchTo(page, "flaky", "flaky-login-test");
  const menu = page.getByRole("menu");
  // The line's ⋯: the actions with their keys; an item's key picks it.
  await page.getByRole("button", { name: "session actions" }).click();
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: /^Pin/ })).toContainText("p");
  await expect(menu.getByRole("menuitem", { name: /^Archive/ })).toContainText("x");
  await expect(menu.getByRole("menuitem").first()).toBeFocused();
  await page.keyboard.press("p");
  await expect(menu).toHaveCount(0);
  await expect
    .poll(
      async () =>
        (await rpc<{ pinned: boolean }>("session.get", { ref: "flaky-login-test" })).pinned,
    )
    .toBe(true);
  // A row's right-click: the same menu, for that row; arrows and Enter.
  await row(page, "flaky-login-test").click({ button: "right" });
  await expect(menu).toBeVisible();
  await expect(menu).toHaveAccessibleName("flaky-login-test: actions");
  const items = await menu.getByRole("menuitem").allTextContents();
  const unpin = items.findIndex((t) => t.startsWith("Unpin"));
  expect(unpin).toBeGreaterThanOrEqual(0);
  for (let i = 0; i < unpin; i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect
    .poll(
      async () =>
        (await rpc<{ pinned: boolean }>("session.get", { ref: "flaky-login-test" })).pinned,
    )
    .toBe(false);
  // The menu key (Shift-F10) on the row with the ring: its menu, under it.
  await row(page, "flaky-login-test").focus();
  await page.keyboard.press("Shift+F10");
  await expect(menu).toHaveAccessibleName("flaky-login-test: actions");
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(cursor(page)).toContainText("flaky-login-test");
  // Describe from the menu: the details panel, on its field.
  await page.getByRole("button", { name: "session actions" }).click();
  await menu.getByRole("menuitem", { name: /^Describe/ }).click();
  await expect(page.locator(".details-panel #edit-description")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(page.locator(".details-panel .field.editing")).toHaveCount(0);
  // Escape closes the menu; focus goes back to what opened it.
  const more = page.getByRole("button", { name: "session actions" });
  await more.click();
  await expect(menu).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(more).toBeFocused();
});

test("the overlord as a modal over a session: two panes, each held", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await openPage(page);
  await switchTo(page, "image", "image-pipeline");
  await hold(page);
  const t = await tmuxOf("image-pipeline");
  await page.waitForTimeout(500);
  const size = windowSize(t);
  const box = await page.locator(`${VIEW} .pane`).boundingBox();
  await page.keyboard.press("Alt+o");
  await expect(page.locator(MODAL)).toBeVisible();
  await hold(page, MODAL);
  // Centred and large, as the TUI's overlay (90% by 85% of the screen).
  const m = await page.locator(MODAL).boundingBox();
  if (!m) throw new Error("no modal");
  expect(m.width).toBeCloseTo(1440 * 0.9, -1);
  expect(m.height).toBeCloseTo(900 * 0.85, -1);
  expect(m.x + m.width / 2).toBeCloseTo(720, -1);
  expect(m.y + m.height / 2).toBeCloseTo(450, -1);
  await page.locator(`${MODAL} .pane .xterm`).click();
  await paneFocused(page, MODAL);
  // Typing goes to the overlord, not the session under it.
  const o = await rpc<{ tmux_session: string }>("overlord.get");
  await page.keyboard.type("hello overlord");
  await expect
    .poll(() => screenOf(o.tmux_session), { timeout: 10_000 })
    .toContain("hello overlord");
  expect(screenOf(t)).not.toContain("hello overlord");
  // The session's pane kept its size under the modal, and is still open.
  await page.waitForTimeout(500);
  expect(windowSize(t)).toEqual(size);
  expect(await page.locator(`${VIEW} .pane`).boundingBox()).toEqual(box);
  await expect(page.locator(`${VIEW} .pane .xterm`)).toBeAttached();
  // The key again closes it; the session has the keyboard, at the same size.
  await page.keyboard.press("Alt+o");
  await expect(page.locator(MODAL)).toHaveCount(0);
  await paneFocused(page);
  expect(windowSize(t)).toEqual(size);
  await page.keyboard.type("and the session");
  await paneShows("image-pipeline", "and the session");
});

test("the overlord's modal fills a narrow window", async ({ page }) => {
  await page.setViewportSize({ width: 700, height: 800 });
  await openPage(page);
  await page.keyboard.press("Alt+o");
  await paneOpen(page, MODAL);
  const m = await page.locator(MODAL).boundingBox();
  expect(m).toEqual({ x: 0, y: 0, width: 700, height: 800 });
  await page.keyboard.press("Alt+o");
  await expect(page.locator(MODAL)).toHaveCount(0);
});

test("nothing open: what is waiting on you, and the keys", async ({ page }) => {
  await openPage(page);
  const home = page.locator(".main .home");
  await expect(home).toContainText("Waiting on you");
  await expect(home.locator(".home-rows a").first()).toBeVisible();
  await expect(home.locator(".keys")).toContainText("the switcher");
  await expect(home.locator(".keys")).toContainText(/⌥k|Alt-k/);
});

test("two quick p presses pin, then unpin", async ({ page }) => {
  await openPage(page);
  const before = (await rpc<{ pinned: boolean }>("session.get", { ref: "api-rate-limits" })).pinned;
  await row(page, "api-rate-limits").focus();
  await page.keyboard.press("p");
  await page.keyboard.press("p");
  // Both went out; the second undid the first.
  await page.waitForTimeout(800);
  expect((await rpc<{ pinned: boolean }>("session.get", { ref: "api-rate-limits" })).pinned).toBe(
    before,
  );
  await expect(row(page, "api-rate-limits").locator(".pin")).toHaveCount(before ? 1 : 0);
});

test("the grip: arrow keys, a double-click, and no resizing until it's let go", async ({
  page,
}) => {
  await openPage(page);
  await switchTo(page, "terraform", "terraform-upgrade");
  await hold(page);
  const t = await tmuxOf("terraform-upgrade");
  const side = page.locator(".side");
  const width = async () => (await side.boundingBox())?.width ?? 0;
  const grip = page.locator(".grip");
  await grip.dblclick();
  await expect.poll(width).toBeCloseTo(420, -1);
  // Arrow keys move it 16 px at a time.
  await grip.focus();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  await expect.poll(width).toBeCloseTo(452, -1);
  await page.keyboard.press("ArrowLeft");
  await expect.poll(width).toBeCloseTo(436, -1);
  // A drag: the list follows the pointer, the pane's window only the
  // width it is let go at (tmux draws nothing in between).
  await page.waitForTimeout(500);
  const before = windowSize(t);
  const g = await grip.boundingBox();
  if (!g) throw new Error("no grip");
  await page.mouse.move(g.x + g.width / 2, g.y + 200);
  await page.mouse.down();
  await page.mouse.move(g.x + g.width / 2 + 120, g.y + 200, { steps: 6 });
  await expect.poll(width).toBeCloseTo(556, -1);
  await page.waitForTimeout(500);
  expect(windowSize(t)).toEqual(before);
  await page.mouse.up();
  await expect.poll(() => windowSize(t).cols).toBeLessThan(before.cols);
  await grip.dblclick();
  await expect.poll(width).toBeCloseTo(420, -1);
});

test("the overlord's ⋯: restart and stop ask first", async ({ page }) => {
  await openPage(page, "#/overlord");
  await paneOpen(page, MODAL);
  await page.getByRole("button", { name: "overlord actions" }).click();
  const menu = page.getByRole("menu", { name: "overlord: actions" });
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("menuitem", { name: "Restart…" })).toBeVisible();
  await menu.getByRole("menuitem", { name: "Stop…" }).click();
  const ask = page.getByRole("alertdialog", { name: "Stop the overlord?" });
  await expect(ask).toBeVisible();
  await page.keyboard.press("n");
  await expect(ask).toHaveCount(0);
  // Nothing was stopped.
  await page.waitForTimeout(300);
  await expect(page.locator(`${MODAL} .pane-note`)).toHaveCount(0);
  await page.getByRole("button", { name: "overlord actions" }).click();
  await page.getByRole("menuitem", { name: "Restart…" }).click();
  await expect(page.getByRole("alertdialog", { name: "Restart the overlord?" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("alertdialog")).toHaveCount(0);
});

test("the modal's Take over, when another page holds the overlord", async ({ page, browser }) => {
  // Another page holds the overlord's pane.
  const other = await browser.newPage();
  await openPage(other, "#/overlord");
  await hold(other, MODAL);
  await openPage(page);
  await switchTo(page, "image", "image-pipeline");
  await hold(page);
  await page.keyboard.press("Alt+o");
  await paneOpen(page, MODAL);
  const bar = page.locator(`${MODAL} .control-bar`);
  await expect(bar).toBeVisible();
  // Typing there doesn't reach the overlord; Take over in the modal does it.
  await page.locator(`${MODAL} .pane .xterm`).click();
  await page.keyboard.type("not yet");
  await expect(bar).toContainText("Take over to type here");
  await bar.getByRole("button", { name: "Take over" }).click();
  await expect(bar).toHaveCount(0);
  await page.locator(`${MODAL} .pane .xterm`).click();
  await page.keyboard.type("taken in the modal");
  const o = await rpc<{ tmux_session: string }>("overlord.get");
  await expect.poll(() => screenOf(o.tmux_session)).toContain("taken in the modal");
  expect(screenOf(o.tmux_session)).not.toContain("not yet");
  // The other page is a viewer now.
  await expect(other.locator(`${MODAL} .control-bar`)).toBeVisible();
  await other.close();
});
