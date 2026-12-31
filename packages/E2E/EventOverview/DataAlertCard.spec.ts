import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import { SUPPORTED_DASHBOARD_LANGUAGE_CODES } from "Common/Types/Dashboard/DashboardLanguage";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
import fs from "fs/promises";
import path from "path";
import { cardBodyMisfits } from "../SuiteHelpers/CardBodyFit";
import { boxesInOneFrame } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { withUnit } from "../SuiteHelpers/NoBreakSpaces";

/*
 * An alert's Data card (Components/DataObservability/DataAlertLineage):
 * what a data monitor's alert is about, the alert upstream it is a
 * consequence of, the services that write its table and their changes
 * around it - and, on a cause's page, the alerts downstream it caused. Drawn
 * only for an alert a data monitor raised. Each of its reads stands alone:
 * one that fails or is refused leaves out only what it would have shown,
 * never the rest of the card, and never the page. Under it, the alert's
 * Lineage card (AlertLineageDiagram): its table drawn with the one it is
 * built from, the way to its cause, or to the alert it caused, picked out -
 * and for an alert from a check on one column, that column followed; for a
 * cause on the pipeline on its arrow, the arrow's label saying Cause, just
 * over the arrow, in words that read on a light page and a dark one, and in
 * view when the drawing opens on a phone. What each card holds starts under
 * its title (#6555, SuiteHelpers/CardBodyFit); a lineage card's two chips
 * stay inside the card in every language, the second ending in "..." in
 * German, Dutch, Russian and Japanese (#6851), or, left too little room for
 * a few letters, moving out of view, said under the pointer (#6957); and
 * Tab onto a card outside the drawing moves the drawing to show it, never
 * React Flow's pane (#6779).
 *
 * On the Event Overview fixture's alerts #311 and #310 (Fixture/Fixture.js,
 * ?data= and ?fail=data-alert / data-writers / data-changes), with the clock
 * pinned and the network fenced; afterEach fails a test on an uncaught page
 * error, or on anything the fixture does not model.
 */

const PORT: string = process.env["EVENT_OVERVIEW_FIXTURE_PORT"] || "4222";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-14T18:20:00.000Z");
const DASHBOARD: string = `/dashboard/${PROJECT_ID}`;

function uuid(prefix: string, suffix: number): string {
  return `${prefix}-0000-4000-8000-${String(suffix).padStart(12, "0")}`;
}

const ALERT_ID: string = uuid("30000000", 311);
const ALERT_PATH: string = `${DASHBOARD}/alerts/${ALERT_ID}`;
const CAUSE_PATH: string = `${DASHBOARD}/alerts/${uuid("30000000", 310)}`;
const CAUSE_TABLE_PATH: string = `${DASHBOARD}/data-observability/tables/${uuid("8b000000", 1)}`;
const TABLE_PATH: string = `${DASHBOARD}/data-observability/tables/${uuid("8b000000", 2)}`;

const TABLE_NAME: string = "payments.ledger_entries · Payments warehouse";
const CAUSE_TABLE_NAME: string =
  "payments.provider_callbacks · Payments warehouse";
const CAUSE_NAME: string =
  "#310 Payment provider callback retries above 50/min";
const ALERT_NAME: string = "#311 Payment webhook 5xx rate above 5%";
const STARTED_ACKNOWLEDGED: string =
  "That alert was open first, on what this one's table or pipeline is built from, so this alert started acknowledged: nobody was paged twice.";
const NO_CHANGES: string =
  "No deploy or other change of these services in the day before the alert.";
/*
 * Written By: both services that write the table, last seen first, how long
 * ago each was seen held to its unit by a no-break space (#8669), which a
 * pattern matches as written.
 */
const WRITTEN_BY: Array<RegExp> = [
  new RegExp(
    `^payments-webhooks\\s*4,120 writes, 37 failed, in the hour last seen ${withUnit(15, "minutes")} ago$`,
  ),
  new RegExp(
    `^checkout-api\\s*860 writes, 0 failed, in the hour last seen ${withUnit(30, "minutes")} ago$`,
  ),
];

const CAUSE_TABLE_CARD: string = `table:${uuid("8b000000", 1)}`;
const TABLE_CARD: string = `table:${uuid("8b000000", 2)}`;
const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/event-overview-ui",
);

const pageErrors: Map<Page, Array<string>> = new Map();

const COLOUR_CHANNELS: RegExp = /[\d.]+/g;

// WCAG's relative luminance of an rgb()/rgba() colour, its alpha left out.
function relativeLuminance(color: string): number {
  const channels: Array<number> = (color.match(COLOUR_CHANNELS) || [])
    .slice(0, 3)
    .map((value: string): number => {
      const channel: number = Number(value) / 255;
      return channel <= 0.03928
        ? channel / 12.92
        : Math.pow((channel + 0.055) / 1.055, 2.4);
    });

  return (
    0.2126 * (channels[0] || 0) +
    0.7152 * (channels[1] || 0) +
    0.0722 * (channels[2] || 0)
  );
}

function contrastRatio(foreground: string, background: string): number {
  const first: number = relativeLuminance(foreground);
  const second: number = relativeLuminance(background);
  return (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05);
}

// What WCAG AA asks of words smaller than 18px: an arrow's label is 10px.
const AA_TEXT_CONTRAST: number = 4.5;

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing the page asks for may leave the fixture server.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());
    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }
    await route.abort();
  });

  await page.clock.setFixedTime(NOW);
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);

  const unhandled: Array<unknown> = await page
    .evaluate((): Array<unknown> => {
      const state: { unhandled?: Array<unknown> } | undefined = (
        window as unknown as {
          __eventOverviewFixture?: { unhandled?: Array<unknown> };
        }
      ).__eventOverviewFixture;
      return JSON.parse(JSON.stringify(state?.unhandled || []));
    })
    .catch((): Array<unknown> => {
      return [];
    });
  expect(unhandled, "requests the fixture does not model").toEqual([]);
});

