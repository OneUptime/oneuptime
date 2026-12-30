// UX rule: Docs/ux/README.md#in-every-language
import {
  expect,
  Locator,
  Page,
  Response,
  test,
  TestInfo,
} from "@playwright/test";
import {
  dashboardWord,
  LocaleWatch,
  watchDashboardLocales,
} from "../SuiteHelpers/LocaleChunks";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * A PUBLIC DASHBOARD IN ITS VISITOR'S LANGUAGE (#22102), IN A REAL BROWSER.
 *
 * A public dashboard opened in German had a German toolbar over an English
 * board: the widgets are the Dashboard's, and so are their words, which the
 * public page did not load. It loads them now with the board, in the one
 * language its visitor reads, and of that language only the words its own
 * code can say: a file of some 300 KB, 50 KB on the wire, where the whole
 * language is 7 to 12 MB. The fixture builds that file as the page's own
 * production build does (SuiteHelpers/FixtureLocalesBuild.js).
 *
 * On a desktop (1280px) and a phone (Pixel 5, 390px):
 *
 *   - a German browser reads the board in German from its first frame, the
 *     lists with rows and the empty ones, and loads that one file;
 *   - an English one loads none, and nobody does before the password;
 *   - a language picked in the toolbar changes the page and the board in one
 *     frame, asks the server for nothing again, and is remembered;
 *   - what the board's owner typed (titles, a legend, texts, units) reads as
 *     typed, though each is a word the file translates (board=typed);
 *   - a file that does not arrive leaves the widgets in English and the rest
 *     as it is;
 *   - a Persian board reads right to left, in Persian figures.
 *
 * Screenshots are written beside the theme suite's.
 */

const dashboardId: (value: number) => string = (value: number): string => {
  return `da000000-0000-4000-8000-${String(value).padStart(12, "0")}`;
};

// The fixture's dashboards (Fixture/Scenarios.js): one open, one dark, one locked.
const LIGHT: string = dashboardId(1);
const DARK: string = dashboardId(2);
const LOCKED: string = dashboardId(11);
const PASSWORD: string = "open sesame";

const SCREENSHOTS: string = "../../output/playwright/public-dashboard-theme-ui";

const SWITCHER: string = "public-dashboard-language-switcher";

// The file of the widgets' words in German.
const GERMAN_FILE: RegExp = /\/public-dashboard\/dist\/de-[A-Z0-9]+\.js$/;

// The words of a language, whole: this is what the page must not load.
const SMALL_FILE_BYTES: number = 600 * 1024;

const addressOf: (id: string, query: string) => string = (
  id: string,
  query: string,
): string => {
  return `/public-dashboard/${id}?${query}`;
};

const headings: (page: Page) => Locator = (page: Page): Locator => {
  return page.locator("table thead th");
};

const openBoard: (
  page: Page,
  query: string,
  id?: string,
) => Promise<void> = async (
  page: Page,
  query: string,
  id: string = LIGHT,
): Promise<void> => {
  await page.goto(addressOf(id, query));
  await expect(page.getByTestId("public-dashboard-powered-by")).toBeVisible();
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
};

/*
 * A press on a control of the toolbar, as in PublicDashboardTheme.spec.ts:
 * on the phone the control is scrolled to and gets the click a tap ends in.
 */
const press: (control: Locator) => Promise<void> = async (
  control: Locator,
): Promise<void> => {
  if (!test.info().project.use.isMobile) {
    await control.click();
    return;
  }

  await control.scrollIntoViewIfNeeded();
  await expect(control).toBeVisible();
  await expect(control).toBeEnabled();
  await control.dispatchEvent("click");
};

const pickLanguage: (page: Page, code: string) => Promise<void> = async (
  page: Page,
  code: string,
): Promise<void> => {
  await press(page.getByTestId(`${SWITCHER}-button`));
  await press(page.getByTestId(`${SWITCHER}-${code}`));
  await expect(page.locator("html")).toHaveAttribute("lang", code);
};

const requestsMade: (page: Page) => Promise<Array<string>> = async (
  page: Page,
): Promise<Array<string>> => {
  return page.evaluate((): Array<string> => {
    return [
      ...(
        window as unknown as {
          __publicDashboardThemeFixture: { requests: Array<string> };
        }
      ).__publicDashboardThemeFixture.requests,
    ];
  });
};

