import { expect, Locator, Page, test, TestInfo } from "@playwright/test";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import {
  applyAndSave,
  atDesktopOnly,
  enterEditMode,
  german,
  keepToTheFixture,
  lowContrastTextsIn,
  openSettings,
  press,
  record,
  savedArgumentsOf,
  seen,
  shoot,
  widgetTitled,
} from "./FixturePage";

/*
 * Why a PromQL query comes back empty (issue #22007), in a real browser: on
 * both of a dashboard's surfaces, on the fixture's third dashboard
 * ("Checkout", Fixture/EmptyQueriesBoard.js), and in the Metrics page's
 * PromQL tab. See README.md.
 *
 * A name typed wrong and a quiet hour looked the same: "No data". Now
 *
 *   - an empty widget says why under it, or alone where it is small;
 *   - its settings and the PromQL tab say it under the query, and put a
 *     metric that they suggest into it;
 *   - a query with results, or on another system, is not asked about, and a
 *     refresh does not ask again;
 *   - a public dashboard says only that there is no data.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000005231";
const DASHBOARD_ID: string = "db000000-0000-4000-8000-000000022007";

const APP_PATH: string = `/dashboard/${PROJECT_ID}/dashboards/${DASHBOARD_ID}`;
const PROMQL_PATH: string = `/dashboard/${PROJECT_ID}/metrics/promql`;
const PUBLIC_PATH: string = `/public-dashboard/${DASHBOARD_ID}`;

// The widgets of Fixture/EmptyQueriesBoard.js, by their ids.
const widgetId: (index: string) => string = (index: string): string => {
  return `c0000000-0000-4000-8000-000022007a${index}`;
};

const REQUESTS: string = widgetId("01");
const VISITS: string = widgetId("02");
const PAID: string = widgetId("03");
const STANDBY: string = widgetId("04");
const STOCK: string = widgetId("05");
const CPU: string = widgetId("06");
const ERRORS: string = widgetId("07");
const ORDERS: string = widgetId("08");
const PUTS: string = widgetId("09");
const LATENCY: string = widgetId("10");

const MISTYPED: string = "sum(rate(http_requsts_total[5m]))";
const CORRECTED: string = "sum(rate(http_requests_total[5m]))";

// What each empty widget says of its query.
const REASONS: Array<{ id: string; query: string; reason: string }> = [
  {
    id: REQUESTS,
    query: MISTYPED,
    reason:
      "There is no metric called http_requsts_total. Did you mean http_requests_total or http_requests_in_flight?",
  },
  {
    id: CPU,
    query: 'max(system_cpu_utilization_ratio{hst="checkout-1"})',
    reason:
      "system_cpu_utilization_ratio has no label hst. It has host_id, host_name, host_arch, state, cpu and 6 other labels.",
  },
  {
    id: ERRORS,
    query: "sum by (job) (rate(checkout_errors_total[5m]))",
    reason: "checkout_errors_total exists, but has no data in this time range.",
  },
  {
    id: ORDERS,
    query: "rate(orders_placed_total[1m])",
    reason:
      "rate() needs at least two data points in its range, and orders_placed_total has fewer in [1m]. Try [5m].",
  },
  {
    id: PUTS,
    query: 'sum by (job) (rate(http_requests_total{method="PUT"}[5m]))',
    reason:
      'http_requests_total has data at the end of this time range, but none with method="PUT".',
  },
  {
    id: LATENCY,
    query:
      "histogram_quantile(0.95, sum by (job) (rate(checkout_duration_seconds_bucket[5m])))",
    reason:
      "histogram_quantile() needs the label le, and this query leaves it out. Group by it too, as in sum by (le) (...).",
  },
  {
    id: VISITS,
    query: "sum(visits_total)",
    reason: "There is no metric called visits_total.",
  },
];

// What the query with a result answers, in English or in Persian digits.
const PAID_NUMBER: RegExp = /^(42|۴۲)$/;

// The marks that hold a name apart in a sentence read from the right.
const ISOLATES: RegExp = /[\u2066-\u2069]/g;

// Why a widget is empty, under or in the place of its "No data".
const reasonIn: (scope: Page | Locator) => Locator = (
  scope: Page | Locator,
): Locator => {
  return scope.locator(
    '[data-testid="dashboard-widget-no-data-reason"], [data-testid="chart-no-data-reason"]',
  );
};

// All of the reasons, where a query is written.
const noteIn: (scope: Page | Locator) => Locator = (
  scope: Page | Locator,
): Locator => {
  return scope.getByTestId("empty-promql-reasons");
};

const numberIn: (scope: Page | Locator) => Locator = (
  scope: Page | Locator,
): Locator => {
  return scope.getByTestId("value-widget-number");
};

// A widget that says the number of a query with results, by which it is drawn.
const paidIsDrawn: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  await expect(numberIn(widgetTitled(page, PAID))).toHaveText(PAID_NUMBER, {
    timeout: 60000,
  });
};

const openApp: (page: Page, search?: string) => Promise<void> = async (
  page: Page,
  search?: string,
): Promise<void> => {
  await page.goto(`${APP_PATH}${search || ""}`);
  await paidIsDrawn(page);

  for (const { id } of REASONS) {
    await expect(reasonIn(widgetTitled(page, id)), id).toBeVisible();
  }
};

const openPromQLTab: (page: Page, search: string) => Promise<void> = async (
  page: Page,
  search: string,
): Promise<void> => {
  await page.goto(`${PROMQL_PATH}?${search}`);
  await press(page.getByTestId("promql-run-query"));
};

/*
 * Each reason is whole inside its widget: none of it past the widget's edges,
 * and none of it left out.
 */
