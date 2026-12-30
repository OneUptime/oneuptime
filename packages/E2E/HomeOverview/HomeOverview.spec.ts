import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import {
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_TOTALS,
} from "Common/Types/Dashboard/DashboardHomeOverview";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { expectCardsFit } from "../SuiteHelpers/CardBodyFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";

/*
 * Renders the real dashboard Home (Pages/Home/Layout and Home, with every
 * card they mount) against the offline fixture (Fixture/Fixture.js). Only
 * the data boundary and the signed-in user are synthetic. Every test pins
 * the browser clock to the fixture's NOW and puts up a network fence that
 * aborts anything leaving the fixture server, and fails on an uncaught page
 * error, on a request the fixture does not model and on any request the
 * fence had to abort.
 */

// The fixture server's port: HOME_OVERVIEW_FIXTURE_PORT, as the config and server.js read it.
const PORT: string = process.env["HOME_OVERVIEW_FIXTURE_PORT"] || "4224";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-10-13T12:00:00.000Z");
const HOME: string = `/dashboard/${PROJECT_ID}/home/`;

function uuid(prefix: string, suffix: number): string {
  return `${prefix}-0000-4000-8000-${String(suffix).padStart(12, "0")}`;
}

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/home-overview-ui",
);

interface RecordedRequest {
  modelName: string;
  query?: Record<string, unknown>;
  select?: Record<string, unknown>;
  sort?: Record<string, unknown>;
  limit?: number;
}

// What one of Home's requests for its open work asked for (#12710).
interface HomeOverviewRequest {
  parts: Array<string>;
  totals: Array<string>;
  signals: Array<string>;
}

interface FixtureState {
  now: string;
  scenario: Record<string, unknown>;
  listRequests: Array<RecordedRequest>;
  countRequests: Array<RecordedRequest>;
  apiRequests: Array<{ method: string; url: string }>;
  homeOverviewRequests: Array<HomeOverviewRequest>;
  paletteToggles: number;
  unhandled: Array<Record<string, unknown>>;
}

const pageErrors: Map<Page, Array<string>> = new Map();
const abortedRequests: Map<Page, Array<string>> = new Map();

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

  const hasFixture: boolean = await page
    .evaluate((): boolean => {
      return Boolean(
        (window as unknown as { __homeOverviewFixture?: unknown })
          .__homeOverviewFixture,
      );
    })
    .catch((): boolean => {
      return false;
    });
  if (hasFixture) {
    expect(
      (await fixture(page)).unhandled,
      "requests the fixture does not model",
    ).toEqual([]);
  }
});

/*
 * ---------------------------------------------------------------------------
 * Helpers
 * ---------------------------------------------------------------------------
 */

async function open(page: Page, query: string = ""): Promise<void> {
  // Every fixture date is relative to NOW; timers keep running.
  await page.clock.setFixedTime(NOW);
  await page.goto(`${HOME}${query ? `?${query}` : ""}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });
}

async function openReady(page: Page, query: string = ""): Promise<void> {
  await open(page, query);
  await expect(page.getByTestId("home-health-headline")).toBeVisible({
    timeout: 30000,
  });
  await expect(page.getByTestId("home-overview-stats")).toBeVisible();
}

/*
 * A new project's Home while its quickstart shows (#8897): the question or
 * the steps its goals bring, and nothing else.
 */
async function openQuickstart(page: Page, query: string): Promise<void> {
  await open(page, query);
  await expect(page.getByTestId("home-overview")).toHaveAttribute(
    "data-home-mode",
    "quickstart",
    { timeout: 30000 },
  );
  await expect(
    page
      .getByTestId("getting-started")
      .or(page.getByTestId("welcome-question")),
  ).toBeVisible();
}

async function fixture(page: Page): Promise<FixtureState> {
  return page.evaluate((): FixtureState => {
    return JSON.parse(
      JSON.stringify(
        (window as unknown as { __homeOverviewFixture: FixtureState })
          .__homeOverviewFixture,
      ),
    ) as FixtureState;
  });
}

async function screenshot(
  page: Page,
  name: string,
  options: { fullPage?: boolean } = {},
): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.mouse.move(0, 0);
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: options.fullPage !== false,
    animations: "disabled",
  });
}

function stat(page: Page, key: string): Locator {
  return page.getByTestId(`home-stat-${key}`);
}

// What a cell says in place of a number, before there is anything to count.
function statStatus(page: Page, key: string): Locator {
  return page.getByTestId(`home-stat-${key}-status`);
}

interface StripCell {
  key: string;
  cellTop: number;
  numberTop: number;
  nameTop: number;
  // Beside its number, on a phone, a name of two lines is centred on it.
  nameMiddle: number;
  clipped: boolean;
}

/*
 * Where each cell of the strip draws its number and its name, and whether
 * any of its text is cut off ("...") or reaches past the cell.
 */
async function stripCells(page: Page): Promise<Array<StripCell>> {
  return page
    .locator('[data-testid^="home-stat-"][data-tone]')
    .evaluateAll((tiles: Array<Element>): Array<StripCell> => {
      const top: (element: Element | null) => number = (
        element: Element | null,
      ): number => {
        return Math.round(element?.getBoundingClientRect().top ?? -1);
      };
      const middle: (element: Element | null) => number = (
        element: Element | null,
      ): number => {
        const box: DOMRect | undefined = element?.getBoundingClientRect();
        return box ? Math.round(box.top + box.height / 2) : -1;
      };
      const isClipped: (element: Element | null) => boolean = (
        element: Element | null,
      ): boolean => {
        return Boolean(element && element.scrollWidth > element.clientWidth);
      };

      return tiles.map((tile: Element): StripCell => {
        const key: string = (tile.getAttribute("data-testid") || "")
          .replace("home-stat-", "")
          .replace("-tile", "");
        const cell: Element | null = tile.closest("a");
        const name: Element | null = tile.querySelector(
          `[data-testid="home-stat-${key}-label"]`,
        );

        return {
          key,
          cellTop: top(cell),
          numberTop: top(
            tile.querySelector(`[data-testid="home-stat-${key}"]`),
          ),
          nameTop: top(name),
          nameMiddle: middle(name),
          clipped:
            isClipped(cell) ||
            isClipped(tile) ||
            isClipped(tile.firstElementChild) ||
            isClipped(name),
        };
      });
    });
}

// Where the page is: its path, query and hash.
async function whereIs(
  page: Page,
): Promise<{ pathname: string; search: string; hash: string }> {
  const url: URL = new URL(page.url());

  return { pathname: url.pathname, search: url.search, hash: url.hash };
}

/*
 * The query of the address a link opened, read the way the list reads it:
 * each parameter's value decoded and parsed - but for ?filters=none, which
 * is a word. Nothing, when there is none.
 */
function listStateIn(search: string): Record<string, unknown> | null {
  const params: URLSearchParams = new URLSearchParams(search);
  const names: Array<string> = Array.from(params.keys());

  if (names.length === 0) {
    return null;
  }

  return Object.fromEntries(
    names.map((name: string): [string, unknown] => {
      const value: string = params.get(name) || "null";

      return [name, name === "filters" ? value : JSON.parse(value)];
    }),
  );
}

/*
 * Home is one page with no side menu, and keeps no lists of its own
 * (#6857): each number and each View all opens the list in the product it
 * belongs to, and the addresses of Home's old copies forward there.
 */
interface ProductList {
  stat: string;
  group: string;
  path: string;
  page: string;
  /*
   * What the link says in the address, decoded: the SLOs list's Status and
   * Enabled chips, as that list holds more than Home counted, and for a
   * list that remembers its reader's filters, that it opens whole (#16266).
   */
  state: Record<string, unknown> | null;
}

// Home counted every record, so the list opens with every record.
const WHOLE_LIST: Record<string, unknown> = { filters: "none" };

// The SLOs list's chips that show the SLOs at risk, as its bar reads them.
const SLOS_AT_RISK_STATE: Record<string, unknown> = {
  "slos-table-facets": {
    facetSelections: {
      sloEnabled: ["true"],
      sloStatus: ["At Risk", "Budget Exhausted"],
    },
    facetOperators: { sloEnabled: "is", sloStatus: "is" },
  },
};

const PRODUCT_LISTS: Array<ProductList> = [
  {
    stat: "active-incidents",
    group: "incidents",
    path: `/dashboard/${PROJECT_ID}/incidents/unresolved`,
    page: "UNRESOLVED_INCIDENTS",
    state: WHOLE_LIST,
  },
  {
    stat: "active-alerts",
    group: "alerts",
    path: `/dashboard/${PROJECT_ID}/alerts/unresolved`,
    page: "UNRESOLVED_ALERTS",
    state: WHOLE_LIST,
  },
  {
    stat: "not-operational-monitors",
    group: "monitors",
    path: `/dashboard/${PROJECT_ID}/monitors/inoperational`,
    page: "MONITORS_INOPERATIONAL",
    state: WHOLE_LIST,
  },
  {
    stat: "ongoing-maintenance",
    group: "maintenance",
    path: `/dashboard/${PROJECT_ID}/scheduled-maintenance-events/ongoing`,
    page: "ONGOING_SCHEDULED_MAINTENANCE_EVENTS",
    state: null,
  },
  {
    stat: "slos-needing-attention",
    group: "slos",
    path: `/dashboard/${PROJECT_ID}/slos`,
    page: "SLOS",
    state: SLOS_AT_RISK_STATE,
  },
];

// Home's old lists: the address under Home, and where it goes now.
const OLD_HOME_LISTS: Array<{ old: string; path: string; page: string }> = [
  {
    old: "active-incidents",
    path: `/dashboard/${PROJECT_ID}/incidents/unresolved`,
    page: "UNRESOLVED_INCIDENTS",
  },
  {
    old: "active-incident-episodes",
    path: `/dashboard/${PROJECT_ID}/incidents/episodes/unresolved`,
    page: "UNRESOLVED_INCIDENT_EPISODES",
  },
  {
    old: "active-alerts",
    path: `/dashboard/${PROJECT_ID}/alerts/unresolved`,
    page: "UNRESOLVED_ALERTS",
  },
  {
    old: "active-episodes",
    path: `/dashboard/${PROJECT_ID}/alerts/episodes/unresolved`,
    page: "UNRESOLVED_ALERT_EPISODES",
  },
  {
    old: "monitors-inoperational",
    path: `/dashboard/${PROJECT_ID}/monitors/inoperational`,
    page: "MONITORS_INOPERATIONAL",
  },
  {
    old: "scheduled-maintenance-ongoing",
    path: `/dashboard/${PROJECT_ID}/scheduled-maintenance-events/ongoing`,
    page: "ONGOING_SCHEDULED_MAINTENANCE_EVENTS",
  },
];

async function attentionGroups(page: Page): Promise<Array<string>> {
  return page
    .locator('[data-testid^="home-attention-group-"]')
    .evaluateAll((elements: Array<Element>): Array<string> => {
      // Declared here: this function runs in the page, not in the spec.
      const groupTestId: RegExp = /^home-attention-group-[a-z]+$/;

      return elements
        .map((element: Element): string => {
          return element.getAttribute("data-testid") || "";
        })
        .filter((testId: string): boolean => {
          return groupTestId.test(testId);
        })
        .map((testId: string): string => {
          return testId.replace("home-attention-group-", "");
        });
    });
}

/*
 * ---------------------------------------------------------------------------
 * A busy project
 * ---------------------------------------------------------------------------
 */

test.describe("a busy project", () => {
  test("leads with what the open incidents mean, in red, beside the five numbers", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    await expect(page.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "incidents",
    );
    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "Your users are affected",
    );
    await expect(page.getByTestId("home-health-summary")).toHaveText(
      "Open an incident to see who is responding and to post updates.",
    );
    await expect(page.getByTestId("home-health-updated")).toHaveText(
      "Updated just now",
    );

    await expect(stat(page, "active-incidents")).toHaveText("2");
    await expect(stat(page, "active-alerts")).toHaveText("3");
    // The archived Offline monitor is not counted.
    await expect(stat(page, "not-operational-monitors")).toHaveText("2");
    await expect(stat(page, "ongoing-maintenance")).toHaveText("1");
    // The disabled and the archived SLO are not counted.
    await expect(stat(page, "slos-needing-attention")).toHaveText("2");

    // Each number once in the strip: the words never repeat one (#16257).
    expect(
      (await page.getByTestId("home-project-health").innerText()).match(/\d+/g),
    ).toEqual(["2", "3", "2", "1", "2"]);

    await screenshot(page, "home-busy");
  });

  test("names what is open, most urgent kind first, each row opening its record", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    expect(await attentionGroups(page)).toEqual([
      "incidents",
      "alerts",
      "monitors",
      "slos",
      "maintenance",
    ]);
    // 2 incidents + 3 alerts + 2 monitors + 2 SLOs + 1 maintenance.
    await expect(page.getByTestId("home-attention-filter-all")).toHaveText(
      "All10",
    );

    const incident: Locator = page
      .getByTestId("home-attention-row-incidents")
      .first();
    await expect(incident).toContainText("Checkout API returning 503 errors");
    await expect(incident).toContainText("INC-1042 · SEV-1");
    await expect(incident).toContainText("12 minutes ago");
    await expect(incident).toContainText("Investigating");

    await expect(
      page.getByTestId("home-attention-row-monitors").first(),
    ).toContainText("Checkout API");
    await expect(
      page.getByTestId("home-attention-row-slos").first(),
    ).toContainText("No error budget left");
    await expect(
      page.getByTestId("home-attention-row-maintenance").first(),
    ).toContainText("Ends in 40 minutes");

    await incident.click();
    await expect(page.getByTestId("stub-page")).toHaveText(
      `/dashboard/${PROJECT_ID}/incidents/${uuid("20000000", 1042)}`,
    );
  });

  test("each number opens its product's own list, and Back comes home to one page with no side menu", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    // One page: no side menu, so no menu sections and no Overview link.
    const menuSections: Locator = page.locator("h6");
    await expect(menuSections).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Overview" })).toHaveCount(0);

    for (const list of PRODUCT_LISTS) {
      await stat(page, list.stat).click();

      await expect(page.getByTestId("stub-page")).toHaveAttribute(
        "data-page",
        list.page,
      );

      const where: { pathname: string; search: string; hash: string } =
        await whereIs(page);

      expect({
        pathname: where.pathname,
        state: listStateIn(where.search),
        hash: where.hash,
      }).toEqual({ pathname: list.path, state: list.state, hash: "" });

      await page.goBack();
      await expect(page.getByTestId("home-overview-stats")).toBeVisible();
      expect((await whereIs(page)).pathname).toBe(HOME);
      await expect(menuSections).toHaveCount(0);
    }
  });

  test("each View all in Needs attention opens the same list as its number", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    for (const list of PRODUCT_LISTS) {
      await page
        .getByTestId(`home-attention-group-${list.group}-view-all`)
        .click();

      await expect(page.getByTestId("stub-page")).toHaveAttribute(
        "data-page",
        list.page,
      );

      const where: { pathname: string; search: string; hash: string } =
        await whereIs(page);

      expect({
        pathname: where.pathname,
        state: listStateIn(where.search),
      }).toEqual({ pathname: list.path, state: list.state });

      await page.goBack();
      await expect(page.getByTestId("home-attention-groups")).toBeVisible();
    }
  });

  test("the addresses of Home's old lists forward to the products' own, keeping the query and the hash", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    for (const [index, list] of OLD_HOME_LISTS.entries()) {
      await page.goto(`${HOME}${list.old}?page=2#top`);

      await expect(page.getByTestId("stub-page")).toHaveAttribute(
        "data-page",
        list.page,
        { timeout: 60000 },
      );
      expect(await whereIs(page)).toEqual({
        pathname: list.path,
        search: "?page=2",
        hash: "#top",
      });
      // Home's frame never drew on the way.
      await expect(page.getByTestId("home-overview-stats")).toHaveCount(0);

      if (index === 0) {
        // The old address is replaced: Back skips it, and comes home.
        await page.goBack();
        await expect(page.getByTestId("home-overview-stats")).toBeVisible({
          timeout: 60000,
        });
        expect((await whereIs(page)).pathname).toBe(HOME);
      }
    }
  });

  test("Home without its slash is Home, and an address under Home that never was a page lands on Home", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.clock.setFixedTime(NOW);
    await page.goto(HOME.replace(/\/$/, ""));
    await expect(page.getByTestId("home-overview-stats")).toBeVisible({
      timeout: 60000,
    });
    expect((await whereIs(page)).pathname).toBe(HOME.replace(/\/$/, ""));

    await page.goto(`${HOME}not-a-page`);
    await expect(page.getByTestId("home-overview-stats")).toBeVisible({
      timeout: 60000,
    });
    expect((await whereIs(page)).pathname).toBe(HOME);
    await expect(page.getByTestId("stub-page")).toHaveCount(0);
  });

  test("lists what the project is made of, and what is coming up", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    const resources: Locator = page.getByTestId("home-project-resources");
    await expect(page.getByTestId("home-resource-monitors-count")).toHaveText(
      "11",
    );
    await expect(
      page.getByTestId("home-resource-status-pages-count"),
    ).toHaveText("2");
    await expect(
      page.getByTestId("home-resource-on-call-policies-count"),
    ).toHaveText("3");
    await expect(page.getByTestId("home-resource-slos-count")).toHaveText("4");
    await expect(page.getByTestId("home-resource-services-count")).toHaveText(
      "8",
    );
    await expect(page.getByTestId("home-resource-dashboards-count")).toHaveText(
      "4",
    );
    await expect(page.getByTestId("home-resource-workflows-set-up")).toHaveText(
      "Set up",
    );
    await expect(resources).toBeVisible();

    const upcoming: Locator = page.getByTestId("home-upcoming-row");
    await expect(upcoming).toHaveCount(3);
    await expect(upcoming.nth(0)).toContainText("Kubernetes 1.31 upgrade");
    await expect(upcoming.nth(0)).toContainText("Starts in 2 days");
    await expect(upcoming.nth(1)).toContainText("CDN provider migration");
    await expect(upcoming.nth(2)).toContainText(
      "Payments provider maintenance window",
    );
  });

  test("two columns at 1440px: the open work beside the project's resources", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    const [attention, resources] = (await boxesInOneFrame([
      page.getByTestId("home-needs-attention"),
      page.getByTestId("home-project-resources"),
    ])) as [FrameBox, FrameBox];

    expect(resources.x).toBeGreaterThan(attention.x + attention.width - 1);
    expect(Math.abs(resources.y - attention.y)).toBeLessThan(2);
    // Two thirds and one third.
    expect(attention.width).toBeGreaterThan(resources.width * 1.7);
    await expectNoSidewaysScroll(page);
  });

  test("Explore opens on Essentials and walks the categories", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    const tabs: Locator = page.getByTestId("home-explore-tab");
    await expect(tabs.first()).toHaveAttribute("aria-selected", "true");
    await expect(tabs.first()).toContainText("Essentials");
    await expect(
      page
        .getByTestId("home-explore-panel")
        .getByTestId("home-explore-product"),
    ).toHaveCount(7);

    await tabs.nth(1).click();
    await expect(tabs.nth(1)).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("home-explore-panel")).toContainText("Logs");

    await page.keyboard.press("ArrowRight");
    await expect(tabs.nth(2)).toHaveAttribute("aria-selected", "true");
    await expect(tabs.nth(2)).toBeFocused();
  });
});

