import { BrowserContext, expect, Locator, Page, test } from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { NO_BREAK_SPACE, withUnit } from "../SuiteHelpers/NoBreakSpaces";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * Tables (ModelTable -> BaseModelTable -> Table) in real Chromium, against
 * the offline fixture (ModelTables/Fixture): the real Incidents list of the
 * maintainer's screenshot, the Alerts list of another (each row's monitor
 * named once, in Affected Resources), Monitors, Status Pages, Teams, a list
 * put in order by dragging (Device Roles) and a gallery of every kind of
 * column.
 *
 * The maintainer's ask: "How can we improve the UI of the model table so we
 * make it easier for people to understand and use, and make it cleaner and
 * more modern?" The screenshot: "Incident Number" broken over two lines in
 * bold black; "No labels attached." and "No owners." on every row; every
 * value a medium-weight grey; "10 days, 23 hours, 31 minutes" and long
 * resource names pushing the table past the card, its Actions column out of
 * sight; the filter chips in a box of their own.
 *
 * jsdom draws nothing, so what only a browser can show is measured here: a
 * header row of one line; rows of 48px whatever they hold; a long value cut
 * short with an ellipsis inside its column, whole under the pointer; a
 * row's name using the room a table that fits has, and giving way before
 * the rows scroll; the Actions column in sight when the rows scroll
 * sideways; a header row that sticks while a long page scrolls; a row that
 * opens its record on a click that is its own; the quiet dash; the phone's
 * cards; the dark theme; the loading rows; and the drag grip still moving a
 * row.
 */

const PROJECT: string = "10000000-0000-4000-8000-000000000001";
const INCIDENTS: string = `/dashboard/${PROJECT}/incidents`;
const ALERTS: string = `/dashboard/${PROJECT}/alerts`;
const MONITORS: string = `/dashboard/${PROJECT}/monitors`;
const STATUS_PAGES: string = `/dashboard/${PROJECT}/status-pages`;
const TEAMS: string = `/dashboard/${PROJECT}/settings/teams`;
const ROLES: string = `/dashboard/${PROJECT}/network-devices/settings/roles`;
const GALLERY: string = `/dashboard/${PROJECT}/tables`;

// What the Incidents list's Duration is measured against.
const NOW: Date = new Date("2026-10-16T05:35:00.000Z");

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/model-tables-ui",
);

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface FixtureRecord {
  listRequests: Array<{
    tableName: string;
    limit: number;
    query: Record<string, unknown>;
  }>;
  updates: Array<{ tableName: string; id: string; data: unknown }>;
  moves: Array<{ tableName: string; id: string; placeOfId: string }>;
  navigations: Array<string>;
  unmodelled: Array<string>;
}

/*
 * react-beautiful-dnd (the drag-ordered lists) warns about defaultProps on
 * memo components in React 18.3; it is not this page's doing.
 */
const KNOWN_LIBRARY_WARNINGS: Array<string> = [
  "Support for defaultProps will be removed from memo components",
];

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });
  page.on("console", (message: { type: () => string; text: () => string }) => {
    if (
      message.type() === "error" &&
      !KNOWN_LIBRARY_WARNINGS.some((warning: string): boolean => {
        return message.text().includes(warning);
      })
    ) {
      errors.push(message.text());
    }
  });
  /*
   * An error event on the window that is no exception - "ResizeObserver
   * loop completed with undelivered notifications", which a table measured
   * inside the observer's call raised on every resize - reaches neither the
   * console nor pageerror: it is recorded here.
   */
  await page.addInitScript((): void => {
    const record: Array<string> = [];
    (window as unknown as { __windowErrors: Array<string> }).__windowErrors =
      record;
    window.addEventListener("error", (event: ErrorEvent) => {
      record.push(String(event.message));
    });
  });
  await page.clock.setFixedTime(NOW);
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
  expect(
    await page.evaluate((): Array<string> => {
      return (
        (window as unknown as { __windowErrors?: Array<string> })
          .__windowErrors || []
      );
    }),
  ).toEqual([]);
  // Every read the tables made is one the fixture answers as the API does.
  expect((await fixture(page)).unmodelled).toEqual([]);
});

async function fixture(page: Page): Promise<FixtureRecord> {
  return await page.evaluate((): FixtureRecord => {
    return (window as unknown as { __fixture: FixtureRecord }).__fixture;
  });
}

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

async function open(
  page: Page,
  address: string,
  width: number = 1280,
  height: number = 900,
): Promise<void> {
  await page.setViewportSize({ width: width, height: height });
  await page.goto(address);
  /*
   * A page in German, Japanese or Persian awaits its locale chunk at top level
   * in Fixture.js (after window.load) before mounting React, so wait until
   * #root has mounted before checking fonts, skeletons, or settled rows.
   */
  await expect(page.locator("#root > *").first()).toBeAttached();
  await expect(page.getByTestId("table-skeleton-loader")).toHaveCount(0);
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
  await expect(
    page.locator('[data-testid="table-content"][data-settling="true"]'),
  ).toHaveCount(0);
  await finishFirstPaintTransitions(page);
}

/*
 * The fixture's Tailwind is written in the page as elements appear
 * (tailwind.js), so an element whose classes carry a transition animates
 * into its styles on first paint: the table's search box (transition-all)
 * grows its padding in over 200 ms, and a box read meanwhile is short.
 * Boxes are read once every finite animation has run its course. The
 * product's stylesheet is built ahead of time, so nothing animates there on
 * first paint.
 */
async function finishFirstPaintTransitions(page: Page): Promise<void> {
  await page.evaluate(async (): Promise<void> => {
    await new Promise((resolve: (value: unknown) => void) => {
      requestAnimationFrame(() => {
        requestAnimationFrame(resolve);
      });
    });
    await Promise.all(
      document
        .getAnimations()
        .filter((animation: Animation): boolean => {
          return animation.effect?.getTiming().iterations !== Infinity;
        })
        .map((animation: Animation): Promise<unknown> => {
          return animation.finished.catch(() => {
            return undefined;
          });
        }),
    );
  });
}

function bodyRows(page: Page, tableId: string): Locator {
  return page.locator(`#${tableId}-body > tr`);
}

function header(page: Page): Locator {
  return page.locator("thead th");
}

async function box(locator: Locator): Promise<Box> {
  const found: Box | null = await locator.boundingBox();
  if (!found) {
    throw new Error("No box: the element is not drawn");
  }
  return found;
}

// Where the page is now, without its query string.
function pathOf(page: Page): string {
  return new URL(page.url()).pathname;
}

async function rowHeights(rows: Locator): Promise<Array<number>> {
  return await rows.evaluateAll((elements: Array<Element>): Array<number> => {
    return elements.map((element: Element): number => {
      return Math.round(element.getBoundingClientRect().height);
    });
  });
}

/*
 * The alpha of a computed colour: "rgba(r, g, b, a)", "color(srgb r g b / a)"
 * (a color-mix()), or 1 for one written without it.
 */
function alphaOf(colour: string): number {
  const slash: number = colour.indexOf("/");

  if (slash !== -1) {
    return Number.parseFloat(colour.slice(slash + 1));
  }

  if (colour.startsWith("rgba(")) {
    const parts: Array<string> = colour.slice(5, -1).split(",");
    return Number.parseFloat(parts[3] || "1");
  }

  return 1;
}

