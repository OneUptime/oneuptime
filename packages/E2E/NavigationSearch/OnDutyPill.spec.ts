import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { contrastOf } from "../SuiteHelpers/Popups";

/*
 * On duty, in the top bar (#16254), in a real browser with production's CSS
 * and fonts.
 *
 * That someone is on call was a line of the notification bell, seen by
 * whoever opened it. It is a state, not a notification: a small green pill
 * now stands before the bell for as long as it lasts, and opens My On-Call
 * Policies. From 1280px it says "On duty"; in a narrower bar it is its icon
 * alone, so that the project's name keeps its room, and a screen reader hears
 * the same words.
 *
 * ?duty=on puts the reader on duty for two policies (ON_DUTY in
 * HeaderFixture.js).
 */

const PROJECT_PATH: string = "/dashboard/00000000-0000-4000-8000-000000000001";
const PROJECT_NAME: string = "Acme Commerce Production";
const FIRST_WORD: string = "Acme";
const HEIGHT: number = 760;
// The header's row: Common's Header is h-16.
const HEADER_HEIGHT_IN_PX: number = 64;
// Tailwind's md, from which the header has Search and Help beside the pill.
const TABLET_STARTS_AT: number = 768;
// Tailwind's xl, from which the pill has its words.
const WORDS_START_AT: number = 1280;
/*
 * The narrowest phone whose bar has room for the project's first word beside
 * the mark, the pill, the bell and the profile button. On a 320px one the
 * name is down to its first letter, and whole once the picker is open.
 */
const FIRST_WORD_STARTS_AT: number = 390;
const MIN_TEXT_CONTRAST: number = 4.5;
// Between two buttons of the header: a finger gets 44px for each of them.
const GAP_IN_PX: number = 8;
const WIDTHS: Array<number> = [1280, 1024, 768, 390, 320];

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/navigation-search",
);
const LOCALES: string = path.resolve(
  __dirname,
  "../../App/FeatureSet/Dashboard/src/Locales",
);

type Language = "en" | "de" | "fr" | "ar" | "fa";
type LocaleTree = { [key: string]: string | LocaleTree };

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

async function open(
  page: Page,
  options: {
    width?: number;
    lang?: Language;
    theme?: "dark" | undefined;
    isOffDuty?: boolean;
  } = {},
): Promise<void> {
  if (options.width) {
    await page.setViewportSize({ width: options.width, height: HEIGHT });
  }

  await page.goto(
    `${PROJECT_PATH}/home?header=true&bell=yours&lang=${options.lang || "en"}${options.isOffDuty ? "" : "&duty=on"}${options.theme ? `&theme=${options.theme}` : ""}`,
  );
  await expect(page.getByTestId("dashboard-top-section")).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
}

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
  height: number = 140,
): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `header-on-duty-${name}.png`),
    clip: { x: 0, y: 0, width: page.viewportSize()!.width, height: height },
    animations: "disabled",
  });
}

function pill(page: Page): Locator {
  return page.getByTestId("on-duty-pill");
}

function picker(page: Page): Locator {
  return page
    .getByTestId("dashboard-top-section")
    .getByRole("button", { name: PROJECT_NAME });
}

function bell(page: Page, language: Language): Locator {
  return page.getByTestId("dashboard-top-section").getByRole("button", {
    name: wordsIn(language)("View notifications"),
    exact: true,
  });
}

/*
 * Whether the picker still shows the project's first word, and the ellipsis
 * the browser draws where it cuts the name, both in the name's own font.
 */
async function roomForFirstWord(
  page: Page,
): Promise<{ shown: number; needed: number }> {
  return picker(page)
    .locator("span.truncate")
    .evaluate(
      (name: Element, firstWord: string): { shown: number; needed: number } => {
        const text: Node = name.firstChild!;
        const range: Range = document.createRange();
        range.setStart(text, 0);
        range.setEnd(text, firstWord.length);

        const context: CanvasRenderingContext2D = document
          .createElement("canvas")
          .getContext("2d")!;
        context.font = window.getComputedStyle(name).font;

        return {
          shown: (name as HTMLElement).clientWidth,
          needed:
            range.getBoundingClientRect().width +
            context.measureText("…").width,
        };
      },
      FIRST_WORD,
    );
}

const LOOKS: Array<{ label: string; lang: Language; theme?: "dark" }> = [
  { label: "in English, light", lang: "en" },
  { label: "in English, dark", lang: "en", theme: "dark" },
  { label: "in German, light", lang: "de" },
  { label: "in French, light, the longest", lang: "fr" },
  { label: "in Persian, dark, right to left", lang: "fa", theme: "dark" },
  { label: "in Arabic, light, right to left", lang: "ar" },
];