/*
 * ---------------------------------------------------------------------------
 * Find and start
 * ---------------------------------------------------------------------------
 */

/*
 * What a card holds lines up with its title (#6956). Explore's strip of
 * categories scrolls sideways on a phone, so it clips what reaches past its
 * edges: it reaches 4px past the card's padding all round and pads that
 * back, so a focused tab's 2px ring shows whole - its top was cut - while
 * the tabs still start under the title. Home's row of cards runs its lists
 * to the cards' edges (HOME_ROW_CARD_BODY_CLASS_NAME), each row padded back.
 */
test.describe("Home's cards line up with their titles", () => {
  test("Explore and the row under the status strip, on a laptop and a phone; a tab's focus ring has room", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    await expectCardsFit(page, [
      page.getByTestId("home-explore-products"),
      page.getByTestId("home-needs-attention"),
    ]);

    for (const size of [
      { width: 1280, height: 900 },
      { width: 390, height: 844 },
    ]) {
      await page.setViewportSize(size);

      // The room the strip leaves around its first tab, inside what it clips.
      const room: { top: number; bottom: number; start: number } = await page
        .getByRole("tablist", { name: "Product categories" })
        .evaluate(
          (list: Element): { top: number; bottom: number; start: number } => {
            const strip: DOMRect = list.getBoundingClientRect();
            const tab: DOMRect = list
              .querySelector('[role="tab"]')!
              .getBoundingClientRect();

            return {
              top: tab.top - strip.top,
              bottom: strip.bottom - tab.bottom,
              start: tab.left - strip.left,
            };
          },
        );

      // focus-visible:ring-2: two pixels on every side of a tab.
      expect(room.top).toBeGreaterThanOrEqual(2);
      expect(room.bottom).toBeGreaterThanOrEqual(2);
      expect(room.start).toBeGreaterThanOrEqual(2);
    }
  });
});

test.describe("search and the create actions", () => {
  test("the search box opens the command palette, by mouse and by keyboard", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    await page.getByTestId("home-search").click();
    expect((await fixture(page)).paletteToggles).toBe(1);

    await page.getByTestId("home-search").focus();
    await page.keyboard.press("Enter");
    expect((await fixture(page)).paletteToggles).toBe(2);
  });

  test("Declare Incident is one click, the rest one Create menu", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    await expect(
      page.getByTestId("home-quick-action-declare-incident"),
    ).toBeVisible();

    await page.getByRole("button", { name: "Create" }).click();
    const items: Locator = page.getByRole("menuitem");
    await expect(items).toHaveText([
      "Create Monitor",
      "Schedule Maintenance",
      "Create Announcement",
    ]);

    await items.first().click();
    await expect(page.getByTestId("stub-page")).toHaveText(
      `/dashboard/${PROJECT_ID}/monitors/create`,
    );
  });

  test("a viewer gets search and no create actions", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "role=viewer");

    await expect(page.getByTestId("home-search")).toBeVisible();
    await expect(page.getByTestId("home-quick-actions")).toHaveCount(0);
  });
});

/*
 * ---------------------------------------------------------------------------
 * The other verdicts
 * ---------------------------------------------------------------------------
 */

test.describe("the verdicts", () => {
  test("healthy: all systems operational, and nothing needs your attention", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=healthy");

    await expect(page.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "operational",
    );
    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "All systems operational",
    );
    await expect(page.getByTestId("home-health-summary")).toHaveText(
      "11 monitors are operational, and there are no open incidents or alerts.",
    );
    await expect(page.getByTestId("home-attention-empty")).toHaveAttribute(
      "data-state",
      "all-clear",
    );
    await expect(page.getByTestId("home-upcoming-row")).toHaveCount(1);

    await screenshot(page, "home-healthy");
  });

  test("healthy: with no SLO at risk, the SLO number opens the whole SLOs list", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=healthy");

    await expect(stat(page, "slos-needing-attention")).toHaveText("0");

    await stat(page, "slos-needing-attention").click();

    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "SLOS",
    );
    expect(await whereIs(page)).toEqual({
      pathname: `/dashboard/${PROJECT_ID}/slos`,
      search: "",
      hash: "",
    });
  });

  test("needs attention: alerts, a degraded monitor and an SLO at risk", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=attention");

    await expect(page.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "needs-attention",
    );
    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "Something needs attention",
    );
    expect(await attentionGroups(page)).toEqual(["alerts", "monitors", "slos"]);
  });

  test("maintenance in progress, and nothing wrong", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=maintenance");

    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "Maintenance is in progress",
    );
    expect(await attentionGroups(page)).toEqual(["maintenance"]);
  });

  test("a new project: Home is its quickstart, and nothing else", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new");

    await expect(page.getByTestId("getting-started")).toBeVisible();
    for (const testId of [
      "home-command-bar",
      "home-project-health",
      "home-overview-stats",
      "home-needs-attention",
      "home-project-resources",
      "home-upcoming-maintenance",
      "home-explore-products",
    ]) {
      await expect(page.getByTestId(testId)).toHaveCount(0);
    }
    await expectNoSidewaysScroll(page);

    await screenshot(page, "home-new-project");
  });

  test("a new project whose quickstart is hidden: nothing monitored yet, the line to show it again, everything to set up", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=new&welcome=hidden");

    await expect(page.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "not-set-up",
    );
    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "Nothing is being monitored yet",
    );
    await expect(statStatus(page, "not-operational-monitors")).toHaveText(
      "No monitors yet",
    );
    await expect(page.getByTestId("welcome-checklist-hidden")).toBeVisible();
    await expect(page.getByTestId("home-attention-empty")).toHaveAttribute(
      "data-state",
      "nothing-monitored",
    );
    for (const key of [
      "monitors",
      "status-pages",
      "on-call-policies",
      "slos",
      "services",
      "dashboards",
      "workflows",
    ]) {
      await expect(
        page.getByTestId(`home-resource-${key}-set-up`),
      ).toBeVisible();
    }
    // Nothing is scheduled: no maintenance card at all.
    await expect(page.getByTestId("home-upcoming-maintenance")).toHaveCount(0);

    const [health, line] = (await boxesInOneFrame([
      page.getByTestId("home-project-health"),
      page.getByTestId("welcome-checklist-hidden"),
    ])) as [FrameBox, FrameBox];
    expect(line.y).toBeGreaterThan(health.y);

    await screenshot(page, "home-new-project-hidden");
  });

  test("more open than a group shows: five rows and View all with the total", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=many");

    await expect(stat(page, "active-incidents")).toHaveText("9");
    await expect(page.getByTestId("home-attention-row-incidents")).toHaveCount(
      5,
    );
    await expect(
      page.getByTestId("home-attention-group-incidents-view-all"),
    ).toHaveText("View all 9");
  });
});