async function open(
  page: Page,
  pagePath: string,
  query: string = "",
): Promise<void> {
  await page.setViewportSize({ width: 1280, height: 1000 });
  // DataAlertLineage lives on the Telemetry & AI tab of the tabbed overview.
  const fullQuery: string = query
    ? `${query}&tab=telemetry-ai`
    : "tab=telemetry-ai";
  await page.goto(`${pagePath}?${fullQuery}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
  await expect(page.getByRole("heading", { level: 1 })).toBeVisible({
    timeout: 30000,
  });
}

function cardTitled(page: Page, title: string): Locator {
  return page.getByTestId("card").filter({
    has: page.getByRole("heading", { level: 2, name: title, exact: true }),
  });
}

function dataCard(page: Page): Locator {
  return cardTitled(page, "Data");
}

function impactCard(page: Page): Locator {
  return cardTitled(page, "Downstream Impact");
}

function lineageCard(page: Page): Locator {
  return cardTitled(page, "Lineage");
}

// A card of the lineage drawing, by the id the drawing gives it.
function lineageNode(card: Locator, nodeId: string): Locator {
  return card.locator(`[data-node-id="${nodeId}"]`);
}

// How many times the page asked for an alert's lineage.
async function lineageReads(page: Page, alertId: string): Promise<number> {
  return page.evaluate((id: string): number => {
    const state: { apiRequests?: Array<{ url: string }> } =
      (
        window as unknown as {
          __eventOverviewFixture?: { apiRequests?: Array<{ url: string }> };
        }
      ).__eventOverviewFixture || {};
    return (state.apiRequests || []).filter((request: { url: string }) => {
      return request.url.endsWith(`/data-observability/alerts/${id}/lineage`);
    }).length;
  }, alertId);
}

// One part of the Data card, by its label: About, Written By...
function part(card: Locator, label: string): Locator {
  return card.locator("dl > div").filter({
    has: card.page().getByText(label, { exact: true }),
  });
}

// The changes of the services that write a table: an analytics table.
const CHANGE_EVENTS: string = "ChangeEventV1";

type RecordedRead = {
  modelName: string;
  analytics?: boolean;
  query: unknown;
};

// The list reads the fixture answered, of one model.
async function reads(
  page: Page,
  modelName: string,
): Promise<Array<RecordedRead>> {
  return page.evaluate((name: string): Array<RecordedRead> => {
    const state: { listRequests?: Array<RecordedRead> } =
      (
        window as unknown as {
          __eventOverviewFixture?: { listRequests?: Array<RecordedRead> };
        }
      ).__eventOverviewFixture || {};
    return JSON.parse(
      JSON.stringify(
        (state.listRequests || []).filter((request: RecordedRead) => {
          return request.modelName === name;
        }),
      ),
    );
  }, modelName);
}

async function dataAlertQueries(page: Page): Promise<Array<unknown>> {
  return (await reads(page, "DataAlert")).map((request: RecordedRead) => {
    return request.query;
  });
}

/*
 * Lets the page draw what its reads answered: a frame, then a task, so a
 * card that was going to be drawn is there to be seen before a test says it
 * is not.
 */
async function settle(page: Page): Promise<void> {
  await page.evaluate(async (): Promise<void> => {
    await new Promise<void>((resolve: () => void) => {
      requestAnimationFrame(() => {
        setTimeout(resolve, 0);
      });
    });
  });
}

const OWN_DATA_ALERT_QUERY: unknown = {
  alertId: { _type: "ObjectID", value: ALERT_ID },
};
const CAUSED_DATA_ALERTS_QUERY: unknown = {
  causeAlertId: { _type: "ObjectID", value: ALERT_ID },
};

test.describe("an alert's Data card", () => {
  test("an alert no data monitor raised asks for its data alert and what it caused, and draws neither card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH);

    await expect
      .poll(async (): Promise<Array<unknown>> => {
        return dataAlertQueries(page);
      })
      .toEqual(
        expect.arrayContaining([
          OWN_DATA_ALERT_QUERY,
          CAUSED_DATA_ALERTS_QUERY,
        ]),
      );
    await settle(page);

    await expect(dataCard(page)).toHaveCount(0);
    await expect(impactCard(page)).toHaveCount(0);
    // Nothing more is read for an alert that is no data alert.
    expect(await reads(page, "DataAssetUsage")).toEqual([]);
    expect(await reads(page, CHANGE_EVENTS)).toEqual([]);
  });

  test("a refused data alert read draws nothing and leaves the rest of the page whole (?fail=data-alert)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "fail=data-alert");

    await expect
      .poll(async (): Promise<Array<unknown>> => {
        return dataAlertQueries(page);
      })
      .toEqual(expect.arrayContaining([OWN_DATA_ALERT_QUERY]));
    await settle(page);

    await expect(dataCard(page)).toHaveCount(0);
    await expect(impactCard(page)).toHaveCount(0);
    // The rest of the overview page (Alert Feed on Overview & Timeline) is drawn as ever.
    await page.getByRole("tab", { name: "Overview & Timeline" }).click();
    await expect(cardTitled(page, "Alert Feed")).toBeVisible();
  });

  test("a data alert's card says what it is about, the alert upstream that caused it, who writes its table and what changed (?data=table)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table");

    const card: Locator = dataCard(page);
    await expect(card).toBeVisible();

    // About: the table, linked to its page.
    await expect(
      part(card, "About").getByRole("link", { name: TABLE_NAME }),
    ).toHaveAttribute("href", TABLE_PATH);

    // Caused Upstream: alert #310, linked, and why this one started acknowledged.
    const cause: Locator = part(card, "Caused Upstream");
    await expect(cause.getByRole("link", { name: CAUSE_NAME })).toHaveAttribute(
      "href",
      CAUSE_PATH,
    );
    await expect(cause).toContainText(STARTED_ACKNOWLEDGED);

    // Written By: both services that write the table, last seen first.
    await expect(part(card, "Written By").locator("dd > div")).toHaveText(
      WRITTEN_BY,
    );

    // Changes Around It: payments-webhooks' deploy, eight minutes before.
    const changes: Locator = part(card, "Changes Around It");
    await expect(changes.locator("dd > div")).toHaveText([
      /Deployed payments-webhooks v2\.14\.0\s*payments-webhooks$/,
    ]);
    await expect(changes).not.toContainText(NO_CHANGES);

    // This alert caused nothing downstream.
    await expect(impactCard(page)).toHaveCount(0);
  });

  test("with its writers' changes refused, the card still says what it is about, its cause and who writes the table, and nothing of changes (?data=table&fail=data-changes)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&fail=data-changes");

    const card: Locator = dataCard(page);
    await expect(
      part(card, "About").getByRole("link", { name: TABLE_NAME }),
    ).toBeVisible();
    await expect(
      part(card, "Caused Upstream").getByRole("link", { name: CAUSE_NAME }),
    ).toBeVisible();
    await expect(part(card, "Written By").locator("dd > div")).toHaveText(
      WRITTEN_BY,
    );

    // The changes were asked for, and refused.
    expect(await reads(page, CHANGE_EVENTS)).toHaveLength(1);

    // So the card says nothing of them - not that there were none.
    await expect(part(card, "Changes Around It")).toHaveCount(0);
    await expect(card).not.toContainText(NO_CHANGES);
    await expect(card).not.toContainText("Deployed payments-webhooks v2.14.0");
  });

  test("when who writes its table cannot be read, the card still says what it is about and what caused it (?data=table&fail=data-writers)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&fail=data-writers");

    const card: Locator = dataCard(page);
    await expect(
      part(card, "About").getByRole("link", { name: TABLE_NAME }),
    ).toHaveAttribute("href", TABLE_PATH);
    await expect(
      part(card, "Caused Upstream").getByRole("link", { name: CAUSE_NAME }),
    ).toHaveAttribute("href", CAUSE_PATH);

    // The writers were asked for, and the read failed.
    expect(await reads(page, "DataAssetUsage")).toHaveLength(1);

    // So neither they nor their changes are told, and no changes are read.
    await expect(part(card, "Written By")).toHaveCount(0);
    await expect(part(card, "Changes Around It")).toHaveCount(0);
    expect(await reads(page, CHANGE_EVENTS)).toEqual([]);
  });

  test("the cause's page lists the alert it caused downstream, on the table built from its own (?data=table)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, CAUSE_PATH, "data=table");

    const impact: Locator = impactCard(page);
    await expect(impact).toBeVisible();
    await expect(
      impact.getByRole("link", { name: TABLE_NAME }),
    ).toHaveAttribute("href", TABLE_PATH);
    await expect(
      impact.getByRole("link", { name: ALERT_NAME }),
    ).toHaveAttribute("href", ALERT_PATH);

    // Its own card: about the table upstream, caused by nothing upstream of it.
    const card: Locator = dataCard(page);
    await expect(
      part(card, "About").getByRole("link", { name: CAUSE_TABLE_NAME }),
    ).toHaveAttribute("href", CAUSE_TABLE_PATH);
    await expect(part(card, "Caused Upstream")).toHaveCount(0);
  });
});

test.describe("an alert's Lineage card", () => {
  test("draws the alert's table and the table it is built from, the way up to its cause picked out (?data=table)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table");

    const card: Locator = lineageCard(page);
    await expect(card).toBeVisible({ timeout: 30000 });
    await expect(card).toContainText(
      "The way up to the alert that caused this one is highlighted.",
    );

    // The alert's own table says whose page it is on; the table of its cause is marked Cause.
    await expect(lineageNode(card, TABLE_CARD)).toContainText(
      "payments.ledger_entries",
    );
    await expect(lineageNode(card, TABLE_CARD)).toContainText("This alert");
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).toHaveAttribute(
      "data-role",
      "Cause",
    );
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).toContainText(
      "payments.provider_callbacks",
    );
    await expect(card.getByTestId("lineage-edge-halo")).toHaveCount(1);
    // The sentence saying the way is highlighted starts with the way's own mark; the legend leaves the ways to it.
    await expect(
      card
        .getByTestId("lineage-highlight-notes")
        .getByTestId("lineage-highlight-mark"),
    ).toHaveCount(1);
    await expect(card.getByTestId("lineage-legend")).toContainText(
      "Pipeline run",
    );
    await expect(card.getByTestId("lineage-legend")).not.toContainText("cause");
    await expect(
      card.getByRole("button", { name: "Explore Lineage" }),
    ).toBeVisible();

    // The drawing opens with the cause's card in view, and the alert's own.
    const [canvas, ...nodeBoxes] = await boxesInOneFrame([
      card.getByTestId("lineage-graph"),
      lineageNode(card, CAUSE_TABLE_CARD),
      lineageNode(card, TABLE_CARD),
    ]);

    for (const box of nodeBoxes) {
      expect(box.x).toBeGreaterThanOrEqual(canvas!.x);
      expect(box.x + box.width).toBeLessThanOrEqual(canvas!.x + canvas!.width);
    }

    // Under the Data card, asked for once.
    const [dataBox, lineageBox] = await boxesInOneFrame([dataCard(page), card]);
    expect(lineageBox!.y).toBeGreaterThan(dataBox!.y);
    expect(await lineageReads(page, ALERT_ID)).toBe(1);

    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await card.scrollIntoViewIfNeeded();
    await page.mouse.move(0, 0);
    await card.screenshot({
      path: path.join(SCREENSHOTS, "data-alert-lineage-synthetic.png"),
      animations: "disabled",
    });
  });

  test("an alert from a check on one column opens with that column followed, beside the way to its cause (?data=table&check=column)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&check=column");

    const card: Locator = lineageCard(page);
    await expect(card).toBeVisible({ timeout: 30000 });

    // The picker names the check's column, the sentence says it is followed, each card on its way names it there.
    await expect(card.getByTestId("lineage-column")).toContainText(
      "provider_reference",
    );
    await expect(card.getByTestId("lineage-column-notes")).toContainText(
      "provider_reference is highlighted where it comes from and where it goes.",
    );
    await expect(
      lineageNode(card, TABLE_CARD).getByTestId("lineage-card-columns"),
    ).toHaveText("provider_reference");
    await expect(
      lineageNode(card, CAUSE_TABLE_CARD).getByTestId("lineage-card-columns"),
    ).toHaveText("callback_reference");

    // The way to its cause stays picked out, its card still marked Cause.
    await expect(card).toContainText(
      "The way up to the alert that caused this one is highlighted.",
    );
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).toHaveAttribute(
      "data-role",
      "Cause",
    );
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).not.toHaveAttribute(
      "data-dimmed",
      "true",
    );
    expect(await lineageReads(page, ALERT_ID)).toBe(1);
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    /*
     * One block of sentences right over the drawing, under what lies each
     * way and the picker: the alert's way, then the column's, their marks
     * one over the other.
     */
    const [summary, picker, ways, column, graph] = await boxesInOneFrame([
      card.getByTestId("lineage-summary"),
      card.getByTestId("lineage-column"),
      card.getByTestId("lineage-highlight-notes"),
      card.getByTestId("lineage-column-notes"),
      card.getByTestId("lineage-graph"),
    ]);
    expect(ways!.y).toBeGreaterThanOrEqual(summary!.y + summary!.height);
    expect(ways!.y).toBeGreaterThanOrEqual(picker!.y + picker!.height);
    expect(column!.y).toBeGreaterThanOrEqual(ways!.y + ways!.height);
    expect(graph!.y).toBeGreaterThanOrEqual(column!.y + column!.height);
    const marks: Array<{ x: number }> = await boxesInOneFrame([
      card
        .getByTestId("lineage-highlight-notes")
        .getByTestId("lineage-highlight-mark"),
      card
        .getByTestId("lineage-column-notes")
        .getByTestId("lineage-highlight-mark"),
    ]);
    expect(Math.abs(marks[0]!.x - marks[1]!.x)).toBeLessThan(1);

    // The picker has room for the check's column's whole name beside its controls.
    await expect
      .poll(async (): Promise<boolean> => {
        return card
          .getByTestId("lineage-column")
          .getByTestId("dropdown-value-label")
          .evaluate((element: HTMLElement): boolean => {
            return element.scrollWidth <= element.clientWidth;
          });
      })
      .toBe(true);
    // On a phone it takes the whole line, as wide as the drawing under it.
    await page.setViewportSize({ width: 390, height: 1000 });
    await expect
      .poll(async (): Promise<number> => {
        const [picker, drawing] = await boxesInOneFrame([
          card.getByTestId("lineage-column"),
          card.getByTestId("lineage-graph"),
        ]);
        return Math.round(Math.abs(picker!.width - drawing!.width));
      })
      .toBe(0);
    /*
     * And the check's column's whole name fits there too: with the card's
     * body no longer padded inside the card's own padding (#6555), the line
     * is 48px wider than the 236px that cut provider_reference by 3px.
     */
    await expect
      .poll(async (): Promise<boolean> => {
        return card
          .getByTestId("lineage-column")
          .getByTestId("dropdown-value-label")
          .evaluate((element: HTMLElement): boolean => {
            return element.scrollWidth <= element.clientWidth;
          });
      })
      .toBe(true);
    await page.setViewportSize({ width: 1280, height: 1000 });

    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await card.scrollIntoViewIfNeeded();
    await page.mouse.move(0, 0);
    await card.screenshot({
      path: path.join(SCREENSHOTS, "data-alert-lineage-column-synthetic.png"),
      animations: "disabled",
    });

    // Cleared: the column is no longer named on the cards, and the cause still is.
    await card
      .getByTestId("lineage-column")
      .locator(".ou-select__clear-indicator")
      .dispatchEvent("mousedown", { button: 0 });
    await expect(card.getByTestId("lineage-column-notes")).toHaveCount(0);
    await expect(card.getByTestId("lineage-card-columns")).toHaveCount(0);
    await expect(card.getByTestId("lineage-column")).toContainText(
      "Follow a column",
    );
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).toHaveAttribute(
      "data-role",
      "Cause",
    );
  });

  /*
   * A cause on the pipeline drawn on the arrow, its name longer than the
   * label's room (LINEAGE_EDGE_LABEL_MAX_WIDTH, 84px, in LineageGraphModel):
   * the name is cut at its end and the word the cause's card says sits
   * whole under it, inside that room, in the longest of the languages'
   * words (German) and right to left (Persian, Arabic), on a phone and dark
   * too. The arrow runs level - its two cards side by side - so the label
   * sits just over it, clear of it; its words read on the page's ground;
   * and on a phone the drawing opens with the whole label in view.
   */
  const CAUSE_LABEL_ROOM: number = 84;
  // As tall as the drawing takes a label to be (LINEAGE_EDGE_LABEL_MAX_HEIGHT).
  const CAUSE_LABEL_HEIGHT: number = 36;

  for (const look of [
    { language: "en", word: "Cause", width: 1280, theme: "light" },
    { language: "de", word: "Ursache", width: 1280, theme: "dark" },
    { language: "fa", word: "علت", width: 390, theme: "dark" },
    { language: "en", word: "Cause", width: 390, theme: "light" },
    { language: "ar", word: "السبب", width: 1024, theme: "light" },
  ] as Array<{
    language: string;
    word: string;
    width: number;
    theme: "light" | "dark";
  }>) {
    test(`a cause on the pipeline on its arrow: the arrow says ${look.word} under the pipeline's name, inside the label's room (?data=table&cause=pipeline, ${look.language}, ${look.width}px, ${look.theme})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        ALERT_PATH,
        `data=table&cause=pipeline${
          look.language === "en" ? "" : `&lang=${look.language}&dir=auto`
        }${look.theme === "dark" ? "&theme=dark" : ""}`,
      );
      await page.setViewportSize({ width: look.width, height: 1000 });

      const label: Locator = page.getByTestId("lineage-edge-label");
      await expect(label).toBeVisible({ timeout: 30000 });
      await expect(label).toHaveAttribute(
        "title",
        "payments_callbacks_hourly_sync",
      );
      await expect(label.getByTestId("lineage-edge-name")).toHaveText(
        "payments_callbacks_hourly_sync",
      );
      await expect(label.getByTestId("lineage-edge-cause")).toHaveText(
        look.word,
      );
      // The cause is the pipeline: no table's card is marked Cause.
      await expect(page.locator('[data-role="Cause"]')).toHaveCount(0);

      const fit: {
        labelWidth: number;
        labelHeight: number;
        nameCut: boolean;
        wordWhole: boolean;
        wordInside: boolean;
        wordUnderName: boolean;
      } = await label.evaluate((element: HTMLElement) => {
        const name: HTMLElement = element.querySelector(
          '[data-testid="lineage-edge-name"]',
        ) as HTMLElement;
        const word: HTMLElement = element.querySelector(
          '[data-testid="lineage-edge-cause"] [data-testid="pill-text"]',
        ) as HTMLElement;
        const box: DOMRect = element.getBoundingClientRect();
        const wordBox: DOMRect = word.getBoundingClientRect();
        const nameBox: DOMRect = name.getBoundingClientRect();

        return {
          // Layout width: the drawing's zoom does not change it.
          labelWidth: element.offsetWidth,
          labelHeight: element.offsetHeight,
          nameCut: name.scrollWidth > name.clientWidth,
          wordWhole: word.scrollWidth <= word.clientWidth,
          wordInside:
            wordBox.left >= box.left - 0.5 && wordBox.right <= box.right + 0.5,
          wordUnderName: wordBox.top >= nameBox.bottom - 0.5,
        };
      });

      expect(fit).toEqual({
        labelWidth: fit.labelWidth,
        labelHeight: fit.labelHeight,
        nameCut: true,
        wordWhole: true,
        wordInside: true,
        wordUnderName: true,
      });
      expect(fit.labelWidth).toBeLessThanOrEqual(CAUSE_LABEL_ROOM);
      expect(fit.labelHeight).toBeLessThanOrEqual(CAUSE_LABEL_HEIGHT);
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      // Just over the level arrow, clear of it and of its halo: the arrow and its head still show.
      await expect(label).toHaveAttribute("data-lineage-label-place", "over");
      const [labelBox, line] = await boxesInOneFrame([
        label,
        page.locator(".react-flow__edge-path"),
      ]);
      expect(line!.height).toBeLessThan(1);
      expect(labelBox!.y + labelBox!.height).toBeLessThanOrEqual(line!.y - 1);
      expect(labelBox!.x).toBeGreaterThan(line!.x);
      expect(labelBox!.x + labelBox!.width).toBeLessThan(line!.x + line!.width);

      // Its words read on its ground, on a light page and a dark one.
      const drawn: { text: string; background: string } = await label.evaluate(
        (element: HTMLElement): { text: string; background: string } => {
          const style: CSSStyleDeclaration = getComputedStyle(element);
          return { text: style.color, background: style.backgroundColor };
        },
      );
      expect(
        contrastRatio(drawn.text, drawn.background),
      ).toBeGreaterThanOrEqual(AA_TEXT_CONTRAST);

      /*
       * The drawing opens with the whole label in view, on a phone too: once
       * it has moved for the canvas's new width, a frame or two after it.
       */
      await expect
        .poll(async (): Promise<Record<string, boolean>> => {
          const [canvas, opened] = await boxesInOneFrame([
            page.getByTestId("lineage-graph"),
            label,
          ]);
          return {
            left: opened!.x >= canvas!.x,
            right: opened!.x + opened!.width <= canvas!.x + canvas!.width,
            top: opened!.y >= canvas!.y,
            bottom: opened!.y + opened!.height <= canvas!.y + canvas!.height,
          };
        }, "the sides of the drawing its label keeps inside of")
        .toEqual({ left: true, right: true, top: true, bottom: true });

      await fs.mkdir(SCREENSHOTS, { recursive: true });
      await label.scrollIntoViewIfNeeded();
      await page.mouse.move(0, 0);
      await page.getByTestId("lineage-graph").screenshot({
        path: path.join(
          SCREENSHOTS,
          `data-alert-lineage-cause-pipeline-${look.language}-${look.width}-${look.theme}.png`,
        ),
        animations: "disabled",
      });
    });
  }

  test("a cause on the pipeline on its arrow whose latest run failed: the arrow red, its name red and said failed under the pointer, Cause still under it (?data=table&cause=pipeline&run=failed)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&cause=pipeline&run=failed");

    const label: Locator = page.getByTestId("lineage-edge-label");
    await expect(label).toBeVisible({ timeout: 30000 });
    await expect(label).toHaveAttribute(
      "title",
      "payments_callbacks_hourly_sync failed",
    );
    await expect(label.getByTestId("lineage-edge-cause")).toHaveText("Cause");
    await expect(label).toHaveClass(/\btext-red-600\b/);
    await expect(page.locator(".react-flow__edge-path")).toHaveCSS(
      "stroke",
      "rgb(239, 68, 68)",
    );

    const drawn: { text: string; background: string } = await label.evaluate(
      (element: HTMLElement): { text: string; background: string } => {
        const style: CSSStyleDeclaration = getComputedStyle(element);
        return { text: style.color, background: style.backgroundColor };
      },
    );
    expect(drawn.text).toBe("rgb(220, 38, 38)");
    expect(contrastRatio(drawn.text, drawn.background)).toBeGreaterThanOrEqual(
      AA_TEXT_CONTRAST,
    );

    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await label.scrollIntoViewIfNeeded();
    await page.mouse.move(0, 0);
    await page.getByTestId("lineage-graph").screenshot({
      path: path.join(
        SCREENSHOTS,
        "data-alert-lineage-cause-pipeline-failed-en-1280-light.png",
      ),
      animations: "disabled",
    });
  });

  test("the cause's page draws the way down to the alert it caused (?data=table)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, CAUSE_PATH, "data=table");

    const card: Locator = lineageCard(page);
    await expect(card).toBeVisible({ timeout: 30000 });
    await expect(card).toContainText(
      "The way down to the alert this one caused is highlighted.",
    );
    await expect(lineageNode(card, TABLE_CARD)).toHaveAttribute(
      "data-role",
      "Consequence",
    );
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).toContainText(
      "This alert",
    );
  });

  test("an alert no data monitor raised has no Lineage card, and none is asked for", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH);

    await expect
      .poll(async (): Promise<Array<unknown>> => {
        return dataAlertQueries(page);
      })
      .toEqual(expect.arrayContaining([OWN_DATA_ALERT_QUERY]));
    await settle(page);

    await expect(lineageCard(page)).toHaveCount(0);
    expect(await lineageReads(page, ALERT_ID)).toBe(0);
  });

  test("with its data alert refused, no Lineage card is drawn and none is asked for (?data=table&fail=data-alert)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&fail=data-alert");

    await expect
      .poll(async (): Promise<Array<unknown>> => {
        return dataAlertQueries(page);
      })
      .toEqual(expect.arrayContaining([OWN_DATA_ALERT_QUERY]));
    await settle(page);

    await expect(lineageCard(page)).toHaveCount(0);
    expect(await lineageReads(page, ALERT_ID)).toBe(0);
    await page.getByRole("tab", { name: "Overview & Timeline" }).click();
    await expect(cardTitled(page, "Alert Feed")).toBeVisible();
  });
});

