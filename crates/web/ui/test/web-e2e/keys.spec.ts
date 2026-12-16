// Round 1 of docs/working/web-desktop.md: the page without the pointer.
// From page load: open a session, type, come back, filter, open another,
// archive one, all by keys; the overlord's modal and back; take over; the
// row keys; and a key moved in config.toml moves on the page.

import { expect, type Page, test } from "@playwright/test";
import {
  MODAL,
  openPage,
  paneOpen,
  paneShows,
  restoreConfig,
  rpc,
  row,
  VIEW,
  withConfig,
} from "./stack";

test.describe.configure({ mode: "serial" });

/** The list row that has the keyboard. */
const cursor = (page: Page) => page.locator(".side a.row:focus");
/** The open pane's terminal (or the overlord modal's) has the keyboard. */
const paneFocused = (page: Page, where = VIEW) =>
  expect(page.locator(`${where} .pane .xterm-helper-textarea`)).toBeFocused();

/** `/`, the words, Enter: the top match opens with its pane focused. */
async function filterOpen(page: Page, words: string, name: string): Promise<void> {
  await page.keyboard.press("/");
  await expect(page.locator(".side .filter")).toBeFocused();
  await page.keyboard.type(words);
  await page.keyboard.press("Enter");
  await expect(page.locator(".main > .view .line h1")).toHaveText(name);
  await paneOpen(page);
  await paneFocused(page);
}

/** `/`, then Escape twice: the filter cleared, the cursor back in the list. */
async function clearFilter(page: Page): Promise<void> {
  await page.keyboard.press("/");
  await page.keyboard.press("Escape");
  await expect(page.locator(".side .filter")).toHaveValue("");
  await page.keyboard.press("Escape");
  await expect(cursor(page)).toHaveCount(1);
}

test("open, type, back, filter, open another, archive: no pointer", async ({ page }) => {
  await openPage(page);
  // Open a session by the filter; typing reaches its agent.
  await filterOpen(page, "terraform", "terraform-upgrade");
  await page.keyboard.type("typed without a mouse");
  await paneShows("terraform-upgrade", "typed without a mouse");
  // Back to the list, on its row.
  await page.keyboard.press("Alt+d");
  await expect(cursor(page)).toContainText("terraform-upgrade");
  // Another, by the filter again (the old words are selected: typing replaces them).
  await filterOpen(page, "docs", "docs-navigation");
  await page.keyboard.type("and here");
  await paneShows("docs-navigation", "and here");
  await page.keyboard.press("Alt+d");
  await expect(cursor(page)).toContainText("docs-navigation");
  // Archive one: x asks, y says yes.
  await filterOpen(page, "push", "push-notifications");
  await page.keyboard.press("Alt+d");
  await expect(cursor(page)).toContainText("push-notifications");
  await page.keyboard.press("x");
  await expect(page.getByRole("alertdialog")).toContainText("Archive push-notifications?");
  await page.keyboard.press("y");
  await expect(row(page, "push-notifications")).toHaveCount(0);
  await expect
    .poll(
      async () =>
        (await rpc<{ archived_at: unknown }>("session.get", { ref: "push-notifications" }))
          .archived_at,
    )
    .not.toBeNull();
  await clearFilter(page);
  // j, k and the digits.
  await page.keyboard.press("g");
  await expect(cursor(page)).toContainText("overlord");
  await page.keyboard.press("j");
  const first = (await page.locator(".side .rows a.row .name").first().textContent())?.trim();
  await expect(cursor(page)).toContainText(first ?? "?");
  await page.keyboard.press("k");
  await expect(cursor(page)).toContainText("overlord");
  await page.keyboard.press("2");
  const second = (await page.locator(".side .rows a.row .name").nth(1).textContent())?.trim();
  await expect(page.locator(".main > .view .line h1")).toHaveText(second ?? "?");
  await paneFocused(page);
});