test.describe("on duty, in the top bar", () => {
  // The widths are set here, on the desktop project; touch is below.
  test.skip(({ isMobile }: { isMobile: boolean }): boolean => {
    return isMobile;
  });

  test("off duty there is nothing to see", async ({ page }: { page: Page }) => {
    await open(page, { width: 1280, isOffDuty: true });

    await expect(bell(page, "en")).toBeVisible();
    await expect(pill(page)).toHaveCount(0);
  });

  test("the pill says for how many policies, opens them, and the bell has no line for it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1280 });

    await expect(pill(page)).toHaveAccessibleName("On duty");

    await pill(page).hover();
    const tooltip: Locator = page.getByRole("tooltip");
    // Two policies: the one that pages them by name and by schedule is one.
    await expect(tooltip).toHaveText("On duty for 2 policies");
    await expect(tooltip).toBeInViewport({ ratio: 1 });
    await screenshot(page, "tooltip");

    await bell(page, "en").click();
    await expect(page.getByTestId("notification-bell-dropdown")).toBeVisible();
    await expect(
      page.getByTestId("notification-bell-dropdown"),
    ).not.toContainText("On duty");
    await page.keyboard.press("Escape");

    await pill(page).click();
    await expect(page.getByTestId("current-route")).toHaveText(
      "/dashboard/my-on-call-policies",
    );
    // Still on duty, on whichever page.
    await expect(pill(page)).toBeVisible();
  });

  // At 1024px it is its icon alone, and only the pointer was told more (#22182).
  test("the keyboard reaches it right before the bell, with a ring to see, and is told what it stands for", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1024 });

    await bell(page, "en").focus();
    await page.keyboard.press("Shift+Tab");

    await expect(pill(page)).toBeFocused();
    await expect(pill(page)).not.toHaveCSS("box-shadow", "none");
    await expect(page.getByRole("tooltip")).toHaveText([
      "On duty for 2 policies",
    ]);
    await expect(page.getByRole("tooltip")).toBeInViewport({ ratio: 1 });

    await page.keyboard.press("Enter");
    await expect(page.getByTestId("current-route")).toHaveText(
      "/dashboard/my-on-call-policies",
    );
  });

  for (const look of LOOKS) {
    test(`${look.label}: at every width it stands before the bell on one row, readable, and the project's name keeps its room`, async ({
      page,
    }: {
      page: Page;
    }) => {
      // The bar at five widths, each with its accessibility check.
      test.slow();

      const words: (key: string) => string = wordsIn(look.lang);
      const isRightToLeft: boolean = look.lang === "fa" || look.lang === "ar";

      await open(page, {
        width: WIDTHS[0]!,
        lang: look.lang,
        theme: look.theme,
      });

      for (const width of WIDTHS) {
        await resize(page, width);

        await expect(pill(page)).toBeVisible();
        await expect(pill(page)).toHaveAccessibleName(words("On duty"));

        const [project, duty, bellBox] = await boxesInOneFrame([
          picker(page),
          pill(page),
          bell(page, look.lang),
        ]);
        const inReadingOrder: Array<FrameBox> = [project!, duty!, bellBox!].map(
          (box: FrameBox): FrameBox => {
            return isRightToLeft
              ? { ...box, x: width - box.x - box.width }
              : box;
          },
        );

        for (let index: number = 0; index < 3; index++) {
          const box: FrameBox = inReadingOrder[index]!;

          expect(box.x, `at ${width}px`).toBeGreaterThan(0);
          expect(box.x + box.width, `at ${width}px`).toBeLessThan(width);
          expect(
            box.y + box.height,
            `at ${width}px, inside the header's row`,
          ).toBeLessThanOrEqual(HEADER_HEIGHT_IN_PX);

          if (index > 0) {
            const before: FrameBox = inReadingOrder[index - 1]!;

            expect(
              box.x,
              `at ${width}px, entry ${index} is not over the one before it`,
            ).toBeGreaterThanOrEqual(before.x + before.width);
          }
        }

        if (width >= WORDS_START_AT) {
          // Its words, on one line.
          expect(duty!.width).toBeGreaterThan(duty!.height * 1.5);
        } else {
          // A round mark, as tall as it is wide.
          expect(Math.abs(duty!.width - duty!.height)).toBeLessThanOrEqual(1);
        }

        if (width >= TABLET_STARTS_AT) {
          // The picker gives way, but the name still reads.
          expect(project!.width, `at ${width}px`).toBeGreaterThanOrEqual(150);
        }

        const room: { shown: number; needed: number } =
          await roomForFirstWord(page);
        expect(
          room.shown,
          `at ${width}px the name shows "${FIRST_WORD}" and its ellipsis`,
        ).toBeGreaterThanOrEqual(
          width >= FIRST_WORD_STARTS_AT ? room.needed : room.needed / 2,
        );

        const colors: { text: string; behind: string } = await pill(
          page,
        ).evaluate((element: Element): { text: string; behind: string } => {
          const style: CSSStyleDeclaration = window.getComputedStyle(element);

          return { text: style.color, behind: style.backgroundColor };
        });
        expect(
          contrastOf(colors.text, colors.behind),
          `${colors.text} on ${colors.behind}`,
        ).toBeGreaterThanOrEqual(MIN_TEXT_CONTRAST);

        await expectNoSidewaysScroll(page, { message: `at ${width}px` });
        await expectNoAxeViolations(page, {
          include: ['[data-testid="dashboard-top-section"]'],
          message: `the top bar at ${width}px, ${look.label}`,
        });
        await screenshot(
          page,
          `${look.lang}-${look.theme || "light"}-${width}`,
        );
      }
    });
  }
});

test.describe("on duty, on a phone's own screen", () => {
  test.skip(({ isMobile }: { isMobile: boolean }): boolean => {
    return !isMobile;
  });

  test("it is as large as the bell, with the room of a finger around it, and opens the policies", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    const [project, duty, bellBox] = await boxesInOneFrame([
      picker(page),
      pill(page),
      bell(page, "en"),
    ]);
    expect(duty!.height).toBe(bellBox!.height);
    expect(duty!.width).toBe(bellBox!.width);
    expect(bellBox!.x - (duty!.x + duty!.width)).toBeGreaterThanOrEqual(
      GAP_IN_PX,
    );
    expect(duty!.x - (project!.x + project!.width)).toBeGreaterThanOrEqual(
      GAP_IN_PX,
    );

    await pill(page).tap();
    await expect(page.getByTestId("current-route")).toHaveText(
      "/dashboard/my-on-call-policies",
    );
  });
});
