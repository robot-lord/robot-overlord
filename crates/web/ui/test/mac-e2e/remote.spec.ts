// The Mac app's remote page (mac.html: the desktop page over a paired
// device's bridge) in headless Chromium, under the app page's policy
// (`style-src 'self'`, `connect-src` the dev bridge only), against the
// loopback host through the real relay. `cargo xtask app test-e2e` starts
// the host and a bridge handed a fresh pairing code; the host confirms
// pairings by itself. One page through the steps: pair, the list with the
// host's keys and theme, a session's details, a group renamed, the
// overlord's pane typed into. Screenshots into target/web-e2e/mac-shots.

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
  // The bridge was handed the code: the page asks for a name.
  await expect(page.getByRole("heading", { name: "Pair with another computer" })).toBeVisible();
  const name = page.getByRole("textbox", { name: "A name for this Mac" });
  await expect(name).toBeVisible();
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