const shoot: (
  page: Page,
  testInfo: TestInfo,
  name: string,
) => Promise<void> = async (
  page: Page,
  testInfo: TestInfo,
  name: string,
): Promise<void> => {
  await page.screenshot({
    path: `${SCREENSHOTS}/language-${name}-${testInfo.project.name}.png`,
    fullPage: true,
  });
};

declare global {
  interface Window {
    // What each frame has shown, once: "<html lang> | the page's words | a widget's".
    __languagesDrawn: Array<string>;
  }
}

/*
 * Keeps what the page has shown, frame by frame from its first one on: its
 * own words (the footer's) and a widget's (the lists' "Title"). A word that
 * is drawn in one language and put right in the next frame is seen here.
 */
const keepFrames: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  await page.addInitScript((): void => {
    window.__languagesDrawn = [];

    const wordsOf: (selector: string) => Array<string> = (
      selector: string,
    ): Array<string> => {
      return Array.from(document.querySelectorAll(selector)).map(
        (element: Element): string => {
          return element.textContent?.trim() || "";
        },
      );
    };

    const keep: () => void = (): void => {
      const titles: Array<string> = wordsOf("table thead th").filter(
        (heading: string): boolean => {
          return ["Title", "Titel"].includes(heading);
        },
      );

      if (titles.length > 0) {
        const drawn: string = [
          document.documentElement.lang,
          ...wordsOf('[data-testid="public-dashboard-powered-by"]'),
          ...new Set(titles),
        ].join(" | ");

        if (!window.__languagesDrawn.includes(drawn)) {
          window.__languagesDrawn.push(drawn);
        }
      }

      window.requestAnimationFrame(keep);
    };

    window.requestAnimationFrame(keep);
  });
};

const languagesDrawn: (page: Page) => Promise<Array<string>> = async (
  page: Page,
): Promise<Array<string>> => {
  return page.evaluate((): Array<string> => {
    return window.__languagesDrawn;
  });
};

const ENGLISH_FRAME: string = "en | Powered by OneUptime | Title";
const GERMAN_FRAME: string = "de | Bereitgestellt von OneUptime | Titel";

test.describe("a visitor whose browser is German", () => {
  test.use({ locale: "de-DE" });

  test("reads the board in German from its first frame, with one small file of words", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    const watch: LocaleWatch = watchDashboardLocales(page);
    const file: Promise<Response> = page.waitForResponse(GERMAN_FILE);

    await keepFrames(page);
    await openBoard(page, "board=lists");

    await expect(page.locator("html")).toHaveAttribute("lang", "de");
    await expect(headings(page).filter({ hasText: "Titel" })).not.toHaveCount(
      0,
    );
    await expect(
      headings(page).filter({ hasText: /^(Title|State|Severity)$/ }),
    ).toHaveCount(0);
    expect(await languagesDrawn(page)).toEqual([GERMAN_FRAME]);

    expect(await watch.languages()).toEqual(["de"]);
    expect((await (await file).body()).byteLength).toBeLessThan(
      SMALL_FILE_BYTES,
    );
    await shoot(page, testInfo, "german-lists");
  });

  test("reads the lines of an empty board in German", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openBoard(page, "board=lists&data=empty");

    await expect(
      page.getByText(dashboardWord("de", "No incidents found")).first(),
    ).toBeVisible();
    await expect(page.getByText("No incidents found")).toHaveCount(0);
    await shoot(page, testInfo, "german-lists-empty");
  });

  test("reads what the board's owner typed as it was typed", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    const file: Promise<Response> = page.waitForResponse(GERMAN_FILE);

    await openBoard(page, "board=typed");
    await expect(headings(page).filter({ hasText: "Titel" })).not.toHaveCount(
      0,
    );

    // The words, as the build writes them: JSON in a template literal.
    const words: string = (await (await file).text()).replace(/\\"/g, '"');

    for (const typed of [
      "Open", // a value's title
      "Users", // its unit
      "Pending", // a gauge's title
      "Services", // its unit
      "Requests", // a chart's title
      "Created", // its description
      "Queue", // its series
      "Errors", // its unit
      "Network", // a table's title
      "Duration", // a column's heading
      "Settings", // a text
      "Failed", // a list's title
    ]) {
      const translated: string = dashboardWord("de", typed);

      // The file has the word, so only not looking it up leaves it as typed.
      expect(translated).not.toBe(typed);
      expect(
        words.includes(`"${typed}":"${translated}"`),
        `the file words "${typed}"`,
      ).toBe(true);
      await expect(
        page.getByText(typed, { exact: true }).first(),
      ).toBeVisible();
      await expect(page.getByText(translated, { exact: true })).toHaveCount(0);
    }

    await shoot(page, testInfo, "german-typed");
  });

  test("loads no words on the password prompt, and the board in German behind it", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    const watch: LocaleWatch = watchDashboardLocales(page);

    await page.goto(addressOf(LOCKED, "board=lists"));

    const password: Locator = page.locator('input[type="password"]');

    await expect(password).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("lang", "de");
    expect(await watch.languages()).toEqual([]);
    await shoot(page, testInfo, "german-password");

    await password.fill(PASSWORD);
    await password.press("Enter");

    await expect(headings(page).filter({ hasText: "Titel" })).not.toHaveCount(
      0,
    );
    expect(new Set(await watch.languages())).toEqual(new Set(["de"]));
  });

  test("still opens the board when the words cannot be loaded: its widgets in English, the rest in German", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.route(GERMAN_FILE, async (route: { abort: () => unknown }) => {
      await route.abort();
    });
    await openBoard(page, "board=lists");

    await expect(headings(page).filter({ hasText: /^Title$/ })).not.toHaveCount(
      0,
    );
    await expect(page.locator("html")).toHaveAttribute("lang", "de");
    await expect(page.getByTestId("public-dashboard-powered-by")).toContainText(
      "Bereitgestellt von OneUptime",
    );
  });
});