// WCAG contrast of two "rgb(r, g, b)" colours.
function contrast(foreground: string, background: string): number {
  const channels: (colour: string) => Array<number> = (
    colour: string,
  ): Array<number> => {
    return (colour.match(/[\d.]+/g) || []).slice(0, 3).map(Number);
  };
  const luminance: (colour: string) => number = (colour: string): number => {
    const [r, g, b] = channels(colour).map((value: number): number => {
      const channel: number = value / 255;
      return channel <= 0.03928
        ? channel / 12.92
        : Math.pow((channel + 0.055) / 1.055, 2.4);
    });
    return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
  };
  const a: number = luminance(foreground);
  const b: number = luminance(background);
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

test.describe("the Incidents list of the screenshot", () => {
  /*
   * Wide enough for every column whole, who acknowledged each one among them
   * (#21627): drawn across the window (wide=1), as the Dashboard draws it,
   * the gallery's own column of 1500px being too narrow for it. Narrower -
   * at 1280px, in the fixture's 1214px card, now that its dates are short -
   * the list gives way to fit its card instead of scrolling, its header's
   * names breaking between their words before a value is cut short (see "a
   * table gives way before its rows scroll").
   */
  test("its header row is one quiet line: 'Incident Number' no longer breaks", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?wide=1`, 1760);

    const titles: Array<string> = (await header(page).allInnerTexts()).map(
      (title: string): string => {
        return title.trim();
      },
    );

    expect(titles).toEqual(
      expect.arrayContaining([
        "Incident Number",
        "Title",
        "State",
        "Severity",
        "Acknowledged By",
        "Affected Resources",
        "Declared",
        "Duration",
        "Labels",
        "Owners",
      ]),
    );

    const cells: Array<{
      height: number;
      fontSize: string;
      fontWeight: string;
      textTransform: string;
      lines: number;
    }> = await header(page).evaluateAll((elements: Array<Element>) => {
      return elements.map((element: Element) => {
        const style: CSSStyleDeclaration = getComputedStyle(element);
        /*
         * The column's name: an inline span, drawn in one box per line it
         * takes. The Actions column's is for a screen reader only.
         */
        const title: Element | null =
          element.querySelector("span:not(.sr-only)");
        return {
          height: element.getBoundingClientRect().height,
          fontSize: style.fontSize,
          fontWeight: style.fontWeight,
          textTransform: style.textTransform,
          lines: title ? title.getClientRects().length : 0,
        };
      });
    });

    for (const cell of cells) {
      // One line of 12px names on the band: 36px plus its two rules.
      expect(cell.height).toBeLessThanOrEqual(39);
      expect(cell.fontSize).toBe("12px");
      expect(cell.fontWeight).toBe("500");
      expect(cell.textTransform).toBe("none");
      expect(cell.lines).toBeLessThanOrEqual(1);
    }

    await screenshot(page, "incidents-1760");
  });

  test("a row's values read in the reading size on a 24px line; the number is the row's name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENTS);

    const firstRow: Locator = bodyRows(page, "incidents-table").first();
    const styles: Array<{
      fontSize: string;
      lineHeight: string;
      fontWeight: string;
      color: string;
    }> = await firstRow.locator("td").evaluateAll((cells: Array<Element>) => {
      return cells.map((cell: Element) => {
        const style: CSSStyleDeclaration = getComputedStyle(cell);
        return {
          fontSize: style.fontSize,
          lineHeight: style.lineHeight,
          fontWeight: style.fontWeight,
          color: style.color,
        };
      });
    });

    // The select box, then the number: medium, in the reading colour.
    expect(styles[1]).toEqual(
      expect.objectContaining({
        fontSize: "14px",
        lineHeight: "24px",
        fontWeight: "500",
        color: "rgb(17, 24, 39)",
      }),
    );
    // The title and the rest: regular, gray-700.
    expect(styles[2]).toEqual(
      expect.objectContaining({
        fontSize: "14px",
        lineHeight: "24px",
        fontWeight: "400",
        color: "rgb(55, 65, 81)",
      }),
    );
  });

  test("an empty value is a quiet dash: no 'No labels attached.' or 'No owners.' on every row", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENTS);

    const rows: Locator = bodyRows(page, "incidents-table");

    await expect(rows).toHaveCount(2);

    // The words are there for a screen reader only, never as a line of text.
    for (const words of ["No labels attached.", "No owners."]) {
      const found: Array<Locator> = await page.getByText(words).all();

      expect(found.length).toBe(2);

      for (const element of found) {
        await expect(element).toHaveClass("sr-only");
      }
    }

    for (const row of await rows.all()) {
      const dashes: Locator = row.getByTestId("table-empty-value");
      // Labels and Owners.
      await expect(dashes).toHaveCount(2);

      for (const dash of await dashes.all()) {
        await expect(dash.locator('[aria-hidden="true"]')).toHaveText("—");
        expect(
          await dash.evaluate((element: Element): string => {
            return getComputedStyle(element).color;
          }),
        ).toBe("rgb(156, 163, 175)");
      }
    }

    // A screen reader still hears the words.
    await expect(
      rows.first().getByTestId("table-empty-value").first().locator(".sr-only"),
    ).toHaveText("No labels attached.");
  });

  test("the Duration says its two largest units, and the whole duration under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENTS);

    const duration: Locator = bodyRows(page, "incidents-table")
      .first()
      .getByTestId("live-duration");

    await expect(duration).toHaveText("10 days, 23 hours");
    /*
     * An attribute is matched as written: each number held to its unit by a
     * no-break space (#8669).
     */
    await expect(duration).toHaveAttribute(
      "title",
      `${withUnit(10, "days")}, ${withUnit(23, "hours")}, ${withUnit(31, "minutes")}`,
    );
  });

  test("the filter chips sit on the card, with no box of their own", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENTS);

    const bar: Locator = page.getByTestId("facet-filter-bar");

    await expect(bar).toBeVisible();
    await expect(bar.getByTestId("filter-chip")).toHaveCount(7);

    const style: {
      borderTopWidth: string;
      boxShadow: string;
      backgroundColor: string;
    } = await bar.evaluate((element: Element) => {
      const computed: CSSStyleDeclaration = getComputedStyle(element);
      return {
        borderTopWidth: computed.borderTopWidth,
        boxShadow: computed.boxShadow,
        backgroundColor: computed.backgroundColor,
      };
    });

    expect(style.borderTopWidth).toBe("0px");
    expect(style.boxShadow).toBe("none");
    expect(style.backgroundColor).toBe("rgba(0, 0, 0, 0)");
  });
});

/*
 * The maintainer, on the alerts list: "why do we have a monitors column when
 * we have monitors in the affected resources anyway? You can remove them in
 * the UI". The Monitor column is gone, and #13644 refined Affected Resources
 * to keep rows on one line: concrete linked resources (clusters, databases,
 * services) show first with a +N popover for extras while omitting the
 * triggering monitor, and standalone monitor alerts with no linked resources
 * fall back to naming their monitor.
 */
test.describe("the Alerts list of the screenshot", () => {
  /*
   * Episode, the episode an alert is grouped into, came with flapping
   * detection (#13515), after Duration.
   */
  const ALERT_COLUMNS: Array<string> = [
    "Alert Number",
    "Title",
    "State",
    "Severity",
    "Affected Resources",
    "Created",
    "Duration",
    "Episode",
    "Labels",
    "Owners",
  ];

  /*
   * At 1280px the ten columns are too wide for the fixture's card even
   * given way (every one is its own from a window of 1405px): the list
   * folds (TableFit) - the severity under the state, how long it has
   * lasted under when it was created, the episode, labels and owners under
   * the title - rather than its rows scrolling.
   */
  const ALERT_FOLDED_COLUMNS: Array<string> = [
    "Alert Number",
    "Title",
    "State",
    "Affected Resources",
    "Created",
  ];

  // The fixture's alerts, newest first, and the monitors they were raised on.
  const FIRST_MONITOR: string = "oneuptime-test - High Node Memory Utilization";
  const PENDING_MONITOR: string = "oneuptime-test - Pod Stuck in Pending";
  const ROW_MONITORS: Array<string> = [
    FIRST_MONITOR,
    "oneuptime-test - Pod CPU Saturating Containers",
    PENDING_MONITOR,
    "oneuptime-test - HPA Saturated at Max Replicas",
  ];
  const CLUSTER: string = "oneuptime-test";
  // The service ?services=1 links to the first alert (beside the cluster) and second alert (alone).
  const SERVICE: string = "checkout-api";
  const SERVICE_ID: string = "64000000-0000-4000-8000-000000000001";
  // The standalone API monitor on the last alert (no linked resources -> monitor fallback).
  const STANDALONE_MONITOR: string =
    "public-gateway - Checkout API Latency Elevated";
  // The standalone monitor with ?data=long: a name with nowhere to break.
  const LONG_STANDALONE_MONITOR: string =
    "public-gateway - CheckoutApiLatencyThresholdBreachedAcrossAllEdgeRegionsInEuWest1";
  const PENDING_MONITOR_ID: string = "60000000-0000-4000-8000-000000000013";
  const STANDALONE_MONITOR_ID: string = "60000000-0000-4000-8000-000000000015";
  const ALERT_ROW_COUNT: number = 7;
  const STANDALONE_ROW_INDEX: number = 6;

  function rows(page: Page): Locator {
    return bodyRows(page, "alerts-table");
  }

  /*
   * The columns' names in the header row: not the select box's or the
   * Actions column's, which a screen reader alone hears.
   */
  async function columnTitles(page: Page): Promise<Array<string>> {
    return (await header(page).allInnerTexts())
      .map((title: string): string => {
        return title.trim();
      })
      .filter((title: string): boolean => {
        return (
          title.length > 0 && !["Select all items", "Actions"].includes(title)
        );
      });
  }

  // A row's cell under the column of that name.
  async function cell(
    page: Page,
    row: Locator,
    title: string,
  ): Promise<Locator> {
    const titles: Array<string> = (await header(page).allInnerTexts()).map(
      (text: string): string => {
        return text.trim();
      },
    );
    const index: number = titles.indexOf(title);

    expect(index).toBeGreaterThan(-1);

    return row.locator("> td").nth(index);
  }

  test("no Monitor column: Affected Resources shows linked resources without repeating the monitor, and falls back to the monitor when none are linked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS);

    expect(await columnTitles(page)).toEqual(ALERT_FOLDED_COLUMNS);
    await expect(
      page.getByRole("columnheader", { name: "Monitor", exact: true }),
    ).toHaveCount(0);

    await expect(rows(page)).toHaveCount(ALERT_ROW_COUNT);

    for (const [index, monitorName] of ROW_MONITORS.entries()) {
      const row: Locator = rows(page).nth(index);
      const resourcesCell: Locator = await cell(
        page,
        row,
        "Affected Resources",
      );
      const resources: Locator = resourcesCell.getByRole("link");

      // Concrete cluster linked: shows only the cluster, omitting the triggering monitor.
      await expect(resources).toHaveText([CLUSTER]);
      await expect(
        resourcesCell.getByTestId("affected-resources-more"),
      ).toHaveCount(0);
      await expect(row.getByText(monitorName, { exact: true })).toHaveCount(0);
      await expect(resources.first().locator("svg")).toHaveCount(1);
    }

    // Standalone monitor alert (no concrete resource linked): falls back to the monitor.
    const standaloneResources: Locator = await cell(
      page,
      rows(page).nth(STANDALONE_ROW_INDEX),
      "Affected Resources",
    );

    await expect(standaloneResources.getByRole("link")).toHaveText([
      STANDALONE_MONITOR,
    ]);
    await expect(
      standaloneResources.getByTestId("affected-resources-more"),
    ).toHaveCount(0);
    await expect(
      standaloneResources.getByRole("link").first().locator("svg"),
    ).toHaveCount(1);

    await screenshot(page, "alerts-1280");
  });

  test("folded at 1280px, each row keeps every value: its severity under its state, its duration under when it was created", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS);

    const first: Locator = rows(page).first();
    const state: Locator = await cell(page, first, "State");
    const created: Locator = await cell(page, first, "Created");

    // The severity's pill under the state's, as its own line.
    await expect(state.getByTestId("table-folded-value")).toHaveCount(1);
    await expect(state.getByTestId("table-folded-value")).toBeVisible();
    // A screen reader hears the folded column's name before its value.
    await expect(
      state.getByTestId("table-folded-value").locator(".sr-only"),
    ).toHaveText("Severity");
    await expect(created.getByTestId("table-folded-value")).toHaveCount(1);

    // The row's View is on the card, nothing scrolling under it.
    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );
    await expectNoSidewaysScroll(page);
  });

  test("on a screen wide enough every column is its own: Severity, Duration, Labels and Owners too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 1600);

    expect(await columnTitles(page)).toEqual(ALERT_COLUMNS);
    // Under another column only who acknowledged an alert (#21627), below.
    await expect(page.getByTestId("table-folded-value")).toHaveCount(
      await page.getByTestId("acknowledged-by").count(),
    );
    await screenshot(page, "alerts-1600");
  });

  test("a standalone alert's monitor named in Affected Resources opens the monitor", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS);

    await (
      await cell(
        page,
        rows(page).nth(STANDALONE_ROW_INDEX),
        "Affected Resources",
      )
    )
      .getByRole("link", { name: STANDALONE_MONITOR })
      .click();

    await expect
      .poll((): string => {
        return pathOf(page);
      })
      .toBe(`/dashboard/${PROJECT}/monitors/${STANDALONE_MONITOR_ID}`);
    await expect(page.getByTestId("fixture-trail")).toHaveText("Monitor");
  });

  test("an alert linked to several resources keeps its row to one line with a +N popover, naming each extra resource's type and omitting the monitor", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?services=1`);

    const multiRow: Locator = rows(page).first();
    const resourcesCell: Locator = await cell(
      page,
      multiRow,
      "Affected Resources",
    );

    // Primary concrete resource inline; extra service folded into +1; triggering monitor omitted.
    await expect(resourcesCell.getByRole("link")).toHaveText([CLUSTER]);
    await expect(
      multiRow.getByText(FIRST_MONITOR, { exact: true }),
    ).toHaveCount(0);

    const moreButton: Locator = resourcesCell.getByTestId(
      "affected-resources-more",
    );

    await expect(moreButton).toBeVisible();
    await expect(moreButton).toHaveText("+1");
    await expect(moreButton).toHaveAttribute("aria-label", "1 more resource");

    /*
     * Uniform single-line row height: Affected Resources stays on one 24px line,
     * so the row is as tall as ALT-9's, which has one resource and, like it,
     * nobody who acknowledged it and a duration of one line.
     */
    const listBox: Box = await box(
      resourcesCell.locator('[data-table-list="true"]'),
    );

    expect(Math.round(listBox.height)).toBe(24);

    const heights: Array<number> = await rowHeights(rows(page));

    expect(Math.abs(heights[0]! - heights[1]!)).toBeLessThanOrEqual(1);

    // Clicking +1 opens the popover without navigating the row.
    await moreButton.click();

    const popover: Locator = page.getByTestId("affected-resources-popover");

    await expect(popover).toBeVisible();
    expect((await fixture(page)).navigations).toEqual([]);

    const popoverItems: Locator = popover.getByTestId(
      "affected-resources-popover-item",
    );

    await expect(popoverItems).toHaveCount(1);
    await expect(
      popoverItems.first().getByRole("link", { name: SERVICE, exact: true }),
    ).toBeVisible();
    await expect(popoverItems.first()).toContainText("Service");
    await expect(popover.getByText(FIRST_MONITOR, { exact: true })).toHaveCount(
      0,
    );

    // Clicking the extra resource inside the popover opens its page.
    await popoverItems
      .first()
      .getByRole("link", { name: SERVICE, exact: true })
      .click();

    await expect
      .poll((): string => {
        return pathOf(page);
      })
      .toBe(`/dashboard/${PROJECT}/service/${SERVICE_ID}`);
  });

  test("an alert with no monitor names what it is about; one linked to nothing shows the quiet dash", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS);

    // Created by hand, about a database.
    await expect(
      (await cell(page, rows(page).nth(4), "Affected Resources")).getByRole(
        "link",
      ),
    ).toHaveText(["ClickHouse default/oneuptime-clickhouse"]);

    const nothing: Locator = await cell(
      page,
      rows(page).nth(5),
      "Affected Resources",
    );

    await expect(nothing.getByRole("link")).toHaveCount(0);
    await expect(nothing.getByTestId("table-empty-value")).toHaveCount(1);
    await expect(nothing.locator(".sr-only")).toHaveText("No resources.");
  });

  /*
   * The column goes, the filter stays: picking a monitor is the Monitor
   * chip's job, and it asks for that monitor's alerts by monitorId.
   */
  test("the Monitor chip still narrows the list to a monitor's alerts", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS);

    const bar: Locator = page.getByTestId("facet-filter-bar");

    await bar.getByRole("button", { name: "Monitor", exact: true }).click();
    await page.getByRole("option", { name: PENDING_MONITOR }).click();
    // A click anywhere else puts the chip's list away.
    await page.getByTestId("fixture-trail").click();
    await expect(page.getByRole("listbox")).toHaveCount(0);

    await expect(rows(page)).toHaveCount(1);
    await expect(
      rows(page).first().getByText("Pod Stuck in Pending", { exact: true }),
    ).toHaveCount(1);

    const filteredResources: Locator = await cell(
      page,
      rows(page).first(),
      "Affected Resources",
    );

    await expect(filteredResources.getByRole("link")).toHaveText([CLUSTER]);
    await expect(
      filteredResources.getByTestId("affected-resources-more"),
    ).toHaveCount(0);
    await expect(
      rows(page).first().getByText(PENDING_MONITOR, { exact: true }),
    ).toHaveCount(0);

    const alertReads: Array<{ query: Record<string, unknown> }> = (
      await fixture(page)
    ).listRequests.filter((request: { tableName: string }): boolean => {
      return request.tableName === "Alert";
    });
    const lastRead: { query: Record<string, unknown> } = alertReads[
      alertReads.length - 1
    ] as { query: Record<string, unknown> };

    expect(JSON.stringify(lastRead.query["monitorId"])).toContain(
      PENDING_MONITOR_ID,
    );
    expect(
      (lastRead.query["monitorId"] as { _type?: string } | undefined)?._type,
    ).toBe("Includes");

    await screenshot(page, "alerts-filtered-by-monitor-1280");
  });

  test("on a phone, cards have no Monitor line: linked rows name their resource and standalone rows fall back to their monitor", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 390, 900);

    const cards: Locator = page.locator("#alerts-table-body > div");

    await expect(cards).toHaveCount(ALERT_ROW_COUNT);

    const firstCard: Locator = cards.first();
    const fields: Array<string> = (
      await firstCard.locator("dt").allInnerTexts()
    ).map((name: string): string => {
      return name.trim();
    });

    expect(fields).toContain("Affected Resources");
    expect(fields).not.toContain("Monitor");
    await expect(
      firstCard.getByRole("link", { name: CLUSTER, exact: true }),
    ).toHaveCount(1);
    await expect(
      firstCard.getByText(FIRST_MONITOR, { exact: true }),
    ).toHaveCount(0);

    const standaloneCard: Locator = cards.nth(STANDALONE_ROW_INDEX);

    await expect(
      standaloneCard.getByRole("link", {
        name: STANDALONE_MONITOR,
        exact: true,
      }),
    ).toHaveCount(1);

    await expectNoSidewaysScroll(page);

    await screenshot(page, "alerts-390");
  });

  /*
   * How a resource's name is laid out where it is drawn: whether it shows
   * all of itself or ends in "...", the lines its words take, where each
   * line starts, and where its icon and its item are. A name beside its
   * icon is a line of its own (the Dashboard's RecordLinkName), which reads
   * its own way and cuts itself short: it, not its item, draws the "..."
   * then.
   */
  interface NameLayout {
    text: string;
    // Its item, or its own line, is narrower than its words.
    isCutShort: boolean;
    // The box that is narrower than its words draws "..." where it ends.
    endsInEllipsis: boolean;
    lineLefts: Array<number>;
    iconLeft: number;
    iconRight: number;
    itemLeft: number;
    itemRight: number;
    // The name's own line beside its icon: its box and the way it reads.
    nameLeft: number;
    nameRight: number;
    nameDir: string | null;
  }

  async function nameLayout(link: Locator): Promise<NameLayout> {
    return await link.evaluate((element: Element): NameLayout => {
      const item: HTMLElement = element.parentElement as HTMLElement;
      const icon: Element | null = element.querySelector("svg");
      const nameLine: HTMLElement =
        element.querySelector<HTMLElement>(
          '[data-testid="record-link-name"]',
        ) || item;
      const isBoxCutShort: (box: Element) => boolean = (
        box: Element,
      ): boolean => {
        return box.scrollWidth > box.clientWidth;
      };
      const drawsEllipsis: (box: Element) => boolean = (
        box: Element,
      ): boolean => {
        return (
          isBoxCutShort(box) &&
          getComputedStyle(box).textOverflow === "ellipsis"
        );
      };
      const walker: TreeWalker = document.createTreeWalker(
        element,
        NodeFilter.SHOW_TEXT,
      );
      const lefts: Map<number, number> = new Map();
      let text: string = "";
      let node: Node | null = walker.nextNode();

      while (node) {
        if ((node.textContent || "").trim()) {
          text += (node.textContent || "").trim();
          const range: Range = document.createRange();
          range.selectNodeContents(node);
          // One line per distinct top: Chrome may split a line in parts.
          for (const rect of Array.from(range.getClientRects())) {
            const top: number = Math.round(rect.top);
            lefts.set(top, Math.min(lefts.get(top) ?? rect.left, rect.left));
          }
        }
        node = walker.nextNode();
      }

      return {
        text: text,
        isCutShort: isBoxCutShort(item) || isBoxCutShort(nameLine),
        endsInEllipsis: drawsEllipsis(item) || drawsEllipsis(nameLine),
        lineLefts: Array.from(lefts.keys())
          .sort((a: number, b: number): number => {
            return a - b;
          })
          .map((top: number): number => {
            return Math.round(lefts.get(top) as number);
          }),
        iconLeft: icon ? Math.round(icon.getBoundingClientRect().left) : 0,
        iconRight: icon ? Math.round(icon.getBoundingClientRect().right) : 0,
        itemLeft: Math.round(item.getBoundingClientRect().left),
        itemRight: Math.round(item.getBoundingClientRect().right),
        nameLeft: Math.round(nameLine.getBoundingClientRect().left),
        nameRight: Math.round(nameLine.getBoundingClientRect().right),
        nameDir: nameLine === item ? null : nameLine.getAttribute("dir"),
      };
    });
  }

  /*
   * On a phone, there is no pointer to show a name cut short in full, so a
   * card's Affected Resources wraps a long name onto a second line beside its
   * icon rather than truncating it.
   */
  test("on a phone, a card names a standalone alert's monitor in full: the name runs onto a second line, which starts beside the icon", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 390, 900);

    const cards: Locator = page.locator("#alerts-table-body > div");
    const standaloneCard: Locator = cards.nth(STANDALONE_ROW_INDEX);
    const layout: NameLayout = await nameLayout(
      standaloneCard.getByRole("link", { name: STANDALONE_MONITOR }),
    );

    expect(layout.text).toBe(STANDALONE_MONITOR);
    expect(layout.isCutShort).toBe(false);
    expect(layout.endsInEllipsis).toBe(false);
    // Too long for one line on a phone: two lines, each beside the icon.
    expect(layout.lineLefts).toHaveLength(2);
    expect(
      Math.abs(layout.lineLefts[0]! - layout.lineLefts[1]!),
    ).toBeLessThanOrEqual(1);
    expect(layout.lineLefts[1]!).toBeGreaterThanOrEqual(layout.iconRight);
    /*
     * 8px past the icon, as in a row of the table (a gap, where a card's
     * name used to stand 4px from it).
     */
    expect(layout.lineLefts[0]! - layout.iconRight).toBeGreaterThanOrEqual(7);
    expect(layout.lineLefts[0]! - layout.iconRight).toBeLessThanOrEqual(9);
    // An English page's name reads the page's way: no dir of its own.
    expect(layout.nameDir).toBeNull();

    // The cluster, short enough, keeps to one line.
    const cluster: NameLayout = await nameLayout(
      cards.first().getByRole("link", { name: CLUSTER, exact: true }),
    );

    expect(cluster.lineLefts).toHaveLength(1);
    expect(cluster.isCutShort).toBe(false);
  });

  test("on a phone, a resource name with nowhere to break breaks anyway, and nothing passes the screen's edge", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?data=long`, 390, 900);

    const layout: NameLayout = await nameLayout(
      page
        .locator("#alerts-table-body > div")
        .nth(STANDALONE_ROW_INDEX)
        .getByRole("link", { name: LONG_STANDALONE_MONITOR }),
    );

    expect(layout.text).toBe(LONG_STANDALONE_MONITOR);
    expect(layout.isCutShort).toBe(false);
    expect(layout.lineLefts.length).toBeGreaterThanOrEqual(3);
    expect(layout.itemRight).toBeLessThanOrEqual(390);
    await expectNoSidewaysScroll(page);

    await screenshot(page, "alerts-long-390");
  });

  test("on a laptop, a long resource name cut short at its column's end shows in full under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS);

    const link: Locator = (
      await cell(
        page,
        rows(page).nth(STANDALONE_ROW_INDEX),
        "Affected Resources",
      )
    ).getByRole("link", { name: STANDALONE_MONITOR });
    const layout: NameLayout = await nameLayout(link);

    // A row keeps each name to its one line, ending in "...".
    expect(layout.lineLefts).toHaveLength(1);
    expect(layout.isCutShort).toBe(true);
    expect(layout.endsInEllipsis).toBe(true);
    // 8px past its icon, as it always stood, and inside its item.
    expect(layout.lineLefts[0]! - layout.iconRight).toBeGreaterThanOrEqual(7);
    expect(layout.lineLefts[0]! - layout.iconRight).toBeLessThanOrEqual(9);
    expect(layout.nameRight).toBeLessThanOrEqual(layout.itemRight + 1);
    expect(layout.nameDir).toBeNull();

    await link.hover();

    await expect(link.locator("xpath=..")).toHaveAttribute(
      "title",
      STANDALONE_MONITOR,
    );
  });

  /*
   * On a Persian (or an Arabic) page, a row's English resource name was laid
   * out as a line of the page's: too long for its column, it was cut at its
   * start, its "..." on the left and its first words out of sight. Its name
   * is a line of its own beside its icon now (#6740), read left to right:
   * cut at its own end, its start in sight, its icon at the line's start -
   * on the right, as the page's lines start.
   */
  test("in Persian, an English resource name cut short in its row keeps its start: it reads left to right and ends in '...' at its own end, its icon on its right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?lang=fa`);

    const link: Locator = rows(page)
      .nth(STANDALONE_ROW_INDEX)
      .getByRole("link", { name: STANDALONE_MONITOR });
    const layout: NameLayout = await nameLayout(link);

    expect(layout.text).toBe(STANDALONE_MONITOR);
    expect(layout.nameDir).toBe("ltr");
    // One line, cut at its own end, which draws the "...".
    expect(layout.lineLefts).toHaveLength(1);
    expect(layout.isCutShort).toBe(true);
    expect(layout.endsInEllipsis).toBe(true);
    // Its first letter in sight: its words start where its line does.
    expect(layout.lineLefts[0]!).toBeGreaterThanOrEqual(layout.nameLeft - 1);
    expect(layout.nameLeft).toBeGreaterThanOrEqual(layout.itemLeft - 1);
    // Its icon at the line's start, on its right, 8px from it.
    expect(layout.iconLeft - layout.nameRight).toBeGreaterThanOrEqual(7);
    expect(layout.iconLeft - layout.nameRight).toBeLessThanOrEqual(9);
    expect(layout.iconRight).toBeLessThanOrEqual(layout.itemRight + 1);

    await link.hover();

    await expect(link.locator("xpath=..")).toHaveAttribute(
      "title",
      STANDALONE_MONITOR,
    );

    // The cluster's name, short enough, is whole, beside its icon.
    const cluster: NameLayout = await nameLayout(
      rows(page).first().getByRole("link", { name: CLUSTER, exact: true }),
    );

    expect(cluster.nameDir).toBe("ltr");
    expect(cluster.isCutShort).toBe(false);
    expect(cluster.endsInEllipsis).toBe(false);
    expect(cluster.iconLeft - cluster.nameRight).toBeGreaterThanOrEqual(7);
    expect(cluster.iconLeft - cluster.nameRight).toBeLessThanOrEqual(9);

    await screenshot(page, "alerts-fa-1280");
  });

  /*
   * Where a resource's link is, tabbed onto, and what a click beside it
   * opens: its focus ring and the boxes that could cut it off above or
   * below, between its item and its cell.
   */
  interface FocusedLink {
    isFocusVisible: boolean;
    outlineStyle: string;
    // Each box from its item to its cell that clips above or below it.
    clippedAboveOrBelow: Array<string>;
    /*
     * Each box from its item to its cell that clips at its sides, and how
     * far outside the link its clip lets the ring be drawn, at the link's
     * start and at its end (the least of them): a box that clips at the
     * link's own edge cuts that side of the ring off (#6862).
     */
    clippedSideways: Array<string>;
    ringRoomAtStart: number;
    ringRoomAtEnd: number;
    linkRectCount: number;
    linkLeft: number;
    linkRight: number;
    // Its icon and name: the box the link holds.
    rowLeft: number;
    rowRight: number;
    rowWidth: number;
    // From the icon's outer edge to the name's: what the box holds.
    iconToNameWidth: number;
    itemWidth: number;
    itemHeight: number;
    // How the item is laid out: a box of its own (flow-root), clipped across.
    itemDisplay: string;
    itemOverflowX: string;
    // What a click lands on halfway between the name's end and its item's.
    isPastEndTheLinks: boolean;
    isPastEndTheItems: boolean;
  }

  // Tab to a link, as a keyboard does (a focus by script draws no ring).
  async function tabTo(page: Page, link: Locator): Promise<void> {
    for (let step: number = 0; step < 150; step++) {
      await page.keyboard.press("Tab");

      if (
        await link.evaluate((element: Element): boolean => {
          return element === document.activeElement;
        })
      ) {
        break;
      }
    }

    await expect(link).toBeFocused();
  }

  // A resource's focused link, its ring and its item (FocusedLink).
  async function focusedLinkOf(link: Locator): Promise<FocusedLink> {
    return await link.evaluate((element: Element): FocusedLink => {
      const holder: Element = element.closest("td") as Element;
      const item: Element = element.parentElement as Element;
      const row: Element = element.firstElementChild as Element;
      const clipped: Array<string> = [];
      const clippedSideways: Array<string> = [];
      const isRightToLeft: boolean = getComputedStyle(item).direction === "rtl";
      const linkBox: DOMRect = element.getBoundingClientRect();
      let ringRoomAtStart: number = Number.POSITIVE_INFINITY;
      let ringRoomAtEnd: number = Number.POSITIVE_INFINITY;
      let box: Element | null = item;

      while (box) {
        const style: CSSStyleDeclaration = getComputedStyle(box);
        const overflowY: string = style.overflowY;

        if (overflowY !== "visible") {
          clipped.push(`${box.tagName.toLowerCase()}: ${overflowY}`);
        }

        /*
         * A box that clips at its sides clips at its padding box: inside
         * its borders, outside its padding.
         */
        if (style.overflowX !== "visible") {
          const boxRect: DOMRect = box.getBoundingClientRect();
          const clipLeft: number =
            boxRect.left + parseFloat(style.borderLeftWidth || "0");
          const clipRight: number =
            boxRect.right - parseFloat(style.borderRightWidth || "0");
          const roomLeft: number = linkBox.left - clipLeft;
          const roomRight: number = clipRight - linkBox.right;
          const roomAtStart: number = isRightToLeft ? roomRight : roomLeft;
          const roomAtEnd: number = isRightToLeft ? roomLeft : roomRight;

          clippedSideways.push(
            `${box.tagName.toLowerCase()}: ${style.overflowX}, ${roomAtStart.toFixed(1)}px before, ${roomAtEnd.toFixed(1)}px after`,
          );
          ringRoomAtStart = Math.min(ringRoomAtStart, roomAtStart);
          ringRoomAtEnd = Math.min(ringRoomAtEnd, roomAtEnd);
        }

        if (box === holder) {
          break;
        }

        box = box.parentElement;
      }

      const rects: Array<DOMRect> = Array.from(element.getClientRects()).filter(
        (rect: DOMRect): boolean => {
          return rect.width > 0;
        },
      );
      const itemBox: DOMRect = item.getBoundingClientRect();
      const rowBox: DOMRect = row.getBoundingClientRect();
      const parts: Array<DOMRect> = Array.from(row.children).map(
        (part: Element): DOMRect => {
          return part.getBoundingClientRect();
        },
      );
      const iconToNameWidth: number =
        Math.max(
          ...parts.map((part: DOMRect): number => {
            return part.right;
          }),
        ) -
        Math.min(
          ...parts.map((part: DOMRect): number => {
            return part.left;
          }),
        );
      const pastEnd: number =
        getComputedStyle(item).direction === "rtl"
          ? (itemBox.left + rowBox.left) / 2
          : (rowBox.right + itemBox.right) / 2;
      const hit: Element | null = document.elementFromPoint(
        pastEnd,
        rowBox.top + rowBox.height / 2,
      );

      return {
        isFocusVisible: element.matches(":focus-visible"),
        outlineStyle: getComputedStyle(element).outlineStyle,
        clippedAboveOrBelow: clipped,
        clippedSideways: clippedSideways,
        ringRoomAtStart: ringRoomAtStart,
        ringRoomAtEnd: ringRoomAtEnd,
        linkRectCount: rects.length,
        linkLeft: rects[0] ? rects[0].left : 0,
        linkRight: rects[0] ? rects[0].right : 0,
        rowLeft: rowBox.left,
        rowRight: rowBox.right,
        rowWidth: rowBox.width,
        iconToNameWidth: iconToNameWidth,
        itemWidth: itemBox.width,
        itemHeight: itemBox.height,
        itemDisplay: getComputedStyle(item).display,
        itemOverflowX: getComputedStyle(item).overflowX,
        isPastEndTheLinks: hit !== null && element.contains(hit),
        isPastEndTheItems: hit === item,
      };
    });
  }

  /*
   * Chrome draws a focused link's ring two pixels wide, just outside the
   * link. Every box between the link and its cell that clips at its sides
   * lets it be drawn there, at the link's start and at its end: the item
   * clipped at the link's own start edge, and cut the ring's start side off
   * - the left on an English page, the right on a Persian one - and both
   * sides of a name that fills the column (#6862).
   */
  const RING_WIDTH_IN_PX: number = 2;

  function expectRingWholeAtItsSides(focused: FocusedLink): void {
    // The item still clips at its sides: the ring's room is inside its clip.
    expect(focused.clippedSideways.length).toBeGreaterThan(0);
    expect({
      clippedSideways: focused.clippedSideways,
      ringRoomAtStart: focused.ringRoomAtStart >= RING_WIDTH_IN_PX,
      ringRoomAtEnd: focused.ringRoomAtEnd >= RING_WIDTH_IN_PX,
    }).toEqual({
      clippedSideways: focused.clippedSideways,
      ringRoomAtStart: true,
      ringRoomAtEnd: true,
    });
  }

  /*
   * A resource's link with a short name, tabbed onto: its ring shows whole
   * above and below it and at its sides, round its icon (or a service's
   * colour) and name and no wider, on its item's one line; and a click past
   * its name's end is its row's.
   */
  function expectRingRoundIconAndName(focused: FocusedLink): void {
    expect(focused.isFocusVisible).toBe(true);
    expect(focused.outlineStyle).not.toBe("none");
    // Nothing from its item to its cell cuts its ring off above or below.
    expect(focused.clippedAboveOrBelow).toEqual([]);
    expectRingWholeAtItsSides(focused);
    // Its item still clips across, and is still a box of its own.
    expect(focused.itemOverflowX).toBe("clip");
    expect(focused.itemDisplay).toBe("flow-root");
    // The link - its ring - is its icon (or colour) and name's width, no more.
    expect(focused.linkRectCount).toBe(1);
    expect(Math.abs(focused.linkLeft - focused.rowLeft)).toBeLessThanOrEqual(1);
    expect(Math.abs(focused.linkRight - focused.rowRight)).toBeLessThanOrEqual(
      1,
    );
    expect(
      Math.abs(focused.rowWidth - focused.iconToNameWidth),
    ).toBeLessThanOrEqual(1);
    // A short name leaves room past its end, in its item.
    expect(focused.rowWidth).toBeLessThan(focused.itemWidth - 4);
    // On its item's one 24px line, as a name alone is.
    expect(Math.round(focused.itemHeight)).toBe(24);
    // A click past its end lands on its item - the row's - not the link.
    expect(focused.isPastEndTheLinks).toBe(false);
    expect(focused.isPastEndTheItems).toBe(true);
  }

  /*
   * A resource's icon and name are a box of their own on its item's line
   * (the Dashboard's RecordLinkName). Clipped all round, as truncate clips,
   * the item would cut off the whole of the focus ring round a box as tall
   * as its line: a keyboard on a row's Affected Resources could not see
   * which resource it was on. And a box run the line's whole width would
   * make its link do so too: a click past a short name's end would open the
   * resource, not the row. The item clips across only, and the box is as
   * wide as its icon and name - on the left of an English page, on the
   * right of a Persian one.
   */
  /*
   * A click past a short name's end needs room past it. At 1280px the
   * Persian page's other columns, worded in Persian since 7ef63100d98, leave
   * the cluster's 128px name 3.6px of its item (#8751): its page is read at
   * 1440px, where the column has room again, as the English one has at
   * 1280px.
   */
  for (const [language, width] of [
    ["en", 1280],
    ["fa", 1440],
  ] as Array<[string, number]>) {
    test(`a resource's link tabbed onto shows its focus ring above and below it, round its icon and name, and a click past a short name's end is not the link's (${language})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        language === "en" ? ALERTS : `${ALERTS}?lang=${language}`,
        width,
      );

      const link: Locator = rows(page)
        .first()
        .getByRole("link", { name: CLUSTER, exact: true });

      await tabTo(page, link);

      const focused: FocusedLink = await focusedLinkOf(link);

      expectRingRoundIconAndName(focused);

      await screenshot(page, `alerts-${language}-${width}-resource-focused`);
    });
  }

  /*
   * A name long enough to fill its column - a monitor's, cut short in
   * "..." - is a link as wide as its item: the clip cut its ring off at
   * both sides (#6862). The ring shows at both now, and the name is where
   * it always stood: 8px past its icon, one line, cut at its own end.
   */
  for (const [language, width] of [
    ["en", 1280],
    ["fa", 1280],
  ] as Array<[string, number]>) {
    test(`a long resource name tabbed onto shows its focus ring at both sides, its name where it stood (${language})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        language === "en" ? ALERTS : `${ALERTS}?lang=${language}`,
        width,
      );

      const link: Locator = rows(page)
        .nth(STANDALONE_ROW_INDEX)
        .getByRole("link", { name: STANDALONE_MONITOR });
      const layout: NameLayout = await nameLayout(link);

      // Long enough to fill its column, as the name of the screenshot is.
      expect(layout.isCutShort).toBe(true);
      expect(layout.endsInEllipsis).toBe(true);
      expect(layout.lineLefts).toHaveLength(1);
      // Its words where they stood: 8px from its icon, inside its item.
      if (language === "en") {
        expect(layout.lineLefts[0]! - layout.iconRight).toBeGreaterThanOrEqual(
          7,
        );
        expect(layout.lineLefts[0]! - layout.iconRight).toBeLessThanOrEqual(9);
      } else {
        expect(layout.iconLeft - layout.nameRight).toBeGreaterThanOrEqual(7);
        expect(layout.iconLeft - layout.nameRight).toBeLessThanOrEqual(9);
      }
      expect(layout.nameRight).toBeLessThanOrEqual(layout.itemRight + 1);
      expect(layout.nameLeft).toBeGreaterThanOrEqual(layout.itemLeft - 1);

      await tabTo(page, link);

      const focused: FocusedLink = await focusedLinkOf(link);

      expect(focused.isFocusVisible).toBe(true);
      expect(focused.outlineStyle).not.toBe("none");
      expect(focused.clippedAboveOrBelow).toEqual([]);
      expectRingWholeAtItsSides(focused);
      // The item still cuts its line short, at the column's edge.
      expect(focused.itemOverflowX).toBe("clip");
      expect(Math.round(focused.itemHeight)).toBe(24);

      await screenshot(
        page,
        `alerts-${language}-${width}-long-resource-focused`,
      );
    });
  }

  /*
   * A service among the Affected Resources column (?services=1 links the
   * second alert to checkout-api alone, beside the first alert's cluster and
   * the standalone alert's monitor). Its colour stands where their icons do
   * (ServiceElement's alignWithIcons), so its name starts where theirs do down
   * the column; and its link, tabbed onto, is as wide as its colour and name.
   * Drawn as a row of its own, its 12px colour and gap put its name 8px before
   * theirs, and its link ran the column's whole width: its ring was cut off at
   * the column's edges, and a click past its name's end opened the service
   * rather than the row.
   */
  interface ResourceStart {
    text: string;
    // Where its name starts, on the page's side: its icon's.
    nameStart: number;
    // The box before its name: its icon, or the room its colour is in.
    roomLeft: number;
    roomTop: number;
    roomWidth: number;
    roomHeight: number;
    // How far its icon or colour is from its room's middle.
    markOffCentreX: number;
    markOffCentreY: number;
    markColour: string;
  }

  for (const [language, width] of [
    ["en", 1280],
    ["fa", 1440],
  ] as Array<[string, number]>) {
    test(`a service's colour stands where the others' icons do, its name starts where theirs do, and its link tabbed onto is as wide as its colour and name (${language})`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        language === "en"
          ? `${ALERTS}?services=1`
          : `${ALERTS}?services=1&lang=${language}`,
        width,
      );

      // Primary resource of row 0 (cluster + +1), row 1 (service), row 6 (monitor).
      await expect(
        rows(page).first().getByRole("link", { name: CLUSTER, exact: true }),
      ).toBeVisible();
      await expect(
        rows(page).nth(1).getByRole("link", { name: SERVICE, exact: true }),
      ).toBeVisible();
      await expect(
        rows(page)
          .nth(STANDALONE_ROW_INDEX)
          .getByRole("link", { name: STANDALONE_MONITOR, exact: true }),
      ).toBeVisible();

      const starts: Array<ResourceStart> = await page
        .locator("#alerts-table-body")
        .getByTestId("record-link-name")
        .evaluateAll((names: Array<Element>): Array<ResourceStart> => {
          const wanted: Array<string> = [
            "oneuptime-test",
            "checkout-api",
            "public-gateway - Checkout API Latency Elevated",
          ];
          const picked: Array<Element> = [];

          for (const target of wanted) {
            const match: Element | undefined = names.find(
              (name: Element): boolean => {
                return (name.textContent || "").trim() === target;
              },
            );

            if (match) {
              picked.push(match);
            }
          }

          return picked.map((name: Element): ResourceStart => {
            const row: Element = name.parentElement as Element;
            const room: Element = row.firstElementChild!
              .firstElementChild as Element;
            const mark: Element =
              room.tagName.toLowerCase() === "svg"
                ? room
                : (room.firstElementChild as Element);
            const nameBox: DOMRect = name.getBoundingClientRect();
            const roomBox: DOMRect = room.getBoundingClientRect();
            const markBox: DOMRect = mark.getBoundingClientRect();

            return {
              text: name.textContent || "",
              nameStart:
                getComputedStyle(row).direction === "rtl"
                  ? nameBox.right
                  : nameBox.left,
              roomLeft: roomBox.left,
              roomTop: roomBox.top - row.getBoundingClientRect().top,
              roomWidth: roomBox.width,
              roomHeight: roomBox.height,
              markOffCentreX:
                markBox.left +
                markBox.width / 2 -
                (roomBox.left + roomBox.width / 2),
              markOffCentreY:
                markBox.top +
                markBox.height / 2 -
                (roomBox.top + roomBox.height / 2),
              markColour: getComputedStyle(mark).backgroundColor,
            };
          });
        });

      expect(
        starts.map((each: ResourceStart): string => {
          return each.text;
        }),
      ).toEqual([CLUSTER, SERVICE, STANDALONE_MONITOR]);

      const cluster: ResourceStart = starts[0]!;

      for (const each of starts) {
        // Every name starts where the cluster's does down the column.
        expect(Math.abs(each.nameStart - cluster.nameStart)).toBeLessThan(1);
        // After a 20px room, in one place on its line.
        expect(Math.abs(each.roomLeft - cluster.roomLeft)).toBeLessThan(1);
        expect(Math.abs(each.roomTop - cluster.roomTop)).toBeLessThan(1);
        expect(Math.round(each.roomWidth)).toBe(20);
        expect(Math.round(each.roomHeight)).toBe(20);
        // Its icon or colour in its room's middle.
        expect(Math.abs(each.markOffCentreX)).toBeLessThan(1);
        expect(Math.abs(each.markOffCentreY)).toBeLessThan(1);
      }

      // The service's own colour, in the room an icon takes.
      expect(starts[1]!.markColour).toBe("rgb(99, 102, 241)");

      const link: Locator = rows(page).nth(1).getByRole("link", {
        name: SERVICE,
        exact: true,
      });

      await tabTo(page, link);

      expectRingRoundIconAndName(await focusedLinkOf(link));

      await screenshot(page, `alerts-${language}-${width}-service-focused`);
    });
  }

  test("in Persian, on a phone, a monitor's English name runs onto more lines, each from its own start on the left, its icon on the right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?lang=fa&data=long`, 390, 900);

    const layout: NameLayout = await nameLayout(
      page
        .locator("#alerts-table-body > div")
        .nth(STANDALONE_ROW_INDEX)
        .getByRole("link", { name: LONG_STANDALONE_MONITOR }),
    );

    expect(layout.text).toBe(LONG_STANDALONE_MONITOR);
    expect(layout.nameDir).toBe("ltr");
    // A card wraps it rather than cut it short.
    expect(layout.isCutShort).toBe(false);
    expect(layout.endsInEllipsis).toBe(false);
    expect(layout.lineLefts.length).toBeGreaterThanOrEqual(3);

    // Every line starts where the first does, on the left: its own start.
    for (const left of layout.lineLefts) {
      expect(Math.abs(left - layout.lineLefts[0]!)).toBeLessThanOrEqual(1);
      expect(left).toBeGreaterThanOrEqual(layout.nameLeft - 1);
    }

    // Its icon at the line's start, on the right, and nothing off the screen.
    expect(layout.iconLeft).toBeGreaterThanOrEqual(layout.nameRight);
    expect(layout.itemLeft).toBeGreaterThanOrEqual(0);
    expect(layout.itemRight).toBeLessThanOrEqual(390);
    await expectNoSidewaysScroll(page);

    await screenshot(page, "alerts-fa-long-390");
  });

  /*
   * With the column gone, the Monitor chip is how a list of one monitor's
   * alerts is asked for. A chip said its whole value on one line that could
   * not shrink: on a phone, "Monitor · oneuptime-test - High Node Memory
   * Utilization" ran past the card's edge, and the page scrolled sideways.
   */
  test("on a phone, the Monitor chip with a monitor picked stays inside the card: its words end in '...', the whole of them under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 390, 900);

    const bar: Locator = page.getByTestId("facet-filter-bar");

    // On a phone the chips are folded behind Filter.
    await bar.getByTestId("facet-filter-bar-toggle").click();
    await bar.getByRole("button", { name: "Monitor", exact: true }).click();
    await page.getByRole("option", { name: FIRST_MONITOR }).click();
    await page.getByTestId("fixture-trail").click();
    await expect(page.getByRole("listbox")).toHaveCount(0);
    await expect(page.locator("#alerts-table-body > div")).toHaveCount(1);

    const chip: Locator = bar
      .getByTestId("filter-chip")
      .filter({ hasText: FIRST_MONITOR });
    const [chipBox, barBox] = (await boxesInOneFrame([chip, bar])) as [
      FrameBox,
      FrameBox,
    ];

    expect(chipBox.x + chipBox.width).toBeLessThanOrEqual(
      barBox.x + barBox.width + 1,
    );
    await expectNoSidewaysScroll(page);

    // Its words: the chip's name and the monitor, cut short at the bar's end.
    const words: Locator = chip.locator("span.truncate").first();
    const cut: { text: string; isCutShort: boolean; ellipsis: string } =
      await words.evaluate((element: Element) => {
        return {
          text: (element as HTMLElement).innerText,
          isCutShort: element.scrollWidth > element.clientWidth,
          ellipsis: getComputedStyle(element).textOverflow,
        };
      });

    expect(cut.text).toBe(`Monitor · ${FIRST_MONITOR}`);
    expect(cut.isCutShort).toBe(true);
    expect(cut.ellipsis).toBe("ellipsis");

    // The clear button keeps its place inside the pill.
    const clearBox: Box = await box(
      chip.getByRole("button", { name: "Clear Monitor filter" }),
    );

    expect(clearBox.x + clearBox.width).toBeLessThanOrEqual(
      chipBox.x + chipBox.width,
    );

    await words.hover();

    await expect(words).toHaveAttribute("title", `Monitor · ${FIRST_MONITOR}`);

    await screenshot(page, "alerts-filtered-by-monitor-390");
  });

  test("in the dark theme, the cluster's and the standalone monitor's names read at WCAG AA", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?theme=dark`);

    for (const rowIndex of [0, STANDALONE_ROW_INDEX]) {
      const resources: Locator = await cell(
        page,
        rows(page).nth(rowIndex),
        "Affected Resources",
      );
      const links: Array<Locator> = await resources.getByRole("link").all();

      expect(links.length).toBeGreaterThan(0);

      for (const link of links) {
        const colours: { color: string; background: string } =
          await link.evaluate((element: Element) => {
            // The first box behind the name that paints a background.
            let behind: Element | null = element;
            let background: string = "rgba(0, 0, 0, 0)";
            while (behind) {
              background = getComputedStyle(behind).backgroundColor;
              if (background !== "rgba(0, 0, 0, 0)") {
                break;
              }
              behind = behind.parentElement;
            }
            return { color: getComputedStyle(element).color, background };
          });

        expect(
          contrast(colours.color, colours.background),
        ).toBeGreaterThanOrEqual(4.5);
      }
    }

    await screenshot(page, "alerts-1280-dark");
  });

  /*
   * On a phone the chips fold away behind "Filter" (FacetFilterBar). An
   * alerts list's chips - eight here, ten with two custom fields - wrapped
   * onto a line each or two under the search, Saved Views and Create, and
   * pushed the first alert down the list someone paged at night opens. The
   * seventh is Episode, whether an alert is in one (#13515), and the eighth
   * Acknowledged By (#21627).
   */
  const ALERT_CHIPS: number = 8;

  // The chips the row draws, by what they say.
  async function drawnChips(bar: Locator): Promise<Array<string>> {
    return await bar
      .getByTestId("filter-chip")
      .evaluateAll((chips: Array<Element>): Array<string> => {
        return chips
          .filter((chip: Element): boolean => {
            return chip.getClientRects().length > 0;
          })
          .map((chip: Element): string => {
            // What the chip says: its words, not its avatar's.
            const words: Element | null = chip.querySelector("span.truncate");
            return ((words || chip).textContent || "").trim();
          });
      });
  }

  test("on a phone, the chips fold behind Filter and the first alert is on the first screen; Filter opens them and folds them again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 390, 900);

    const bar: Locator = page.getByTestId("facet-filter-bar");
    const filter: Locator = bar.getByRole("button", {
      name: "Filter",
      exact: true,
    });
    const firstCard: Locator = page.locator("#alerts-table-body > div").first();

    await expect(filter).toHaveAttribute("aria-expanded", "false");
    await expect(bar.getByTestId("filter-chip")).toHaveCount(ALERT_CHIPS);
    expect(await drawnChips(bar)).toEqual([]);

    // Folded: the row is one line, Filter alone.
    const [folded, button] = (await boxesInOneFrame([bar, filter])) as [
      FrameBox,
      FrameBox,
    ];
    expect(folded.height).toBeLessThanOrEqual(button.height + 1);

    // The first alert's card starts on the first screen, its number and title in sight.
    const foldedCard: Box = await box(firstCard);
    expect(foldedCard.y + 120).toBeLessThan(900);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-filters-folded-390");

    await filter.click();

    await expect(filter).toHaveAttribute("aria-expanded", "true");
    expect(await drawnChips(bar)).toHaveLength(ALERT_CHIPS);
    // Every chip inside the screen, the cards below them.
    for (const chip of await bar.getByTestId("filter-chip").all()) {
      const chipBox: Box = await box(chip);
      expect(chipBox.x + chipBox.width).toBeLessThanOrEqual(390);
    }
    // Opened, the chips take two lines more at least, and the cards move down.
    const openCard: Box = await box(firstCard);
    expect(openCard.y - foldedCard.y).toBeGreaterThanOrEqual(2 * button.height);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-filters-open-390");

    await filter.click();

    await expect(filter).toHaveAttribute("aria-expanded", "false");
    expect(await drawnChips(bar)).toEqual([]);
    expect(Math.abs((await box(firstCard)).y - foldedCard.y)).toBeLessThan(1);
  });

  test("on a phone, a chip that holds a filter stays in sight folded, with the count and Clear all", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 390, 900);

    const bar: Locator = page.getByTestId("facet-filter-bar");
    const cards: Locator = page.locator("#alerts-table-body > div");

    await bar.getByTestId("facet-filter-bar-toggle").click();
    await bar.getByRole("button", { name: "Monitor", exact: true }).click();
    await page.getByRole("option", { name: FIRST_MONITOR }).click();
    await page.getByTestId("fixture-trail").click();
    await expect(page.getByRole("listbox")).toHaveCount(0);
    await expect(cards).toHaveCount(1);

    /*
     * Folded again: Filter, with its count, the Monitor chip and Clear all.
     * Its name says the count as a sentence, "Filter: 1 applied"
     * (FacetFilterBar, d7b86b0b39f), where it read "Filter 1".
     */
    const filter: Locator = bar.getByRole("button", {
      name: "Filter: 1 applied",
      exact: true,
    });
    await filter.click();
    await expect(filter).toHaveAttribute("aria-expanded", "false");

    expect(await drawnChips(bar)).toEqual([`Monitor · ${FIRST_MONITOR}`]);
    await expect(bar.getByTestId("facet-filter-bar-count")).toHaveText("1");
    const clearAll: Locator = bar.getByTestId("facet-filter-bar-clear-all");
    await expect(clearAll).toBeVisible();

    /*
     * Clear all sits on Filter's line, at its far end, and the chip that
     * holds the filter on the line under them: two lines, not three. At the
     * row's end it wrapped onto a line of its own under the chip.
     */
    const [filterBox, clearBox, chipBox] = (await boxesInOneFrame([
      filter,
      clearAll,
      bar.locator('[data-filter-chip-set="true"]').first(),
    ])) as [FrameBox, FrameBox, FrameBox];
    expect(
      Math.abs(
        clearBox.y + clearBox.height / 2 - (filterBox.y + filterBox.height / 2),
      ),
    ).toBeLessThan(2);
    expect(clearBox.x).toBeGreaterThan(filterBox.x + filterBox.width);
    expect(clearBox.x + clearBox.width).toBeLessThanOrEqual(390);
    expect(chipBox.y).toBeGreaterThanOrEqual(filterBox.y + filterBox.height);
    expect((await box(bar)).height).toBeLessThan(
      filterBox.height + chipBox.height + 20,
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-filters-folded-filtered-390");

    // The chip's own clear still works folded.
    await bar.getByRole("button", { name: "Clear Monitor filter" }).click();

    await expect(cards).toHaveCount(ALERT_ROW_COUNT);
    await expect(
      bar.getByRole("button", { name: "Filter", exact: true }),
    ).toHaveAttribute("aria-expanded", "false");
    expect(await drawnChips(bar)).toEqual([]);
    await expect(bar.getByTestId("facet-filter-bar-clear-all")).toHaveCount(0);
  });

  for (const width of [768, 1280]) {
    test(`at ${width}px nothing folds: Filter is the row's label and every chip is drawn`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, ALERTS, width, 900);

      const bar: Locator = page.getByTestId("facet-filter-bar");

      await expect(bar.getByTestId("facet-filter-bar-toggle")).toHaveCount(0);
      await expect(bar.getByTestId("facet-filter-bar-label")).toHaveText(
        "Filter",
      );
      await expect(bar).toHaveAttribute("data-folded", "false");
      expect(await drawnChips(bar)).toHaveLength(ALERT_CHIPS);
    });
  }

  test("in the dark theme, Filter reads at WCAG AA on the phone's card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?theme=dark`, 390, 900);

    const filter: Locator = page.getByTestId("facet-filter-bar-toggle");
    const colours: { color: string; background: string } =
      await filter.evaluate((element: Element) => {
        // The first box behind the words that paints a background.
        let behind: Element | null = element;
        let background: string = "rgba(0, 0, 0, 0)";
        while (behind) {
          background = getComputedStyle(behind).backgroundColor;
          if (background !== "rgba(0, 0, 0, 0)") {
            break;
          }
          behind = behind.parentElement;
        }
        return { color: getComputedStyle(element).color, background };
      });

    expect(contrast(colours.color, colours.background)).toBeGreaterThanOrEqual(
      4.5,
    );

    await screenshot(page, "alerts-filters-folded-390-dark");
  });
});

