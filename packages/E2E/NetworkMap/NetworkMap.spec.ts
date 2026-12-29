import { expect, Locator, Page, Route, test, TestInfo } from "@playwright/test";
import {
  dashboardWord,
  describePageLanguages,
} from "../SuiteHelpers/LocaleChunks";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * The colors of a network drawn on the world map (issue #22003), in a real
 * browser: the Network Map page and the Network Map widget of a dashboard,
 * the real pages over one network of stores (NetworkMap/Fixture). See
 * README.md.
 *
 * The reported map was amber, "Degraded", with nothing wrong on it: a store
 * nothing had polled yet stood beside three that were up. Meanwhile a store
 * that was degraded was drawn red, as if it were offline. So:
 *
 *   - the same sites have the same color on the page and on the widget;
 *   - red is an offline site, amber a degraded one, green every site that has
 *     a status up, gray no status at all;
 *   - a site with no status yet is counted in words and changes no color;
 *   - the legend is the same on both, and its (i) says what each color means.
 *
 * Screenshots are saved for review under output/playwright/network-map-ui.
 */

interface FixtureRecord {
  lists: Array<{ select: Record<string, unknown> }>;
  posts: Array<{ route: string; data: Record<string, unknown> }>;
  unexpected: Array<string>;
}

declare global {
  interface Window {
    __networkMapFixture?: FixtureRecord | undefined;
  }
}

// The fixture's port, as its config and server read it.
const PORT: string = process.env["NETWORK_MAP_FIXTURE_PORT"] || "4823";

const PROJECT: string = "/dashboard/10000000-0000-4000-8000-0000000022a3";
const MAP_PATH: string = `${PROJECT}/network-sites/map`;
const BOARD_PATH: string = `${PROJECT}/dashboards/db000000-0000-4000-8000-0000000022a3`;

const SCREENSHOTS: string = "../../output/playwright/network-map-ui";

// The palette (Components/NetworkSite/SiteHealth.ts).
const RED: string = "#ef4444";
const AMBER: string = "#f59e0b";
const GREEN: string = "#10b981";
const GRAY: string = "#9ca3af";

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error): void => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture server.
  await page.route("**/*", async (route: Route) => {
    const target: URL = new URL(route.request().url());

    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }

    errors.push(`asked ${target.host}`);
    await route.abort();
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "what went wrong in the page").toEqual([]);
  expect(
    await page.evaluate((): Array<string> => {
      return window.__networkMapFixture?.unexpected || [];
    }),
    "what the page asked for that the fixture does not model",
  ).toEqual([]);
});

function isPhone(testInfo: TestInfo): boolean {
  return testInfo.project.name === "phone";
}

async function screenshot(
  target: Page | Locator,
  name: string,
  testInfo: TestInfo,
): Promise<void> {
  await target.screenshot({
    path: `${SCREENSHOTS}/${name}-${testInfo.project.name}.png`,
  });
}

// The page's own map: every marker is a button named by what it says.
function pageMarkers(page: Page): Locator {
  return page.locator("svg [role='button'][aria-label]");
}

function widgetMarkers(page: Page): Locator {
  return page.getByTestId("network-map-widget-marker");
}

interface DrawnMarker {
  // What it says to someone who cannot see it.
  words: string;
  color: string;
}

/*
 * Every marker drawn: its words, and the color of its body, the last shape
 * of it that is filled with a health's color.
 */
async function drawnMarkers(markers: Locator): Promise<Array<DrawnMarker>> {
  await expect(markers.first()).toBeVisible();

  return await markers.evaluateAll(
    (elements: Array<Element>): Array<DrawnMarker> => {
      return elements.map((element: Element): DrawnMarker => {
        const fills: Array<string> = Array.from(
          element.querySelectorAll("circle, rect"),
        )
          .map((shape: Element): string => {
            return shape.getAttribute("fill") || "";
          })
          .filter((fill: string): boolean => {
            return fill.startsWith("#");
          });

        return {
          words: element.getAttribute("aria-label") || "",
          color: fills[fills.length - 1] || "",
        };
      });
    },
  );
}