const expectEachToBeWhole: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  for (const { id } of REASONS) {
    const reason: Locator = reasonIn(widgetTitled(page, id));
    const [frame, words] = (await boxesInOneFrame([
      widgetTitled(page, id),
      reason,
    ])) as [FrameBox, FrameBox];

    expect(words.x, id).toBeGreaterThanOrEqual(frame.x);
    expect(words.y, id).toBeGreaterThanOrEqual(frame.y);
    expect(words.x + words.width, id).toBeLessThanOrEqual(
      frame.x + frame.width,
    );
    expect(words.y + words.height, id).toBeLessThanOrEqual(
      frame.y + frame.height,
    );
    expect(
      await reason.evaluate((element: Element): boolean => {
        return (
          element.scrollHeight > element.clientHeight + 1 ||
          element.scrollWidth > element.clientWidth + 1
        );
      }),
      `${id} is cut`,
    ).toBe(false);
  }
};

const expectEachToBeLegible: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  for (const { id } of REASONS) {
    expect(await lowContrastTextsIn(widgetTitled(page, id)), id).toEqual([]);
  }
};

keepToTheFixture();

test.describe("a dashboard's empty widgets", () => {
  test("each say why, and nothing is asked of a query with results, with words of its own, or on another system", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page);

    for (const { id, reason } of REASONS) {
      await expect(reasonIn(widgetTitled(page, id)), id).toHaveText(reason);
    }

    await expectEachToBeWhole(page);
    await expectEachToBeLegible(page);

    // The least of the tiles has room for the reason, and not for more.
    await expect(widgetTitled(page, VISITS)).toHaveText(
      "There is no metric called visits_total.",
    );
    // The others say what there is none of, and then why.
    await expect(widgetTitled(page, CPU)).toContainText(
      /No data for the selected time range\s*system_cpu_utilization_ratio has/,
    );

    await expect(numberIn(widgetTitled(page, STANDBY))).toHaveText(
      "NO STANDBY",
    );
    await expect(widgetTitled(page, STOCK)).toContainText(
      "No data for the selected time range",
    );

    for (const id of [PAID, STANDBY, STOCK]) {
      await expect(reasonIn(widgetTitled(page, id)), id).toHaveCount(0);
    }

    // Once each, though a widget is drawn many times.
    expect([...(await record(page)).explained!].sort()).toEqual(
      REASONS.map(({ query }: { query: string }): string => {
        return query;
      }).sort(),
    );

    await shoot(page, testInfo, "empty-queries-board");
  });

  test("are as legible in the dark theme", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page, "?theme=dark");
    await expectEachToBeLegible(page);
    await shoot(page, testInfo, "empty-queries-board-dark");
  });

  test("ask why once: a refresh reads their data alone", async ({
    page,
  }: {
    page: Page;
  }) => {
    const timesAsked: () => Promise<number> = async (): Promise<number> => {
      return (await record(page)).asked!.filter((query: string): boolean => {
        return query === MISTYPED;
      }).length;
    };

    await openApp(page);

    const before: number = await timesAsked();

    for (let refresh: number = 1; refresh <= 2; refresh++) {
      await press(page.getByRole("button", { name: "Refresh now" }));
      await seen(page, REQUESTS);
      await expect.poll(timesAsked).toBe(before + refresh);
      await expect(reasonIn(widgetTitled(page, REQUESTS))).toHaveText(
        REASONS[0]!.reason,
      );
    }

    expect((await record(page)).explained).toHaveLength(REASONS.length);
  });

  test("say it in German, whole", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page, "?lang=de");

    // German is longer than English; the tile gives it all of its room.
    await expect(reasonIn(widgetTitled(page, REQUESTS))).toHaveText(
      "Es gibt keine Metrik namens http_requsts_total. Meinten Sie http_requests_total oder http_requests_in_flight?",
    );
    await expect(reasonIn(widgetTitled(page, ERRORS))).toHaveText(
      german("{{metric}} exists, but has no data in this time range.").replace(
        "{{metric}}",
        "checkout_errors_total",
      ),
    );
    await expectEachToBeWhole(page);
    await shoot(page, testInfo, "empty-queries-board-de");
  });

  test("say it in Persian, with every name of a query as it is written", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openApp(page, "?lang=fa");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");

    const said: string = (
      await reasonIn(widgetTitled(page, REQUESTS)).innerText()
    ).replace(ISOLATES, "");

    for (const name of [
      "http_requsts_total",
      "http_requests_total",
      "http_requests_in_flight",
    ]) {
      expect(said).toContain(name);
    }

    expect(said).not.toContain("There is no metric");
    await expectEachToBeWhole(page);
    await shoot(page, testInfo, "empty-queries-board-fa");
  });
});