test.describe("rows are 48px whatever they hold", () => {
  test("text, pills, a label, avatars, a dash and the row's buttons all sit on the 24px line; more labels add a line each", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=rich`);

    const rows: Locator = bodyRows(page, "Monitors-table");

    await expect(rows).toHaveCount(4);

    /*
     * 48px and the hairline under every row but the last; a row's labels
     * are listed one under another (OneUptime issue #5187), so each label
     * after the first adds its 24px line and the 4px between two: the
     * second row's two labels make it 28px taller, the last row's four 84.
     */
    expect(await rowHeights(rows)).toEqual([49, 49 + 28, 49, 48 + 3 * 28]);

    // The labels of a monitor with four: all four, one under another, in natural order.
    const ping: Locator = rows.nth(3);

    await expect(
      ping.getByTestId("table-labels").getByTestId("pill"),
    ).toHaveText(["Customer facing", "Database", "EU West", "Production"]);
    await expect(ping.getByTestId("table-labels-more")).toHaveCount(0);

    await screenshot(page, "monitors-rich-1280");
  });

  test("'N more labels' shows every label in the cell, in order, and 'Show less' folds them again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=labels`);

    // "Assign loyalty card": five labels, handed over in a scrambled order.
    const assign: Locator = bodyRows(page, "Monitors-table").nth(3);
    const pills: Locator = assign
      .getByTestId("table-labels")
      .getByTestId("pill");

    await expect(pills).toHaveText([
      "1.Category=Application",
      "2.SubCategory=Website",
      "3.Item=Connectivity",
    ]);
    await expect(assign.getByTestId("table-labels-more")).toHaveText(
      "2 more labels",
    );

    await assign.getByTestId("table-labels-more").click();
    await expect(pills).toHaveText([
      "1.Category=Application",
      "2.SubCategory=Website",
      "3.Item=Connectivity",
      "4.Business System=Customer Mobile App",
      "10.Owner=Loyalty Platform Team",
    ]);

    // Opening the labels is the labels' click, not the row's.
    expect((await fixture(page)).navigations).toEqual([]);

    await assign.getByTestId("table-labels-less").click();
    await expect(pills).toHaveCount(3);
    await expect(assign.getByTestId("table-labels-more")).toBeVisible();
  });

  test("each part of a cell starts on the row's line, level with its neighbours", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=rich`);

    const row: Locator = bodyRows(page, "Monitors-table").nth(1);
    const firstLineTops: Array<number> = await row
      .locator("td")
      .evaluateAll((cells: Array<Element>): Array<number> => {
        return cells.map((cell: Element): number => {
          const content: Element = cell.firstElementChild || cell;
          return Math.round(content.getBoundingClientRect().top);
        });
      });

    const top: number = firstLineTops[1]!;

    for (const value of firstLineTops) {
      // The 30px buttons are centred on the line: 3px above it.
      expect(Math.abs(value - top)).toBeLessThanOrEqual(3);
    }
  });

  test("a page's own text-sm value is on the row's 24px line, level with the words beside it; a pill keeps its own height", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ROLES}?data=rich`, 1440);

    const row: Locator = page
      .locator("#network-device-roles-table-body > tr")
      .first();
    const cells: Locator = row.locator("td");

    /*
     * Device Roles draws its key as <span className="text-sm font-mono">:
     * text-sm's 20px line, set at the top of the row's 24px one, stood 2px
     * above the name beside it.
     */
    const key: Locator = cells.nth(3).locator("> div > span").first();
    await expect(key).toHaveText("router");

    const lines: { key: string; pill: string } = await row.evaluate(
      (element: Element): { key: string; pill: string } => {
        const tds: Array<Element> = Array.from(element.children);
        const keySpan: Element = tds[3]!.querySelector(
          ":scope > div > span",
        ) as Element;
        const pill: Element = tds[6]!.querySelector(
          ":scope > div > *",
        ) as Element;

        return {
          key: getComputedStyle(keySpan).lineHeight,
          pill: getComputedStyle(pill).lineHeight,
        };
      },
    );

    expect(lines.key).toBe("24px");
    // The Layer pill is laid out as a box of its own: its own line.
    expect(lines.pill).not.toBe("24px");

    // Its words sit level with the name's (fonts apart, within a pixel).
    const middleOf: (cell: Locator) => Promise<number> = async (
      cell: Locator,
    ): Promise<number> => {
      return await cell.evaluate((element: Element): number => {
        const range: Range = document.createRange();
        range.selectNodeContents(element);
        const rect: DOMRect | undefined = Array.from(range.getClientRects())
          .filter((candidate: DOMRect): boolean => {
            return candidate.width > 0;
          })
          .pop();

        return rect ? rect.top + rect.height / 2 : Number.NaN;
      });
    };

    const keyMiddle: number = await middleOf(key);
    const nameMiddle: number = await middleOf(cells.nth(2).locator("> div"));

    expect(Math.abs(keyMiddle - nameMiddle)).toBeLessThanOrEqual(1);
  });
});

/*
 * OneUptime issues #5187 and #5183: the Monitors list of a customer who
 * numbers their labels ("1.Category=...", "2.SubCategory=...",
 * "3.Item=...", "4.Business System=..."). Side by side on the row's one
 * line, the labels ran past the column's edge, cut off mid-word, in
 * whatever order the database joined them. Now each row's labels are
 * listed one under another, as Affected Resources lists a row's resources,
 * in natural order - numbered labels first, by their numbers - and none is
 * cut off: a label is as wide as its name, up to the 20rem a value takes,
 * and only a longer one ends in "...", its whole name under the pointer.
 * On a phone, where nothing points, a long label runs onto a next line.
 */
test.describe("a row's labels, one under another, in natural order", () => {
  type PillBox = {
    text: string;
    top: number;
    bottom: number;
    left: number;
    right: number;
    isCut: boolean;
    textOverflow: string;
  };

  // The pills of a row's (or a card's) labels, as drawn.
  async function pillBoxes(row: Locator): Promise<Array<PillBox>> {
    return await row
      .getByTestId("table-labels")
      .getByTestId("pill")
      .evaluateAll((pills: Array<Element>): Array<PillBox> => {
        return pills.map((pill: Element): PillBox => {
          const box: DOMRect = pill.getBoundingClientRect();
          const words: Element = pill.querySelector(
            "[data-testid='pill-text']",
          ) as Element;

          return {
            text: (pill.textContent || "").trim(),
            top: box.top,
            bottom: box.bottom,
            left: box.left,
            right: box.right,
            isCut: words.scrollWidth > words.clientWidth,
            textOverflow: getComputedStyle(words).textOverflow,
          };
        });
      });
  }

  for (const theme of ["light", "dark"]) {
    test(`the Monitors list of the issues, at 1280 in the ${theme} theme: each row's labels one under another, in order`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        `${MONITORS}?data=labels${theme === "dark" ? "&theme=dark" : ""}`,
      );

      const rows: Locator = bodyRows(page, "Monitors-table");

      await expect(rows).toHaveCount(6);

      const expected: Array<Array<string>> = [
        ["Claude"],
        [
          "1.Category=Application",
          "2.SubCategory=Website",
          "3.Item=Connectivity",
          "4.Business System=Customer Mobile App",
        ],
        [
          "3.Item=Connectivity",
          "4.Business System=Customer Mobile App",
          "5.Escalation=Loyalty Platform Engineering, Customer Mobile App Integrations",
        ],
        [
          "1.Category=Application",
          "2.SubCategory=Website",
          "3.Item=Connectivity",
        ],
        [
          "2.SubCategory=Website",
          "5.Escalation=Loyalty Platform Engineering, Customer Mobile App Integrations",
        ],
        [],
      ];

      for (let index: number = 0; index < expected.length; index++) {
        const row: Locator = rows.nth(index);
        const boxes: Array<PillBox> = await pillBoxes(row);

        expect(
          boxes.map((box: PillBox): string => {
            return box.text;
          }),
        ).toEqual(expected[index]);

        for (let place: number = 1; place < boxes.length; place++) {
          // Under the one before - on a line of its own, never beside it.
          expect(
            boxes[place]!.top - boxes[place - 1]!.bottom,
          ).toBeGreaterThanOrEqual(4);
          expect(Math.abs(boxes[place]!.left - boxes[0]!.left)).toBeLessThan(1);
        }
      }

      // A monitor without labels: the quiet dash.
      const labelsColumn: number = (
        await page.locator("thead th").allInnerTexts()
      ).findIndex((title: string): boolean => {
        return title.trim() === "Labels";
      });

      expect(labelsColumn).toBeGreaterThan(0);
      await expect(
        rows
          .nth(5)
          .locator("td")
          .nth(labelsColumn)
          .getByTestId("table-empty-value"),
      ).toHaveCount(1);

      await screenshot(page, `monitors-labels-1280-${theme}`);
    });
  }

  test("nothing is cut off: a label is as wide as its name, and only one longer than the column ends in '...', whole under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=labels`);

    const rows: Locator = bodyRows(page, "Monitors-table");
    const { column, rowsPills } = await page.evaluate(
      (): {
        column: { left: number; right: number };
        rowsPills: Array<Array<PillBox>>;
      } => {
        const header: Element = Array.from(
          document.querySelectorAll("thead th"),
        ).find((cell: Element): boolean => {
          return (cell.textContent || "").includes("Labels");
        })!;
        const headerRect: DOMRect = header.getBoundingClientRect();
        const bodyRowElements: Array<Element> = Array.from(
          document.querySelectorAll("#Monitors-table-body > tr"),
        ).slice(0, 5);

        return {
          column: { left: headerRect.left, right: headerRect.right },
          rowsPills: bodyRowElements.map((row: Element): Array<PillBox> => {
            const pills: Array<Element> = Array.from(
              row.querySelectorAll(
                "[data-testid='table-labels'] [data-testid='pill']",
              ),
            );
            return pills.map((pill: Element): PillBox => {
              const rect: DOMRect = pill.getBoundingClientRect();
              const words: Element = pill.querySelector(
                "[data-testid='pill-text']",
              ) as Element;

              return {
                text: (pill.textContent || "").trim(),
                top: rect.top,
                bottom: rect.bottom,
                left: rect.left,
                right: rect.right,
                isCut: words.scrollWidth > words.clientWidth,
                textOverflow: getComputedStyle(words).textOverflow,
              };
            });
          }),
        };
      },
    );
    const longName: string =
      "5.Escalation=Loyalty Platform Engineering, Customer Mobile App Integrations";

    for (let index: number = 0; index < 5; index++) {
      for (const box of rowsPills[index]!) {
        // Inside its column, never past its edge.
        expect(box.left).toBeGreaterThanOrEqual(column.left);
        expect(box.right).toBeLessThanOrEqual(column.right + 0.5);

        // The customer's longest: whole.
        if (box.text !== longName) {
          expect([box.text, box.isCut]).toEqual([box.text, false]);
        } else {
          // At the 20rem a value takes, ending in an ellipsis.
          expect(box.isCut).toBe(true);
          expect(box.textOverflow).toBe("ellipsis");
          expect(Math.round(box.right - box.left)).toBe(320);
        }
      }
    }

    // The longest of the issue's labels, whole, not at the cap.
    const business: PillBox = rowsPills[1]![3]!;
    expect(business.text).toBe("4.Business System=Customer Mobile App");
    expect(business.right - business.left).toBeLessThan(320);

    const cut: Locator = rows
      .nth(2)
      .getByTestId("table-labels")
      .getByTestId("pill-text")
      .filter({ hasText: "5.Escalation" });

    await cut.hover();
    await expect(cut).toHaveAttribute("title", longName);
  });

  test("the Labels facet offers the labels in the same order, numbered ones first", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=labels`);

    await page
      .getByRole("button", { name: /^Labels/ })
      .first()
      .click();
    // Read once the labels have come.
    await expect(page.getByRole("option", { name: "Claude" })).toBeVisible();

    const options: Array<string> = (
      await page.getByRole("option").allInnerTexts()
    ).map((text: string): string => {
      return text.trim();
    });
    const labels: Array<string> = options.filter((text: string): boolean => {
      return [
        "1.Category=Application",
        "2.SubCategory=Website",
        "3.Item=Connectivity",
        "4.Business System=Customer Mobile App",
        "10.Owner=Loyalty Platform Team",
        "Claude",
        "Production",
      ].includes(text);
    });

    expect(labels).toEqual([
      "1.Category=Application",
      "2.SubCategory=Website",
      "3.Item=Connectivity",
      "4.Business System=Customer Mobile App",
      "10.Owner=Loyalty Platform Team",
      "Claude",
      "Production",
    ]);

    // Asked for by name: the server reads labels by name in natural order.
    const asked: Array<unknown> = (await fixture(page)).listRequests
      .filter((request: { tableName: string }): boolean => {
        return request.tableName === "Label";
      })
      .map((request: unknown): unknown => {
        return (request as { sort: unknown }).sort;
      });

    expect(asked).toContainEqual({ name: "ASC" });
  });

  for (const theme of ["light", "dark"]) {
    test(`on a phone in the ${theme} theme, a card lists them one under another and a long one runs onto a next line`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        `${GALLERY}?data=labels${theme === "dark" ? "&theme=dark" : ""}`,
        390,
        900,
      );

      // The gallery's third row: "Loyalty web service", three labels.
      const card: Locator = page.locator("#gallery-kinds-body > div").nth(2);
      const boxes: Array<PillBox> = await pillBoxes(card);

      expect(
        boxes.map((box: PillBox): string => {
          return box.text;
        }),
      ).toEqual([
        "3.Item=Connectivity",
        "4.Business System=Customer Mobile App",
        "5.Escalation=Loyalty Platform Engineering, Customer Mobile App Integrations",
      ]);

      for (let place: number = 1; place < boxes.length; place++) {
        expect(
          boxes[place]!.top - boxes[place - 1]!.bottom,
        ).toBeGreaterThanOrEqual(4);
      }

      // Nothing cut off, and nothing past the screen's edge.
      for (const box of boxes) {
        expect([box.text, box.isCut]).toEqual([box.text, false]);
        expect(box.right).toBeLessThanOrEqual(390);
      }

      // The long one takes two lines; the short ones one.
      const long: PillBox = boxes[2]!;
      expect(long.bottom - long.top).toBeGreaterThan(30);
      expect(boxes[0]!.bottom - boxes[0]!.top).toBeLessThan(26);

      await screenshot(page, `gallery-labels-390-${theme}`);
    });
  }

  /*
   * "2 more labels" was a padded grey button: 36px tall, a gap above it and
   * another under it, in a grey (gray-400) that read at 2.5:1. It is the
   * product's show-more link now, on a 24px line of its own - the line a
   * label takes - so a row of five labels folded is as tall as a row of
   * four.
   */
  type ListLine = { top: number; bottom: number; left: number };

  async function listLines(row: Locator): Promise<Array<ListLine>> {
    return await row
      .getByTestId("table-labels")
      .evaluate((list: Element): Array<ListLine> => {
        return Array.from(list.children).map((line: Element): ListLine => {
          const lineBox: DOMRect = line.getBoundingClientRect();
          return {
            top: lineBox.top,
            bottom: lineBox.bottom,
            left: lineBox.left,
          };
        });
      });
  }

  for (const theme of ["light", "dark"]) {
    test(`'N more labels' is a link on a line of its own under the labels, at WCAG AA in the ${theme} theme`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        `${MONITORS}?data=labels${theme === "dark" ? "&theme=dark" : ""}`,
      );

      const rows: Locator = bodyRows(page, "Monitors-table");
      const assign: Locator = rows.nth(3);
      const more: Locator = assign.getByTestId("table-labels-more");

      await expect(more).toHaveText("2 more labels");
      await expect(more).toHaveAttribute("aria-expanded", "false");

      // Three labels and the link: four 24px lines, 4px apart.
      const lines: Array<ListLine> = await listLines(assign);

      expect(lines).toHaveLength(4);

      for (let place: number = 0; place < lines.length; place++) {
        expect(Math.round(lines[place]!.bottom - lines[place]!.top)).toBe(24);

        if (place > 0) {
          expect(Math.round(lines[place]!.top - lines[place - 1]!.bottom)).toBe(
            4,
          );
        }
      }

      // Folded, five labels take the room of four (the row above has four).
      const heights: Array<number> = await rowHeights(rows);
      expect(heights[3]).toBe(heights[1]);

      // Its box starts where the labels do, its words just inside it.
      const [firstPill, link] = (await boxesInOneFrame([
        assign.getByTestId("table-labels").getByTestId("pill").first(),
        more,
      ])) as [FrameBox, FrameBox];

      expect(Math.abs(link.x - firstPill.x)).toBeLessThan(1);
      expect(Math.round(link.height)).toBe(20);

      const look: {
        color: string;
        background: string;
        fontSize: string;
        fontWeight: string;
      } = await more.evaluate((element: Element) => {
        // The first box behind the words that paints a background.
        let behind: Element | null = element;
        let background: string = "rgba(0, 0, 0, 0)";
        while (behind) {
          background = getComputedStyle(behind).backgroundColor;
          if (background !== "rgba(0, 0, 0, 0)") {
            break;
          }
          behind = behind.parentElement;
        }
        const style: CSSStyleDeclaration = getComputedStyle(element);
        return {
          color: style.color,
          background,
          fontSize: style.fontSize,
          fontWeight: style.fontWeight,
        };
      });

      expect(contrast(look.color, look.background)).toBeGreaterThanOrEqual(4.5);
      expect(look.fontSize).toBe("12px");
      expect(Number(look.fontWeight)).toBeGreaterThanOrEqual(500);

      await screenshot(page, `monitors-labels-more-1280-${theme}`);
    });
  }

  test("the keyboard opens and folds a row's labels and stays on the link, its ring whole inside the column", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=labels`);

    const assign: Locator = bodyRows(page, "Monitors-table").nth(3);
    const pills: Locator = assign
      .getByTestId("table-labels")
      .getByTestId("pill");
    const more: Locator = assign.getByTestId("table-labels-more");

    // Tab to it, as a keyboard does (a focus by script draws no ring).
    for (let step: number = 0; step < 80; step++) {
      await page.keyboard.press("Tab");

      if (
        await more.evaluate((element: Element): boolean => {
          return element === document.activeElement;
        })
      ) {
        break;
      }
    }

    await expect(more).toBeFocused();

    /*
     * The ring is drawn inside the link's box, and the box inside the
     * column - inside any box between it and its cell that clips, and
     * inside the cell's padding: a ring outside it lost its left side at
     * the edge. (A list's cell leaves the clip to its items, #6862, so the
     * box it stays inside may be the cell's own.)
     */
    const ring: { shadow: string; left: number; clipLeft: number } =
      await more.evaluate((element: Element) => {
        const cell: Element = element.closest("td") as Element;
        let clip: Element | null = element.parentElement;
        while (
          clip &&
          clip !== cell &&
          getComputedStyle(clip).overflowX !== "clip"
        ) {
          clip = clip.parentElement;
        }
        const clipBox: DOMRect | null = clip
          ? clip.getBoundingClientRect()
          : null;
        const clipLeft: number =
          clip === cell && clipBox
            ? clipBox.left + parseFloat(getComputedStyle(cell).paddingLeft)
            : clipBox
              ? clipBox.left
              : -1;
        return {
          shadow: getComputedStyle(element).boxShadow,
          left: element.getBoundingClientRect().left,
          clipLeft: clipLeft,
        };
      });

    expect(ring.shadow).toContain("inset");
    expect(ring.clipLeft).toBeGreaterThan(0);
    expect(ring.left).toBeGreaterThanOrEqual(ring.clipLeft - 0.5);

    await page.keyboard.press("Enter");

    // Open: every label, and the same link - still focused - folds them.
    await expect(pills).toHaveCount(5);
    const less: Locator = assign.getByTestId("table-labels-less");
    await expect(less).toBeFocused();
    await expect(less).toHaveText("Show less");
    await expect(less).toHaveAttribute("aria-expanded", "true");

    await page.keyboard.press("Enter");

    await expect(pills).toHaveCount(3);
    await expect(more).toBeFocused();
    await expect(more).toHaveAttribute("aria-expanded", "false");

    // The labels' own keys, never the row's: nothing opened.
    expect((await fixture(page)).navigations).toEqual([]);
  });

  test("on a phone, a card with five labels shows three and '2 more labels', which shows them all", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${GALLERY}?data=labels`, 390, 900);

    // The gallery's fourth row: "Assign loyalty card", five labels.
    const card: Locator = page.locator("#gallery-kinds-body > div").nth(3);
    const pills: Locator = card.getByTestId("table-labels").getByTestId("pill");
    const more: Locator = card.getByTestId("table-labels-more");

    await expect(pills).toHaveText([
      "1.Category=Application",
      "2.SubCategory=Website",
      "3.Item=Connectivity",
    ]);
    await expect(more).toHaveText("2 more labels");

    const lines: Array<ListLine> = await listLines(card);
    expect(lines).toHaveLength(4);
    expect(Math.round(lines[3]!.bottom - lines[3]!.top)).toBe(24);
    expect(Math.round(lines[3]!.top - lines[2]!.bottom)).toBe(4);

    await more.click();

    await expect(pills).toHaveText([
      "1.Category=Application",
      "2.SubCategory=Website",
      "3.Item=Connectivity",
      "4.Business System=Customer Mobile App",
      "10.Owner=Loyalty Platform Team",
    ]);
    await expect(card.getByTestId("table-labels-less")).toHaveText("Show less");

    // Nothing past the screen's edge, and the tap opened nothing else.
    await expectNoSidewaysScroll(page);
    expect((await fixture(page)).navigations).toEqual([]);

    await screenshot(page, "gallery-labels-open-390");
  });

  test("in German the fold reads '2 weitere Beschriftungen', in the words of the column's title", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=labels&lang=de`);

    await expect(
      page.locator("thead th").filter({ hasText: "Beschriftungen" }),
    ).toHaveCount(1);
    await expect(
      bodyRows(page, "Monitors-table").nth(3).getByTestId("table-labels-more"),
    ).toHaveText("2 weitere Beschriftungen");
  });
});

