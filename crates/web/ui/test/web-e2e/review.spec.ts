// The desktop page's screens and a few short clips for the review page
// (`cargo xtask ui-shots --web`, xtask/src/ui_shots.rs). Not part of the
// normal run: playwright.config.ts runs only this file when
// RLORD_E2E_REVIEW is set, and skips it otherwise.
//
// It also shoots an older page (`ui-shots --base REF`: the same spec
// against that checkout's build), so it asserts nothing: each screen is
// tried in a fresh browser context, and one the page can't reach (a key or
// a panel it doesn't have yet) is recorded as missing with the reason, not
// failed. Into RLORD_E2E_SHOTS: `web-<id>-<look>.png`, `clip-<id>.webm`
// and `review.json`, the list of what was taken, in page order.

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { type Browser, type BrowserContext, type Page, test } from "@playwright/test";
import { stack } from "./stack";

const VIEWPORT = { width: 1440, height: 900 };
/** How long a step waits for something an older page may not have. */
const QUICK = 4000;
const LOOKS = ["dark", "light"] as const;
type Look = (typeof LOOKS)[number];

interface Entry {
  kind: "shot" | "clip";
  id: string;
  title: string;
  look?: Look;
  /** The file, beside review.json; absent when missing. */
  file?: string;
  /** Why it is missing (the step that failed). */
  missing?: string;
  /** A clip: seconds of page load to cut from its start. */
  start?: number;
}

/** Open the page (a fresh load) and wait for the list. */
async function open(page: Page): Promise<void> {
  await page.goto(stack.url);
  await page.locator(".conn", { hasText: "connected" }).waitFor({ timeout: 15_000 });
  await page.locator("a.row:not(.overlord)").first().waitFor({ timeout: 15_000 });
  // (Newer pages: the keys arrive just after connecting.)
  await page
    .locator("html[data-keys=on]")
    .waitFor({ timeout: 3000 })
    .catch(() => {});
  await page.waitForTimeout(300);
}

function row(page: Page, name: string) {
  return page.locator("a.row", { has: page.locator(".name", { hasText: name }) }).first();
}

/** The pane on screen is live; take it over if an earlier context still holds it. */
async function hold(page: Page, where = ".main"): Promise<void> {
  await page.locator(`${where} .pane .xterm`).first().waitFor({ timeout: 10_000 });
  await page.waitForTimeout(300);
  const take = page.locator(`${where} .control-bar button`, { hasText: /take over/i }).first();
  if (await take.isVisible()) {
    await take.click();
    await page.waitForTimeout(500);
  }
}

async function session(page: Page, name = "checkout-redesign"): Promise<void> {
  await row(page, name).click();
  await hold(page);
  await page.waitForTimeout(300);
}

/** Wait for `selector`, QUICK: a page without it gets "missing". */
async function shows(page: Page, selector: string, what = selector): Promise<void> {
  try {
    await page.locator(selector).first().waitFor({ timeout: QUICK });
  } catch {
    throw new Error(`no ${what} appeared`);
  }
}

async function dialog(page: Page): Promise<void> {
  await shows(page, "[role=dialog]", "dialog");
  // (Forms that load something first: let them settle.)
  await page.waitForTimeout(400);
}

async function button(page: Page, name: string | RegExp): Promise<void> {
  try {
    await page.getByRole("button", { name }).first().click({ timeout: QUICK });
  } catch {
    throw new Error(
      `no "${typeof name === "string" ? name : name.source.replace("^", "")}" button`,
    );
  }
}

/**
 * The list's cursor on session `name`'s row (opened first). Option-D from
 * the pane; a page without it (before round 1) gets the row focused
 * directly, so a screen that is missing names its own key, not this step.
 */
async function onRow(page: Page, name = "checkout-redesign"): Promise<void> {
  await session(page, name);
  await page.keyboard.press("Alt+d");
  const cursor = page.locator(".side a.row:focus");
  try {
    await cursor.first().waitFor({ timeout: 1500 });
  } catch {
    await row(page, name).focus();
  }
}