async function markerNamed(
  markers: Locator,
  name: string,
): Promise<DrawnMarker> {
  const found: DrawnMarker | undefined = (await drawnMarkers(markers)).find(
    (marker: DrawnMarker): boolean => {
      return marker.words.includes(name);
    },
  );

  expect(found, `a marker that names ${name}`).toBeDefined();
  return found!;
}

async function openMap(page: Page, query: string = ""): Promise<void> {
  await page.goto(`${MAP_PATH}${query}`);
  await expect(page.getByTestId("site-health-legend")).toBeVisible();
}

async function openBoard(page: Page, query: string = ""): Promise<void> {
  await page.goto(`${BOARD_PATH}${query}`);
  await expect(widgetMarkers(page).first()).toBeVisible();
}

// Every site by itself, which is how the widget draws them too.
async function showAllSites(page: Page): Promise<void> {
  await page.getByTestId("site-geo-map-mode-all").click();
  await expect
    .poll(async (): Promise<number> => {
      return await page.evaluate((): number => {
        return (window.__networkMapFixture?.posts || []).filter(
          (post: { route: string; data: Record<string, unknown> }): boolean => {
            return post.route === "map" && post.data["mode"] === "all";
          },
        ).length;
      });
    })
    .toBeGreaterThan(0);
}

test.describe("a store that has never been polled", () => {
  // The reported map: three stores of a city, one of them new.
  const CLUSTER: string =
    "3 sites · 2 operational · 1 with no status yet · Chicago Loop, Chicago River North, Chicago West Loop";

  test("leaves the marker it shares green on the page and says it is there", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openMap(page, "?sites=healthy");
    // The region it is in: every store in it that has a status is up.
    expect(await drawnMarkers(pageMarkers(page))).toEqual([
      {
        words:
          "Great Lakes — Region · 10 units operational · 2 with no status yet · 12 sites · centered on 12 located sites",
        color: GREEN,
      },
    ]);

    await showAllSites(page);
    expect(await markerNamed(pageMarkers(page), "Chicago West Loop")).toEqual({
      words: CLUSTER,
      color: GREEN,
    });
  });

  test("and on the widget, in the same words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openBoard(page, "?sites=healthy");

    expect(await markerNamed(widgetMarkers(page), "Chicago West Loop")).toEqual(
      {
        words: CLUSTER,
        color: GREEN,
      },
    );
    // Nothing is wrong, so the line over the map only counts.
    await expect(page.getByTestId("network-map-widget-summary")).toHaveText(
      "12 sites",
    );
    expect(
      (await drawnMarkers(widgetMarkers(page))).filter(
        (marker: DrawnMarker): boolean => {
          return marker.color === AMBER || marker.color === RED;
        },
      ),
    ).toEqual([]);
    // Alone on its marker it is gray: nothing says how it is.
    expect(await markerNamed(widgetMarkers(page), "Grand Rapids")).toEqual({
      words: "Grand Rapids · Store · No status yet",
      color: GRAY,
    });
  });

  test("needs no attention, in the filter that shows only what does", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openMap(page);
    await page
      .getByTestId("network-map-health-filter")
      .getByRole("button", { name: "Needs attention" })
      .click();

    await expect(page.locator("[data-testid^='site-card-5e']")).toHaveCount(3);
    for (const name of ["Benelux", "Great Lakes", "Pacific Northwest"]) {
      await expect(page.getByTitle(name, { exact: true })).toBeVisible();
    }
  });
});