test.describe("a value too long for its column", () => {
  test("is cut short inside its column - two lines, then an ellipsis - and shows in full under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=long`);

    /*
     * The incident's title: a column after the row's name keeps its 20rem.
     * The long list folds at 1280px (TableFit), its labels and owners on
     * lines of their own under the title: the title is the cell's first
     * lines - two of them, from its start, before it is cut short
     * (TableFoldedValues' TABLE_FOLDED_MAIN_LINE_CLASS_NAME).
     */
    const value: Locator = bodyRows(page, "incidents-table")
      .filter({ hasText: "Checkout requests time out" })
      .locator("td")
      .nth(2)
      .locator("> div");
    const title: Locator = value.locator("[data-table-folded-main]");

    await expect(value.getByTestId("table-folded-value").first()).toBeVisible();

    const measure: {
      width: number;
      height: number;
      scrollHeight: number;
      clientHeight: number;
      scrollWidth: number;
      clientWidth: number;
      lineClamp: string;
    } = await title.evaluate((element: Element) => {
      const style: CSSStyleDeclaration = getComputedStyle(element);
      return {
        width: element.getBoundingClientRect().width,
        height: element.getBoundingClientRect().height,
        scrollHeight: element.scrollHeight,
        clientHeight: element.clientHeight,
        scrollWidth: element.scrollWidth,
        clientWidth: element.clientWidth,
        lineClamp: style.getPropertyValue("-webkit-line-clamp"),
      };
    });

    /*
     * Capped at 20rem, on two of the row's 24px lines - never one line cut
     * after a few words, never past its column - and the rest of the title
     * cut off, with an ellipsis, after the second.
     */
    expect(measure.width).toBeLessThanOrEqual(320);
    expect(measure.lineClamp).toBe("2");
    expect(Math.round(measure.height)).toBe(48);
    expect(measure.scrollHeight).toBeGreaterThan(measure.clientHeight);
    expect(measure.scrollWidth).toBeLessThanOrEqual(measure.clientWidth);

    /*
     * Under the pointer, over its line: the title in full - not its labels
     * and owners after it, which are on lines of their own already.
     */
    await title.hover();
    await expect(title).toHaveAttribute(
      "title",
      "Checkout requests time out for customers in every EU region while the payments gateway retries callbacks against the primary database",
    );
    await expect(value).not.toHaveAttribute("title", /.+/);

    await screenshot(page, "incidents-long-1280");
  });

  test("so the Status Pages list fits its card at 1280px, its View in sight - it ran 200px past it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${STATUS_PAGES}?data=long`);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );

    const viewButtons: Array<Locator> = await page
      .getByRole("button", { name: "View Status Page" })
      .all();
    const [card, ...buttons] = (await boxesInOneFrame([
      page.getByTestId("card").first(),
      ...viewButtons,
    ])) as [FrameBox, ...Array<FrameBox>];

    for (const button of buttons) {
      expect(button.x + button.width).toBeLessThanOrEqual(card.x + card.width);
    }

    // And nothing reaches past the page.
    await expectNoSidewaysScroll(page);
  });

  test("a resource's name in a list ends in an ellipsis, its icon beside it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=long`, 1600);

    // Its place among the columns drawn (the long list folds even at 1600px).
    const resources: number = (await header(page).allInnerTexts())
      .map((title: string): string => {
        return title.trim();
      })
      .indexOf("Affected Resources");

    expect(resources).toBeGreaterThan(-1);

    // The list's first item: its first resource's link's holder.
    const resource: Locator = bodyRows(page, "incidents-table")
      .filter({ hasText: "Checkout requests time out" })
      .locator("td")
      .nth(resources)
      .getByRole("link")
      .first()
      .locator("xpath=..");

    /*
     * The name is a line of its own beside its icon (the Dashboard's
     * RecordLinkName): it, not its item, is cut short and draws the "...".
     */
    const measure: {
      textOverflow: string;
      scrollWidth: number;
      clientWidth: number;
      isItemCutShort: boolean;
      itemRight: number;
      icon: { top: number; bottom: number; right: number };
      name: { top: number; bottom: number; left: number; right: number };
    } = await resource.evaluate((element: Element) => {
      const name: Element = element.querySelector(
        '[data-testid="record-link-name"]',
      ) as Element;
      const icon: DOMRect = (
        element.querySelector("svg") as Element
      ).getBoundingClientRect();
      const line: DOMRect = name.getBoundingClientRect();

      return {
        textOverflow: getComputedStyle(name).textOverflow,
        scrollWidth: name.scrollWidth,
        clientWidth: name.clientWidth,
        isItemCutShort: element.scrollWidth > element.clientWidth,
        itemRight: element.getBoundingClientRect().right,
        icon: { top: icon.top, bottom: icon.bottom, right: icon.right },
        name: {
          top: line.top,
          bottom: line.bottom,
          left: line.left,
          right: line.right,
        },
      };
    });

    expect(measure.textOverflow).toBe("ellipsis");
    expect(measure.scrollWidth).toBeGreaterThan(measure.clientWidth);
    // Its item holds it: the name ends, in "...", inside the column.
    expect(measure.isItemCutShort).toBe(false);
    expect(measure.name.right).toBeLessThanOrEqual(measure.itemRight + 1);
    // Its icon beside it, on its line.
    expect(measure.name.left).toBeGreaterThanOrEqual(measure.icon.right);
    expect(measure.icon.top).toBeGreaterThanOrEqual(measure.name.top - 1);
    expect(measure.icon.bottom).toBeLessThanOrEqual(measure.name.bottom + 1);
  });
});

test.describe("a row's name uses the room its row has", () => {
  const LONG_STATUS_PAGE: string =
    "Customer-Facing Status Page for EU-West Enterprise Customers, Partners and Resellers (Primary)";

  interface NameMeasure {
    fill: string | null;
    width: number;
    height: number;
    scrollHeight: number;
    clientHeight: number;
    lineClamp: string;
  }

  async function measureName(name: Locator): Promise<NameMeasure> {
    return await name.evaluate((element: Element): NameMeasure => {
      const style: CSSStyleDeclaration = getComputedStyle(element);
      return {
        fill: element.getAttribute("data-fill"),
        width: element.getBoundingClientRect().width,
        height: element.getBoundingClientRect().height,
        scrollHeight: element.scrollHeight,
        clientHeight: element.clientHeight,
        lineClamp: style.webkitLineClamp,
      };
    });
  }

  function statusPageName(page: Page, row: number): Locator {
    return bodyRows(page, "status-page-table")
      .nth(row)
      .locator("td")
      .nth(1)
      .locator("> div");
  }

  test("in a table that fits, a long name runs past 20rem to its column's end, cut short after its first line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${STATUS_PAGES}?data=long`);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );

    const name: Locator = statusPageName(page, 2);
    const measure: NameMeasure = await measureName(name);

    expect(measure.fill).toBe("true");
    // Past the 20rem a name used to stop at...
    expect(measure.width).toBeGreaterThan(320);
    // ...and still one line of the row's 24px, the rest held back.
    expect(Math.round(measure.height)).toBe(24);
    expect(measure.lineClamp).toBe("1");
    expect(measure.scrollHeight).toBeGreaterThan(measure.clientHeight);

    // The column of prose beside it keeps its share: never under 10rem.
    const description: Box = await box(
      bodyRows(page, "status-page-table").nth(2).locator("td").nth(2),
    );
    expect(description.width).toBeGreaterThanOrEqual(160);

    // A short name's row is still 48px and its hairline, as before.
    expect((await rowHeights(bodyRows(page, "status-page-table")))[1]).toBe(49);

    await name.hover();
    await expect(name).toHaveAttribute("title", LONG_STATUS_PAGE);

    await screenshot(page, "status-pages-long-1280");
  });

  test("at 1000px it gives way, down to 10rem, so the table fits instead of scrolling", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${STATUS_PAGES}?data=long`, 1000);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );

    const measure: NameMeasure = await measureName(statusPageName(page, 2));

    expect(measure.fill).toBe("true");
    expect(measure.width).toBeLessThan(320);
    expect(measure.width).toBeGreaterThanOrEqual(160);
    expect(Math.round(measure.height)).toBe(24);

    // Every row's View is on the card: nothing scrolls out of sight.
    const viewButtons: Array<Locator> = await page
      .getByRole("button", { name: "View Status Page" })
      .all();
    const [card, ...buttons] = (await boxesInOneFrame([
      page.getByTestId("card").first(),
      ...viewButtons,
    ])) as [FrameBox, ...Array<FrameBox>];

    for (const button of buttons) {
      expect(button.x + button.width).toBeLessThanOrEqual(card.x + card.width);
    }

    await screenshot(page, "status-pages-long-1000");
  });

  /*
   * Its row's View is "View" now, not "View Status Page": 900px fits too.
   * Below about 840px even 10rem does not fit; a table only up to 2rem too
   * wide stays given way, and further past a card narrower than 48rem
   * (724px here) a table that does not fit is drawn as cards (TableFit) -
   * its rows no longer scroll under their sticky View, a row's name and
   * its buttons in sight and nothing between them. (Its Owners header,
   * which no longer sorts by a record's id, is 18px narrower than it was:
   * at 820px the list is within those 2rem now.)
   */
  test("at 790px even 10rem does not fit: in a card that narrow each row is a card, its name whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${STATUS_PAGES}?data=long`, 790);

    const cards: Locator = page.locator("#status-page-table-body > div");

    await expect(cards).toHaveCount(3);
    await expect(page.locator("table")).toHaveCount(0);

    // The long name is the card's first line, whole over the lines it needs.
    const name: Locator = cards.nth(2).locator("dd").first();

    await expect(name).toHaveText(LONG_STATUS_PAGE);
    expect(
      await name.evaluate((element: Element): boolean => {
        return (
          element.scrollWidth <= element.clientWidth &&
          element.scrollHeight <= element.clientHeight + 1
        );
      }),
    ).toBe(true);

    // The band over the cards: the select-all box, and the list's order.
    await expect(page.getByTestId("table-cards-header")).toBeVisible();

    await expectNoSidewaysScroll(page);

    await screenshot(page, "status-pages-long-790");
  });

  test("a window made narrower and wider again moves between the two, and settles - with no error on the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${STATUS_PAGES}?data=long`, 1280);

    const scrollBox: Locator = page.getByTestId("table-scroll");
    const name: Locator = statusPageName(page, 2);
    const cards: Locator = page.locator("#status-page-table-body > div");

    // Cards where the rows cannot fit a card narrower than 48rem; rows otherwise.
    for (const [width, isCards] of [
      [790, true],
      [1000, false],
      [780, true],
      [1280, false],
    ] as Array<[number, boolean]>) {
      await page.setViewportSize({ width: width, height: 900 });

      if (isCards) {
        await expect(cards).toHaveCount(3);
        await expect(page.locator("table")).toHaveCount(0);
      } else {
        await expect(scrollBox).toHaveAttribute("data-overflowing", "false");
        await expect(name).toHaveAttribute("data-fill", "true");
      }
    }

    // A window's edge dragged across both, a few pixels a frame, and back.
    for (let width: number = 1280; width >= 780; width -= 7) {
      await page.setViewportSize({ width: width, height: 900 });
    }
    for (let width: number = 780; width <= 1280; width += 9) {
      await page.setViewportSize({ width: width, height: 900 });
    }
    await expect(scrollBox).toHaveAttribute("data-overflowing", "false");
    await expect(name).toHaveAttribute("data-fill", "true");

    // Settled: a moment later nothing has flipped back.
    const before: string = await name.evaluate((element: Element): string => {
      return element.outerHTML;
    });
    await page.waitForTimeout(300);
    expect(
      await name.evaluate((element: Element): string => {
        return element.outerHTML;
      }),
    ).toBe(before);
  });

  test("a person - a picture beside a name over an email - keeps its cap and its lines; a long name ends in an ellipsis, whole under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${GALLERY}?table=people&data=long`);

    const rows: Locator = bodyRows(page, "gallery-people");

    await expect(rows).toHaveCount(4);

    const person: Locator = rows.nth(3).locator("td").nth(1).locator("> div");
    const measure: NameMeasure = await measureName(person);

    // Not a line of text: it would wrap inside itself if set free.
    expect(measure.fill).toBe("false");
    expect(measure.width).toBeLessThanOrEqual(320);

    /*
     * The long name is still one line, and as tall as a short one. An
     * ellipsis splits a line's text into fragments of its own, so the
     * lines are counted by where their fragments sit, not how many there
     * are.
     */
    const nameLine: Locator = rows.nth(3).getByTestId("user-name-line");
    const nameLineTops: Array<number> = await nameLine.evaluate(
      (element: Element): Array<number> => {
        const range: Range = document.createRange();
        range.selectNodeContents(element);

        return Array.from(range.getClientRects())
          .filter((rect: DOMRect): boolean => {
            return rect.width > 0;
          })
          .map((rect: DOMRect): number => {
            return Math.round(rect.top);
          });
      },
    );
    expect(new Set(nameLineTops).size).toBe(1);

    const short: NameMeasure = await measureName(
      rows.nth(0).locator("td").nth(1).locator("> div"),
    );
    expect(Math.round(measure.height)).toBe(Math.round(short.height));

    /*
     * It used to be cut off mid-letter by the cell's clip, no sign there
     * was more: the name line ends in an ellipsis inside its cell now.
     */
    const cut: {
      textOverflow: string;
      isCut: boolean;
      right: number;
      cellRight: number;
    } = await person.evaluate(
      (
        container: Element,
      ): {
        textOverflow: string;
        isCut: boolean;
        right: number;
        cellRight: number;
      } => {
        const element: Element = container.querySelector(
          "[data-testid='user-name-line']",
        )!;
        const cellRect: DOMRect = container.getBoundingClientRect();
        return {
          textOverflow: getComputedStyle(element).textOverflow,
          isCut: element.scrollWidth > element.clientWidth,
          right: element.getBoundingClientRect().right,
          cellRight: cellRect.left + cellRect.width,
        };
      },
    );
    expect(cut.textOverflow).toBe("ellipsis");
    expect(cut.isCut).toBe(true);
    expect(cut.right).toBeLessThanOrEqual(cut.cellRight + 1);

    // The whole name - and the email under it - under the pointer.
    await person.hover();
    await expect(person).toHaveAttribute(
      "title",
      /^Maximiliana Alexandrina Featherstonehaugh-Cholmondeley of the Platform Reliability Guild\s+maximiliana@acme-commerce\.example$/,
    );

    // A short name is not cut, and gets no tooltip repeating it.
    const shortPerson: Locator = rows
      .nth(0)
      .locator("td")
      .nth(1)
      .locator("> div");
    await shortPerson.hover();
    await expect(shortPerson).not.toHaveAttribute("title", /.+/);

    await screenshot(page, "gallery-people-1280");
  });
});

/*
 * "Tables that run past their card": beside a side menu at 1280px a card is
 * about 938px wide, and table after table ran its rows under the sticky
 * Actions column for a header of two words or a name 30px too long. A table
 * now gives way before it scrolls - its header's names break between their
 * words, then its long values are cut short a little more, never below 8rem
 * - and scrolls as before only when that is not enough. The gallery's give
 * table (?table=give) is a list of hosts just too wide for such a card; the
 * Shell around it is 64px narrower than the window, so a 1002px window gives
 * the 938px of a card at 1280 beside a side menu. Its Created date is short
 * ("Oct 6, 10:05" - TableDate), so it is drawn whole down to a 1051px card
 * and its header's names wrap from there to 980px; past its card even
 * given way, it scrolls only the last few pixels (up to 2rem), and in a
 * card narrower than 48rem its rows are cards (TableFit).
 */
