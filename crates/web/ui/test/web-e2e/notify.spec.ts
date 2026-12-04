// The page calls you, and the app window (round 4 of
// docs/working/web-desktop.md): the tab's title and icon carry what needs
// you; notifications are off until turned on, then one per session that
// starts needing you while the page is away, none for the one on screen,
// and a click goes to it; the web app manifest is served under the same
// strict headers; "keys to the agent" asks for full screen and Keyboard
// Lock. What a headless browser can't show (an installed window, keys the
// browser itself takes) is a by-hand list in the working doc. (Named to
// run after keys and layout: the panes it opens stay this page's for the
// 30 s a holder that left keeps them, and those type without taking over.)

import { execFileSync } from "node:child_process";
import { expect, type Page, test } from "@playwright/test";
import { hold, openPage, row, rpc, shot, stack, VIEW } from "./stack";

test.describe.configure({ mode: "serial" });

/**
 * A stand-in for the browser's notifications and Keyboard Lock, so the
 * test can see what the page asks for: `Notification` records each one
 * (and its click handler), starts at "default" and grants on request;
 * `navigator.keyboard.lock` records its calls. `window.fakeAway` makes the
 * page lose the focus (another app in front) without hiding it.
 */
function fakes(): void {
  type Note = { title: string; body: string; tag: string; click: (() => void) | null };
  const w = window as unknown as {
    fakeNotes: Note[];
    fakeLocks: number;
    fakeAway: boolean;
    Notification: unknown;
  };
  w.fakeNotes = [];
  w.fakeLocks = 0;
  w.fakeAway = false;
  class FakeNotification {
    static permission = "default";
    static requestPermission(): Promise<string> {
      FakeNotification.permission = "granted";
      return Promise.resolve("granted");
    }
    private readonly note: Note;
    constructor(title: string, opts: { body: string; tag: string }) {
      this.note = { title, body: opts.body, tag: opts.tag, click: null };
      w.fakeNotes.push(this.note);
    }
    addEventListener(_ev: string, f: () => void): void {
      this.note.click = f;
    }
    close(): void {}
  }
  w.Notification = FakeNotification;
  Object.defineProperty(navigator, "keyboard", {
    value: {
      lock: () => {
        w.fakeLocks += 1;
        return Promise.resolve();
      },
      unlock: () => {},
    },
  });
  document.hasFocus = () => !w.fakeAway;
}

const notes = (page: Page) =>
  page.evaluate(
    () => (window as unknown as { fakeNotes: { title: string; tag: string }[] }).fakeNotes,
  );

function tmux(args: string[]): string {
  return execFileSync(
    process.env.RLORD_E2E_TMUX ?? "tmux",
    ["-L", process.env.RLORD_E2E_SOCKET ?? "", ...args],
    { encoding: "utf8" },
  ).trim();
}

/** Session `name` blocked on a permission prompt (as its agent's hook says), or back to its turn being over (as the demo has it). */
async function waits(name: string, on: boolean): Promise<void> {
  const s = await rpc<{ id: string; tmux_session: string; agent_session: string | null }>(
    "session.get",
    { ref: name },
  );
  const pane = tmux(["display-message", "-p", "-t", `=${s.tmux_session}:`, "#{pane_id}"]);
  const event = on ? "Notification" : "Stop";
  await rpc("hook.emit", {
    instance: s.id,
    agent: "claude",
    event,
    pane,
    payload: {
      hook_event_name: event,
      session_id: s.agent_session,
      ...(on ? { notification_type: "permission_prompt", message: "needs permission" } : {}),
    },
  });
  await expect
    .poll(async () => (await rpc<{ status: string }>("session.get", { ref: name })).status)
    .toBe(on ? "waiting_input" : "idle");
}

const A = "billing-webhooks";
const B = "docs-navigation";

test.afterAll(async () => {
  for (const n of [A, B]) await waits(n, false).catch(() => {});
});

test("the tab's title and icon carry what needs you", async ({ page }) => {
  await page.addInitScript(fakes);
  await openPage(page);
  await expect(page).toHaveTitle("rlord");
  await expect(page.locator('link[rel="icon"]')).toHaveAttribute("href", "/icon.svg");
  await waits(A, true);
  await expect(page).toHaveTitle("(1) rlord");
  await expect(page.locator('link[rel="icon"]')).toHaveAttribute("href", "/icon-alert.svg");
  // Past the list's filter: the count is every live session's.
  await page.locator(".side input.filter").fill("zzz-nothing");
  await row(page, B).waitFor({ state: "detached" });
  await expect(page).toHaveTitle("(1) rlord");
  await page.locator(".side input.filter").fill("");
  // The open session's name.
  await row(page, B).click();
  await expect(page).toHaveTitle(`(1) ${B} · rlord`);
  await shot(page, "calls-title");
  await waits(A, false);
  await expect(page).toHaveTitle(`${B} · rlord`);
  await expect(page.locator('link[rel="icon"]')).toHaveAttribute("href", "/icon.svg");
  // Nothing was notified: notifications are off until turned on.
  expect(await notes(page)).toEqual([]);
});

