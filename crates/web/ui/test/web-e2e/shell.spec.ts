// The desktop page in the Mac app (round B of docs/working/mac-app.md),
// with a stand-in for the app's shell (`rlordShell`, desktop/shell.ts):
// the Dock's badge follows what needs you, notifications go to the shell
// (asked on the user's click) and its click comes back as an event that
// opens the session, every key is the page's already (no Keyboard Lock),
// and the window opens where it was. The shell's own side is the Mac
// app's tests (`cargo xtask app test-mac`).

import { expect, type Page, test } from "@playwright/test";
import { hold, openPage, row, rpc, stack, VIEW, waits } from "./stack";

test.describe.configure({ mode: "serial" });

type Sent = { type: string; [k: string]: unknown };

/**
 * The shell: records what the page sends (`shellSent`), answers `settings`
 * with `shellNotify` and `notify.ask` with `shellAnswer` (and keeps it).
 * `fakeAway` makes the page lose the focus.
 */
function fakeShell(): void {
  const w = window as unknown as {
    shellSent: Sent[];
    shellNotify: string;
    shellAnswer: string;
    fakeAway: boolean;
    webkit: unknown;
  };
  w.shellSent = [];
  w.shellNotify = "default";
  w.shellAnswer = "granted";
  w.fakeAway = false;
  const answer = () => ({ platform: "macos", keys: "all", notify: w.shellNotify });
  w.webkit = {
    messageHandlers: {
      rlordShell: {
        postMessage(text: string) {
          const m = JSON.parse(text) as Sent;
          w.shellSent.push(m);
          if (m.type === "settings") return Promise.resolve(answer());
          if (m.type === "notify.ask") {
            w.shellNotify = w.shellAnswer;
            return Promise.resolve(answer());
          }
          return Promise.resolve(null);
        },
      },
    },
  };
  document.hasFocus = () => !w.fakeAway;
}

const sent = (page: Page, type: string) =>
  page.evaluate(
    (t) => (window as unknown as { shellSent: Sent[] }).shellSent.filter((m) => m.type === t),
    type,
  );

const lastBadge = async (page: Page) => (await sent(page, "badge")).at(-1)?.count;

const away = (page: Page, on: boolean) =>
  page.evaluate((v) => {
    (window as unknown as { fakeAway: boolean }).fakeAway = v;
  }, on);

const A = "billing-webhooks";

test.afterAll(async () => {
  await waits(A, false).catch(() => {});
});

test("the badge, notifications through the shell, and a click that opens the session", async ({
  page,
}) => {
  await page.addInitScript(fakeShell);
  await openPage(page);
  // The page asked the shell's settings, and the Dock shows nothing.
  await expect.poll(async () => (await sent(page, "settings")).length).toBeGreaterThan(0);
  await expect.poll(() => lastBadge(page)).toBe(0);

  // Every key is the page's: no Keyboard Lock. The empty screen's block is
  // the app's notifications switch alone: no "This page", no browser keys.
  const calls = page.locator(".calls");
  await expect(
    calls.getByRole("button", { name: "Notify me when a session needs you" }),
  ).toBeVisible();
  await expect(calls).not.toContainText("This page");
  await expect(calls.locator(".kept")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Keys to the agent" })).toHaveCount(0);
  await page.keyboard.press("Alt+k");
  await page.keyboard.type("keys to the agent");
  await expect(page.locator(".switch-cmd", { hasText: "keys to the agent" })).toHaveCount(0);
  await page.keyboard.press("Escape");

  // The badge follows what needs you.
  await waits(A, true);
  await expect.poll(() => lastBadge(page)).toBe(1);
  await waits(A, false);
  await expect.poll(() => lastBadge(page)).toBe(0);

  // Notifications: asked of the shell on the click.
  await page.getByRole("button", { name: "Notify me when a session needs you" }).click();
  await expect(page.locator(".toast")).toContainText("notifications on");
  expect(await sent(page, "notify.ask")).toHaveLength(1);

  // Away: one notification, to the shell, with the route its click opens.
  await away(page, true);
  await waits(A, true);
  await expect.poll(async () => (await sent(page, "notify")).length).toBe(1);
  const { id } = await rpc<{ id: string }>("session.get", { ref: A });
  const [n] = await sent(page, "notify");
  expect(n).toEqual({
    type: "notify",
    id,
    title: `${A} needs you`,
    body: `${A} asks for permission`,
    route: `#/s/${id}`,
  });
  // The shell's click.
  await page.evaluate((route) => {
    window.dispatchEvent(new CustomEvent("rlordshell", { detail: { type: "open", route } }));
  }, n?.route);
  await expect(page.locator(`${VIEW} .line h1`)).toHaveText(A);
  await away(page, false);
});

test("notifications macOS blocks say where to allow them", async ({ page }) => {
  await page.addInitScript(fakeShell);
  await page.addInitScript(() => {
    (window as unknown as { shellAnswer: string }).shellAnswer = "denied";
  });
  await openPage(page);
  await page.getByRole("button", { name: "Notify me when a session needs you" }).click();
  await expect(page.locator(".toast")).toContainText("allow them in System Settings");
  await expect(page.locator(".calls")).toContainText("macOS blocks them");
});

test("the window opens where it was", async ({ page }) => {
  await page.addInitScript(fakeShell);
  await openPage(page);
  await row(page, A).click();
  await hold(page);
  const { id } = await rpc<{ id: string }>("session.get", { ref: A });
  await expect
    .poll(() => page.evaluate(() => localStorage.getItem("rlord.app.place")))
    .toBe(`#/s/${id}`);
  // The overlord isn't a place: its modal opens over the session.
  await page.evaluate(() => {
    location.hash = "#/overlord";
  });
  await expect
    .poll(() => page.evaluate(() => localStorage.getItem("rlord.app.place")))
    .toBe(`#/s/${id}`);
  // A new page (a launch, a fresh link) opens on the session.
  await page.goto("about:blank");
  await page.goto(stack.url);
  await expect(page.locator(".conn")).toHaveText("connected");
  await expect(page.locator(`${VIEW} .line h1`)).toHaveText(A);
  // A browser tab (no shell) on the same storage: its address decides.
  const tab = await page.context().newPage();
  await openPage(tab);
  await expect(tab.locator(`${VIEW} .line h1`)).toHaveCount(0);
  await tab.close();
});
