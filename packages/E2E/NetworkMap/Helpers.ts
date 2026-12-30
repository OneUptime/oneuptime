import { expect, Locator, Page, Route, test, TestInfo } from "@playwright/test";

/*
 * What the specs of the network map share: the fixture's pages, what a
 * marker of the map says and its color, and the rules every page is held to.
 */

// A record a page changed: ModelAPI.updateById.
export interface WrittenRecord {
  table: string;
  id: string;
  data: Record<string, unknown>;
}

export interface FixtureRecord {
  lists: Array<{ select: Record<string, unknown> }>;
  posts: Array<{ route: string; data: Record<string, unknown> }>;
  updates: Array<WrittenRecord>;
  unexpected: Array<string>;
}

declare global {
  interface Window {
    __networkMapFixture?: FixtureRecord | undefined;
  }
}

// The fixture's port, as its config and server read it.
const PORT: string = process.env["NETWORK_MAP_FIXTURE_PORT"] || "4823";

export const PROJECT: string =
  "/dashboard/10000000-0000-4000-8000-0000000022a3";
export const MAP_PATH: string = `${PROJECT}/network-sites/map`;

export const SCREENSHOTS: string = "../../output/playwright/network-map-ui";

// The palette (Components/NetworkSite/SiteHealth.ts).
export const RED: string = "#ef4444";
export const AMBER: string = "#f59e0b";
export const GREEN: string = "#10b981";
export const GRAY: string = "#9ca3af";

const pageErrors: Map<Page, Array<string>> = new Map();

/*
 * Holds every test of a spec to the fixture, called once at its top: a page
 * that threw is a bug even when the test passed, nothing leaves the fixture's
 * server, and nothing is asked for that the fixture does not model.
 */
export function keepToTheFixture(): void {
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
    expect(pageErrors.get(page) || [], "what went wrong in the page").toEqual(
      [],
    );
    expect(
      await page.evaluate((): Array<string> => {
        return window.__networkMapFixture?.unexpected || [];
      }),
      "what the page asked for that the fixture does not model",
    ).toEqual([]);
  });
}

export function isPhone(testInfo: TestInfo): boolean {
  return testInfo.project.name === "phone";
}

export async function screenshot(
  target: Page | Locator,
  name: string,
  testInfo: TestInfo,
): Promise<void> {
  await target.screenshot({
    path: `${SCREENSHOTS}/${name}-${testInfo.project.name}.png`,
  });
}

// The page's own map: every marker is a button named by what it says.
export function pageMarkers(page: Page): Locator {
  return page.locator("svg [role='button'][aria-label]");
}

export interface DrawnMarker {
  // What it says to someone who cannot see it.
  words: string;
  color: string;
}

/*
 * Every marker drawn: its words, and the color of its body, the last shape
 * of it that is filled with a health's color.
 */
export async function drawnMarkers(
  markers: Locator,
): Promise<Array<DrawnMarker>> {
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

export async function markerNamed(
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

// The marker that names a site, alone or among others.
export function markerOf(markers: Locator, name: string): Locator {
  return markers.and(
    markers.page().locator(`[aria-label*=${JSON.stringify(name)}]`),
  );
}

export async function openMap(page: Page, query: string = ""): Promise<void> {
  await page.goto(`${MAP_PATH}${query}`);
  await expect(page.getByTestId("site-health-legend")).toBeVisible();
}

// Every site by itself, which is how the widget draws them too.
export async function showAllSites(page: Page): Promise<void> {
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

// Sites.js numbers its sites.
export function siteId(number: number): string {
  return `5e000000-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

// Where a site opens inside OneUptime.
export function sitePath(number: number): string {
  return `${PROJECT}/network-sites/view/${siteId(number)}`;
}

// ?theme= and ?lang= of the fixture, and the names the screenshots get.
export const LOOKS: Array<{ name: string; query: string; language: string }> = [
  { name: "light", query: "", language: "en" },
  { name: "dark", query: "&theme=dark", language: "en" },
  { name: "german", query: "&lang=de", language: "de" },
  { name: "persian", query: "&lang=fa", language: "fa" },
];
