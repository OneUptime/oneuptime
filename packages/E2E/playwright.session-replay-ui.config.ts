import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * SESSION_REPLAY_FIXTURE_PORT moves the fixture's page off 4212, and
 * SESSION_REPLAY_ASSET_PORT its recorded site - the second origin a replay
 * loads its assets from (SessionReplay/README.md) - off 4215. The server
 * reads both, and is handed them as read here
 * (Tests/Ops/E2EConfigsReadTheirFixturePorts.test.js).
 */
const port: string = process.env["SESSION_REPLAY_FIXTURE_PORT"] || "4212";
const assetPort: string = process.env["SESSION_REPLAY_ASSET_PORT"] || "4215";

export default defineConfig({
  testDir: "./SessionReplay",
  testMatch: "*.spec.ts",
  timeout: 60000,
  expect: { timeout: 10000 },
  workers: 1,
  fullyParallel: false,
  retries: 0,
  reporter: "list",
  outputDir: "../../output/playwright/session-replay-ui/test-results",
  use: {
    ...devices["Desktop Chrome"],
    viewport: { width: 1600, height: 1100 },
    baseURL: `http://127.0.0.1:${port}`,
    actionTimeout: 15000,
    navigationTimeout: 30000,
    timezoneId: "UTC",
    locale: "en-GB",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  webServer: {
    command: "node SessionReplay/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}`,
    env: {
      SESSION_REPLAY_FIXTURE_PORT: port,
      SESSION_REPLAY_ASSET_PORT: assetPort,
    },
    reuseExistingServer: false,
    timeout: 300000,
  },
});