/*
 * ---------------------------------------------------------------------------
 * A newcomer's first steps
 * ---------------------------------------------------------------------------
 *
 * The first thing someone new asks of a monitoring product: when it breaks,
 * will I be told? The checklist's on-call step answers it - an incident or
 * alert nobody owns is emailed to the Project Owners until a policy pages
 * someone - on a phone as on a desktop, and in the reader's language.
 */

// The four steps a project that skipped the question gets, in How OneUptime works' order.
const NEWCOMER_STEPS: Array<string> = [
  "monitor",
  "on_call",
  "status_page",
  "team",
];

const ON_CALL_STEP_TITLE: string = "Set up an on-call policy";

const ON_CALL_STEP_SENTENCE: string =
  "Page the right person when an incident or alert opens. Done when a test page is acknowledged. Until then, the Project Owners get an email.";

async function checklistSteps(page: Page): Promise<Array<string>> {
  return page
    .getByTestId("getting-started")
    .locator('[data-testid^="getting-started-task-"][data-done]')
    .evaluateAll((elements: Array<Element>): Array<string> => {
      return elements.map((element: Element): string => {
        return (element.getAttribute("data-testid") || "").replace(
          "getting-started-task-",
          "",
        );
      });
    });
}

test.describe("a newcomer's first steps", () => {
  for (const width of [1280, 390]) {
    test(`at ${width}px: four steps, and the on-call step says who is told until there is a policy`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({
        width: width,
        height: width === 390 ? 844 : 900,
      });
      await openQuickstart(page, "scenario=new");

      await expect(page.getByTestId("getting-started")).toBeVisible();
      expect(await checklistSteps(page)).toEqual(NEWCOMER_STEPS);

      const onCall: Locator = page.getByTestId("getting-started-task-on_call");

      await expect(onCall).toContainText(ON_CALL_STEP_TITLE);
      await expect(onCall).toContainText(ON_CALL_STEP_SENTENCE);

      // The sentence is drawn whole: nothing in the tile is cut off.
      const clipped: boolean = await onCall.evaluate(
        (tile: Element): boolean => {
          return Array.from(tile.querySelectorAll("span")).some(
            (span: Element): boolean => {
              return span.scrollWidth > span.clientWidth + 1;
            },
          );
        },
      );
      expect(clipped).toBe(false);

      await expectNoSidewaysScroll(page);

      if (width === 390) {
        // One column: every step's tile starts at the same left edge.
        const lefts: Array<number> = await page
          .getByTestId("getting-started")
          .locator('[data-testid^="getting-started-task-"][data-done]')
          .evaluateAll((elements: Array<Element>): Array<number> => {
            return elements.map((element: Element): number => {
              return Math.round(element.getBoundingClientRect().left);
            });
          });

        expect(new Set(lefts).size).toBe(1);
      }

      await screenshot(page, `home-newcomer-${width}`);
    });
  }

  test("German: the on-call step says who is told in German", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new&lang=de");

    const onCall: Locator = page.getByTestId("getting-started-task-on_call");

    await expect(onCall).toContainText("Bereitschaftsrichtlinie einrichten");
    await expect(onCall).toContainText(
      "Bis dahin erhalten die Projektinhaber eine E-Mail.",
    );
    await expect(onCall).not.toContainText(ON_CALL_STEP_SENTENCE);

    await screenshot(page, "home-newcomer-de");
  });

  test("dark: the checklist's tiles keep their text readable", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new&theme=dark");

    const onCall: Locator = page.getByTestId("getting-started-task-on_call");

    await expect(onCall).toContainText(ON_CALL_STEP_SENTENCE);

    const colors: { text: string; surface: string } = await page
      .getByTestId("getting-started")
      .evaluate((card: Element): { text: string; surface: string } => {
        const sentence: Element = card.querySelector(
          '[data-testid="getting-started-task-on_call-description"]',
        )!;

        return {
          text: getComputedStyle(sentence).color,
          surface: getComputedStyle(card).backgroundColor,
        };
      });

    // Light text on a dark tile, never the light theme's grey on white.
    expect(colors.text).not.toBe(colors.surface);
    expect(colors.surface).not.toBe("rgb(255, 255, 255)");

    await screenshot(page, "home-newcomer-dark");
  });
});

/*
 * ---------------------------------------------------------------------------
 * What do you want to do first? (issue #6803)
 * ---------------------------------------------------------------------------
 *
 * A new project's owner is asked once what they came to do; the checklist
 * that follows holds those goals' steps, ticks on outcomes, marks the next
 * one, says what the plan cannot do before the click, and hides for this
 * person alone. The fixture builds every answer with the real rules.
 */

async function welcomeRequests(
  page: Page,
): Promise<Array<{ method: string; path: string; data: unknown }>> {
  return page.evaluate(
    (): Array<{ method: string; path: string; data: unknown }> => {
      return JSON.parse(
        JSON.stringify(
          (
            window as unknown as {
              __homeOverviewFixture: {
                welcomeRequests: Array<{
                  method: string;
                  path: string;
                  data: unknown;
                }>;
              };
            }
          ).__homeOverviewFixture.welcomeRequests,
        ),
      );
    },
  );
}

test.describe("what do you want to do first?", () => {
  for (const width of [1280, 390]) {
    test(`at ${width}px: the question first, then the checklist its goals bring`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({
        width: width,
        height: width === 390 ? 844 : 900,
      });
      await openQuickstart(page, "scenario=new&welcome=ask");

      const question: Locator = page.getByTestId("welcome-question");

      await expect(question).toBeVisible();
      await expect(question).toContainText("What do you want to do first?");
      // Six goals as cards; "Just looking around" is the way out under them.
      await expect(question.getByRole("checkbox")).toHaveCount(6);
      await expect(
        page.getByTestId("welcome-question-just-looking"),
      ).toHaveText("Just looking around");
      await expect(page.getByTestId("getting-started")).toHaveCount(0);
      await expect(
        page.getByTestId("welcome-question-continue"),
      ).toBeDisabled();
      // The question is the whole of Home: no headline, no zeros.
      await expect(page.getByTestId("home-project-health")).toHaveCount(0);
      await expectNoSidewaysScroll(page);

      await screenshot(page, `home-welcome-question-${width}`);

      await page
        .getByTestId("welcome-goal-uptime")
        .getByRole("checkbox")
        .check();
      await page
        .getByTestId("welcome-goal-status_page")
        .getByRole("checkbox")
        .check();
      // What the goals bring, before they are sent.
      await expect(page.getByTestId("welcome-question-plan-steps")).toHaveText(
        "3 steps to set up",
      );
      await expect(page.getByTestId("welcome-goal-uptime")).toHaveAttribute(
        "data-chosen",
        "true",
      );
      await expect(page.getByTestId("welcome-question-continue")).toBeEnabled();

      await screenshot(page, `home-welcome-picked-${width}`);

      await page.getByTestId("welcome-question-continue").click();

      await expect(page.getByTestId("getting-started")).toBeVisible();
      expect(await checklistSteps(page)).toEqual([
        "monitor",
        "on_call",
        "status_page",
      ]);
      await expect(page.getByTestId("getting-started-next")).toHaveCount(1);
      await expect(
        page.getByTestId("getting-started-task-monitor"),
      ).toHaveAttribute("data-next", "true");
      await expect(
        page.getByTestId("welcome-checklist-goal-uptime"),
      ).toContainText("Know when my website or API is down");

      const goals: Array<{ method: string; path: string; data: unknown }> = (
        await welcomeRequests(page)
      ).filter((request: { path: string }): boolean => {
        return request.path.endsWith("/goals");
      });

      expect(goals).toEqual([
        {
          method: "POST",
          path: "/api/welcome-checklist/goals",
          data: { goals: ["uptime", "status_page"] },
        },
      ]);
      await expectNoSidewaysScroll(page);

      await screenshot(page, `home-welcome-goals-${width}`);
    });
  }

  test("Just looking around goes straight to the rest of Home, Show it brings its step back, and Change asks again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new&welcome=ask");

    await page.getByTestId("welcome-question-just-looking").click();

    await expect(page.getByTestId("home-overview")).toHaveAttribute(
      "data-home-mode",
      "overview",
    );
    await expect(page.getByTestId("welcome-checklist-hidden")).toBeVisible();
    await expect(page.getByTestId("home-health-headline")).toBeVisible();
    expect(
      (await welcomeRequests(page)).filter(
        (request: { method: string }): boolean => {
          return request.method === "POST";
        },
      ),
    ).toEqual([
      {
        method: "POST",
        path: "/api/welcome-checklist/goals",
        data: { goals: ["explore"] },
      },
      { method: "POST", path: "/api/welcome-checklist/hide", data: {} },
    ]);

    await screenshot(page, "home-welcome-just-looking");

    await page.getByTestId("welcome-checklist-show").click();

    await expect(page.getByTestId("getting-started")).toBeVisible();
    expect(await checklistSteps(page)).toEqual(["monitor"]);

    await page.getByTestId("welcome-checklist-change-goals").click();

    await expect(page.getByTestId("welcome-question")).toBeVisible();
    await expect(page.getByTestId("welcome-question-continue")).toHaveText(
      "Save",
    );
    await page.getByTestId("welcome-question-cancel").click();
    await expect(page.getByTestId("getting-started")).toBeVisible();
  });

  test("a step ticks on its outcome, and the next one is marked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new&welcome=half");

    const monitor: Locator = page.getByTestId("getting-started-task-monitor");

    await expect(monitor).toHaveAttribute("data-done", "true");
    await expect(monitor).toContainText("Done");
    await expect(
      page.getByTestId("getting-started-task-on_call"),
    ).toHaveAttribute("data-next", "true");

    await screenshot(page, "home-welcome-half");
  });

  test("under the steps, one line opens How OneUptime works: its four steps, told once", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new&welcome=half");

    const line: Locator = page.getByTestId("getting-started-how-it-works");

    await expect(line).toBeVisible();
    await expect(line).toHaveAttribute("aria-haspopup", "dialog");
    await expect(line).toContainText("How OneUptime works");
    await expect(line).toContainText(
      "Everything OneUptime does, and how it fits together.",
    );
    // The card tells no story of its own.
    await expect(
      page.getByTestId("getting-started").getByTestId("how-oneuptime-works"),
    ).toHaveCount(0);

    /*
     * In line with the steps: its icon where theirs is, as wide. Read in one
     * frame, as the card settles (E2EBoxesInOneFrame).
     */
    const [lineIcon, stepIcon] = await boxesInOneFrame([
      line.locator("span").first(),
      page.getByTestId("getting-started-task-on_call").locator("span").first(),
    ]);
    expect(Math.round(lineIcon!.x)).toBe(Math.round(stepIcon!.x));
    expect(Math.round(lineIcon!.width)).toBe(Math.round(stepIcon!.width));

    await line.click();

    const dialog: Locator = page.getByTestId("how-oneuptime-works-dialog");
    await expect(dialog).toBeVisible();
    await expect(dialog.getByTestId("how-oneuptime-works-loop")).toBeVisible();
    await expect(
      dialog.locator('[data-testid^="how-oneuptime-works-step-"]'),
    ).toHaveCount(4);

    await screenshot(page, "home-welcome-how-it-works");

    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    // Back where it was opened: still the quickstart.
    await expect(page.getByTestId("home-overview")).toHaveAttribute(
      "data-home-mode",
      "quickstart",
    );
    await expect(line).toBeVisible();
  });

  test("on the Free plan, the team step says it needs Growth before the click", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new&plan=free");

    await expect(
      page.getByTestId("getting-started-task-team-needs-plan"),
    ).toHaveText("Needs the Growth plan");
    await expect(page.getByTestId("getting-started-task-team")).toContainText(
      "The Free plan has one person.",
    );

    await screenshot(page, "home-welcome-free-plan");
  });

  test("Hide is this person's own: a line stays, with Show it and How OneUptime works", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new");

    await page.getByTestId("getting-started-dismiss").click();

    await expect(page.getByTestId("getting-started")).toHaveCount(0);
    await expect(page.getByTestId("welcome-checklist-hidden")).toContainText(
      "You hid the Welcome checklist.",
    );
    // Hidden: the rest of Home is back.
    await expect(page.getByTestId("home-health-headline")).toBeVisible();

    await screenshot(page, "home-welcome-hidden");

    // How OneUptime works opens its dialog, the one Help and Search open.
    await page.getByTestId("welcome-checklist-how-it-works").click();
    await expect(page.getByTestId("how-oneuptime-works-dialog")).toBeVisible();
    await expect(page.getByTestId("how-oneuptime-works-loop")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("how-oneuptime-works-dialog")).toHaveCount(0);

    await page.getByTestId("welcome-checklist-show").click();
    await expect(page.getByTestId("getting-started")).toBeVisible();

    expect(
      (await welcomeRequests(page)).map(
        (request: { method: string; path: string }): string => {
          return `${request.method} ${request.path}`;
        },
      ),
    ).toEqual([
      "GET /api/welcome-checklist",
      "POST /api/welcome-checklist/hide",
      "POST /api/welcome-checklist/show",
    ]);
  });

  test("an invited member sees no checklist and no question", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=new&role=viewer&welcome=ask");

    await expect(page.getByTestId("welcome-question")).toHaveCount(0);
    await expect(page.getByTestId("getting-started")).toHaveCount(0);
  });

  test("German and dark: the question in German, readable on a dark card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(page, "scenario=new&welcome=ask&lang=de&theme=dark");

    const question: Locator = page.getByTestId("welcome-question");

    await expect(question).toContainText("Was möchten Sie zuerst tun?");
    await expect(question).toContainText(
      "Wissen, wenn meine Website oder API ausfällt",
    );
    await expect(question).not.toContainText("What do you want to do first?");
    await expectNoSidewaysScroll(page);

    await screenshot(page, "home-welcome-question-de-dark");

    // The steps beside the goals, in German, on the dark card (#10276).
    await page
      .getByTestId("welcome-goal-on_call")
      .getByRole("checkbox")
      .check();
    const panel: Locator = page.getByTestId("welcome-question-steps");
    await expect(panel).toContainText("Ihre ersten Schritte");
    await expect(
      panel.getByTestId("welcome-question-step-on_call"),
    ).toBeVisible();
    await expect(panel).not.toContainText("Your first steps");
    await expectNoSidewaysScroll(page);

    await screenshot(page, "home-welcome-picked-de-dark");
  });

  /*
   * A WIDE SCREEN (#10276): the question, then the checklist, sat in the left
   * half of a 2,560-pixel screen with nothing beside them. Home centres the
   * page while its quickstart is all of it, its title over the card; beside
   * the goals the steps they bring are listed as they are picked, and the
   * checklist puts how far the person is and the goals beside its steps.
   */
  test("at 2560px: centred under its title, the steps beside the goals as they are picked, then beside the checklist", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 2560, height: 1200 });
    await openQuickstart(page, "scenario=new&welcome=ask");

    const question: Locator = page.getByTestId("welcome-question");
    const panel: Locator = page.getByTestId("welcome-question-steps");

    await expect(question).toBeVisible();
    await expect(panel).toBeVisible();
    await expect(
      panel.getByTestId("welcome-question-steps-nothing-picked"),
    ).toBeVisible();

    const [card, title, cards, aside] = await boxesInOneFrame([
      page.locator("section").filter({ has: question }).first(),
      page.getByRole("heading", { level: 1 }),
      page.getByTestId("welcome-goal-cards"),
      panel,
    ]);
    const left: number = card!.x;
    const right: number = 2560 - (card!.x + card!.width);

    // Centred, within the scrollbar's width, its title over it.
    expect(Math.abs(left - right)).toBeLessThan(24);
    expect(Math.abs(title!.x - card!.x)).toBeLessThan(2);
    // The panel beside the goals, from their top.
    expect(aside!.x).toBeGreaterThan(cards!.x + cards!.width - 1);
    expect(Math.abs(aside!.y - cards!.y)).toBeLessThan(2);

    await page.getByTestId("welcome-goal-uptime").getByRole("checkbox").check();
    await page
      .getByTestId("welcome-goal-on_call")
      .getByRole("checkbox")
      .check();

    await expect(
      panel.getByTestId("welcome-question-steps-nothing-picked"),
    ).toHaveCount(0);
    await expect(
      panel.locator('[data-testid^="welcome-question-step-"]'),
    ).toHaveCount(3);
    await expect(
      panel.getByTestId("welcome-question-step-monitor"),
    ).toContainText("Create your first monitor");
    await expect(
      panel.getByTestId("welcome-question-step-monitor"),
    ).toContainText("About 3 minutes");
    await expect(page.getByTestId("welcome-question-plan-steps")).toHaveText(
      "3 steps to set up",
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, "home-welcome-picked-2560");

    await page.getByTestId("welcome-question-continue").click();
    await expect(page.getByTestId("getting-started")).toBeVisible();

    const [checklist, steps, summary, howItWorks] = await boxesInOneFrame([
      page.getByTestId("getting-started"),
      page.getByTestId("getting-started-steps"),
      page.getByTestId("getting-started-summary"),
      page.getByTestId("getting-started-how-it-works"),
    ]);

    expect(
      Math.abs(checklist!.x - (2560 - (checklist!.x + checklist!.width))),
    ).toBeLessThan(24);
    // How far and the goals beside the steps, from their top.
    expect(summary!.x).toBeGreaterThan(steps!.x + steps!.width - 1);
    expect(Math.abs(summary!.y - steps!.y)).toBeLessThan(2);
    // How OneUptime works under both.
    expect(howItWorks!.y).toBeGreaterThan(steps!.y + steps!.height - 1);
    await expect(
      page
        .getByTestId("getting-started-summary")
        .getByTestId("welcome-checklist-change-goals"),
    ).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "home-welcome-goals-2560");
  });

  test("at 390px: the goals, then the line beside Continue; the checklist's progress and goals over its steps", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openQuickstart(page, "scenario=new&welcome=ask&theme=dark");

    // No room beside the goals on a phone: the line beside Continue says it.
    await expect(page.getByTestId("welcome-question-steps")).toBeHidden();
    await page.getByTestId("welcome-goal-uptime").getByRole("checkbox").check();
    await expect(page.getByTestId("welcome-question-plan-steps")).toHaveText(
      "2 steps to set up",
    );
    await page.getByTestId("welcome-question-continue").click();
    await expect(page.getByTestId("getting-started")).toBeVisible();

    const [summary, steps, howItWorks] = await boxesInOneFrame([
      page.getByTestId("getting-started-summary"),
      page.getByTestId("getting-started-steps"),
      page.getByTestId("getting-started-how-it-works"),
    ]);

    expect(summary!.y + summary!.height).toBeLessThanOrEqual(steps!.y + 1);
    expect(howItWorks!.y).toBeGreaterThan(steps!.y + steps!.height - 1);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "home-welcome-goals-390-dark");
  });
});

