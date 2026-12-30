import {
  Browser,
  BrowserContext,
  expect,
  Locator,
  Page,
  test,
} from "@playwright/test";
import { boxesInOneFrame, type FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { contrastOf } from "../SuiteHelpers/Popups";

/*
 * UPTIME MEASURED DURING SERVICE HOURS (#1599), on the real status page - its
 * own index.ejs, Tailwind and app - with only its API answered from fixture
 * data (StatusPageTheme/Fixture, `serviceHours=1`: a shop in Detroit, open
 * Monday to Saturday from 08:00 to 20:00, and closed on Labor Day). See
 * README.md.
 *
 *   - One line over the resources says which hours the uptime is of, in the
 *     page's language, on a laptop and a phone, light and dark.
 *   - A day the shop is closed is drawn closed: not as a good day, a bad one
 *     or one without data. It says so under the pointer, to a screen reader
 *     and when it is opened, and downtime on it costs nothing.
 *   - Every visitor sees the shop's days, wherever they are, and one in
 *     another time zone is told whose days they are.
 *   - A page measured around the clock says and draws none of this.
 *
 * Laptop- and phone-sized: each test sets its own window, so the phone
 * project skips them. Screenshots: output/playwright/status-page-theme-ui/
 * service-hours-*.png.
 */

const PAGE: string = "/status-page/00000000-0000-4000-8000-000000000001";
const SCREENSHOTS: string = "../../output/playwright/status-page-theme-ui";

// A Wednesday, at noon in Detroit.
const NOW: Date = new Date("2026-10-14T16:00:00Z");

/*
 * The days the shop was closed since its resources were first checked, on
 * 5 August: Labor Day, a Monday, and every Sunday.
 */
const CLOSED_DAYS: Array<string> = [
  "Aug 9, 2026",
  "Aug 16, 2026",
  "Aug 23, 2026",
  "Aug 30, 2026",
  "Sep 6, 2026",
  "Sep 7, 2026",
  "Sep 13, 2026",
  "Sep 20, 2026",
  "Sep 27, 2026",
  "Oct 4, 2026",
  "Oct 11, 2026",
];

const NOTES: { [language: string]: string } = {
  en: "Uptime is measured during service hours: Mon–Sat 08:00–20:00 (America/Detroit), except on holidays",
  de: "Die Verfügbarkeit wird während der Servicezeiten gemessen: Mo–Sa 08:00–20:00 (America/Detroit), außer an Feiertagen",
  fa: "زمان کارکرد در ساعات سرویس‌دهی اندازه‌گیری می‌شود: دوشنبه–شنبه ۰۸:۰۰–۲۰:۰۰ (America/Detroit)، به‌جز روزهای تعطیل",
};

// What keeps a range on one line, and a value apart from the words around it.
const UNSEEN_CHARACTERS: RegExp = /[\u2060\u2066-\u2069]/g;

const openPage: (
  page: Page,
  data?: { width?: number; height?: number; query?: string },
) => Promise<void> = async (
  page: Page,
  data: { width?: number; height?: number; query?: string } = {},
): Promise<void> => {
  await page.clock.setFixedTime(NOW);
  await page.setViewportSize({
    width: data.width || 1280,
    height: data.height || 900,
  });
  await page.goto(
    `${PAGE}?allOperational=1&${data.query ?? "serviceHours=1&theme=Light"}`,
  );
  await expect(page.getByTestId("day-uptime-graph").first()).toBeVisible();
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
};

const note: (page: Page) => Locator = (page: Page): Locator => {
  return page.getByTestId("service-hours-note");
};

const resource: (page: Page, name: string) => Locator = (
  page: Page,
  name: string,
): Locator => {
  return page.locator(".status-page-resource-row").filter({
    has: page
      .getByTestId("status-page-resource-header")
      .getByText(name, { exact: true }),
  });
};

const closedBars: (row: Locator) => Locator = (row: Locator): Locator => {
  return row.locator('[data-outside-service-hours="true"]');
};

const barOf: (row: Locator, day: string) => Locator = (
  row: Locator,
  day: string,
): Locator => {
  return row.getByRole("button", { name: `${day}: `, exact: false });
};

const namesOf: (bars: Locator) => Promise<Array<string>> = async (
  bars: Locator,
): Promise<Array<string>> => {
  return await bars.evaluateAll((elements: Array<Element>): Array<string> => {
    return elements.map((element: Element): string => {
      return element.getAttribute("aria-label") || "";
    });
  });
};

// How a bar is painted: its colour, and what is drawn over it.
const paintOf: (bar: Locator) => Promise<string> = async (
  bar: Locator,
): Promise<string> => {
  return await bar.evaluate((element: Element): string => {
    const style: CSSStyleDeclaration = getComputedStyle(element);

    return `${style.backgroundColor} ${style.backgroundImage}`;
  });
};

test.describe("uptime measured during service hours (#1599)", () => {
  test.skip(({ isMobile }: { isMobile: boolean }) => {
    return isMobile;
  }, "Each test sets its own window.");

  // The shop's own customers, in its time zone.
  test.use({ timezoneId: "America/Detroit" });

  for (const [language, theme, width] of [
    ["en", "Light", 1280],
    ["en", "Dark", 390],
    ["de", "Light", 390],
    ["fa", "Dark", 1280],
    ["fa", "Light", 390],
  ] as Array<[string, string, number]>) {
    test(`${language}, ${theme}, ${width}px: one line over the resources says which hours`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openPage(page, {
        width: width,
        query: `serviceHours=1&theme=${theme}&lang=${language}`,
      });

      await expect(note(page)).toHaveCount(1);
      await expect(note(page)).toBeVisible();
      expect(
        ((await note(page).textContent()) || "").replace(UNSEEN_CHARACTERS, ""),
      ).toBe(NOTES[language]);

      // It is read before the first resource's uptime, and as easily.
      const [noteBox, firstResource]: Array<FrameBox> = await boxesInOneFrame([
        note(page),
        page.getByTestId("status-page-resource-header").first(),
      ]);

      expect(noteBox!.y + noteBox!.height).toBeLessThanOrEqual(
        firstResource!.y,
      );

      const colors: { text: string; page: string } = await note(page).evaluate(
        (element: Element): { text: string; page: string } => {
          return {
            text: getComputedStyle(element).color,
            page: getComputedStyle(document.body).backgroundColor,
          };
        },
      );

      expect(contrastOf(colors.text, colors.page)).toBeGreaterThanOrEqual(4.5);

      await expectNoSidewaysScroll(page);
      await page.screenshot({
        path: `${SCREENSHOTS}/service-hours-${language}-${theme.toLowerCase()}-${width}.png`,
        fullPage: true,
      });
    });
  }

  for (const theme of ["Light", "Dark"]) {
    test(`${theme}: a day the shop is closed is neither good, bad nor without data`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openPage(page, { query: `serviceHours=1&theme=${theme}` });

      const api: Locator = resource(page, "API");

      expect(await namesOf(closedBars(api))).toEqual(
        CLOSED_DAYS.map((day: string): string => {
          return `${day}: outside service hours`;
        }),
      );

      const closed: string = await paintOf(barOf(api, "Oct 11, 2026"));
      const others: Array<string> = [
        // Every hour it was open, it was up.
        await paintOf(barOf(api, "Oct 12, 2026")),
        // Down for three of its hours.
        await paintOf(barOf(resource(page, "Webhooks"), "Sep 14, 2026")),
        // A Sunday before anything was recorded.
        await paintOf(barOf(api, "Jul 26, 2026")),
      ];

      expect(await paintOf(barOf(api, "Sep 7, 2026"))).toBe(closed);
      expect(others).not.toContain(closed);
      expect(new Set(others).size).toBe(others.length);
    });
  }

  test("downtime costs what the shop's hours saw of it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page);

    // Down for three hours on one Sunday, and for ten minutes on another.
    const email: Locator = resource(page, "Email delivery");

    await expect(email).toContainText("100%");
    expect(await namesOf(barOf(email, "Oct 11, 2026"))).toEqual([
      "Oct 11, 2026: outside service hours",
    ]);

    // Three of a Monday's twelve hours. Of the whole day it would be 87.5%.
    expect(
      await namesOf(barOf(resource(page, "Webhooks"), "Sep 14, 2026")),
    ).toEqual(["Sep 14, 2026: 75% uptime"]);
    await expect(resource(page, "Webhooks")).not.toContainText("100%");
  });

  test("a closed day says what it is under the pointer, and when it is opened", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page);

    const day: Locator = barOf(resource(page, "API"), "Oct 11, 2026");

    await day.hover();
    await expect(page.getByRole("tooltip")).toContainText(
      "Outside service hours",
    );
    await expect(page.getByRole("tooltip")).not.toContainText("%");
    await page.screenshot({
      path: `${SCREENSHOTS}/service-hours-closed-day-tooltip.png`,
    });

    // From the keyboard: the strip is one stop, and an arrow goes a day back.
    await barOf(resource(page, "API"), "Oct 14, 2026").focus();
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowLeft");
    await expect(day).toBeFocused();
    await page.keyboard.press("Enter");

    const dialog: Locator = page.getByRole("dialog");

    await expect(
      dialog.getByTestId("uptime-day-outside-service-hours"),
    ).toHaveText("Outside service hours");
    await expect(dialog).not.toContainText("%");
    await page.screenshot({
      path: `${SCREENSHOTS}/service-hours-closed-day.png`,
    });
  });

  test("a visitor on the other side of the world sees the shop's days", async ({
    browser,
    baseURL,
  }: {
    browser: Browser;
    baseURL: string | undefined;
  }) => {
    const seenFrom: Array<Array<string>> = [];

    // At noon in Detroit it is the next day in Auckland.
    for (const timezone of ["America/Detroit", "Pacific/Auckland"]) {
      const context: BrowserContext = await browser.newContext({
        ...(baseURL ? { baseURL } : {}),
        timezoneId: timezone,
        locale: "en-GB",
      });

      try {
        const page: Page = await context.newPage();

        await openPage(page);
        seenFrom.push(
          await namesOf(resource(page, "Webhooks").getByTestId("uptime-bar")),
        );
      } finally {
        await context.close();
      }
    }

    expect(seenFrom[0]!.slice(-1)).toEqual(["Oct 14, 2026: 100% uptime"]);
    // The same days, each named with the zone it is a day of.
    expect(seenFrom[1]).toEqual(
      seenFrom[0]!.map((name: string): string => {
        return name.replace(": ", " (EDT): ");
      }),
    );
  });

  test("a page measured around the clock says nothing of hours, and closes no day", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, { query: "theme=Light" });

    await expect(note(page)).toHaveCount(0);
    await expect(
      page.locator('[data-outside-service-hours="true"]'),
    ).toHaveCount(0);
  });
});
