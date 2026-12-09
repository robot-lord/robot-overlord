// Screenshots of the desktop page at two laptop sizes, into the folder
// `cargo xtask web e2e` names (target/web-e2e/shots by default; never in
// git): the list, a session (the list shown and hidden), the overlord's
// modal (over a session and over the list), the switcher, the actions menu, and each form.

import { expect, type Page, test } from "@playwright/test";
import { MODAL, hold, openPage, paneOpen, row, shot } from "./stack";

test.describe.configure({ mode: "serial" });

const SIZES = [
  { width: 1440, height: 900 },
  { width: 1280, height: 720 },
];

/** Open a form with `open`, shoot it as `form-<name>`, close it. */
async function form(page: Page, name: string, open: () => Promise<void>): Promise<void> {
  await open();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  // (Forms that load something first: let them settle.)
  await page.waitForTimeout(300);
  await shot(page, `form-${name}`);
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
}

for (const size of SIZES) {
  test(`screens at ${size.width}x${size.height}`, async ({ page }) => {
    await page.setViewportSize(size);
    await openPage(page);
    await shot(page, "list");
    // The list's cursor (a key moved it), and the help.
    await page.keyboard.press("j");
    await page.keyboard.press("j");
    await expect(page.locator(".side a.row:focus")).toHaveCount(1);
    await shot(page, "list-cursor");
    await page.keyboard.press("?");
    await expect(page.getByRole("dialog", { name: "Keys and symbols" })).toBeVisible();
    await shot(page, "help");
    await page.keyboard.press("Escape");

    await row(page, "checkout-redesign").click();
    await hold(page);
    await page.waitForTimeout(300);
    await shot(page, "session");
    // The actions menu, the switcher, the overlord's modal.
    await page.getByRole("button", { name: "session actions" }).click();
    await expect(page.getByRole("menu")).toBeVisible();
    await shot(page, "menu");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Alt+k");
    await page.keyboard.type("api");
    await expect(page.locator(".switch-item").first()).toBeVisible();
    await page.waitForTimeout(200);
    await shot(page, "switcher");
    await page.keyboard.press("Escape");
    await page.keyboard.press("Alt+o");
    await hold(page, MODAL);
    await page.waitForTimeout(300);
    await shot(page, "overlord-modal");
    await page.keyboard.press("Alt+o");
    // The list hidden: the pane takes the window but for its line.
    await page.getByRole("button", { name: "hide the list" }).click();
    // (The window follows the new size a moment later.)
    await page.waitForTimeout(1200);
    await shot(page, "session-full");
    await page.getByRole("button", { name: "show the list" }).click();

    await page.locator(".row.overlord").click();
    await hold(page, MODAL);
    await page.waitForTimeout(300);
    await shot(page, "overlord");
    await page.keyboard.press("Alt+o");

    await page.evaluate(() => (location.hash = "#/"));
    await form(page, "describe", () => page.locator("body").press("n"));
    await form(page, "manual", () => page.locator("body").press("N"));
    await row(page, "billing-webhooks").click();
    await paneOpen(page);
    await form(page, "fork", async () => {
      await page.getByRole("button", { name: "session actions" }).click();
      await page.getByRole("menuitem", { name: /^Fork/ }).click();
    });
    await form(page, "code-folder", () =>
      page.getByRole("button", { name: "Code folder" }).click(),
    );
    await form(page, "keys", () => page.getByRole("button", { name: "Keys" }).click());
    await form(page, "devices", () => page.getByRole("button", { name: /^Devices/ }).click());
  });
}
