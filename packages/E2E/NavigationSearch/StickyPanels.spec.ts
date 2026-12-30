// UX rule: Docs/ux/README.md#the-top-bar
import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { sideMenuAtRest } from "../SuiteHelpers/SideMenuAtRest";

/*
 * What stays in sight as a page scrolls stays under the top bar (#22181), in
 * a real browser with production's CSS and fonts.
 *
 * Seven pages have a panel or a strip that stays while the rest scrolls. Each
 * stuck to the window's own top, where the top bar is: the buttons for the
 * insights that are ticked went behind it altogether, the others lost their
 * upper part, and the Details of a task of Code's scrolled away. A panel is
 * whole now: under the bar, and what does not fit in the window scrolls
 * inside it. On an incident's page the slim bar with its buttons joins the
 * top bar, and covered what sticks there in its turn: the top of the side
 * menu, a long table's header.
 *
 * The pages are StickyPanelsFixture.js: the production header, product bar,
 * layouts and pages over made-up records. The incident's is
 * RecordPageFixture.js.
 */

const PROJECT_PATH: string = "/dashboard/00000000-0000-4000-8000-000000000001";
const PAGE_ID: string = "00000000-0000-4000-8000-000000000c01";
const INCIDENT: string = `${PROJECT_PATH}/incidents/00000000-0000-4000-8000-000000000b01`;

const HEIGHT: number = 800;
// A small laptop's window, under the browser's own bars.
const SHORT_HEIGHT: number = 620;
const PHONE_HEIGHT: number = 844;
// A small phone's window, which an incident's card does not fit in.
const SMALL_PHONE_HEIGHT: number = 480;
// Well past the place where each panel here starts to stick.
const FAR_DOWN: number = 1200;
// What the side menu keeps from the bar, and a panel beside the page with it.
const PANEL_GAP: number = 24;
// A strip over the page sits closer.
const STRIP_GAP: number = 8;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/navigation-search",
);

interface StickyPanel {
  name: string;
  address: string;
  // The box that sticks.
  panel: (page: Page) => Locator;
  gap: number;
  widths: Array<number>;
  // The languages it is drawn in; English when left out.
  languages?: Array<string>;
  // What brings it up, once the page is there.
  bringUp?: (page: Page) => Promise<void>;
}

const PANELS: Array<StickyPanel> = [
  {
    name: "the buttons for the insights that are ticked",
    address: "ai/insights",
    panel: (page: Page): Locator => {
      return page.getByTestId("ai-insights-bulk-bar");
    },
    gap: STRIP_GAP,
    widths: [1280, 390],
    // Persian reads from right to left.
    languages: ["en", "fa"],
    bringUp: async (page: Page): Promise<void> => {
      for (const row of [0, 1]) {
        await page.getByTestId("ai-insight-select").nth(row).click();
      }
    },
  },
  {
    name: "whose on-call set-up is being edited",
    address: `users/${PAGE_ID}/on-call-readiness`,
    panel: (page: Page): Locator => {
      return page.getByTestId("on-behalf-of-banner");
    },
    gap: STRIP_GAP,
    widths: [1280],
  },
  {
    name: "the groups of a status page",
    address: `status-pages/${PAGE_ID}/resources`,
    panel: (page: Page): Locator => {
      return page
        .getByTestId("status-page-resource-navigator-pane")
        .locator("> div");
    },
    // Its pane runs from the bar to the window's foot.
    gap: 0,
    widths: [1280, 1024],
  },
  {
    name: "the preview of a status page",
    address: `status-pages/${PAGE_ID}/branding`,
    panel: (page: Page): Locator => {
      return page.getByTestId("status-page-live-preview");
    },
    gap: PANEL_GAP,
    widths: [1280],
  },
  {
    name: "what a task of Code's is about",
    address: `code/tasks/${PAGE_ID}`,
    panel: (page: Page): Locator => {
      return page.getByTestId("code-task-details").locator("> div");
    },
    gap: PANEL_GAP,
    widths: [1280],
  },
  {
    name: "the questions that can be added to a form",
    address: `forms/${PAGE_ID}`,
    panel: (page: Page): Locator => {
      return page.getByTestId("form-builder-palette").locator("> div");
    },
    gap: PANEL_GAP,
    widths: [1280, 1024],
  },
  {
    name: "the span that was picked in a trace",
    address: `traces/view/${PAGE_ID}`,
    panel: (page: Page): Locator => {
      return page.getByTestId("trace-span-panel").locator("xpath=..");
    },
    gap: PANEL_GAP,
    widths: [1280],
    bringUp: async (page: Page): Promise<void> => {
      await page
        .getByTestId("trace-waterfall-row")
        .filter({ hasText: "SELECT order 3" })
        .first()
        .click();
      // The one view of a trace that is longer than the panel beside it.
      await page
        .getByTestId("trace-spans")
        .getByRole("radio", { name: /^Operations/ })
        .click();
    },
  },
];

