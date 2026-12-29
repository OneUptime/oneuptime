import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * A product's Slack page and its notification rules - the cards that say
 * what each rule does and the form that makes one step by step - in real
 * Chromium, with no backend: ChatRules/Fixture/server.js bundles the
 * production Incidents and Monitors pages with the app's esbuild config,
 * Tailwind, theme and font, over in-memory records whose creates and updates
 * it records. What jsdom cannot show is checked here: how much of a
 * description a rule's messages show, folded at the end of its step, on a
 * desktop and a phone, light and dark, and in German, Japanese and Persian.
 */
const port: string = process.env["CHAT_RULES_FIXTURE_PORT"] || "4923";

export default defineConfig({
  testDir: "./ChatRules",
  testMatch: ["ChatRules.spec.ts"],
  fullyParallel: false,
  workers: 1,
  timeout: 90000,
  expect: { timeout: 15000 },
  retries: 0,
  reporter: [["list"]],
  outputDir: "../../output/playwright/chat-rules-ui/test-results",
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
    command: "node ChatRules/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}`,
    timeout: 300000,
    reuseExistingServer: false,
  },
});