/*
 * ---------------------------------------------------------------------------
 * Once a step's record exists, and once the first steps are done
 * (#6938, #7986, #9442)
 * ---------------------------------------------------------------------------
 */

// The rows of what else to set up, by the key each is drawn under.
async function moreRows(page: Page): Promise<Array<string>> {
  return page
    .getByTestId("welcome-more")
    .locator('[data-testid^="getting-started-task-"][data-done]')
    .evaluateAll((elements: Array<Element>): Array<string> => {
      return elements.map((element: Element): string => {
        return (element.getAttribute("data-testid") || "").replace(
          "getting-started-task-",
          "",
        );
      });
    });
}

/*
 * Whether each row of what else to set up keeps its chevron beside its
 * words - never on a line of its own under them, pointing at nothing - and
 * whether anything in the card is cut off.
 */
async function moreCardShape(
  page: Page,
): Promise<{ besideWords: Array<boolean>; clipped: boolean }> {
  return page
    .getByTestId("welcome-more")
    .evaluate(
      (card: Element): { besideWords: Array<boolean>; clipped: boolean } => {
        const rows: Array<Element> = Array.from(
          card.querySelectorAll(
            '[data-testid^="getting-started-task-"][data-done]',
          ),
        );

        return {
          besideWords: rows.map((row: Element): boolean => {
            const words: DOMRect = row
              .querySelector('[data-testid$="-description"]')!
              .getBoundingClientRect();
            // The row's last icon: the chevron it ends on.
            const icons: NodeListOf<Element> = row.querySelectorAll("svg");
            const chevron: DOMRect =
              icons[icons.length - 1]!.getBoundingClientRect();
            const isRightToLeft: boolean =
              getComputedStyle(row).direction === "rtl";

            return (
              chevron.top < words.bottom &&
              (isRightToLeft
                ? chevron.right <= words.left + 1
                : chevron.left >= words.right - 1)
            );
          }),
          clipped: Array.from(card.querySelectorAll("span")).some(
            (span: Element): boolean => {
              return span.scrollWidth > span.clientWidth + 1;
            },
          ),
        };
      },
    );
}

test.describe("what else to set up, once the first steps are done", () => {
  test("at 1280px: the phone first, then the status page with what it is missing, then the team; each opens its page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openReady(page, "scenario=healthy&welcome=more");

    const card: Locator = page.getByTestId("welcome-more");

    await expect(card).toBeVisible();
    await expect(card).toContainText("More to set up");
    await expect(card).toContainText(
      "Your first steps are done. Set up more whenever you like: each one ticks itself off once it works.",
    );
    expect(await moreRows(page)).toEqual([
      "paged_by_phone",
      "status_page",
      "team",
    ]);
    await expect(
      page.getByTestId("getting-started-task-paged_by_phone"),
    ).toContainText("Get paged by SMS or phone call");
    await expect(
      page.getByTestId("getting-started-task-status_page-gap"),
    ).toHaveText("Status page Acme Commerce status shows no monitors yet.");
    await expect(page.getByTestId("getting-started-task-team-gap")).toHaveText(
      "An invitation to this project hasn't been accepted yet.",
    );

    // A card among Home's others, never the whole of Home.
    await expect(page.getByTestId("home-overview")).toHaveAttribute(
      "data-home-mode",
      "overview",
    );
    await expect(page.getByTestId("home-command-bar")).toBeVisible();
    await expect(page.getByTestId("getting-started")).toHaveCount(0);

    // Offers, not a path: nothing marked next, no line between them.
    await expect(card.getByTestId("getting-started-next")).toHaveCount(0);
    await expect(
      card.locator('[data-testid^="getting-started-path-"]'),
    ).toHaveCount(0);
    expect(await moreCardShape(page)).toEqual({
      besideWords: [true, true, true],
      clipped: false,
    });

    await card.scrollIntoViewIfNeeded();
    await screenshot(page, "home-welcome-more-1280", { fullPage: false });

    // The phone opens the on-call guided setup, saying it came from Home.
    await page.getByTestId("getting-started-task-paged_by_phone").click();
    await expect(page.getByTestId("stub-page")).toHaveText(
      `/dashboard/${PROJECT_ID}/on-call-duty/setup`,
    );
    expect(new URL(page.url()).searchParams.get("from")).toBe("home");

    // The status page's break opens where a monitor is added: its Monitors.
    await page.goBack();
    await page.getByTestId("getting-started-task-status_page").click();
    await expect(page.getByTestId("stub-page")).toHaveText(
      `/dashboard/${PROJECT_ID}/status-pages/50000000-0000-4000-8000-000000000001/resources`,
    );
  });

  test("at 390px: one column, each chevron beside its words; Hide leaves no line behind", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page, "scenario=healthy&welcome=more");

    const card: Locator = page.getByTestId("welcome-more");
    const lefts: Array<number> = await card
      .locator('[data-testid^="getting-started-task-"][data-done]')
      .evaluateAll((elements: Array<Element>): Array<number> => {
        return elements.map((element: Element): number => {
          return Math.round(element.getBoundingClientRect().left);
        });
      });

    expect(new Set(lefts).size).toBe(1);
    expect(await moreCardShape(page)).toEqual({
      besideWords: [true, true, true],
      clipped: false,
    });
    await expectNoSidewaysScroll(page);

    await card.scrollIntoViewIfNeeded();
    await screenshot(page, "home-welcome-more-390", { fullPage: false });

    await page.getByTestId("welcome-more-hide").click();

    await expect(card).toHaveCount(0);
    await expect(page.getByTestId("welcome-checklist-hidden")).toHaveCount(0);
    await expect(page.getByTestId("home-explore-products")).toBeVisible();
  });

  test("dark: the card and its breaks stay readable on a dark surface", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=healthy&welcome=more&theme=dark");

    const colors: { gap: string; title: string; surface: string } = await page
      .getByTestId("welcome-more")
      .evaluate(
        (card: Element): { gap: string; title: string; surface: string } => {
          return {
            gap: getComputedStyle(
              card.querySelector(
                '[data-testid="getting-started-task-status_page-gap"]',
              )!,
            ).color,
            title: getComputedStyle(card.querySelector("h2")!).color,
            surface: getComputedStyle(card).backgroundColor,
          };
        },
      );

    expect(colors.surface).not.toBe("rgb(255, 255, 255)");
    expect(colors.gap).not.toBe(colors.surface);
    expect(colors.title).not.toBe(colors.surface);

    await page.getByTestId("welcome-more").scrollIntoViewIfNeeded();
    await screenshot(page, "home-welcome-more-dark", { fullPage: false });
  });

  for (const { name, code, title, direction } of [
    {
      name: "German",
      code: "de",
      title: "Was Sie noch einrichten können",
      direction: "ltr",
    },
    {
      name: "Persian",
      code: "fa",
      title: "موارد دیگر برای راه‌اندازی",
      direction: "rtl",
    },
  ]) {
    test(`in ${name}, on a phone and a laptop: the card in the reader's language, whole`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await openReady(page, `scenario=healthy&welcome=more&lang=${code}`);

      const card: Locator = page.getByTestId("welcome-more");

      await expect(card).toContainText(title);
      await expect(page.locator("html")).toHaveAttribute("dir", direction);
      await expect(card).not.toContainText("More to set up");
      await expect(card).not.toContainText("Get paged by SMS or phone call");

      for (const width of [390, 1280]) {
        await page.setViewportSize({
          width: width,
          height: width === 390 ? 844 : 900,
        });

        expect({ width, shape: await moreCardShape(page) }).toEqual({
          width,
          shape: { besideWords: [true, true, true], clipped: false },
        });
        await expectNoSidewaysScroll(page);

        await card.scrollIntoViewIfNeeded();
        await screenshot(page, `home-welcome-more-${code}-${width}`, {
          fullPage: false,
        });
      }
    });
  }
});

