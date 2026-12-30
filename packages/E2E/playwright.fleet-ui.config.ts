import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * Inventory > Fleet in real Chromium, with no backend:
 * Fleet/Fixture/server.js bundles the production Inventory layout, side menu
 * and Fleet page with the app's esbuild config, Tailwind, theme and font,
 * over in-memory records. What jsdom cannot show is checked here: 3,000
 * agents counted, searched and paged, what is down on the first page, the
 * address that keeps the filters through a reload, a laptop's and a phone's
 * width, dark mode, German and Persian.
 */
const port: string = process.env["FLEET_FIXTURE_PORT"] || "4883";

export default defineConfig({
  testDir: "./Fleet",
  testMatch: ["Fleet.spec.ts"],
  fullyParallel: false,
  workers: 1,
  timeout: 90000,
  expect: { timeout: 15000 },
  retries: 0,
  reporter: [["list"]],
  outputDir: "../../output/playwright/fleet-ui/test-results",
  // A project's `use` wins over the top-level one, so the viewport goes here.
  projects: [
    {
      name: "chromium",
      use: {
        ...devices["Desktop Chrome"],
        viewport: { width: 1280, height: 900 },
      },
    },
  ],
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    timezoneId: "Europe/London",
    locale: "en-GB",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  webServer: {
    command: "node Fleet/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}`,
    timeout: 300000,
    reuseExistingServer: false,
  },
});
