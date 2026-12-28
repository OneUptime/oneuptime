import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * LABEL_RULE_FIXTURE_PORT moves the fixture off 4207: the server and this
 * config alike (Tests/Ops/E2EConfigsReadTheirFixturePorts.test.js).
 */
const port: string = process.env["LABEL_RULE_FIXTURE_PORT"] || "4207";

export default defineConfig({
  testDir: "./LabelRules",
  testMatch: "BrowserFixture.spec.ts",
  timeout: 90000,
  expect: { timeout: 15000 },
  workers: 1,
  fullyParallel: false,
  retries: 0,
  reporter: "list",
  outputDir:
    "../../output/playwright/label-rule-import-export/fixture-test-results",
  use: {
    // One zone whatever the machine's (Tests/Ops/E2EConfigsPinTheirZone.test.js).
    timezoneId: "UTC",
    locale: "en-US",
    ...devices["Desktop Chrome"],
    viewport: { width: 1600, height: 1100 },
    baseURL: `http://127.0.0.1:${port}`,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  webServer: {
    command: "node LabelRules/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}`,
    reuseExistingServer: !process.env["CI"],
    timeout: 300000,
  },
});
