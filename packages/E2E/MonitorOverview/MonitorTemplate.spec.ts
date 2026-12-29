import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs/promises";
import path from "path";

/*
 * A MONITOR THAT DOES NOT HAVE WHAT ITS TEMPLATE SAYS, ON THE REAL PAGES
 * (#16490).
 *
 * A monitor holds a copy of its template's criteria, and an edit of the
 * template reaches it when somebody syncs. Nothing said so: a template that
 * opened an incident and an alert stood above monitors that opened an alert
 * alone. The template's page says how many of its monitors differ, a monitor's
 * Criteria and Probes & Interval pages say it of that one, each with the sync,
 * and the monitor's overview names its template. A sync leaves each monitor
 * what it watches.
 *
 * The fixture's ?template= links three API monitors to a template and answers
 * how they differ from it, the sync of one, and the change that syncs them
 * all. Screenshots go to output/playwright/monitor-overview-ui.
 */

const PORT: string = process.env["MONITOR_OVERVIEW_FIXTURE_PORT"] || "4223";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
const TEMPLATE_ID: string = "74000000-0000-4000-8000-000000000001";
// Checkout API, the fixture's subject monitor: it lacks the incident and the interval.
const MONITOR_ID: string = "70000000-0000-4000-8000-000000000001";

const TEMPLATE_PATH: string = `/dashboard/${PROJECT_ID}/monitors/settings/templates/${TEMPLATE_ID}`;
const MONITOR_PATH: string = `/dashboard/${PROJECT_ID}/monitors/${MONITOR_ID}`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/monitor-overview-ui",
);

interface RecordedRequest {
  method: string;
  url: string;
  body: Record<string, unknown>;
}

const pageErrors: Map<Page, Array<string>> = new Map();
const abortedRequests: Map<Page, Array<string>> = new Map();

test.use({ deviceScaleFactor: 2 });

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  const aborted: Array<string> = [];
  pageErrors.set(page, errors);
  abortedRequests.set(page, aborted);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture server.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());
    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }
    aborted.push(route.request().url());
    await route.abort();
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    abortedRequests.get(page) || [],
    "requests that left the fixture server",
  ).toEqual([]);
  expect(
    await readFixture<Array<unknown>>(page, "unhandled"),
    "requests the fixture does not model",
  ).toEqual([]);
});

async function readFixture<T>(page: Page, key: string): Promise<T> {
  return page.evaluate((name: string): T => {
    const state: Record<string, unknown> = (
      window as unknown as {
        __monitorOverviewFixture: Record<string, unknown>;
      }
    ).__monitorOverviewFixture;
    return JSON.parse(JSON.stringify(state[name] || [])) as T;
  }, key);
}

// The bodies of what the page posted to a route.
async function posted(
  page: Page,
  route: string,
): Promise<Array<Record<string, unknown>>> {
  return (await readFixture<Array<RecordedRequest>>(page, "apiRequests"))
    .filter((request: RecordedRequest): boolean => {
      return request.method === "POST" && request.url.includes(route);
    })
    .map((request: RecordedRequest): Record<string, unknown> => {
      return request.body;
    });
}

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.mouse.move(0, 0);
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

async function open(page: Page, address: string): Promise<void> {
  await page.clock.setFixedTime(NOW);
  await page.goto(address);
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
}