test.describe("a step whose record exists but does not work yet", () => {
  test("on a laptop and a phone: each says what it is missing, the next one's button its fix, and the ticked on-call step keeps the phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openQuickstart(page, "scenario=healthy&welcome=gaps");

    await expect(
      page.getByTestId("getting-started-task-status_page-gap"),
    ).toHaveText("Status page Acme Commerce status shows no monitors yet.");
    await expect(page.getByTestId("getting-started-task-team-gap")).toHaveText(
      "An invitation to this project hasn't been accepted yet.",
    );
    // Where the step's time was: what is left is the one fix.
    await expect(
      page.getByTestId("getting-started-task-status_page-minutes"),
    ).toHaveCount(0);
    await expect(page.getByTestId("getting-started-start")).toHaveText(
      "Add Monitors",
    );

    const phone: Locator = page
      .getByTestId("getting-started-task-on_call-footer")
      .getByTestId("welcome-paged-by-phone");

    await expect(phone).toHaveText("Get paged by SMS or phone call");
    await expect(phone).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/on-call-duty/setup?from=home`,
    );

    for (const width of [1280, 390]) {
      await page.setViewportSize({
        width: width,
        height: width === 390 ? 844 : 900,
      });
      await expectNoSidewaysScroll(page);
      await screenshot(page, `home-welcome-gaps-${width}`);
    }

    // The phone, under the ticked step, opens the setup from Home.
    await phone.click();
    await expect(page.getByTestId("stub-page")).toHaveText(
      `/dashboard/${PROJECT_ID}/on-call-duty/setup`,
    );
    expect(new URL(page.url()).searchParams.get("from")).toBe("home");
  });

  test("dark and Persian: the breaks read right to left, on a dark card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openQuickstart(
      page,
      "scenario=healthy&welcome=gaps&theme=dark&lang=fa",
    );

    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(page.getByTestId("getting-started-task-team-gap")).toHaveText(
      "یک دعوت به این پروژه هنوز پذیرفته نشده است.",
    );

    await screenshot(page, "home-welcome-gaps-fa-dark");
  });
});

/*
 * ---------------------------------------------------------------------------
 * An invited member's first steps (#6807)
 * ---------------------------------------------------------------------------
 */

test.describe("an invited member's first steps", () => {
  for (const width of [1280, 390]) {
    test(`at ${width}px: when they are on call, and that only email reaches them`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({
        width: width,
        height: width === 390 ? 844 : 900,
      });
      await openReady(page, "scenario=new&role=viewer");

      const card: Locator = page.getByTestId("member-first-steps");

      await expect(card).toBeVisible();
      await expect(page.getByText("Your first steps here")).toBeVisible();
      // The reader's clock: en-US writes 12-hour times.
      await expect(page.getByTestId("member-first-steps-on_call")).toHaveText(
        /Your next shift: Tomorrow, 9:00\sAM.*Primary on-call, until 5:00\sPM/,
      );
      await expect(page.getByTestId("member-first-steps-reach")).toContainText(
        "Add a faster way to reach you",
      );
      await expect(
        page.getByTestId("member-first-steps-reach"),
      ).toHaveAttribute("data-next", "true");
      await expect(card).not.toContainText("Create your first monitor");
      await expect(page.getByTestId("getting-started")).toHaveCount(0);
      await expectNoSidewaysScroll(page);
      await screenshot(page, `home-member-first-steps-${width}`);

      await page.getByTestId("member-first-steps-mobile_app").click();

      await expect(
        page.getByTestId("member-first-steps-mobile-app-panel"),
      ).toBeVisible();
      await expect(
        page.getByTestId("member-first-steps-server-url"),
      ).toHaveText(/^http/);
      await expectNoSidewaysScroll(page);
      await screenshot(page, `home-member-first-steps-app-${width}`);
    });
  }

  /*
   * The dialog is a file of its own, which Home does not wait for (#22229):
   * it opens as before, in the reader's language.
   */
  for (const [query, name, title] of [
    ["lang=en", "en", "Send me a test page"],
    ["lang=de", "de", "Mir eine Test-Alarmierung senden"],
  ]) {
    test(`in ${name}: a test page's dialog opens over the card, and says who it reaches`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, `scenario=new&role=viewer&${query}`);

      await expect(page.getByTestId("send-test-page-dialog")).toHaveCount(0);
      await page.getByTestId("member-first-steps-test_page").click();

      await expect(page.getByTestId("send-test-page-dialog")).toBeVisible();
      await expect(
        page.getByRole("dialog", { name: title as string }),
      ).toContainText("maya@acme-commerce.example");
      await screenshot(page, `home-member-first-steps-test-page-${name}`);
    });
  }

  test("Hide keeps it hidden for this person, and Show brings it back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=new&role=viewer");

    await page.getByTestId("member-first-steps-hide").click();

    await expect(page.getByTestId("member-first-steps-hidden")).toContainText(
      "You hid your first steps.",
    );
    await expect(page.getByTestId("member-first-steps")).toHaveCount(0);

    await page.getByTestId("member-first-steps-show").click();

    await expect(page.getByTestId("member-first-steps")).toBeVisible();
    expect(
      (await welcomeRequests(page)).map(
        (request: { method: string; path: string }): string => {
          return `${request.method} ${request.path}`;
        },
      ),
    ).toEqual([
      "GET /api/welcome-checklist",
      "POST /api/welcome-checklist/hide",
      "POST /api/welcome-checklist/show",
    ]);
  });

  for (const [query, name, title] of [
    ["lang=de&theme=dark", "de-dark", "Ihre ersten Schritte hier"],
    ["lang=fa", "fa", "نخستین گام‌های شما در اینجا"],
  ]) {
    test(`in ${name}: the card in the reader's language`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openReady(page, `scenario=new&role=viewer&${query}`);

      await expect(page.getByTestId("member-first-steps")).toBeVisible();
      await expect(page.getByText(title as string)).toBeVisible();
      await expectNoSidewaysScroll(page);
      await screenshot(page, `home-member-first-steps-${name}`);
    });
  }
});

/*
 * ---------------------------------------------------------------------------
 * Failures and refresh
 * ---------------------------------------------------------------------------
 */

test.describe("failures and Refresh", () => {
  test("the batch failing: the card says so, never a strip of zeros", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "fail=overview");

    await expect(page.getByTestId("home-project-health")).toHaveAttribute(
      "data-health",
      "error",
    );
    await expect(page.getByTestId("home-health-error")).toHaveText(
      "Incidents could not be read. The API is restarting.",
    );
    await expect(page.getByTestId("home-overview-stats")).toHaveCount(0);

    // The list says it failed, and points at the button the card above has.
    const unavailable: Locator = page.getByTestId("home-attention-unavailable");
    await expect(unavailable).toBeVisible();
    await expect(
      unavailable.getByTestId("home-attention-unavailable-state-title"),
    ).toHaveText("Couldn't load this list");
    await expect(
      unavailable.getByTestId("home-attention-unavailable-state-description"),
    ).toHaveText("Use Try again above to load it.");
    await expect(page.getByTestId("home-health-try-again")).toBeVisible();
    await expect(page.getByTestId("home-health-refresh")).toHaveCount(0);
  });

  test("Try again loads it once the API answers", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "fail=overview-once");

    await expect(page.getByTestId("home-health-try-again")).toBeVisible();
    await page.getByTestId("home-health-try-again").click();

    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "Your users are affected",
    );
  });

  test("a resource count the role may not read loses its row, not the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "fail=resources");

    await expect(page.getByTestId("home-resource-services-count")).toHaveText(
      "8",
    );
    await expect(page.getByTestId("home-resource-status-pages")).toHaveCount(0);
  });

  test("the upcoming list failing: the card is left out", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "fail=upcoming");

    await expect(page.getByTestId("home-project-resources")).toBeVisible();
    await expect(page.getByTestId("home-upcoming-maintenance")).toHaveCount(0);
  });

  test("Refresh reads again and keeps the page on screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    /*
     * Home's open work is one request since #12710, its incidents among
     * it: Refresh sends it again, for every part and both totals.
     */
    const before: number = (await fixture(page)).homeOverviewRequests.length;

    await page.getByTestId("home-health-refresh").click();

    await expect
      .poll(async (): Promise<number> => {
        return (await fixture(page)).homeOverviewRequests.length;
      })
      .toBe(before + 1);
    const refreshed: HomeOverviewRequest = (await fixture(page))
      .homeOverviewRequests[before]!;
    expect(refreshed.parts).toEqual([...HOME_OVERVIEW_PARTS]);
    expect(refreshed.totals).toEqual([...HOME_OVERVIEW_TOTALS]);
    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "Your users are affected",
    );
  });
});

/*
 * ---------------------------------------------------------------------------
 * The requests
 * ---------------------------------------------------------------------------
 */

test.describe("the requests", () => {
  test("one request for every open kind and the two totals, and the upcoming card's own read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);
    await expect(page.getByTestId("home-upcoming-row")).toHaveCount(3);

    const state: FixtureState = await fixture(page);

    /*
     * Incident, Alert, Monitor, SLO and the in-progress maintenance, and the
     * monitors' and SLOs' totals: one request since #12710, which the
     * server answers with each kind's first five rows and how many match.
     */
    expect(state.homeOverviewRequests).toHaveLength(1);
    expect(state.homeOverviewRequests[0]!.parts).toEqual([
      ...HOME_OVERVIEW_PARTS,
    ]);
    expect(state.homeOverviewRequests[0]!.totals).toEqual([
      ...HOME_OVERVIEW_TOTALS,
    ]);

    const lists: Array<RecordedRequest> = state.listRequests.filter(
      (request: RecordedRequest): boolean => {
        return [
          "Incident",
          "Alert",
          "Monitor",
          "ServiceLevelObjective",
          "ScheduledMaintenance",
        ].includes(request.modelName);
      },
    );

    // No kind is a list of its own any more.
    expect(
      lists.filter((request: RecordedRequest): boolean => {
        return request.limit === 5;
      }),
    ).toHaveLength(0);
    // And the upcoming maintenance card's own read: three, soonest first.
    const upcoming: Array<RecordedRequest> = lists.filter(
      (request: RecordedRequest): boolean => {
        return request.limit === 3;
      },
    );
    expect(upcoming).toHaveLength(1);
    // SortOrder.Ascending, as the request serializes it.
    expect(upcoming[0]!.sort).toEqual({ startsAt: "ASC" });

    // Nor is a total a count of its own.
    for (const name of ["Monitor", "ServiceLevelObjective"]) {
      const totals: Array<RecordedRequest> = state.countRequests.filter(
        (request: RecordedRequest): boolean => {
          return (
            request.modelName === name &&
            Object.keys(request.query || {})
              .sort()
              .join(",") === "isArchived,projectId"
          );
        },
      );
      expect({ name, totals: totals.length }).toEqual({ name, totals: 0 });
    }
  });
});

/*
 * ---------------------------------------------------------------------------
 * Screens and themes
 * ---------------------------------------------------------------------------
 */

