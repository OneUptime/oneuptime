import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";
import {
  dropdownIn,
  listDropdownOptions,
  pickDropdownOption,
  shownDropdownValue,
} from "../SuiteHelpers/Dropdowns";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * What an override added on a schedule changes, said where people add one
 * (#16273), in a browser, against the same offline fixture as the people's
 * colours (OnCallPersonColors/Fixture, ?seed=overrides): two policies page
 * the schedule "Primary on-call", and an override of each kind changes who is
 * on call for it - its own, one policy's and a global one.
 *
 *   - its Overrides page says of each what it applies to and which other
 *     schedules it changes, on a wide screen and on a phone, in the light and
 *     the dark theme, in German and in Persian, with a long policy's name;
 *   - Add Override opens on this schedule, says so, and saves an override on
 *     it: whoever covers one shift here changes no other schedule;
 *   - "Skip until..." on its Layers page starts on this schedule too, and the
 *     Final Schedule names whose turn is covered there.
 *
 * jsdom holds the words and what is saved (Common's
 * OnCallScheduleOverridesTab and SkipLayerUserModal tests); here it is that
 * they fit. Screenshots land beside the suite's others, named
 * *-synthetic.png because every record in them is fabricated.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000013789";
const PRIMARY_ID: string = "50000000-0000-4000-8000-000000000001";
const SCHEDULE_PATH: string = `/dashboard/${PROJECT_ID}/on-call-duty/schedules/${PRIMARY_ID}`;

// Wednesday, while Catherine Cole is on call.
const NOW: Date = new Date("2026-12-09T10:00:00.000Z");

const LONG_POLICY_NAME: string =
  "Checkout and card payments, Europe and North America";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/on-call-person-colors-ui",
);

interface Look {
  name: string;
  width: number;
  theme: "light" | "dark";
  language: "en" | "de" | "fa";
  // The page's own words in that language.
  words: { addOverride: string; thisSchedule: string; allPolicies: string };
}

const ENGLISH: Look["words"] = {
  addOverride: "Add Override",
  thisSchedule: "This schedule",
  allPolicies: "All policies",
};
const GERMAN: Look["words"] = {
  addOverride: "Überschreibung hinzufügen",
  thisSchedule: "Dieser Bereitschaftsplan",
  allPolicies: "Alle Richtlinien",
};
const PERSIAN: Look["words"] = {
  addOverride: "افزودن جایگزینی",
  thisSchedule: "این زمان‌بندی",
  allPolicies: "همه سیاست‌ها",
};

const WIDE: number = 1280;
const PHONE: number = 390;

const LOOKS: Array<Look> = [
  {
    name: "wide-light",
    width: WIDE,
    theme: "light",
    language: "en",
    words: ENGLISH,
  },
  {
    name: "wide-dark",
    width: WIDE,
    theme: "dark",
    language: "en",
    words: ENGLISH,
  },
  {
    name: "phone-light",
    width: PHONE,
    theme: "light",
    language: "en",
    words: ENGLISH,
  },
  {
    name: "phone-dark",
    width: PHONE,
    theme: "dark",
    language: "en",
    words: ENGLISH,
  },
  {
    name: "wide-german",
    width: WIDE,
    theme: "light",
    language: "de",
    words: GERMAN,
  },
  {
    name: "phone-german",
    width: PHONE,
    theme: "light",
    language: "de",
    words: GERMAN,
  },
  {
    name: "wide-persian",
    width: WIDE,
    theme: "light",
    language: "fa",
    words: PERSIAN,
  },
  {
    name: "phone-persian",
    width: PHONE,
    theme: "light",
    language: "fa",
    words: PERSIAN,
  },
];

async function open(page: Page, tab: string, look: Look): Promise<void> {
  await page.setViewportSize({
    width: look.width,
    height: look.width === PHONE ? 844 : 900,
  });
  await page.clock.setFixedTime(NOW);

  const query: URLSearchParams = new URLSearchParams({
    seed: "overrides",
    theme: look.theme,
    lang: look.language,
  });
  await page.goto(`${SCHEDULE_PATH}/${tab}?${query.toString()}`);
}

async function expectEveryReadModelled(page: Page): Promise<void> {
  expect(
    await page.evaluate((): unknown => {
      return (window as unknown as { __fixture: { unhandled: unknown } })
        .__fixture.unhandled;
    }),
  ).toEqual([]);
}

