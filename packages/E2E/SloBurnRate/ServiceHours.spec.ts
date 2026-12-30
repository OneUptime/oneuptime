import { expect, Locator, Page, Route, test } from "@playwright/test";
import path from "path";
import {
  pickDropdownOption,
  shownDropdownValueOf,
} from "../SuiteHelpers/Dropdowns";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * AN SLO MEASURED DURING SERVICE HOURS (#1599), on its real Settings and
 * Overview. See README.md.
 *
 *   - An SLO is measured around the clock until service hours are picked, and
 *     picking them starts with an office's in the reader's time zone.
 *   - A shop's are one dialog's work: its days, a Sunday with hours of its
 *     own, the zone, and the holidays it is closed on.
 *   - Its Settings and its Overview then say those hours.
 *   - Hours without a day are refused, and going back to around the clock
 *     removes them.
 */

// The fixture server's port (playwright.slo-burn-rate.config.ts).
const PORT: string = process.env["SLO_BURN_RATE_FIXTURE_PORT"] || "4213";
const OVERVIEW: string =
  "/dashboard/10000000-0000-4000-8000-000000000001/slos/20000000-0000-4000-8000-000000000001";
const SETTINGS: string = `${OVERVIEW}/settings`;
const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/slo-burn-rate",
);

const SHOP_HOURS: string =
  "Mon–Sat 08:00–20:00; Sun 09:00–19:00 (America/Detroit), except on holidays";

// What keeps a range on one line, and a value apart from the words around it.
const UNSEEN_CHARACTERS: RegExp = /[\u2060\u2066-\u2069]/g;

const pageErrors: Map<Page, Array<string>> = new Map();

type SentRecord = Record<string, unknown>;

// What each save of the SLO sent, in order (Fixture.js).
const savesOf: (page: Page) => Promise<Array<SentRecord>> = async (
  page: Page,
): Promise<Array<SentRecord>> => {
  return await page.evaluate((): Array<SentRecord> => {
    return (
      (window as unknown as { __sloSaves?: Array<SentRecord> }).__sloSaves || []
    );
  });
};

const serviceHoursCard: (page: Page) => Locator = (page: Page): Locator => {
  return page.getByTestId("card").filter({
    has: page.getByRole("heading", { name: "Service Hours", exact: true }),
  });
};

// By its card, as a pointer does: the radio in it is for the keyboard.
const choose: (dialog: Locator, choice: string) => Promise<void> = async (
  dialog: Locator,
  choice: string,
): Promise<void> => {
  await dialog.getByText(choice, { exact: true }).click();
  await expect(
    dialog.getByRole("radio", { name: choice, exact: true }),
  ).toBeChecked();
};

const editHours: (page: Page) => Promise<Locator> = async (
  page: Page,
): Promise<Locator> => {
  await serviceHoursCard(page)
    .getByRole("button", { name: "Edit Service Hours", exact: true })
    .click();

  const dialog: Locator = page.getByRole("dialog");

  await expect(
    dialog.getByRole("radio", { name: "Around the clock" }),
  ).toBeVisible();

  return dialog;
};

const save: (dialog: Locator) => Promise<void> = async (
  dialog: Locator,
): Promise<void> => {
  await dialog.getByRole("button", { name: "Save Changes" }).click();
};

// The words of a line, without the characters no reader sees.
const wordsOf: (line: Locator) => Promise<string> = async (
  line: Locator,
): Promise<string> => {
  return ((await line.textContent()) || "").replace(UNSEEN_CHARACTERS, "");
};

test.use({ timezoneId: "Europe/London" });

test.beforeEach(async ({ page }: { page: Page }) => {
  pageErrors.set(page, []);
  page.on("pageerror", (error: Error): void => {
    pageErrors.get(page)!.push(error.message);
  });
  await page.setViewportSize({ width: 1280, height: 1000 });
  await page.clock.setFixedTime(new Date("2026-09-11T12:00:00.000Z"));
  await page.route("**/*", async (route: Route): Promise<void> => {
    const target: URL = new URL(route.request().url());

    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }

    await route.abort();
  });
});