test.describe("a widget's settings", () => {
  test("say why under the query, and a metric they suggest is one click away from its number", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    atDesktopOnly();
    await openApp(page);
    await enterEditMode(page);

    const modal: Locator = await openSettings(page, REQUESTS);
    const editor: Locator = modal.locator("textarea").first();

    await expect(editor).toHaveValue(MISTYPED);
    await noteIn(modal).scrollIntoViewIfNeeded();
    await expect(noteIn(modal)).toHaveText(
      "There is no metric called http_requsts_total. Did you mean http_requests_total http_requests_in_flight?",
    );
    expect(await lowContrastTextsIn(noteIn(modal))).toEqual([]);

    // Under the query that it is about.
    const [query, note] = (await boxesInOneFrame([editor, noteIn(modal)])) as [
      FrameBox,
      FrameBox,
    ];

    expect(note.y).toBeGreaterThanOrEqual(query.y + query.height);
    expect(note.y - (query.y + query.height)).toBeLessThan(24);
    await shoot(page, testInfo, "empty-queries-settings", modal);

    await press(
      noteIn(modal).getByRole("button", {
        name: "http_requests_total",
        exact: true,
      }),
    );

    await expect(editor).toHaveValue(CORRECTED);
    await expect(noteIn(modal)).toHaveCount(0);
    // The Live Preview has its number at once.
    await expect(numberIn(modal)).toHaveText("42");

    await applyAndSave(page, modal);
    expect(await savedArgumentsOf(page, REQUESTS)).toMatchObject({
      title: "Requests per second",
      query: { query: CORRECTED },
    });

    // Everyone opens it so.
    await page.reload();
    await expect(numberIn(widgetTitled(page, REQUESTS))).toHaveText("42");
  });

  test("of a widget with results say nothing of the kind", async ({
    page,
  }: {
    page: Page;
  }) => {
    atDesktopOnly();
    await openApp(page);
    await enterEditMode(page);

    const modal: Locator = await openSettings(page, PAID);

    await expect(numberIn(modal)).toHaveText("42");
    await expect(noteIn(modal)).toHaveCount(0);
    expect((await record(page)).explained).toHaveLength(REASONS.length);
  });
});

