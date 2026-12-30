import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { contrastOf, expectDrawnWhole } from "../SuiteHelpers/Popups";

/*
 * What the bell says is waiting, and for whom (#16253, #16262), in a real
 * browser with production's CSS and fonts.
 *
 * The bell's badge counted kinds of notification, so four incidents and
 * three alerts read "2", and its panel said "4 Active Incidents" of what
 * was only not acknowledged, whoever's it was. Now a red number is how many
 * unacknowledged incidents, alerts and episodes wait for the reader; when
 * only others have some, the bell carries a dot and no number; and when all
 * is acknowledged it carries nothing. The panel puts the reader's own first
 * and others' below it, in plain colours, and each line opens the list of
 * exactly what it counted.
 *
 * ?bell= says whose the work is (BELL_STATES in HeaderFixture.js).
 */

const PROJECT_PATH: string = "/dashboard/00000000-0000-4000-8000-000000000001";
const HEIGHT: number = 760;
// Text that small has to stand out this much from what is behind it.
const MIN_TEXT_CONTRAST: number = 4.5;
// The least a mark that is no text has to.
const MIN_MARK_CONTRAST: number = 3;
const MIN_TOUCH_TARGET_IN_PX: number = 44;
// A row links to its incident twice: by its number, and by its title.
const INCIDENT_NUMBER: RegExp = /^INC-\d+$/;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/navigation-search",
);
const LOCALES: string = path.resolve(
  __dirname,
  "../../App/FeatureSet/Dashboard/src/Locales",
);

type Language = "en" | "de" | "ar" | "fa";
type BellState = "yours" | "others" | "quiet" | "storm";
type LocaleTree = { [key: string]: string | LocaleTree };

interface OpenOptions {
  bell: BellState;
  width: number;
  lang?: Language;
  theme?: "dark";
  // The page under the header, and the view its list opens on: Home's.
  path?: string;
  view?: string;
}

const pageErrors: Map<Page, Array<string>> = new Map();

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

