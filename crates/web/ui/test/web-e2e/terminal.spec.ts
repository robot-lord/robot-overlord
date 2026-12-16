// Round 3 of docs/working/web-desktop.md: the pane as a terminal. A plain
// drag selects and the copy key copies; tmux's copy-mode copy and the
// agent's own copy (OSC 52) reach the clipboard, and a clipboard query gets
// no answer; a URL is a link; the page holds the pane's history (handed to
// it on open), the wheel scrolls it (never tmux's copy mode) and find finds
// a line in it; the text size survives a reload; the terminal takes
// rlord's theme.

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { expect, type Page, test } from "@playwright/test";
import { hold, openPage, pngPixel, row, rpc, screenOf, shot, tmuxOf, VIEW } from "./stack";

test.describe.configure({ mode: "serial" });
test.use({ permissions: ["clipboard-read", "clipboard-write"] });

const MAC = process.platform === "darwin";
/** The terminal's copy, find and text-size keys on this system (look.ts `termKey`). */
const COPY = MAC ? "Meta+c" : "Control+Shift+C";
const FIND = MAC ? "Meta+f" : "Control+Shift+F";
const BIGGER = MAC ? "Meta+Equal" : "Control+Equal";
const RESET = MAC ? "Meta+Digit0" : "Control+Digit0";

const SESSION = "api-rate-limits";

function tmux(args: string[]): string {
  return execFileSync(
    process.env.RLORD_E2E_TMUX ?? "tmux",
    ["-L", process.env.RLORD_E2E_SOCKET ?? "", ...args],
    { encoding: "utf8" },
  ).trim();
}

/** Whether this tmux has `get-clipboard` (3.5 and later). */
function hasGetClipboard(): boolean {
  try {
    execFileSync(
      process.env.RLORD_E2E_TMUX ?? "tmux",
      ["-L", process.env.RLORD_E2E_SOCKET ?? "", "show", "-s", "get-clipboard"],
      { stdio: "ignore" },
    );
    return true;
  } catch {
    return false;
  }
}

/** Write `text` to the pane's terminal, as if its agent printed it. */
async function agentPrints(name: string, text: string): Promise<void> {
  const t = await tmuxOf(name);
  writeFileSync(tmux(["display-message", "-p", "-t", `=${t}:`, "#{pane_tty}"]), text);
}

const clipboard = (page: Page): Promise<string> =>
  page.evaluate(() => navigator.clipboard.readText());
const setClipboard = (page: Page, text: string): Promise<void> =>
  page.evaluate((t) => navigator.clipboard.writeText(t), text);

/** Open SESSION, hold its pane, and give its terminal the keyboard. */
async function openSession(page: Page): Promise<void> {
  await openPage(page);
  await row(page, SESSION).click();
  await hold(page);
  await page.locator(`${VIEW} .pane .xterm`).click();
  await expect(page.locator(`${VIEW} .pane .xterm-helper-textarea`)).toBeFocused();
}

/** The pane's terminal, as laid out on the page. */
async function screenBox(page: Page) {
  const box = await page.locator(`${VIEW} .xterm-screen`).boundingBox();
  if (!box) throw new Error("no terminal on screen");
  return box;
}