test.describe("a table gives way before its rows scroll", () => {
  const GIVE: string = `${GALLERY}?table=give`;

  interface GiveReading {
    overflowing: string | null;
    wrapsHeaders: boolean;
    gives: Array<string | null>;
    hostWidths: Array<number>;
    headerHeight: number;
    tableWidth: number;
    boxWidth: number;
  }

  async function readGive(page: Page): Promise<GiveReading> {
    return await page.evaluate((): GiveReading => {
      const box: Element = document.querySelector(
        '[data-testid="table-scroll"]',
      ) as Element;
      const table: HTMLTableElement = box.querySelector(
        "table",
      ) as HTMLTableElement;
      const hosts: Array<HTMLElement> = Array.from(
        document.querySelectorAll<HTMLElement>(
          "#gallery-give-body > tr > td:nth-child(3) > div",
        ),
      );

      return {
        overflowing: box.getAttribute("data-overflowing"),
        wrapsHeaders: table.getAttribute("data-wrap-headers") === "true",
        gives: hosts.map((host: HTMLElement): string | null => {
          return host.getAttribute("data-give");
        }),
        hostWidths: hosts.map((host: HTMLElement): number => {
          return Math.round(host.getBoundingClientRect().width);
        }),
        headerHeight: Math.round(
          (table.querySelector("thead tr") as Element).getBoundingClientRect()
            .height,
        ),
        tableWidth: Math.round(table.getBoundingClientRect().width),
        boxWidth: Math.round(box.getBoundingClientRect().width),
      };
    });
  }

  function giveRows(page: Page): Locator {
    return bodyRows(page, "gallery-give");
  }

  async function expectRowButtonsOnTheCard(page: Page): Promise<void> {
    const viewButtons: Array<Locator> = await giveRows(page)
      .getByRole("button", { name: "View Monitor" })
      .all();
    const [card, ...buttons] = (await boxesInOneFrame([
      page.getByTestId("card").first(),
      ...viewButtons,
    ])) as [FrameBox, ...Array<FrameBox>];

    for (const button of buttons) {
      expect(button.x + button.width).toBeLessThanOrEqual(card.x + card.width);
    }
  }

  test("wide enough, it is drawn as it is: its header on one line, every value whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 1280);
    await expect(giveRows(page)).toHaveCount(4);

    const reading: GiveReading = await readGive(page);

    expect(reading.overflowing).toBe("false");
    expect(reading.wrapsHeaders).toBe(false);
    expect(reading.gives).toEqual([null, null, null, null]);
    // One line of 12px names on the band, its two rules.
    expect(reading.headerHeight).toBeLessThanOrEqual(39);
  });

  test("a little too wide, its header's names break between their words - and nothing is cut short", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 1060);
    await expect(giveRows(page)).toHaveCount(4);

    const reading: GiveReading = await readGive(page);

    expect(reading.overflowing).toBe("false");
    expect(reading.wrapsHeaders).toBe(true);
    expect(reading.gives).toEqual([null, null, null, null]);
    expect(reading.tableWidth).toBeLessThanOrEqual(reading.boxWidth);

    // "Poll Interval (Minutes)" over a 5: on two lines, never inside a word.
    const poll: Locator = header(page).filter({
      hasText: "Poll Interval (Minutes)",
    });
    const lines: Array<number> = await poll
      .locator("span")
      .first()
      .evaluate((element: Element): Array<number> => {
        const range: Range = document.createRange();
        range.selectNodeContents(element);
        return Array.from(range.getClientRects())
          .filter((rect: DOMRect): boolean => {
            return rect.width > 0;
          })
          .map((rect: DOMRect): number => {
            return Math.round(rect.top);
          });
      });
    expect(new Set(lines).size).toBeGreaterThan(1);
    expect(reading.headerHeight).toBeGreaterThan(39);

    await expectRowButtonsOnTheCard(page);
    await screenshot(page, "gallery-give-1060");
  });

  test("too wide for that - the card beside a side menu at 1280px - its long host names are cut short, never below 8rem, whole under the pointer; its date, count and status stay whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 1002);
    await expect(giveRows(page)).toHaveCount(4);

    const reading: GiveReading = await readGive(page);

    expect(reading.overflowing).toBe("false");
    expect(reading.wrapsHeaders).toBe(true);
    expect(reading.gives).toEqual(["line", "line", "line", "line"]);
    expect(reading.tableWidth).toBeLessThanOrEqual(reading.boxWidth);

    for (const width of reading.hostWidths) {
      expect(width).toBeGreaterThanOrEqual(128);
      expect(width).toBeLessThan(320);
    }

    // One line of each host, cut short where its column ends.
    const host: Locator = giveRows(page)
      .nth(0)
      .locator("td")
      .nth(2)
      .locator("> div");
    const cut: { lineClamp: string; height: number; isCut: boolean } =
      await host.evaluate(
        (
          element: Element,
        ): { lineClamp: string; height: number; isCut: boolean } => {
          return {
            lineClamp: getComputedStyle(element).webkitLineClamp,
            height: Math.round(element.getBoundingClientRect().height),
            isCut: element.scrollHeight > element.clientHeight,
          };
        },
      );
    expect(cut).toEqual({ lineClamp: "1", height: 24, isCut: true });
    // Every row keeps its 48px.
    expect(new Set(await rowHeights(giveRows(page)))).toEqual(
      new Set([49, 48]),
    );

    await host.hover();
    await expect(host).toHaveAttribute(
      "title",
      "web-prod-03.eu-west-1.acme-commerce.internal",
    );

    // A date, a count and a status are never cut short.
    for (const column of [3, 4, 5]) {
      const value: Locator = giveRows(page)
        .nth(0)
        .locator("td")
        .nth(column)
        .locator("> div");
      await expect(value).not.toHaveAttribute("data-give", /.+/);
      expect(
        await value.evaluate((element: Element): boolean => {
          return element.scrollWidth <= element.clientWidth;
        }),
      ).toBe(true);
    }

    await expectRowButtonsOnTheCard(page);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "gallery-give-1002");
  });

  /*
   * A value cut short shows its first line to its column's end, the "..."
   * where the room runs out, as a value cut with an ellipsis does. Broken
   * only between words, "web-prod-03.eu-west-1.acme-commerce.internal"
   * ended at "web-prod-03.eu-west-..." with a third of its column empty,
   * and each host was cut at a different width.
   */
  test("a value cut short runs to its column's end: never short at a hyphen or a space", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 1002);
    await expect(giveRows(page)).toHaveCount(4);

    const lines: Array<{ give: string | null; box: number; gap: number }> =
      await page.evaluate(
        (): Array<{ give: string | null; box: number; gap: number }> => {
          return Array.from(
            document.querySelectorAll<HTMLElement>(
              "#gallery-give-body > tr > td:nth-child(3) > div",
            ),
          ).map((host: HTMLElement) => {
            const range: Range = document.createRange();
            range.selectNodeContents(host);
            const parts: Array<DOMRect> = Array.from(
              range.getClientRects(),
            ).filter((rect: DOMRect): boolean => {
              return rect.width > 0;
            });
            // The first line: the parts that sit highest.
            const top: number = Math.min(
              ...parts.map((rect: DOMRect): number => {
                return Math.round(rect.top);
              }),
            );
            const right: number = Math.max(
              ...parts
                .filter((rect: DOMRect): boolean => {
                  return Math.round(rect.top) === top;
                })
                .map((rect: DOMRect): number => {
                  return rect.right;
                }),
            );
            const box: DOMRect = host.getBoundingClientRect();

            return {
              give: host.getAttribute("data-give"),
              box: Math.round(box.width),
              gap: Math.round(box.right - right),
            };
          });
        },
      );

    expect(lines).toHaveLength(4);
    for (const line of lines) {
      expect(line.give).toBe("line");
      // No more empty than an ellipsis is wide.
      expect(line.gap).toBeLessThanOrEqual(16);
    }
  });

  /*
   * A name no wider than the 10rem a name set free gives way to has
   * nothing to give: it is not set free, and its column is as wide as its
   * longest name - the room goes to the hosts beside it. "Checkout API"
   * stood in a 10rem column while the person on call beside it was cut
   * short to "ada@acme-co...".
   */
  test("short names keep their own width: not set free, their column no wider than the longest of them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 1002);
    await expect(giveRows(page)).toHaveCount(4);

    const names: Array<{ fill: string | null; box: number; words: number }> =
      await page.evaluate(
        (): Array<{ fill: string | null; box: number; words: number }> => {
          return Array.from(
            document.querySelectorAll<HTMLElement>(
              "#gallery-give-body > tr > td:nth-child(2) > div",
            ),
          ).map((name: HTMLElement) => {
            const range: Range = document.createRange();
            range.selectNodeContents(name);

            return {
              fill: name.getAttribute("data-fill"),
              box: Math.round(name.getBoundingClientRect().width),
              words: Math.round(range.getBoundingClientRect().width),
            };
          });
        },
      );

    expect(names).toHaveLength(4);

    const longest: number = Math.max(
      ...names.map((name: { words: number }): number => {
        return name.words;
      }),
    );
    // "Billing Reconciler", the longest, is under the 10rem floor.
    expect(longest).toBeLessThan(160);

    for (const name of names) {
      expect(name.fill).toBe("false");
      expect(name.box).toBeLessThanOrEqual(longest + 1);
    }
  });

  /*
   * In German at 1280px the alerts list was 19px past its card given way,
   * and 147px past it drawn whole: a table that only just does not fit
   * stays given way, the end of its last value scrolling under the row's
   * buttons (TABLE_NEARLY_FITS_WITHIN_IN_PX; up to 8rem in a card of 48rem
   * or more, TableFit's TABLE_WIDE_BOX_NEARLY_FITS_WITHIN_IN_PX).
   */
  test("only just too wide given way - a few pixels past its card - it stays given way, the last of them scrolling under its Actions", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 840);
    await expect(giveRows(page)).toHaveCount(4);

    const reading: GiveReading = await readGive(page);

    expect(reading.overflowing).toBe("true");
    expect(reading.wrapsHeaders).toBe(true);
    expect(reading.gives).toEqual(["line", "line", "line", "line"]);
    expect(reading.tableWidth).toBeGreaterThan(reading.boxWidth);
    expect(reading.tableWidth - reading.boxWidth).toBeLessThanOrEqual(32);
    await expectRowButtonsOnTheCard(page);
  });

  test("too wide even given way, in a card narrower than 48rem, each row is a card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 800);

    await expect(page.locator("#gallery-give-body > div")).toHaveCount(4);
    await expect(page.locator("table")).toHaveCount(0);
    await expectNoSidewaysScroll(page);
  });

  /*
   * The gallery's wide table: twelve columns, none of which a page marked
   * to fold, in a card wider than 48rem - 372px too wide given way.
   */
  test("too wide even so, it scrolls as it did: its header on one line, every value whole, its Actions in sight", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${GALLERY}?table=wide`, 1024);

    const scroller: Locator = page.getByTestId("table-scroll");
    const table: Locator = scroller.locator("table");

    await expect(scroller).toHaveAttribute("data-overflowing", "true");
    await expect(table).not.toHaveAttribute("data-wrap-headers", /.+/);
    await expect(table.locator("[data-give]")).toHaveCount(0);
    expect(
      Math.round((await box(table.locator("thead tr").first())).height),
    ).toBeLessThanOrEqual(39);

    // Each row's buttons on the card, the cells scrolling under them.
    const actionCells: Array<Locator> = await bodyRows(page, "gallery-wide")
      .locator("td:last-child")
      .all();
    const [card, ...cells] = (await boxesInOneFrame([
      page.getByTestId("card").first(),
      ...actionCells,
    ])) as [FrameBox, ...Array<FrameBox>];

    for (const cell of cells) {
      expect(cell.x + cell.width).toBeLessThanOrEqual(card.x + card.width);
    }
  });

  test("a window made narrower and wider again goes through every reading and settles, with no error on the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GIVE, 1280);
    await expect(giveRows(page)).toHaveCount(4);

    const scrollBox: Locator = page.getByTestId("table-scroll");
    const table: Locator = scrollBox.locator("table");
    const firstHost: Locator = giveRows(page)
      .nth(0)
      .locator("td")
      .nth(2)
      .locator("> div");

    for (const [width, overflowing, wraps, give] of [
      [1002, "false", "true", "line"],
      [1280, "false", null, null],
      [840, "true", "true", "line"],
      [1060, "false", "true", null],
      [800, "cards", null, null],
      [1002, "false", "true", "line"],
    ] as Array<[number, string, string | null, string | null]>) {
      await page.setViewportSize({ width: width, height: 900 });

      // In a card narrower than 48rem, rows that do not fit are cards.
      if (overflowing === "cards") {
        await expect(page.locator("#gallery-give-body > div")).toHaveCount(4);
        await expect(table).toHaveCount(0);
        continue;
      }

      await expect(scrollBox).toHaveAttribute("data-overflowing", overflowing);
      if (wraps) {
        await expect(table).toHaveAttribute("data-wrap-headers", wraps);
      } else {
        await expect(table).not.toHaveAttribute("data-wrap-headers", /.+/);
      }
      if (give) {
        await expect(firstHost).toHaveAttribute("data-give", give);
      } else {
        await expect(firstHost).not.toHaveAttribute("data-give", /.+/);
      }
    }

    // A window's edge dragged across all of them, and back.
    for (let width: number = 1280; width >= 820; width -= 11) {
      await page.setViewportSize({ width: width, height: 900 });
    }
    for (let width: number = 820; width <= 1002; width += 7) {
      await page.setViewportSize({ width: width, height: 900 });
    }
    await page.setViewportSize({ width: 1002, height: 900 });
    await expect(scrollBox).toHaveAttribute("data-overflowing", "false");
    await expect(firstHost).toHaveAttribute("data-give", "line");

    const settled: string = await table.evaluate((element: Element): string => {
      return element.outerHTML;
    });
    await page.waitForTimeout(300);
    expect(
      await table.evaluate((element: Element): string => {
        return element.outerHTML;
      }),
    ).toBe(settled);
  });
});

/*
 * A row's View says "View": the row names its record in its first column
 * and the list's title its kind, so "View Scheduled Maintenance Template"
 * on every row only took two columns' room. Its name still says what it
 * views, for a screen reader and for every spec that presses it.
 */
test.describe("a row's View", () => {
  test("says View on every row, and is named by what it views", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich`);

    const views: Array<Locator> = await bodyRows(page, "incidents-table")
      .getByRole("button", { name: "View Incident", exact: true })
      .all();

    expect(views.length).toBe(5);
    for (const view of views) {
      await expect(view).toHaveText("View");
      await expect(view).toHaveAttribute("aria-label", "View Incident");
      // The row's button is narrow: its word and its padding.
      expect((await box(view)).width).toBeLessThan(70);
    }
  });

  /*
   * German's View is "Anzeigen", the verb its names use: the word a row
   * shows is in the name a voice command looks for (WCAG 2.5.3).
   */
  test("in German, 'Anzeigen' on the row, named 'Vorfall anzeigen'", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?lang=de`);

    const view: Locator = bodyRows(page, "incidents-table")
      .first()
      .getByRole("button", { name: "Vorfall anzeigen", exact: true });

    await expect(view).toHaveText("Anzeigen");
    await expect(view).toHaveAttribute("aria-label", "Vorfall anzeigen");
  });
});

/*
 * A table drawn without a card has one hairline at its top, as a card
 * does: its frame's border, with the header band's top rule dropped under
 * it. The two drew a 2px top edge no card has.
 */
test.describe("a table drawn without a card", () => {
  test("has one hairline at its top: its frame's, the band's own rule dropped under it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${GALLERY}?table=plain`);

    const edge: { frame: string; band: string; gap: number } =
      await page.evaluate((): { frame: string; band: string; gap: number } => {
        const scroll: Element = document.querySelector(
          '[data-testid="table-scroll"]',
        ) as Element;
        const frame: Element = scroll.parentElement as Element;
        const band: Element = scroll.querySelector("thead th") as Element;

        return {
          frame: getComputedStyle(frame).borderTopWidth,
          band: getComputedStyle(band).borderTopWidth,
          gap: Math.round(
            band.getBoundingClientRect().top -
              frame.getBoundingClientRect().top,
          ),
        };
      });

    expect(edge).toEqual({ frame: "1px", band: "0px", gap: 1 });
    // The band keeps its rule under its names, over the rows.
    expect(
      await header(page)
        .first()
        .evaluate((element: Element): string => {
          return getComputedStyle(element).borderBottomWidth;
        }),
    ).toBe("1px");
  });
});

/*
 * At 840px the fixture's card is 776px: the rich incidents list folds, and
 * is still far too wide - in a card that wide it is not drawn as cards
 * (TableFit draws cards below 48rem), so its rows scroll as they did.
 */
test.describe("a table wider than its card", () => {
  test("scrolls sideways in its own box, its Actions column stuck at the card's edge", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich`, 840);

    const scroller: Locator = page.getByTestId("table-scroll");

    await expect(scroller).toHaveAttribute("data-overflowing", "true");

    const card: Box = await box(page.getByTestId("card").first());
    const views: Array<Locator> = await page
      .getByRole("button", { name: "View Incident" })
      .all();

    expect(views.length).toBe(5);

    for (const scrollLeft of [0, 300, 100000]) {
      await scroller.evaluate((element: Element, left: number): void => {
        element.scrollLeft = left;
      }, scrollLeft);

      for (const view of views) {
        const button: Box = await box(view);
        expect(button.x).toBeGreaterThan(card.x);
        expect(button.x + button.width).toBeLessThanOrEqual(
          card.x + card.width,
        );
      }
    }

    // Ruled off from the cells that pass under it.
    const actionsCell: Locator = bodyRows(page, "incidents-table")
      .first()
      .locator("td")
      .last();

    expect(
      await actionsCell.evaluate((element: Element) => {
        const style: CSSStyleDeclaration = getComputedStyle(element);
        return {
          position: style.position,
          borderLeftWidth: style.borderLeftWidth,
        };
      }),
    ).toEqual({ position: "sticky", borderLeftWidth: "1px" });

    // The page itself never scrolls sideways.
    await expectNoSidewaysScroll(page);

    await scroller.evaluate((element: Element): void => {
      element.scrollLeft = 200;
    });
    await screenshot(page, "incidents-rich-scrolled-840");
  });

  /*
   * A pill that says why (ExplainedPill, as a reminder rule's "Never
   * reminds") in a column that sits under the stuck Actions column at
   * 1280px: the browser counts the room under the column as in sight, so
   * the keyboard's focus used to land on the pill behind View and ⋯, its
   * ring and words hidden and its reason pointing at the column (#5282).
   * The rows now scroll on until it is clear (TableStickyEndFocus). Each
   * reading is one evaluate, once the rows have stopped moving.
   *
   * The test needs the pill under the column before the focus lands, or
   * there is nothing to scroll for. Since the Persian words of 7ef63100d98
   * the Persian page's columns put it clear of the column at 1280px
   * (#8751), so that page is read at 1024px, where it starts under the
   * column again; and the test says so first, should the columns move again.
   */
  for (const [language, isRightToLeft, reason, width] of [
    ["en", false, "This rule never sends a reminder", 1280],
    // The Dashboard's Persian words for it (Locales/fa.json).
    ["fa", true, "این قاعده هرگز یادآوری نمی‌فرستد", 1024],
  ] as Array<[string, boolean, string, number]>) {
    test(`the keyboard never leaves a focused pill under the stuck Actions column${
      isRightToLeft ? ", right to left too (?lang=fa)" : ""
    }`, async ({ page }: { page: Page }) => {
      await open(
        page,
        `${GALLERY}?table=wide&data=rich${
          language === "en" ? "" : `&lang=${language}`
        }`,
        width,
      );

      const scroller: Locator = page.getByTestId("table-scroll");
      const row: Locator = bodyRows(page, "gallery-wide").first();
      const pill: Locator = row.getByTestId("never-reminds-5");

      await expect(scroller).toHaveAttribute("data-overflowing", "true");

      // Before the focus lands, the pill is partly under the stuck column.
      const atRest: { underTheColumn: boolean; scrollLeft: number } =
        await pill.evaluate(
          (
            element: Element,
          ): { underTheColumn: boolean; scrollLeft: number } => {
            const stuck: Element = Array.from(
              (element.closest("tr") as Element).children,
            ).find((cell: Element): boolean => {
              return getComputedStyle(cell).position === "sticky";
            }) as Element;
            const pillBox: DOMRect = element.getBoundingClientRect();
            const stuckBox: DOMRect = stuck.getBoundingClientRect();

            return {
              underTheColumn:
                pillBox.left < stuckBox.right && pillBox.right > stuckBox.left,
              scrollLeft: (
                element.closest("[data-testid='table-scroll']") as Element
              ).scrollLeft,
            };
          },
        );
      expect(atRest).toEqual({ underTheColumn: true, scrollLeft: 0 });

      // From the row's select box, the next stop is the pill.
      await row.getByRole("checkbox").focus();
      await page.keyboard.press("Tab");
      await expect(pill).toBeFocused();

      // The rows scroll as soon as the focus lands: read once they rest.
      await expect
        .poll(async (): Promise<number> => {
          return await scroller.evaluate((element: Element): number => {
            return element.scrollLeft;
          });
        })
        .not.toBe(0);

      const reading: {
        pill: { left: number; right: number };
        stuck: { left: number; right: number };
        box: { left: number; right: number };
      } = await pill.evaluate(
        (
          element: Element,
        ): {
          pill: { left: number; right: number };
          stuck: { left: number; right: number };
          box: { left: number; right: number };
        } => {
          const cells: Array<Element> = Array.from(
            (element.closest("tr") as Element).children,
          );
          const stuck: Element = cells.find((cell: Element): boolean => {
            return getComputedStyle(cell).position === "sticky";
          }) as Element;
          const edges: (target: Element) => {
            left: number;
            right: number;
          } = (target: Element): { left: number; right: number } => {
            const rect: DOMRect = target.getBoundingClientRect();
            return { left: rect.left, right: rect.right };
          };

          return {
            pill: edges(element),
            stuck: edges(stuck),
            box: edges(
              element.closest("[data-testid='table-scroll']") as Element,
            ),
          };
        },
      );

      if (isRightToLeft) {
        // The column is stuck at the left; the pill ends 12px clear of it.
        expect(reading.stuck.left).toBeLessThan(reading.pill.left);
        expect(reading.pill.left).toBeGreaterThanOrEqual(
          reading.stuck.right + 11,
        );
        expect(reading.pill.right).toBeLessThanOrEqual(reading.box.right);
      } else {
        expect(reading.pill.right).toBeLessThanOrEqual(reading.stuck.left - 11);
        expect(reading.pill.left).toBeGreaterThanOrEqual(reading.box.left);
      }

      // Its reason shows beside it, not over the column.
      await expect(page.getByRole("tooltip")).toContainText(reason);
      await screenshot(
        page,
        `wide-focused-pill-clear-of-stuck-column-${language}`,
      );

      // Tab goes on to the row's View, in the stuck column: the rows stay.
      const scrolled: number = await scroller.evaluate(
        (element: Element): number => {
          return element.scrollLeft;
        },
      );
      await page.keyboard.press("Tab");
      await expect(
        row.locator("td").last().getByRole("button").first(),
      ).toBeFocused();
      expect(
        await scroller.evaluate((element: Element): number => {
          return element.scrollLeft;
        }),
      ).toBe(scrolled);
    });
  }

  test("a row under the pointer lights up across the stuck column too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich`);

    const row: Locator = bodyRows(page, "incidents-table").first();

    await row.getByText("Checkout latency above 2 seconds").hover();

    // gray-50, on the row and on its stuck Actions cell alike, once faded in.
    await expect
      .poll(async (): Promise<Array<string>> => {
        return await row.evaluate((element: Element): Array<string> => {
          return [
            getComputedStyle(element).backgroundColor,
            getComputedStyle(element.lastElementChild as Element)
              .backgroundColor,
          ];
        });
      })
      .toEqual(["rgb(249, 250, 251)", "rgb(249, 250, 251)"]);
  });
});

test.describe("the header row stays in sight", () => {
  test("on a long page it sticks to the top while the rows scroll under it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(
      page,
      `${MONITORS}?rows=30&all-monitors-table-view=${encodeURIComponent(
        JSON.stringify({ itemsOnPage: 50 }),
      )}`,
      1280,
      700,
    );

    await expect(bodyRows(page, "Monitors-table")).toHaveCount(34);
    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );

    await page.evaluate((): void => {
      window.scrollTo(0, 1200);
    });

    const name: Box = await box(
      page.getByRole("columnheader", { name: "Name" }),
    );

    expect(Math.round(name.y)).toBe(0);
    await expect(
      page.getByRole("columnheader", { name: "Name" }),
    ).toBeInViewport();

    await page.screenshot({
      path: path.join(SCREENSHOTS, "monitors-long-scrolled-synthetic.png"),
      animations: "disabled",
    });
  });

  test("a table whose rows scroll sideways keeps its header in place - it could not follow them", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Folded and still too wide for its 776px card (see "a table wider than its card").
    await open(page, `${INCIDENTS}?data=rich&rows=20`, 840, 700);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "true",
    );

    const position: string = await page
      .getByRole("columnheader", { name: "Title" })
      .evaluate((element: Element): string => {
        return getComputedStyle(element).position;
      });

    // Not sticky: relative only so its column's edge sits on it (ColumnResize).
    expect(position).toBe("relative");
  });

  test("a table that scrolled sideways and fits again - the window made wider - sticks its header again", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Too wide for its 776px card even folded; folded, it fits at 1280px.
    await open(page, `${INCIDENTS}?data=rich`, 840);

    const scrollBox: Locator = page.getByTestId("table-scroll");
    const nameHeader: Locator = page.getByRole("columnheader", {
      name: "Title",
    });
    const positionOf: (cell: Locator) => Promise<string> = async (
      cell: Locator,
    ): Promise<string> => {
      return await cell.evaluate((element: Element): string => {
        return getComputedStyle(element).position;
      });
    };

    await expect(scrollBox).toHaveAttribute("data-overflowing", "true");
    // Not sticky: relative only so its column's edge sits on it (ColumnResize).
    expect(await positionOf(nameHeader)).toBe("relative");

    await page.setViewportSize({ width: 1280, height: 900 });

    await expect(scrollBox).toHaveAttribute("data-overflowing", "false");
    // Its own box's sideways scroll, left from a moment ago, is not a box around it.
    await expect
      .poll(async (): Promise<string> => {
        return await positionOf(nameHeader);
      })
      .toBe("sticky");
  });
});

test.describe("a row opens its record", () => {
  test("on a click on its own words", async ({ page }: { page: Page }) => {
    await open(page, MONITORS);

    const row: Locator = bodyRows(page, "Monitors-table").filter({
      hasText: "Checkout API",
    });

    expect(
      await row.evaluate((element: Element): string => {
        return getComputedStyle(element).cursor;
      }),
    ).toBe("pointer");

    await row.getByText("API", { exact: true }).click();

    await expect
      .poll((): string => {
        return pathOf(page);
      })
      .toBe(`${MONITORS}/60000000-0000-4000-8000-000000000002`);
  });

  test("not on its select box, its ⋯ or a menu the ⋯ opens", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, MONITORS);

    const row: Locator = bodyRows(page, "Monitors-table").first();

    await row.getByRole("checkbox").check();
    await row.getByTestId("row-actions-more-button").click();
    await expect(page.getByRole("menu")).toBeVisible();
    await page.keyboard.press("Escape");

    expect((await fixture(page)).navigations).toEqual([]);
    expect(pathOf(page)).toBe(MONITORS);
  });

  test("Cmd or Ctrl opens it in a new tab", async ({
    page,
    context,
  }: {
    page: Page;
    context: BrowserContext;
  }) => {
    await open(page, MONITORS);

    const opened: Promise<Page> = context.waitForEvent("page");

    await bodyRows(page, "Monitors-table")
      .filter({ hasText: "Marketing Website" })
      .getByText("Website", { exact: true })
      .click({ modifiers: ["ControlOrMeta"] });

    const tab: Page = await opened;

    expect(tab.url()).toContain(
      `/monitors/60000000-0000-4000-8000-000000000003`,
    );
    await tab.close();
    // This page stays where it was.
    expect(pathOf(page)).toBe(MONITORS);
  });

  test("a link inside it goes where the link goes", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENTS);

    await bodyRows(page, "incidents-table")
      .first()
      .getByRole("link", { name: "INC-2" })
      .click();

    await expect
      .poll((): string => {
        return pathOf(page);
      })
      .toBe(`${INCIDENTS}/40000000-0000-4000-8000-000000000002`);
  });

  test("on a phone, a tap on its card", async ({ page }: { page: Page }) => {
    await open(page, MONITORS, 390, 900);

    await page
      .locator("#Monitors-table-body > div")
      .nth(1)
      .getByText("Checkout API")
      .click();

    await expect
      .poll((): string => {
        return pathOf(page);
      })
      .toBe(`${MONITORS}/60000000-0000-4000-8000-000000000002`);
  });
});