const pageErrors: Map<Page, Array<string>> = new Map();

// react-beautiful-dnd's warning about defaultProps, not these pages' doing.
const DRAG_LIBRARY_WARNING: string =
  "Support for defaultProps will be removed from memo components";

// The widths are set here, on the desktop project.
test.skip(({ isMobile }: { isMobile: boolean }): boolean => {
  return isMobile;
});

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });
  page.on("console", (message: { type: () => string; text: () => string }) => {
    if (
      message.type() === "error" &&
      !message.text().includes(DRAG_LIBRARY_WARNING)
    ) {
      errors.push(message.text());
    }
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "errors on the page").toEqual([]);
});

async function open(
  page: Page,
  address: string,
  options: {
    pages: "panels" | "records";
    width: number;
    height?: number;
    language?: string;
  },
): Promise<void> {
  await page.setViewportSize({
    width: options.width,
    height: options.height || HEIGHT,
  });
  await page.goto(
    `${address}?header=true&${options.pages}=true&lang=${options.language || "en"}`,
  );
  await expect(page.locator("main h1")).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  // Scrolled before that, the page would move with what still grows above.
  await sideMenuAtRest(page);
}

// The header and the product bar, which stay at the top of the window.
function topSection(page: Page): Locator {
  return page.locator("header").first();
}

function slimBar(page: Page): Locator {
  return page.getByTestId("event-sticky-command-bar");
}

function footOf(box: FrameBox): number {
  return box.y + box.height;
}

async function scrollTo(page: Page, top: number): Promise<void> {
  await page.evaluate((to: number): void => {
    window.scrollTo({ top: to, behavior: "instant" });
  }, top);
}

// A few frames on, what watches the page's scrolling has said its part.
async function settle(page: Page): Promise<void> {
  await page.evaluate(async (): Promise<void> => {
    for (let frame: number = 0; frame < 4; frame += 1) {
      await new Promise<void>((resolve: () => void): void => {
        requestAnimationFrame(() => {
          resolve();
        });
      });
    }
  });
}

// Scrolled inside itself to its end, the last of a panel shows; then it is put back.
async function reachesItsEnd(panel: Locator): Promise<boolean> {
  return panel.evaluate((element: Element): boolean => {
    const before: number = element.scrollTop;
    element.scrollTop = element.scrollHeight;

    const last: DOMRect = element.lastElementChild!.getBoundingClientRect();
    const isShown: boolean =
      last.bottom <= element.getBoundingClientRect().bottom + 1;

    element.scrollTop = before;

    return isShown;
  });
}

/*
 * How far the page scrolls on past its own end, over nothing: what a folded
 * section places absolutely stretched the branding by a whole screen.
 */
async function emptyPastTheEnd(page: Page): Promise<number> {
  return topSection(page).evaluate((header: Element): number => {
    let bar: Element = header;

    while (getComputedStyle(bar).position !== "sticky") {
      bar = bar.parentElement!;
    }

    // What holds the bar holds the page.
    const frame: DOMRect = bar.parentElement!.getBoundingClientRect();

    return Math.round(
      document.documentElement.scrollHeight - frame.bottom - window.scrollY,
    );
  });
}

/*
 * Whether an icon laid over a field is what one sees there, and not the
 * field's own paper. It lets the pointer through, so for a moment it does not.
 */
async function isDrawnOverItsField(icon: Locator): Promise<boolean> {
  return icon.evaluate((svg: Element): boolean => {
    const box: HTMLElement = svg.closest<HTMLElement>(".pointer-events-none")!;
    const place: DOMRect = svg.getBoundingClientRect();

    box.style.pointerEvents = "auto";

    const seen: Element | null = document.elementFromPoint(
      place.x + place.width / 2,
      place.y + place.height / 2,
    );

    box.style.pointerEvents = "";

    return box.contains(seen);
  });
}

async function screenshot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `sticky-${name}.png`),
    animations: "disabled",
  });
}

