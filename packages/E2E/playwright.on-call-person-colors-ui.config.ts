import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * The colours the on-call screens draw people in (#13789), in real
 * Chromium, with no backend: OnCallPersonColors/Fixture/server.js bundles a
 * schedule's Layers page, its Overview and the Schedule Timeline with the
 * app's esbuild config, Tailwind, theme and font, over an in-memory project
 * whose rotation of five the old rule drew four of in one green. What jsdom
 * cannot show is checked here: the colours the browser paints on the layer
 * card's avatars, the Final Schedule's calendar blocks and legend, and the
 * timeline's bars and legend - distinct, the same for a person everywhere on
 * a page, and readable - in the light and the dark theme; how much of each
 * person's name a block of that calendar shows (#16338), in a week, a month
 * and a phone's day and week, read either way; and that the same pages, with
 * the schedule's Overrides page, say what each override changes (#16273), on
 * a wide screen and on a phone.
 */
const port: string =
  process.env["ON_CALL_PERSON_COLORS_FIXTURE_PORT"] || "4789";

export default defineConfig({
  testDir: "./OnCallPersonColors",
  testMatch: [
    "OnCallPersonColors.spec.ts",
    "OnCallCalendarNames.spec.ts",
    "ScheduleOverrides.spec.ts",
  ],
  fullyParallel: false,
  workers: 1,
  timeout: 90000,
  expect: { timeout: 15000 },
  retries: 0,
  reporter: [["list"]],
  outputDir: "../../output/playwright/on-call-person-colors-ui/test-results",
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
    timezoneId: "UTC",
    locale: "en-GB",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  webServer: {
    command: "node OnCallPersonColors/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}`,
    timeout: 300000,
    reuseExistingServer: false,
  },
});
