// The Mac app's remote page (mac.html: the desktop page over a paired
// device's bridge) in headless Chromium, under the app page's policy
// (`style-src 'self'`, `connect-src` the dev bridge only), against the
// loopback host through the real relay. `cargo xtask app test-e2e` starts
// the host and a bridge, and hands the test a fresh pairing code
// (`RLORD_MAC_QR`) to paste, as the app's user does; the host confirms
// pairings by itself. A stand-in for the app's shell (`rlordShell`) is
// there, so the page looks as it does in the app. One page through the
// steps: pair, the list with the host's keys and theme, a session's
// details, a group renamed, the overlord's pane typed into, made
// view-only on the host and back. Screenshots
// into target/web-e2e/mac-shots.

import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, type Page, test } from "@playwright/test";

function env(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set: run these with \`cargo xtask app test-e2e\``);
  return v;
}

let n = 0;
/** One command to the host stack (its control folder); the event it said. */
async function stack(cmd: string): Promise<Record<string, unknown>> {
  n += 1;
  const name = `browser-${String(n).padStart(3, "0")}`;
  const dir = env("RLORD_STACK_CONTROL");
  const done = join(dir, `${name}.done`);
  writeFileSync(join(dir, `${name}.cmd`), cmd);
  await expect.poll(() => existsSync(done), { timeout: 30_000 }).toBe(true);
  const text = readFileSync(done, "utf8");
  const ev = (text ? JSON.parse(text) : {}) as Record<string, unknown>;
  if (ev.event === "error") throw new Error(`host stack: ${String(ev.message)}`);
  return ev;
}

/** An op as a local page asks it (the test's look behind the page). */
async function op<T>(name: string, args: object = {}): Promise<T> {
  const params = { op: name, args, via: "local", page: "p0-macspec" };
  const ev = await stack(`rpc web.call ${JSON.stringify(params)}`);
  return ev.result as T;
}

async function shot(page: Page, name: string): Promise<void> {
  const dir = process.env.RLORD_MAC_SHOTS ?? "../../target/web-e2e/mac-shots";
  mkdirSync(dir, { recursive: true });
  await page.screenshot({ path: join(dir, `${name}.png`) });
}

function row(page: Page, name: string) {
  return page.locator(".rows a.row", { has: page.locator(".name", { hasText: name }) });
}

test.describe.configure({ mode: "serial" });

let page: Page;

test.beforeAll(async ({ browser }) => {
  page = await browser.newPage();
  // The app's shell (desktop/shell.ts): settings answered, the rest kept.
  await page.addInitScript(() => {
    const w = window as unknown as { webkit?: { messageHandlers?: Record<string, unknown> } };
    w.webkit = {
      ...w.webkit,
      messageHandlers: {
        ...w.webkit?.messageHandlers,
        rlordShell: {
          postMessage(text: string) {
            const m = JSON.parse(text) as { type: string };
            if (m.type === "settings" || m.type === "notify.ask") {
              return Promise.resolve({ platform: "macos", keys: "all", notify: "default" });
            }
            return Promise.resolve(null);
          },
        },
      },
    };
  });
  // What the page's policy refuses (`style-src-elem`: a <style> element;
  // `style-src-attr`: a style attribute).
  await page.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (e) => {
      const w = window as unknown as { refused?: string[] };
      w.refused ??= [];
      w.refused.push(`${e.violatedDirective} ${e.blockedURI}`);
    });
  });
});

test.afterAll(async () => {
  await page?.close();
});

