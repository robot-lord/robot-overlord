// Screenshots of the whole desktop page in rlord's theme, dark and light
// (round 4 of docs/working/web-desktop.md): the list, a session, the
// switcher, the help and a form. Asserts nothing round 4 added, so the
// same file shoots the page before it (the "before" screenshots: a light
// theme drew a light terminal in a dark page).

import { readFileSync, writeFileSync } from "node:fs";
import { expect, type Page, test } from "@playwright/test";
import { hold, openPage, row, rpc, shot } from "./stack";

test.describe.configure({ mode: "serial" });

/** rlord's `theme` set to `theme` (a top-level key: before every table). */
async function withTheme(theme: string | null): Promise<void> {
  const path = process.env.RLORD_E2E_CONFIG ?? "";
  const text = readFileSync(path, "utf8").replace(/^theme = .*\n/m, "");
  writeFileSync(path, theme ? `theme = "${theme}"\n${text}` : text);
  await rpc("config.reload");
}

/** Every screen, named `page-<look>-<screen>`. */
async function screens(page: Page, look: string): Promise<void> {
  // A real load (the page asks for the theme when it connects; a `goto`
  // that changes only the fragment wouldn't reload it).
  await page.goto("about:blank");
  await openPage(page);
  await page.waitForTimeout(300);
  await shot(page, `page-${look}-list`);
  await row(page, "checkout-redesign").click();
  await hold(page);
  await page.waitForTimeout(400);
  await shot(page, `page-${look}-session`);
  await page.keyboard.press("Alt+k");
  await page.keyboard.type("api");
  await expect(page.locator(".switch-item").first()).toBeVisible();
  await page.waitForTimeout(200);
  await shot(page, `page-${look}-switcher`);
  await page.keyboard.press("Escape");
  await page.evaluate(() => (location.hash = "#/"));
  await page.locator("body").press("?");
  await expect(page.getByRole("dialog", { name: "Keys and symbols" })).toBeVisible();
  await shot(page, `page-${look}-help`);
  await page.keyboard.press("Escape");
  await page.locator("body").press("n");
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.waitForTimeout(300);
  await shot(page, `page-${look}-form`);
  await page.keyboard.press("Escape");
}

test("the whole page in rlord's theme, dark and light", async ({ page }) => {
  try {
    // rlord's own theme follows the browser's appearance.
    await page.emulateMedia({ colorScheme: "dark" });
    await screens(page, "rlord-dark");
    await page.emulateMedia({ colorScheme: "light" });
    await screens(page, "rlord-light");
    // A painted light theme and a painted dark one, whatever the appearance.
    await withTheme("catppuccin-latte");
    await screens(page, "catppuccin-latte");
    await withTheme("catppuccin-mocha");
    await screens(page, "catppuccin-mocha");
  } finally {
    await page.emulateMedia({ colorScheme: "dark" });
    await withTheme(null);
  }
});