async function openTemplate(page: Page, query: string): Promise<void> {
  await open(page, `${TEMPLATE_PATH}?${query}`);
  await expect(
    page.getByRole("heading", { name: /^Linked Monitors \(/ }),
  ).toBeVisible({ timeout: 60000 });
}

function criteriaDiffer(page: Page): Locator {
  return page.getByTestId("monitor-template-criteria-differ");
}

function intervalDiffers(page: Page): Locator {
  return page.getByTestId("monitor-template-interval-differ");
}

function syncCriteria(within: Page | Locator): Locator {
  return within.getByRole("button", {
    name: /^Sync Criteria to .*Linked Monitors$/,
  });
}

// Nothing on the page is wider than the screen.
async function expectNoSidewaysScroll(page: Page): Promise<void> {
  expect(
    await page.evaluate((): number => {
      return (
        document.documentElement.scrollWidth -
        document.documentElement.clientWidth
      );
    }),
    "pixels the page scrolls sideways",
  ).toBeLessThanOrEqual(0);
}

test.describe("A template's page says which linked monitors differ from it (#16490)", () => {
  test("names them above the criteria and above the interval, and a sync brings them in line", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await openTemplate(page, "template=behind");

    await expect(criteriaDiffer(page)).toContainText(
      "2 of 3 linked monitors do not use these criteria",
    );
    await expect(criteriaDiffer(page)).toContainText(
      "An edit of the template reaches them when you sync it.",
    );
    await expect(intervalDiffers(page)).toContainText(
      "1 of 3 linked monitors does not use this interval and probe agreement",
    );
    // Each named one leads to its own criteria.
    await expect(
      criteriaDiffer(page).getByRole("link", { name: "Orders API" }),
    ).toHaveAttribute("href", /\/monitors\/[0-9a-f-]+\/criteria/);
    await expect(
      criteriaDiffer(page).getByRole("link", { name: "Search API" }),
    ).toHaveCount(0);
    // One sync button: the notice has it while it is there, else the card.
    await expect(syncCriteria(page)).toHaveCount(1);
    // The list under the cards has all three, whatever they lack.
    await expect(
      page.getByRole("link", { name: "Search API", exact: true }),
    ).toBeVisible();
    await screenshot(page, "monitor-template-differs");

    await syncCriteria(criteriaDiffer(page)).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Sync Criteria to Linked Monitors",
    });
    const keep: Locator = dialog.getByRole("switch", {
      name: "Keep what each monitor watches",
    });
    await expect(keep).toBeChecked();
    await expect(dialog).toContainText("Monitor destination");
    await screenshot(page, "monitor-template-sync-dialog");
    await dialog.getByTestId("modal-footer-submit-button").click();

    const progress: Locator = page.getByRole("dialog", {
      name: "Sync from Template",
    });
    await expect(progress).toContainText(
      "Syncing monitors with Public API availability…",
    );
    await screenshot(page, "monitor-template-sync-running");
    await expect(progress).toContainText(
      "3 monitors were synced with Public API availability",
      { timeout: 30000 },
    );
    await expect(progress).toContainText("2 updated · 1 up to date already");
    await screenshot(page, "monitor-template-sync-done");
    await progress.getByRole("button", { name: "Done", exact: true }).click();

    expect(await posted(page, "/monitor-template-change/start")).toEqual([
      {
        monitorTemplateId: TEMPLATE_ID,
        allLinkedToTemplate: true,
        settings: {
          kind: "link",
          applyTemplateSettings: true,
          clearTemplateSettings: false,
          deleteTemplateWhenDone: false,
          sync: { fields: ["monitorSteps"], keepOwnTargets: true },
        },
      },
    ]);
    // The criteria are the template's now. The interval was not synced.
    await expect(criteriaDiffer(page)).toHaveCount(0);
    await expect(intervalDiffers(page)).toBeVisible();
    await expect(syncCriteria(page)).toHaveCount(1);
  });

  test("a sync writes what the template watches only when the switch is off", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await openTemplate(page, "template=behind");
    await syncCriteria(page).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Sync Criteria to Linked Monitors",
    });
    await dialog
      .getByRole("switch", { name: "Keep what each monitor watches" })
      .click();
    await expect(dialog).not.toContainText("Monitor destination");
    await screenshot(page, "monitor-template-sync-dialog-replacing");
    await dialog.getByTestId("modal-footer-submit-button").click();

    await expect
      .poll(async (): Promise<unknown> => {
        return (await posted(page, "/monitor-template-change/start")).map(
          (body: Record<string, unknown>): unknown => {
            return (body["settings"] as Record<string, unknown>)["sync"];
          },
        );
      })
      .toEqual([{ fields: ["monitorSteps"], keepOwnTargets: false }]);
  });

  test("asks nothing where the template keeps what each monitor watches itself, nor for the interval", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await openTemplate(page, "template=keeps");
    await syncCriteria(page).click();
    const criteria: Locator = page.getByRole("dialog", {
      name: "Sync Criteria to Linked Monitors",
    });
    await expect(criteria).toContainText("Monitor destination");
    await expect(criteria.getByRole("switch")).toHaveCount(0);
    await criteria.getByRole("button", { name: "Cancel" }).click();

    await intervalDiffers(page)
      .getByRole("button", { name: /^Sync Interval to .*Linked Monitors$/ })
      .click();
    const interval: Locator = page.getByRole("dialog", {
      name: "Sync Interval to Linked Monitors",
    });
    await expect(interval).toBeVisible();
    await expect(interval.getByRole("switch")).toHaveCount(0);
  });

  test("counts them when there are too many to name", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await openTemplate(page, "template=many");
    await expect(criteriaDiffer(page)).toContainText(
      "22,906 of 23,425 linked monitors do not use these criteria",
    );
    await expect(criteriaDiffer(page).getByRole("link")).toHaveCount(0);
    await screenshot(page, "monitor-template-differs-many");
  });

  test("says nothing while every monitor has what the template says", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await openTemplate(page, "template=same");
    await expect(syncCriteria(page)).toBeEnabled();
    await expect(criteriaDiffer(page)).toHaveCount(0);
    await expect(intervalDiffers(page)).toHaveCount(0);
  });
});

