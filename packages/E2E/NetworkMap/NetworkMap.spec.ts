import {
  expect,
  Locator,
  Page,
  Request,
  test,
  TestInfo,
} from "@playwright/test";
import {
  dashboardWord,
  describePageLanguages,
} from "../SuiteHelpers/LocaleChunks";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import {
  AMBER,
  DrawnMarker,
  GRAY,
  GREEN,
  LOOKS,
  MAP_PATH,
  PROJECT,
  RED,
  drawnMarkers,
  isPhone,
  keepToTheFixture,
  markerNamed,
  markerOf,
  openMap,
  pageMarkers,
  screenshot,
  showAllSites,
  siteId,
  sitePath,
} from "./Helpers";

/*
 * A network drawn on the world map, in a real browser: the Network Map page
 * and the Network Map widget of a dashboard, the real pages over one network
 * of stores (NetworkMap/Fixture). See README.md.
 *
 * The colors (issue #22003).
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
 * The widget (issue #22004). It drew bare outlines, names too small to read
 * and markers that said nothing. So:
 *
 *   - near enough it shows state lines, and the lakes are water; a map of the
 *     world fetches neither the lines nor the detailed outlines;
 *   - a name is 12px in every box, the page's on a phone too;
 *   - under the pointer a marker says how each of its sites is, the worst
 *     first, and a press on one of several opens the list of them;
 *   - on a public dashboard and in a widget's Live Preview it says the same
 *     and leads nowhere.
 *
 * Screenshots are saved for review under output/playwright/network-map-ui.
 */

const DASHBOARD_ID: string = "db000000-0000-4000-8000-0000000022a3";
const BOARD_PATH: string = `${PROJECT}/dashboards/${DASHBOARD_ID}`;
const PUBLIC_PATH: string = `/public-dashboard/${DASHBOARD_ID}`;

// A file of outlines as the app is built: "WorldLakesDetailGeometry-446KMNMK.js".
const GEOMETRY_FILE: RegExp = /\/(World[A-Za-z]+)Geometry-[A-Z0-9]+\.js$/;

keepToTheFixture();

function widgetMarkers(page: Page): Locator {
  return page.getByTestId("network-map-widget-marker");
}

/*
 * The markers that the edge of the map cuts, by what they say. A marker keeps
 * its size in every box and is pushed off its neighbors, so the frame has to
 * leave room for it.
 */
async function cutMarkers(markers: Locator): Promise<Array<string>> {
  await expect(markers.first()).toBeVisible();

  return await markers.evaluateAll(
    (elements: Array<Element>): Array<string> => {
      return elements
        .filter((element: Element): boolean => {
          const map: DOMRect = element.closest("svg")!.getBoundingClientRect();

          return Array.from(element.querySelectorAll("circle, rect"))
            .filter((shape: Element): boolean => {
              return (shape.getAttribute("fill") || "").startsWith("#");
            })
            .some((shape: Element): boolean => {
              const drawn: DOMRect = shape.getBoundingClientRect();
              return (
                drawn.left < map.left - 0.5 ||
                drawn.right > map.right + 0.5 ||
                drawn.top < map.top - 0.5 ||
                drawn.bottom > map.bottom + 0.5
              );
            });
        })
        .map((element: Element): string => {
          return element.getAttribute("aria-label") || "";
        });
    },
  );
}

async function openBoard(page: Page, query: string = ""): Promise<void> {
  await page.goto(`${BOARD_PATH}${query}`);
  await expect(widgetMarkers(page).first()).toBeVisible();
}