/** The screens, in page order: [id, title, how to get there from the list]. */
const SCREENS: [string, string, (page: Page) => Promise<void>][] = [
  ["list", "Session list (nothing open)", async () => {}],
  ["session", "A session open", (p) => session(p)],
  [
    "session-full",
    "A session, the list hidden",
    async (p) => {
      await session(p);
      await button(p, "hide the list");
      // (The window follows the new size a moment later.)
      await p.waitForTimeout(1200);
    },
  ],
  [
    "overlord",
    "The overlord over a session (Option-O)",
    async (p) => {
      await session(p);
      await p.keyboard.press("Alt+o");
      await shows(p, ".overlord-modal .xterm", "overlord modal after Option-O");
      await hold(p, ".overlord-modal");
      await p.waitForTimeout(300);
    },
  ],
  [
    "overlord-row",
    "The overlord from its row in the list",
    async (p) => {
      await p.locator("a.row.overlord").first().click();
      await p.waitForTimeout(500);
      // (Its modal on this page; its own view on an older one.)
      const modal = await p.locator(".overlord-modal").count();
      await hold(p, modal ? ".overlord-modal" : ".main");
    },
  ],
  [
    "switcher",
    "The switcher (typed: api)",
    async (p) => {
      await session(p);
      await p.keyboard.press("Alt+k");
      await shows(p, ".switch-item", "switcher after Option-K");
      await p.keyboard.type("api");
      await p.waitForTimeout(300);
    },
  ],
  [
    "menu",
    "A session's actions menu",
    async (p) => {
      await session(p);
      await button(p, "session actions");
      await shows(p, "[role=menu]", "menu");
    },
  ],
  [
    "help",
    "Every key and symbol (?)",
    async (p) => {
      await p.locator("body").press("?");
      await shows(p, "[role=dialog]", "help after `?`");
    },
  ],
  [
    "details",
    "The details panel",
    async (p) => {
      await onRow(p);
      await p.keyboard.press("i");
      await shows(p, ".details-panel .card-status", "details panel after `i`");
      await p.waitForTimeout(300);
    },
  ],
  [
    "events",
    "The details panel: event log",
    async (p) => {
      await onRow(p);
      await p.keyboard.press("l");
      await shows(p, ".details-panel .events li", "event log after `l`");
    },
  ],
  [
    "tags",
    "The tags editor (typed: a)",
    async (p) => {
      await onRow(p);
      await p.keyboard.press("#");
      await shows(p, ".details-panel input", "tags editor after `#`");
      await p.keyboard.type("a");
      await shows(p, ".details-panel .tag-choices li", "tag suggestions");
    },
  ],
  [
    "groups",
    "The Groups tab",
    async (p) => {
      await p
        .locator(".side .tabs button", { hasText: "Groups" })
        .first()
        .click({ timeout: QUICK });
      await p.waitForTimeout(300);
    },
  ],
  [
    "form-describe",
    "New session: describe (n)",
    async (p) => {
      await p.locator("body").press("n");
      await dialog(p);
    },
  ],
  [
    "form-manual",
    "New session: manual (N)",
    async (p) => {
      await p.locator("body").press("N");
      await dialog(p);
    },
  ],
  [
    "form-fork",
    "Fork a session",
    async (p) => {
      await session(p, "billing-webhooks");
      const menu = p.getByRole("button", { name: "session actions" });
      if (await menu.isVisible()) {
        await menu.click();
        await p.getByRole("menuitem", { name: /^Fork/ }).click({ timeout: QUICK });
      } else {
        await button(p, /^Fork/);
      }
      await dialog(p);
    },
  ],
  [
    "form-code-folder",
    "Code folder",
    async (p) => {
      await button(p, "Code folder");
      await dialog(p);
    },
  ],
  [
    "form-keys",
    "Keys",
    async (p) => {
      await button(p, "Keys");
      await dialog(p);
    },
  ],
  [
    "form-devices",
    "Devices",
    async (p) => {
      await button(p, /^Devices/);
      await dialog(p);
    },
  ],
];

