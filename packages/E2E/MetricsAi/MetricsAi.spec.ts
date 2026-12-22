import { expect, Locator, Page, test, TestInfo } from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import {
  SEND_THROUGH_COLLECTOR_DOCS_PATH,
  SPAN_METRICS_COLLECTOR_STEP,
  SPAN_METRICS_DOCS_PATH,
} from "Common/Utils/Metrics/SpanMetricsCollectorStep";
import { FrameBox, boxesInOneFrame } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import {
  listDropdownOptions,
  shownDropdownPlaceholderOf,
} from "../SuiteHelpers/Dropdowns";

/*
 * Metrics' AI tab - Metrics → AI → Insights, a finding's page with Fix with
 * AI, Logs and Settings - against the offline fixture (Fixture/Fixture.js
 * and Fixture/MetricFindings.js): the pages are production components; only
 * the data boundary is synthetic. OneUptime has found five problems in the
 * project's metrics: checkout's request counter records its users' ids (no
 * fix yet), checkout's request duration histogram puts nearly all its
 * values in its smallest bucket (a pull request OneUptime opened on its
 * own), worker's metric names carry job ids, payments sends traces but no
 * metrics, and search sends its runtime's metrics but none for the HTTP
 * requests and messages it handles. The last two offer, beside Fix with
 * AI, the collector's span metrics step that changes no code.
 *
 * Each test asserts what the page drew - on a laptop (1280) and on a phone
 * (390), in light and dark - with no sideways scroll on the phone.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-10-24T12:00:00.000Z");
// The whole clock hour before the look: what every finding was read in.
const WINDOW_START: string = "2026-10-24T11:00:00.000Z";
const WINDOW_END: string = "2026-10-24T12:00:00.000Z";
const METRICS: string = `/dashboard/${PROJECT_ID}/metrics`;
const AI: string = `${METRICS}/ai`;
const CARDINALITY_INSIGHT: string = "52310000-0000-4000-8000-0000000000e1";
const BUCKETS_INSIGHT: string = "52310000-0000-4000-8000-0000000000e2";
const NAMES_INSIGHT: string = "52310000-0000-4000-8000-0000000000e3";
const MISSING_INSIGHT: string = "52310000-0000-4000-8000-0000000000e4";
const REQUESTS_INSIGHT: string = "52310000-0000-4000-8000-0000000000e5";
const CHECKOUT_SERVICE: string = "52310000-0000-4000-8000-0000000000a1";
const WORKER_SERVICE: string = "52310000-0000-4000-8000-0000000000a2";
const PAYMENTS_SERVICE: string = "52310000-0000-4000-8000-0000000000a3";
const SEARCH_SERVICE: string = "52310000-0000-4000-8000-0000000000a4";
const PLATFORM_REPOSITORY: string = "52310000-0000-4000-8000-0000000000b2";
const STARTED_TASK: string = "52310000-0000-4000-8000-0000000000f3";
const RUNNING_TASK: string = "52310000-0000-4000-8000-0000000000f4";

const CARDINALITY_TITLE: string =
  "http.server.request.count in checkout records 12,000 different user.id values an hour";
const BUCKETS_TITLE: string =
  "http.server.duration in checkout puts 95% of its values in its smallest bucket";
const NAMES_TITLE: string =
  "worker sends 1,234 metrics named like job.{id}.duration";
const MISSING_TITLE: string = "payments sends traces but no metrics";
const REQUESTS_TITLE: string =
  "search sends no metrics for the HTTP requests and messages it handles";

const INSIGHTS_SWITCH_TITLE: string =
  "Find metric problems and missing metrics";
const FIX_SWITCH_TITLE: string =
  "Improve metrics and add missing ones with pull requests";

// ?names=long: the names a large estate gives its services and metrics.
const LONG_CHECKOUT_SERVICE: string =
  "storefront-checkout-service-eu-west-1-production";
const LONG_PAYMENTS_SERVICE: string =
  "storefront-payments-gateway-eu-west-1-production";
const LONG_METRIC: string =
  "com.example.storefront.checkout.http.server.request.count.by.tenant";
const LONG_ATTRIBUTE: string = "app.storefront.customer.account.identifier";
const LONG_OPERATION: string =
  "POST /api/v2/storefront/payments/{paymentId}/authorizations/{authorizationId}/capture";
const LONG_SEARCH_SERVICE: string =
  "storefront-catalog-search-api-eu-west-1-production";
const LONG_REQUEST: string =
  "GET /api/v2/storefront/catalog/search/{tenantId}/products/suggestions";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/metrics-ai-ui",
);

interface FixtureState {
  apiRequests: Array<{
    method: string;
    url: string;
    body: Record<string, unknown>;
  }>;
  fixRequests: Array<Record<string, unknown>>;
  switchSaves: Array<Record<string, unknown>>;
}

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });
  page.on("console", (message: { type: () => string; text: () => string }) => {
    // React's DOM nesting warnings arrive as console errors.
    if (
      message.type() === "error" &&
      message.text().includes("validateDOMNesting")
    ) {
      errors.push(message.text());
    }
  });
  await page.clock.setFixedTime(NOW);
});

test.afterEach(({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
});

function isPhone(testInfo: TestInfo): boolean {
  return testInfo.project.name === "phone";
}

async function screenshot(
  page: Page,
  testInfo: TestInfo,
  name: string,
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(
      SCREENSHOTS,
      `ai-${name}-${testInfo.project.name}-synthetic.png`,
    ),
    fullPage: true,
    animations: "disabled",
  });
}

async function fixture(page: Page): Promise<FixtureState> {
  return page.evaluate((): FixtureState => {
    return JSON.parse(
      JSON.stringify(
        (window as unknown as { __metricsAiFixture: FixtureState })
          .__metricsAiFixture,
      ),
    ) as FixtureState;
  });
}

// Every check of a page, in light and then in dark.
async function inBothThemes(
  page: Page,
  address: string,
  check: (theme: "light" | "dark") => Promise<void>,
): Promise<void> {
  for (const theme of ["light", "dark"] as const) {
    const separator: string = address.includes("?") ? "&" : "?";
    await page.goto(
      theme === "dark" ? `${address}${separator}theme=dark` : address,
    );
    await check(theme);
  }
}

function tabsOf(page: Page): Locator {
  return page.locator("nav").filter({ hasText: "Setup Guide" }).first();
}

/*
 * Metrics' tabs with AI lit, and the AI section's side menu: its own pages,
 * the one shown marked (on a phone, named in the menu's summary).
 */