/*
 * A lineage card's chips as the page drew them (#6851, #6957): how far the
 * row under the card's name runs past its own width, how high it is and
 * its em on screen (its font size at the drawing's zoom), the words it
 * says under the pointer, and each chip in it - its words, whether they
 * are cut short and how, its size, whether it stays inside the row's
 * sides, and whether it is in the row's view or wholly below it, on the
 * line the row does not show.
 */
interface DrawnChip {
  key: string;
  text: string;
  isCut: boolean;
  textOverflow: string;
  isInsideRow: boolean;
  isInView: boolean;
  isBelowRow: boolean;
  width: number;
  height: number;
}

interface DrawnChipRow {
  nodeId: string;
  overflow: number;
  width: number;
  height: number;
  em: number;
  gap: number;
  title: string | null;
  chips: Array<DrawnChip>;
}

async function chipRowsOf(card: Locator): Promise<Array<DrawnChipRow>> {
  return card
    .locator("[data-node-id]")
    .evaluateAll((nodes: Array<Element>): Array<DrawnChipRow> => {
      return nodes.flatMap((node: Element): Array<DrawnChipRow> => {
        const row: HTMLElement | null = node.querySelector(
          '[data-testid="lineage-card-chips"]',
        );

        if (!row) {
          return [];
        }

        const rowBox: DOMRect = row.getBoundingClientRect();
        // The drawing's zoom: what the row measures on screen over what it is laid out at.
        const zoom: number =
          row.offsetWidth > 0 ? rowBox.width / row.offsetWidth : 1;

        return [
          {
            nodeId: node.getAttribute("data-node-id") || "",
            overflow: row.scrollWidth - row.clientWidth,
            width: rowBox.width,
            height: rowBox.height,
            em: parseFloat(getComputedStyle(row).fontSize) * zoom,
            gap: parseFloat(getComputedStyle(row).columnGap) * zoom,
            title: row.getAttribute("title"),
            chips: Array.from(row.querySelectorAll("[data-lineage-chip]")).map(
              (chip: Element): DrawnChip => {
                const text: HTMLElement = chip.querySelector(
                  '[data-testid="pill-text"]',
                ) as HTMLElement;
                const pill: DOMRect = (
                  chip.querySelector('[data-testid="pill"]') as HTMLElement
                ).getBoundingClientRect();

                return {
                  key: chip.getAttribute("data-lineage-chip") || "",
                  text: text.textContent || "",
                  isCut: text.scrollWidth > text.clientWidth,
                  textOverflow: getComputedStyle(text).textOverflow,
                  isInsideRow:
                    pill.left >= rowBox.left - 0.5 &&
                    pill.right <= rowBox.right + 0.5,
                  isInView:
                    pill.top >= rowBox.top - 0.5 &&
                    pill.bottom <= rowBox.bottom + 0.5,
                  isBelowRow: pill.top >= rowBox.bottom - 0.5,
                  width: pill.width,
                  height: pill.height,
                };
              },
            ),
          },
        ];
      });
    });
}