/** Short flows where feel matters, recorded dark: [id, title, steps]. */
const CLIPS: [string, string, (page: Page) => Promise<void>][] = [
  [
    "keys",
    "Keys only: open a session, type, back to the list, filter, open another",
    async (p) => {
      const key = async (k: string) => {
        await p.keyboard.press(k);
        await p.waitForTimeout(450);
      };
      await key("j");
      await key("j");
      await key("Enter");
      await p.waitForTimeout(700);
      await p.keyboard.type("hello", { delay: 90 });
      await p.waitForTimeout(400);
      await key("Alt+d");
      await key("/");
      await p.keyboard.type("bill", { delay: 120 });
      await p.waitForTimeout(300);
      await key("Enter");
      await p.waitForTimeout(1200);
    },
  ],
  [
    "switch",
    "Switcher, the overlord's modal, the details panel",
    async (p) => {
      await session(p);
      await p.keyboard.press("Alt+k");
      await p.waitForTimeout(400);
      await p.keyboard.type("docs", { delay: 120 });
      await p.waitForTimeout(400);
      await p.keyboard.press("Enter");
      await p.waitForTimeout(1000);
      await p.keyboard.press("Alt+o");
      await p.waitForTimeout(1400);
      await p.keyboard.press("Alt+o");
      await p.waitForTimeout(600);
      await p.keyboard.press("Alt+d");
      await p.waitForTimeout(300);
      await p.keyboard.press("i");
      await p.waitForTimeout(1500);
    },
  ],
];

async function context(browser: Browser, look: Look, video?: string): Promise<BrowserContext> {
  const ctx = await browser.newContext({
    viewport: VIEWPORT,
    colorScheme: look,
    ...(video ? { recordVideo: { dir: video, size: { width: 960, height: 600 } } } : {}),
  });
  // (No step waits for ever: a stuck click is a missing screen, not a hung run.)
  ctx.setDefaultTimeout(15_000);
  return ctx;
}

/** One screen into `file`, in a fresh context; the reason if it can't be reached. */
async function screen(
  browser: Browser,
  look: Look,
  go: (page: Page) => Promise<void>,
  file: string,
): Promise<string | null> {
  const ctx = await context(browser, look);
  const page = await ctx.newPage();
  try {
    await open(page);
    await go(page);
    await page.screenshot({ path: join(stack.shots, file) });
    return null;
  } catch (e) {
    return why(e);
  } finally {
    await ctx.close();
  }
}

function why(e: unknown): string {
  const m = e instanceof Error ? e.message : String(e);
  // Playwright's first line names the step; the call log after it doesn't help here.
  // (Its colour codes: ESC [ … m.)
  const esc = String.fromCharCode(27);
  return (m.split("\n")[0] ?? m)
    .split(esc)
    .map((p, i) => (i ? p.replace(/^\[[0-9;]*m/, "") : p))
    .join("")
    .slice(0, 200);
}

test("the review page's screens and clips", async ({ browser }) => {
  test.setTimeout(20 * 60_000);
  const out = stack.shots;
  const done: Entry[] = [];
  for (const look of LOOKS) {
    for (const [id, title, go] of SCREENS) {
      const file = `web-${id}-${look}.png`;
      // (Once more on a failure: a slow pane shouldn't read as a missing screen.)
      const missing =
        (await screen(browser, look, go, file)) && (await screen(browser, look, go, file));
      done.push(
        missing
          ? { kind: "shot", id, title, look, missing }
          : { kind: "shot", id, title, look, file },
      );
    }
  }
  if (process.env.RLORD_E2E_CLIPS === "1") {
    for (const [id, title, go] of CLIPS) {
      const ctx = await context(browser, "dark", join(out, "video"));
      const page = await ctx.newPage();
      const t0 = Date.now();
      const file = `clip-${id}.webm`;
      let entry: Entry = { kind: "clip", id, title, file };
      try {
        await open(page);
        entry.start = (Date.now() - t0) / 1000;
        await go(page);
      } catch (e) {
        entry = { kind: "clip", id, title, missing: why(e) };
      }
      const video = page.video();
      await ctx.close();
      if (entry.file && video) await video.saveAs(join(out, file));
      await video?.delete();
      done.push(entry);
    }
  }
  writeFileSync(join(out, "review.json"), `${JSON.stringify(done, null, 2)}\n`);
});