test.describe("A monitor that differs from its template says so (#16490)", () => {
  test("above its criteria, with the sync that brings them", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await open(page, `${MONITOR_PATH}/criteria?template=behind`);
    const notice: Locator = page.getByTestId("monitor-differs-from-template");
    await expect(notice).toContainText(
      "These criteria differ from the template's",
      { timeout: 60000 },
    );
    await expect(
      notice.getByRole("link", { name: "Public API availability" }),
    ).toHaveAttribute("href", TEMPLATE_PATH);
    await screenshot(page, "monitor-criteria-differ-from-template");

    await notice.getByRole("button", { name: "Sync from Template" }).click();
    const dialog: Locator = page.getByRole("dialog", {
      name: "Sync from Template",
    });
    await expect(dialog).toContainText(
      "Replaces this monitor's criteria and step settings with those of Public API availability. It keeps what it watches.",
    );
    await screenshot(page, "monitor-criteria-sync-dialog");
    await dialog.getByTestId("modal-footer-submit-button").click();

    await expect(
      page.getByText("Synced from Public API availability."),
    ).toBeVisible();
    await expect(notice).toHaveCount(0);
    expect(await posted(page, "/sync-to-monitor/")).toEqual([
      { fields: ["monitorSteps"], keepOwnTargets: true },
    ]);
    // The criteria the page shows are read again: they open an incident now.
    await expect(
      page.getByText("SEV-1", { exact: true }).first(),
    ).toBeVisible();
    await expect(
      page.getByText("api.acme-commerce.example").first(),
    ).toBeVisible();
  });

  test("above its interval", async ({ page }: { page: Page }) => {
    test.setTimeout(180000);
    await open(page, `${MONITOR_PATH}/probes?template=behind`);
    const notice: Locator = page.getByTestId("monitor-differs-from-template");
    await expect(notice).toContainText(
      "This interval or probe agreement differs from the template's",
      { timeout: 60000 },
    );
    await screenshot(page, "monitor-interval-differs-from-template");

    await notice.getByRole("button", { name: "Sync from Template" }).click();
    await page.getByTestId("modal-footer-submit-button").click();
    await expect(notice).toHaveCount(0);
    expect(await posted(page, "/sync-to-monitor/")).toEqual([
      {
        fields: ["monitoringInterval", "minimumProbeAgreement"],
        keepOwnTargets: true,
      },
    ]);
    await expect(page.getByText("Every Minute").first()).toBeVisible();
  });

  test("its overview names the template, and nothing is said when they are the same", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await open(page, `${MONITOR_PATH}?template=same`);
    // The details are folded until somebody opens them (#11673).
    await page
      .getByTestId("monitor-overview-details-connections-card")
      .getByRole("button")
      .first()
      .click({ timeout: 60000 });
    await expect(
      page.getByRole("link", { name: "Public API availability" }),
    ).toHaveAttribute("href", TEMPLATE_PATH);
    await screenshot(page, "monitor-overview-names-template");

    await open(page, `${MONITOR_PATH}/criteria?template=same`);
    await expect(
      page.getByRole("heading", { name: "Criteria", exact: true }).first(),
    ).toBeVisible({ timeout: 60000 });
    await expect(page.getByTestId("monitor-differs-from-template")).toHaveCount(
      0,
    );
  });

  test("a person who may only read is shown why they cannot sync it", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);
    await open(page, `${MONITOR_PATH}/criteria?template=behind&role=viewer`);
    const notice: Locator = page.getByTestId("monitor-differs-from-template");
    await expect(notice).toBeVisible({ timeout: 60000 });
    await expect(
      notice.getByRole("button", { name: "Sync from Template" }),
    ).toBeDisabled();
  });
});

test.describe("The notices read well everywhere (#16490)", () => {
  test("in the dark", async ({ page }: { page: Page }) => {
    test.setTimeout(180000);
    await openTemplate(page, "template=behind&theme=dark");
    await expect(criteriaDiffer(page)).toBeVisible();
    await screenshot(page, "monitor-template-differs-dark");
    await syncCriteria(page).click();
    await expect(page.getByRole("switch")).toBeVisible();
    await screenshot(page, "monitor-template-sync-dialog-dark");

    await open(page, `${MONITOR_PATH}/criteria?template=behind&theme=dark`);
    await expect(page.getByTestId("monitor-differs-from-template")).toBeVisible(
      { timeout: 60000 },
    );
    await screenshot(page, "monitor-criteria-differ-from-template-dark");
  });

  test("on a phone, with a long name", async ({ page }: { page: Page }) => {
    test.setTimeout(180000);
    await page.setViewportSize({ width: 390, height: 844 });
    await openTemplate(page, "template=many");
    await expect(criteriaDiffer(page)).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "monitor-template-differs-phone");
    await syncCriteria(page).click();
    await expect(page.getByRole("switch")).toBeVisible();
    await screenshot(page, "monitor-template-sync-dialog-phone");
    await page.getByTestId("modal-footer-submit-button").click();
    await expect(
      page.getByRole("dialog", { name: "Sync from Template" }),
    ).toContainText("23,425 monitors were synced with", { timeout: 30000 });
    await screenshot(page, "monitor-template-sync-done-phone");

    await open(page, `${MONITOR_PATH}/criteria?template=many`);
    await expect(page.getByTestId("monitor-differs-from-template")).toBeVisible(
      { timeout: 60000 },
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "monitor-criteria-differ-from-template-phone");
  });

  test("in German, and from right to left in Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);

    for (const language of ["de", "fa"]) {
      await open(page, `${TEMPLATE_PATH}?template=behind&lang=${language}`);
      await expect(criteriaDiffer(page)).toBeVisible({ timeout: 60000 });
      await screenshot(page, `monitor-template-differs-${language}`);
    }
  });
});