test("offline is red, degraded amber: on the page, its cards and the widget", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openMap(page);
  // Grouped: a region by the units in it.
  expect(
    (await drawnMarkers(pageMarkers(page))).sort(
      (a: DrawnMarker, b: DrawnMarker): number => {
        return a.words.localeCompare(b.words);
      },
    ),
  ).toEqual([
    { words: "Ashburn data center — Data Center · Operational", color: GREEN },
    {
      words:
        "Benelux — Region · 1 of 4 units degraded · 4 sites · centered on 4 located sites",
      color: AMBER,
    },
    {
      words:
        "Great Lakes — Region · 1 of 12 units offline · 1 degraded · 2 with no status yet · 12 sites · centered on 12 located sites",
      color: AMBER,
    },
    {
      words:
        "Northeast — Region · 5 units operational · 1 with no status yet · 6 sites · centered on 6 located sites",
      color: GREEN,
    },
    {
      words:
        "Pacific Northwest — Region · 2 of 3 units offline · 3 sites · centered on 3 located sites",
      color: RED,
    },
    {
      words:
        "Southeast — Region · No status yet · 3 sites · centered on 3 located sites",
      color: GRAY,
    },
  ]);

  if (!isPhone(testInfo)) {
    await showAllSites(page);
    expect(await markerNamed(pageMarkers(page), "Cleveland")).toMatchObject({
      color: RED,
    });
    expect(await markerNamed(pageMarkers(page), "Utrecht")).toMatchObject({
      color: AMBER,
    });
  }

  await openBoard(page, "?sites=region");
  expect(await markerNamed(widgetMarkers(page), "Cleveland")).toMatchObject({
    color: RED,
  });
  expect(await markerNamed(widgetMarkers(page), "Ann Arbor")).toMatchObject({
    color: AMBER,
  });
  await expect(page.getByTestId("network-map-widget-summary")).toHaveText(
    "1 offline · 1 degraded",
  );
});

test("the legend says what each color means, on both", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  for (const place of [
    {
      name: "page",
      open: async (): Promise<void> => {
        await openMap(page);
      },
      says: "Some units are offline or degraded, but fewer than half are offline.",
    },
    {
      name: "widget",
      open: async (): Promise<void> => {
        await openBoard(page, "?sites=region");
      },
      says: "At least one site is degraded, none is offline.",
    },
  ]) {
    await place.open();
    const legend: Locator = page.getByTestId("site-health-legend");

    // The last one holds the (i), and what it says for a screen reader.
    await expect(legend.getByRole("listitem")).toContainText([
      "Operational",
      "Degraded",
      "Offline",
      "No status",
    ]);
    const help: Locator = page.getByTestId("facet-help-tooltip");
    await legend.getByRole("button").click();
    await expect(help).toBeVisible();
    await expect(help).toContainText(place.says);
    await screenshot(page, `legend-${place.name}`, testInfo);
    await page.keyboard.press("Escape");
    await expect(help).toBeHidden();
  }
});

test("a card says what is offline, what is degraded and what has no status yet", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openMap(page);

  const card: Locator = page.getByTestId(
    "site-card-5e000000-0000-4000-8000-000000000100",
  );
  await card.scrollIntoViewIfNeeded();
  await expect(card).toContainText("of 12 units offline");
  await expect(card).toContainText("1 degraded · 2 with no status yet");
  await screenshot(card, "card", testInfo);
});

// ?theme= and ?lang= of the fixture, and the names the screenshots get.
const LOOKS: Array<{ name: string; query: string; language: string }> = [
  { name: "light", query: "", language: "en" },
  { name: "dark", query: "&theme=dark", language: "en" },
  { name: "german", query: "&lang=de", language: "de" },
  { name: "persian", query: "&lang=fa", language: "fa" },
];

for (const look of LOOKS) {
  test(`drawn in ${look.name}: neither runs past the window`, async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openMap(page, `?sites=all${look.query}`);
    await expect(page.getByTestId("site-health-legend")).toContainText(
      dashboardWord(look.language, "Degraded"),
    );
    // The page's own map is drawn at least 480px wide, a phone's screen is not.
    if (!isPhone(testInfo)) {
      await expectNoSidewaysScroll(page);
    }
    await screenshot(page, `map-${look.name}`, testInfo);

    for (const board of ["regular", "small"]) {
      await openBoard(page, `?sites=region&board=${board}${look.query}`);
      await expect(page.getByTestId("site-health-legend")).toContainText(
        dashboardWord(look.language, "Degraded"),
      );
      await expectNoSidewaysScroll(page);
      await screenshot(page, `widget-${board}-${look.name}`, testInfo);
    }
  });
}

describePageLanguages({
  languages: ["de", "fa"],
  address: (language: string): string => {
    return `${MAP_PATH}${language === "en" ? "" : `?lang=${language}`}`;
  },
  ready: (page: Page): Locator => {
    return page.getByTestId("site-health-legend");
  },
});
