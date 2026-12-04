// The desktop page in a real browser (`cargo xtask web e2e`, which starts
// a demo rlord with stand-in agents and names it in RLORD_E2E_URL and
// friends; see xtask/src/web_e2e.rs). Chromium, headless; one demo, so
// the files run one at a time.
import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: "test/web-e2e",
  testMatch: "*.spec.ts",
  fullyParallel: false,
  workers: 1,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  reporter: [["list"]],
  outputDir: "../../../target/web-e2e/results",
  use: {
    ...devices["Desktop Chrome"],
    viewport: { width: 1440, height: 900 },
    // rlord's default theme follows the appearance: dark, as earlier
    // rounds' screenshots were (term-shots.spec.ts shoots a light one too).
    colorScheme: "dark",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  projects: [{ name: "chromium", use: { browserName: "chromium" } }],
});