test.describe("on a phone", () => {
  test("each row is a card of names over values, nothing past the screen's edge", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich`, 390, 900);

    const cards: Locator = page.locator("#incidents-table-body > div");

    await expect(cards).toHaveCount(5);
    await expect(cards.first().locator("dt").first()).toHaveText(
      "Incident Number",
    );
    expect(
      await cards
        .first()
        .locator("dd")
        .first()
        .evaluate((element: Element): string => {
          return getComputedStyle(element).fontWeight;
        }),
    ).toBe("500");

    await expectNoSidewaysScroll(page);

    await screenshot(page, "incidents-rich-390");
  });

  /*
   * A card wraps a value rather than cut it short, and on a Persian (or an
   * Arabic) phone an English title's lines were laid out as the page's:
   * each lined up on the right, ragged on the left, where it starts. A
   * card's value reads its own way now, as its cell does in a table
   * (#6741): each line from its own start, the value still at the card's
   * start.
   */
  test("in Persian, an English title on a card reads left to right, each of its lines from its own start", async ({
    page,
  }: {
    page: Page;
  }) => {
    const TITLE: string =
      "Checkout requests time out for customers in every EU region while the payments gateway retries callbacks against the primary database";

    await open(page, `${INCIDENTS}?data=long&lang=fa`, 390, 900);

    const value: Locator = page
      .locator("#incidents-table-body > div dd")
      .filter({ hasText: TITLE })
      .first();

    await expect(value).toHaveAttribute("dir", "ltr");

    const layout: {
      lineLefts: Array<number>;
      left: number;
      right: number;
      fieldLeft: number;
      fieldRight: number;
    } = await value.evaluate((element: Element) => {
      const walker: TreeWalker = document.createTreeWalker(
        element,
        NodeFilter.SHOW_TEXT,
      );
      const lefts: Map<number, number> = new Map();
      let node: Node | null = walker.nextNode();

      while (node) {
        if ((node.textContent || "").trim()) {
          const range: Range = document.createRange();
          range.selectNodeContents(node);
          for (const rect of Array.from(range.getClientRects())) {
            const top: number = Math.round(rect.top);
            lefts.set(top, Math.min(lefts.get(top) ?? rect.left, rect.left));
          }
        }
        node = walker.nextNode();
      }

      const frame: DOMRect = element.getBoundingClientRect();
      const field: DOMRect = (
        element.parentElement as Element
      ).getBoundingClientRect();

      return {
        lineLefts: Array.from(lefts.values()),
        left: frame.left,
        right: frame.right,
        fieldLeft: field.left,
        fieldRight: field.right,
      };
    });

    // Too long for one line on a phone: every line starts on the left.
    expect(layout.lineLefts.length).toBeGreaterThanOrEqual(2);
    for (const left of layout.lineLefts) {
      expect(Math.abs(left - layout.left)).toBeLessThanOrEqual(1);
    }

    // At the card's start, on the right, as the card's other values are.
    expect(Math.abs(layout.right - layout.fieldRight)).toBeLessThanOrEqual(1);
    expect(layout.left).toBeGreaterThanOrEqual(layout.fieldLeft - 1);
    await expectNoSidewaysScroll(page);

    await screenshot(page, "incidents-fa-long-390");
  });

  test("a field with nothing to say is left out, even one a page's own element draws empty", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${GALLERY}?data=rich`, 390, 900);

    const cards: Locator = page.locator("#gallery-kinds-body > div");

    await expect(cards).toHaveCount(4);

    // The names of the fields each card shows, as a reader sees them.
    const shownFields: Array<Array<string>> = await cards.evaluateAll(
      (elements: Array<Element>): Array<Array<string>> => {
        return elements.map((card: Element): Array<string> => {
          return Array.from(card.querySelectorAll("dt"))
            .filter((term: Element): boolean => {
              return (term as HTMLElement).offsetParent !== null;
            })
            .map((term: Element): string => {
              return (term.textContent || "").trim();
            });
        });
      },
    );

    /*
     * No card shows a field that is only a dash: Labels (LabelsElement)
     * with none, a Description never written.
     */
    for (const fields of shownFields) {
      expect(fields).toContain("Name");
    }
    expect(shownFields[0]).not.toContain("Labels");
    expect(shownFields[1]).not.toContain("Description");
    expect(shownFields[1]).not.toContain("Labels");
    // A monitor with labels shows them.
    expect(
      shownFields.some((fields: Array<string>) => {
        return fields.includes("Labels");
      }),
    ).toBe(true);

    // And nothing in a card that is shown is a lone dash.
    expect(
      await cards.evaluateAll((elements: Array<Element>): number => {
        return elements.reduce((count: number, card: Element): number => {
          return (
            count +
            Array.from(card.querySelectorAll("dd")).filter(
              (value: Element): boolean => {
                return (
                  (value as HTMLElement).offsetParent !== null &&
                  value.children.length === 1 &&
                  value.firstElementChild?.getAttribute("data-testid") ===
                    "table-empty-value"
                );
              },
            ).length
          );
        }, 0);
      }),
    ).toBe(0);

    await screenshot(page, "gallery-kinds-rich-390");
  });

  test("the cards, their rules and the footer reach the card's edges; their words start where the card's title does", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=rich`, 390, 900);

    const cards: Locator = page.locator("#Monitors-table-body > div");

    await expect(cards).toHaveCount(4);

    const [card, title, first, select, rowName, field, summary] =
      (await boxesInOneFrame([
        page.getByTestId("card").first(),
        page.getByTestId("card-details-heading").first(),
        cards.first(),
        cards.first().locator("input[type=checkbox]"),
        cards.first().locator("dd").first(),
        cards.first().locator("dt:not(.sr-only)").first(),
        page.getByTestId("pagination-summary"),
      ])) as [
        FrameBox,
        FrameBox,
        FrameBox,
        FrameBox,
        FrameBox,
        FrameBox,
        FrameBox,
      ];

    // A card runs from the card's left border to its right one.
    expect(Math.round(first.x)).toBe(Math.round(card.x) + 1);
    expect(Math.round(first.x + first.width)).toBe(
      Math.round(card.x + card.width) - 1,
    );

    /*
     * Its words start where the card's title does - not 16px in: the select
     * box at the start of its first line, the row's name 12px after it
     * (the box's empty label takes no room), the fields under them.
     */
    expect(Math.abs(select.x - title.x)).toBeLessThanOrEqual(1);

    expect(Math.round(rowName.x - (select.x + select.width))).toBe(12);
    expect(Math.round(rowName.y)).toBeLessThan(
      Math.round(select.y + select.height),
    );

    expect(Math.abs(field.x - title.x)).toBeLessThanOrEqual(1);

    // So does the footer's summary.
    expect(Math.abs(summary.x - title.x)).toBeLessThanOrEqual(1);

    // A ticked card's wash reaches the card's edges too.
    await cards.first().locator("input[type=checkbox]").check();
    await expect(cards.first()).toHaveClass(/bg-indigo-50/);
    const ticked: Box = await box(cards.first());
    expect(Math.round(ticked.width)).toBe(Math.round(card.width) - 2);

    await expectNoSidewaysScroll(page);

    await screenshot(page, "monitors-rich-ticked-390");
  });

  test("the header's search fills its line; opened, it is the card's width, and nothing passes the screen's edge", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=rich`, 390, 900);

    const slot: Locator = page.getByTestId("model-table-search-slot");
    const [title, card, foldedSearch, create] = (await boxesInOneFrame([
      page.getByTestId("card-details-heading").first(),
      page.getByTestId("card").first(),
      slot,
      page.getByRole("button", { name: "Create Monitor" }),
    ])) as [FrameBox, FrameBox, FrameBox, FrameBox];
    // The card's text runs from its title's start to as far from its right edge.
    const textRight: number = card.x + card.width - (title.x - card.x);

    // Folded: the "Search..." pill fills its line, not 176px at the right.
    expect(Math.abs(foldedSearch.x - title.x)).toBeLessThanOrEqual(1);
    expect(
      Math.abs(foldedSearch.x + foldedSearch.width - textRight),
    ).toBeLessThanOrEqual(1);

    // The buttons on the next line, at the right edge.
    expect(create.y).toBeGreaterThan(foldedSearch.y + foldedSearch.height - 1);
    expect(Math.round(create.height)).toBeLessThanOrEqual(42);

    // Opened: the card's width, with the buttons remaining usable below it (#11678).
    await page.getByRole("button", { name: "Open search" }).click();
    await expect(
      page.getByPlaceholder("Search monitors by name, description…"),
    ).toBeFocused();

    const openedSearch: Box = await box(slot);
    expect(Math.abs(openedSearch.x - title.x)).toBeLessThanOrEqual(1);
    expect(
      Math.abs(openedSearch.x + openedSearch.width - textRight),
    ).toBeLessThanOrEqual(1);
    await expect(
      page.getByRole("button", { name: "Create Monitor" }),
    ).toBeVisible();
    await expectNoSidewaysScroll(page);

    await screenshot(page, "monitors-search-open-390");
  });

  test("at 640px the search fills what the buttons leave on their line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich`, 640, 900);

    const [title, search, filter, declare] = (await boxesInOneFrame([
      page.getByTestId("card-details-heading").first(),
      page.getByTestId("model-table-search-slot"),
      page.getByTestId("model-table-filter-button"),
      page.getByRole("button", { name: "Declare Incident" }),
    ])) as [FrameBox, FrameBox, FrameBox, FrameBox];

    expect(Math.abs(search.x - title.x)).toBeLessThanOrEqual(1);
    // On one line with Filter and Declare Incident, filling what they leave.
    expect(
      Math.abs(search.y + search.height / 2 - (filter.y + filter.height / 2)),
    ).toBeLessThanOrEqual(1);
    expect(
      Math.abs(search.y + search.height / 2 - (declare.y + declare.height / 2)),
    ).toBeLessThanOrEqual(1);
    expect(filter.x - (search.x + search.width)).toBeLessThanOrEqual(13);
  });
});

test.describe("the header's search, opened on a wide screen", () => {
  test("stays level with the card's title while keeping the toolbar buttons usable beside it (#11678)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=rich`, 1280, 900);

    const header: Locator = page.getByTestId("card-header").first();
    const [before, title] = (await boxesInOneFrame([
      header,
      page.getByTestId("card-details-heading").first(),
    ])) as [FrameBox, FrameBox];

    await page.getByRole("button", { name: "Open search" }).click();
    await expect(
      page.getByPlaceholder("Search monitors by name, description…"),
    ).toBeFocused();

    const [search, afterHeader] = (await boxesInOneFrame([
      page.getByTestId("model-table-search-slot"),
      header,
    ])) as [FrameBox, FrameBox];

    /*
     * The opened search stays centred on the title and keeps the header on
     * one line while Filter, Create Monitor and ⋯ stay visible beside it.
     */
    expect(
      Math.abs(search.y + search.height / 2 - (title.y + title.height / 2)),
    ).toBeLessThanOrEqual(2);
    expect(Math.round(afterHeader.height)).toBe(Math.round(before.height));

    // Tab from the opened search moves into the toolbar buttons kept beside it.
    await page.keyboard.press("Tab");
    await expect(page.getByTestId("model-table-filter-button")).toBeFocused();
    await expect(
      page.getByRole("button", { name: "Create Monitor" }),
    ).toBeVisible();
    await expectNoSidewaysScroll(page);
  });
});

test.describe("the header's controls are one height", () => {
  /*
   * The "/" key hint stood on the 15px line its 10px text inherited - 21px
   * with its padding and border - and made every table's search 39px tall
   * beside its 38px buttons. It keeps a 12px line now, and the search takes
   * the buttons' padding: 38px at every width, as a button is in text-sm on
   * a phone too since every button became one frame (#9128) - at 42px there
   * the search and the ⋯ stood 4px taller than Create Monitor beside them.
   * The x that empties it, which comes with the first letter typed, hangs
   * over its line: it grew the search to 40px and moved the card's
   * description down 2px under the reader's typing.
   */
  for (const size of [
    { width: 1280, height: 38 },
    { width: 390, height: 38 },
  ]) {
    test(`at ${size.width}px the search, the main button and the ⋯ are ${size.height}px tall, the search folded and opened`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, `${MONITORS}?data=rich`, size.width, 900);

      const toolbar: Locator = page.getByTestId("model-table-header-toolbar");
      const slot: Locator = page.getByTestId("model-table-search-slot");
      const heightOf: (locator: Locator) => Promise<number> = async (
        locator: Locator,
      ): Promise<number> => {
        return Math.round((await box(locator)).height);
      };

      expect(await heightOf(slot)).toBe(size.height);
      expect(
        await heightOf(page.getByRole("button", { name: "Create Monitor" })),
      ).toBe(size.height);
      expect(
        await heightOf(toolbar.getByRole("button", { name: "More options" })),
      ).toBe(size.height);

      await page.getByRole("button", { name: "Open search" }).click();
      await expect(
        page.getByPlaceholder("Search monitors by name, description…"),
      ).toBeFocused();

      expect(await heightOf(slot)).toBe(size.height);

      const description: Locator = page
        .getByTestId("card-header")
        .first()
        .getByTestId("card-description");
      const descriptionTop: number | null =
        size.width >= 768 ? (await box(description)).y : null;

      await page.keyboard.type("checkout");
      await expect(
        page.getByRole("button", { name: "Clear search", exact: true }),
      ).toBeVisible();

      expect(await heightOf(slot)).toBe(size.height);

      // The card's description (hidden on a phone) stays where it was.
      if (descriptionTop !== null) {
        expect((await box(description)).y).toBe(descriptionTop);
      }
    });
  }
});

test.describe("the dark theme", () => {
  test("the header band, its names and a row's values read at WCAG AA", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=rich&theme=dark`);

    const headerCell: Locator = page.getByRole("columnheader", {
      name: "Monitor Type",
    });
    const headerColours: { color: string; background: string } =
      await headerCell.evaluate((element: Element) => {
        const style: CSSStyleDeclaration = getComputedStyle(element);
        return { color: style.color, background: style.backgroundColor };
      });

    expect(
      contrast(headerColours.color, headerColours.background),
    ).toBeGreaterThanOrEqual(4.5);

    const valueCell: Locator = bodyRows(page, "Monitors-table")
      .first()
      .locator("td")
      .nth(2);
    const valueColours: { color: string; background: string } =
      await valueCell.evaluate((element: Element) => {
        return {
          color: getComputedStyle(element).color,
          background: getComputedStyle(element.parentElement as Element)
            .backgroundColor,
        };
      });

    expect(
      contrast(valueColours.color, valueColours.background),
    ).toBeGreaterThanOrEqual(4.5);

    await screenshot(page, "monitors-rich-1280-dark");
  });

  test("the rules between rows are the theme's subtle border", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?theme=dark`);

    const rule: string = await bodyRows(page, "Monitors-table")
      .first()
      .locator("td")
      .first()
      .evaluate((element: Element): string => {
        return getComputedStyle(element).borderBottomColor;
      });

    // --ou-border-subtle: #334155.
    expect(rule).toBe("rgb(51, 65, 85)");
  });

  test("a ticked row's Actions cell, stuck at the card's edge, is opaque: the cells scrolling under it do not show through", async ({
    page,
  }: {
    page: Page;
  }) => {
    // Folded and still too wide for its 776px card: the rows scroll.
    await open(page, `${INCIDENTS}?data=rich&theme=dark`, 840);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "true",
    );

    const rows: Locator = bodyRows(page, "incidents-table");

    await rows.first().locator("input[type=checkbox]").check();
    await expect(rows.first()).toHaveAttribute("data-selected", "true");

    const backgroundOf: (row: Locator) => Promise<{
      row: string;
      actions: string;
    }> = async (row: Locator): Promise<{ row: string; actions: string }> => {
      return await row.evaluate(
        (element: Element): { row: string; actions: string } => {
          return {
            row: getComputedStyle(element).backgroundColor,
            actions: getComputedStyle(element.lastElementChild as Element)
              .backgroundColor,
          };
        },
      );
    };

    const ticked: { row: string; actions: string } = await backgroundOf(
      rows.first(),
    );
    const plain: { row: string; actions: string } = await backgroundOf(
      rows.nth(1),
    );

    // The stuck cell takes its row's ground, and that ground has no alpha.
    expect(ticked.actions).toBe(ticked.row);
    expect(alphaOf(ticked.actions)).toBe(1);
    // And it is still the ticked wash, not the plain row's ground.
    expect(ticked.actions).not.toBe(plain.actions);

    await screenshot(page, "incidents-rich-ticked-840-dark");
  });

  test("on a phone a ticked card shows its wash", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?data=rich&theme=dark`, 390, 900);

    const cards: Locator = page.locator("#Monitors-table-body > div");

    await cards.first().locator("input[type=checkbox]").check();

    const backgrounds: Array<string> = await cards.evaluateAll(
      (elements: Array<Element>): Array<string> => {
        return elements.map((element: Element): string => {
          return getComputedStyle(element).backgroundColor;
        });
      },
    );

    // The white's dark ground, painted with !important, hid it.
    expect(backgrounds[0]).not.toBe(backgrounds[1]);
    expect(backgrounds[1]).toBe(backgrounds[2]);
  });
});

test.describe("while the first page loads", () => {
  test("the rows keep their shape and the header its height", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.goto(`${TEAMS}?delay=1500`);

    const skeleton: Locator = page.getByTestId("table-skeleton-loader");

    await expect(skeleton).toBeVisible();

    const loadingHeights: Array<number> = await rowHeights(
      skeleton.locator("tr"),
    );

    for (const height of loadingHeights.slice(0, -1)) {
      expect(height).toBe(49);
    }

    await expect(skeleton).toHaveCount(0);
    expect(await rowHeights(bodyRows(page, "teams-table"))).toEqual([
      49, 49, 49, 48,
    ]);
  });
});

test.describe("a list put in order by dragging", () => {
  test("its grips are on the rows' line, and the keyboard still moves a row", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ROLES);

    const rows: Locator = bodyRows(page, "network-device-roles-table");

    await expect(rows).toHaveCount(5);
    expect(await rowHeights(rows)).toEqual([49, 49, 49, 49, 48]);

    const grip: Locator = rows.first().getByTestId("drag-handle");

    await grip.focus();
    await page.keyboard.press("Space");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Space");

    /*
     * The move request a drop sends (POST <list>/:id/move, #9609): Router
     * takes Firewall's place, named by its id, and writes no number itself.
     */
    await expect
      .poll(async (): Promise<number> => {
        return (await fixture(page)).moves.length;
      })
      .toBe(1);

    expect((await fixture(page)).moves[0]).toEqual({
      tableName: "NetworkDeviceRole",
      id: "70000000-0000-4000-8000-000000000001",
      placeOfId: "70000000-0000-4000-8000-000000000002",
    });
    expect((await fixture(page)).updates).toEqual([]);

    // The list read again, in its new order.
    await expect(rows.first()).toContainText("Firewall");
    await expect(rows.nth(1)).toContainText("Router");

    await screenshot(page, "device-roles-1280");
  });
});

test.describe("the gallery", () => {
  test("every kind of column, in both themes and on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [query, width, name] of [
      ["", 1280, "gallery-kinds-1280"],
      ["?theme=dark", 1280, "gallery-kinds-1280-dark"],
      ["?table=wide&data=rich", 1280, "gallery-wide-1280"],
      ["?table=plain", 1280, "gallery-plain-1280"],
      ["", 390, "gallery-kinds-390"],
    ] as Array<[string, number, string]>) {
      await open(page, `${GALLERY}${query}`, width);
      await screenshot(page, name);
    }
  });

  test("Yes is a tick; No, and a value never set, are the quiet dash", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, GALLERY);

    const rows: Locator = bodyRows(page, "gallery-kinds");

    await expect(rows.nth(2).getByTestId("table-boolean-yes")).toBeVisible();
    await expect(
      rows.nth(0).locator("td").nth(6).getByTestId("table-empty-value"),
    ).toBeVisible();
    // An empty description.
    await expect(
      rows.nth(1).locator("td").nth(2).getByTestId("table-empty-value"),
    ).toBeVisible();
  });
});

/*
 * "Incidents, Alerts, Runners, Threat Intel and Execution Logs still scroll
 * at 1280: compact dates", "Most tables at 768-900px still scroll: more
 * folds or tablet cards", "Fold columns by the card's own width, not the
 * window's", "a density toggle" - the maintainer, on the tables. A table
 * fits the card it is in (TableFit): its dates short, given way, folded,
 * or as cards; and a phone never paints its rows for a frame first.
 */
test.describe("a table fits its own card", () => {
  test("a list's dates are short - no zone, the year only when it is not this year's - and whole under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENTS, 1600);

    const dates: Array<{
      text: string;
      title: string | null;
      dateTime: string | null;
    }> = await page
      .locator('#incidents-table-body [data-testid="table-date"]')
      .evaluateAll(
        (
          elements: Array<Element>,
        ): Array<{
          text: string;
          title: string | null;
          dateTime: string | null;
        }> => {
          return elements.map((element: Element) => {
            return {
              text: (element.textContent || "").trim(),
              title: element.getAttribute("title"),
              dateTime: element.getAttribute("datetime"),
            };
          });
        },
      );

    expect(dates.length).toBeGreaterThan(0);

    for (const date of dates) {
      // "Oct 5, 7:04 AM": this year's, in the reader's zone, unnamed.
      expect(date.text).toMatch(/^[A-Z][a-z]{2} \d{1,2}, \d{1,2}:\d{2} [AP]M$/);
      // Whole under the pointer: its year, and the zone it is read in.
      expect(date.title).toMatch(/2026, \d{1,2}:\d{2} [AP]M BST$/);
      expect(date.dateTime).toMatch(/^2026-\d{2}-\d{2}T/);
      expect(new Date(date.dateTime || "").toISOString()).toBe(date.dateTime);
    }
  });

  test("a date of another year says its year, in the cell too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.clock.setFixedTime(new Date("2027-02-03T10:00:00.000Z"));
    await open(page, INCIDENTS, 1600);

    const first: Locator = page
      .locator('#incidents-table-body [data-testid="table-date"]')
      .first();

    await expect(first).toHaveText(/^[A-Z][a-z]{2} \d{1,2}, 2026$/);
  });

  test("on a first visit - its rows drawn before the page has their rules and its font - the incidents list at 1280px keeps every column, given way", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENTS);

    const titles: Array<string> = (await header(page).allInnerTexts()).map(
      (title: string): string => {
        return title.trim();
      },
    );

    // Not folded for what it read before them: 1420px given way, it is 1214.
    expect(titles).toEqual(
      expect.arrayContaining(["Severity", "Duration", "Labels", "Owners"]),
    );
    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );
    await expect(
      page.locator('#incidents-table-body [data-give="box"]').first(),
    ).toBeVisible();
  });

  test("a phone never paints the table's rows, not for a frame: its first paint is the cards", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.addInitScript((): void => {
      const seen: { tables: number } = { tables: 0 };

      (window as unknown as { __tablesSeen: { tables: number } }).__tablesSeen =
        seen;

      new MutationObserver((records: Array<MutationRecord>): void => {
        for (const record of records) {
          for (const node of Array.from(record.addedNodes)) {
            if (
              node instanceof Element &&
              (node.tagName === "TABLE" || node.querySelector("table"))
            ) {
              seen.tables++;
            }
          }
        }
      }).observe(document, { childList: true, subtree: true });
    });

    await open(page, `${INCIDENTS}?data=rich`, 390, 844);
    await expect(
      page.locator("#incidents-table-body > div").first(),
    ).toBeVisible();

    expect(
      await page.evaluate((): number => {
        return (window as unknown as { __tablesSeen: { tables: number } })
          .__tablesSeen.tables;
      }),
    ).toBe(0);
  });

  test("folded, a row's title reads whole on two lines - not one line cut after a few words - and its duration breaks only between its units", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich`);

    const row: Locator = bodyRows(page, "incidents-table").filter({
      hasText: "Primary database unreachable from the EU West workers",
    });
    const title: Locator = row.locator("[data-table-folded-main]").first();

    // Folded: the labels and owners on lines of their own under the title.
    await expect(row.getByTestId("table-folded-value").first()).toBeVisible();
    await expect(title).toHaveText(
      "Primary database unreachable from the EU West workers",
    );

    const drawn: {
      lineClamp: string;
      whiteSpace: string;
      scrollWidth: number;
      clientWidth: number;
      scrollHeight: number;
      clientHeight: number;
    } = await title.evaluate((element: Element) => {
      const style: CSSStyleDeclaration = getComputedStyle(element);
      return {
        lineClamp: style.getPropertyValue("-webkit-line-clamp"),
        whiteSpace: style.whiteSpace,
        scrollWidth: element.scrollWidth,
        clientWidth: element.clientWidth,
        scrollHeight: element.scrollHeight,
        clientHeight: element.clientHeight,
      };
    });

    // Wrapped, up to two lines: nothing of it cut, sideways or below.
    expect(drawn.lineClamp).toBe("2");
    expect(drawn.whiteSpace).toBe("normal");
    expect(drawn.scrollWidth).toBeLessThanOrEqual(drawn.clientWidth);
    expect(drawn.scrollHeight).toBeLessThanOrEqual(drawn.clientHeight + 1);
    await title.hover();
    await expect(title).not.toHaveAttribute("title", /.+/);

    /*
     * The duration folded under when it was declared, in a column as wide
     * as the date: a number never parts from its unit ("1 hour, / 35
     * minutes", never "1 hour, 35 / minutes").
     */
    const duration: string =
      (await row.getByTestId("live-duration").textContent()) || "";

    expect(duration).toMatch(
      new RegExp(`^\\d+${NO_BREAK_SPACE}\\S+(, \\d+${NO_BREAK_SPACE}\\S+)?$`),
    );
    await screenshot(page, "incidents-rich-folded-titles-1280");
  });

  test("in Persian, a folded English title starts where it starts: its first letter is in sight, not cut off at its end", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich&lang=fa`);

    const title: Locator = bodyRows(page, "incidents-table")
      .filter({
        hasText: "Primary database unreachable from the EU West workers",
      })
      .locator("[data-table-folded-main]")
      .first();

    await expect(title).toBeVisible();

    const firstLetter: {
      letterLeft: number;
      letterRight: number;
      left: number;
      right: number;
    } = await title.evaluate((element: Element) => {
      const walker: TreeWalker = document.createTreeWalker(
        element,
        NodeFilter.SHOW_TEXT,
      );
      const text: Text = walker.nextNode() as Text;
      const range: Range = document.createRange();

      range.setStart(text, 0);
      range.setEnd(text, 1);

      const letter: DOMRect = range.getBoundingClientRect();
      const frame: DOMRect = element.getBoundingClientRect();

      return {
        letterLeft: letter.left,
        letterRight: letter.right,
        left: frame.left,
        right: frame.right,
      };
    });

    expect(firstLetter.letterLeft).toBeGreaterThanOrEqual(firstLetter.left - 1);
    expect(firstLetter.letterRight).toBeLessThanOrEqual(firstLetter.right + 1);
    await screenshot(page, "incidents-rich-folded-titles-fa-1280");
  });

  test("owners on their way draw no line under a folded title: no row grows a line of 'Loading...' and shrinks back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?data=rich&ownersDelay=3000`);

    const owned: Locator = bodyRows(page, "incidents-table").filter({
      hasText: "Checkout latency above 2 seconds",
    });
    const unowned: Locator = bodyRows(page, "incidents-table").filter({
      hasText: "Marketing site serves an old build",
    });
    const ownersLine: (row: Locator) => Locator = (row: Locator): Locator => {
      return row
        .getByTestId("table-folded-value")
        .filter({ hasText: "Owners" });
    };

    // On their way: the cell says so, and the folded line is not drawn.
    await expect(owned.getByText("Loading...", { exact: true })).toHaveCount(1);
    await expect(ownersLine(owned)).toBeHidden();
    await expect(ownersLine(unowned)).toBeHidden();

    const unownedHeight: number = Math.round((await box(unowned)).height);

    // In: the owners' line under the title, and a row with none as it was.
    await expect(ownersLine(owned)).toBeVisible({ timeout: 10000 });
    await expect(owned.getByText("Loading...", { exact: true })).toHaveCount(0);
    await expect(ownersLine(unowned)).toBeHidden();
    expect(Math.round((await box(unowned)).height)).toBe(unownedHeight);
  });

  /*
   * "Loading..." is wider than the column's name, and a table holds each
   * value at the width it measured: the Owners column stood too wide with
   * the owners in it, and gave the room back at the next measuring - the
   * window sized, a row that came in - moving every column beside it
   * (#22201).
   */
  test("owners on their way leave every column where it is, and as wide", async ({
    page,
  }: {
    page: Page;
  }) => {
    const columns: () => Promise<Array<string>> = async (): Promise<
      Array<string>
    > => {
      return page
        .locator("thead th")
        .evaluateAll((headers: Array<Element>): Array<string> => {
          return headers.map((header: Element): string => {
            const drawn: DOMRect = header.getBoundingClientRect();

            return `${header.textContent}: ${Math.round(drawn.width)}px at ${Math.round(drawn.x)}`;
          });
        });
    };

    for (const { name, list } of [
      { name: "monitors", list: MONITORS },
      { name: "status-pages", list: STATUS_PAGES },
    ]) {
      await open(page, `${list}?data=rich&ownersDelay=3000`, 1440);
      await expect(
        page.locator("thead th").filter({ hasText: "Owners" }),
      ).toBeVisible();

      const onTheirWay: Locator = page.locator("[data-table-loading]");

      await expect(onTheirWay.first()).toBeVisible();
      const drawnFirst: Array<string> = await columns();
      await screenshot(page, `${name}-owners-on-their-way-1440`);

      await expect(onTheirWay).toHaveCount(0, { timeout: 10000 });
      expect(await columns()).toEqual(drawnFirst);

      // Measured again: the window a little wider, and back.
      for (const width of [1460, 1440]) {
        await page.setViewportSize({ width, height: 900 });
        await page.evaluate((): Promise<void> => {
          return new Promise((resolve: () => void): void => {
            window.requestAnimationFrame((): void => {
              window.requestAnimationFrame((): void => {
                window.requestAnimationFrame(resolve);
              });
            });
          });
        });
      }

      expect(await columns()).toEqual(drawnFirst);
      await screenshot(page, `${name}-owners-in-1440`);
    }
  });

  test("as cards, a list is sorted from the band over them: it says its order, and a column picked asks the server for it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${STATUS_PAGES}?data=long`, 790);

    const band: Locator = page.getByTestId("table-cards-header");
    const sort: Locator = band.getByTestId("table-cards-sort");

    await expect(band).toBeVisible();

    const lastSort: () => Promise<unknown> = async (): Promise<unknown> => {
      const asked: Array<{ tableName: string }> = (
        await fixture(page)
      ).listRequests.filter((request: { tableName: string }): boolean => {
        return request.tableName === "StatusPage";
      });

      return (asked[asked.length - 1] as unknown as { sort: unknown }).sort;
    };

    await sort.click();
    await page.getByTestId("table-cards-sort-name").click();

    await expect(sort).toContainText("Sorted by Name");
    await expect
      .poll(async (): Promise<Array<string>> => {
        return Object.keys((await lastSort()) as Record<string, unknown>);
      })
      .toEqual(["name"]);

    await sort.click();
    await page.getByTestId("table-cards-sort-ascending").click();

    await expect.poll(lastSort).toEqual({ name: "ASC" });
    await expect(page.locator("table")).toHaveCount(0);
    await screenshot(page, "status-pages-cards-sorted-790");
  });

  test("compact rows: the card's ⋯ makes every row 40px and the header band 32px, kept on the next visit, and back again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, MONITORS);

    const rows: Locator = bodyRows(page, "Monitors-table");
    const band: () => Promise<number> = async (): Promise<number> => {
      return Math.round((await box(page.locator("thead tr").first())).height);
    };

    // 48px rows, ruled; a 36px band between its two rules.
    expect(new Set(await rowHeights(rows))).toEqual(new Set([49, 48]));
    expect(await band()).toBe(38);

    await page.getByRole("button", { name: "More options" }).first().click();

    const item: Locator = page.getByRole("menuitemcheckbox", {
      name: "Compact rows",
    });

    await expect(item).toHaveAttribute("aria-checked", "false");
    await item.click();

    await expect(page.locator("table").first()).toHaveAttribute(
      "data-density",
      "compact",
    );
    await expect
      .poll(async (): Promise<Array<number>> => {
        return Array.from(new Set(await rowHeights(rows))).sort();
      })
      .toEqual([40, 41]);
    expect(await band()).toBe(34);
    await screenshot(page, "monitors-compact-1280");

    // The next visit draws them compact from its first paint.
    await open(page, MONITORS);
    await expect(page.locator("table").first()).toHaveAttribute(
      "data-density",
      "compact",
    );

    await page.getByRole("button", { name: "More options" }).first().click();
    await expect(
      page.getByRole("menuitemcheckbox", { name: "Compact rows" }),
    ).toHaveAttribute("aria-checked", "true");
    await page.getByRole("menuitemcheckbox", { name: "Compact rows" }).click();

    await expect(page.locator("table").first()).toHaveAttribute(
      "data-density",
      "comfortable",
    );
    expect(new Set(await rowHeights(rows))).toEqual(new Set([49, 48]));
  });

  test("a phone's cards keep their room: no compact rows offered there", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, MONITORS, 390, 844);

    await page.getByRole("button", { name: "More options" }).first().click();
    await expect(page.getByRole("menu")).toBeVisible();
    await expect(
      page.getByRole("menuitemcheckbox", { name: "Compact rows" }),
    ).toHaveCount(0);
  });
});