test("pairs, then shows the host's list in its keys and theme", async () => {
  await page.goto(env("RLORD_MAC_URL"));
  // The code, pasted (`rlord relay pair --text` on the host printed it).
  await expect(page.getByRole("heading", { name: "Pair with another computer" })).toBeVisible();
  const code = page.getByRole("textbox", { name: "Pairing code" });
  await expect(code).toBeVisible();
  await expect(page.getByRole("button", { name: "Pair" })).toBeDisabled();
  await shot(page, "mac-pair-code");
  await code.fill(env("RLORD_MAC_QR"));
  await page.getByRole("button", { name: "Pair" }).click();
  // The name offered is this computer's, as the app offers the Mac's.
  const name = page.getByRole("textbox", { name: "A name for this Mac" });
  await expect(name).toBeVisible();
  await expect(name).toHaveValue(env("RLORD_MAC_NAME"));
  await shot(page, "mac-pair-name");
  await name.fill("e2e mac browser");
  await page.getByRole("button", { name: "Continue" }).click();
  // Confirmed on the host: the desktop page, over the relay.
  await expect(page.locator(".rows a.row").first()).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(".side .conn")).toContainText("connected");
  await expect(row(page, "fixture session 0")).toBeVisible();
  // The host's keys (`keys.list`) and theme (`term.theme`).
  await expect(page.locator("html[data-keys=on]")).toHaveCount(1);
  const theme = await op<{ dark: { page: Record<string, string> } }>("term.theme");
  await expect
    .poll(() => page.evaluate(() => document.documentElement.style.getPropertyValue("--bg")))
    .toBe(theme.dark.page.bg);
  // The forms it may open; no Devices (pairing is the host's).
  const menu = page.locator(".side .bar .menu");
  await expect(menu.getByRole("button", { name: "Code folder" })).toBeVisible();
  await expect(menu.getByRole("button", { name: "Keys" })).toBeVisible();
  await expect(menu.getByRole("button", { name: /Devices/ })).toHaveCount(0);
  // In the app, the empty screen's block is the notifications switch alone.
  await expect(page.locator(".calls")).not.toContainText("This page");
  await shot(page, "mac-list");
});

test("a session's details panel", async () => {
  await row(page, "fixture session 7").click();
  await expect(page.locator(".main > .view .line h1")).toContainText("fixture session 7");
  await page.locator(".main > .view .line .details-toggle").click();
  const panel = page.locator(".main > .details-panel");
  await expect(panel).toBeVisible();
  await expect(panel.locator(".card-status")).not.toBeEmpty();
  await expect(panel.locator(".card")).toContainText("#tui");
  // What the pane says while it isn't running sits left of the panel.
  const note = page.locator(".main .pane-note .not-running");
  if (await note.isVisible()) {
    const [box, side] = [await note.boundingBox(), await panel.boundingBox()];
    expect(box && side && box.x + box.width <= side.x).toBe(true);
  }
  await shot(page, "mac-details");
  // Its events, then Escape inside it closes it.
  await panel.getByRole("tab", { name: "Events" }).click();
  await expect(panel.getByRole("tab", { name: "Events" })).toHaveAttribute("aria-selected", "true");
  await page.keyboard.press("Escape");
  await expect(panel).toHaveCount(0);
});

test("a group renamed from the Groups tab", async () => {
  const group = (label: string) => page.locator(".side .groups .group", { hasText: label });
  await page.locator(".side .tabs button", { hasText: "Groups" }).click();
  await group("tui").click();
  await expect(group("tui")).toBeFocused();
  await page.keyboard.press("R");
  const dialog = page.getByRole("dialog", { name: "Rename #tui" });
  await expect(dialog.getByRole("textbox")).toBeFocused();
  await dialog.getByRole("textbox").fill("terminal");
  await page.keyboard.press("Enter");
  await expect(dialog).toHaveCount(0);
  await expect(group("terminal")).toBeVisible();
  const tags = async () => (await op<{ tags: string[] }>("session.get", { ref: "fixture-7" })).tags;
  await expect.poll(tags).toContain("terminal");
  // Back as it was (the host is shared).
  await op("tag.rename", { from: "terminal", to: "tui" });
  await expect.poll(tags).toContain("tui");
  await page.locator(".side .tabs button", { hasText: "Sessions" }).click();
});

test("the overlord's pane: drawn under the page's policy, typed into", async () => {
  await page.evaluate(() => {
    location.hash = "#/overlord";
  });
  const modal = page.locator(".overlord-modal");
  await expect(modal.locator(".pane .xterm")).toBeVisible();
  await expect(modal.locator(".pane-note")).toHaveCount(0, { timeout: 30_000 });
  // Held elsewhere (an earlier device's pane): take it.
  const take = modal.locator(".control-bar button", { hasText: "Take over" });
  await page.waitForTimeout(300);
  if (await take.isVisible()) await take.click();
  await expect(modal.locator(".control-bar")).toHaveCount(0);
  // xterm.js draws with WebGL (its DOM renderer's <style> would be refused).
  await expect(modal.locator(".xterm canvas").first()).toBeAttached();
  await modal.locator(".pane .xterm").click();
  await page.keyboard.type("typed in the browser");
  await page.keyboard.press("Enter");
  const snap = await op<{ overlord: { id: string } }>("snapshot");
  const answer = 'Fake overlord here: you said "typed in the browser".';
  await expect
    .poll(
      async () =>
        (
          await op<{ messages: { text: string }[] }>("session.messages", {
            ref: snap.overlord.id,
          })
        ).messages.map((m) => m.text),
      { timeout: 30_000 },
    )
    .toContain(answer);
  await page.waitForTimeout(500);
  await shot(page, "mac-overlord");
  // Only xterm.js's own <style> elements are refused (its DOM renderer's,
  // made before the WebGL addon replaces it; the phone's page is the
  // same): never a style the page sets, nor anything else.
  const refused = await page.evaluate(
    () => (window as unknown as { refused?: string[] }).refused ?? [],
  );
  expect(refused.filter((r) => r !== "style-src-elem inline")).toEqual([]);
});