async function expectAiSection(
  page: Page,
  testInfo: TestInfo,
  current: "Insights" | "Activity" | "Settings",
): Promise<void> {
  const tabs: Locator = tabsOf(page);

  await expect(tabs.getByRole("link", { name: "AI", exact: true })).toHaveClass(
    /bg-indigo-50/,
  );
  await expect(
    tabs.getByRole("link", { name: "Insights", exact: true }),
  ).not.toHaveClass(/bg-indigo-50/);

  if (isPhone(testInfo)) {
    await expect(page.getByTestId("mobile-sidemenu-toggle")).toContainText(
      current,
    );
    return;
  }

  const menu: Locator = page.getByRole("navigation", {
    name: "Pages in this section",
  });

  for (const item of ["Insights", "Activity", "Settings"]) {
    await expect(menu.getByRole("link", { name: item })).toBeVisible();
  }

  await expect(menu.getByRole("link", { name: current })).toHaveClass(
    /bg-indigo-50/,
  );
}

// The address a click took the page to, and its query.
function openedAddress(page: Page): URL {
  return new URL(page.url());
}

test.describe("Metrics → AI tab", () => {
  test("sits between Insights and PromQL, and opens on what OneUptime found", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/settings`);

    const tabs: Locator = tabsOf(page);

    await expect(tabs).toBeVisible({ timeout: 60000 });
    // PromQL follows the everyday views since #9133 (MetricsNavTabs).
    await expect(tabs.getByRole("link")).toHaveText([
      "Viewer",
      "Insights",
      "AI",
      "PromQL",
      "Setup Guide",
      "Settings",
    ]);

    await tabs.getByRole("link", { name: "AI", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`/metrics/ai/insights$`));
    await expect(page.getByText(CARDINALITY_TITLE)).toBeVisible();
    await expectAiSection(page, testInfo, "Insights");

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }
  });
});

test.describe("Metrics → AI → Settings", () => {
  test("the switches on by default and opt-in for pull requests, what pull requests need, and the rules folded under More settings", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/settings?aiRules=two&fix=on`,
      async (theme: "light" | "dark"): Promise<void> => {
        const switches: Locator = page.getByTestId("telemetry-ai-switches");

        await expect(switches).toBeVisible({ timeout: 60000 });
        await expect(switches).toContainText(INSIGHTS_SWITCH_TITLE);
        await expect(switches).toContainText(
          "Every hour OneUptime looks for metrics to improve and metrics that are missing, and files them in Insights. Changes no code.",
        );
        await expect(switches).toContainText(FIX_SWITCH_TITLE);
        await expect(switches).toContainText(
          "OneUptime AI opens pull requests to improve metrics and add missing ones. Nothing is merged automatically.",
        );
        await expect(switches).toContainText(
          "Needs a repository connected in Code.",
        );
        await expect(
          page.getByRole("switch", { name: INSIGHTS_SWITCH_TITLE }),
        ).toHaveAttribute("aria-checked", "true");
        await expect(
          page.getByRole("switch", { name: FIX_SWITCH_TITLE }),
        ).toHaveAttribute("aria-checked", "true");

        // What the switch leads to sits under it, inside its card.
        const ready: Locator = switches.getByTestId(
          "telemetry-ai-readiness-ready",
        );

        await expect(ready).toContainText(
          "OneUptime AI can open pull requests in 2 connected repositories.",
        );
        await expect(ready).toContainText(
          "It opens at most 5 on its own each day (UTC): 1 so far today.",
        );

        // Enable AI is on: no notice above the page.
        await expect(page.getByTestId("project-ai-off-notice")).toHaveCount(0);

        const advanced: Locator = page.getByTestId(
          "telemetry-ai-advanced-section",
        );

        await expect(advanced).toContainText("AI rules");
        await expectAiSection(page, testInfo, "Settings");

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `settings-${theme}`);

        // Opened, the rules: when each looks into a problem, and how it fixes it.
        await advanced.getByRole("button", { name: /More settings/ }).click();

        await expect(page.getByText("Checkout services")).toBeVisible();
        await expect(
          page.getByText("If still found after 60 minutes"),
        ).toBeVisible();

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `settings-rules-${theme}`);
      },
    );
  });

  test("a new rule asks Match, Investigate and Fix in the words of metric problems", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/settings`);

    const advanced: Locator = page.getByTestId("telemetry-ai-advanced-section");

    await expect(advanced).toBeVisible({ timeout: 60000 });
    // A pull request for each problem it can fix, not for each problem.
    await expect(advanced).toContainText(
      "OneUptime AI looks into every problem it finds in your metrics right away, and opens a pull request for each one it can fix while fixing is on.",
    );
    await advanced.getByRole("button", { name: /More settings/ }).click();

    // A card's description is a laptop's: a phone keeps the card to its title.
    if (!isPhone(testInfo)) {
      await expect(
        page.getByText(
          "With no rule, OneUptime AI looks into every problem in your metrics right away, and opens a pull request for each one it can fix while fixing is on.",
          { exact: false },
        ),
      ).toBeVisible();
    }

    // The empty table: no rules, and what that means for metric problems.
    await expect(
      page.getByText(
        "Every problem found in your metrics is looked into, and a pull request opened for each one OneUptime AI can fix while fixing is on.",
      ),
    ).toBeVisible();
    /*
     * The card's own button (with no rule, the empty table offers it too),
     * by its name: on a phone it says only Create and keeps its whole
     * title as its name.
     */
    await page
      .getByTestId("card-button")
      .and(page.getByRole("button", { name: "Create AI Rule" }))
      .click();

    const dialog: Locator = page.getByRole("dialog");
    const next: Locator = dialog.getByRole("button", { name: "Next" });

    // Match: which services, on "All services".
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText("All services");

    if (isPhone(testInfo)) {
      await expect(dialog).toContainText("Step 1 of 3");
      await expectNoSidewaysScroll(page);
    }

    // Investigate: right away, or only if the problem is still found.
    await next.click();
    await expect(dialog).toContainText(
      "OneUptime AI starts as soon as the problem is found.",
    );
    await dialog.getByText("Only if still found after a wait").click();
    await expect(dialog).toContainText(
      "A problem that goes away during the wait is not looked into.",
    );
    await expect(
      dialog.getByTestId("telemetry-ai-rule-wait-minutes"),
    ).toHaveValue("60");

    // Fix: in pull requests, none waiting for a verdict, nothing merged.
    await next.click();
    await expect(dialog).toContainText(
      "OneUptime AI looks into the problem and writes what it found on the finding. It opens no pull request.",
    );
    await expect(dialog).toContainText(
      "OneUptime AI opens the pull request on its own. Nothing is ever merged: your team reviews it.",
    );
    await expect(dialog).not.toContainText("at fault");
    await expect(
      dialog.getByTestId("auto-remediation-runner-field"),
    ).toHaveCount(0);

    if (isPhone(testInfo)) {
      await expect(dialog).toContainText("Step 3 of 3");
      await expectNoSidewaysScroll(page);
    }

    await screenshot(page, testInfo, "settings-new-rule-fix");
  });

  test("by default finding is on and fixing is off, so nothing is said about pull requests; turned on, it is saved and said under the switch", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/settings`);

    const switches: Locator = page.getByTestId("telemetry-ai-switches");
    const insightsSwitch: Locator = page.getByRole("switch", {
      name: INSIGHTS_SWITCH_TITLE,
    });
    const fixSwitch: Locator = page.getByRole("switch", {
      name: FIX_SWITCH_TITLE,
    });

    await expect(insightsSwitch).toBeVisible({ timeout: 60000 });
    await expect(insightsSwitch).toHaveAttribute("aria-checked", "true");
    await expect(fixSwitch).toHaveAttribute("aria-checked", "false");
    await expect(page.getByTestId("telemetry-ai-readiness")).toHaveCount(0);

    await fixSwitch.click();

    await expect(fixSwitch).toHaveAttribute("aria-checked", "true");
    await expect(
      switches.getByTestId("telemetry-ai-readiness-ready"),
    ).toContainText(
      "OneUptime AI can open pull requests in 2 connected repositories.",
    );

    const { switchSaves } = await fixture(page);

    expect(switchSaves).toEqual([
      expect.objectContaining({ enableAutomaticMetricRemediation: true }),
    ]);

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }
  });

  test("with no repository connected, the one step to take: connect one in Code", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/settings?fix=on&readiness=connect`);

    const connect: Locator = page
      .getByTestId("telemetry-ai-switches")
      .getByTestId("telemetry-ai-readiness-connect");

    await expect(connect).toBeVisible({ timeout: 60000 });
    await expect(connect).toContainText(
      "Connect a repository so OneUptime AI can open pull requests",
    );

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    await connect
      .getByRole("link", { name: /Connect a repository in Code/ })
      .click();
    await expect(page.getByTestId("code-page")).toBeVisible();
  });

  test("with Enable AI off, the notice says problems in the metrics are still found", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/settings?ai=off`,
      async (theme: "light" | "dark"): Promise<void> => {
        const notice: Locator = page.getByTestId("project-ai-off-notice");

        await expect(notice).toBeVisible({ timeout: 60000 });
        await expect(notice).toContainText(
          "Problems in your metrics are still found, but none are looked into and no pull requests are opened.",
        );
        await expect(page.getByTestId("telemetry-ai-readiness")).toHaveCount(0);

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `settings-ai-off-${theme}`);
      },
    );
  });
});