async function screenshot(
  page: Page,
  name: string,
  isFullPage: boolean,
): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: isFullPage,
  });
}

// Every pill that says what an override applies to is as wide as its cell, at most.
async function expectScopesFit(page: Page): Promise<void> {
  const past: Array<string> = await page
    .getByTestId("override-scope-pill")
    .evaluateAll((pills: Array<HTMLElement>): Array<string> => {
      return pills
        .filter((pill: HTMLElement): boolean => {
          const box: DOMRect = pill.getBoundingClientRect();
          const cell: DOMRect = (
            pill.parentElement as HTMLElement
          ).getBoundingClientRect();

          return box.left < cell.left - 1 || box.right > cell.right + 1;
        })
        .map((pill: HTMLElement): string => {
          return pill.textContent || "";
        });
    });

  expect(past).toEqual([]);
}

/*
 * Beside the schedule's side menu a table that does not fit scrolls under its
 * rows' buttons: a long policy's name gives way first, so when an override
 * ends is always read.
 */
async function expectEndsAreInSight(page: Page): Promise<void> {
  const hidden: Array<string> = await page
    .locator("tbody tr")
    .evaluateAll((rows: Array<HTMLElement>): Array<string> => {
      return rows
        .map((row: HTMLElement): Array<HTMLElement> => {
          return Array.from(row.querySelectorAll("td")).slice(-2);
        })
        .filter(([ends, buttons]: Array<HTMLElement>): boolean => {
          const value: DOMRect = (
            ends!.firstElementChild as HTMLElement
          ).getBoundingClientRect();
          const cover: DOMRect = buttons!.getBoundingClientRect();

          return value.right > cover.left + 1 && value.left < cover.right - 1;
        })
        .map(([ends]: Array<HTMLElement>): string => {
          return ends!.textContent || "";
        });
    });

  expect(hidden).toEqual([]);
}

// "Next person in the rotation", in every language the Dashboard speaks.
const LOCALES: string = path.resolve(
  __dirname,
  "../../App/FeatureSet/Dashboard/src/Locales",
);
const ROTATION_COVERS: Array<string> = fs
  .readdirSync(LOCALES)
  .filter((file: string): boolean => {
    return file.endsWith(".json");
  })
  .map((file: string): string => {
    return JSON.parse(fs.readFileSync(path.join(LOCALES, file), "utf8"))[
      "Next person in the rotation"
    ];
  });

/*
 * Who covers somebody who is skipped is said in words alone, with no address
 * under them: they go on to as many lines as they need, and are never cut
 * off, by an ellipsis or by the edge of their cell.
 */
async function expectRotationCoversIsWhole(page: Page): Promise<void> {
  const cut: Array<string> = await page
    .getByTestId("user-override-rotation-covers")
    .evaluate(
      (person: HTMLElement, inEveryLanguage: Array<string>): Array<string> => {
        const words: HTMLElement = person.lastElementChild as HTMLElement;
        const written: string = words.textContent || "";

        // The nearest box that hides what runs past it: the cell's, or the page.
        let edge: HTMLElement = person;

        while (
          edge.parentElement &&
          window.getComputedStyle(edge).overflowX === "visible"
        ) {
          edge = edge.parentElement;
        }

        const isCut: (text: string) => boolean = (text: string): boolean => {
          words.textContent = text;

          const range: Range = document.createRange();
          range.selectNodeContents(words);
          const drawn: DOMRect = range.getBoundingClientRect();
          const room: DOMRect = edge.getBoundingClientRect();

          return (
            drawn.left < room.left - 1 ||
            drawn.right > room.right + 1 ||
            words.scrollWidth > words.clientWidth + 1
          );
        };
        const cutShort: Array<string> = inEveryLanguage.filter(isCut);
        words.textContent = written;

        return cutShort;
      },
      ROTATION_COVERS,
    );

  expect(cut).toEqual([]);
}