// The words of one card's chips, in their order.
async function chipWordsOf(
  card: Locator,
  nodeId: string,
): Promise<Array<string>> {
  const row: DrawnChipRow | undefined = (await chipRowsOf(card)).find(
    (drawn: DrawnChipRow): boolean => {
      return drawn.nodeId === nodeId;
    },
  );

  return (row?.chips || []).map((chip: DrawnChip): string => {
    return chip.text;
  });
}

function literally(text: string): RegExp {
  return new RegExp(escapeRegExp(text));
}

// The chips of one row in the row's view, or out of it, by their words.
function chipsInView(row: DrawnChipRow, isInView: boolean): Array<string> {
  return row.chips
    .filter((chip: DrawnChip): boolean => {
      return chip.isInView === isInView;
    })
    .map((chip: DrawnChip): string => {
      return chip.text;
    });
}

/*
 * The least room a second chip keeps when it shows cut short:
 * LineageGraph's LINEAGE_CHIP_LEAST, in the row's ems.
 */
const CHIP_LEAST_EMS: number = 4.8;

// A pill's height in its ems: its line (1.35) and padding above and below (0.2 each).
const PILL_HEIGHT_EMS: number = 1.75;

/*
 * What every chip row is, in any language (#6851, #6957): no wider than
 * its card; one pill high, so it shows its first line only; its first chip
 * in view; each chip wholly in view or wholly below the row, never cut
 * across; a chip cut short ends in "..." and, in view, keeps room for a few
 * letters; and a chip out of view had less room than that beside the first.
 * A row with a chip out of view says the chips' words under the pointer,
 * which hovering it reads (expectRowSaysItsChips).
 */
