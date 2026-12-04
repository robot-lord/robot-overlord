// Screenshots of a pane as a terminal (round 3 of
// docs/working/web-desktop.md): a session with a long history, the same
// after the wheel goes up, and the pane in two of rlord's themes. Asserts
// nothing round 3 added, so the same file shoots the page before it (the
// "before" screenshots: the wheel there is tmux's copy mode).

import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { test } from "@playwright/test";
import { hold, openPage, row, rpc, shot, tmuxOf } from "./stack";

test.describe.configure({ mode: "serial" });

/** Write `text` to the pane's terminal, as if its agent printed it. */
async function agentPrints(name: string, text: string): Promise<void> {
  const t = await tmuxOf(name);
  const tmux = process.env.RLORD_E2E_TMUX ?? "tmux";
  const sock = process.env.RLORD_E2E_SOCKET ?? "";
  const tty = execFileSync(
    tmux,
    ["-L", sock, "display-message", "-p", "-t", `=${t}:`, "#{pane_tty}"],
    {
      encoding: "utf8",
    },
  ).trim();
  writeFileSync(tty, text);
}

/** rlord's `theme` set to `theme` (a top-level key: before every table). */
async function withTheme(theme: string | null): Promise<void> {
  const path = process.env.RLORD_E2E_CONFIG ?? "";
  const text = readFileSync(path, "utf8").replace(/^theme = .*\n/m, "");
  writeFileSync(path, theme ? `theme = "${theme}"\n${text}` : text);
  await rpc("config.reload");
}

const SESSION = "docs-navigation";

test("a pane as a terminal: history, the wheel, themes", async ({ page }) => {
  const lines = Array.from(
    { length: 160 },
    (_, i) => `history line ${String(i + 1).padStart(3, "0")}: what scrolled off the top\r\n`,
  );
  lines.splice(80, 0, "see https://example.com/rlord-e2e for the page's link\r\n");
  await agentPrints(SESSION, lines.join(""));
  await openPage(page);
  await row(page, SESSION).click();
  await hold(page);
  await page.waitForTimeout(500);
  await shot(page, "term-session");
  // The wheel, up, over the pane.
  const box = await page.locator(".main .pane").boundingBox();
  if (box) await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  for (let i = 0; i < 6; i++) {
    await page.mouse.wheel(0, -400);
    await page.waitForTimeout(80);
  }
  await page.waitForTimeout(400);
  await shot(page, "term-wheel");
  // rlord's own theme follows the browser's appearance (a light one here).
  await page.emulateMedia({ colorScheme: "light" });
  await page.reload();
  await openPage(page, "#/");
  await row(page, SESSION).click();
  await hold(page);
  await page.waitForTimeout(500);
  await shot(page, "term-theme-rlord-light");
  await page.emulateMedia({ colorScheme: "dark" });
  for (const theme of ["catppuccin-mocha", "solarized-light"]) {
    await withTheme(theme);
    await page.reload();
    await openPage(page, "#/");
    await row(page, SESSION).click();
    await hold(page);
    await page.waitForTimeout(500);
    await shot(page, `term-theme-${theme}`);
  }
  await withTheme(null);
});