test.describe("a visitor whose browser is English", () => {
  test("loads no file of words", async ({ page }: { page: Page }) => {
    const watch: LocaleWatch = watchDashboardLocales(page);

    await openBoard(page, "board=lists");

    await expect(headings(page).filter({ hasText: /^Title$/ })).not.toHaveCount(
      0,
    );
    expect(await watch.languages()).toEqual([]);
  });

  test("picks German: the page and the board change in one frame, and it is remembered", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    const watch: LocaleWatch = watchDashboardLocales(page);

    await keepFrames(page);
    await openBoard(page, "board=lists");
    await expect(headings(page).filter({ hasText: /^Title$/ })).not.toHaveCount(
      0,
    );

    const before: Array<string> = await requestsMade(page);

    await pickLanguage(page, "de");
    await expect(headings(page).filter({ hasText: "Titel" })).not.toHaveCount(
      0,
    );

    // In no frame does the board speak another language than its page.
    expect(await languagesDrawn(page)).toEqual([ENGLISH_FRAME, GERMAN_FRAME]);
    expect(await watch.languages()).toEqual(["de"]);
    expect(await requestsMade(page)).toEqual(before);
    await shoot(page, testInfo, "picked-german");

    await page.reload();
    await expect(headings(page).filter({ hasText: "Titel" })).not.toHaveCount(
      0,
    );
    await expect(page.locator("html")).toHaveAttribute("lang", "de");

    // And back, with nothing more to load.
    await pickLanguage(page, "en");
    await expect(headings(page).filter({ hasText: /^Title$/ })).not.toHaveCount(
      0,
    );
    await expect(headings(page).filter({ hasText: "Titel" })).toHaveCount(0);
  });

  test("picks German on the dark dashboard, whose widgets follow in place", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openBoard(page, "board=kubernetes", DARK);

    const time: Locator = page.locator("td[title*='UTC']").first();

    await expect(time).toHaveAttribute("title", /^[A-Z][a-z]{2} \d+, \d{4}/);

    await pickLanguage(page, "de");
    // A row's time is a German date, though the table was not read again.
    await expect(time).toHaveAttribute("title", /^\d+\. [A-Z][a-zä]+\.? \d{4}/);
    await shoot(page, testInfo, "german-dark");
  });
});

test.describe("a visitor whose browser is Persian", () => {
  test.use({ locale: "fa-IR" });

  test("reads the board right to left, in Persian words and figures", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openBoard(page, "board=infrastructure");

    await expect(page.locator("html")).toHaveAttribute("lang", "fa");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(
      headings(page)
        .filter({ hasText: dashboardWord("fa", "Status") })
        .first(),
    ).toBeVisible();
    // A usage in a cell: "۴۲٫۵٪", never "42.5%".
    await expect(page.locator("tbody")).not.toHaveCount(0);
    await expect(
      page.locator("tbody td").filter({ hasText: /[۰-۹]/ }),
    ).not.toHaveCount(0);
    await expect(
      page.locator("tbody td").filter({ hasText: /\d%/ }),
    ).toHaveCount(0);
    await expectNoSidewaysScroll(page);
    await shoot(page, testInfo, "persian-infrastructure");
  });
});