test("made view-only on the host: what it can't send is greyed out, not hidden", async () => {
  await page.evaluate(() => {
    location.hash = "#/";
  });
  const ev = await stack("status");
  const devices = (ev.status as { devices?: { id: string; name: string }[] }).devices ?? [];
  const me = devices.filter((d) => d.name === "e2e mac browser").map((d) => d.id);
  expect(me.length).toBeGreaterThan(0);
  const input = async (on: boolean) => {
    for (const device of me) await op("device.input", { device, input: on });
  };
  const tell = page.getByRole("textbox", { name: "tell the overlord" });
  const fresh = page.getByRole("button", { name: "+ New session" });
  const folder = page.locator(".side .bar .menu").getByRole("button", { name: "Code folder" });
  await expect(tell).toBeEnabled();
  await input(false);
  try {
    // The box, New session and the code folder stay, disabled, each with
    // the same words beside it.
    await expect(tell).toBeDisabled({ timeout: 30_000 });
    await expect(fresh).toBeDisabled();
    await expect(folder).toBeDisabled();
    await expect(page.locator(".side .view-only")).toHaveCount(3);
    await expect(page.locator(".side .view-only").first()).toHaveText("View only");
    // The key for a new session says so rather than opening the form.
    await page.locator("body").press("n");
    await expect(page.locator(".toast")).toContainText("View only");
    await expect(page.getByRole("dialog", { name: "New session" })).toHaveCount(0);
    await shot(page, "mac-view-only");
    // A session's actions menu: what changes the session is greyed out,
    // with the same words; what only reads still works.
    await row(page, "fixture session 7").click({ button: "right" });
    const menu = page.getByRole("menu");
    await expect(menu).toBeVisible();
    await expect(menu.getByRole("menuitem", { name: /^Archive/ })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    await expect(menu.getByRole("menuitem", { name: /^Details/ })).not.toHaveAttribute(
      "aria-disabled",
    );
    await expect(menu.locator(".view-only")).toHaveText("View only");
    await shot(page, "mac-view-only-menu");
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
  } finally {
    await input(true);
  }
  await expect(tell).toBeEnabled({ timeout: 30_000 });
  await expect(fresh).toBeEnabled();
  await expect(page.locator(".side .view-only")).toHaveCount(0);
});

test("a new session sent while the computer is away waits, with Cancel", async () => {
  await page.evaluate(() => {
    location.hash = "#/";
  });
  // Typed while the computer is up (the form asks it for its defaults) ...
  await page.getByRole("button", { name: "+ New session" }).click();
  const dialog = page.getByRole("dialog", { name: "New session" });
  const prompt = dialog.locator("textarea").first();
  await expect(prompt).toBeVisible({ timeout: 30_000 });
  await prompt.fill("while you were away");
  // ... then sent once it is gone: it waits in the outbox, and the form
  // lands in the overlord as a sent one does.
  await stack("stop-plugin");
  try {
    await expect(page.locator(".side .conn")).toContainText("is offline", { timeout: 30_000 });
    await dialog.getByRole("button", { name: "Send to the overlord" }).click();
    await expect(dialog).toHaveCount(0, { timeout: 30_000 });
    await expect.poll(() => page.evaluate(() => location.hash)).toBe("#/overlord");
    const line = page.locator(".side .waiting-line");
    await expect(line).toHaveCount(1);
    await expect(line).toContainText("New session: while you were away");
    // Under the overlord's row, once its modal is closed.
    await page.evaluate(() => {
      location.hash = "#/";
    });
    await expect(line.getByRole("button", { name: "Cancel" })).toBeVisible();
    await shot(page, "mac-waiting");
    // Cancel: it goes, and never reaches the overlord.
    await line.getByRole("button", { name: "Cancel" }).click();
    await expect(line).toHaveCount(0, { timeout: 30_000 });
  } finally {
    await stack("start-plugin");
  }
  await expect(page.locator(".side .conn")).toContainText(": connected", { timeout: 60_000 });
});
