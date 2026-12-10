// The Mac app's remote page in a real browser (`cargo xtask app test-e2e`,
// which starts the loopback host, a paired `rlord-device bridge` that
// takes only this page's origin, and the page's dev build, and names them
// in RLORD_MAC_URL and RLORD_STACK_CONTROL; see xtask/src/app_dev.rs).
// Chromium, headless, one page on one bridge: one file at a time.
import { defineConfig, devices } from "@playwright/test";

export default defineConfig({
  testDir: "test/mac-e2e",
  fullyParallel: false,
  workers: 1,
  retries: 0,
  timeout: 90_000,
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  outputDir: "../../../target/web-e2e/mac-results",
  use: {
    ...devices["Desktop Chrome"],
    viewport: { width: 1440, height: 900 },
    colorScheme: "dark",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  projects: [{ name: "mac-remote", use: { browserName: "chromium" } }],
});