function expectChipRowsFit(rows: Array<DrawnChipRow>, where: string): void {
  for (const row of rows) {
    const rowWhere: string = `${row.nodeId} ${where}`;

    expect(row.overflow, rowWhere).toBeLessThanOrEqual(0);
    expect(
      Math.abs(row.height - PILL_HEIGHT_EMS * row.em),
      `row height ${row.height} for an em of ${row.em}, ${rowWhere}`,
    ).toBeLessThanOrEqual(0.5);
    expect(row.chips.length, rowWhere).toBeGreaterThan(0);
    expect(row.chips.length, rowWhere).toBeLessThanOrEqual(2);
    expect(row.chips[0]!.isInView, rowWhere).toBe(true);

    for (const chip of row.chips) {
      const chipWhere: string = `${chip.text}, ${rowWhere}`;

      expect(chip.isInsideRow, chipWhere).toBe(true);
      expect(
        chip.isInView !== chip.isBelowRow,
        `${chipWhere}: in view ${chip.isInView}, below ${chip.isBelowRow}`,
      ).toBe(true);

      if (chip.isInView) {
        expect(
          Math.abs(chip.height - row.height),
          chipWhere,
        ).toBeLessThanOrEqual(0.5);
      }

      if (chip.isCut) {
        expect(chip.textOverflow, chipWhere).toBe("ellipsis");
      }

      if (chip.isCut && chip.isInView) {
        expect(
          chip.width,
          `${chipWhere}: ${chip.width}px for an em of ${row.em}`,
        ).toBeGreaterThanOrEqual(CHIP_LEAST_EMS * row.em - 0.5);
      }
    }

    const [first, second] = row.chips;

    if (first && second && !second.isInView) {
      expect(
        row.width - first.width - row.gap,
        `the room ${second.text} was left beside ${first.text}, ${rowWhere}`,
      ).toBeLessThan(CHIP_LEAST_EMS * row.em + 0.5);
    }
  }
}