test.describe("screens and themes", () => {
  test("390px: one column, nothing wider than the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page);

    await expectNoSidewaysScroll(page);
    await expect(page.getByTestId("home-search")).toBeVisible();

    const search: { width: number } = (await page
      .getByTestId("home-search")
      .boundingBox())!;
    expect(search.width).toBeGreaterThan(300);

    await screenshot(page, "home-mobile-top", { fullPage: false });
    await screenshot(page, "home-mobile");
  });

  test("768px: one column, the strip's numbers on one row under its words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 768, height: 1024 });
    await openReady(page);

    await expectNoSidewaysScroll(page);

    const [words, first, last] = (await boxesInOneFrame([
      page.getByTestId("home-health-headline"),
      stat(page, "active-incidents"),
      stat(page, "slos-needing-attention"),
    ])) as [FrameBox, FrameBox, FrameBox];

    expect(first.y).toBeGreaterThan(words.y + words.height);
    expect(Math.abs(first.y - last.y)).toBeLessThan(2);

    await screenshot(page, "home-tablet");
  });

  test("German: the page reads in German, relative times included", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "lang=de");

    // The words come from de.json, the times from Intl in German.
    await expect(page.getByTestId("home-health-headline")).toHaveText(
      "Ihre Benutzer sind betroffen",
    );
    await expect(page.getByTestId("home-health-updated")).not.toHaveText(
      "Updated just now",
    );
    await expect(
      page.getByTestId("home-attention-row-incidents").first(),
    ).toContainText("vor 12 Minuten");
    await expect(
      page.getByTestId("home-attention-row-maintenance").first(),
    ).toContainText("in 40 Minuten");
    await expect(page.getByTestId("home-search")).not.toContainText(
      "Search monitors",
    );
    for (const english of [
      "Needs attention",
      "Your project",
      "Upcoming maintenance",
      "Explore OneUptime",
    ]) {
      await expect(page.locator("body")).not.toContainText(english);
    }

    await screenshot(page, "home-busy-de");
  });

  test("German: long labels wrap whole, and the numbers still line up", async ({
    page,
  }: {
    page: Page;
  }) => {
    /*
     * "Nicht betriebsbereite Monitore" takes two lines or three where the
     * English takes one or two. It wraps rather than ends in "...", and the
     * cells beside it keep their numbers and names on the same line, at every
     * width.
     */
    for (const width of [1440, 768, 390]) {
      await page.setViewportSize({ width, height: 1000 });
      await openReady(page, "lang=de");
      await expectNoSidewaysScroll(page);

      const cells: Array<StripCell> = await stripCells(page);
      expect(cells).toHaveLength(5);

      const firstInRow: Map<number, StripCell> = new Map();
      const outOfLine: Array<string> = [];

      for (const cell of cells) {
        const first: StripCell = firstInRow.get(cell.cellTop) || cell;
        firstInRow.set(cell.cellTop, first);

        if (
          cell.numberTop !== first.numberTop ||
          (width < 768
            ? Math.abs(cell.nameMiddle - first.nameMiddle) > 1
            : cell.nameTop !== first.nameTop)
        ) {
          outOfLine.push(cell.key);
        }
      }

      expect({ width, outOfLine }).toEqual({ width, outOfLine: [] });
      expect({
        width,
        clipped: cells
          .filter((cell: StripCell): boolean => {
            return cell.clipped;
          })
          .map((cell: StripCell): string => {
            return cell.key;
          }),
      }).toEqual({ width, clipped: [] });
    }
  });

  test("a word longer than its cell breaks inside the cell", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page);

    // A compound longer than the cell is wide, as a translation can have.
    await page
      .getByTestId("home-stat-not-operational-monitors-label")
      .evaluate((name: Element): void => {
        name.textContent = "Bereitschaftsrichtlinienverwaltungsübersicht";
      });

    const clipped: Array<string> = (await stripCells(page))
      .filter((cell: StripCell): boolean => {
        return cell.clipped;
      })
      .map((cell: StripCell): string => {
        return cell.key;
      });

    expect(clipped).toEqual([]);
    await expectNoSidewaysScroll(page);
  });

  test("dark: every card on a dark surface", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "theme=dark");

    const backgrounds: Array<string> = await page.evaluate(
      (): Array<string> => {
        return [
          "home-project-health",
          "home-needs-attention",
          "home-project-resources",
          "home-explore-products",
        ].map((testId: string): string => {
          const element: Element | null = document.querySelector(
            `[data-testid="${testId}"] .bg-white, [data-testid="${testId}"].bg-white`,
          );
          return element ? getComputedStyle(element).backgroundColor : "none";
        });
      },
    );

    for (const background of backgrounds) {
      expect(background).not.toBe("rgb(255, 255, 255)");
    }

    await screenshot(page, "home-dark");
  });
});

/*
 * ---------------------------------------------------------------------------
 * The status strip
 * ---------------------------------------------------------------------------
 *
 * Home led with a red card, "6 active incidents", over a row of cards that
 * said "Active incidents 6 - Needs attention" (#16257): on a laptop the two
 * took the place of the list people came for. One strip says it once: the
 * words, and beside them - under them, where there is no room - a number for
 * each kind, each a link to its list.
 */

interface Look {
  label: string;
  query: string;
}

const LOOKS: Array<Look> = [
  { label: "in English", query: "" },
  { label: "in the dark theme", query: "theme=dark" },
  { label: "in German", query: "lang=de" },
  { label: "in Persian, dark, right to left", query: "lang=fa&theme=dark" },
];

// The most the strip may take of a screen of this width, in any language.
const STRIP_HEIGHTS: Array<{ width: number; height: number; most: number }> = [
  { width: 1440, height: 900, most: 100 },
  { width: 1280, height: 800, most: 100 },
  { width: 1024, height: 768, most: 176 },
  { width: 768, height: 1024, most: 192 },
  { width: 390, height: 844, most: 330 },
  { width: 320, height: 640, most: 380 },
];

test.describe("the status strip", () => {
  for (const look of LOOKS) {
    test(`${look.label}: at every width it is short, whole and readable, and names lie beside or under their numbers`, async ({
      page,
    }: {
      page: Page;
    }) => {
      for (const size of STRIP_HEIGHTS) {
        await page.setViewportSize({ width: size.width, height: size.height });
        await openReady(page, look.query);

        const at: string = `at ${size.width}px, ${look.label}`;
        const strip: Locator = page.getByTestId("home-project-health");
        const [box, words, number] = (await boxesInOneFrame([
          strip,
          page.getByTestId("home-health-headline"),
          stat(page, "active-incidents"),
        ])) as [FrameBox, FrameBox, FrameBox];

        expect(box.height, at).toBeLessThanOrEqual(size.most);

        // Beside the words from xl up, under them below it.
        if (size.width >= 1280) {
          expect(Math.abs(number.y - words.y), at).toBeLessThan(12);
        } else {
          expect(number.y, at).toBeGreaterThan(words.y + words.height);
        }

        const cells: Array<StripCell> = await stripCells(page);

        expect(cells, at).toHaveLength(5);
        expect(
          cells
            .filter((cell: StripCell): boolean => {
              return cell.clipped;
            })
            .map((cell: StripCell): string => {
              return cell.key;
            }),
          at,
        ).toEqual([]);

        await expectNoAxeViolations(page, {
          include: ['[data-testid="home-project-health"]'],
          message: at,
        });
        await expectNoSidewaysScroll(page, { message: at });
        await screenshot(
          page,
          `home-strip-${look.query.replace(/[^a-z]+/g, "-") || "en"}-${size.width}`,
          { fullPage: false },
        );
      }
    });
  }

  test("filtered by owner: whose numbers these are, in the strip, and each opens its list for the same owner", async ({
    page,
  }: {
    page: Page;
  }) => {
    const mine: string = encodeURIComponent(
      JSON.stringify({ selectedOwnerKeys: ["me"], ownerOperator: "is" }),
    );

    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await openReady(page, `home-facets=${mine}`);

      await expect(page.getByTestId("home-health-headline")).toHaveText(
        "Your users are affected",
      );
      await expect(page.getByTestId("home-health-owner-scope")).toHaveText(
        "Counting only what matches the owner filter.",
      );
      await expect(stat(page, "active-incidents")).toHaveText("1");
      await expect(stat(page, "active-alerts")).toHaveText("1");
      await expect(stat(page, "not-operational-monitors")).toHaveText("1");
      await expect(stat(page, "ongoing-maintenance")).toHaveText("0");
      await expect(stat(page, "slos-needing-attention")).toHaveText("0");
      await expectNoSidewaysScroll(page);
      await screenshot(page, `home-strip-owner-${width}`, { fullPage: false });
    }

    await stat(page, "active-alerts").click();
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "UNRESOLVED_ALERTS",
    );
    expect(listStateIn((await whereIs(page)).search)).toEqual({
      "alerts-table-facets": {
        selectedOwnerKeys: ["me"],
        ownerOperator: "is",
      },
    });
  });

  test("what needs attention is on the first screen: its first incident on a laptop, its title on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await openReady(page);
    await expect(
      page.getByTestId("home-attention-row-incidents").first(),
    ).toBeInViewport({ ratio: 1 });

    await page.setViewportSize({ width: 390, height: 844 });
    await openReady(page);
    await expect(
      page.getByRole("heading", { name: "Needs attention", exact: true }),
    ).toBeInViewport({ ratio: 1 });
  });

  test("nothing jumps: the strip that loads is as tall as the strip that has loaded", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const size of [
      { width: 1280, height: 800 },
      { width: 390, height: 844 },
    ]) {
      await page.setViewportSize(size);
      await openReady(page);

      const loaded: number = (await page
        .getByTestId("home-project-health")
        .boundingBox())!.height;

      await open(page, "hold=overview");
      await expect(page.getByTestId("home-health-loading")).toBeVisible();

      const loading: number = (await page
        .getByTestId("home-project-health")
        .boundingBox())!.height;

      expect(Math.abs(loaded - loading), `at ${size.width}px`).toBeLessThan(4);
    }
  });

  test("each number and its name are one link, with a ring for the keyboard", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    const link: Locator = page
      .getByTestId("home-overview-stats")
      .getByRole("link", { name: "3 Active alerts" });

    await expect(link).toBeVisible();
    // Tab, not focus(): the ring is the keyboard's (:focus-visible).
    await page.getByTestId("home-health-refresh").focus();
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await expect(link).toBeFocused();
    await expect(link).not.toHaveCSS("box-shadow", "none");
    await screenshot(page, "home-strip-focus", { fullPage: false });

    await page.keyboard.press("Enter");
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "UNRESOLVED_ALERTS",
    );
  });
});

/*
 * Whose each row of Needs attention is, and whether somebody is on it yet
 * (#16255), from a wide desktop to a small phone.
 */
interface AttentionRowBox {
  title: string;
  height: number;
  // How much of the row its name has, at least.
  titleShare: number;
  // What does not fit where it is drawn: only a name may end in "...".
  cut: Array<string>;
}

async function attentionRowBoxes(page: Page): Promise<Array<AttentionRowBox>> {
  return page
    .locator(
      '[data-testid="home-needs-attention"] [data-testid^="home-attention-row-"][data-id]',
    )
    .evaluateAll((rows: Array<Element>): Array<AttentionRowBox> => {
      return rows.map((row: Element): AttentionRowBox => {
        const link: Element = row.closest("a")!;
        const title: Element = row.querySelector(".truncate")!;
        const edge: DOMRect = link.getBoundingClientRect();

        return {
          title: title.textContent || "",
          height: edge.height,
          titleShare: title.getBoundingClientRect().width / edge.width,
          cut: [
            "home-attention-row-pill",
            "home-attention-row-yours",
            "home-attention-row-owner",
          ].filter((testId: string): boolean => {
            const part: Element | null = row.querySelector(
              `[data-testid="${testId}"]`,
            );

            if (!part) {
              return false;
            }

            const box: DOMRect = part.getBoundingClientRect();

            return (
              box.width === 0 || box.left < edge.left || box.right > edge.right
            );
          }),
        };
      });
    });
}

test.describe("whose each row is", () => {
  for (const look of LOOKS) {
    test(`${look.label}: at every width a row is short, and its name comes before whose it is`, async ({
      page,
    }: {
      page: Page;
    }) => {
      for (const width of [1440, 1280, 1024, 768, 390, 320]) {
        await page.setViewportSize({ width, height: 1000 });
        await openReady(
          page,
          ["scenario=many", look.query].filter(Boolean).join("&"),
        );

        const at: string = `at ${width}px, ${look.label}`;
        const rows: Array<AttentionRowBox> = await attentionRowBoxes(page);

        // Five incidents, three alerts, two monitors, two SLOs, one maintenance.
        expect(rows, at).toHaveLength(13);

        for (const row of rows) {
          expect(row.cut, `${row.title} ${at}`).toEqual([]);
          expect(row.height, `${row.title} ${at}`).toBeLessThanOrEqual(
            width < 640 ? 96 : 66,
          );
          expect(row.titleShare, `${row.title} ${at}`).toBeGreaterThan(0.4);
        }

        await expectNoAxeViolations(page, {
          include: ['[data-testid="home-needs-attention"]'],
          message: at,
        });
        await expectNoSidewaysScroll(page, { message: at });
        await page.getByTestId("home-needs-attention").scrollIntoViewIfNeeded();
        await screenshot(
          page,
          `home-rows-${look.query.replace(/[^a-z]+/g, "-") || "en"}-${width}`,
        );
      }
    });
  }

  test("the owner's name, how many more, and Yours on what is theirs or pages them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);

    const alerts: Locator = page.getByTestId("home-attention-row-alerts");

    // Nobody is on the first two; the newest one has been picked up.
    await expect(alerts).toHaveText([
      /^Disk 85% full on logs-2/,
      /^Error rate above 2% on Search service/,
      /^CPU above 90% on orders-db-1/,
    ]);

    const [disk, search, cpu]: [Locator, Locator, Locator] = [
      alerts.nth(0),
      alerts.nth(1),
      alerts.nth(2),
    ];

    await expect(disk.getByTestId("home-attention-row-owner")).toHaveAttribute(
      "title",
      "Maya Chen, Platform",
    );
    await expect(disk.getByText("+1", { exact: true })).toBeVisible();
    await expect(disk.getByTestId("home-attention-row-yours")).toBeVisible();

    // Nobody's, but it pages a policy she is on duty for.
    await expect(search.getByTestId("home-attention-row-owner")).toHaveText(
      "No owner",
    );
    await expect(search.getByTestId("home-attention-row-yours")).toBeVisible();

    await expect(cpu.getByTestId("home-attention-row-owner")).toHaveAttribute(
      "title",
      "Platform",
    );
    await expect(cpu.getByTestId("home-attention-row-yours")).toHaveCount(0);

    // Bold while nobody is on it, plain once somebody is.
    await expect(
      disk.getByText("Disk 85% full on logs-2", { exact: true }),
    ).toHaveCSS("font-weight", "600");
    await expect(
      cpu.getByText("CPU above 90% on orders-db-1", { exact: true }),
    ).toHaveCSS("font-weight", "400");
  });

  test("an older one nobody is on is never hidden behind newer ones somebody is on", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=many");

    const incidents: Locator = page.getByTestId("home-attention-row-incidents");

    await expect(incidents).toHaveCount(5);
    // Acknowledged, and newer than all but one of the five.
    await expect(
      incidents.filter({
        hasText: "Elevated latency on payment authorizations",
      }),
    ).toHaveCount(0);
  });

  test("the pointer finds why a row is theirs", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);
    await page
      .getByTestId("home-attention-row-incidents")
      .first()
      .getByTestId("home-attention-row-yours")
      .hover();

    await expect(
      page.getByText(
        "You or one of your teams owns it, you hold a role on it, or you are on call for it.",
      ),
    ).toBeVisible();
    await screenshot(page, "home-rows-why-yours", { fullPage: false });
  });
});