test("notifications: opt-in, one per change, none for what is on screen", async ({ page }) => {
  await page.addInitScript(fakes);
  await openPage(page);
  // Turned on with a click on the empty screen (the browser asks then).
  const on = page.getByRole("button", { name: "Notify me when a session needs you" });
  await expect(on).toBeVisible();
  await shot(page, "calls-home");
  await on.click();
  await expect(page.locator(".toast")).toContainText("notifications on");
  await expect(page.getByRole("button", { name: /Notifications on: turn off/ })).toBeVisible();

  // The page in front: nothing.
  await waits(A, true);
  await expect(page).toHaveTitle("(1) rlord");
  expect(await notes(page)).toEqual([]);
  await waits(A, false);
  await expect(page).toHaveTitle("rlord");

  // Away (another window has the focus): one, and only one.
  await page.evaluate(() => {
    (window as unknown as { fakeAway: boolean }).fakeAway = true;
  });
  await waits(A, true);
  await expect.poll(() => notes(page)).toHaveLength(1);
  const [n] = await notes(page);
  expect(n?.title).toBe(`${A} needs you`);
  // Another change elsewhere doesn't notify A again.
  await waits(B, true);
  await expect.poll(() => notes(page)).toHaveLength(2);
  await waits(B, false);
  await page.waitForTimeout(500);
  expect(await notes(page)).toHaveLength(2);

  // The session on screen (the page visible, its focus elsewhere): none for it.
  await page.evaluate(() => {
    (window as unknown as { fakeAway: boolean }).fakeAway = false;
  });
  await row(page, B).click();
  await hold(page);
  await page.evaluate(() => {
    (window as unknown as { fakeAway: boolean }).fakeAway = true;
  });
  await waits(B, true);
  await expect(page).toHaveTitle(`(2) ${B} · rlord`);
  await page.waitForTimeout(500);
  expect(await notes(page)).toHaveLength(2);

  // A click on A's notification goes to it.
  await page.evaluate(() => {
    const w = window as unknown as { fakeNotes: { title: string; click: () => void }[] };
    w.fakeNotes[0]?.click();
  });
  await expect(page.locator(`${VIEW} .line h1`)).toHaveText(A);

  // Turned off from the switcher: none any more.
  await page.keyboard.press("Alt+k");
  await page.keyboard.type("notifications off");
  await page.keyboard.press("Enter");
  await expect(page.locator(".toast")).toContainText("notifications off");
  await waits(A, false);
  await waits(A, true);
  await page.waitForTimeout(500);
  expect(await notes(page)).toHaveLength(2);
});

test("the web app manifest, under the same strict headers", async ({ page }) => {
  const errors: string[] = [];
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });
  await openPage(page);
  const origin = new URL(stack.url).origin;
  await expect(page.locator('link[rel="manifest"]')).toHaveAttribute(
    "href",
    "/manifest.webmanifest",
  );
  const r = await page.request.get(`${origin}/manifest.webmanifest`);
  expect(r.status()).toBe(200);
  const h = r.headers();
  expect(h["content-type"]).toBe("application/manifest+json");
  // The CSP still holds: scripts and connections as strict as before, the
  // manifest from this server only, no service worker.
  const csp = h["content-security-policy"] ?? "";
  expect(csp).toContain("default-src 'none';");
  expect(csp).toContain("script-src 'self';");
  expect(csp).toContain("manifest-src 'self';");
  expect(csp).not.toContain("worker-src");
  expect(csp).toContain(`connect-src 'self' ws://127.0.0.1:${new URL(stack.url).port};`);
  for (const [k, v] of Object.entries({
    "x-content-type-options": "nosniff",
    "referrer-policy": "no-referrer",
    "cache-control": "no-store",
    "cross-origin-resource-policy": "same-origin",
  })) {
    expect(h[k]).toBe(v);
  }
  const m = (await r.json()) as { start_url: string; icons: { src: string }[] };
  expect(m.start_url).toBe("/");
  for (const i of m.icons) expect((await page.request.get(`${origin}${i.src}`)).status()).toBe(200);
  // Still the Host check: the manifest is no way around it.
  const other = await page.request.get(
    `${origin.replace("127.0.0.1", "localhost")}/manifest.webmanifest`,
  );
  expect(other.status()).toBe(404);
  // Chromium read it (no CSP refusal), and has nothing against installing it.
  const cdp = await page.context().newCDPSession(page);
  const app = (await cdp.send("Page.getAppManifest")) as {
    url: string;
    errors: unknown[];
    data?: string;
  };
  expect(app.url).toBe(`${origin}/manifest.webmanifest`);
  expect(app.errors).toEqual([]);
  const inst = (await cdp.send("Page.getInstallabilityErrors")) as {
    installabilityErrors: { errorId: string }[];
  };
  expect(inst.installabilityErrors.map((e) => e.errorId)).toEqual([]);
  expect(errors.filter((e) => /Content Security Policy|manifest/i.test(e))).toEqual([]);
});

test("keys to the agent: full screen and Keyboard Lock, a line says what the browser keeps", async ({
  page,
}) => {
  await page.addInitScript(fakes);
  await openPage(page);
  const kept = page.locator(".calls .kept");
  await expect(kept).toContainText("keeps");
  await page.getByRole("button", { name: "Keys to the agent" }).click();
  await expect(page.locator(".toast")).toContainText("every key goes to the agent");
  expect(await page.evaluate(() => (window as unknown as { fakeLocks: number }).fakeLocks)).toBe(1);
  expect(await page.evaluate(() => document.fullscreenElement !== null)).toBe(true);
  await expect(kept).toContainText("Every key goes to the agent");
  // The help says the same.
  await page.locator("body").press("?");
  await expect(page.locator(".help .kept")).toContainText("Every key goes to the agent");
  // (Escape would leave full screen: the help's close button.)
  await page.getByRole("dialog").getByRole("button", { name: "close" }).click();
  // Back from the switcher.
  await page.keyboard.press("Alt+k");
  await page.keyboard.type("keys back");
  await page.keyboard.press("Enter");
  await expect(page.locator(".toast")).toContainText("the browser has its keys back");
  expect(await page.evaluate(() => document.fullscreenElement === null)).toBe(true);
  await expect(kept).toContainText("keeps");
});