/*
 * Hovers a card's chip row: with a chip out of view, the row says every
 * chip's words in their order, joined as the language lists facts on a
 * line (" · ", or " • " where a zero is a dot), and the card's name keeps
 * the hidden ones; with every chip in view, it says nothing more.
 */
async function expectRowSaysItsChips(
  card: Locator,
  nodeId: string,
  row: DrawnChipRow,
): Promise<void> {
  const rowLocator: Locator = lineageNode(card, nodeId).getByTestId(
    "lineage-card-chips",
  );
  const hidden: Array<string> = chipsInView(row, false);

  // From outside the drawing, so the pointer enters the row.
  await card.page().mouse.move(0, 0);
  await rowLocator.hover({ timeout: 15000 });

  if (hidden.length === 0) {
    await expect(rowLocator).not.toHaveAttribute("title");
    return;
  }

  const words: Array<string> = row.chips.map((chip: DrawnChip): string => {
    return chip.text;
  });

  await expect
    .poll(async (): Promise<string | null> => {
      return rowLocator.getAttribute("title");
    })
    .not.toBeNull();
  expect(
    [words.join(" \u{00B7} "), words.join(" \u{2022} ")],
    `${nodeId}'s row under the pointer`,
  ).toContain(await rowLocator.getAttribute("title"));

  for (const text of hidden) {
    await expect(
      lineageNode(card, nodeId).getByTestId("lineage-card"),
    ).toHaveAccessibleName(literally(text));
  }
}

/*
 * THE CHIPS UNDER A LINEAGE CARD'S NAME, IN EVERY LANGUAGE (#6851). A card
 * shows at most two chips in one row as wide as the card leaves them. The
 * first keeps its whole width; the second takes what is left and, when
 * its words do not fit, ends in "..." - never cut off at the card's edge in
 * the middle of a word - with its whole words under the pointer and in the
 * card's name read aloud. On #311's page (resolved, so the open alert its
 * table counts is another) the alert's own card says This alert and 1
 * open alert: in German, Dutch, Russian and Japanese the two are wider
 * than the card, by 8 to 68 pixels before this rule.
 *
 * A second chip left too little room for a few letters (#6957) moves to
 * the row's second line, out of view: in Russian the cause's table card
 * says "Открытых оповещений: 1", which left "Свежая" room for "С...". The
 * row says both under the pointer; the card's name keeps both.
 */
const CHIP_LANGUAGES: Array<{
  language: string;
  thisAlert: string;
  openAlert: string;
  // The cause's table card: its open alert, then how fresh it is.
  causeInView: Array<string>;
  causeOutOfView: Array<string>;
}> = [
  {
    language: "de",
    thisAlert: "Diese Warnung",
    // An alert is a Warnung in German, not an Alarm (#8769).
    openAlert: "1 offene Warnung",
    causeInView: ["1 offene Warnung", "Aktuell"],
    causeOutOfView: [],
  },
  {
    language: "nl",
    thisAlert: "Deze waarschuwing",
    openAlert: "1 open waarschuwing",
    causeInView: ["1 open waarschuwing", "Vers"],
    causeOutOfView: [],
  },
  {
    language: "ru",
    thisAlert: "Это оповещение",
    openAlert: "Открытых оповещений: 1",
    causeInView: ["Открытых оповещений: 1"],
    causeOutOfView: ["Свежая"],
  },
  {
    language: "ja",
    thisAlert: "このアラート",
    openAlert: "未解決のアラート 1 件",
    causeInView: ["未解決のアラート 1 件", "最新"],
    causeOutOfView: [],
  },
];