/*
 * "A first visit at a tablet width paints skeleton rows, then cards once
 * measured", and "Alerts in German at 1280px still scroll: folded and
 * given way, the list is about 40px too wide (Warnungsnummer is one word)"
 * - #5485's follow-ups.
 *
 * On a page's first list, the first rows are drawn before the page has
 * their rules (the Dashboard's Tailwind runtime writes a class's rule only
 * after the commit that draws it): measured then, they were painted as they
 * came - 1,439px wide in an 834px card, for four frames - before they
 * folded or turned into cards. They are measured again once the page has
 * their rules, and shown only then (useTableScrollState's isSettling); and
 * a box too narrow for rows draws its first page's placeholders as cards
 * (TableFit's isTableSkeletonDrawnAsCards).
 */
test.describe("a first visit, and a header of one long word", () => {
  const RUNBOOKS: string = `/dashboard/${PROJECT}/runbooks`;

  interface FirstFrame {
    // What the list's box drew in the frame.
    kind: string;
    tableWidth: number;
    boxWidth: number;
  }

  /*
   * From the page's first frame on, what the first list's box draws in
   * each frame, read in the frame itself (a requestAnimationFrame callback
   * runs just before its frame is laid out and painted): nothing yet,
   * placeholders as rows or as cards, rows not shown while they settle,
   * rows (with the table's and the box's widths), or cards.
   */
  async function recordFirstFrames(page: Page): Promise<void> {
    await page.addInitScript((): void => {
      const frames: Array<FirstFrame> = [];

      (
        window as unknown as { __firstFrames: Array<FirstFrame> }
      ).__firstFrames = frames;

      const read: () => void = (): void => {
        const box: HTMLElement | null = document.querySelector(
          '[data-testid="table-scroll"]',
        );
        let frame: FirstFrame = { kind: "none", tableWidth: 0, boxWidth: 0 };

        if (box) {
          const content: HTMLElement | null = box.querySelector(
            '[data-testid="table-content"]',
          );
          const skeleton: HTMLElement | null = box.querySelector(
            '[data-testid="table-skeleton-loader"]',
          );
          const table: HTMLTableElement | null = box.querySelector("table");
          const boxWidth: number = box.getBoundingClientRect().width;

          if (
            content &&
            content.getAttribute("data-settling") === "true" &&
            getComputedStyle(content).opacity === "0"
          ) {
            frame = { kind: "settling", tableWidth: 0, boxWidth: boxWidth };
          } else if (skeleton) {
            frame = {
              kind:
                skeleton.tagName === "TBODY"
                  ? "placeholder rows"
                  : "placeholder cards",
              tableWidth: 0,
              boxWidth: boxWidth,
            };
          } else if (table) {
            frame = {
              kind: "rows",
              tableWidth: table.getBoundingClientRect().width,
              boxWidth: boxWidth,
            };
          } else {
            frame = { kind: "cards", tableWidth: 0, boxWidth: boxWidth };
          }
        }

        const last: FirstFrame | undefined = frames[frames.length - 1];

        if (
          !last ||
          last.kind !== frame.kind ||
          Math.round(last.tableWidth) !== Math.round(frame.tableWidth)
        ) {
          frames.push(frame);
        }

        requestAnimationFrame(read);
      };

      requestAnimationFrame(read);
    });
  }

  async function firstFrames(page: Page): Promise<Array<FirstFrame>> {
    return await page.evaluate((): Array<FirstFrame> => {
      return (window as unknown as { __firstFrames: Array<FirstFrame> })
        .__firstFrames;
    });
  }

  function kinds(frames: Array<FirstFrame>): Array<string> {
    return frames
      .map((frame: FirstFrame): string => {
        return frame.kind;
      })
      .filter((kind: string, index: number, all: Array<string>): boolean => {
        return kind !== "none" && all[index - 1] !== kind;
      });
  }

  for (const width of [1280, 900]) {
    test(`a first visit at ${width}px shows its rows once, as they stay: measured with their rules first, never painted running past their card and then fitted`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await recordFirstFrames(page);
      await open(page, `${INCIDENTS}?data=rich&delay=400`, width);
      await expect(bodyRows(page, "incidents-table").first()).toBeVisible();

      const frames: Array<FirstFrame> = await firstFrames(page);
      const rows: Array<FirstFrame> = frames.filter(
        (frame: FirstFrame): boolean => {
          return frame.kind === "rows";
        },
      );

      // One drawing of the rows - the one they keep.
      expect(
        rows.map((frame: FirstFrame): number => {
          return Math.round(frame.tableWidth);
        }),
      ).toHaveLength(1);

      const shown: FirstFrame = rows[0] as FirstFrame;

      // At most 8rem past a wide card, given way: never the whole 1,439px.
      expect(shown.tableWidth).toBeLessThanOrEqual(shown.boxWidth + 128);
      expect(kinds(frames)[0]).toBe("placeholder rows");
    });
  }

  test("a list that turns into cards in its card shows no rows first: placeholders, then its cards", async ({
    page,
  }: {
    page: Page;
  }) => {
    await recordFirstFrames(page);
    // 724px card: under 48rem, and the long status pages do not fit it.
    await open(page, `${STATUS_PAGES}?data=long&delay=400`, 790);
    await expect(page.getByTestId("table-cards-header")).toBeVisible();

    const drawn: Array<string> = kinds(await firstFrames(page));

    expect(drawn).not.toContain("rows");
    expect(drawn[drawn.length - 1]).toBe("cards");
  });

  test("in a card too narrow for rows - beside the side menu at 820px - the first page's placeholders are cards: no rows that turn into cards", async ({
    page,
  }: {
    page: Page;
  }) => {
    await recordFirstFrames(page);
    await open(page, `${RUNBOOKS}?delay=400`, 820, 1000);
    await expect(page.getByTestId("table-cards-header")).toBeVisible();

    const frames: Array<FirstFrame> = await firstFrames(page);
    const drawn: Array<string> = kinds(frames);

    expect(drawn).not.toContain("placeholder rows");
    expect(drawn).not.toContain("rows");
    expect(drawn[0]).toBe("placeholder cards");
    expect(drawn[drawn.length - 1]).toBe("cards");

    // The card the list is in: narrower than 36rem.
    const card: FirstFrame = frames[frames.length - 1] as FirstFrame;

    expect(card.boxWidth).toBeLessThan(576);
    await screenshot(page, "runbooks-first-visit-cards-820");
  });

  test("in German, 'Warnungsnummer' breaks where German hyphenates it, so the alerts list fits its card with every state whole - not cut to 'E.'", async ({
    page,
  }: {
    page: Page;
  }) => {
    // An 894px card: a little narrower than beside the side menu at 1280px.
    await open(page, `${ALERTS}?lang=de`, 960);
    await expect(bodyRows(page, "alerts-table").first()).toBeVisible();

    const read: {
      overflowing: string | null;
      numberTitleLines: number;
      numberTitleLang: string | null;
      states: Array<{ text: string; isCut: boolean }>;
    } = await page.evaluate(() => {
      const box: Element = document.querySelector(
        '[data-testid="table-scroll"]',
      ) as Element;
      const title: HTMLElement | undefined = Array.from(
        document.querySelectorAll<HTMLElement>("thead th span[lang]"),
      ).find((span: HTMLElement): boolean => {
        return (span.textContent || "").trim() === "Warnungsnummer";
      });
      const tops: Set<number> = new Set();

      if (title) {
        const range: Range = document.createRange();

        range.selectNodeContents(title);

        for (const rect of Array.from(range.getClientRects())) {
          tops.add(Math.round(rect.top));
        }
      }

      const stateCells: Array<HTMLElement> = Array.from(
        document.querySelectorAll<HTMLElement>(
          "#alerts-table-body > tr > td:nth-child(4) span",
        ),
      ).filter((span: HTMLElement): boolean => {
        return ["Erstellt", "Bestätigt", "Behoben"].includes(
          (span.textContent || "").trim(),
        );
      });

      return {
        overflowing: box.getAttribute("data-overflowing"),
        numberTitleLines: tops.size,
        numberTitleLang: title ? title.getAttribute("lang") : null,
        states: stateCells.map((span: HTMLElement) => {
          return {
            text: (span.textContent || "").trim(),
            isCut: span.scrollWidth > span.clientWidth + 1,
          };
        }),
      };
    });

    expect(read.numberTitleLang).toBe("de");
    // "Warnungs- / nummer": two lines.
    expect(read.numberTitleLines).toBe(2);
    expect(read.overflowing).toBe("false");
    expect(read.states.length).toBeGreaterThan(0);

    for (const state of read.states) {
      expect(state.isCut, `"${state.text}" is cut short`).toBe(false);
    }

    await screenshot(page, "alerts-de-hyphenated-number-960");
  });

  test("in a wide card a list up to 8rem too wide given way stays given way, rather than scrolling every value whole hundreds of pixels wider", async ({
    page,
  }: {
    page: Page;
  }) => {
    // An 834px card: 48rem or more, so no cards to turn to.
    await open(page, `${ALERTS}?lang=de`, 900);
    await expect(bodyRows(page, "alerts-table").first()).toBeVisible();

    const read: {
      overflowing: string | null;
      tableWidth: number;
      boxWidth: number;
      given: number;
    } = await page.evaluate(() => {
      const box: Element = document.querySelector(
        '[data-testid="table-scroll"]',
      ) as Element;
      const table: Element = box.querySelector("table") as Element;

      return {
        overflowing: box.getAttribute("data-overflowing"),
        tableWidth: table.getBoundingClientRect().width,
        boxWidth: box.getBoundingClientRect().width,
        given: table.querySelectorAll("[data-give]").length,
      };
    });

    expect(read.boxWidth).toBeGreaterThanOrEqual(768);
    expect(read.overflowing).toBe("true");
    expect(read.given).toBeGreaterThan(0);
    expect(read.tableWidth - read.boxWidth).toBeGreaterThan(32);
    expect(read.tableWidth - read.boxWidth).toBeLessThanOrEqual(128);
    await screenshot(page, "alerts-de-given-way-900");
  });
});

/*
 * "Default columns per project" (#5485's follow-ups): a Project Owner or
 * Admin shows a list's columns to everyone in the project from its Customize
 * Columns, and everyone who has picked no columns of their own for the list
 * sees them (Project.defaultTableColumns). The project's defaults come with
 * the project the page holds, so the list draws them from its first paint.
 * ?defaultColumns=incidents: the incidents list's default has Labels and
 * Owners off; ?defaultColumns=none: the project keeps none yet.
 */
test.describe("default columns per project", () => {
  async function openColumns(page: Page): Promise<Locator> {
    await page.getByRole("button", { name: "More options" }).first().click();
    await page.getByRole("menuitem", { name: "Columns", exact: true }).click();

    const picker: Locator = page.getByTestId("column-customization-modal");

    await expect(picker).toBeVisible();
    await expect(page.getByTestId("modal")).toHaveCSS("opacity", "1");

    return picker;
  }

  async function headerTitles(page: Page): Promise<Array<string>> {
    return (await header(page).allInnerTexts()).map((title: string): string => {
      return title.trim();
    });
  }

  async function projectUpdates(page: Page): Promise<Array<unknown>> {
    return (
      (await fixture(page)) as unknown as {
        updates: Array<{ tableName: string; data: unknown }>;
      }
    ).updates
      .filter((update: { tableName: string }): boolean => {
        return update.tableName === "Project";
      })
      .map((update: { data: unknown }): unknown => {
        return update.data;
      });
  }

  async function ownColumns(page: Page): Promise<string | null> {
    return await page.evaluate((): string | null => {
      return window.localStorage.getItem(
        "BaseModelTableColumns.incidents-table",
      );
    });
  }

  test("a list draws the project's default from its first paint: Labels and Owners off for anyone who picked none of their own", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?defaultColumns=incidents`, 1600);

    const titles: Array<string> = await headerTitles(page);

    expect(titles).toEqual(
      expect.arrayContaining(["Incident Number", "Title", "State"]),
    );
    expect(titles).not.toContain("Labels");
    expect(titles).not.toContain("Owners");
  });

  test("someone who may not change it is told the columns are the project's, and that what they save is theirs alone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?defaultColumns=incidents&role=viewer`, 1600);

    const picker: Locator = await openColumns(page);

    await expect(
      picker.getByTestId("column-customization-project-default-note"),
    ).toHaveText(
      "These are this project's default columns for this list. Changes you save are only for you.",
    );
    await expect(
      picker.getByTestId("column-customization-everyone"),
    ).toHaveCount(0);
    await expect(
      picker.getByTestId("column-customization-remove-default"),
    ).toHaveCount(0);
    await screenshot(page, "default-columns-viewer-note-1600");
  });

  test("a Project Owner shows their columns to everyone: the project keeps them, and the list opens with them after a reload", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?defaultColumns=none`, 1600);

    const picker: Locator = await openColumns(page);
    const everyone: Locator = picker
      .getByTestId("column-customization-everyone")
      .locator("xpath=ancestor::div[1]")
      .getByRole("checkbox");

    await expect(everyone).not.toBeChecked();
    await expect(
      picker.getByText(
        "Anyone who hasn't picked their own columns for this list sees these.",
      ),
    ).toBeVisible();
    await screenshot(page, "default-columns-owner-box-1600");

    await picker.getByTestId("column-toggle-labels").uncheck();
    await everyone.check();
    await page.getByTestId("modal-footer-submit-button").click();
    await expect(picker).toHaveCount(0);

    await expect
      .poll(async () => {
        return await projectUpdates(page);
      })
      .toEqual([
        {
          defaultTableColumns: {
            /*
             * Labels, switched off here, and three that are off until
             * someone turns them on: Resolved (#13650), and Created By and
             * Created (#22020). The project keeps all four off.
             */
            "incidents-table": expect.objectContaining({
              hidden: ["resolvedAt", "labels", "createdByUser", "createdAt"],
            }),
          },
        },
      ]);
    expect(await headerTitles(page)).not.toContain("Labels");
    expect(await headerTitles(page)).not.toContain("Resolved");
    // The Owner sees what everyone sees: nothing of their own kept.
    expect(await ownColumns(page)).toBeNull();

    await page.reload();
    await expect(page.getByTestId("table-skeleton-loader")).toHaveCount(0);
    await expect(bodyRows(page, "incidents-table").first()).toBeVisible();

    expect(await headerTitles(page)).not.toContain("Labels");
    expect(await headerTitles(page)).toContain("Owners");
  });

  test("a Project Owner takes the list's default away: everyone sees the list's own columns again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?defaultColumns=incidents`, 1600);
    expect(await headerTitles(page)).not.toContain("Labels");

    const picker: Locator = await openColumns(page);

    await expect(
      picker.getByText(
        "This list has default columns for everyone in this project.",
      ),
    ).toBeVisible();
    await expect(
      picker.getByText(
        "Replaces this list's default columns. Anyone who picked their own keeps theirs.",
      ),
    ).toBeVisible();
    await screenshot(page, "default-columns-owner-remove-1600");

    await picker.getByTestId("column-customization-remove-default").click();
    await expect(picker).toHaveCount(0);

    expect(await projectUpdates(page)).toEqual([{ defaultTableColumns: null }]);
    await expect(header(page).filter({ hasText: "Labels" })).toHaveCount(1);
    await expect(header(page).filter({ hasText: "Owners" })).toHaveCount(1);
  });

  test("a person's own columns win, and Reset takes them back to the project's default - and says so", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.addInitScript((): void => {
      window.localStorage.setItem(
        "BaseModelTableColumns.incidents-table",
        JSON.stringify({ order: ["title", "incidentNumber"], hidden: [] }),
      );
    });
    await open(page, `${INCIDENTS}?defaultColumns=incidents&role=viewer`, 1600);

    const isTitleFirst: (titles: Array<string>) => boolean = (
      titles: Array<string>,
    ): boolean => {
      return titles.indexOf("Title") < titles.indexOf("Incident Number");
    };

    // Their own: Title before the number, Labels and Owners on.
    expect(isTitleFirst(await headerTitles(page))).toBe(true);
    expect(await headerTitles(page)).toContain("Labels");

    const picker: Locator = await openColumns(page);
    const reset: Locator = picker
      .locator("xpath=ancestor::*[@data-testid='modal']")
      .getByTestId("column-customization-reset");

    await expect(reset).toHaveText("Reset to project default");
    await reset.click();
    await expect(picker).toHaveCount(0);

    await expect
      .poll(async () => {
        return await headerTitles(page);
      })
      .not.toContain("Labels");
    expect(isTitleFirst(await headerTitles(page))).toBe(false);
    expect(await ownColumns(page)).toBeNull();
  });
});

/*
 * A member whose teams grant nothing on a list (?role=none: only what every
 * member holds). A list with row actions keeps its Actions column for a
 * locked Edit or Delete, and that column alone used to count as something to
 * show: the member got the card's frame with rows of nothing but a checkbox
 * and a ⋯ - on a real server, "Couldn't load incidents" over every role and
 * permission that may read them - under filter chips and a search box.
 */
test.describe("a member who may read none of a list", () => {
  test("is told so, and the one permission to ask for - not shown rows of nothing but a ⋯, filter chips or a search box", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${INCIDENTS}?role=none`);

    const state: Locator = page.getByTestId("incidents-table-no-access");

    await expect(state).toBeVisible();
    await expect(state).toContainText("You don't have access to this list");
    await expect(state).toContainText(
      "You need this permission: Read Incident. Ask a Project Admin for access.",
    );
    await expect(state).not.toContainText("Project Owner");

    await expect(bodyRows(page, "incidents-table")).toHaveCount(0);
    await expect(page.locator("table")).toHaveCount(0);
    await expect(page.getByRole("checkbox")).toHaveCount(0);
    // Nothing to narrow or search in a list they cannot read.
    await expect(page.getByTestId("facet-filter-bar")).toHaveCount(0);
    await expect(page.getByTestId("filter-chip")).toHaveCount(0);
    await expect(page.getByTestId("model-table-search-slot")).toHaveCount(0);

    /*
     * Nor in its ⋯: no Filter, no Columns to draw rows with, no rows to
     * make compact. Refresh stays - once they are granted access, it reads
     * the list again.
     */
    await page.getByRole("button", { name: "More options" }).first().click();

    const menu: Locator = page.getByRole("menu");

    await expect(
      menu.getByRole("menuitem", { name: "Refresh", exact: true }),
    ).toBeVisible();
    for (const name of ["Filter", "Columns", "Compact rows"]) {
      await expect(menu.getByText(name, { exact: true })).toHaveCount(0);
    }
    await page.keyboard.press("Escape");

    await screenshot(page, "no-access-incidents-1280");
  });

  test("on a phone, in German and dark, the state fits the screen in German words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${MONITORS}?role=none&lang=de&theme=dark`, 390, 800);

    const state: Locator = page.getByTestId("Monitors-table-no-access");

    await expect(state).toBeVisible();
    await expect(state).toContainText(
      "Sie haben keinen Zugriff auf diese Liste",
    );
    await expect(state).toContainText(
      "Sie benötigen diese Berechtigung: Read Monitor. Bitten Sie einen Projektadministrator um Zugriff.",
    );
    await expect(bodyRows(page, "Monitors-table")).toHaveCount(0);

    const drawn: Box = await box(state);

    expect(drawn.x).toBeGreaterThanOrEqual(0);
    expect(drawn.x + drawn.width).toBeLessThanOrEqual(390);
    await expectNoSidewaysScroll(page);

    await screenshot(page, "no-access-monitors-390-de-dark");
  });
});