test("the clipboard: a selection, tmux's copy-mode copy, the agent's own copy", async ({
  page,
}) => {
  const t = await tmuxOf(SESSION);
  await agentPrints(SESSION, "\r\nselect me: rlord-sel-42\r\n");
  await openSession(page);
  // A plain drag selects (the stand-in never asked for the mouse), and
  // the copy key copies it.
  await setClipboard(page, "");
  const b = await screenBox(page);
  await page.mouse.move(b.x + 2, b.y + 2);
  await page.mouse.down();
  await page.mouse.move(b.x + b.width - 2, b.y + b.height - 2, { steps: 8 });
  await page.mouse.up();
  await page.keyboard.press(COPY);
  await expect.poll(() => clipboard(page)).toContain("rlord-sel-42");
  // ...and never reached the agent as Ctrl-C (no ^C echoed).
  expect(screenOf(t)).not.toContain("^C");

  // tmux's copy mode: the line above the cursor, yanked. tmux sends it to
  // its clients (OSC 52); the page that holds the pane writes it.
  await setClipboard(page, "");
  await agentPrints(SESSION, "yank me: rlord-yank-7\r\n");
  const pane = tmux(["display-message", "-p", "-t", `=${t}:`, "#{pane_id}"]);
  tmux(["copy-mode", "-t", pane]);
  tmux(["send-keys", "-t", pane, "-X", "cursor-up"]);
  tmux(["send-keys", "-t", pane, "-X", "select-line"]);
  tmux(["send-keys", "-t", pane, "-X", "copy-selection-and-cancel"]);
  await expect.poll(() => clipboard(page)).toContain("rlord-yank-7");

  // The agent's own copy (OSC 52 in its output).
  await setClipboard(page, "");
  const b64 = Buffer.from("rlord-agent-copy ✓").toString("base64");
  await agentPrints(SESSION, `\x1b]52;c;${b64}\x07`);
  await expect.poll(() => clipboard(page)).toBe("rlord-agent-copy ✓");

  // A query is never answered: nothing comes back to the agent (its tty
  // would echo it), and the clipboard is unchanged.
  await agentPrints(SESSION, "\x1b]52;c;?\x07");
  await page.waitForTimeout(500);
  // (tmux before 3.5 answers a query itself, from its paste buffer: it
  // has no get-clipboard to turn that off, and the page never sees it.)
  if (hasGetClipboard()) expect(screenOf(t)).not.toContain("52;");
  expect(await clipboard(page)).toBe("rlord-agent-copy ✓");
  await shot(page, "term-selection");
});

test("a URL in the pane is a link, opened in a new tab", async ({ page }) => {
  await openSession(page);
  // window.open, recorded instead of opening anything.
  await page.evaluate(() => {
    const w = window as unknown as { opened: unknown[][] };
    w.opened = [];
    window.open = (...a: unknown[]) => {
      w.opened.push(a);
      return null;
    };
  });
  const t = await tmuxOf(SESSION);
  await agentPrints(SESSION, "\r\nsee https://example.com/rlord-e2e for more\r\n");
  await expect.poll(() => screenOf(t)).toContain("rlord-e2e for more");
  // The link's row: the one above the cursor (tmux's numbers; the page
  // holds the pane at its own size, so its rows are the window's).
  const y = Number(tmux(["display-message", "-p", "-t", `=${t}:`, "#{cursor_y}"])) - 1;
  const rows = Number(tmux(["display-message", "-p", "-t", `=${t}:`, "#{window_height}"]));
  const cols = Number(tmux(["display-message", "-p", "-t", `=${t}:`, "#{window_width}"]));
  const b = await screenBox(page);
  const at = { x: b.x + (b.width / cols) * 10.5, y: b.y + (b.height / rows) * (y + 0.5) };
  await page.mouse.move(at.x - 20, at.y);
  await page.mouse.move(at.x, at.y, { steps: 4 });
  await page.waitForTimeout(300);
  await shot(page, "term-link");
  await page.mouse.click(at.x, at.y);
  await expect
    .poll(() => page.evaluate(() => (window as unknown as { opened: unknown[][] }).opened))
    .toEqual([["https://example.com/rlord-e2e", "_blank", "noopener,noreferrer"]]);
});

test("the page holds the history: the wheel scrolls it, find finds in it", async ({ page }) => {
  const t = await tmuxOf(SESSION);
  const lines = Array.from(
    { length: 300 },
    (_, i) => `scroll line ${String(i + 1).padStart(3, "0")}\r\n`,
  ).join("");
  await agentPrints(SESSION, lines);
  await expect.poll(() => screenOf(t)).toContain("scroll line 300");
  await openSession(page);
  const slider = page.locator(`${VIEW} .xterm .scrollbar.vertical .slider`);
  // Opened at the bottom, with history above it.
  const at = async () => (await slider.boundingBox())?.y ?? -1;
  const bottom = await at();
  const b = await screenBox(page);
  await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
  for (let i = 0; i < 5; i++) await page.mouse.wheel(0, -300);
  await expect.poll(at).toBeLessThan(bottom);
  // The wheel scrolled the page's buffer, not tmux's copy mode.
  expect(tmux(["display-message", "-p", "-t", `=${t}:`, "#{pane_in_mode}"])).toBe("0");
  await shot(page, "term-history");

  // Find: an early line, in the history the page was handed on open.
  await page.locator(`${VIEW} .pane .xterm`).click();
  await page.keyboard.press(FIND);
  const bar = page.locator(".find-bar");
  await expect(bar.locator("input")).toBeFocused();
  await page.keyboard.type("scroll line 007");
  await expect(bar.locator(".find-count")).toHaveText("1 of 1");
  await shot(page, "term-find");
  await page.keyboard.type("x");
  await expect(bar.locator(".find-count")).toHaveText("none");
  await page.keyboard.press("Escape");
  await expect(bar).toHaveCount(0);
  await expect(page.locator(`${VIEW} .pane .xterm-helper-textarea`)).toBeFocused();
});