test.describe("the PromQL tab", () => {
  test("says why under the query, and runs it with a metric it suggests", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openPromQLTab(page, `query=${encodeURIComponent(MISTYPED)}`);

    const result: Locator = page.getByTestId("promql-result");
    const suggested: Locator = noteIn(page).getByRole("button");

    await expect(result).toContainText(
      "No series matched this query in the time range.",
    );
    await expect(noteIn(page)).toHaveText(
      "There is no metric called http_requsts_total. Did you mean http_requests_total http_requests_in_flight?",
    );
    await expect(suggested).toHaveText([
      "http_requests_total",
      "http_requests_in_flight",
    ]);
    expect(await lowContrastTextsIn(noteIn(page))).toEqual([]);

    if (testInfo.project.name === "mobile-chromium") {
      // A finger can hit either, and not both.
      const [first, second] = (await boxesInOneFrame([
        suggested.first(),
        suggested.last(),
      ])) as [FrameBox, FrameBox];

      expect(first.height).toBeGreaterThanOrEqual(44);
      expect(second.height).toBeGreaterThanOrEqual(44);
      expect(
        second.y >= first.y + first.height || second.x >= first.x + first.width,
      ).toBe(true);
    }

    await shoot(page, testInfo, "empty-queries-promql");
    await press(suggested.first());

    await expect(page.getByTestId("promql-query-editor")).toHaveValue(
      CORRECTED,
    );
    await expect(result.locator("svg.recharts-surface").first()).toBeVisible();
    await expect(noteIn(page)).toHaveCount(0);
    expect((await record(page)).explained).toEqual([MISTYPED]);
  });

  test("a table is told of the end of the time range, in the dark theme", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openPromQLTab(
      page,
      `theme=dark&view=table&query=${encodeURIComponent(
        'http_requests_total{method="PUT"}',
      )}`,
    );

    // Nothing is known of a query that the fixture has no reason for.
    await expect(page.getByTestId("promql-result")).toContainText(
      "No series matched this query",
    );
    await expect(noteIn(page)).toHaveCount(0);

    await page
      .getByTestId("promql-query-editor")
      .fill('sum by (job) (rate(http_requests_total{method="PUT"}[5m]))');
    await press(page.getByTestId("promql-run-query"));
    await expect(noteIn(page)).toHaveText(
      'http_requests_total has data at the end of this time range, but none with method="PUT".',
    );
    expect(await lowContrastTextsIn(noteIn(page))).toEqual([]);
    await shoot(page, testInfo, "empty-queries-promql-dark");
  });
});

test.describe("on a public dashboard", () => {
  // keepToTheFixture() holds that the page asks for nothing the server refuses.
  test("a visitor is told that there is no data, and nothing of the project's metrics", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.goto(PUBLIC_PATH);
    await paidIsDrawn(page);

    for (const [id, words] of [
      [REQUESTS, "No data for the selected time range"],
      [CPU, "No data for the selected time range"],
      [ERRORS, "No data available"],
      [ORDERS, "No data available"],
      [PUTS, "No rows returned."],
      [LATENCY, "No rows returned."],
      [VISITS, "No data for the selected time range"],
    ] as Array<[string, string]>) {
      await expect(widgetTitled(page, id), id).toContainText(words);
      await expect(reasonIn(widgetTitled(page, id)), id).toHaveCount(0);
      await expect(widgetTitled(page, id), id).not.toContainText("http_");
    }

    await shoot(page, testInfo, "public-empty-queries-board");
  });
});
