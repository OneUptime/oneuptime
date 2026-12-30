import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * ISSUE #22100: ON A PHONE THE METRIC EXPLORER'S TOOLBAR RAN PAST THE SCREEN.
 *
 * Logs, Traces, Investigate, Events and Compare sit in one box of the
 * toolbar, 448px wide, and the box never broke its line: at 390px it reached
 * past its card and past the screen, Compare was out of sight, and the whole
 * page scrolled sideways by 101px. It breaks its line now where the card has
 * no room for all five.
 *
 * Here the production explorer (Pages/Metrics/View) runs on the offline
 * fixture (Fixture/Fixture.js) and is measured as the browser lays it out:
 * on two phones, and at 1440px, where the five stay on one line.
 */

const PORT: string = process.env["CHART_TIME_ZOOM_FIXTURE_PORT"] || "4233";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");

const EXPLORER_PATH: string = `/dashboard/${PROJECT_ID}/metrics/view`;

// The five, as their box names them to a screen reader.
const TOOLBAR_GROUP_NAME: string = "Related telemetry signals";
const BUTTONS: Array<string> = [
  "Logs",
  "Traces",
  "Investigate",
  "Events",
  "Compare",
];

interface SpecWindow {
  __chartTimeZoomFixture: {
    unhandled: Array<Record<string, unknown>>;
  };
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

  // The fixture's moment, and a clock that keeps ticking from it.
  await page.clock.install({ time: NOW });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    abortedRequests.get(page) || [],
    "requests that left the fixture server",
  ).toEqual([]);

  const unhandled: Array<Record<string, unknown>> = await page
    .evaluate((): Array<Record<string, unknown>> => {
      const state: SpecWindow["__chartTimeZoomFixture"] | undefined = (
        window as unknown as Partial<SpecWindow>
      ).__chartTimeZoomFixture;
      return state
        ? (JSON.parse(JSON.stringify(state.unhandled)) as Array<
            Record<string, unknown>
          >)
        : [];
    })
    .catch((): Array<Record<string, unknown>> => {
      return [];
    });
  expect(unhandled, "requests the fixture does not model").toEqual([]);
});

// The explorer with one query, its chart drawn; answers the box of the five.
async function openToolbar(page: Page, width: number): Promise<Locator> {
  const search: URLSearchParams = new URLSearchParams({
    metricQueries: JSON.stringify([
      {
        metricName: "system.cpu.utilization",
        variable: "a",
        aggregationType: "Avg",
      },
    ]),
    range: "Past 30 Mins",
  });

  await page.setViewportSize({ width: width, height: 844 });
  await page.goto(`${EXPLORER_PATH}?${search.toString()}`);

  const group: Locator = page.getByLabel(TOOLBAR_GROUP_NAME);
  // The first load parses a large bundle.
  await expect(group).toBeVisible({ timeout: 60000 });
  await expect(page.locator(".recharts-area-curve")).toHaveCount(1, {
    timeout: 30000,
  });

  return group;
}

// The box of the five, then each of them, all read in one frame.
async function boxesOf(group: Locator): Promise<Array<FrameBox>> {
  return boxesInOneFrame([
    group,
    ...BUTTONS.map((name: string): Locator => {
      return group.getByText(name, { exact: true }).locator("xpath=..");
    }),
  ]);
}

test.describe("Metric Explorer: Logs, Traces, Investigate, Events and Compare", () => {
  for (const width of [390, 320]) {
    test(`at ${width}px they wrap inside their card, and the page does not scroll sideways`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const group: Locator = await openToolbar(page, width);

      await expectNoSidewaysScroll(page);

      const [box, ...buttons] = await boxesOf(group);

      expect(box!.x).toBeGreaterThanOrEqual(0);
      expect(box!.x + box!.width).toBeLessThanOrEqual(width);

      for (const [index, button] of buttons.entries()) {
        const where: string = `${BUTTONS[index]} is inside its box`;

        expect(button.x, where).toBeGreaterThanOrEqual(box!.x);
        expect(button.x + button.width, where).toBeLessThanOrEqual(
          box!.x + box!.width,
        );
        expect(button.y + button.height, where).toBeLessThanOrEqual(
          box!.y + box!.height,
        );
      }

      // More than one line of them, and each as tall as on a wide screen.
      expect(buttons[4]!.y).toBeGreaterThan(buttons[0]!.y);
      expect(
        new Set(
          buttons.map((button: FrameBox): number => {
            return Math.round(button.height);
          }),
        ).size,
      ).toBe(1);
    });
  }

  test("at 1440px the five stay on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    const [, ...buttons] = await boxesOf(await openToolbar(page, 1440));

    for (const button of buttons) {
      expect(Math.abs(button.y - buttons[0]!.y)).toBeLessThanOrEqual(1);
    }
  });
});