test.describe("a lineage card's chips (#6851)", () => {
  for (const look of CHIP_LANGUAGES) {
    test(`in ${look.language}, no card's chips run past its edge at 1280px or on a phone: the first whole, a second that does not fit ending in an ellipsis, its words whole under the pointer and in the card's name (?data=table&cause=pipeline&lang=${look.language})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        ALERT_PATH,
        `data=table&cause=pipeline&lang=${look.language}&dir=auto`,
      );

      // The card's title is in the page's language: the drawing's own box is found by its test id.
      const card: Locator = page.getByTestId("alert-lineage-diagram");
      await expect(lineageNode(card, TABLE_CARD)).toBeVisible({
        timeout: 30000,
      });

      for (const width of [1280, 390]) {
        await page.setViewportSize({ width, height: 1000 });

        // The alert's own card: This alert, then its table's open alert - another, as this one is resolved.
        await expect
          .poll(async (): Promise<Array<string>> => {
            return chipWordsOf(card, TABLE_CARD);
          })
          .toEqual([look.thisAlert, look.openAlert]);

        const rows: Array<DrawnChipRow> = await chipRowsOf(card);
        expect(
          rows
            .map((row: DrawnChipRow): string => {
              return row.nodeId;
            })
            .sort(),
        ).toEqual([CAUSE_TABLE_CARD, TABLE_CARD].sort());

        expectChipRowsFit(rows, `in ${look.language} at ${width}px`);

        for (const row of rows) {
          const where: string = `${row.nodeId} in ${look.language} at ${width}px`;

          expect(row.chips, where).toHaveLength(2);
          expect(row.chips[0]!.isCut, where).toBe(false);
        }

        const own: DrawnChipRow = rows.find((row: DrawnChipRow): boolean => {
          return row.nodeId === TABLE_CARD;
        })!;
        const cause: DrawnChipRow = rows.find((row: DrawnChipRow): boolean => {
          return row.nodeId === CAUSE_TABLE_CARD;
        })!;

        // What This alert leaves the open alert is too little for its words, enough for a few: they end in "...".
        expect(own.chips[1]!.isCut).toBe(true);
        expect(chipsInView(own, true)).toEqual([
          look.thisAlert,
          look.openAlert,
        ]);
        // The cause's card: its chips in view, and one with too little room for a few letters out of it.
        expect(chipsInView(cause, true), `at ${width}px`).toEqual(
          look.causeInView,
        );
        expect(chipsInView(cause, false), `at ${width}px`).toEqual(
          look.causeOutOfView,
        );
      }

      // Its whole words: under the pointer, and in the card's name read aloud.
      const cutWords: Locator = lineageNode(card, TABLE_CARD).locator(
        '[data-lineage-chip="alerts"] [data-testid="pill-text"]',
      );
      await cutWords.hover();
      await expect(cutWords).toHaveAttribute("title", look.openAlert);
      await expect(
        lineageNode(card, TABLE_CARD).getByTestId("lineage-card"),
      ).toHaveAccessibleName(literally(look.openAlert));
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      /*
       * A row with a chip out of view says both chips under the pointer; one
       * with both in view, nothing more. At 1280px, where the drawing shows
       * both cards: on a phone it opens on the alert's own, and the canvas's
       * edge cuts the cause's (drawingPlaceOf).
       */
      await page.setViewportSize({ width: 1280, height: 1000 });
      await expect
        .poll(async (): Promise<boolean> => {
          return (await drawingPlaceOf(card, CAUSE_TABLE_CARD)).isInside;
        })
        .toBe(true);

      for (const row of await chipRowsOf(card)) {
        await expectRowSaysItsChips(card, row.nodeId, row);
      }

      if (look.causeOutOfView.length > 0) {
        await expect(
          lineageNode(card, CAUSE_TABLE_CARD).getByTestId("lineage-card-chips"),
        ).toHaveAttribute(
          "title",
          [...look.causeInView, ...look.causeOutOfView].join(" \u{00B7} "),
        );
      }

      await fs.mkdir(SCREENSHOTS, { recursive: true });
      await card.getByTestId("lineage-graph").scrollIntoViewIfNeeded();
      await page.mouse.move(0, 0);
      await card.getByTestId("lineage-graph").screenshot({
        path: path.join(
          SCREENSHOTS,
          `data-alert-lineage-chips-${look.language}.png`,
        ),
        animations: "disabled",
      });
    });
  }

  test("on an open alert's page, its own card says This alert and how fresh its table is: the one open alert its table counts is the alert itself (?data=table&state=ongoing)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&state=ongoing");

    const card: Locator = lineageCard(page);
    await expect(lineageNode(card, TABLE_CARD)).toBeVisible({
      timeout: 30000,
    });

    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 1000 });

      await expect
        .poll(async (): Promise<Array<string>> => {
          return chipWordsOf(card, TABLE_CARD);
        })
        .toEqual(["This alert", "Fresh"]);
      // The table of its cause still counts its own open alert, beside Cause.
      expect(await chipWordsOf(card, CAUSE_TABLE_CARD)).toEqual([
        "Cause",
        "1 open alert",
      ]);

      const rows: Array<DrawnChipRow> = await chipRowsOf(card);

      expectChipRowsFit(rows, `on an open alert's page at ${width}px`);

      for (const row of rows) {
        expect(
          row.chips.some((chip: DrawnChip): boolean => {
            return chip.isCut || !chip.isInView;
          }),
        ).toBe(false);
      }
    }
  });

  test("in every language the Dashboard speaks, each chip is wholly in view or wholly out of it, one cut short keeps room for a few letters, and a row with a chip out of view says its chips under the pointer (?data=table&cause=pipeline)", async ({
    page,
  }: {
    page: Page;
  }) => {
    // A page for each of the Dashboard's languages.
    test.setTimeout(360000);

    for (const language of SUPPORTED_DASHBOARD_LANGUAGE_CODES) {
      await open(
        page,
        ALERT_PATH,
        `data=table&cause=pipeline${
          language === "en" ? "" : `&lang=${language}&dir=auto`
        }`,
      );

      const card: Locator = page.getByTestId("alert-lineage-diagram");
      await expect(lineageNode(card, TABLE_CARD)).toBeVisible({
        timeout: 30000,
      });
      await expect(
        lineageNode(card, CAUSE_TABLE_CARD).getByTestId("lineage-card-chips"),
      ).toBeVisible();
      await page.evaluate(async (): Promise<void> => {
        await document.fonts.ready;
      });

      const rows: Array<DrawnChipRow> = await chipRowsOf(card);

      expect(
        rows
          .map((row: DrawnChipRow): string => {
            return row.nodeId;
          })
          .sort(),
        language,
      ).toEqual([CAUSE_TABLE_CARD, TABLE_CARD].sort());
      expectChipRowsFit(rows, `in ${language}`);

      for (const row of rows) {
        await expectRowSaysItsChips(card, row.nodeId, row);
      }
    }
  });
});

/*
 * WHAT AN ALERT'S DATA OBSERVABILITY CARDS HOLD LINES UP WITH THEIR TITLES
 * (#6555). A card pads what it holds itself; these cards' bodies padded it
 * again, so what they held started 24px in from their title and left 24px
 * more under it. Read from the page, at a desktop's width and a phone's,
 * through SuiteHelpers/CardBodyFit.
 */
test.describe("an alert's Data Observability cards line up with their titles (#6555)", () => {
  test("the Data card and the Lineage card: what they hold starts under their title's first letter, the card's own padding alone under it, at 1280px and on a phone (?data=table&check=column)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&check=column");

    const cards: Locator = dataCard(page).or(lineageCard(page));
    await expect(lineageCard(page).getByTestId("lineage-graph")).toBeVisible({
      timeout: 30000,
    });
    await expect(part(dataCard(page), "About")).toBeVisible();
    await expect(cards).toHaveCount(2);

    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 1000 });

      await expect
        .poll(async (): Promise<Array<string>> => {
          return cardBodyMisfits(cards);
        }, `the Data and Lineage cards at ${width}px`)
        .toEqual([]);
      await expectNoSidewaysScroll(page, { tolerance: 1 });

      await fs.mkdir(SCREENSHOTS, { recursive: true });
      await dataCard(page).scrollIntoViewIfNeeded();
      await page.mouse.move(0, 0);
      await dataCard(page).screenshot({
        path: path.join(SCREENSHOTS, `data-alert-data-card-${width}.png`),
        animations: "disabled",
      });
      await lineageCard(page).scrollIntoViewIfNeeded();
      await lineageCard(page).screenshot({
        path: path.join(SCREENSHOTS, `data-alert-lineage-card-${width}.png`),
        animations: "disabled",
      });
    }
  });

  test("the Downstream Impact card on the cause's page, at 1280px and on a phone (?data=table)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, CAUSE_PATH, "data=table");

    await expect(impactCard(page)).toBeVisible({ timeout: 30000 });
    await expect(impactCard(page)).toContainText(ALERT_NAME);

    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 1000 });

      await expect
        .poll(async (): Promise<Array<string>> => {
          return cardBodyMisfits(impactCard(page));
        }, `the Downstream Impact card at ${width}px`)
        .toEqual([]);
    }
  });
});

/*
 * THE LINEAGE DRAWING FROM THE KEYBOARD (#6779). Tab moves through the
 * drawing's cards, the ones out of view too. A card Tab reaches is brought
 * fully into view by panning React Flow's own view, a little inside the
 * canvas's edge; the browser never scrolls React Flow's pane, so the zoom
 * controls stay where they are; and a press with a pointer pans nothing.
 * On #311's page with its cause on the pipeline, the drawing opens on the
 * alert's own table, so on a phone the table it is built from, left of
 * it, is cut by the canvas's edge.
 */
