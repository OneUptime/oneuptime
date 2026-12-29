import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * A network drawn on the world map (issue #22003) in a real browser, with no
 * backend: NetworkMap/Fixture/server.js bundles the actual Network Map page
 * and a dashboard with the Network Map widget with the app's esbuild config,
 * Tailwind, theme and font. What only a browser can show is checked here: the
 * colors both draw the same sites in, what a marker says on hover, the legend
 * and what its (i) explains, the site cards - at a laptop's and a phone's
 * width, in the dark theme, in German and in Persian.
 *
 * The fixture server's port. Another checkout's run on the default port is
 * reused outside CI, so a second run picks a port of its own:
 * NETWORK_MAP_FIXTURE_PORT=4824 CI=1 npm run test-network-map-ui.
 */
const port: string = process.env["NETWORK_MAP_FIXTURE_PORT"] || "4823";

export default defineConfig({
  testDir: "./NetworkMap",
  testMatch: "*.spec.ts",
  fullyParallel: false,
  workers: 1,
  timeout: 120000,
  expect: { timeout: 20000 },
  retries: 0,
  reporter: [["list"]],
  outputDir: "../../output/playwright/network-map-ui/test-results",
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    locale: "en-GB",
    timezoneId: "UTC",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  projects: [
    {
      name: "desktop",
      use: {
        ...devices["Desktop Chrome"],
        viewport: { width: 1280, height: 900 },
      },
    },
    {
      name: "phone",
      use: {
        ...devices["Desktop Chrome"],
        viewport: { width: 390, height: 844 },
        isMobile: true,
        hasTouch: true,
        deviceScaleFactor: 2,
      },
    },
  ],
  webServer: {
    command: "node NetworkMap/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}`,
    timeout: 300000,
    reuseExistingServer: !process.env["CI"],
  },
});