test.describe("a store that has never been polled", () => {
  // The reported map: three stores of a city, one of them new.
  const cluster: (testInfo: TestInfo) => string = (
    testInfo: TestInfo,
  ): string => {
    return isPhone(testInfo)
      ? "4 sites · 3 operational · 1 with no status yet · Chicago Loop, Chicago River North, Milwaukee Third Ward, Chicago West Loop"
      : "3 sites · 2 operational · 1 with no status yet · Chicago Loop, Chicago River North, Chicago West Loop";
  };

  test("leaves the marker it shares green on the page and says it is there", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openMap(page, "?sites=healthy");
    // The region it is in: every store in it that has a status is up.
    expect(await drawnMarkers(pageMarkers(page))).toEqual([
      {
        words:
          "Great Lakes — Region · 10 units operational · 2 with no status yet · 12 sites · 36 devices · centered on 12 located sites",
        color: GREEN,
      },
    ]);

    await showAllSites(page);
    expect(await markerNamed(pageMarkers(page), "Chicago West Loop")).toEqual({
      words: cluster(testInfo),
      color: GREEN,
    });
  });

  test("and on the widget, in the same words", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openBoard(page, "?sites=healthy");

    expect(await markerNamed(widgetMarkers(page), "Chicago West Loop")).toEqual(
      {
        words: cluster(testInfo),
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
    if (!isPhone(testInfo)) {
      expect(await markerNamed(widgetMarkers(page), "Grand Rapids")).toEqual({
        words: "Grand Rapids · Store · No status yet",
        color: GRAY,
      });
    }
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
  // Grouped: a region by the units in it, and by what makes up its status (#22009).
  expect(
    (await drawnMarkers(pageMarkers(page))).sort(
      (a: DrawnMarker, b: DrawnMarker): number => {
        return a.words.localeCompare(b.words);
      },
    ),
  ).toEqual([
    {
      words: "Ashburn data center — Data Center · Operational · 24 devices",
      color: GREEN,
    },
    {
      words:
        "Benelux — Region · 1 of 4 units degraded · 4 sites · 1 degraded of 12 devices · centered on 4 located sites",
      color: AMBER,
    },
    {
      words:
        "Great Lakes — Region · 1 of 12 units offline · 1 degraded · 2 with no status yet · 12 sites · 3 down, 1 degraded of 36 devices · centered on 12 located sites",
      color: AMBER,
    },
    {
      words:
        "Northeast — Region · 5 units operational · 1 with no status yet · 6 sites · 18 devices · centered on 6 located sites",
      color: GREEN,
    },
    {
      words:
        "Pacific Northwest — Region · 2 of 3 units offline · 3 sites · 6 down of 9 devices · centered on 3 located sites",
      color: RED,
    },
    {
      words:
        "Southeast — Region · No status yet · 3 sites · 9 devices · centered on 3 located sites",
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

  // A widget as narrow as a phone names the worst, and the rest on hover.
  const summary: Locator = page.getByTestId("network-map-widget-summary");
  if (isPhone(testInfo)) {
    await expect(summary).toHaveText("1 offline");
    await expect(summary).toHaveAttribute("title", "1 offline · 1 degraded");
  } else {
    await expect(summary).toHaveText("1 offline · 1 degraded");
  }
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

/*
 * WHAT THE MAP LIES ON, AND WHAT A MARKER OF THE WIDGET SAYS AND OPENS
 * (#22004).
 */

function siteList(page: Page): Locator {
  return page.getByTestId("site-marker-list");
}

// The widget's hover card. One that is leaving stays on the page as it fades.
function hoverCard(page: Page): Locator {
  return page.locator('[role="tooltip"][data-state="visible"]');
}

// Every row of a card or a list: a site's name, and how it is.
async function sitesIn(card: Locator): Promise<Array<Array<string>>> {
  await expect(card.getByRole("listitem").first()).toBeVisible();

  return await card
    .getByRole("listitem")
    .evaluateAll((rows: Array<Element>): Array<Array<string>> => {
      return rows.map((row: Element): Array<string> => {
        // A site's name is in a <bdi>: it reads in its own direction.
        return Array.from(row.querySelectorAll("span:not([aria-hidden]), bdi"))
          .filter((word: Element): boolean => {
            return word.childElementCount === 0;
          })
          .map((word: Element): string => {
            return word.textContent || "";
          });
      });
    });
}

const CHICAGO_ROWS: Array<Array<string>> = [
  ["Chicago Loop", "Operational"],
  ["Chicago River North", "Operational"],
  ["Chicago West Loop", "No status yet"],
];

// A phone's map is smaller, and Milwaukee, an hour's drive away, is in it too.
const CHICAGO_ROWS_ON_A_PHONE: Array<Array<string>> = [
  ["Chicago Loop", "Operational"],
  ["Chicago River North", "Operational"],
  ["Milwaukee Third Ward", "Operational"],
  ["Chicago West Loop", "No status yet"],
];

function chicagoRows(testInfo: TestInfo): Array<Array<string>> {
  return isPhone(testInfo) ? CHICAGO_ROWS_ON_A_PHONE : CHICAGO_ROWS;
}

// The files of the map's outlines a page asked for, by what they hold.
function recordGeometryFiles(page: Page): Set<string> {
  const files: Set<string> = new Set();
  page.on("request", (request: Request): void => {
    const name: RegExpExecArray | null = GEOMETRY_FILE.exec(request.url());
    if (name) {
      files.add(name[1]!);
    }
  });
  return files;
}

test("near enough, the widget shows the states and the lakes; the world fetches neither", async ({
  page,
}: {
  page: Page;
}) => {
  const files: Set<string> = recordGeometryFiles(page);
  const lakes: Locator = page.getByTestId("site-map-lakes").locator("path");
  const states: Locator = page
    .getByTestId("site-map-subdivisions")
    .locator("path");

  await openBoard(page, "?sites=all");
  await expect(lakes).not.toHaveCount(0);
  await expect(states).toHaveCount(0);
  expect([...files].sort()).toEqual(["WorldCountries", "WorldLakes"]);

  // Stores in a few neighboring states: the same places the page draws.
  await openBoard(page, "?sites=region");
  await expect(states).not.toHaveCount(0);
  expect([...files].sort()).toEqual([
    "WorldCountries",
    "WorldCountriesDetail",
    "WorldLakes",
    "WorldLakesDetail",
    "WorldSubdivisions",
  ]);
});

test("a site's name is 12px wherever the map is drawn", async ({
  page,
}: {
  page: Page;
}) => {
  // The sizes of the names on the screen, whatever the map is scaled by.
  const sizesOf: (map: Locator) => Promise<Array<number>> = async (
    map: Locator,
  ): Promise<Array<number>> => {
    return await map
      .getByTestId("site-map-name")
      .evaluateAll((texts: Array<Element>): Array<number> => {
        const sizes: Array<number> = texts.map((text: Element): number => {
          const matrix: DOMMatrix = (text as SVGTextElement).getScreenCTM()!;
          return (
            Math.round(
              parseFloat(window.getComputedStyle(text).fontSize) *
                matrix.a *
                10,
            ) / 10
          );
        });
        return Array.from(new Set(sizes));
      });
  };

  for (const place of [
    {
      name: "the page",
      open: async (): Promise<void> => {
        await openMap(page);
      },
      map: page.getByTestId("site-geo-map-canvas"),
    },
    {
      name: "the widget",
      open: async (): Promise<void> => {
        await openBoard(page, "?sites=region");
      },
      map: page.getByTestId("network-map-widget-svg"),
    },
    {
      name: "a narrow widget",
      open: async (): Promise<void> => {
        await openBoard(page, "?sites=region&board=small");
      },
      map: page.getByTestId("network-map-widget-svg"),
    },
  ]) {
    await place.open();
    // Once it knows its box: words that load under a map make it smaller.
    await expect
      .poll(
        async (): Promise<Array<number>> => {
          return await sizesOf(place.map);
        },
        { message: `the sizes of the names on ${place.name}` },
      )
      .toEqual([12]);
  }
});

test("under the pointer a marker says how each of its sites is, the worst first", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  test.skip(isPhone(testInfo), "A phone has no pointer to rest on a marker.");

  const rows: Array<Array<string>> = [
    ["Cleveland Flats", "Offline"],
    ["Ann Arbor", "Degraded"],
    ["Akron", "Operational"],
    ["Detroit Midtown", "Operational"],
    ["Toledo", "Operational"],
  ];

  await openBoard(page, "?sites=region&board=small");
  await markerOf(widgetMarkers(page), "Cleveland Flats").hover();
  expect(await sitesIn(hoverCard(page))).toEqual(rows);
  await screenshot(page, "widget-card", testInfo);

  // A site on its own: its name, how it is and what it is.
  await markerOf(widgetMarkers(page), "Grand Rapids").hover();
  await expect(hoverCard(page)).toHaveText("Grand RapidsNo status yetStore");

  // The page's own card, of the same sites.
  await openMap(page, "?sites=region");
  await showAllSites(page);
  await markerOf(pageMarkers(page), "Cleveland Flats").hover();
  expect(
    (await sitesIn(page.getByTestId("site-geo-map-hover-card")))[0],
  ).toEqual(["Cleveland Flats", "Offline"]);
  await screenshot(page, "map-card", testInfo);
});

// The page of a site: its address, and its name over it.
async function expectSiteOpen(
  page: Page,
  site: number,
  name: string,
): Promise<void> {
  await expect(page).toHaveURL(sitePath(site));
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(
    `Network Site - ${name}`,
  );
}

test("a press on a marker of several opens the list of them, and one opens its site", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openBoard(page, "?sites=region");
  const marker: Locator = markerOf(widgetMarkers(page), "Chicago Loop");

  await marker.click();
  expect(await sitesIn(siteList(page))).toEqual(chicagoRows(testInfo));
  // Every site is a link: a new tab opens it as any other does.
  await expect(
    siteList(page).getByRole("link", { name: "Chicago River North" }),
  ).toHaveAttribute("href", sitePath(102));

  await page.keyboard.press("Escape");
  await expect(siteList(page)).toHaveCount(0);
  await expect(marker).toBeFocused();

  // The keyboard's way there.
  await page.keyboard.press("Enter");
  await siteList(page)
    .getByRole("link", { name: "Chicago River North" })
    .press("Enter");
  await expectSiteOpen(page, 102, "Chicago River North");

  // A site on its own opens from its marker.
  await openBoard(page, "?sites=region");
  await markerOf(widgetMarkers(page), "Indianapolis").click();
  await expectSiteOpen(page, 112, "Indianapolis");
});

test("the page opens the same list", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await openMap(page, "?sites=region");
  await showAllSites(page);

  await markerOf(pageMarkers(page), "Chicago Loop").click();
  expect(await sitesIn(siteList(page))).toEqual(chicagoRows(testInfo));
  await screenshot(page, "map-list", testInfo);

  // A store opens where the page opens one: on the devices in it.
  await siteList(page).getByRole("button", { name: "Chicago Loop" }).click();
  await expect(siteList(page)).toHaveCount(0);
  await expect(page).toHaveURL(new RegExp(`[?&]site=${siteId(101)}`));
  await expect
    .poll(async (): Promise<Array<unknown>> => {
      return await page.evaluate((): Array<unknown> => {
        return (window.__networkMapFixture?.posts || [])
          .filter((post: { route: string }): boolean => {
            return post.route === "devices";
          })
          .map((post: { data: Record<string, unknown> }): unknown => {
            return post.data["siteId"];
          });
      });
    })
    .toEqual([siteId(101)]);
});

test("a public dashboard says the same and leads nowhere", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  await page.goto(`${PUBLIC_PATH}?sites=region`);
  const marker: Locator = markerOf(widgetMarkers(page), "Chicago Loop");

  // No side menu and no margins: on a phone its map is the wider one.
  await marker.click();
  expect(await sitesIn(siteList(page))).toEqual(CHICAGO_ROWS);
  await screenshot(page, "public-list", testInfo);
  await siteList(page).getByRole("button", { name: "Close site list" }).click();
  await expect(siteList(page)).toHaveCount(0);

  // A site on its own says how it is where it is pressed, and opens nothing.
  const alone: Locator = markerOf(widgetMarkers(page), "Indianapolis");
  await alone.click();
  await expect(hoverCard(page)).toHaveText("IndianapolisOperationalStore");
  await expect(alone).toHaveRole("img");

  await expect(page).toHaveURL(`${PUBLIC_PATH}?sites=region`);
  await expect(page.locator("a[href*='/dashboard/']")).toHaveCount(0);
  await expectNoSidewaysScroll(page);
});

test("a widget's Live Preview says the same and never leaves the page", async ({
  page,
}: {
  page: Page;
}, testInfo: TestInfo) => {
  test.skip(isPhone(testInfo), "A dashboard is edited on a larger screen.");

  await openBoard(page, "?sites=region");
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  await page.getByRole("button", { name: "Edit widget" }).click();
  const preview: Locator = page.getByTestId("widget-settings-preview");
  const markers: Locator = preview.getByTestId("network-map-widget-marker");
  const address: string = page.url();

  await markerOf(markers, "Chicago Loop").click();
  expect(await sitesIn(siteList(page))).toEqual(CHICAGO_ROWS);
  await expect(siteList(page).getByRole("link")).toHaveCount(0);
  await screenshot(page, "preview-list", testInfo);
  await siteList(page).getByText("Chicago Loop", { exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(siteList(page)).toHaveCount(0);

  await markerOf(markers, "Indianapolis").click();
  await expect(hoverCard(page)).toHaveText("IndianapolisOperationalStore");
  await expect(preview).toBeVisible();
  await expect(page).toHaveURL(address);
});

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
    // Regions beside a site on its own, which the key under the map tells apart.
    await expect(page.getByTestId("site-geo-map-hint")).toContainText(
      dashboardWord(
        look.language,
        "Each marker is one site or a group of sites — click to open it.",
      ),
    );
    await expectNoSidewaysScroll(page);
    expect(await cutMarkers(pageMarkers(page))).toEqual([]);
    await screenshot(page, `map-${look.name}`, testInfo);

    for (const board of ["regular", "small", "smallest"]) {
      await openBoard(page, `?sites=region&board=${board}${look.query}`);
      const legend: Locator = page.getByTestId("site-health-legend");

      // The smallest is all map: what is wrong is said in the line above it.
      await (board === "smallest"
        ? expect(legend).toHaveCount(0)
        : expect(legend).toContainText(
            dashboardWord(look.language, "Degraded"),
          ));
      await expect(
        page.getByTestId("network-map-widget-summary"),
      ).toBeVisible();
      await expectNoSidewaysScroll(page);
      expect(await cutMarkers(widgetMarkers(page))).toEqual([]);
      await screenshot(page, `widget-${board}-${look.name}`, testInfo);
      await markerOf(widgetMarkers(page), "Chicago Loop").click();
      await expect(siteList(page)).toBeVisible();
      await expectNoSidewaysScroll(page);
      await screenshot(page, `list-${board}-${look.name}`, testInfo);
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