test("the text size is the page's, kept across a reload", async ({ page }) => {
  const t = await tmuxOf(SESSION);
  const width = () => Number(tmux(["display-message", "-p", "-t", `=${t}:`, "#{window_width}"]));
  await openSession(page);
  await page.keyboard.press(RESET);
  await expect.poll(width).toBeGreaterThan(100);
  const before = width();
  await page.keyboard.press(BIGGER);
  // Bigger text, fewer columns: the window follows the page that holds it.
  await expect.poll(width).toBeLessThan(before);
  await expect
    .poll(() => page.evaluate(() => localStorage.getItem("rlord.term")))
    .toContain('"size":14');
  const bigger = width();
  await page.reload();
  await openPage(page, "#/");
  await row(page, SESSION).click();
  // (A new page: the one before still holds the pane for its grace.)
  await hold(page);
  await expect.poll(width).toBe(bigger);
  await page.locator(`${VIEW} .pane .xterm`).click();
  await page.keyboard.press(RESET);
  await expect.poll(width).toBe(before);
});

test("the terminal and the page take rlord's theme, as the TUI draws it", async ({ page }) => {
  const path = process.env.RLORD_E2E_CONFIG ?? "";
  const original = readFileSync(path, "utf8");
  // Each theme's terminal background: the TUI's palette's
  // (`Palette::terminal`, which `term.theme` hands over).
  const themes = [
    { theme: "catppuccin-mocha", bg: "#1e1e2e", page: "#1e1e2e", fg: "#cdd6f4", light: false },
    { theme: "solarized-light", bg: "#fdf6e3", page: "#fdf6e3", fg: "#586e75", light: true },
    // (rlord-dark paints no background: the page's is a shade off the terminal's.)
    { theme: "rlord-dark", bg: "#0d0d10", page: "#121214", fg: "#d0d0d0", light: false },
  ];
  try {
    for (const t of themes) {
      writeFileSync(path, `theme = "${t.theme}"\n${original}`);
      await rpc("config.reload");
      // (The page asks for the theme when it connects: a reload.)
      if (t !== themes[0]) await page.reload();
      await openSession(page);
      // The box around the terminal and the terminal itself: the theme's.
      await expect
        .poll(() =>
          page.locator(`${VIEW} .pane`).evaluate((el) => getComputedStyle(el).backgroundColor),
        )
        .toBe(hexRgb(t.bg));
      const box = await screenBox(page);
      // Bottom right: past any text (the agent's screen is short).
      const png = await page.screenshot({
        clip: { x: box.x + box.width - 40, y: box.y + box.height - 40, width: 20, height: 20 },
      });
      expect(pngPixel(png, 10, 10)).toBe(t.bg);
      // The page around it follows the same theme (`Palette::page`): the
      // list's background, its text, and the browser's own controls.
      const look = await page.locator(".side").evaluate((el) => {
        const s = getComputedStyle(el);
        return {
          bg: s.backgroundColor,
          fg: s.color,
          scheme: getComputedStyle(document.documentElement).colorScheme,
        };
      });
      expect(look.bg).toBe(hexRgb(t.page));
      expect(look.fg).toBe(hexRgb(t.fg));
      expect(look.scheme).toBe(t.light ? "light" : "dark");
      await shot(page, `term-theme-${t.theme}`);
    }
  } finally {
    writeFileSync(path, original);
    await rpc("config.reload");
  }
});

/** `#rrggbb` as getComputedStyle writes it. */
function hexRgb(hex: string): string {
  const n = Number.parseInt(hex.slice(1), 16);
  return `rgb(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255})`;
}