test.describe("what stays in sight as its page scrolls", () => {
  for (const panel of PANELS) {
    for (const language of panel.languages || ["en"]) {
      for (const width of panel.widths) {
        test(`${panel.name}: whole, under the top bar, at ${width}px (${language})`, async ({
          page,
        }: {
          page: Page;
        }) => {
          // A panel that fits a laptop's window can be too tall for a short one.
          const heights: Array<number> =
            width < 768 ? [PHONE_HEIGHT] : [HEIGHT, SHORT_HEIGHT];

          await open(page, `${PROJECT_PATH}/${panel.address}`, {
            pages: "panels",
            width: width,
            height: heights[0]!,
            language: language,
          });
          await panel.bringUp?.(page);
          await expect(panel.panel(page)).toBeVisible();

          for (const height of heights) {
            const at: string = `at ${width}x${height}`;

            await page.setViewportSize({ width: width, height: height });
            await scrollTo(page, FAR_DOWN);
            await settle(page);

            const [bar, box]: Array<FrameBox> = await boxesInOneFrame([
              topSection(page),
              panel.panel(page),
            ]);

            expect(
              Math.abs(box!.y - footOf(bar!) - panel.gap),
              `${at}: at ${box!.y}, not ${panel.gap}px under the bar's foot at ${footOf(bar!)}`,
            ).toBeLessThanOrEqual(1);
            expect(
              footOf(box!),
              `${at}: it runs on below the window`,
            ).toBeLessThanOrEqual(height + 1);
            expect(
              await reachesItsEnd(panel.panel(page)),
              `${at}: what it holds past its own edge cannot be reached`,
            ).toBe(true);

            await expectNoSidewaysScroll(page, { message: at });
            await screenshot(
              page,
              `${panel.address.replace(`/${PAGE_ID}`, "").replace(/\//g, "-")}-${width}x${height}-${language}`,
            );
          }

          expect(
            await emptyPastTheEnd(page),
            "an empty stretch below the page",
          ).toBeLessThanOrEqual(1);
        });
      }
    }
  }
});

/*
 * A third of a phone's screen, under a bar that takes a sixth: it goes with
 * the page there, and the bar says whose page it is.
 */
test("whose on-call set-up is being edited scrolls away on a phone, where the top bar names them", async ({
  page,
}: {
  page: Page;
}) => {
  await open(page, `${PROJECT_PATH}/users/${PAGE_ID}/on-call-readiness`, {
    pages: "panels",
    width: 390,
    height: PHONE_HEIGHT,
  });

  const banner: Locator = page.getByTestId("on-behalf-of-banner");

  await expect(banner).toContainText(
    "You are editing on behalf of Ada Lovelace",
  );
  await scrollTo(page, FAR_DOWN);
  await settle(page);
  await expect(banner).not.toBeInViewport();
  await expect(topSection(page)).toContainText("Ada Lovelace");
  await expectNoSidewaysScroll(page);
  await screenshot(page, "users-on-call-readiness-390");
});

// The field's own box was painted over them.
test("the search fields of a status page's resources show their magnifier", async ({
  page,
}: {
  page: Page;
}) => {
  await open(page, `${PROJECT_PATH}/status-pages/${PAGE_ID}/resources`, {
    pages: "panels",
    width: 1280,
  });

  for (const field of [
    "status-page-resource-group-search",
    "status-page-resource-panel-search",
  ]) {
    const icon: Locator = page
      .locator(`div.relative:has(> div [data-testid="${field}"])`)
      .locator("> .pointer-events-none svg");

    await expect(icon).toHaveCount(1);
    expect(await isDrawnOverItsField(icon), field).toBe(true);
  }
});

