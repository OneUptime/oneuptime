import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * THE UPTIME REPORT IS A CHOICE OF ITS OWN (#12474), on the real status page
 * - its own index.ejs, Tailwind and app - with only its API answered from
 * fixture data (StatusPageTheme/Fixture, `reports=1`). See README.md.
 *
 * Everyone subscribed by email to a page that sends reports got them, and
 * the only way out was to stop every update. Now Subscribe by Email and
 * Update Subscription have one checkbox for it, in sight rather than in the
 * folded Preferences, with how often a report goes out, when the next one
 * does and what it covers:
 *
 *   - whatever else the page lets its subscribers choose, on a laptop and a
 *     phone, light and dark, left to right and right to left;
 *   - by keyboard, and by a tap on its words;
 *   - starting as the page starts new subscribers, or as the subscription
 *     has it;
 *   - and not at all on a page that sends none.
 *
 * Laptop- and phone-sized: each test sets its own window, so the phone
 * project skips them. Screenshots: output/playwright/status-page-theme-ui/
 * report-*.png.
 */

const PAGE_ID: string = "00000000-0000-4000-8000-000000000001";
const PAGE: string = `/status-page/${PAGE_ID}`;
const SUBSCRIBER_ID: string = "00000000-0000-4000-8000-000000000800";
const TOKEN: string = "a".repeat(64);
const SUBSCRIBE: string = `${PAGE}/subscribe/email`;
// The link at the end of each of the subscriber's emails.
const UPDATE: string = `${PAGE}/update-subscription/${SUBSCRIBER_ID}-${TOKEN}`;
const SCREENSHOTS: string = "../../output/playwright/status-page-theme-ui";

// The fixture's report goes out on the 1st of the month after this day.
const TODAY: Date = new Date("2026-10-14T10:00:00Z");

interface ReportWords {
  // The checkbox, in the page's language.
  title: string;
  // What is under it: how often a report goes out, then when the next one does.
  schedule: [string, string];
}

const titleIn: (language: string) => string = (language: string): string => {
  const file: string = path.resolve(
    __dirname,
    `../../App/FeatureSet/StatusPage/src/Locales/${language}.json`,
  );
  const locale: { subscribe: { report: { title: string } } } = JSON.parse(
    fs.readFileSync(file, "utf8"),
  ) as { subscribe: { report: { title: string } } };

  return locale.subscribe.report.title;
};

const WORDS: { [language: string]: ReportWords } = {
  en: {
    title: titleIn("en"),
    schedule: [
      "A summary of uptime and incidents, every month.",
      "The next one is sent on Nov 1, 2026 and covers Oct 1, 2026 to Oct 31, 2026.",
    ],
  },
  de: {
    title: titleIn("de"),
    schedule: [
      "Eine Übersicht über Verfügbarkeit und Vorfälle, jeden Monat.",
      "Der nächste Bericht wird am 1. Nov. 2026 gesendet und umfasst den Zeitraum vom 1. Okt. 2026 bis zum 31. Okt. 2026.",
    ],
  },
  fa: {
    title: titleIn("fa"),
    schedule: [
      "خلاصه‌ای از زمان کارکرد و حوادث، هر ماه.",
      "گزارش بعدی در ۱ نوامبر ۲۰۲۶ ارسال می‌شود و از ۱ اکتبر ۲۰۲۶ تا ۳۱ اکتبر ۲۰۲۶ را پوشش می‌دهد.",
    ],
  },
};

const openPage: (
  page: Page,
  data: { address: string; width: number; query: string },
) => Promise<void> = async (
  page: Page,
  data: { address: string; width: number; query: string },
): Promise<void> => {
  await page.clock.setFixedTime(TODAY);
  await page.setViewportSize({ width: data.width, height: 900 });
  await page.goto(`${data.address}?allOperational=1&${data.query}`);
  await expect(page.getByRole("textbox").first()).toBeVisible();
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
};

const reportChoice: (page: Page, words?: ReportWords) => Locator = (
  page: Page,
  words: ReportWords = WORDS["en"]!,
): Locator => {
  return page.getByRole("checkbox", { name: words.title, exact: true });
};

// What the page sent the API with a request, such as "POST /subscribe/<id>".
const sentWith: (
  page: Page,
  request: string,
) => Promise<{ [column: string]: unknown } | null> = async (
  page: Page,
  request: string,
): Promise<{ [column: string]: unknown } | null> => {
  return await page.evaluate(
    (name: string): { [column: string]: unknown } | null => {
      const fixture: { sent: { [name: string]: { data?: object } } } = (
        window as unknown as {
          __statusPageThemeFixture: {
            sent: { [name: string]: { data?: object } };
          };
        }
      ).__statusPageThemeFixture;

      return (fixture.sent[name]?.data || null) as {
        [column: string]: unknown;
      } | null;
    },
    request,
  );
};

test.describe("the uptime report is a choice of its own (#12474)", () => {
  test.skip(({ isMobile }: { isMobile: boolean }) => {
    return isMobile;
  }, "Each test sets its own window.");

  test.afterEach(async ({ page }: { page: Page }) => {
    const unexpected: Array<string> = await page.evaluate((): Array<string> => {
      return (
        window as unknown as {
          __statusPageThemeFixture: { unexpected: Array<string> };
        }
      ).__statusPageThemeFixture.unexpected;
    });

    expect(unexpected).toEqual([]);
  });

  for (const [language, theme, width] of [
    ["en", "Light", 1280],
    ["en", "Dark", 390],
    ["de", "Light", 390],
    ["fa", "Dark", 1280],
    ["fa", "Light", 390],
  ] as Array<[string, string, number]>) {
    for (const [name, address] of [
      ["subscribe", SUBSCRIBE],
      ["update", UPDATE],
    ] as Array<[string, string]>) {
      test(`${name}, ${language}, ${theme}, ${width}px: it is in sight, with its schedule under it`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await openPage(page, {
          address,
          width,
          query: `reports=1&choices=1&theme=${theme}&lang=${language}`,
        });

        const words: ReportWords = WORDS[language]!;
        const choice: Locator = reportChoice(page, words);

        await expect(choice).toBeVisible();
        await expect(choice).toBeChecked();
        await expect(choice).toHaveAccessibleDescription(
          words.schedule.join(" "),
        );

        for (const sentence of words.schedule) {
          await expect(page.getByText(sentence, { exact: true })).toBeVisible();
        }

        await expectNoSidewaysScroll(page);
        await page.screenshot({
          path: path.resolve(
            __dirname,
            SCREENSHOTS,
            `report-${name}-${language}-${theme.toLowerCase()}-${width}.png`,
          ),
          fullPage: true,
        });
      });
    }
  }

  test("a new subscriber who leaves it out hears of everything else", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, {
      address: SUBSCRIBE,
      width: 390,
      query: "reports=1",
    });
    await page.getByRole("textbox").first().fill("bo@example.com");
    // A tap on its words turns it off, as one on the box does.
    await page.getByText(WORDS["en"]!.title, { exact: true }).click();
    await expect(reportChoice(page)).not.toBeChecked();
    await page
      .getByRole("button", { name: /^Subscribe/ })
      .last()
      .click();

    await expect
      .poll(async (): Promise<unknown> => {
        return await sentWith(page, `POST /subscribe/${PAGE_ID}`);
      })
      .toMatchObject({
        subscriberEmail: { value: "bo@example.com" },
        isSubscribedToReports: false,
      });
  });

  test("a page that starts new subscribers without it leaves it to them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, {
      address: SUBSCRIBE,
      width: 1280,
      query: "reports=off",
    });
    await expect(reportChoice(page)).not.toBeChecked();
    await page.getByRole("textbox").first().fill("bo@example.com");
    // By keyboard: the next stop after the address.
    await page.keyboard.press("Tab");
    await expect(reportChoice(page)).toBeFocused();
    await page.keyboard.press("Space");
    await expect(reportChoice(page)).toBeChecked();
    await page
      .getByRole("button", { name: /^Subscribe/ })
      .last()
      .click();

    await expect
      .poll(async (): Promise<unknown> => {
        return await sentWith(page, `POST /subscribe/${PAGE_ID}`);
      })
      .toMatchObject({ isSubscribedToReports: true });
  });

  test("a subscriber stops it alone, from the link in the report", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, { address: UPDATE, width: 390, query: "reports=1" });
    await expect(reportChoice(page)).toBeChecked();
    await reportChoice(page).uncheck();
    await page.getByRole("button", { name: /^Update Subscription/ }).click();

    await expect
      .poll(async (): Promise<unknown> => {
        return await sentWith(
          page,
          `PUT /update-subscription/${PAGE_ID}/${SUBSCRIBER_ID}/${TOKEN}`,
        );
      })
      .toMatchObject({ isSubscribedToReports: false, isUnsubscribed: false });
    await expect(page.getByText("Your changes have been saved.")).toBeVisible();
  });

  test("a page that sends no reports offers none", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const address of [SUBSCRIBE, UPDATE]) {
      await openPage(page, { address, width: 1280, query: "theme=Light" });
      await expect(reportChoice(page)).toHaveCount(0);
    }
  });
});