function wordsIn(language: Language): (key: string) => string {
  const locale: LocaleTree = JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${language}.json`), "utf8"),
  ) as LocaleTree;

  return (key: string): string => {
    return locale[key] as string;
  };
}

async function open(page: Page, options: OpenOptions): Promise<Locator> {
  const language: Language = options.lang || "en";

  await page.setViewportSize({ width: options.width, height: HEIGHT });
  await page.goto(
    `${options.path || `${PROJECT_PATH}/home`}?header=true&bell=${options.bell}&lang=${language}${options.theme ? `&theme=${options.theme}` : ""}${options.view ? `&view=${options.view}` : ""}`,
  );
  await expect(page.getByTestId("dashboard-top-section")).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });

  return page.getByTestId("dashboard-top-section").getByRole("button", {
    name: wordsIn(language)("View notifications"),
    exact: true,
  });
}

/*
 * The page at another width. Loading it is most of what a case takes, so a
 * case loads one page and goes through the widths on it (#22185).
 */
async function resize(page: Page, width: number): Promise<void> {
  await page.setViewportSize({ width: width, height: HEIGHT });
  await expect
    .poll(async () => {
      return page.evaluate(() => {
        return window.innerWidth;
      });
    })
    .toBe(width);
}

async function screenshot(
  page: Page,
  name: string,
  height: number = 520,
): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `header-bell-${name}.png`),
    clip: { x: 0, y: 0, width: page.viewportSize()!.width, height: height },
    animations: "disabled",
  });
}

function count(page: Page): Locator {
  return page.getByTestId("notification-bell-count");
}

function dot(page: Page): Locator {
  return page.getByTestId("notification-bell-dot");
}

function panel(page: Page): Locator {
  return page.getByTestId("notification-bell-dropdown");
}

function item(page: Page, id: string): Locator {
  return page.getByTestId(`notification-bell-item-${id}`);
}

// The views above the list a line opens, and the titles in the list.
function view(page: Page, name: string): Locator {
  return page.getByTestId(`active-records-view-${name}`);
}

function rowTitles(page: Page): Locator {
  return page
    .locator("main a[href*='/incidents/']")
    .filter({ hasNotText: INCIDENT_NUMBER });
}

// The colour behind an element: its own, or that of the nearest around it.
async function colorBehind(element: Locator): Promise<string> {
  return element.evaluate((start: Element): string => {
    let at: Element | null = start;

    while (at) {
      const color: string = window.getComputedStyle(at).backgroundColor;

      if (color !== "rgba(0, 0, 0, 0)" && color !== "transparent") {
        return color;
      }

      at = at.parentElement;
    }

    return "rgb(255, 255, 255)";
  });
}

async function styleOf(
  element: Locator,
  property: "color" | "backgroundColor",
): Promise<string> {
  return element.evaluate(
    (node: Element, name: "color" | "backgroundColor"): string => {
      return window.getComputedStyle(node)[name];
    },
    property,
  );
}

// The panel's headings and the lines under them, as they are read.
async function linesOf(page: Page): Promise<Array<string>> {
  return panel(page).evaluate((element: Element): Array<string> => {
    return Array.from(
      element.querySelectorAll(
        "[data-testid^='notification-bell-item-'], [data-testid='notification-bell-section-title']",
      ),
    )
      .filter((line: Element): boolean => {
        return !line.getAttribute("data-testid")!.endsWith("-description");
      })
      .map((line: Element): string => {
        // As written: the page draws a heading in capitals.
        return Array.from(line.querySelectorAll("span.block"))
          .concat(line.querySelector("span.block") ? [] : [line])
          .map((part: Element): string => {
            return part.textContent || "";
          })
          .join(" / ");
      });
  });
}

const LOOKS: Array<{
  label: string;
  lang: Language;
  theme?: "dark";
  // How the language writes four.
  four?: string;
}> = [
  { label: "in English, light", lang: "en" },
  { label: "in English, dark", lang: "en", theme: "dark" },
  { label: "in German, light", lang: "de" },
  {
    label: "in Persian, dark, right to left",
    lang: "fa",
    theme: "dark",
    four: "۴",
  },
  { label: "in Arabic, light, right to left", lang: "ar" },
];

test.describe("the bell, by whose work waits", () => {
  // The widths are set here, on the desktop project; touch is below.
  test.skip(({ isMobile }: { isMobile: boolean }): boolean => {
    return isMobile;
  });

  test("a red number for what is the reader's or nobody's, and the panel says which is whose", async ({
    page,
  }: {
    page: Page;
  }) => {
    const bell: Locator = await open(page, { bell: "yours", width: 1280 });

    // Three incidents and one alert: never the other six, nor the exceptions.
    await expect(count(page)).toHaveText("4");
    await expect(dot(page)).toHaveCount(0);
    await expect(bell).toHaveAccessibleDescription(
      "4 items are waiting for you.",
    );

    await bell.click();

    expect(await linesOf(page)).toEqual([
      "Waiting for you",
      "3 Unacknowledged Incidents / 1 has no owner",
      "1 Unacknowledged Alert",
      "Waiting for others",
      "2 Unacknowledged Incidents",
      "3 Unacknowledged Alerts",
      "1 Unacknowledged Alert Episode",
      "In this project",
      "7 Unresolved Exceptions",
    ]);
    // All of it in sight on a laptop: nobody has to scroll to know.
    await expect(item(page, "unresolvedExceptions")).toBeInViewport({
      ratio: 1,
    });

    // Others' lines stand back: no red, and no tint behind them.
    await expect(item(page, "incidentsForOthers")).toHaveCSS(
      "background-color",
      "rgb(255, 255, 255)",
    );
    await expect(item(page, "incidents")).toHaveCSS(
      "background-color",
      "rgb(254, 242, 242)",
    );
  });

  test("each line opens the list of exactly what it counted", async ({
    page,
  }: {
    page: Page;
  }) => {
    const bell: Locator = await open(page, { bell: "yours", width: 1280 });

    for (const [id, address, view] of [
      ["incidents", "/dashboard/active-incidents", "waiting-for-you"],
      [
        "incidentsForOthers",
        "/dashboard/active-incidents",
        "waiting-for-others",
      ],
      ["alerts", "/dashboard/active-alerts", "waiting-for-you"],
      [
        "alertEpisodesForOthers",
        "/dashboard/active-alert-episodes",
        "waiting-for-others",
      ],
    ] as Array<[string, string, string]>) {
      await bell.click();
      await item(page, id).click();

      await expect(page.getByTestId("current-route")).toHaveText(address);
      await expect(page.getByTestId("current-search")).toHaveText(
        `?view=${view}`,
      );
      await expect(panel(page)).toHaveCount(0);

      // The next line is opened from Home too.
      await page.goBack();
      await expect(page.getByTestId("current-route")).toHaveText(
        `${PROJECT_PATH}/home`,
      );
    }
  });

  test("the list has as many as its line said, and its views tell whose each is", async ({
    page,
  }: {
    page: Page;
  }) => {
    const bell: Locator = await open(page, { bell: "yours", width: 1280 });

    await bell.click();
    await item(page, "incidents").click();

    await expect(rowTitles(page)).toHaveText([
      "Checkout fails for customers in Europe",
      "Card payments are declined at random",
      "Search returns no products",
    ]);
    await expect(view(page, "waiting-for-you")).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expect(
      page.locator("[data-testid^='active-records-view-']"),
    ).toHaveText([
      "All6",
      "Not acknowledged5",
      "Waiting for you3",
      "Waiting for others2",
    ]);

    await view(page, "waiting-for-others").click();
    await expect(rowTitles(page)).toHaveText([
      "Refunds take longer than a day to arrive",
      "Warehouse sync is four hours behind",
    ]);
    // Kept in the address, for a reload and for whoever it is sent to.
    expect(new URL(page.url()).search).toBe("?view=waiting-for-others");

    // Another line of the bell, while the list is open: that line's view.
    await bell.click();
    await item(page, "incidents").click();
    await expect(rowTitles(page)).toHaveCount(3);

    await view(page, "all").click();
    await expect(rowTitles(page)).toHaveCount(6);
    expect(new URL(page.url()).search).toBe("");
  });

  for (const look of LOOKS) {
    test(`${look.label}: the list's views fit, on a phone and on a desktop`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, {
        bell: "yours",
        width: 1280,
        lang: look.lang,
        path: "/dashboard/active-incidents",
        view: "waiting-for-you",
        ...(look.theme ? { theme: look.theme } : {}),
      });

      for (const width of [1280, 768, 390, 320]) {
        await resize(page, width);
        await expect(rowTitles(page).first()).toBeVisible();
        // First, as it waits for the page to settle at its width.
        await expectNoSidewaysScroll(page, {
          message: `the list at ${width}px`,
          soft: true,
        });

        for (const each of [
          "all",
          "not-acknowledged",
          "waiting-for-you",
          "waiting-for-others",
        ]) {
          const button: Locator = view(page, each);
          const what: string = `${each} at ${width}px`;

          // Soft, so that one run names every width that fails.
          await expect.soft(button, what).toBeInViewport({ ratio: 1 });
          expect
            .soft(
              await button.evaluate((element: Element): boolean => {
                return element.scrollWidth > element.clientWidth;
              }),
              `${what}: its words cut off`,
            )
            .toBe(false);
          expect
            .soft(
              contrastOf(
                await styleOf(button, "color"),
                await colorBehind(button),
              ),
              what,
            )
            .toBeGreaterThanOrEqual(MIN_TEXT_CONTRAST);
        }

        if (width !== 768) {
          await expectNoAxeViolations(page, {
            include: ["main"],
            message: `the list at ${width}px`,
          });
          await screenshot(
            page,
            `list-${look.lang}${look.theme ? `-${look.theme}` : ""}-${width}`,
            HEIGHT,
          );
        }
      }
    });
  }

  test("only others have some: a dot, and no number", async ({
    page,
  }: {
    page: Page;
  }) => {
    const bell: Locator = await open(page, { bell: "others", width: 1280 });

    await expect(dot(page)).toBeVisible();
    await expect(dot(page)).toBeEmpty();
    await expect(count(page)).toHaveCount(0);
    await expect(bell).toHaveAccessibleDescription(
      "Nothing is waiting for you, but there are other notifications.",
    );
    await screenshot(page, "others-closed");

    await bell.click();

    expect(await linesOf(page)).toEqual([
      "Waiting for others",
      "2 Unacknowledged Incidents",
      "3 Unacknowledged Alerts",
    ]);
    await screenshot(page, "others");
  });

  test("everything acknowledged: nothing on the bell, and its panel says so", async ({
    page,
  }: {
    page: Page;
  }) => {
    const bell: Locator = await open(page, { bell: "quiet", width: 1280 });

    await expect(count(page)).toHaveCount(0);
    await expect(dot(page)).toHaveCount(0);
    await expect(bell).toHaveAccessibleDescription("");

    await bell.click();

    await expect(page.getByTestId("notification-bell-empty")).toHaveText(
      "You're all caught upNo incident or alert is waiting to be acknowledged.",
    );
    await screenshot(page, "quiet");
  });

  test("an alert storm: 99+ on the bell, and the whole number in the panel", async ({
    page,
  }: {
    page: Page;
  }) => {
    const bell: Locator = await open(page, { bell: "storm", width: 390 });

    await expect(count(page)).toHaveText("99+");
    await expect(bell).toHaveAccessibleDescription(
      "1,240 items are waiting for you.",
    );
    await expectNoSidewaysScroll(page, { message: "an alert storm at 390px" });

    await bell.click();

    // Every one of them is nobody's: a line that says so of each says nothing.
    expect(await linesOf(page)).toEqual([
      "Waiting for you",
      "1,240 Unacknowledged Alerts",
    ]);
    await screenshot(page, "storm-390");
  });

  for (const look of LOOKS) {
    test(`${look.label}: the number and every line can be read, on a phone and on a desktop`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const say: (key: string) => string = wordsIn(look.lang);
      const bell: Locator = await open(page, {
        bell: "yours",
        width: 1280,
        lang: look.lang,
        ...(look.theme ? { theme: look.theme } : {}),
      });

      for (const width of [1280, 768, 390]) {
        await resize(page, width);
        await expect(count(page)).toHaveText(look.four || "4");
        expect(
          contrastOf(
            await styleOf(count(page), "color"),
            await styleOf(count(page), "backgroundColor"),
          ),
          "the number on its red",
        ).toBeGreaterThanOrEqual(MIN_TEXT_CONTRAST);

        // Over the bell's corner, inside the header's 64px row.
        const [number, button] = (await boxesInOneFrame([
          count(page),
          bell,
        ])) as [FrameBox, FrameBox];
        expect(number.y).toBeGreaterThanOrEqual(0);
        expect(number.width).toBeLessThan(button.width);

        await bell.click();
        await expectDrawnWhole(
          panel(page),
          `the panel at ${width}px, ${look.label}`,
        );
        await expect(panel(page)).toContainText(say("Waiting for you"));
        await expect(panel(page)).toContainText(say("Waiting for others"));
        await expect(panel(page)).toContainText(say("In this project"));

        for (const id of [
          "incidents",
          "incidents-description",
          "alerts",
          "incidentsForOthers",
          "alertsForOthers",
          "alertEpisodesForOthers",
        ]) {
          const line: Locator = item(page, id);
          const words: Locator = id.endsWith("-description")
            ? line
            : line.locator("span.text-sm");

          expect(
            contrastOf(await styleOf(words, "color"), await colorBehind(words)),
            `${id} at ${width}px, ${look.label}`,
          ).toBeGreaterThanOrEqual(MIN_TEXT_CONTRAST);
        }

        await expectNoSidewaysScroll(page, {
          message: `the panel open at ${width}px`,
        });

        if (width !== 768) {
          await expectNoAxeViolations(page, {
            include: [
              '[data-testid="dashboard-top-section"]',
              '[data-testid="notification-bell-dropdown"]',
            ],
            message: `the bell and its panel at ${width}px, ${look.label}`,
          });
          await screenshot(
            page,
            `yours-${look.lang}${look.theme ? `-${look.theme}` : ""}-${width}`,
          );
        }

        // The next width opens it anew.
        await bell.click();
        await expect(panel(page)).toHaveCount(0);
      }
    });

    test(`${look.label}: the dot stands out from the header behind it`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, {
        bell: "others",
        width: 390,
        lang: look.lang,
        ...(look.theme ? { theme: look.theme } : {}),
      });
      expect(
        contrastOf(
          await styleOf(dot(page), "backgroundColor"),
          await colorBehind(page.getByTestId("dashboard-top-section")),
        ),
        "the dot on the header",
      ).toBeGreaterThanOrEqual(MIN_MARK_CONTRAST);
      await screenshot(
        page,
        `dot-${look.lang}${look.theme ? `-${look.theme}` : ""}-390`,
      );
    });
  }
});

test("on a phone each line is tall enough for a finger", async ({
  page,
  isMobile,
}: {
  page: Page;
  isMobile: boolean;
}) => {
  test.skip(!isMobile, "the mobile project has the touch screen");

  const bell: Locator = await open(page, { bell: "yours", width: 390 });

  await bell.tap();

  for (const box of await boxesInOneFrame([
    item(page, "incidents"),
    item(page, "alerts"),
    item(page, "incidentsForOthers"),
    item(page, "unresolvedExceptions"),
  ])) {
    // To the pixel: on a phone's screen 44 is measured as 43.99997.
    expect(Math.round(box.height)).toBeGreaterThanOrEqual(
      MIN_TOUCH_TARGET_IN_PX,
    );
  }

  await item(page, "alertsForOthers").tap();
  await expect(page.getByTestId("current-route")).toHaveText(
    "/dashboard/active-alerts",
  );
});
