import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { contrastOf, luminanceOf } from "../SuiteHelpers/Popups";
import { sideMenuAtRest } from "../SuiteHelpers/SideMenuAtRest";

/*
 * Whose page it is, once the page's title has scrolled away (#16337), in a
 * real browser with production's CSS and fonts.
 *
 * Scrolled down on an on-call schedule, nothing on the screen said which
 * schedule it was, and two of them can differ by their last word. The top
 * bar, the one part that never scrolls away, now says it, in room it has to
 * spare: after Home and the product, or on a phone in the product's place.
 * It covers nothing and moves nothing: the bar keeps its height, and what
 * sticks under it - a table's header, the side menu, the place a link lands
 * on, an incident's bar of buttons - stays where it was.
 *
 * The page is RecordPageFixture.js: the production header, product bar,
 * layouts and side menus, over enough of a page to scroll.
 */

const PROJECT_PATH: string = "/dashboard/00000000-0000-4000-8000-000000000001";
const SCHEDULES: string = `${PROJECT_PATH}/on-call-duty/schedules`;
const PRIMARY: string = `${SCHEDULES}/00000000-0000-4000-8000-000000000a01`;
const PRIMARY_NAME: string =
  "Alpha Service - Team X - Business Hours - Primary";
const SECONDARY_NAME: string =
  "Alpha Service - Team X - Business Hours - Secondary";
const LONGEST: string = `${SCHEDULES}/00000000-0000-4000-8000-000000000a03`;
const LONGEST_NAME: string =
  "Customer payments platform (EMEA, APAC) - Follow the sun, weekends and bank holidays - Escalation 02";
const INCIDENT: string = `${PROJECT_PATH}/incidents/00000000-0000-4000-8000-000000000b01`;
const INCIDENT_NAME: string = "Checkout API returning 502s across us-east-1";

// Nobody names these three: their page says what it read is called (#22183).
interface TelemetryRecord {
  what: string;
  address: string;
  name: RegExp;
}

const TELEMETRY: ReadonlyArray<TelemetryRecord> = [
  {
    what: "exception",
    address: `${PROJECT_PATH}/exceptions/00000000-0000-4000-8000-000000000c01`,
    name: /TypeError: Cannot read properties of undefined \(reading 'customerId'\) while pricing .*…/,
  },
  {
    what: "trace",
    address: `${PROJECT_PATH}/traces/view/4bf92f3577b34da6a3ce929d0e0e4736`,
    name: /GET \/api\/v1\/orders\/{orderId}\/items · checkout-api · .*(14:31:07|۱۴:۳۱:۰۷)/,
  },
  {
    what: "profile",
    address: `${PROJECT_PATH}/profiles/view/00000000-0000-4000-8000-000000000e01`,
    name: /CPU time · checkout-api · .*(14:31:07|۱۴:۳۱:۰۷)/,
  },
];

const HEIGHT: number = 800;
// Well past every title here, and past an incident's status panel.
const FAR_DOWN: number = 1500;
const MIN_TEXT_CONTRAST: number = 4.5;
// What an anchor and the side menu keep from the top bar: 1.5rem.
const GAP_UNDER_THE_BAR: number = 24;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/navigation-search",
);

interface OpenOptions {
  width: number;
  lang?: "de" | "fa";
  theme?: "dark";
  // How many products are pinned to the bar.
  pins?: number;
}

const pageErrors: Map<Page, Array<string>> = new Map();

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
    if (message.type() === "error") {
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
  options: OpenOptions,
): Promise<void> {
  await page.setViewportSize({ width: options.width, height: HEIGHT });

  const query: string = [
    "header=true",
    "records=true",
    options.lang ? `lang=${options.lang}` : "",
    options.theme ? `theme=${options.theme}` : "",
    options.pins ? `pins=${options.pins}` : "",
  ]
    .filter(Boolean)
    .join("&");

  await page.goto(`${address}?${query}`);
  await expect(title(page)).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  // Scrolled before that, the page would move with what still grows above.
  await sideMenuAtRest(page);
}

// The page's own title.
function title(page: Page): Locator {
  return page.locator("main h1");
}

// The header and the product bar, which stay at the top of the window.
function topSection(page: Page): Locator {
  return page.locator("header").first();
}

// What the top bar says of whose page it is.
function nameInTheBar(page: Page): Locator {
  return topSection(page).getByTestId("navbar-record-name");
}

function commandBar(page: Page): Locator {
  return page.getByTestId("event-sticky-command-bar");
}