interface DrawingPlace {
  isInside: boolean;
  // How far the card is from the canvas's left edge, in the page's pixels.
  fromLeft: number;
  centerY: number;
  right: number;
}

async function drawingPlaceOf(
  card: Locator,
  nodeId: string,
): Promise<DrawingPlace & { canvasRight: number }> {
  const [canvas, node] = await boxesInOneFrame([
    card.getByTestId("lineage-graph"),
    lineageNode(card, nodeId).getByTestId("lineage-card"),
  ]);

  return {
    isInside:
      node!.x >= canvas!.x - 0.5 &&
      node!.x + node!.width <= canvas!.x + canvas!.width + 0.5 &&
      node!.y >= canvas!.y - 0.5 &&
      node!.y + node!.height <= canvas!.y + canvas!.height + 0.5,
    fromLeft: node!.x - canvas!.x,
    centerY: node!.y + node!.height / 2,
    right: node!.x + node!.width,
    canvasRight: canvas!.x + canvas!.width,
  };
}

interface DrawingState {
  // React Flow's view: its viewport's transform.
  transform: string;
  // Where the zoom controls are on the canvas.
  controls: string;
  // Every element of the drawing the browser scrolled, by its classes.
  scrolled: Array<string>;
}

async function drawingStateOf(card: Locator): Promise<DrawingState> {
  return card
    .getByTestId("lineage-graph")
    .evaluate((graph: HTMLElement): DrawingState => {
      const canvas: DOMRect = graph.getBoundingClientRect();
      const controls: DOMRect = (
        graph.querySelector(".react-flow__controls") as HTMLElement
      ).getBoundingClientRect();
      const viewport: HTMLElement = graph.querySelector(
        ".react-flow__viewport",
      ) as HTMLElement;

      return {
        transform: viewport.style.transform,
        controls: `${Math.round(controls.left - canvas.left)},${Math.round(
          controls.top - canvas.top,
        )}`,
        scrolled: [graph, ...Array.from(graph.querySelectorAll("*"))]
          .filter((element: Element): boolean => {
            return element.scrollLeft !== 0 || element.scrollTop !== 0;
          })
          .map((element: Element): string => {
            return element.getAttribute("class") || element.tagName;
          }),
      };
    });
}

// The drawing's card that has focus, by its id; null when focus is not on one.
async function focusedLineageNode(page: Page): Promise<string | null> {
  return page.evaluate((): string | null => {
    const node: Element | null | undefined =
      document.activeElement?.closest("[data-node-id]");

    return node && node.closest('[data-testid="lineage-graph"]')
      ? node.getAttribute("data-node-id")
      : null;
  });
}

// Tabs from the card's Explore Lineage through the drawing's cards: the cards reached, in order.
async function tabThroughDrawing(
  page: Page,
  card: Locator,
  atRest: DrawingState,
): Promise<Array<string>> {
  await card.getByRole("button", { name: "Explore Lineage" }).focus();

  const reached: Array<string> = [];

  for (let step: number = 0; step < 6; step++) {
    await page.keyboard.press("Tab");

    const nodeId: string | null = await focusedLineageNode(page);

    if (!nodeId) {
      break;
    }

    reached.push(nodeId);

    await expect
      .poll(async (): Promise<boolean> => {
        return (await drawingPlaceOf(card, nodeId)).isInside;
      }, `${nodeId}, reached with Tab, is fully in view`)
      .toBe(true);

    const state: DrawingState = await drawingStateOf(card);
    expect(state.scrolled, "nothing in the drawing scrolled").toEqual([]);
    expect(state.controls, "the zoom controls stayed put").toBe(
      atRest.controls,
    );
  }

  return reached;
}

test.describe("the Lineage drawing from the keyboard (#6779)", () => {
  test("on a phone, Tab brings each card fully into view by panning the drawing, a little inside its edge; React Flow's pane never scrolls, the zoom controls stay put, and a press with a pointer pans nothing (?data=table&cause=pipeline, 390px)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&cause=pipeline");
    await page.setViewportSize({ width: 390, height: 1000 });

    const card: Locator = lineageCard(page);
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).toBeVisible({
      timeout: 30000,
    });
    await card.getByTestId("lineage-graph").scrollIntoViewIfNeeded();

    // The drawing opens on the alert's own table: the table it is built from is cut by the canvas's left edge.
    await expect
      .poll(async (): Promise<boolean> => {
        return (await drawingPlaceOf(card, CAUSE_TABLE_CARD)).isInside;
      })
      .toBe(false);
    const atRest: DrawingState = await drawingStateOf(card);
    expect(atRest.scrolled).toEqual([]);

    expect(await tabThroughDrawing(page, card, atRest)).toEqual([
      TABLE_CARD,
      CAUSE_TABLE_CARD,
    ]);

    // React Flow's view moved to show it, 24px inside the canvas's edge.
    const panned: DrawingState = await drawingStateOf(card);
    expect(panned.transform).not.toBe(atRest.transform);
    const cause: DrawingPlace = await drawingPlaceOf(card, CAUSE_TABLE_CARD);
    expect(cause.fromLeft).toBeGreaterThanOrEqual(22);
    expect(cause.fromLeft).toBeLessThanOrEqual(28);

    await fs.mkdir(SCREENSHOTS, { recursive: true });
    await page.mouse.move(0, 0);
    await card.getByTestId("lineage-graph").screenshot({
      path: path.join(SCREENSHOTS, "data-alert-lineage-keyboard-390.png"),
      animations: "disabled",
    });

    // Now the alert's own card is cut by the right edge: a press with a pointer on the part in view pans nothing.
    const own: DrawingPlace & { canvasRight: number } = await drawingPlaceOf(
      card,
      TABLE_CARD,
    );
    expect(own.isInside).toBe(false);
    expect(own.right).toBeGreaterThan(own.canvasRight);
    await page.mouse.move(own.canvasRight - 8, own.centerY);
    await page.mouse.down();
    await expect
      .poll(async (): Promise<string | null> => {
        return focusedLineageNode(page);
      })
      .toBe(TABLE_CARD);
    await settle(page);
    await settle(page);

    expect((await drawingStateOf(card)).transform).toBe(panned.transform);
    expect((await drawingPlaceOf(card, TABLE_CARD)).isInside).toBe(false);
    expect((await drawingStateOf(card)).scrolled).toEqual([]);
  });

  test("at 1280px, where both cards are in view, Tab moves through them without moving the view (?data=table&cause=pipeline)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERT_PATH, "data=table&cause=pipeline");

    const card: Locator = lineageCard(page);
    await expect(lineageNode(card, CAUSE_TABLE_CARD)).toBeVisible({
      timeout: 30000,
    });
    await card.getByTestId("lineage-graph").scrollIntoViewIfNeeded();

    for (const nodeId of [TABLE_CARD, CAUSE_TABLE_CARD]) {
      await expect
        .poll(async (): Promise<boolean> => {
          return (await drawingPlaceOf(card, nodeId)).isInside;
        })
        .toBe(true);
    }

    const atRest: DrawingState = await drawingStateOf(card);

    expect(await tabThroughDrawing(page, card, atRest)).toEqual([
      TABLE_CARD,
      CAUSE_TABLE_CARD,
    ]);
    expect((await drawingStateOf(card)).transform).toBe(atRest.transform);
  });
});
