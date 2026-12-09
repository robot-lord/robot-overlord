// The desktop page's basics, in a real browser against the demo: the list
// loads, a session's pane opens, typing reaches its agent, `n` opens the
// new-session form, and the code-folder form says where it goes.

import { expect, test } from "@playwright/test";
import { hold, openPage, paneShows, row } from "./stack";

test.describe.configure({ mode: "serial" });

test("the list loads", async ({ page }) => {
  await openPage(page);
  await expect(row(page, "checkout-redesign")).toBeVisible();
  await expect(row(page, "billing-webhooks")).toBeVisible();
  await expect(page.locator(".row.overlord")).toBeVisible();
});

test("a session's pane opens, and typing reaches its agent", async ({ page }) => {
  await openPage(page);
  await row(page, "flaky-login-test").click();
  await expect(page.locator(".main > .view .line h1")).toHaveText("flaky-login-test");
  await hold(page);
  await page.locator(".main .pane .xterm").click();
  await page.keyboard.type("hello from the browser");
  await paneShows("flaky-login-test", "hello from the browser");
});

test("n opens the new-session form", async ({ page }) => {
  await openPage(page);
  await page.locator("body").press("n");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  // (Escape waits until its defaults have loaded.)
  await expect(dialog.getByRole("button", { name: "Send to the overlord" })).toBeEnabled();
  // Under the title: where it goes.
  await expect(dialog.locator(".form-lead")).toHaveText(
    "Sends this to the overlord, which starts the session. You can also ask the overlord or any of your sessions to start one.",
  );
  // The prompt, then the hints under one "Optional" label.
  await expect(dialog.getByRole("textbox", { name: "Prompt" })).toHaveAttribute(
    "placeholder",
    'Describe the session you want to create: "Make me a session named data-analytics for working on our KPI pipeline in my data-science repo"',
  );
  await expect(dialog.locator(".hints-note")).toHaveText("Optional");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});

test("the code-folder form says where it goes, in one line", async ({ page }) => {
  await openPage(page);
  await page.getByRole("button", { name: "Code folder" }).click();
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByRole("button", { name: "Send to the overlord" })).toBeEnabled();
  await expect(dialog.locator(".form-lead")).toHaveText(
    "Sends this to the overlord, which checks the folder and updates your settings.",
  );
  await expect(dialog.locator(".form-lead")).toHaveCount(1);
  await expect(dialog.getByText("Where is your code?")).toContainText("optional");
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});