test.describe("Metrics → AI → Insights", () => {
  test("the problems found, each with its kind, each opening under Metrics' AI tab", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/insights`,
      async (theme: "light" | "dark"): Promise<void> => {
        for (const title of [
          CARDINALITY_TITLE,
          BUCKETS_TITLE,
          NAMES_TITLE,
          MISSING_TITLE,
          REQUESTS_TITLE,
        ]) {
          await expect(page.getByText(title)).toBeVisible({ timeout: 60000 });
        }

        /*
         * The kinds side by side, then where they go and who acts: a busy
         * service with no metrics, or none for its requests, is one clause.
         */
        await expect(
          page.getByText(
            "Every hour OneUptime looks for metrics that record too many values, histograms whose buckets do not fit, and busy services that send no metrics for their requests. It files what it finds here with the evidence.",
            { exact: false },
          ),
        ).toBeVisible();

        // Four kinds: each row says its own, and the type filter offers them.
        const kinds: Array<{ id: string; title: string; kind: string }> = [
          {
            id: CARDINALITY_INSIGHT,
            title: CARDINALITY_TITLE,
            kind: "High Cardinality",
          },
          {
            id: BUCKETS_INSIGHT,
            title: BUCKETS_TITLE,
            kind: "Wrong Histogram Buckets",
          },
          { id: NAMES_INSIGHT, title: NAMES_TITLE, kind: "High Cardinality" },
          {
            id: MISSING_INSIGHT,
            title: MISSING_TITLE,
            kind: "Missing Metrics",
          },
          {
            id: REQUESTS_INSIGHT,
            title: REQUESTS_TITLE,
            kind: "Missing Request Metrics",
          },
        ];

        for (const row of kinds) {
          const item: Locator = page
            .getByTestId("ai-insight-row")
            .filter({ hasText: row.title });
          await expect(item).toContainText(row.kind);
          await expect(
            item.getByRole("link", { name: row.title }),
          ).toHaveAttribute(
            "href",
            new RegExp(`/metrics/ai/insights/${row.id}$`),
          );
        }

        // "All types" is the picker's placeholder; the kinds are its choices.
        const typeFilter: Locator = page.getByRole("combobox", {
          name: "Filter by insight type",
        });
        await expect(shownDropdownPlaceholderOf(typeFilter)).toHaveText(
          "All types",
        );
        expect(await listDropdownOptions(page, typeFilter)).toEqual([
          "High Cardinality",
          "Wrong Histogram Buckets",
          "Missing Metrics",
          "Missing Request Metrics",
        ]);

        await expectAiSection(page, testInfo, "Insights");

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `insights-${theme}`);
      },
    );

    await page.getByText(CARDINALITY_TITLE).click();
    await expect(page).toHaveURL(
      new RegExp(`/metrics/ai/insights/${CARDINALITY_INSIGHT}`),
    );
  });

  test("none found yet: the empty state and the way to AI Settings", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/insights?aiInsights=empty`);

    await expect(page.getByText("No metric problems found")).toBeVisible({
      timeout: 60000,
    });
    await expect(
      page.getByText(
        "Every hour OneUptime files a finding when a metric records too many values, a histogram's buckets do not fit, or a service's requests have no metrics.",
      ),
    ).toBeVisible();

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    await page.getByRole("button", { name: "Go to AI Settings" }).click();
    await expect(page.getByTestId("telemetry-ai-switches")).toBeVisible();
    await expect(page).toHaveURL(new RegExp(`/metrics/ai/settings`));
  });

  test("none found while the switch is off: it says nothing is looked for, and the way to turn it on", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/insights?aiInsights=empty&lane=off`,
      async (theme: "light" | "dark"): Promise<void> => {
        await expect(
          page.getByText("OneUptime is not looking for metric problems"),
        ).toBeVisible({ timeout: 60000 });
        await expect(
          page.getByText(
            `Turn on '${INSIGHTS_SWITCH_TITLE}' in AI Settings, and OneUptime looks through your metrics every hour.`,
          ),
        ).toBeVisible();
        await expect(page.getByText("No metric problems found")).toHaveCount(0);

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `insights-off-${theme}`);
      },
    );

    await page.getByRole("button", { name: "Go to AI Settings" }).click();
    await expect(
      page.getByRole("switch", { name: INSIGHTS_SWITCH_TITLE }),
    ).toHaveAttribute("aria-checked", "false", { timeout: 60000 });
  });
});

test.describe("Metrics → AI → a finding", () => {
  test("a metric recording its users' ids, with no fix yet: its evidence, Open in Metrics, and Fix with AI saying what the pull request does", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/insights/${CARDINALITY_INSIGHT}`,
      async (theme: "light" | "dark"): Promise<void> => {
        const strip: Locator = page.getByTestId("telemetry-ai-fix");

        await expect(strip).toBeVisible({ timeout: 60000 });
        await expect(page.getByTestId("telemetry-ai-fix-lead")).toHaveText(
          "OneUptime AI opens a pull request that stops recording these values on the metric, for you to review.",
        );
        await expect(
          page.getByRole("button", { name: "Open in Metrics" }),
        ).toBeVisible();
        // How a metric is recorded is nothing a monitor could watch.
        await expect(
          page.getByRole("button", { name: "Create Monitor" }),
        ).toHaveCount(0);

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `insight-${theme}`);
      },
    );

    // A finding is one of the Insights: the menu keeps it lit.
    await expectAiSection(page, testInfo, "Insights");

    await page.getByTestId("telemetry-ai-fix-with-ai").click();

    const progress: Locator = page.getByTestId("telemetry-ai-fix-progress");

    await expect(progress).toContainText("OneUptime AI is working on it.");
    await expect(
      page.getByTestId("telemetry-ai-fix-task-link"),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/code/tasks/${STARTED_TASK}`,
    );

    const { fixRequests } = await fixture(page);

    // The repository the code was found in: nothing to pick.
    expect(fixRequests).toEqual([{ insightId: CARDINALITY_INSIGHT }]);
  });

  test("the evidence is the detector's own, and keeps no attribute's values", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}`);

    for (const line of [
      "High-cardinality metric in checkout",
      "Metric: http.server.request.count",
      "Unit: {request}",
      "In the last hour: 48,000 data points",
      "Attribute: user.id, 12,000 different values",
      "Its values look like: UUIDs",
      "Also with many values: session.id (4,000)",
    ]) {
      await expect(page.getByText(line, { exact: true })).toBeVisible({
        timeout: 60000,
      });
    }

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    // A histogram: where its values fell, their range, and whose buckets they are.
    await page.goto(`${AI}/insights/${BUCKETS_INSIGHT}`);

    for (const line of [
      "Histogram buckets that do not fit in checkout",
      "95% of its values were at or below 5, its smallest bucket's bound",
      "Values recorded: from 0.012 to 4.8",
      "Buckets: 15 bounds, from 5 to 10,000 - the OpenTelemetry SDKs' default ones, made for milliseconds",
    ]) {
      await expect(page.getByText(line, { exact: true })).toBeVisible({
        timeout: 60000,
      });
    }

    // A service with no metrics: its spans, its busiest operations and its SDK.
    await page.goto(`${AI}/insights/${MISSING_INSIGHT}`);

    for (const line of [
      "Missing metrics in payments",
      "In the last hour: 4,200 spans, 12 failed",
      "No metric has ever arrived from this service",
      // The SDK's language as people name it, not as the SDK sent it.
      "Telemetry SDK: Node.js",
    ]) {
      await expect(page.getByText(line, { exact: true })).toBeVisible({
        timeout: 60000,
      });
    }

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    /*
     * A service with metrics, none for its requests: what it handles, what
     * it sent, the request metrics it never did, and its busiest requests.
     */
    await page.goto(`${AI}/insights/${REQUESTS_INSIGHT}`);

    for (const line of [
      "Missing request metrics in search",
      "In the last hour: 12,400 spans, 310 failed",
      "It handles: HTTP requests and messages",
      "Telemetry SDK: Java",
      "Without request metrics, nothing charts or alerts on its request rate, errors or latency over time",
    ]) {
      await expect(page.getByText(line, { exact: true })).toBeVisible({
        timeout: 60000,
      });
    }

    for (const [lead, names] of [
      [
        "Metrics it sent in the last hour: 14, such as",
        ["jvm.memory.used", "process.cpu.time", "db.client.connections.usage"],
      ],
      [
        "Request metrics it has never sent:",
        ["http.server.request.duration", "messaging.process.duration"],
      ],
      ["Busiest requests:", ["GET /search", "GET /suggest"]],
    ] as Array<[string, Array<string>]>) {
      const item: Locator = page.locator("li").filter({ hasText: lead });

      await expect(item).toHaveCount(1);

      for (const name of names) {
        await expect(
          item.locator("code").filter({ hasText: name }),
        ).toHaveCount(1);
      }
    }

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }
  });

  test("Open in Metrics opens the metric for the service, from the hour it was found in", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}`);

    const open: Locator = page.getByRole("button", { name: "Open in Metrics" });

    await expect(open).toBeVisible({ timeout: 60000 });
    await open.click();
    await expect(page.getByTestId("metric-view-page")).toBeVisible();

    const address: URL = openedAddress(page);

    expect(address.pathname).toBe(`${METRICS}/view`);
    expect(
      (
        JSON.parse(address.searchParams.get("metricQueries") || "[]") as Array<{
          metricName: string;
        }>
      ).map((query: { metricName: string }): string => {
        return query.metricName;
      }),
    ).toEqual(["http.server.request.count"]);
    expect(JSON.parse(address.searchParams.get("services") || "[]")).toEqual([
      CHECKOUT_SERVICE,
    ]);
    expect(address.searchParams.get("startTime")).toBe(WINDOW_START);
    expect(address.searchParams.get("endTime")).toBe(WINDOW_END);

    // The Viewer tab is lit there.
    await expect(
      tabsOf(page).getByRole("link", { name: "Viewer", exact: true }),
    ).toHaveClass(/bg-indigo-50/);

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }
  });

  test("metric names with IDs: Fix with AI takes the IDs out of the names, and Open in Metrics searches the service's metric list for them", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/insights/${NAMES_INSIGHT}`);

    // Not the attribute's line: these names carry the IDs, not an attribute.
    await expect(page.getByTestId("telemetry-ai-fix-lead")).toHaveText(
      "OneUptime AI opens a pull request that takes the IDs out of these metric names, for you to review.",
      { timeout: 60000 },
    );
    await expect(
      page.getByText("Metric names with IDs in worker", { exact: true }),
    ).toBeVisible();
    await expect(
      page.getByText("Names like: job.{id}.duration", { exact: true }),
    ).toBeVisible();
    await expect(
      page.getByText(
        "An ID in a metric's name makes a new metric for each value",
        {
          exact: true,
        },
      ),
    ).toBeVisible();

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    await page.getByRole("button", { name: "Open in Metrics" }).click();
    await expect(page.getByTestId("metrics-viewer-page")).toBeVisible();

    const address: URL = openedAddress(page);

    expect(address.pathname).toBe(METRICS);
    expect(address.searchParams.get("search")).toBe(".duration");
    expect(JSON.parse(address.searchParams.get("filters") || "[]")).toEqual([
      ["primaryEntityId", WORKER_SERVICE],
    ]);
    expect(address.searchParams.get("range")).toBe("Custom");
    expect(address.searchParams.get("start")).toBe(WINDOW_START);
    expect(address.searchParams.get("end")).toBe(WINDOW_END);
  });

  test("a busy service with no metrics: Fix with AI adds them, and Open in Traces opens its spans", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/insights/${MISSING_INSIGHT}`);

    await expect(page.getByTestId("telemetry-ai-fix-lead")).toHaveText(
      "OneUptime AI opens a pull request that adds metrics to this service, for you to review.",
      { timeout: 60000 },
    );
    await expect(
      page.getByRole("button", { name: "Open in Metrics" }),
    ).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "Create Monitor" }),
    ).toHaveCount(0);

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    await page.getByRole("button", { name: "Open in Traces" }).click();
    await expect(page.getByTestId("traces-viewer-page")).toBeVisible();

    const address: URL = openedAddress(page);

    expect(address.pathname).toBe(`/dashboard/${PROJECT_ID}/traces`);
    expect(JSON.parse(address.searchParams.get("filters") || "[]")).toEqual([
      ["primaryEntityId", PAYMENTS_SERVICE],
    ]);
    expect(address.searchParams.get("start")).toBe(WINDOW_START);
    expect(address.searchParams.get("end")).toBe(WINDOW_END);
  });

  test("a service that sends metrics but none for its requests: Fix with AI adds them, and Open in Traces opens its spans", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/insights/${REQUESTS_INSIGHT}`,
      async (theme: "light" | "dark"): Promise<void> => {
        await expect(page.getByTestId("ai-insight-title")).toHaveText(
          REQUESTS_TITLE,
          { timeout: 60000 },
        );
        await expect(page.getByTestId("telemetry-ai-fix-lead")).toHaveText(
          "OneUptime AI opens a pull request that adds request metrics to this service, for you to review.",
        );
        // Not a metric to open: the spans of its requests are.
        await expect(
          page.getByRole("button", { name: "Open in Metrics" }),
        ).toHaveCount(0);
        await expect(
          page.getByRole("button", { name: "Create Monitor" }),
        ).toHaveCount(0);

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `insight-requests-${theme}`);
      },
    );

    await page.getByRole("button", { name: "Open in Traces" }).click();
    await expect(page.getByTestId("traces-viewer-page")).toBeVisible();

    const address: URL = openedAddress(page);

    expect(address.pathname).toBe(`/dashboard/${PROJECT_ID}/traces`);
    expect(JSON.parse(address.searchParams.get("filters") || "[]")).toEqual([
      ["primaryEntityId", SEARCH_SERVICE],
    ]);
    expect(address.searchParams.get("start")).toBe(WINDOW_START);
    expect(address.searchParams.get("end")).toBe(WINDOW_END);
  });

  test("the way that changes no code: the collector step beside Fix with AI, its lines, the docs, and Close", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/insights/${REQUESTS_INSIGHT}`,
      async (theme: "light" | "dark"): Promise<void> => {
        const strip: Locator = page.getByTestId("telemetry-ai-fix");
        const panel: Locator = page.getByTestId("span-metrics-step");

        await expect(panel).toBeVisible({ timeout: 60000 });
        await expect(panel).toContainText("Without changing code");
        await expect(panel).toContainText(
          "An OpenTelemetry Collector can record this service's request metrics from its traces.",
        );

        // Right under Fix with AI, the code fix it is the other way to.
        const [fixBox, panelBox] = (await boxesInOneFrame([strip, panel])) as [
          FrameBox,
          FrameBox,
        ];

        expect(panelBox.y).toBeGreaterThanOrEqual(fixBox.y + fixBox.height);
        expect(Math.abs(panelBox.x - fixBox.x)).toBeLessThanOrEqual(0.5);
        expect(Math.abs(panelBox.width - fixBox.width)).toBeLessThanOrEqual(
          0.5,
        );

        const show: Locator = page.getByTestId("span-metrics-step-show");

        await expect(show).toHaveText("Show the collector step");

        // On a phone the panel's one button is as wide as the panel's text.
        if (isPhone(testInfo)) {
          const [showBox, textBox] = (await boxesInOneFrame([
            show,
            panel.locator("p").first(),
          ])) as [FrameBox, FrameBox];

          expect(Math.abs(showBox.width - textBox.width)).toBeLessThanOrEqual(
            1,
          );
          await expectNoSidewaysScroll(page);
        }

        await show.click();

        const dialog: Locator = page.getByRole("dialog");

        await expect(dialog.getByTestId("modal-title")).toHaveText(
          "Record request metrics from traces",
        );
        /*
         * A dialog to read: it starts on itself, never on its first link,
         * which an Enter held a moment too long would open.
         */
        await expect(dialog).toBeFocused();
        await expect(dialog.getByTestId("modal-description")).toHaveText(
          "Your OpenTelemetry Collector records them from the spans passing through it, for every service at once. No code changes.",
        );

        // What a service that sends straight to OneUptime does first.
        const first: Locator = dialog.getByTestId(
          "span-metrics-step-no-collector",
        );

        await expect(first).toContainText(
          "Do your services send straight to OneUptime? Put a collector in front of them first.",
        );

        const collectorDocs: Locator = dialog.getByTestId(
          "span-metrics-step-collector-docs",
        );

        await expect(collectorDocs).toHaveText(
          "Send through an OpenTelemetry Collector",
        );
        await expect(collectorDocs).toHaveAttribute("target", "_blank");
        expect(
          new URL(
            (await collectorDocs.getAttribute("href")) || "",
            page.url(),
          ).pathname.endsWith(SEND_THROUGH_COLLECTOR_DOCS_PATH.split("#")[0]!),
        ).toBe(true);
        expect(
          new URL((await collectorDocs.getAttribute("href")) || "", page.url())
            .hash,
        ).toBe(`#${SEND_THROUGH_COLLECTOR_DOCS_PATH.split("#")[1]}`);

        // The two steps, in order, and the lines to add exactly as written.
        await expect(dialog.getByTestId("setup-guide-step-1")).toContainText(
          "Add the span metrics connector",
        );
        // The collector's own names in the steps' sentences, drawn as code.
        await expect(
          dialog.getByTestId("span-metrics-step-add-sentence").locator("code"),
        ).toHaveText(["spanmetrics", "otlp", "batch", "otlphttp"]);
        await expect(dialog.getByTestId("setup-guide-step-2")).toContainText(
          "Restart the collector",
        );
        await expect(
          dialog
            .getByTestId("span-metrics-step-restart-sentence")
            .locator("code"),
        ).toHaveText([
          "traces.span.metrics.calls",
          "traces.span.metrics.duration",
        ]);
        await expect(dialog.getByTestId("setup-guide-step-2")).toContainText(
          "Then resolve this finding.",
        );

        const code: Locator = dialog.getByTestId("span-metrics-step-code");

        await expect(code).toHaveAttribute("dir", "ltr");
        expect(await code.locator("code").textContent()).toBe(
          SPAN_METRICS_COLLECTOR_STEP,
        );

        const docs: Locator = dialog.getByTestId("span-metrics-step-docs");

        await expect(docs).toHaveText("How the span metrics connector works");
        await expect(docs).toHaveAttribute("target", "_blank");
        expect(
          new URL((await docs.getAttribute("href")) || "", page.url()).hash,
        ).toBe(`#${SPAN_METRICS_DOCS_PATH.split("#")[1]}`);

        /*
         * The dialog fits the viewport: a line too long for a phone scrolls
         * inside the code, never the dialog or the page.
         */
        const [dialogBox] = (await boxesInOneFrame([dialog])) as [FrameBox];
        const viewport: { width: number; height: number } | null =
          page.viewportSize();

        expect(dialogBox.x).toBeGreaterThanOrEqual(0);
        expect(dialogBox.x + dialogBox.width).toBeLessThanOrEqual(
          (viewport?.width || 0) + 0.5,
        );
        await expectNoSidewaysScroll(page);

        await page.screenshot({
          path: path.join(
            SCREENSHOTS,
            `ai-collector-step-${theme}-${testInfo.project.name}-synthetic.png`,
          ),
          animations: "disabled",
        });

        await dialog
          .getByTestId("modal-footer")
          .getByRole("button", { name: "Close" })
          .click();
        await expect(page.getByRole("dialog")).toHaveCount(0);
        await expect(panel).toBeVisible();
      },
    );
  });

  test("only a missing metrics finding offers the collector step, and only while it is open and not being fixed", async ({
    page,
  }: {
    page: Page;
  }) => {
    // A service with no metrics at all: the same step records them.
    await page.goto(`${AI}/insights/${MISSING_INSIGHT}`);
    await expect(page.getByTestId("span-metrics-step")).toBeVisible({
      timeout: 60000,
    });

    // A metric's own problems are not a missing metric.
    for (const insight of [CARDINALITY_INSIGHT, NAMES_INSIGHT]) {
      await page.goto(`${AI}/insights/${insight}`);
      await expect(page.getByTestId("telemetry-ai-fix")).toBeVisible({
        timeout: 60000,
      });
      await expect(page.getByTestId("span-metrics-step")).toHaveCount(0);
    }

    // A finding with its pull request on its way offers no second way.
    await page.goto(`${AI}/insights/${BUCKETS_INSIGHT}`);
    await expect(page.getByTestId("ai-insight-fix-view-task")).toBeVisible({
      timeout: 60000,
    });
    await expect(page.getByTestId("span-metrics-step")).toHaveCount(0);
  });

  test("long names wrap or end in an ellipsis, and never run off the page or lose their start", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    const findings: Array<{ id: string; service: string; code: string }> = [
      {
        id: CARDINALITY_INSIGHT,
        service: LONG_CHECKOUT_SERVICE,
        code: LONG_ATTRIBUTE,
      },
      {
        id: MISSING_INSIGHT,
        service: LONG_PAYMENTS_SERVICE,
        code: LONG_OPERATION,
      },
      {
        id: REQUESTS_INSIGHT,
        service: LONG_SEARCH_SERVICE,
        code: LONG_REQUEST,
      },
    ];

    for (const finding of findings) {
      await page.goto(`${AI}/insights/${finding.id}?names=long`);

      const title: Locator = page.getByTestId("ai-insight-title");

      await expect(title).toContainText(finding.service, { timeout: 60000 });

      // The title breaks inside its long words rather than run past its card.
      expect(
        await title.evaluate((element: HTMLElement): number => {
          return element.scrollWidth - element.clientWidth;
        }),
      ).toBeLessThanOrEqual(0);

      // Every name in code stays inside its line of evidence.
      const code: Locator = page.locator("li code").filter({
        hasText: finding.code,
      });

      await expect(code).toBeVisible();

      const overflow: Array<number> = await page
        .locator("li code")
        .evaluateAll((elements: Array<Element>): Array<number> => {
          return elements.map((element: Element): number => {
            const item: Element | null = element.closest("li");
            return item
              ? element.getBoundingClientRect().right -
                  item.getBoundingClientRect().right
              : 0;
          });
        });

      expect(
        overflow.filter((pixels: number): boolean => {
          return pixels > 1;
        }),
      ).toEqual([]);

      /*
       * The service's name in Details is cut at its end, never at its start
       * ("eu-west-1-production" read as another service), and is whole
       * under the pointer.
       */
      const service: Locator = page.locator(`dd[title="${finding.service}"]`);

      await expect(service).toBeVisible();

      const edges: { name: number; row: number; cut: boolean } =
        await service.evaluate(
          (
            element: HTMLElement,
            name: string,
          ): { name: number; row: number; cut: boolean } => {
            const holder: HTMLElement | undefined = Array.from(
              element.querySelectorAll<HTMLElement>("*"),
            ).find((candidate: HTMLElement): boolean => {
              return (
                candidate.children.length === 0 &&
                (candidate.textContent || "") === name
              );
            });

            return {
              name: holder ? holder.getBoundingClientRect().left : -1,
              row: element.getBoundingClientRect().left,
              cut: holder ? holder.scrollWidth > holder.clientWidth : false,
            };
          },
          finding.service,
        );

      expect(edges.name).toBeGreaterThanOrEqual(edges.row - 1);
      // Too long for the rail at either width: it ends in an ellipsis.
      expect(edges.cut).toBe(true);

      await expectNoSidewaysScroll(page);
    }

    // The list, and the logs: nothing sideways, and a kind read as one.
    await page.goto(`${AI}/insights?names=long`);
    await expect(
      page.getByText(LONG_METRIC, { exact: false }).first(),
    ).toBeVisible({ timeout: 60000 });
    await expectNoSidewaysScroll(page);

    await page.goto(`${AI}/logs?names=long`);

    const kinds: Locator = page.getByTestId("telemetry-ai-log-kind");

    await expect(kinds.first()).toHaveText("Pull request", { timeout: 60000 });

    for (const lines of await kinds.evaluateAll(
      (elements: Array<Element>): Array<number> => {
        return elements.map((element: Element): number => {
          return element.getClientRects().length;
        });
      },
    )) {
      expect(lines).toBe(1);
    }

    await expectNoSidewaysScroll(page);

    if (isPhone(testInfo)) {
      await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}?names=long`);
      await expect(page.getByTestId("ai-insight-title")).toBeVisible({
        timeout: 60000,
      });
      await screenshot(page, testInfo, "insight-long-names");
    }
  });

  test("a histogram OneUptime already opened a pull request for: its fix task, and no second offer", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/insights/${BUCKETS_INSIGHT}`);

    await expect(page.getByTestId("ai-insight-fix-view-task")).toBeVisible({
      timeout: 60000,
    });
    await expect(page.getByTestId("telemetry-ai-fix")).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "Create Monitor" }),
    ).toHaveCount(0);

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    await screenshot(page, testInfo, "insight-fix-opened");
  });

  test("no repository found to hold the code: pick one first, and the fix is asked in it", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}?offer=pick`);

    const picker: Locator = page.getByTestId("telemetry-ai-fix-repository");
    const button: Locator = page.getByTestId("telemetry-ai-fix-with-ai");

    await expect(picker).toContainText("Which repository holds this code?", {
      timeout: 60000,
    });
    await expect(button).toBeDisabled();

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    await screenshot(page, testInfo, "insight-pick-repository");

    await picker.getByRole("combobox").click();
    await page.getByRole("option", { name: "acme/platform" }).click();
    await expect(button).toBeEnabled();
    await button.click();

    await expect(page.getByTestId("telemetry-ai-fix-progress")).toBeVisible();

    const { fixRequests } = await fixture(page);

    expect(fixRequests).toEqual([
      { insightId: CARDINALITY_INSIGHT, repositoryId: PLATFORM_REPOSITORY },
    ]);
  });

  test("every reason Fix with AI is not offered is said in its place", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    // No repository connected: the one step, in Code.
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}?offer=connect`);

    const connect: Locator = page.getByTestId("telemetry-ai-fix-connect");

    await expect(connect).toHaveText(
      "Connect a repository to fix this with AI",
      { timeout: 60000 },
    );
    await expect(page.getByTestId("telemetry-ai-fix-lead")).toHaveCount(0);

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    await connect.click();
    await expect(page.getByTestId("code-page")).toBeVisible();

    // Code's gate says no: what it says, in the strip.
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}?offer=credits`);
    await expect(page.getByTestId("telemetry-ai-fix")).toHaveAttribute(
      "data-offer",
      "SetUp",
      { timeout: 60000 },
    );
    await expect(page.getByTestId("telemetry-ai-fix-with-ai")).toHaveCount(0);

    // A fix already on its way: its task, and no second offer.
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}?offer=running`);
    await expect(
      page.getByTestId("telemetry-ai-fix-task-link"),
    ).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/code/tasks/${RUNNING_TASK}`,
      { timeout: 60000 },
    );
    await expect(page.getByTestId("telemetry-ai-fix-with-ai")).toHaveCount(0);

    // A refusal: said in the strip, with the server's reason.
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}?fail=fix`);
    await page.getByTestId("telemetry-ai-fix-with-ai").click({
      timeout: 60000,
    });
    await expect(page.getByTestId("telemetry-ai-fix-error")).toHaveText(
      "Could not start the fix: Pick the repository that holds this code.",
    );

    // AI off for the project: nothing at all.
    await page.goto(`${AI}/insights/${CARDINALITY_INSIGHT}?ai=off`);
    await expect(
      page.getByText("Attribute: user.id, 12,000 different values", {
        exact: true,
      }),
    ).toBeVisible({ timeout: 60000 });
    await expect(page.getByTestId("telemetry-ai-fix")).toHaveCount(0);
  });
});