test("the overlord key over a session: the modal, and back to the pane", async ({ page }) => {
  await openPage(page);
  await filterOpen(page, "terraform", "terraform-upgrade");
  await page.keyboard.press("Alt+o");
  await expect(page).toHaveURL(/#\/overlord$/);
  await expect(page.locator(MODAL)).toBeVisible();
  await paneOpen(page, MODAL);
  await paneFocused(page, MODAL);
  // The session is still under it.
  await expect(page.locator(".main > .view .line h1")).toHaveText("terraform-upgrade");
  await page.keyboard.press("Alt+o");
  await expect(page.locator(MODAL)).toHaveCount(0);
  await expect(page.locator(".main > .view .line h1")).toHaveText("terraform-upgrade");
  await paneFocused(page);
  // The back key closes it too (the TUI overlay's other key), back to the pane.
  await page.keyboard.press("Alt+o");
  await paneFocused(page, MODAL);
  await page.keyboard.press("Alt+d");
  await expect(page.locator(MODAL)).toHaveCount(0);
  await paneFocused(page);
});

test("the overlord key from the list and with nothing open: the modal, and back", async ({
  page,
}) => {
  await openPage(page);
  // Nothing open: over the empty state, and back to the list's row.
  await page.locator(".side a.row").first().focus();
  await page.keyboard.press("Alt+o");
  await expect(page).toHaveURL(/#\/overlord$/);
  await expect(page.locator(".main .home")).toBeVisible();
  await paneOpen(page, MODAL);
  await paneFocused(page, MODAL);
  await page.keyboard.press("Alt+o");
  await expect(page).toHaveURL(/#\/$/);
  await expect(page.locator(MODAL)).toHaveCount(0);
  await expect(cursor(page)).toHaveCount(1);
  // From the list with a session open: back to the row that had the keyboard.
  await filterOpen(page, "docs", "docs-navigation");
  await page.keyboard.press("Alt+d");
  await expect(cursor(page)).toContainText("docs-navigation");
  await page.keyboard.press("Alt+o");
  await paneFocused(page, MODAL);
  // The close button.
  await page.getByRole("button", { name: "close the overlord" }).click();
  await expect(page.locator(MODAL)).toHaveCount(0);
  await expect(cursor(page)).toContainText("docs-navigation");
  // A click on the backdrop.
  await page.keyboard.press("Alt+o");
  await paneOpen(page, MODAL);
  await page.mouse.click(4, 4);
  await expect(page.locator(MODAL)).toHaveCount(0);
  await expect(page.locator(".main > .view .line h1")).toHaveText("docs-navigation");
});

test("take over by key", async ({ page, browser }) => {
  // Another page holds the pane first.
  const other = await browser.newPage();
  await openPage(other);
  await row(other, "image-pipeline").click();
  await paneOpen(other);
  await openPage(page);
  await filterOpen(page, "image", "image-pipeline");
  await expect(page.locator(".control-bar")).toContainText("Controlled by");
  await page.keyboard.press("Alt+t");
  await expect(page.locator(".control-bar")).toHaveCount(0);
  await paneFocused(page);
  await page.keyboard.type("taken by key");
  await paneShows("image-pipeline", "taken by key");
  await other.close();
});

test("row keys: pin, describe, a form, the help; focus comes back", async ({ page }) => {
  await openPage(page);
  await filterOpen(page, "terraform", "terraform-upgrade");
  await page.keyboard.press("Alt+d");
  await expect(cursor(page)).toContainText("terraform-upgrade");
  // Pin and unpin.
  await page.keyboard.press("p");
  await expect
    .poll(
      async () =>
        (await rpc<{ pinned: boolean }>("session.get", { ref: "terraform-upgrade" })).pinned,
    )
    .toBe(true);
  await expect(row(page, "terraform-upgrade").locator(".pin")).toHaveCount(1);
  await expect(cursor(page)).toContainText("terraform-upgrade");
  await page.keyboard.press("p");
  await expect
    .poll(
      async () =>
        (await rpc<{ pinned: boolean }>("session.get", { ref: "terraform-upgrade" })).pinned,
    )
    .toBe(false);
  // Describe: the details panel, its description open for editing.
  await page.keyboard.press("D");
  const desc = page.locator(".details-panel #edit-description");
  await expect(desc).toBeFocused();
  await page.keyboard.type("Providers on v5, plan clean");
  await page.keyboard.press("Enter");
  await expect
    .poll(
      async () =>
        (await rpc<{ description: string }>("session.get", { ref: "terraform-upgrade" }))
          .description,
    )
    .toBe("Providers on v5, plan clean");
  await expect(cursor(page)).toContainText("terraform-upgrade");
  // A form opens on its first field and gives focus back when it closes.
  await page.keyboard.press("n");
  await expect(page.getByRole("dialog").locator("textarea").first()).toBeFocused();
  await expect(page.getByRole("button", { name: "Send to the overlord" })).toBeEnabled();
  await page.keyboard.press("Escape");
  await expect(cursor(page)).toContainText("terraform-upgrade");
  // The help: every key, from the daemon's labels.
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keys and symbols" });
  await expect(help).toContainText("back to the list");
  await expect(help).toContainText("$EDITOR");
  await page.keyboard.press("Escape");
  await expect(help).toHaveCount(0);
  await expect(cursor(page)).toContainText("terraform-upgrade");
});

test("a key moved in config.toml moves on the page", async ({ page }) => {
  try {
    // (The first line lands in the demo config's last table, `[web]`.)
    await withConfig('switcher = "alt-y"\n\n[tmux]\nback = "M-b"\n\n[keys]\narchive = "X"');
    await openPage(page);
    await filterOpen(page, "terraform", "terraform-upgrade");
    // The old key now reaches the agent; the new one goes back.
    await page.keyboard.press("Alt+d");
    await paneFocused(page);
    // The page's own keys are config keys too (`[web]`): the switcher moved.
    await page.keyboard.press("Alt+k");
    await expect(page.locator(".switcher")).toHaveCount(0);
    await paneFocused(page);
    await page.keyboard.press("Alt+y");
    await expect(page.locator(".switcher")).toBeVisible();
    await page.keyboard.press("Escape");
    await paneFocused(page);
    await page.keyboard.press("Alt+b");
    await expect(cursor(page)).toContainText("terraform-upgrade");
    // x no longer archives; X asks.
    await page.keyboard.press("x");
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await page.keyboard.press("X");
    await expect(page.getByRole("alertdialog")).toContainText("Archive terraform-upgrade?");
    await page.keyboard.press("n");
    await expect(page.getByRole("alertdialog")).toHaveCount(0);
    await expect(row(page, "terraform-upgrade")).toHaveCount(1);
  } finally {
    await restoreConfig();
  }
});