async function scrollTo(page: Page, top: number): Promise<void> {
  await page.evaluate((to: number): void => {
    window.scrollTo({ top: to, behavior: "instant" });
  }, top);
}

async function scrolledTo(page: Page): Promise<number> {
  return page.evaluate((): number => {
    return Math.round(window.scrollY);
  });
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

/*
 * The name is drawn whole: nothing of it is cut off by its own box, and the
 * box is inside the bar and the window.
 */
async function expectNameWhole(page: Page, what: string): Promise<void> {
  const hidden: { sideways: number; down: number } = await nameInTheBar(
    page,
  ).evaluate((element: Element): { sideways: number; down: number } => {
    return {
      sideways: element.scrollWidth - element.clientWidth,
      down: element.scrollHeight - element.clientHeight,
    };
  });

  expect(hidden.sideways, `${what}: cut at its end`).toBeLessThanOrEqual(1);
  expect(hidden.down, `${what}: cut at its foot`).toBeLessThanOrEqual(1);
  await expectNameInsideTheBar(page, what);
}

async function expectNameInsideTheBar(page: Page, what: string): Promise<void> {
  const [name, bar]: Array<FrameBox> = (await boxesInOneFrame([
    nameInTheBar(page),
    topSection(page),
  ])) as [FrameBox, FrameBox];

  expect(name!.y, `${what}: over the bar`).toBeGreaterThanOrEqual(bar!.y);
  expect(name!.y + name!.height, `${what}: under the bar`).toBeLessThanOrEqual(
    bar!.y + bar!.height,
  );
  expect(name!.x, `${what}: past the window`).toBeGreaterThanOrEqual(0);
  expect(name!.x + name!.width, `${what}: past the window`).toBeLessThanOrEqual(
    page.viewportSize()!.width,
  );
}

// Cut short, a name loses its end and never its start, from right to left too.
async function expectStartInSight(name: Locator, what: string): Promise<void> {
  const outside: number = await name.evaluate((element: Element): number => {
    const text: Node = document
      .createTreeWalker(element, NodeFilter.SHOW_TEXT)
      .nextNode()!;
    const firstLetter: Range = document.createRange();
    firstLetter.setStart(text, 0);
    firstLetter.setEnd(text, 1);

    const letter: DOMRect = firstLetter.getBoundingClientRect();
    const box: DOMRect = element.getBoundingClientRect();

    return Math.max(box.left - letter.left, letter.right - box.right);
  });

  expect(outside, `${what}: its start is cut off`).toBeLessThanOrEqual(1);
}

// Everything one can press in the header and the product bar, as drawn.
async function controlsOfTheBar(page: Page): Promise<Array<FrameBox>> {
  return topSection(page).evaluate((element: Element): Array<FrameBox> => {
    return Array.from(element.querySelectorAll("a, button"))
      .map((control: Element): FrameBox => {
        const box: DOMRect = control.getBoundingClientRect();

        return {
          x: Math.round(box.x),
          y: Math.round(box.y),
          width: Math.round(box.width),
          height: Math.round(box.height),
        };
      })
      .filter((box: FrameBox): boolean => {
        return box.width > 0;
      });
  });
}

function overlaps(one: FrameBox, other: FrameBox): boolean {
  return (
    one.x < other.x + other.width &&
    other.x < one.x + one.width &&
    one.y < other.y + other.height &&
    other.y < one.y + one.height
  );
}

async function screenshot(
  page: Page,
  name: string,
  height: number = 420,
): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `record-name-${name}.png`),
    clip: { x: 0, y: 0, width: page.viewportSize()!.width, height: height },
    animations: "disabled",
  });
}