test.describe("Metrics → AI → Logs", () => {
  test("every investigation and pull request, newest first, with how each stands", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await inBothThemes(
      page,
      `${AI}/logs`,
      async (theme: "light" | "dark"): Promise<void> => {
        const entries: Locator = page.getByTestId("telemetry-ai-log-entry");

        await expect(entries).toHaveCount(3, { timeout: 60000 });
        await expect(
          page.getByText(
            "Everything OneUptime AI did with the problems it found in your metrics, newest first",
            { exact: false },
          ),
        ).toBeVisible();

        const automatic: Locator = entries.nth(0);

        await expect(automatic).toContainText("Pull request");
        await expect(automatic).toContainText(BUCKETS_TITLE);
        await expect(automatic).toContainText("Started by OneUptime");
        await expect(automatic).toContainText("acme/checkout");
        await expect(
          automatic.getByRole("link", { name: "Pull request #1311" }),
        ).toHaveAttribute("href", "https://github.com/acme/checkout/pull/1311");

        await expect(entries.nth(2)).toContainText("Asked by Ada Lovelace");
        await expect(entries.nth(2)).toContainText("Nothing to change");

        /*
         * An investigation says what it found, in its kind's words - for a
         * histogram, the buckets to change; a pull request says no verdict.
         */
        await expect(
          entries.nth(1).getByTestId("telemetry-ai-log-verdict"),
        ).toHaveText("Found buckets the code should change");
        await expect(
          automatic.getByTestId("telemetry-ai-log-verdict"),
        ).toHaveCount(0);

        await expectAiSection(page, testInfo, "Activity");

        if (isPhone(testInfo)) {
          await expectNoSidewaysScroll(page);
        }

        await screenshot(page, testInfo, `logs-${theme}`);
      },
    );

    // The fourth entry is a page away.
    await page.getByTestId("telemetry-ai-logs-load-more").click();
    await expect(page.getByTestId("telemetry-ai-log-entry")).toHaveCount(4);
    await expect(
      page.getByTestId("telemetry-ai-log-entry").nth(3),
    ).toContainText("Failed");
    await expect(
      page.getByTestId("telemetry-ai-log-entry").nth(3),
    ).toContainText(MISSING_TITLE);

    // A finding opens under Metrics' AI tab.
    await page
      .getByTestId("telemetry-ai-log-entry")
      .nth(0)
      .getByRole("link", { name: BUCKETS_TITLE })
      .click();
    await expect(page).toHaveURL(
      new RegExp(`/metrics/ai/insights/${BUCKETS_INSIGHT}`),
    );
  });

  test("nothing yet, and a read that failed, each say so in place", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(`${AI}/logs?aiLogs=empty`);
    await expect(page.getByTestId("telemetry-ai-logs-empty")).toContainText(
      "When OneUptime AI looks into a problem in your metrics or opens a pull request for it, it shows up here.",
      { timeout: 60000 },
    );

    if (isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }

    // The way on: what OneUptime AI does is chosen in AI Settings.
    await page.getByTestId("telemetry-ai-logs-settings").click();
    await expect(page.getByTestId("telemetry-ai-switches")).toBeVisible();

    await page.goto(`${AI}/logs?aiLogs=fail`);
    await expect(
      page.getByText("Could not load the AI activity", { exact: false }),
    ).toBeVisible({ timeout: 60000 });
  });
});