/*
 * Home opens as its reader left it (#16266): on the owner and on the kind of
 * open work they picked, both in plain sight, with one click to clear them.
 */
test.describe("Home, opened again", () => {
  const ownerChip: (page: Page) => Locator = (page: Page): Locator => {
    return page
      .getByTestId("facet-filter-bar")
      .getByRole("button", { name: /^Owner(?:$| \u00B7)/ });
  };

  async function pickMe(page: Page): Promise<void> {
    await ownerChip(page).click();
    await page
      .getByRole("listbox")
      .getByRole("option", { name: "Me", exact: true })
      .click();
    // More than one can be picked, so the list closes on a click beside it.
    await page.mouse.click(5, 5);
    await expect(page.getByRole("listbox")).toHaveCount(0);
  }

  test("filtered by owner, it says so and offers to clear it, on a laptop and on a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);
    await expect(stat(page, "active-incidents")).toHaveText("2");
    await pickMe(page);
    await expect(stat(page, "active-incidents")).toHaveText("1");

    for (const width of [1280, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await openReady(page);

      await expect(ownerChip(page)).toHaveAccessibleName(/^Owner \u00B7 Me/);
      await expect(ownerChip(page)).toBeInViewport({ ratio: 1 });
      await expect(
        page.getByTestId("facet-filter-bar-clear-all"),
      ).toBeInViewport({ ratio: 1 });
      await expect(stat(page, "active-incidents")).toHaveText("1");
      await expect(page.getByTestId("home-health-owner-scope")).toBeVisible();
      await expectNoSidewaysScroll(page);
      await screenshot(page, `home-remembered-${width}`, { fullPage: false });
    }

    await page.getByTestId("facet-filter-bar-clear-all").click();
    await expect(stat(page, "active-incidents")).toHaveText("2");
    await openReady(page);
    await expect(stat(page, "active-incidents")).toHaveText("2");
    await expect(page.getByTestId("facet-filter-bar-clear-all")).toHaveCount(0);
  });

  test("the kind of open work picked is still picked, and All forgets it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);
    await page.getByTestId("home-attention-filter-alerts").click();
    await expect(page.getByTestId("home-attention-row-incidents")).toHaveCount(
      0,
    );

    await openReady(page);
    await expect(
      page.getByTestId("home-attention-filter-alerts"),
    ).toHaveAttribute("aria-pressed", "true");
    await expect(
      page.getByTestId("home-attention-row-alerts").first(),
    ).toBeVisible();
    await expect(page.getByTestId("home-attention-row-incidents")).toHaveCount(
      0,
    );

    await page.getByTestId("home-attention-filter-all").click();
    await openReady(page);
    await expect(
      page.getByTestId("home-attention-row-incidents").first(),
    ).toBeVisible();
  });

  test("a link to Home shows what it says, and leaves alone what is remembered", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page);
    await pickMe(page);
    await expect(stat(page, "active-incidents")).toHaveText("1");

    await openReady(page, "filters=none");
    await expect(stat(page, "active-incidents")).toHaveText("2");

    await openReady(page);
    await expect(stat(page, "active-incidents")).toHaveText("1");
  });
});

/*
 * ---------------------------------------------------------------------------
 * The row under the status strip
 * ---------------------------------------------------------------------------
 *
 * "We have quite a bit of empty space between cards." From xl up, Needs
 * attention shares a row with Your project and Upcoming maintenance, and
 * whichever side was shorter ended early, leaving bare page under it - the
 * all-clear of a healthy project above all. The row now ends on one line:
 * the last card in each column runs to the row's bottom. A list keeps its
 * rows at the top of its card; a state with nothing to list sits in its
 * middle. Below xl the cards stack, each as tall as what it holds.
 */

interface PageBox {
  top: number;
  bottom: number;
  left: number;
  height: number;
}

interface RowBoxes {
  // Each card's frame - what the reader sees as the card.
  attention: PageBox;
  side: Array<{ testId: string; frame: PageBox }>;
  explore: PageBox;
}

// Home after every card has read what it reads.
async function openSettled(page: Page, query: string): Promise<void> {
  await open(page, query);
  await expect(page.getByTestId("home-project-health")).not.toHaveAttribute(
    "data-health",
    "loading",
    { timeout: 30000 },
  );
  // Skeletons: the strip's, the list's and the cards'.
  await expect(page.locator('[data-testid$="-loading"]')).toHaveCount(0);
  /*
   * One-shot entrance animations (ou-animate-fade-in / ou-animate-panel-in,
   * #11899) briefly translate newly revealed cards by up to 3px; wait for
   * finite animations to finish before measuring resting frame geometry.
   */
  await page.evaluate(async (): Promise<void> => {
    const animations: Array<Animation> = document
      .getAnimations()
      .filter((animation: Animation): boolean => {
        const timing: ComputedEffectTiming | undefined =
          animation.effect?.getComputedTiming();

        return Boolean(timing && Number.isFinite(timing.iterations));
      });

    await Promise.allSettled(
      animations.map((animation: Animation): Promise<Animation> => {
        return animation.finished;
      }),
    );
  });
}

async function rowBoxes(page: Page): Promise<RowBoxes> {
  return page.evaluate((): RowBoxes => {
    const boxOf: (element: Element) => PageBox = (
      element: Element,
    ): PageBox => {
      const rect: DOMRect = element.getBoundingClientRect();
      return {
        top: Math.round(rect.top + window.scrollY),
        bottom: Math.round(rect.bottom + window.scrollY),
        left: Math.round(rect.left),
        height: Math.round(rect.height),
      };
    };
    const frameOf: (wrapper: Element) => Element = (
      wrapper: Element,
    ): Element => {
      return wrapper.querySelector(':scope > [data-testid="card"] > div')!;
    };
    const side: Element = document.querySelector(
      '[data-testid="home-overview-row-side"]',
    )!;

    return {
      attention: boxOf(
        frameOf(
          document.querySelector('[data-testid="home-needs-attention"]')!,
        ),
      ),
      side: Array.from(side.children).map(
        (wrapper: Element): { testId: string; frame: PageBox } => {
          return {
            testId: wrapper.getAttribute("data-testid") || "",
            frame: boxOf(frameOf(wrapper)),
          };
        },
      ),
      explore: boxOf(
        frameOf(
          document.querySelector('[data-testid="home-explore-products"]')!,
        ),
      ),
    };
  });
}

test.describe("the row under the health card", () => {
  const SCENARIOS: Array<[string, string, Array<string>]> = [
    [
      "all clear beside Your project alone (nothing scheduled)",
      "scenario=quiet",
      ["home-project-resources"],
    ],
    [
      "all clear beside Your project and a window coming up",
      "scenario=healthy",
      ["home-project-resources", "home-upcoming-maintenance"],
    ],
    [
      "one maintenance row beside the side column",
      "scenario=maintenance",
      ["home-project-resources", "home-upcoming-maintenance"],
    ],
    [
      "alerts, a monitor and an SLO open",
      "scenario=attention",
      ["home-project-resources", "home-upcoming-maintenance"],
    ],
    [
      "a busy project: the open work is the taller side",
      "scenario=busy",
      ["home-project-resources", "home-upcoming-maintenance"],
    ],
    [
      "more open than a group shows",
      "scenario=many",
      ["home-project-resources", "home-upcoming-maintenance"],
    ],
    [
      "more open, and nothing coming up: Your project is the last card",
      "scenario=many&fail=upcoming",
      ["home-project-resources"],
    ],
    [
      "a new project whose quickstart is hidden: where problems will show, beside everything to set up",
      "scenario=new&welcome=hidden",
      ["home-project-resources"],
    ],
    [
      "the batch failing",
      "fail=overview",
      ["home-project-resources", "home-upcoming-maintenance"],
    ],
    [
      "in German",
      "lang=de",
      ["home-project-resources", "home-upcoming-maintenance"],
    ],
    [
      "in the dark theme",
      "scenario=quiet&theme=dark",
      ["home-project-resources"],
    ],
  ];

  for (const width of [1440, 1280]) {
    for (const [label, query, sideCards] of SCENARIOS) {
      test(`at ${width}px, ${label}: both sides end on one line, with Explore right under it`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width, height: 1000 });
        await openSettled(page, query);

        const boxes: RowBoxes = await rowBoxes(page);
        const lastSide: PageBox = boxes.side[boxes.side.length - 1]!.frame;

        expect(
          boxes.side.map((card: { testId: string }): string => {
            return card.testId;
          }),
        ).toEqual(sideCards);
        // Side by side, their tops level.
        expect(boxes.side[0]!.frame.left).toBeGreaterThan(
          boxes.attention.left + 100,
        );
        expect(Math.abs(boxes.side[0]!.frame.top - boxes.attention.top)).toBe(
          0,
        );
        // ...and their bottoms: no bare page under either side.
        expect({
          width,
          query,
          gap: lastSide.bottom - boxes.attention.bottom,
        }).toEqual({ width, query, gap: 0 });
        // The cards of the side column stack with the row's gap between them.
        for (let index: number = 1; index < boxes.side.length; index++) {
          expect(
            boxes.side[index]!.frame.top - boxes.side[index - 1]!.frame.bottom,
          ).toBe(20);
        }
        // The next card follows the row at the page's own gap.
        expect(boxes.explore.top - boxes.attention.bottom).toBe(20);
        await expectNoSidewaysScroll(page);
      });
    }
  }

  test("all clear sits in the middle of its card, as the product's all-clear state", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSettled(page, "scenario=quiet");

    const empty: Locator = page.getByTestId("home-attention-empty");
    const state: Locator = empty.getByTestId("home-attention-empty-state");

    await expect(empty).toHaveAttribute("data-state", "all-clear");
    await expect(state).toHaveAttribute("data-empty-state-kind", "all-clear");
    await expect(
      state.getByTestId("home-attention-empty-state-title"),
    ).toHaveText("Nothing needs your attention");

    const [room, content] = (await boxesInOneFrame([empty, state])) as [
      FrameBox,
      FrameBox,
    ];
    const boxes: RowBoxes = await rowBoxes(page);

    // The room is what the card has under its header, to its bottom edge.
    expect(Math.round(room.y + room.height)).toBe(boxes.attention.bottom - 1);
    expect(room.height).toBeGreaterThan(content.height + 100);
    // The state is in its middle, up and down and across.
    expect(
      Math.abs(room.y + room.height / 2 - (content.y + content.height / 2)),
    ).toBeLessThan(2);
    expect(
      Math.abs(room.x + room.width / 2 - (content.x + content.width / 2)),
    ).toBeLessThan(2);

    await screenshot(page, "home-quiet");
  });

  test("a new project's 'Problems will show up here' and a failed list sit in the middle too", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const [query, testId] of [
      ["scenario=new&welcome=hidden", "home-attention-empty"],
      ["fail=overview", "home-attention-unavailable"],
    ]) {
      await openSettled(page, query!);

      const [room, content] = (await boxesInOneFrame([
        page.getByTestId(testId!),
        page.getByTestId(`${testId}-state`),
      ])) as [FrameBox, FrameBox];

      expect({
        query,
        offCentre:
          Math.abs(
            room.y + room.height / 2 - (content.y + content.height / 2),
          ) < 2,
      }).toEqual({ query, offCentre: true });
      expect(room.height).toBeGreaterThan(content.height + 100);
    }
  });

  test("a short list keeps its rows at the top, with the room under them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSettled(page, "scenario=maintenance");

    const [groups, header] = (await boxesInOneFrame([
      page.getByTestId("home-attention-groups"),
      page.getByTestId("home-needs-attention").getByTestId("card-header"),
    ])) as [FrameBox, FrameBox];
    const boxes: RowBoxes = await rowBoxes(page);

    // Right under the header...
    expect(groups.y - (header.y + header.height)).toBeLessThan(20);
    // ...with the rest of the card's height under the last row.
    expect(boxes.attention.bottom - (groups.y + groups.height)).toBeGreaterThan(
      200,
    );
    await expect(
      page.getByTestId("home-attention-row-maintenance"),
    ).toHaveCount(1);
  });

  /*
   * Side by side with their tops level, Needs attention's and Your
   * project's headers are equally tall wherever Your project's description
   * fits on one line, and the dividers under them read as one line across
   * the row. Needs attention used to start its list 4px further down.
   */
  test("the dividers under the headers of Needs attention and Your project run on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1440, 1920]) {
      for (const query of [
        "scenario=quiet",
        "scenario=busy",
        "scenario=new&welcome=hidden",
        "fail=overview",
      ]) {
        await page.setViewportSize({ width, height: 1000 });
        await openSettled(page, query);

        const lines: Record<string, { header: number; divider: number }> =
          await page.evaluate(
            (): Record<string, { header: number; divider: number }> => {
              const result: Record<
                string,
                { header: number; divider: number }
              > = {};

              for (const testId of [
                "home-needs-attention",
                "home-project-resources",
              ]) {
                const padding: Element = document.querySelector(
                  `[data-testid="${testId}"] > [data-testid="card"] > div > div`,
                )!;
                const header: Element = padding.querySelector(
                  '[data-testid="card-header"]',
                )!;
                // The first box in the body draws the divider (border-top).
                const divider: Element =
                  padding.lastElementChild!.firstElementChild!;

                result[testId] = {
                  header: Math.round(header.getBoundingClientRect().bottom),
                  divider: Math.round(divider.getBoundingClientRect().top),
                };
              }

              return result;
            },
          );

        expect({ width, query, lines }).toEqual({
          width,
          query,
          lines: {
            "home-needs-attention": lines["home-project-resources"],
            "home-project-resources": lines["home-project-resources"],
          },
        });
      }
    }
  });

  test("the taller open work: the side column's last card runs down to its end, Your project keeps its rows' height", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSettled(page, "scenario=many");

    const boxes: RowBoxes = await rowBoxes(page);
    const [resources, upcoming] = boxes.side;

    // Your project is as tall as with nothing beside it.
    await page.setViewportSize({ width: 1024, height: 1000 });
    const stacked: RowBoxes = await rowBoxes(page);

    expect(resources!.frame.height).toBe(stacked.side[0]!.frame.height);
    // Upcoming maintenance takes the rest of the row.
    expect(upcoming!.frame.bottom).toBe(boxes.attention.bottom);
    expect(upcoming!.frame.height).toBeGreaterThan(
      stacked.side[1]!.frame.height + 100,
    );
  });

  test("below xl the cards stack, each as tall as what it holds", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1024, 768, 390]) {
      await page.setViewportSize({ width, height: 1000 });
      await openSettled(page, "scenario=quiet");

      const boxes: RowBoxes = await rowBoxes(page);
      const resources: PageBox = boxes.side[0]!.frame;

      // One under the other, in the page's order.
      expect({ width, left: resources.left }).toEqual({
        width,
        left: boxes.attention.left,
      });
      expect(resources.top - boxes.attention.bottom).toBe(20);
      // The all-clear is as tall as it is, not as Your project.
      expect({
        width,
        shorter: boxes.attention.height < resources.height,
      }).toEqual({ width, shorter: true });
      expect(boxes.explore.top - resources.bottom).toBe(20);
      await expectNoSidewaysScroll(page);
    }

    await screenshot(page, "home-quiet-mobile");
  });

  test("dark: the all-clear card beside Your project", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSettled(page, "scenario=quiet&theme=dark");

    const background: string = await page
      .getByTestId("home-needs-attention")
      .getByTestId("card")
      .locator(":scope > div")
      .evaluate((frame: Element): string => {
        return getComputedStyle(frame).backgroundColor;
      });

    expect(background).not.toBe("rgb(255, 255, 255)");
    await screenshot(page, "home-quiet-dark");
  });
});

