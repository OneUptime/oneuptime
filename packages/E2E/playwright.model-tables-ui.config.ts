import { defineConfig, devices } from "@playwright/test";
import path from "path";

/*
 * Tables (ModelTable -> BaseModelTable -> Table) in real Chromium, with no
 * backend: ModelTables/Fixture/server.js bundles real Dashboard list pages
 * and a gallery of every kind of column with the app's esbuild config,
 * Tailwind, theme and font. What jsdom cannot show is checked here: a header
 * row of one line, rows of 48px, a long value cut short inside its column,
 * a row's name using the room a table that fits has, the Actions column in
 * sight when the rows scroll sideways, a header that sticks while a long
 * page scrolls, a row that opens its record, the phone's cards and the dark
 * theme as drawn - and, in CardHeaders.spec.ts, where every card header
 * shape puts its description under its title, in RowActions.spec.ts,
 * what each row's ⋯ menu offers and does on the incidents, alerts, monitors
 * and runbooks lists, in LiveLists.spec.ts, that the incidents and alerts
 * lists keep themselves current as the server announces changes, in
 * ColumnResize.spec.ts, a column's edge dragged, double-clicked, keyed,
 * reset, on a tablet and right to left, in CardsBulkLine.spec.ts, a
 * phone's Bulk Actions in the band over a table's cards, in
 * DataObservabilityLists.spec.ts, Data Observability's Checks and
 * Reconciliations lists at 1280px and 1100px beside the side menu, in
 * English and German, nothing under their sticky Run Now column, in
 * HelpDialog.spec.ts, the help a list opens from More options: In short
 * over its topics, the keyboard, a phone, both themes' contrast and a
 * right-to-left page, in StatesForLabels.spec.ts, alert states that are
 * for one label alone: the settings page that says so, and Change State on
 * the alerts list, and in RecordCreator.spec.ts, who created each row and
 * when: two columns switched on in the picker, their order, and the filter
 * that finds what someone, or something, created.
 */
const port: string = process.env["MODEL_TABLES_FIXTURE_PORT"] || "4319";

/*
 * App Test runs this suite in halves, one per Dashboard Offline UI group:
 * the group's matrix sets MODEL_TABLES_SHARD to "1/2" or "2/2". #5485 grew
 * it to 176 tests, about 12 minutes on 14.0.100's first gate run, past what
 * was left of its group's 28. Its tests are independent - each opens its
 * own page - so it is split by test rather than by file (fullyParallel):
 * by file, ModelTables.spec.ts (97 of the 176) put 154 in one half. Each
 * half is one worker as before. Unset, the whole suite runs, in file
 * order, as it always has.
 */
const SHARD_PATTERN: RegExp = /^(\d+)\/(\d+)$/;
const shardMatch: RegExpExecArray | null = SHARD_PATTERN.exec(
  process.env["MODEL_TABLES_SHARD"] || "",
);
const shard: { current: number; total: number } | null = shardMatch
  ? { current: Number(shardMatch[1]), total: Number(shardMatch[2]) }
  : null;

export default defineConfig({
  testDir: "./ModelTables",
  shard: shard,
  testMatch: [
    "ModelTables.spec.ts",
    "CardHeaders.spec.ts",
    "RowActions.spec.ts",
    "LiveLists.spec.ts",
    "ColumnResize.spec.ts",
    "CardsBulkLine.spec.ts",
    "DataObservabilityLists.spec.ts",
    "HelpDialog.spec.ts",
    "RecordCreator.spec.ts",
    "StatesForLabels.spec.ts",
  ],
  // By test when halved, as Event Overview is: its tests are independent.
  fullyParallel: shard !== null,
  workers: 1,
  timeout: 90000,
  expect: { timeout: 15000 },
  retries: 0,
  reporter: [["list"]],
  outputDir: "../../output/playwright/model-tables-ui/test-results",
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
    locale: "en-US",
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  webServer: {
    command: "node ModelTables/Fixture/server.js",
    cwd: path.resolve(__dirname),
    url: `http://127.0.0.1:${port}/dashboard/10000000-0000-4000-8000-000000000001/incidents`,
    timeout: 300000,
    reuseExistingServer: false,
  },
});
