// What `cargo xtask web e2e` hands the tests (xtask/src/web_e2e.rs): the
// page's URL, the demo's tmux socket and daemon, and where screenshots go.
// Helpers to look behind the page: the daemon's JSON lines, the agent's
// screen in tmux.

import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import { inflateSync } from "node:zlib";
import { expect, type Page } from "@playwright/test";

function env(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set: run these with \`cargo xtask web e2e\``);
  return v;
}

export const stack = {
  get url(): string {
    return env("RLORD_E2E_URL");
  },
  get shots(): string {
    return env("RLORD_E2E_SHOTS");
  },
};

/** One call to the demo daemon (its socket's JSON lines). */
export function rpc<T = unknown>(method: string, params: object = {}): Promise<T> {
  return new Promise((resolve, reject) => {
    const s = connect(env("RLORD_E2E_DAEMON"));
    let buf = "";
    s.on("connect", () => s.write(`${JSON.stringify({ id: 1, method, params })}\n`));
    s.on("data", (d) => {
      buf += d.toString();
      const nl = buf.indexOf("\n");
      if (nl < 0) return;
      s.end();
      const r = JSON.parse(buf.slice(0, nl)) as { result?: T; error?: unknown };
      if (r.error !== undefined) reject(new Error(`${method}: ${JSON.stringify(r.error)}`));
      else resolve(r.result as T);
    });
    s.on("error", reject);
  });
}

/** A session's tmux session name, by its rlord name. */
export async function tmuxOf(name: string): Promise<string> {
  const s = await rpc<{ tmux_session: string | null }>("session.get", { ref: name });
  if (!s.tmux_session) throw new Error(`${name} isn't running`);
  return s.tmux_session;
}

/** What the agent's pane shows now (the demo's own tmux server). */
export function screenOf(tmuxSession: string): string {
  return execFileSync(
    env("RLORD_E2E_TMUX"),
    ["-L", env("RLORD_E2E_SOCKET"), "capture-pane", "-p", "-t", `=${tmuxSession}:`],
    { encoding: "utf8" },
  );
}

/** Wait until the agent's pane shows `text`. */
export async function paneShows(name: string, text: string): Promise<void> {
  const t = await tmuxOf(name);
  await expect.poll(() => screenOf(t), { timeout: 10_000 }).toContain(text);
}

function tmux(args: string[]): string {
  return execFileSync(
    process.env.RLORD_E2E_TMUX ?? "tmux",
    ["-L", process.env.RLORD_E2E_SOCKET ?? "", ...args],
    { encoding: "utf8" },
  ).trim();
}

/** Session `name` blocked on a permission prompt (as its agent's hook says), or back to its turn being over (as the demo has it). */
export async function waits(name: string, on: boolean): Promise<void> {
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

/** The demo's config.toml as it was before a test changed it. */
let original: string | null = null;

/** Add `extra` to the demo's config.toml and have the daemon read it again. */
export async function withConfig(extra: string): Promise<void> {
  const path = env("RLORD_E2E_CONFIG");
  original ??= readFileSync(path, "utf8");
  writeFileSync(path, `${original}\n${extra}\n`);
  await rpc("config.reload");
}

/** Put the demo's config.toml back. */
export async function restoreConfig(): Promise<void> {
  if (original === null) return;
  writeFileSync(env("RLORD_E2E_CONFIG"), original);
  original = null;
  await rpc("config.reload");
}

/** Open the page and wait for the list. */
export async function openPage(page: Page, hash = "#/"): Promise<void> {
  // The token rides in the fragment; the page keeps it and takes it out.
  // RLORD_E2E_THROTTLE=4: the page's CPU that many times slower (CI is
  // slower than a Mac; races between the page's steps show up).
  const rate = Number(process.env.RLORD_E2E_THROTTLE ?? 0);
  if (rate > 1) {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setCPUThrottlingRate", { rate });
  }
  await page.goto(stack.url);
  await expect(page.locator(".conn")).toHaveText("connected");
  await expect(page.locator(".rows a.row").first()).toBeVisible();
  // The keys come from the daemon just after the page connects.
  await expect(page.locator("html[data-keys=on]")).toHaveCount(1);
  if (hash !== "#/") await page.evaluate((h) => (location.hash = h), hash);
}

/** A screenshot into the shots folder: `<name>-<width>x<height>.png`. */
export async function shot(page: Page, name: string): Promise<void> {
  const vp = page.viewportSize();
  const dir = stack.shots;
  mkdirSync(dir, { recursive: true });
  await page.screenshot({ path: join(dir, `${name}-${vp?.width}x${vp?.height}.png`) });
}

/** The row in the list for session `name`. */
export function row(page: Page, name: string) {
  return page.locator(".rows a.row", { has: page.locator(".name", { hasText: name }) });
}

/** The open session's view (under the overlord's modal, when that is open). */
export const VIEW = ".main > .view";
/** The overlord's modal over the page. */
export const MODAL = ".overlord-modal";

/** The pane in `where` is live (its link is open: no note over it). */
export async function paneOpen(page: Page, where = VIEW): Promise<void> {
  await expect(page.locator(`${where} .pane .xterm`)).toBeVisible();
  await expect(page.locator(`${where} .pane-note`)).toHaveCount(0);
}

/** Hold the pane in `where` (take it over if another page of an earlier test still does). */
export async function hold(page: Page, where = VIEW): Promise<void> {
  await paneOpen(page, where);
  const take = page.locator(`${where} .control-bar button`, { hasText: "Take over" });
  // (The control bar shows once the pane's control is known.)
  await page.waitForTimeout(300);
  if (await take.isVisible()) {
    await take.click();
    await expect(page.locator(`${where} .control-bar`)).toHaveCount(0);
  }
}

/**
 * The colour (`#rrggbb`) at `x`, `y` of a PNG screenshot (8-bit RGB or
 * RGBA, not interlaced: what Chromium writes).
 */
export function pngPixel(png: Buffer, x: number, y: number): string {
  let at = 8;
  let width = 0;
  let channels = 0;
  const idat: Buffer[] = [];
  while (at < png.length) {
    const len = png.readUInt32BE(at);
    const type = png.toString("latin1", at + 4, at + 8);
    const data = png.subarray(at + 8, at + 8 + len);
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      const color = data[9];
      if (data[8] !== 8 || data[12] !== 0) throw new Error("not an 8-bit, plain PNG");
      channels = color === 6 ? 4 : color === 2 ? 3 : 0;
      if (!channels) throw new Error(`PNG colour type ${color}`);
    } else if (type === "IDAT") idat.push(data);
    at += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  let prev = Buffer.alloc(stride);
  let line = Buffer.alloc(stride);
  for (let r = 0; r <= y; r++) {
    const off = r * (stride + 1);
    const filter = raw[off] ?? 0;
    line = Buffer.alloc(stride);
    for (let i = 0; i < stride; i++) {
      const v = raw[off + 1 + i] ?? 0;
      const a = i >= channels ? (line[i - channels] ?? 0) : 0;
      const b = prev[i] ?? 0;
      const c = i >= channels ? (prev[i - channels] ?? 0) : 0;
      let add = 0;
      if (filter === 1) add = a;
      else if (filter === 2) add = b;
      else if (filter === 3) add = (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        add = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      line[i] = (v + add) & 0xff;
    }
    prev = line;
  }
  const px = line.subarray(x * channels, x * channels + 3);
  return `#${[...px].map((n) => n.toString(16).padStart(2, "0")).join("")}`;
}