/*
 * Setup health (#6812): Needs attention ends with Setup while something in
 * the project's setup needs a look, and its line opens the page that lists
 * what is misconfigured, worst first, each finding with its fix.
 */
test.describe("setup health", () => {
  const SETUP_HEALTH: string = `/dashboard/${PROJECT_ID}/home/setup-health`;

  async function openSetupHealth(
    page: Page,
    query: string = "setup=busy",
  ): Promise<void> {
    await page.clock.setFixedTime(NOW);
    await page.goto(`${SETUP_HEALTH}?${query}`);
    await expect(page.getByTestId("synthetic-banner")).toBeVisible({
      timeout: 60000,
    });
    await expect(page.getByTestId("setup-health-recheck")).toBeEnabled({
      timeout: 30000,
    });
  }

  test("Needs attention ends with Setup, and its line opens Setup Health, saying it came from Home", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openReady(page, "scenario=healthy&setup=busy");

    const setup: Locator = page.getByTestId("home-attention-group-setup");

    await expect(setup).toBeVisible();
    // Nothing is open: the card is the Setup section, never "all clear".
    await expect(page.getByTestId("home-attention-empty")).toHaveCount(0);
    await expect(page.getByTestId("home-attention-row-setup")).toHaveText(
      "9 things in your setup need a look.",
    );
    await screenshot(page, "setup-health-home-1280");

    await page.getByTestId("home-attention-row-setup").click();

    await expect(page).toHaveURL(new RegExp(`/home/setup-health\\?from=home$`));
    await expect(page.getByTestId("setup-health-recheck")).toBeEnabled();
  });

  test("with nothing to fix, Home says nothing of the setup", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openReady(page, "scenario=healthy");

    await expect(page.getByTestId("home-attention-empty")).toBeVisible();
    await expect(page.getByTestId("home-attention-group-setup")).toHaveCount(0);
  });

  test("at 1280px: the findings by level, worst first, each with its fix, and Dismissed folded", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openSetupHealth(page);

    const levels: Array<string> = await page
      .locator(
        '[data-testid^="setup-health-level-"]:not([data-testid$="-count"])',
      )
      .evaluateAll((elements: Array<Element>): Array<string> => {
        return elements.map((element: Element): string => {
          return element.getAttribute("data-testid") || "";
        });
      });

    expect(levels).toEqual([
      "setup-health-level-pages_will_not_arrive",
      "setup-health-level-worth_fixing",
      "setup-health-level-suggestion",
    ]);

    // The page opens with the verdict: the worst level, counted, in its colour.
    await expect(page.getByTestId("setup-health-summary")).toHaveAttribute(
      "data-verdict",
      "pages_will_not_arrive",
    );
    await expect(page.getByTestId("setup-health-headline")).toHaveText(
      "3 problems would stop people from being told",
    );

    const worst: Locator = page.getByTestId(
      "setup-health-level-pages_will_not_arrive",
    );

    await expect(worst).toContainText(
      "Nobody is paged for the alerts of Payments API: only incidents have on-call rules.",
    );
    await expect(worst.getByTestId("setup-health-fix").first()).toHaveText(
      "Set Up Paging",
    );

    // The policy that reaches nobody: its name in bold, and the monitors it runs for.
    const policy: Locator = worst
      .getByTestId("setup-health-finding")
      .filter({ hasText: "Weekend escalation" });

    await expect(policy.getByTestId("setup-health-name")).toHaveText(
      "Weekend escalation",
    );
    await expect(policy.getByTestId("setup-health-related-record")).toHaveText([
      "Payments API",
      "Checkout API",
      "Search API",
    ]);
    await expect(policy.getByTestId("setup-health-related-more")).toHaveText(
      "+1 more",
    );

    // Five monitors page nobody: three show, two fold.
    const toggle: Locator = page.getByTestId("setup-health-group-toggle");

    await expect(toggle).toHaveText("Show 2 more");
    await expect(toggle).toHaveAttribute("aria-expanded", "false");

    await expect(page.getByTestId("setup-health-dismissed-toggle")).toHaveText(
      "Show 1",
    );
    await screenshot(page, "setup-health-1280");

    await toggle.click();
    await page.getByTestId("setup-health-dismissed-toggle").click();

    await expect(page.getByTestId("setup-health-dismissed-by")).toHaveText(
      "Dismissed by Maya Chen: Staging never pages anybody.",
    );
    await screenshot(page, "setup-health-1280-open");
  });

  /*
   * On a wide screen each fix was a link at the far end of its row, 800px
   * from the sentence it fixes (#8135): it sits right under its words now.
   */
  test("at 1600px: each fix sits right under its sentence, never at the far end of the row", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1600, height: 900 });
    await openSetupHealth(page);

    const rows: Locator = page.getByTestId("setup-health-finding");
    const count: number = await rows.count();

    expect(count).toBeGreaterThan(0);

    for (let index: number = 0; index < count; index++) {
      const row: Locator = rows.nth(index);
      /*
       * A finding fixed in one click (#7299) leads with that button, and
       * its fix's link follows it on the same line; any other leads with
       * the link.
       */
      const hasQuickFix: boolean =
        (await row.getByTestId("setup-health-quick-fix").count()) > 0;
      // The boxes from one moment: a gap read across two would be off (Frames).
      const [sentence, first, fix] = await boxesInOneFrame([
        row.getByTestId("setup-health-sentence"),
        row.getByTestId(
          hasQuickFix ? "setup-health-quick-fix" : "setup-health-fix",
        ),
        row.getByTestId("setup-health-fix"),
      ]);

      expect(sentence).not.toBeNull();
      expect(first).not.toBeNull();
      expect(fix).not.toBeNull();
      expect(Math.abs(first!.x - sentence!.x)).toBeLessThan(2);
      expect(first!.y).toBeGreaterThanOrEqual(sentence!.y + sentence!.height);

      if (hasQuickFix) {
        expect(fix!.x).toBeGreaterThan(first!.x + first!.width);
        expect(
          Math.abs(fix!.y + fix!.height / 2 - (first!.y + first!.height / 2)),
        ).toBeLessThan(2);
      }
    }

    await screenshot(page, "setup-health-1600");
  });

  /*
   * #7299: SMS left off is fixed from its row, once a dialog has said
   * exactly what will change - and Cancel changes nothing.
   */
  test("a one-click fix opens a dialog that says exactly what will change, and Cancel changes nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openSetupHealth(page);

    const sms: Locator = page
      .getByTestId("setup-health-finding")
      .filter({ hasText: "SMS is off in this project" });
    const button: Locator = sms.getByTestId("setup-health-quick-fix");

    await expect(button).toHaveText("Turn On SMS");
    // The link to the page that fixes it stays beside it.
    await expect(sms.getByTestId("setup-health-fix")).toHaveText(
      "Open Notification Channels",
    );

    await button.click();

    await expect(page.getByTestId("setup-health-quick-fix-change")).toHaveText(
      "SMS will be on for everyone in this project, so pages that use it are sent.",
    );
    await expect(page.getByTestId("setup-health-quick-fix-undo")).toHaveText(
      "The switch is in Project Settings → Notifications → Notification Channels, where it can be turned off again.",
    );
    await screenshot(page, "setup-health-quick-fix-1280");

    await page.getByTestId("modal-footer-close-button").click();

    await expect(page.getByTestId("setup-health-quick-fix-dialog")).toHaveCount(
      0,
    );
    await expect(sms).toBeVisible();
  });

  test("at 390px: one column, nothing wider than the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openSetupHealth(page);

    await expectNoSidewaysScroll(page);
    await screenshot(page, "setup-health-390");
  });

  test("dark: every card on a dark surface", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSetupHealth(page, "setup=busy&theme=dark");

    const background: string = await page
      .getByTestId("setup-health-level-pages_will_not_arrive")
      .getByTestId("card")
      .locator(":scope > div")
      .evaluate((frame: Element): string => {
        return getComputedStyle(frame).backgroundColor;
      });

    expect(background).not.toBe("rgb(255, 255, 255)");
    await screenshot(page, "setup-health-dark");
  });

  test("German, and Persian read right to left", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openSetupHealth(page, "setup=busy&lang=de");

    await expect(page.locator("body")).not.toContainText(
      "Pages Will Not Arrive",
    );
    await expect(page.getByTestId("setup-health-headline")).toHaveText(
      "3 Probleme würden verhindern, dass Menschen benachrichtigt werden",
    );
    await expect(page.locator("body")).toContainText("Payments API");
    await screenshot(page, "setup-health-de");

    await page.setViewportSize({ width: 390, height: 844 });
    await openSetupHealth(page, "setup=busy&lang=fa");

    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expectNoSidewaysScroll(page);
    await screenshot(page, "setup-health-fa-390");
  });

  test("nothing to fix, said plainly", async ({ page }: { page: Page }) => {
    await openSetupHealth(page, "scenario=healthy");

    await expect(page.getByTestId("setup-health-summary")).toHaveAttribute(
      "data-verdict",
      "nothing_to_fix",
    );
    await expect(page.getByTestId("setup-health-headline")).toHaveText(
      "Nothing to fix",
    );
    await expect(page.getByTestId("setup-health-finding")).toHaveCount(0);
    await screenshot(page, "setup-health-nothing");
  });
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German and Persian whole, parsed on every page load of every test. English
 * is in the bundle now, and each other language a chunk of its own, loaded
 * only by a page drawn in it (SuiteHelpers/FixtureLocales.js), built as the
 * Dashboard ships it (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de", "fa"],
  address: (language: string): string => {
    return language === "en" ? HOME : `${HOME}?lang=${language}`;
  },
});