test.describe("an incident's slim bar of buttons", () => {
  // The menu's card, in a column as tall as the page.
  function sideMenu(page: Page): Locator {
    return page
      .getByRole("navigation", { name: "Pages in this section" })
      .locator("> div > div");
  }

  test("covers nothing that sticks under the top bar: the side menu, a table's header", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT, { pages: "records", width: 1280 });

    // Into the middle of the table, whose header then sticks.
    await page
      .getByRole("cell", { name: "Week 20", exact: true })
      .evaluate((cell: Element): void => {
        cell.scrollIntoView({ block: "center", behavior: "instant" });
      });
    await expect(slimBar(page)).toBeVisible();
    await settle(page);

    const [bar, slim, header, menu, overview]: Array<FrameBox> =
      await boxesInOneFrame([
        topSection(page),
        slimBar(page),
        page.getByRole("columnheader", { name: "Starts" }),
        sideMenu(page),
        sideMenu(page).getByRole("link", { name: "Overview", exact: true }),
      ]);

    expect(Math.abs(slim!.y - footOf(bar!))).toBeLessThanOrEqual(1);
    expect(Math.abs(header!.y - footOf(slim!))).toBeLessThanOrEqual(1);
    expect(Math.abs(menu!.y - footOf(slim!) - PANEL_GAP)).toBeLessThanOrEqual(
      1,
    );
    expect(overview!.y).toBeGreaterThan(footOf(slim!));
    // And its last entry is still in the window.
    expect(footOf(menu!)).toBeLessThanOrEqual(HEIGHT);

    await screenshot(page, "incident-1280");

    // Back at the top it is gone, and the menu has its place again.
    await scrollTo(page, 0);
    await expect(slimBar(page)).toHaveCount(0);
    await scrollTo(page, 200);
    await settle(page);

    const [barAgain, menuAgain]: Array<FrameBox> = await boxesInOneFrame([
      topSection(page),
      sideMenu(page),
    ]);

    expect(menuAgain!.y).toBeGreaterThanOrEqual(
      footOf(barAgain!) + PANEL_GAP - 1,
    );
  });

  test("comes as the card with the buttons goes behind the top bar, also once a banner has made that taller", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const banner of [0, 120]) {
      await open(page, INCIDENT, { pages: "records", width: 1280 });

      if (banner > 0) {
        await topSection(page).evaluate(
          (header: Element, height: number): void => {
            const note: HTMLDivElement = document.createElement("div");
            note.style.height = `${height}px`;
            note.textContent = "Scheduled maintenance of OneUptime on Sunday";
            header.prepend(note);
          },
          banner,
        );
      }

      await settle(page);

      const at: string = banner > 0 ? "with a banner" : "without a banner";
      const [bar, card]: Array<FrameBox> = await boxesInOneFrame([
        topSection(page),
        page.getByTestId("event-header"),
      ]);
      const cardIsGoneAt: number = footOf(card!) - footOf(bar!);

      // The last of the card still shows: its buttons are there.
      await scrollTo(page, cardIsGoneAt - 4);
      await settle(page);
      await expect(slimBar(page), at).toHaveCount(0);

      await scrollTo(page, cardIsGoneAt + 4);
      await expect(slimBar(page), at).toBeVisible();

      const [barNow, slim]: Array<FrameBox> = await boxesInOneFrame([
        topSection(page),
        slimBar(page),
      ]);

      expect(
        Math.abs(slim!.y - footOf(barNow!)),
        `${at}: the page shows between the two bars`,
      ).toBeLessThanOrEqual(1);

      // It stays while it would cover the card, and goes with the card back.
      await scrollTo(page, cardIsGoneAt - slim!.height + 4);
      await settle(page);
      await expect(slimBar(page), at).toBeVisible();

      await scrollTo(page, cardIsGoneAt - slim!.height - 4);
      await expect(slimBar(page), at).toHaveCount(0);
    }
  });

  /*
   * A browser tells what comes into the window and what leaves it. On a phone
   * the card's foot is still below the window as the page opens, and a jump
   * takes it to above the window without ever having been in it.
   */
  test("comes on a phone too, after a jump to the end of the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, INCIDENT, {
      pages: "records",
      width: 390,
      height: SMALL_PHONE_HEIGHT,
    });

    const [card]: Array<FrameBox> = await boxesInOneFrame([
      page.getByTestId("event-header"),
    ]);

    expect(footOf(card!), "the card fits in the window").toBeGreaterThan(
      SMALL_PHONE_HEIGHT,
    );
    await expect(slimBar(page)).toHaveCount(0);

    await scrollTo(page, FAR_DOWN * 10);
    await expect(slimBar(page)).toBeVisible();
    await settle(page);

    const [bar, slim]: Array<FrameBox> = await boxesInOneFrame([
      topSection(page),
      slimBar(page),
    ]);

    expect(Math.abs(slim!.y - footOf(bar!))).toBeLessThanOrEqual(1);
    await expectNoSidewaysScroll(page, { tolerance: 1 });
    await screenshot(page, "incident-390");

    await scrollTo(page, 0);
    await expect(slimBar(page)).toHaveCount(0);
  });
});