for (const look of LOOKS) {
  test(`${look.name}: each override says what it changes, and one added is for this schedule`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "overrides", look);

    const pills: Locator = page.getByTestId("override-scope-pill");
    await expect(pills).toHaveCount(3);
    // The latest first: David's, whatever pages him, Emory's, then Catherine's.
    await expect(pills.nth(0)).toHaveText(look.words.allPolicies);
    await expect(pills.nth(1)).toContainText(LONG_POLICY_NAME);
    await expect(pills.nth(2)).toHaveText(look.words.thisSchedule);
    await expectScopesFit(page);
    await expectRotationCoversIsWhole(page);
    if (look.width === WIDE) {
      await expectEndsAreInSight(page);
    }
    await expectNoSidewaysScroll(page, { message: look.name });
    await screenshot(page, `schedule-overrides-${look.name}`, true);

    await page
      .getByRole("button", { name: look.words.addOverride })
      .first()
      .click();

    const picker: Locator = page.getByTestId("schedule-override-scope-picker");
    await expect(shownDropdownValue(picker)).toHaveText(
      look.words.thisSchedule,
    );
    // The person signed in, once the form has filled in what it starts with.
    await expect(
      page.getByTestId("people-chip").filter({ hasText: "Olivia Owens" }),
    ).toBeVisible();
    await expectNoSidewaysScroll(page, { message: `${look.name}: Add` });
    await screenshot(page, `schedule-overrides-add-${look.name}`, false);

    await dropdownIn(picker).click();
    await expect(
      page.locator(".ou-select__menu").getByRole("option"),
    ).toHaveCount(4);
    await screenshot(page, `schedule-overrides-applies-to-${look.name}`, false);
    await dropdownIn(picker).press("Escape");

    await expectEveryReadModelled(page);
  });
}

test("a shift covered here is saved on this schedule, and the list says so", async ({
  page,
}: {
  page: Page;
}) => {
  await open(page, "overrides", LOOKS[0]!);
  await page.getByRole("button", { name: "Add Override" }).first().click();

  const dialog: Locator = page.getByTestId("modal");
  const picker: Locator = page.getByTestId("schedule-override-scope-picker");
  expect(
    (await listDropdownOptions(page, dropdownIn(picker))).map(
      (option: string): string => {
        return option.split("\n")[0]!;
      },
    ),
  ).toEqual([
    "This schedule",
    "All policies",
    "Production incidents",
    LONG_POLICY_NAME,
  ]);

  // Every policy is one pick away, and says what it changes.
  await pickDropdownOption(page, dropdownIn(picker), /^All policies/);
  await expect(picker).toContainText(
    "Every schedule and every policy that pages the person who is away.",
  );
  await pickDropdownOption(page, dropdownIn(picker), /^This schedule/);

  await dialog.getByLabel(/^Ends/).fill("2026-12-10T09:00");
  await dialog.getByRole("button", { name: "Add User Override" }).click();

  await expect(page.getByTestId("override-scope-pill")).toHaveCount(4);
  const saved: Array<Record<string, unknown>> = await page.evaluate(
    (): Array<Record<string, unknown>> => {
      return (
        window as unknown as {
          __fixture: { saved: Array<Record<string, unknown>> };
        }
      ).__fixture.saved;
    },
  );
  expect(saved).toHaveLength(1);
  expect(JSON.stringify(saved[0]!["onCallDutyPolicyScheduleId"])).toContain(
    PRIMARY_ID,
  );
  expect(saved[0]!["onCallDutyPolicyId"]).toBeUndefined();
  await expectEveryReadModelled(page);
});

for (const look of [LOOKS[0]!, LOOKS[1]!, LOOKS[2]!]) {
  test(`${look.name}: the Layers page says whose turn is covered on this schedule, and Skip is for it`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "layers", look);

    await expect(page.getByTestId("on-call-now-override")).toContainText(
      "This schedule",
    );
    // In the calendar a cover for this schedule reads as every cover does (#16338).
    const cover: Locator = page
      .getByTestId("layers-preview-calendar-event")
      .filter({ hasText: "for Catherine Cole" })
      .first();
    await expect(cover.locator(".oneuptime-calendar-event-name")).toHaveText(
      "⇄ Maximiliana Featherstonehaugh-Wriothesley",
    );
    await expect(
      cover.locator(".oneuptime-calendar-event-subtitle"),
    ).toHaveText("for Catherine Cole");
    await expectNoSidewaysScroll(page, { message: look.name });
    await screenshot(page, `schedule-overrides-layers-${look.name}`, true);

    await page.getByTestId("layer-user-skip-button").first().click();
    await expect(
      shownDropdownValue(page.getByTestId("schedule-override-scope-picker")),
    ).toHaveText("This schedule");
    await expectNoSidewaysScroll(page, { message: `${look.name}: Skip` });
    await screenshot(page, `schedule-overrides-skip-${look.name}`, false);
    await expectEveryReadModelled(page);
  });
}