test.describe("whose page it is, in the top bar", () => {
  test("says it from the moment the page's title is gone until it is back, and moves nothing", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1280, 1024, 800]) {
      await open(page, PRIMARY, { width: width });
      await settle(page);

      const at: string = `at ${width}px`;
      const controls: Array<FrameBox> = await controlsOfTheBar(page);
      const [heading, bar]: Array<FrameBox> = await boxesInOneFrame([
        title(page),
        topSection(page),
      ]);
      const titleGoneAt: number =
        heading!.y + heading!.height - bar!.y - bar!.height;

      await expect(nameInTheBar(page)).toHaveCount(0);

      // The last of the title still shows: the page says it itself.
      await scrollTo(page, titleGoneAt - 4);
      await settle(page);
      await expect(nameInTheBar(page)).toHaveCount(0);

      await scrollTo(page, titleGoneAt + 4);
      await expect(nameInTheBar(page)).toContainText(PRIMARY_NAME);
      await expectNameWhole(page, at);

      await scrollTo(page, FAR_DOWN);
      await settle(page);
      await expect(nameInTheBar(page)).toContainText(PRIMARY_NAME);

      // It came and the page did not move, nor anything in the bar.
      expect(await scrolledTo(page), `${at}: the page jumped`).toBe(FAR_DOWN);
      expect(await controlsOfTheBar(page), `${at}: the bar moved`).toEqual(
        controls,
      );

      const [name]: Array<FrameBox> = await boxesInOneFrame([
        nameInTheBar(page),
      ]);

      for (const control of controls) {
        expect(
          overlaps(name!, control),
          `${at}: the name is drawn over ${JSON.stringify(control)}`,
        ).toBe(false);
      }

      await expectNoSidewaysScroll(page, { message: at });
      await screenshot(page, `${width}`);

      await scrollTo(page, 0);
      await expect(nameInTheBar(page)).toHaveCount(0);
      expect(await controlsOfTheBar(page), `${at}: back at the top`).toEqual(
        controls,
      );
    }
  });

  test("covers nothing that sticks under the bar: a table's header, the side menu", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, PRIMARY, { width: 1280 });

    const columnName: Locator = page.getByRole("columnheader", {
      name: "Starts",
    });
    // The menu's card, in a column as tall as the page.
    const sideMenu: Locator = page
      .getByRole("navigation", { name: "Pages in this section" })
      .locator("> div > div");

    // Into the middle of the table, whose header then sticks.
    await page
      .getByRole("cell", { name: "Week 20", exact: true })
      .evaluate((cell: Element): void => {
        cell.scrollIntoView({ block: "center", behavior: "instant" });
      });
    await expect(nameInTheBar(page)).toContainText(PRIMARY_NAME);
    await settle(page);

    const [bar, header, menu]: Array<FrameBox> = await boxesInOneFrame([
      topSection(page),
      columnName,
      sideMenu,
    ]);
    const barEndsAt: number = bar!.y + bar!.height;

    expect(Math.abs(header!.y - barEndsAt)).toBeLessThanOrEqual(1);
    expect(
      Math.abs(menu!.y - barEndsAt - GAP_UNDER_THE_BAR),
    ).toBeLessThanOrEqual(1);
    await screenshot(page, "table-header", HEIGHT);
  });

  test("leaves the place a link lands on in sight", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1280, 390]) {
      await open(page, PRIMARY, { width: width });

      const card: Locator = page.locator("#handoffs");

      // As a page brings it into view (Utils/PageAnchor).
      await card.evaluate((element: Element): void => {
        element.scrollIntoView({ block: "start", behavior: "instant" });
      });
      await expect(nameInTheBar(page)).toContainText(PRIMARY_NAME);
      await settle(page);

      const [bar, landedOn]: Array<FrameBox> = await boxesInOneFrame([
        topSection(page),
        card,
      ]);

      expect(
        Math.round(landedOn!.y - bar!.y - bar!.height),
        `how far under the bar the card is, at ${width}px`,
      ).toBe(GAP_UNDER_THE_BAR);
    }
  });

  test("is under a dialog, as the rest of the bar is", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, PRIMARY, { width: 1280 });
    await scrollTo(page, FAR_DOWN);
    await expect(nameInTheBar(page)).toContainText(PRIMARY_NAME);

    const isInReach: () => Promise<boolean> = async (): Promise<boolean> => {
      return nameInTheBar(page).evaluate((element: Element): boolean => {
        const box: DOMRect = element.getBoundingClientRect();
        const shown: Element | null = document.elementFromPoint(
          box.x + box.width / 2,
          box.y + box.height / 2,
        );

        return element.contains(shown);
      });
    };

    expect(await isInReach()).toBe(true);

    await page.getByRole("button", { name: "Remove a turn" }).click();
    await expect(page.getByRole("dialog")).toBeVisible();
    await expect.poll(isInReach).toBe(false);
  });

  test("a name of 100 characters is whole beside no or two pinned products, and beside five it takes none of their room", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const { pins, width, isWhole } of [
      { pins: 0, width: 1280, isWhole: true },
      { pins: 0, width: 800, isWhole: true },
      { pins: 2, width: 1280, isWhole: true },
      { pins: 5, width: 1280, isWhole: false },
      { pins: 5, width: 800, isWhole: false },
    ]) {
      await open(page, LONGEST, { width: width, pins: pins });

      const what: string = `${pins} pinned, at ${width}px`;
      const pinned: Locator = topSection(page).getByRole("link", {
        name: "Monitors",
      });

      if (pins > 0) {
        await expect(pinned).toBeVisible();
      }

      await settle(page);

      const controls: Array<FrameBox> = await controlsOfTheBar(page);

      await scrollTo(page, FAR_DOWN);
      await expect(nameInTheBar(page)).toContainText(LONGEST_NAME);
      await settle(page);

      if (isWhole) {
        await expectNameWhole(page, what);
      }

      await expectNameInsideTheBar(page, what);
      expect(await controlsOfTheBar(page), what).toEqual(controls);
      // The whole of it, under the pointer.
      await expect(nameInTheBar(page)).toHaveAttribute(
        "title",
        `On-Call Schedule - ${LONGEST_NAME}`,
      );
      await expectNoSidewaysScroll(page, { message: what });
      await screenshot(page, `long-${pins}-pins-${width}`);
    }
  });

  test("on a phone it stands in the product's place, whose button is still the product's", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const { address, name, width } of [
      { address: PRIMARY, name: PRIMARY_NAME, width: 390 },
      { address: PRIMARY, name: PRIMARY_NAME, width: 320 },
      { address: LONGEST, name: LONGEST_NAME, width: 390 },
    ]) {
      await open(page, address, { width: width });

      const what: string = `${name}, at ${width}px`;
      const product: Locator = topSection(page).getByRole("button", {
        name: "On-Call",
        exact: true,
      });
      const [bar]: Array<FrameBox> = await boxesInOneFrame([topSection(page)]);

      await expect(product).toBeVisible();
      await expect(nameInTheBar(page)).toHaveCount(0);

      await scrollTo(page, FAR_DOWN);
      await expect(nameInTheBar(page)).toContainText(name);
      await expectNameInsideTheBar(page, what);

      if (address === PRIMARY) {
        await expectNameWhole(page, what);
      }

      // Still named, for a screen reader, after the product it opens.
      await expect(product).toHaveCount(1);
      expect(await scrolledTo(page), what).toBe(FAR_DOWN);

      const [after]: Array<FrameBox> = await boxesInOneFrame([
        topSection(page),
      ]);

      expect(after!.height, `${what}: the bar's height`).toBe(bar!.height);
      await expectNoSidewaysScroll(page, { message: what });
      await screenshot(
        page,
        `phone-${width}${address === LONGEST ? "-long" : ""}`,
      );
      await expectNoAxeViolations(page, { include: ["header"], message: what });

      // The menu it opens is the one it always opened.
      await nameInTheBar(page).click();
      await expect(page.getByTestId("mobile-nav-menu")).toBeVisible();
    }
  });

  test("reads as well in the dark, and from right to left", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const { width, lang, theme } of [
      { width: 1280, theme: "dark" },
      { width: 390, theme: "dark" },
      { width: 1280, lang: "fa" },
      { width: 390, lang: "fa" },
      { width: 1280, lang: "de" },
    ] as Array<OpenOptions>) {
      await open(page, PRIMARY, {
        width: width,
        ...(lang ? { lang: lang } : {}),
        ...(theme ? { theme: theme } : {}),
      });
      await scrollTo(page, FAR_DOWN);
      await expect(nameInTheBar(page)).toContainText(PRIMARY_NAME);

      const what: string = `${lang || "en"} ${theme || "light"} ${width}px`;

      await expectNameWhole(page, what);

      const colors: { words: Array<string>; behind: string } =
        await nameInTheBar(page).evaluate(
          (element: Element): { words: Array<string>; behind: string } => {
            let at: Element | null = element;
            let behind: string = "rgb(255, 255, 255)";

            while (at) {
              const color: string = window.getComputedStyle(at).backgroundColor;

              if (color !== "rgba(0, 0, 0, 0)" && color !== "transparent") {
                behind = color;
                break;
              }

              at = at.parentElement;
            }

            return {
              // The name, and what it is a name of before it.
              words: [element, ...Array.from(element.children)].map(
                (part: Element): string => {
                  return window.getComputedStyle(part).color;
                },
              ),
              behind: behind,
            };
          },
        );

      // Measured on a page as dark, or as light, as it was asked to be.
      expect(luminanceOf(colors.behind) < 0.1, `${what}: the bar is dark`).toBe(
        theme === "dark",
      );

      for (const color of colors.words) {
        expect(contrastOf(color, colors.behind), what).toBeGreaterThanOrEqual(
          MIN_TEXT_CONTRAST,
        );
      }

      if (lang === "fa") {
        // After the product, which in Persian is to its left.
        const [name, product]: Array<FrameBox> = await boxesInOneFrame([
          nameInTheBar(page),
          topSection(page).locator("nav svg").first(),
        ]);

        expect(name!.x + name!.width, what).toBeLessThanOrEqual(product!.x);
      }

      await screenshot(page, `${lang || "en"}-${theme || "light"}-${width}`);
    }
  });

  test("follows the person from record to record, and says nothing on a page of none", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, PRIMARY, { width: 1280 });
    await scrollTo(page, FAR_DOWN);
    await expect(nameInTheBar(page)).toContainText(PRIMARY_NAME);

    await page.getByRole("link", { name: "The other schedule" }).click();
    await expect(title(page)).toContainText(SECONDARY_NAME);
    await scrollTo(page, FAR_DOWN);
    await expect(nameInTheBar(page)).toContainText(SECONDARY_NAME);
    await expect(nameInTheBar(page)).not.toContainText(PRIMARY_NAME);

    await page.getByRole("link", { name: "All schedules" }).click();
    await expect(title(page)).toHaveText("On-Call Schedules");
    await scrollTo(page, FAR_DOWN);
    await settle(page);
    await expect(nameInTheBar(page)).toHaveCount(0);
  });

  for (const { what, address, name } of TELEMETRY) {
    test(`says which ${what} it is, as the trail and the browser's tab do`, async ({
      page,
    }: {
      page: Page;
    }) => {
      for (const options of [
        { width: 1280 },
        { width: 1280, theme: "dark" },
        { width: 1280, lang: "fa" },
        { width: 390 },
        { width: 390, lang: "fa" },
      ] as Array<OpenOptions>) {
        await open(page, address, options);

        const drawn: string = `${options.lang || "en"}-${options.theme || "light"}-${options.width}`;
        const inTheTrail: Locator = page.getByTestId("breadcrumb-record-name");

        await expect(inTheTrail).toContainText(name);
        await expect(page).toHaveTitle(new RegExp(`^${name.source}`));
        await expectStartInSight(inTheTrail, drawn);
        await screenshot(page, `${what}-trail-${drawn}`);

        await scrollTo(page, FAR_DOWN);
        await expect(nameInTheBar(page)).toContainText(name);
        await expectNameInsideTheBar(page, drawn);
        await expectNoSidewaysScroll(page, { message: drawn });
        await screenshot(page, `${what}-${drawn}`);
      }
    });
  }
});

