import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * EXCEPTION_DETAIL_FIXTURE_PORT moves the fixture off 4221: the server and
 * this config alike (Tests/Ops/E2EConfigsReadTheirFixturePorts.test.js).
 */
const port: string = process.env["EXCEPTION_DETAIL_FIXTURE_PORT"] || "4221";

export default defineConfig({
  testDir: "./ExceptionDetail",
  testMatch: "*.spec.ts",
  fullyParallel: false,
  workers: 1,
  timeout: 120000,
  expect: { timeout: 15000 },
  retries: 0,
  reporter: [["list"]],
  outputDir: "../../output/playwright/exception-detail-ui/test-results",
  projects: [
    {
      name: "chromium",
      use: {
        ...devices["Desktop Chrome"],
        viewport: { width: 1440, height: 1000 },
      },
    },
  ],
  use: {
    // One zone whatever the machine's (Tests/Ops/E2EConfigsPinTheirZone.test.js).
    timezoneId: "UTC",
    baseURL: `http://127.0.0.1:${port}`,
    locale: "en-GB",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  webServer: {
    command: "node ExceptionDetail/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}`,
    timeout: 300000,
    reuseExistingServer: !process.env["CI"],
  },
});