/*
 * When each alert or incident was resolved (#13650): "the Alerts page does
 * not clearly display the time at which an alert was resolved". A Resolved
 * column, read with Duration's from the same timelines, so it costs no
 * request of its own. It is off until someone switches it on under Columns,
 * so the lists are as wide as they were.
 *
 * Switched on, it goes where the list has room for it. The alerts list's
 * card is no wider than about 1435px, on any screen, and its ten columns
 * fill it: an eleventh folds the list (TableFit), as it is at 1280px, and
 * the resolved time goes under when the alert was created, named, above how
 * long it lasted - "Resolved Oct 16, 12:20 AM". With room made for it (some
 * other columns switched off), it is a column of its own, between Created
 * (an incident's Declared) and Duration.
 *
 * The fixture's resolved alert, HPA Saturated at Max Replicas, was
 * resolved 40 minutes after it was created; its resolved incidents
 * (?data=rich) 95 minutes after they were declared. A <time>'s datetime is
 * the moment itself, whatever the browser's zone.
 */
test.describe("a list's Resolved column", () => {
  const RESOLVED_ALERT: string = "HPA Saturated at Max Replicas";
  const RESOLVED_ALERT_AT: string = "2026-10-15T23:20:00.000Z";
  const OPEN_ALERT: string = "Pod Stuck in Pending";
  const RESOLVED_INCIDENT: string =
    "Primary database unreachable from the EU West workers";
  const RESOLVED_INCIDENT_AT: string = "2026-10-13T00:15:00.000Z";
  const OPEN_INCIDENT: string = "Checkout latency above 2 seconds";
  const RICH_INCIDENTS: string = `${INCIDENTS}?data=rich`;

  async function titles(page: Page): Promise<Array<string>> {
    return (await header(page).allInnerTexts()).map((title: string): string => {
      return title.trim();
    });
  }

  // A row's cell under the column of that name.
  async function cell(
    page: Page,
    row: Locator,
    title: string,
  ): Promise<Locator> {
    const index: number = (await titles(page)).indexOf(title);

    expect(index).toBeGreaterThan(-1);

    return row.locator("> td").nth(index);
  }

  function row(page: Page, tableId: string, title: string): Locator {
    return bodyRows(page, tableId).filter({ hasText: title });
  }

  /*
   * A date kept whole: on one line, never broken between "12:20" and "AM"
   * where the "Resolved" before it leaves too little of the line.
   */
  async function expectDateOnOneLine(date: Locator): Promise<void> {
    const lineHeight: number = await date.evaluate(
      (element: Element): number => {
        return parseFloat(window.getComputedStyle(element).lineHeight);
      },
    );

    expect(lineHeight).toBeGreaterThan(0);
    expect((await box(date)).height).toBeLessThan(lineHeight * 1.5);
  }

  // The line a cell draws for the Resolved column folded into it.
  function resolvedLine(page: Page, inCell: Locator): Locator {
    return inCell.getByTestId("table-folded-value").filter({
      has: page
        .getByTestId("table-folded-title")
        .filter({ hasText: /^Resolved$/ }),
    });
  }

  async function openColumns(page: Page): Promise<Locator> {
    await page.getByRole("button", { name: "More options" }).first().click();
    await page.getByRole("menuitem", { name: "Columns", exact: true }).click();

    const picker: Locator = page.getByTestId("column-customization-modal");

    await expect(picker).toBeVisible();
    await expect(page.getByTestId("modal")).toHaveCSS("opacity", "1");

    return picker;
  }

  /*
   * Under Columns: Resolved switched on (unless it is already), and the
   * columns named switched off, to make room for it. Then waits for the
   * list drawn anew: Resolved as a column of its own, or folded into the
   * row named as its line, and the table settled - its columns, which a
   * cell's index is read from, as they stay.
   */
  async function chooseColumns(
    page: Page,
    data: {
      off?: Array<string> | undefined;
      drawn:
        | { asColumn: true }
        | { asColumn: false; tableId: string; rowTitle: string };
    },
  ): Promise<void> {
    const picker: Locator = await openColumns(page);
    const resolved: Locator = picker.getByTestId("column-toggle-resolvedAt");

    if (!(await resolved.isChecked())) {
      await resolved.check();
    }

    for (const title of data.off || []) {
      await picker
        .getByRole("checkbox", { name: title, exact: true })
        .uncheck();
    }

    await page.getByTestId("modal-footer-submit-button").click();
    await expect(picker).toHaveCount(0);
    await drawnAnew(page, data.drawn);
  }

  async function drawnAnew(
    page: Page,
    drawn:
      | { asColumn: true }
      | { asColumn: false; tableId: string; rowTitle: string },
  ): Promise<void> {
    if (drawn.asColumn) {
      await expect(header(page).filter({ hasText: /^Resolved$/ })).toHaveCount(
        1,
      );
    } else {
      await expect(
        row(page, drawn.tableId, drawn.rowTitle)
          .getByTestId("table-folded-title")
          .filter({ hasText: /^Resolved$/ }),
      ).toBeVisible();
    }

    await expect(
      page.locator('[data-testid="table-content"][data-settling="true"]'),
    ).toHaveCount(0);
  }

  test("it is off until switched on under Columns: the lists are as wide as they were", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 1600);

    expect(await titles(page)).not.toContain("Resolved");
    await expect(
      page.getByTestId("table-folded-title").filter({ hasText: /^Resolved$/ }),
    ).toHaveCount(0);

    const picker: Locator = await openColumns(page);

    await expect(picker.getByTestId("column-toggle-resolvedAt")).toBeVisible();
    await expect(
      picker.getByTestId("column-toggle-resolvedAt"),
    ).not.toBeChecked();

    await open(page, RICH_INCIDENTS, 1600);
    expect(await titles(page)).not.toContain("Resolved");
    await expect(
      page.getByTestId("table-folded-title").filter({ hasText: /^Resolved$/ }),
    ).toHaveCount(0);
  });

  test("switched on, a resolved alert's time goes under when it was created, named, above how long it lasted; an alert still open has no such line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS);
    await chooseColumns(page, {
      drawn: {
        asColumn: false,
        tableId: "alerts-table",
        rowTitle: RESOLVED_ALERT,
      },
    });

    // The list folds, at 1280px as before: no column of its own.
    expect(await titles(page)).not.toContain("Resolved");

    const created: Locator = await cell(
      page,
      row(page, "alerts-table", RESOLVED_ALERT),
      "Created",
    );
    const line: Locator = resolvedLine(page, created);

    await expect(line).toHaveCount(1);
    await expect(line).toBeVisible();
    await expect(line.getByTestId("table-date")).toHaveAttribute(
      "datetime",
      RESOLVED_ALERT_AT,
    );
    // Short in the cell, whole under the pointer, as Created's is.
    await expect(line.getByTestId("table-date")).not.toHaveText("");
    await expect(line.getByTestId("table-date")).toHaveAttribute(
      "title",
      /2026/,
    );
    await expectDateOnOneLine(line.getByTestId("table-date"));

    // When it was resolved, then how long it lasted: the same 40 minutes.
    const folded: Locator = created.getByTestId("table-folded-value");

    await expect(folded).toHaveCount(2);
    await expect(folded.nth(0).getByTestId("table-folded-title")).toHaveText(
      "Resolved",
    );
    await expect(folded.nth(1).getByTestId("live-duration")).toHaveText(
      "40 minutes",
    );

    // Still open: no Resolved line, its duration alone.
    const openCreated: Locator = await cell(
      page,
      row(page, "alerts-table", OPEN_ALERT),
      "Created",
    );

    await expect(openCreated.getByTestId("table-folded-title")).toHaveCount(0);
    await expect(openCreated.getByTestId("table-folded-value")).toHaveCount(1);
    // One line in the whole list: the one resolved alert's.
    await expect(
      page.getByTestId("table-folded-title").filter({ hasText: /^Resolved$/ }),
    ).toHaveCount(1);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-resolved-1280");

    // A choice of the person's own, kept for the next visit.
    await open(page, ALERTS);
    await drawnAnew(page, {
      asColumn: false,
      tableId: "alerts-table",
      rowTitle: RESOLVED_ALERT,
    });
    await expect(
      resolvedLine(
        page,
        await cell(page, row(page, "alerts-table", RESOLVED_ALERT), "Created"),
      ).getByTestId("table-date"),
    ).toHaveAttribute("datetime", RESOLVED_ALERT_AT);

    // On the widest screen too: the card is no wider, so the list still folds.
    await open(page, ALERTS, 1920);
    await drawnAnew(page, {
      asColumn: false,
      tableId: "alerts-table",
      rowTitle: RESOLVED_ALERT,
    });
    expect(await titles(page)).not.toContain("Resolved");
    await expect(
      resolvedLine(
        page,
        await cell(page, row(page, "alerts-table", RESOLVED_ALERT), "Created"),
      ),
    ).toHaveCount(1);
  });

  test("with room made for it, it is a column of its own between Created and Duration: a resolved alert's time, the quiet dash for one still open", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 1920);
    await chooseColumns(page, {
      off: ["Episode", "Labels", "Owners"],
      drawn: { asColumn: true },
    });

    const drawn: Array<string> = await titles(page);

    expect(drawn).toContain("Resolved");
    expect(drawn.indexOf("Resolved")).toBe(drawn.indexOf("Created") + 1);
    expect(drawn.indexOf("Duration")).toBe(drawn.indexOf("Resolved") + 1);
    // Every column its own: nothing folds.
    await expect(page.getByTestId("table-folded-value")).toHaveCount(0);

    const resolved: Locator = (
      await cell(page, row(page, "alerts-table", RESOLVED_ALERT), "Resolved")
    ).getByTestId("table-date");

    await expect(resolved).toHaveAttribute("datetime", RESOLVED_ALERT_AT);
    await expect(resolved).toHaveAttribute("title", /2026/);
    await expect(
      (
        await cell(page, row(page, "alerts-table", RESOLVED_ALERT), "Duration")
      ).getByTestId("live-duration"),
    ).toHaveText("40 minutes");

    const stillOpen: Locator = await cell(
      page,
      row(page, "alerts-table", OPEN_ALERT),
      "Resolved",
    );

    await expect(stillOpen.getByTestId("table-date")).toHaveCount(0);
    await expect(stillOpen.getByTestId("table-empty-value")).toHaveCount(1);

    // One date in the column: the one resolved alert's.
    const resolvedIndex: number = drawn.indexOf("Resolved");

    await expect(
      bodyRows(page, "alerts-table")
        .locator(`> td:nth-child(${resolvedIndex + 1})`)
        .getByTestId("table-date"),
    ).toHaveCount(1);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-resolved-column-1920");
  });

  test("the Incidents list has it too: under Declared where the list folds, and between Declared and Duration with room for it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, RICH_INCIDENTS);
    await chooseColumns(page, {
      drawn: {
        asColumn: false,
        tableId: "incidents-table",
        rowTitle: RESOLVED_INCIDENT,
      },
    });

    expect(await titles(page)).not.toContain("Resolved");

    const declared: Locator = await cell(
      page,
      row(page, "incidents-table", RESOLVED_INCIDENT),
      "Declared",
    );

    await expect(
      resolvedLine(page, declared).getByTestId("table-date"),
    ).toHaveAttribute("datetime", RESOLVED_INCIDENT_AT);
    await expectDateOnOneLine(
      resolvedLine(page, declared).getByTestId("table-date"),
    );
    await expect(
      resolvedLine(
        page,
        await cell(
          page,
          row(page, "incidents-table", OPEN_INCIDENT),
          "Declared",
        ),
      ),
    ).toHaveCount(0);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "incidents-resolved-1280");

    await open(page, RICH_INCIDENTS, 1920);
    await chooseColumns(page, {
      off: ["Labels", "Owners"],
      drawn: { asColumn: true },
    });

    const drawn: Array<string> = await titles(page);

    expect(drawn.indexOf("Resolved")).toBe(drawn.indexOf("Declared") + 1);
    expect(drawn.indexOf("Duration")).toBe(drawn.indexOf("Resolved") + 1);

    await expect(
      (
        await cell(
          page,
          row(page, "incidents-table", RESOLVED_INCIDENT),
          "Resolved",
        )
      ).getByTestId("table-date"),
    ).toHaveAttribute("datetime", RESOLVED_INCIDENT_AT);
    await expect(
      (
        await cell(
          page,
          row(page, "incidents-table", OPEN_INCIDENT),
          "Resolved",
        )
      ).getByTestId("table-empty-value"),
    ).toHaveCount(1);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "incidents-resolved-column-1920");
  });
});

/*
 * Who acknowledged each alert (#21627): the list said that one was
 * acknowledged and never by whom, so a responder opened one after another to
 * see what a colleague already had. The Acknowledged By column is on for
 * everyone, and the first to give way (TableFit's FirstFolded): where the
 * list is full, its name goes under the alert's state and every other column
 * stays where it was.
 *
 * In the fixture Grace Hopper acknowledged Pod Stuck in Pending; Ada
 * Lovelace HPA Saturated at Max Replicas, resolved since; a script, with an
 * API key, Check the on-call handover notes; and nobody High Node Memory
 * Utilization.
 */
test.describe("a list's Acknowledged By column", () => {
  const BY_GRACE: string = "Pod Stuck in Pending";
  const BY_ADA_AND_RESOLVED: string = "HPA Saturated at Max Replicas";
  const BY_API_KEY: string = "Check the on-call handover notes";
  const BY_NOBODY: string = "High Node Memory Utilization";
  const GRACE_ID: string = "81000000-0000-4000-8000-000000000002";
  // The list's columns before it had this one, from the narrowest window with room for them all.
  const COLUMNS_BEFORE: Array<string> = [
    "Alert Number",
    "Title",
    "State",
    "Severity",
    "Affected Resources",
    "Created",
    "Duration",
    "Episode",
    "Labels",
    "Owners",
  ];

  async function titles(page: Page): Promise<Array<string>> {
    return (await header(page).allInnerTexts())
      .map((title: string): string => {
        return title.trim();
      })
      .filter((title: string): boolean => {
        return (
          title.length > 0 && !["Select all items", "Actions"].includes(title)
        );
      });
  }

  function row(page: Page, title: string): Locator {
    return bodyRows(page, "alerts-table").filter({ hasText: title });
  }

  // The cell of a row under the column of that name.
  async function cell(
    page: Page,
    title: string,
    column: string,
  ): Promise<Locator> {
    const index: number = (await header(page).allInnerTexts())
      .map((text: string): string => {
        return text.trim();
      })
      .indexOf(column);

    expect(index).toBeGreaterThan(-1);

    return row(page, title).locator("> td").nth(index);
  }

  // Under Columns, other columns switched off: room for this one.
  async function makeRoom(page: Page): Promise<void> {
    await page.getByRole("button", { name: "More options" }).first().click();
    await page.getByRole("menuitem", { name: "Columns", exact: true }).click();

    const picker: Locator = page.getByTestId("column-customization-modal");

    await expect(picker).toBeVisible();
    await expect(page.getByTestId("modal")).toHaveCSS("opacity", "1");

    for (const title of ["Episode", "Labels", "Owners"]) {
      await picker
        .getByRole("checkbox", { name: title, exact: true })
        .uncheck();
    }

    await page.getByTestId("modal-footer-submit-button").click();
    await expect(picker).toHaveCount(0);
    await expect(
      header(page).filter({ hasText: /^Acknowledged By$/ }),
    ).toHaveCount(1);
    await expect(
      page.locator('[data-testid="table-content"][data-settling="true"]'),
    ).toHaveCount(0);
    await finishFirstPaintTransitions(page);
  }

  test("with room for it, it is a column beside the severity: a picture and a name on the row's one line, an icon for an API key, a dash for nobody", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 1600);
    await makeRoom(page);

    const drawn: Array<string> = await titles(page);

    expect(drawn.indexOf("Acknowledged By")).toBe(
      drawn.indexOf("Severity") + 1,
    );
    await expect(page.getByTestId("table-folded-value")).toHaveCount(0);

    // A person: their picture (their initials here) and their name.
    const person: Locator = await cell(page, BY_GRACE, "Acknowledged By");

    await expect(person.getByTestId("acknowledged-by-name")).toHaveText(
      "Grace Hopper",
    );
    await expect(person.getByTestId("acknowledged-by")).toContainText("GH");

    // No person: an icon in the middle of its tile, and what it is.
    const key: Locator = await cell(page, BY_API_KEY, "Acknowledged By");

    await expect(key).toHaveText("API key");

    const [tile, icon] = (await boxesInOneFrame([
      key.locator(".rounded-full"),
      key.locator(".rounded-full svg"),
    ])) as [FrameBox, FrameBox];

    expect(
      Math.abs(tile.x + tile.width / 2 - (icon.x + icon.width / 2)),
    ).toBeLessThanOrEqual(1);
    expect(
      Math.abs(tile.y + tile.height / 2 - (icon.y + icon.height / 2)),
    ).toBeLessThanOrEqual(1);

    // Nobody: the quiet dash, which a screen reader is told in words.
    const nobody: Locator = await cell(page, BY_NOBODY, "Acknowledged By");

    await expect(nobody.getByTestId("table-empty-value")).toHaveCount(1);
    await expect(nobody.locator(".sr-only")).toHaveText(
      "Nobody acknowledged it",
    );

    // Each row as tall as any other list's.
    for (const height of await rowHeights(bodyRows(page, "alerts-table"))) {
      expect(height).toBeLessThanOrEqual(49);
    }

    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-acknowledged-by-1600");
  });

  test("where the list is full, it alone goes under the state: every column the list had stays, on every visit", async ({
    page,
  }: {
    page: Page;
  }) => {
    /*
     * More than once: measured twice before it was drawn anew, the table
     * went a step too far on one visit in four, and folded five columns
     * more (useTableFit).
     */
    for (let visit: number = 1; visit <= 4; visit++) {
      await open(page, ALERTS, 1600);
      expect(await titles(page), `visit ${visit}`).toEqual(COLUMNS_BEFORE);
    }

    const acknowledged: Locator = await cell(page, BY_GRACE, "State");

    await expect(acknowledged.getByTestId("table-folded-value")).toHaveCount(1);
    await expect(acknowledged.getByTestId("acknowledged-by-name")).toHaveText(
      "Grace Hopper",
    );
    // "Acknowledged" is right above it: only a screen reader needs the title.
    await expect(acknowledged.getByTestId("table-folded-title")).toHaveCount(0);
    await expect(
      acknowledged.getByTestId("table-folded-value").locator(".sr-only"),
    ).toHaveText("Acknowledged By");

    // Under "Resolved" a bare name reads as whoever resolved it.
    const resolved: Locator = await cell(page, BY_ADA_AND_RESOLVED, "State");

    await expect(resolved.getByTestId("table-folded-title")).toHaveText(
      "Acknowledged By",
    );
    await expect(resolved.getByTestId("acknowledged-by-name")).toHaveText(
      "Ada Lovelace",
    );

    // Nobody: no line under the state, and the row as tall as it was.
    await expect(
      (await cell(page, BY_NOBODY, "State")).getByTestId("table-folded-value"),
    ).toHaveCount(0);
    expect((await rowHeights(row(page, BY_NOBODY)))[0]).toBeLessThanOrEqual(49);

    await expect(page.getByTestId("table-scroll")).toHaveAttribute(
      "data-overflowing",
      "false",
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-acknowledged-by-folded-1600");
  });

  test("a long name wraps once under the state, then ends in '...', and does not widen the column", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 1600);

    const before: Box = await box(await cell(page, BY_GRACE, "State"));

    // The same alert, acknowledged by someone with a much longer name.
    await open(page, `${ALERTS}?data=long`, 1600);

    const state: Locator = await cell(page, BY_GRACE, "State");
    const name: Locator = state.getByTestId("acknowledged-by-name");
    const lines: { height: number; lineHeight: number; isCut: boolean } =
      await name.evaluate((element: Element) => {
        return {
          height: element.getBoundingClientRect().height,
          lineHeight: parseFloat(getComputedStyle(element).lineHeight),
          isCut: element.scrollHeight > element.clientHeight + 1,
        };
      });

    expect(lines.isCut).toBe(true);
    expect(Math.round(lines.height / lines.lineHeight)).toBe(2);
    expect((await box(state)).width).toBeLessThanOrEqual(before.width + 2);
    await expectNoSidewaysScroll(page);
  });

  test("under a state as short as the German 'Bestätigt' the name is one line in the state's own width: its picture gives way, not the column", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?lang=de`, 1280);

    const state: Locator = row(page, BY_GRACE)
      .locator("> td")
      .filter({ has: page.getByTestId("acknowledged-by") });
    const line: Locator = state.getByTestId("table-folded-value").filter({
      has: page.getByTestId("acknowledged-by"),
    });

    await expect(line.getByTestId("acknowledged-by-name")).toHaveText(
      "Grace Hopper",
    );
    await expect(line.locator(".rounded-full")).toBeHidden();
    expect(Math.round((await box(line)).height)).toBe(24);

    // As wide as the state's own pill needs, and the cell's padding (2 x 24px).
    const [pill, column] = (await boxesInOneFrame([
      state.locator("[data-table-folded-main] > *").first(),
      state,
    ])) as [FrameBox, FrameBox];

    expect(column.width).toBeLessThanOrEqual(pill.width + 48 + 2);
    await screenshot(page, "alerts-acknowledged-by-folded-german-1280");
  });

  test("the pointer says who it was, and when", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 1600);
    await (await cell(page, BY_GRACE, "State"))
      .getByTestId("acknowledged-by")
      .hover();

    const tooltip: Locator = page.locator('.tippy-box[data-state="visible"]');

    await expect(tooltip).toContainText("Grace Hopper");
    await expect(tooltip).toContainText(/Acknowledged .*2026/);
    await screenshot(page, "alerts-acknowledged-by-tooltip-1600");
  });

  test("the chip finds what one person acknowledged, drawn as the list draws them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 1600);

    const inTheList: string = await (
      await cell(page, BY_GRACE, "State")
    )
      .getByTestId("acknowledged-by")
      .locator(".rounded-full")
      .evaluate((element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      });
    const bar: Locator = page.getByTestId("facet-filter-bar");

    await bar
      .getByRole("button", { name: "Acknowledged By", exact: true })
      .click();

    const option: Locator = page.getByRole("option", { name: "Grace Hopper" });

    await expect(option).toBeVisible();
    expect(
      await option
        .locator(".rounded-full")
        .first()
        .evaluate((element: Element): string => {
          return getComputedStyle(element).backgroundColor;
        }),
    ).toBe(inTheList);

    await option.click();
    await page.getByTestId("fixture-trail").click();
    await expect(page.getByRole("listbox")).toHaveCount(0);

    await expect(bodyRows(page, "alerts-table")).toHaveCount(1);
    await expect(row(page, BY_GRACE)).toHaveCount(1);

    const reads: Array<{ tableName: string; query: Record<string, unknown> }> =
      (await fixture(page)).listRequests.filter(
        (request: { tableName: string }): boolean => {
          return request.tableName === "Alert";
        },
      );

    expect(
      reads[reads.length - 1]!.query["acknowledgedByUserId"],
    ).toMatchObject({ _type: "Includes" });
    expect(
      JSON.stringify(reads[reads.length - 1]!.query["acknowledgedByUserId"]),
    ).toContain(GRACE_ID);
  });

  test("on a phone, a card says who has the alert, and says nothing where nobody has", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, ALERTS, 390, 900);

    const card: (title: string) => Locator = (title: string): Locator => {
      return page
        .locator("#alerts-table-body > div")
        .filter({ hasText: title });
    };
    const field: (of: Locator) => Locator = (of: Locator): Locator => {
      return of.locator("dt").filter({ hasText: /^Acknowledged By$/ });
    };

    await expect(field(card(BY_GRACE))).toHaveCount(1);
    await expect(card(BY_GRACE).getByTestId("acknowledged-by-name")).toHaveText(
      "Grace Hopper",
    );
    await expect(field(card(BY_NOBODY))).toHaveCount(0);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "alerts-acknowledged-by-390");
  });

  test("in the dark theme the name reads at WCAG AA, in the row and under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, `${ALERTS}?theme=dark`, 1600);

    const trigger: Locator = (await cell(page, BY_GRACE, "State")).getByTestId(
      "acknowledged-by",
    );
    const colours: { color: string; background: string } = await trigger
      .getByTestId("acknowledged-by-name")
      .evaluate((element: Element) => {
        return {
          color: getComputedStyle(element).color,
          background: getComputedStyle(element.closest("tr") as Element)
            .backgroundColor,
        };
      });

    expect(contrast(colours.color, colours.background)).toBeGreaterThanOrEqual(
      4.5,
    );

    await trigger.hover();

    const tooltip: Locator = page.locator('.tippy-box[data-state="visible"]');

    await expect(tooltip).toContainText("Grace Hopper");

    for (const words of await tooltip
      .locator("div, span")
      .filter({ hasText: /^(Grace Hopper|Acknowledged .*)$/ })
      .evaluateAll((elements: Array<Element>) => {
        return elements
          .filter((element: Element): boolean => {
            return element.children.length === 0;
          })
          .map((element: Element) => {
            return {
              color: getComputedStyle(element).color,
              background: getComputedStyle(
                element.closest(".tippy-box") as Element,
              ).backgroundColor,
            };
          });
      })) {
      expect(contrast(words.color, words.background)).toBeGreaterThanOrEqual(
        4.5,
      );
    }

    await screenshot(page, "alerts-acknowledged-by-1600-dark");
  });
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German, Japanese and Persian whole, parsed on every page load of every
 * test. English is in the bundle now, and each other language a chunk of its
 * own, loaded only by a page drawn in it (SuiteHelpers/FixtureLocales.js),
 * built as the Dashboard ships it (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de", "ja", "fa"],
  address: (language: string): string => {
    return language === "en" ? INCIDENTS : `${INCIDENTS}?lang=${language}`;
  },
});