test.describe("an incident's bar of buttons, under it", () => {
  test("starts where the top bar ends, and does not say the name a second time", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1280, 1024, 800, 390]) {
      await open(page, INCIDENT, { width: width });
      await expect(commandBar(page)).toHaveCount(0);

      await scrollTo(page, FAR_DOWN);
      await expect(commandBar(page)).toBeVisible();
      await expect(nameInTheBar(page)).toContainText(
        `INC-1042 ${INCIDENT_NAME}`,
      );

      const at: string = `at ${width}px`;

      await expectNameWhole(page, at);
      await expect(commandBar(page)).toContainText("INC-1042");
      await expect(commandBar(page)).not.toContainText(INCIDENT_NAME);

      const [bar, commands]: Array<FrameBox> = await boxesInOneFrame([
        topSection(page),
        commandBar(page),
      ]);

      // Among blocks kept apart by margins, and with none of its own.
      expect(
        Math.abs(commands!.y - bar!.y - bar!.height),
        `${at}: the page shows between the two bars`,
      ).toBeLessThanOrEqual(1);

      for (const name of ["Acknowledge", "Resolve"]) {
        await expect(
          commandBar(page).getByRole("button", { name: name }),
        ).toBeInViewport({ ratio: 1 });
      }

      // The room the name gave back: what state it is in and how bad, whole.
      if (width >= 800) {
        for (const pill of ["Identified", "Critical Incident"]) {
          await expect(
            commandBar(page).getByText(pill, { exact: true }),
          ).toBeInViewport({ ratio: 1 });
        }
      }

      await expectNoSidewaysScroll(page, { message: at });
      await screenshot(page, `incident-${width}`);
    }
  });
});