test.afterEach(({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
});

test("a shop's hours are set in one dialog, and its settings and overview say them", async ({
  page,
}: {
  page: Page;
}) => {
  await page.goto(SETTINGS);

  const shown: Locator = page.getByTestId("service-hours-shown");

  await expect(shown).toContainText("Around the clock");

  const dialog: Locator = await editHours(page);

  // Around the clock there is nothing else to say.
  await expect(dialog.getByTestId("service-hours-0")).toHaveCount(0);
  await expect(dialog.getByText("Service Hours Timezone")).toHaveCount(0);

  await choose(dialog, "Only during service hours");

  // It starts with an office's hours, where its reader is.
  const weekdays: Locator = dialog.getByTestId("service-hours-0");
  const timezone: Locator = dialog.getByRole("combobox", {
    name: "Service Hours Timezone",
  });

  await expect(weekdays.locator('[aria-pressed="true"]')).toHaveText([
    "Mon",
    "Tue",
    "Wed",
    "Thu",
    "Fri",
  ]);
  await expect(weekdays.getByLabel("Start Time")).toHaveValue("09:00");
  await expect(weekdays.getByLabel("End Time")).toHaveValue("17:00");
  await expect(shownDropdownValueOf(timezone)).toContainText("Europe/London");

  await weekdays.getByRole("button", { name: "Saturday" }).click();
  await weekdays.getByLabel("Start Time").fill("08:00");
  await weekdays.getByLabel("End Time").fill("20:00");

  // The day that is left has hours of its own.
  await dialog.getByRole("button", { name: "Add More Hours" }).click();

  const sunday: Locator = dialog.getByTestId("service-hours-1");

  await expect(sunday.locator('[aria-pressed="true"]')).toHaveText(["Sun"]);
  await sunday.getByLabel("Start Time").fill("09:00");
  await sunday.getByLabel("End Time").fill("19:00");

  // Another zone keeps the hours on its clock.
  await timezone.fill("Detroit");
  await pickDropdownOption(page, timezone, /America\/Detroit/);
  await expect(weekdays.getByLabel("Start Time")).toHaveValue("08:00");
  await expect(sunday.getByLabel("End Time")).toHaveValue("19:00");

  const holidays: Locator = dialog.getByRole("combobox", { name: "Holidays" });

  await expect(holidays).toHaveAttribute(
    "placeholder",
    "None: holidays count like any other day",
  );
  await holidays.click();
  await page
    .getByRole("option", { name: "US public holidays", exact: true })
    .click();

  await expectNoSidewaysScroll(page);
  await page.screenshot({
    path: path.join(SCREENSHOTS, "service-hours-dialog-synthetic.png"),
  });

  await save(dialog);
  await expect(dialog).toHaveCount(0);

  // One save, of the hours alone.
  const saves: Array<SentRecord> = await savesOf(page);

  expect(saves).toHaveLength(1);
  expect(Object.keys(saves[0]!).sort()).toEqual([
    "_id",
    "serviceHours",
    "serviceHoursHolidayCalendar",
    "serviceHoursTimezone",
  ]);
  expect(saves[0]).toMatchObject({ serviceHoursTimezone: "America/Detroit" });

  await expect
    .poll(async (): Promise<string> => {
      return await wordsOf(shown.locator("p").first());
    })
    .toBe(SHOP_HOURS);
  // They measure: nothing goes quiet outside them.
  await expect(shown).toContainText(
    "Checks, incidents and alerts go on around the clock.",
  );
  await page.screenshot({
    path: path.join(SCREENSHOTS, "service-hours-settings-synthetic.png"),
    fullPage: true,
  });

  await page.getByRole("link", { name: "Overview", exact: true }).click();
  await expect(page.getByTestId("service-hours-note")).toBeVisible();
  expect(await wordsOf(page.getByTestId("service-hours-note"))).toBe(
    `Measured during service hours: ${SHOP_HOURS}`,
  );
});

test("hours without a day are refused where they are, and nothing is sent", async ({
  page,
}: {
  page: Page;
}) => {
  await page.goto(`${SETTINGS}?hours=shop`);

  const dialog: Locator = await editHours(page);
  const sunday: Locator = dialog.getByTestId("service-hours-1");

  await sunday.getByRole("button", { name: "Sunday" }).click();
  await save(dialog);

  await expect(sunday.getByText("Pick at least one day.")).toBeVisible();
  await expect(dialog.getByText("Pick at least one day.")).toHaveCount(1);
  expect(await savesOf(page)).toEqual([]);

  // Removing the row is another way out.
  await dialog
    .getByRole("button", { name: "Remove These Hours" })
    .last()
    .click();
  await save(dialog);
  await expect(dialog).toHaveCount(0);
  await expect
    .poll(async (): Promise<string> => {
      return await wordsOf(
        page.getByTestId("service-hours-shown").locator("p").first(),
      );
    })
    .toBe("Mon–Sat 08:00–20:00 (America/Detroit), except on holidays");
});

test("going back to around the clock removes the hours", async ({
  page,
}: {
  page: Page;
}) => {
  await page.goto(`${SETTINGS}?hours=shop`);

  const shown: Locator = page.getByTestId("service-hours-shown");

  await expect(shown).toBeVisible();
  expect(await wordsOf(shown.locator("p").first())).toBe(SHOP_HOURS);

  const dialog: Locator = await editHours(page);

  await choose(dialog, "Around the clock");
  await expect(dialog.getByTestId("service-hours-0")).toHaveCount(0);
  await save(dialog);
  await expect(dialog).toHaveCount(0);

  expect((await savesOf(page))[0]).toMatchObject({ serviceHours: null });
  await expect(shown).toContainText("Around the clock");

  await page.getByRole("link", { name: "Overview", exact: true }).click();
  await expect(
    page.getByText("Remaining", { exact: false }).first(),
  ).toBeVisible();
  await expect(page.getByTestId("service-hours-note")).toHaveCount(0);
});

for (const width of [1280, 768, 390]) {
  test(`the hours, and what says them, fit a window ${width}px wide`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: width, height: 1100 });
    await page.goto(`${SETTINGS}?hours=shop`);
    await expect(page.getByTestId("service-hours-shown")).toBeVisible();
    await expectNoSidewaysScroll(page);

    const dialog: Locator = await editHours(page);

    await expect(dialog.getByTestId("service-hours-1")).toBeVisible();
    await expectNoSidewaysScroll(page);

    // No day's name is cut off, and none runs out of the dialog.
    const cutOff: Array<string> = await dialog
      .locator("[aria-pressed]")
      .evaluateAll((days: Array<Element>): Array<string> => {
        return days
          .filter((day: Element): boolean => {
            return day.scrollWidth > day.clientWidth;
          })
          .map((day: Element): string => {
            return day.textContent || "";
          });
      });

    expect(cutOff).toEqual([]);
    await page.screenshot({
      path: path.join(
        SCREENSHOTS,
        `service-hours-dialog-${width}-synthetic.png`,
      ),
    });

    await page.goto(`${OVERVIEW}?hours=shop`);
    await expect(page.getByTestId("service-hours-note")).toBeVisible();
    await expectNoSidewaysScroll(page);
    await page.screenshot({
      path: path.join(
        SCREENSHOTS,
        `service-hours-overview-${width}-synthetic.png`,
      ),
    });
  });
}
