import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { dashboardWord } from "../SuiteHelpers/LocaleChunks";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * Who created each record of a list, and when (#22020), on the real Monitors
 * page: two columns its column picker offers, off until someone switches
 * them on, and a filter in its Filter dialog, a chip once it is in use.
 * Common/Tests/UI/Components/ModelTable/BaseModelTableRecordCreator.test.tsx
 * and BaseModelTableCreatedByFilter.test.tsx hold what they read and ask in
 * jsdom; this holds what only a browser shows:
 *   - the picture and the name on the row's own line, rows as high as ever;
 *   - who it was, and when, under the pointer, and under a finger's first
 *     tap, which does not open the record;
 *   - the whole walk through the Filter dialog, to the chip, the address
 *     and back from a reload;
 *   - a phone's cards, both themes, German, and a right-to-left page.
 */

const PROJECT: string = "10000000-0000-4000-8000-000000000001";
const MONITORS: string = `/dashboard/${PROJECT}/monitors?data=creators`;
const TABLE_ID: string = "Monitors-table";
const PHONE: { width: number; height: number } = { width: 390, height: 844 };

const ADA: string = "Ada Lovelace";
const ADA_EMAIL: string = "ada@acme-commerce.example";
const LONG_NAME: string =
  "Maximiliana Alexandrina Featherstonehaugh-Cholmondeley of the Platform Reliability Guild";
const NOT_RECORDED: null = null;
// The two columns, by their ids.
const BOTH_COLUMNS: Array<string> = ["createdByUser", "createdAt"];

/*
 * Windows in which this page, which draws no side menu, gives a list the
 * card it has beside one on a laptop: 938px of 1280, 1098px of 1440 and
 * 1194px of 1536.
 */
const LAPTOPS_BESIDE_THE_SIDE_MENU: Array<number> = [1002, 1162, 1258];

// The fixture's monitors, newest first, and who the list says created each.
const CREATORS: Array<[string, string | null]> = [
  ["Checkout API", ADA],
  ["Marketing Website", "Grace Hopper"],
  ["Primary Database Ping", "Terraform (API key)"],
  ["Acme Retail status API", "Customer onboarding (workflow)"],
  // Their assistant's: the member it acted for.
  ["Orders queue depth", ADA],
  ["prod-web-01 is reporting", "OneUptime"],
  // Has left the project since.
  ["Payments webhook", "Katherine Johnson"],
  ["Legacy status page", NOT_RECORDED],
];

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/model-tables-ui",
);

interface FixtureRecord {
  listRequests: Array<{
    tableName: string;
    query: Record<string, unknown>;
    select: Record<string, unknown>;
  }>;
  navigations: Array<string>;
  unmodelled: Array<string>;
}

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(String(error));
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
  // Every read the page made is one the fixture answers as the API does.
  expect((await fixture(page)).unmodelled).toEqual([]);
});

async function fixture(page: Page): Promise<FixtureRecord> {
  return await page.evaluate((): FixtureRecord => {
    return (window as unknown as { __fixture: FixtureRecord }).__fixture;
  });
}

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

// The page once its rows are drawn and its first transitions have run.
async function settled(page: Page): Promise<void> {
  await expect(page.locator("#root > *").first()).toBeAttached();
  await expect(page.getByTestId("table-skeleton-loader")).toHaveCount(0);
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
    await new Promise((resolve: (value: unknown) => void) => {
      requestAnimationFrame(() => {
        requestAnimationFrame(resolve);
      });
    });
    await Promise.all(
      document
        .getAnimations()
        .filter((animation: Animation): boolean => {
          return animation.effect?.getTiming().iterations !== Infinity;
        })
        .map((animation: Animation): Promise<unknown> => {
          return animation.finished.catch(() => {
            return undefined;
          });
        }),
    );
  });
  await expect(
    page.locator('[data-testid="table-content"][data-settling="true"]'),
  ).toHaveCount(0);
}

async function open(
  page: Page,
  options: {
    width?: number;
    height?: number;
    theme?: string;
    language?: string;
    // Both columns on already, as whoever switched them on finds them.
    isShown?: boolean;
    // Long names for a monitor and its creator, labels and owners beside.
    isLongNamed?: boolean;
  } = {},
): Promise<void> {
  await page.setViewportSize({
    width: options.width || 1440,
    height: options.height || 900,
  });

  if (options.isShown !== false) {
    await page.addInitScript((): void => {
      window.localStorage.setItem(
        "BaseModelTableColumns.monitors-table",
        JSON.stringify({
          order: [
            "name",
            "currentMonitorStatus",
            "createdByUser",
            "createdAt",
            "labels",
          ],
          hidden: ["labels", "_id", "monitorType"],
        }),
      );
    });
  }

  await page.goto(
    `${MONITORS}&theme=${options.theme || "light"}&lang=${options.language || "en"}${options.isLongNamed ? "&names=long" : ""}`,
  );
  await settled(page);
}

// A monitor's row, and on a phone its card.
function rowOf(page: Page, monitor: string): Locator {
  return page
    .locator(`#${TABLE_ID}-body > *`)
    .filter({ has: page.getByText(monitor, { exact: true }) });
}

async function rowHeights(page: Page): Promise<Array<number>> {
  return await page
    .locator(`#${TABLE_ID}-body > tr`)
    .evaluateAll((rows: Array<Element>): Array<number> => {
      return rows.map((row: Element): number => {
        return row.getBoundingClientRect().height;
      });
    });
}

// A list in the card a laptop leaves it, with both columns switched on.
async function openBesideTheSideMenu(
  page: Page,
  address: string,
  laptop: number,
): Promise<void> {
  await page.setViewportSize({
    width: LAPTOPS_BESIDE_THE_SIDE_MENU[laptop]!,
    height: 900,
  });
  await page.goto(`${address}&wide=1`);
  await settled(page);
  await switchOn(page);
  await settled(page);
}

// How far a list's rows run past its card, on each of the laptops.
async function pastTheCard(page: Page): Promise<Array<number>> {
  const past: Array<number> = [];

  for (const width of LAPTOPS_BESIDE_THE_SIDE_MENU) {
    await page.setViewportSize({ width: width, height: 900 });
    await settled(page);
    past.push(
      await page
        .getByTestId("table-scroll")
        .first()
        .evaluate((box: Element): number => {
          return box.scrollWidth - box.clientWidth;
        }),
    );
  }

  return past;
}

function creatorOf(row: Locator): Locator {
  return row.getByTestId("record-creator-name");
}

async function shownMonitors(page: Page): Promise<Array<string>> {
  const names: Array<string> = [];

  for (const row of await page.locator(`#${TABLE_ID}-body > tr`).all()) {
    const text: string = await row.innerText();

    names.push(
      CREATORS.find(([monitor]: [string, string | null]): boolean => {
        return text.includes(monitor);
      })?.[0] || text,
    );
  }

  return names;
}

async function titles(page: Page): Promise<Array<string>> {
  return (await page.locator("thead th").allInnerTexts())
    .map((title: string): string => {
      return title.trim();
    })
    .filter((title: string): boolean => {
      return title !== "";
    });
}

// Each column's name, and on how many lines it is drawn.
async function linesOfTitles(page: Page): Promise<Array<[string, number]>> {
  return await page
    .locator("thead th span[lang]")
    .evaluateAll((names: Array<Element>): Array<[string, number]> => {
      return names.map((name: Element): [string, number] => {
        const range: Range = document.createRange();

        range.selectNodeContents(name);

        const tops: Set<number> = new Set(
          Array.from(range.getClientRects()).map((line: DOMRect): number => {
            return Math.round(line.top);
          }),
        );

        return [name.textContent || "", tops.size];
      });
    });
}

async function openPicker(
  page: Page,
  language: string = "en",
): Promise<Locator> {
  await page
    .getByRole("button", { name: dashboardWord(language, "More options") })
    .first()
    .click();
  await page
    .getByRole("menuitem", {
      name: dashboardWord(language, "Columns"),
      exact: true,
    })
    .click();

  const dialog: Locator = page.getByRole("dialog");

  await expect(dialog.getByTestId("column-customization-list")).toBeVisible();

  return dialog;
}

// Switches both columns on, as a person does: in the column picker.
async function switchOn(
  page: Page,
  language: string = "en",
  columns: Array<string> = BOTH_COLUMNS,
): Promise<void> {
  const picker: Locator = await openPicker(page, language);

  for (const column of columns) {
    await picker.getByTestId(`column-toggle-${column}`).check();
  }

  await screenshot(page, "record-creator-picker");
  await picker.getByTestId("modal-footer-submit-button").click();
  await expect(picker).toHaveCount(0);
  await expect(page.getByTestId("record-creator").first()).toBeVisible();
}

async function openFilters(page: Page): Promise<Locator> {
  await page.getByTestId("model-table-filter-button").first().click();

  const createdBy: Locator = page.getByTestId("entity-filter-search").last();

  await expect(createdBy).toBeVisible();

  return createdBy;
}

function menu(page: Page): Locator {
  return page.getByTestId("entity-dropdown-menu");
}

// Where Ada's name and email are drawn, among the people the filter offers.
async function offeredPerson(page: Page): Promise<[FrameBox, FrameBox]> {
  const person: Locator = menu(page).getByRole("option", { name: ADA });

  return (await boxesInOneFrame([
    person.getByText(ADA, { exact: true }),
    person.getByText(ADA_EMAIL, { exact: true }),
  ])) as [FrameBox, FrameBox];
}

async function applyFilters(page: Page): Promise<void> {
  const apply: Locator = page.getByTestId("modal-footer-submit-button");

  await apply.click();
  await expect(apply).toHaveCount(0);
}

test.describe("who created each monitor, and when", () => {
  test("the column picker offers both, off; switched on, they join the table with their values", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { isShown: false });

    const before: Array<string> = await titles(page);

    expect(before).not.toContain("Created By");
    expect(before).not.toContain("Created");
    // A list that shows neither asks the server for neither.
    expect(
      (await fixture(page)).listRequests
        .filter((request: { tableName: string }): boolean => {
          return request.tableName === "Monitor";
        })
        .filter((request: { select: Record<string, unknown> }): boolean => {
          return "createdByUser" in (request.select || {});
        }),
    ).toEqual([]);

    const picker: Locator = await openPicker(page);

    await expect(
      picker.getByTestId("column-toggle-createdByUser"),
    ).not.toBeChecked();
    await expect(
      picker.getByTestId("column-toggle-createdAt"),
    ).not.toBeChecked();
    await page.keyboard.press("Escape");
    await expect(picker).toHaveCount(0);
    await switchOn(page);

    const after: Array<string> = await titles(page);

    // The last of the list's columns, before the row's buttons.
    expect(after.indexOf("Created By")).toBe(before.length - 1);
    expect(after.indexOf("Created")).toBe(before.length);

    for (const [monitor, creator] of CREATORS) {
      if (creator === NOT_RECORDED) {
        await expect(creatorOf(rowOf(page, monitor))).toHaveCount(0);
        await expect(
          rowOf(page, monitor).getByTitle("Not recorded"),
        ).toBeVisible();
      } else {
        await expect(creatorOf(rowOf(page, monitor))).toHaveText(creator);
      }
    }
  });

  test("a creator sits on the row's own line, a picture beside the name, and rows are as high as ever", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { isShown: false });

    const without: Array<number> = await rowHeights(page);

    expect(without).toHaveLength(CREATORS.length);
    await open(page);
    expect(await rowHeights(page)).toEqual(without);

    for (const [monitor, creator] of CREATORS) {
      if (creator === NOT_RECORDED) {
        continue;
      }

      const row: Locator = rowOf(page, monitor);
      const [name, who, picture] = (await boxesInOneFrame([
        row.getByText(monitor, { exact: true }),
        creatorOf(row),
        row.getByTestId("record-creator").locator("[aria-hidden]").first(),
      ])) as [FrameBox, FrameBox, FrameBox];
      const middleOf: (box: FrameBox) => number = (box: FrameBox): number => {
        return box.y + box.height / 2;
      };

      expect(
        Math.abs(middleOf(who) - middleOf(name)),
        `${creator} beside ${monitor}`,
      ).toBeLessThanOrEqual(1);
      expect(
        Math.abs(middleOf(picture) - middleOf(who)),
        `the picture of ${creator}`,
      ).toBeLessThanOrEqual(1.5);
      expect(who.x).toBeGreaterThan(picture.x + picture.width);
    }

    await expectNoSidewaysScroll(page);
    await screenshot(page, "record-creator-list");
  });

  /*
   * The hard case: every column the list opens with, both of these, a long
   * name for the monitor and for who created it, five labels and three
   * owners. The day goes under who created it, or both go under the
   * monitor's name, before the rows scroll under their buttons.
   */
  for (const language of ["en", "de"]) {
    test(`with long names the list still fits its card at 1280px, in ${language}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, {
        width: 1280,
        isShown: false,
        isLongNamed: true,
        language: language,
      });
      await switchOn(page, language);
      await settled(page);

      const creator: Locator = page.getByTestId("record-creator").first();

      await expect(creatorOf(creator)).toHaveText(LONG_NAME);
      await expect(page.getByTestId("table-scroll")).toHaveAttribute(
        "data-overflowing",
        "false",
      );
      await expectNoSidewaysScroll(page);

      const [who, card, lastButton] = (await boxesInOneFrame([
        creator,
        page.getByTestId("card").first(),
        page
          .locator(`#${TABLE_ID}-body > tr`)
          .first()
          .getByRole("button")
          .last(),
      ])) as [FrameBox, FrameBox, FrameBox];

      /*
       * Two lines in its column, or three small ones under the monitor's
       * name, whole under the pointer, and the row's buttons on the card.
       */
      expect(who.height).toBeLessThanOrEqual(60);
      expect(lastButton.x + lastButton.width).toBeLessThanOrEqual(
        card.x + card.width,
      );
      await screenshot(page, `record-creator-long-1280-${language}`);
      await creator.hover();
      await expect(page.getByRole("tooltip")).toContainText(LONG_NAME);
    });
  }

  /*
   * And in the lists that are the fullest, in the card a laptop leaves them
   * beside the side menu: whoever switches the two on never has to scroll
   * a list sideways, or further, for them.
   */
  for (const language of ["en", "de", "ja"]) {
    for (const [list, columns] of [
      ["monitors?data=creators&names=long", BOTH_COLUMNS],
      ["incidents?data=long", BOTH_COLUMNS],
      // It has a "Created" of its own, which is always on.
      ["alerts?data=long", ["createdByUser"]],
      ["status-pages?data=long", BOTH_COLUMNS],
    ] as Array<[string, Array<string>]>) {
      test(`switched on, they make no list scroll sideways on a laptop: ${list} in ${language}`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width: 1440, height: 900 });
        await page.goto(
          `/dashboard/${PROJECT}/${list}&wide=1&lang=${language}`,
        );
        await settled(page);

        const without: Array<number> = await pastTheCard(page);

        await switchOn(page, language, columns);

        const withThem: Array<number> = await pastTheCard(page);

        LAPTOPS_BESIDE_THE_SIDE_MENU.forEach(
          (width: number, index: number): void => {
            expect(
              withThem[index],
              `past its card in a window of ${width}px`,
            ).toBeLessThanOrEqual(without[index]!);
          },
        );
      });
    }
  }

  /*
   * Japanese puts no spaces between its words, so a browser may break it
   * after any character: to make room for the two, "Response Time" stood
   * eight lines tall over its values, one character to a line.
   */
  test("in Japanese every column's name keeps to two lines", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`${MONITORS}&wide=1&lang=ja`);
    await settled(page);
    await switchOn(page, "ja");

    for (const width of LAPTOPS_BESIDE_THE_SIDE_MENU) {
      await page.setViewportSize({ width: width, height: 900 });
      await settled(page);

      const lines: Array<[string, number]> = await linesOfTitles(page);

      expect(
        lines.map(([title]: [string, number]): string => {
          return title;
        }),
      ).toContain(dashboardWord("ja", "Response Time"));

      for (const [title, count] of lines) {
        expect(
          count,
          `the lines of ${title} in a window of ${width}px`,
        ).toBeLessThanOrEqual(2);
      }

      await expectNoSidewaysScroll(page);
    }

    await page.setViewportSize({
      width: LAPTOPS_BESIDE_THE_SIDE_MENU[1]!,
      height: 900,
    });
    await settled(page);
    await screenshot(page, "record-creator-ja-headers");
  });

  test("with room for one more column, the day goes under who created it, whole on its line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openBesideTheSideMenu(page, MONITORS, 1);

    const shown: Array<string> = await titles(page);

    expect(shown).toContain("Created By");
    expect(shown).not.toContain("Created");

    /*
     * Under a name, and under the dash of what nobody recorded, which is
     * narrower than a day.
     */
    for (const [monitor, day] of [
      ["Orders queue depth", /^Oct 6(, 2026)?/],
      ["Legacy status page", /^Mar 4, 2025$/],
    ] as Array<[string, RegExp]>) {
      const date: Locator = rowOf(page, monitor)
        .getByTestId("table-folded-value")
        .getByTestId("table-date");

      await expect(date).toHaveText(day);
      expect((await date.boundingBox())!.height).toBeLessThanOrEqual(24);
    }

    await screenshot(page, "record-creator-day-under-the-name");
  });

  test("without the room for a column they are one small line under the monitor's name", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openBesideTheSideMenu(page, `${MONITORS}&names=long`, 0);

    const shown: Array<string> = await titles(page);

    expect(shown).not.toContain("Created By");
    expect(shown).not.toContain("Created");

    const linesOf: (monitor: string) => Locator = (
      monitor: string,
    ): Locator => {
      return rowOf(page, monitor).locator(
        '[data-testid="table-folded-value"]:visible',
      );
    };

    await expect(linesOf("Orders queue depth")).toHaveText([
      /^Created Oct 6(, 2026)? by Ada Lovelace$/,
    ]);
    // Nobody recorded who: the day alone.
    await expect(linesOf("Legacy status page")).toHaveText([
      /^Created Mar 4, 2025$/,
    ]);
    await expectNoAxeViolations(page, {
      include: [`#${TABLE_ID}-body`],
      rules: ["color-contrast"],
      message: "the small line under each monitor's name",
    });
    await screenshot(page, "record-creator-line");

    // Who it was in full, and when, is under the pointer there too.
    await linesOf("Orders queue depth").hover();

    const tooltip: Locator = page.getByRole("tooltip");

    await expect(tooltip).toContainText(`${ADA} via an MCP client`);
    await expect(tooltip).toContainText(/Created Oct 0?6,? 2026/);
  });

  /*
   * With long names and labels the German list scrolls whatever is
   * switched on, and squeezes the names to the width of a short word: there
   * the line stood wider than its column, every word cut off at its end.
   */
  for (const shown of [BOTH_COLUMNS, ["createdAt"]]) {
    test(`in the narrowest column, no word of the line is cut off: ${shown.join(" and ")}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({
        width: LAPTOPS_BESIDE_THE_SIDE_MENU[0]!,
        height: 900,
      });
      await page.goto(`${MONITORS}&names=long&wide=1&lang=de`);
      await settled(page);

      const picker: Locator = await openPicker(page, "de");

      for (const column of shown) {
        await picker.getByTestId(`column-toggle-${column}`).check();
      }

      await picker.getByTestId("modal-footer-submit-button").click();
      await expect(picker).toHaveCount(0);

      const lines: Locator = page.locator(
        `#${TABLE_ID}-body [data-testid="table-folded-value"]:visible`,
      );

      await expect(lines).toHaveCount(CREATORS.length);
      await settled(page);

      const pastTheColumn: Array<number> = await lines.evaluateAll(
        (values: Array<Element>): Array<number> => {
          return values.map((value: Element): number => {
            const range: Range = document.createRange();

            range.selectNodeContents(value);

            const end: number = Math.max(
              ...Array.from(range.getClientRects()).map(
                (line: DOMRect): number => {
                  return line.right;
                },
              ),
            );

            return end - value.parentElement!.getBoundingClientRect().right;
          });
        },
      );

      for (const past of pastTheColumn) {
        expect(past).toBeLessThanOrEqual(0.5);
      }

      await screenshot(page, `record-creator-line-de-${shown.length}`);
    });
  }

  test("the pointer reads who it was in full, and when", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);
    // The cell names the member; their assistant is said in full here.
    await rowOf(page, "Orders queue depth")
      .getByTestId("record-creator")
      .hover();

    const tooltip: Locator = page.getByRole("tooltip");

    await expect(tooltip).toContainText(`${ADA} via an MCP client`);
    await expect(tooltip).toContainText(/Created Oct 0?6,? 2026/);
  });

  test("sorted by it, the people come by name and then what is no person, a kind at a time", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    const createdBy: Locator = page.getByRole("columnheader", {
      name: "Created By",
    });
    // Ada's two are together, what their assistant made first.
    const people: Record<string, Array<string>> = {
      ascending: [
        "Orders queue depth",
        "Checkout API",
        "Marketing Website",
        "Payments webhook",
      ],
      descending: [
        "Payments webhook",
        "Marketing Website",
        "Orders queue depth",
        "Checkout API",
      ],
    };
    // An API key's, OneUptime's own, a workflow's, and what nobody recorded.
    const others: Array<string> = [
      "Primary Database Ping",
      "prod-web-01 is reporting",
      "Acme Retail status API",
      "Legacy status page",
    ];
    const seen: Array<string> = ["none"];

    for (const click of ["first", "second"]) {
      await createdBy.getByRole("button").first().click();
      await expect(createdBy).not.toHaveAttribute(
        "aria-sort",
        seen[seen.length - 1]!,
      );

      const order: string = (await createdBy.getAttribute("aria-sort"))!;

      await expect
        .poll(
          () => {
            return shownMonitors(page);
          },
          { message: `the list after the ${click} click, ${order}` },
        )
        .toEqual([...people[order]!, ...others]);
      seen.push(order);
    }

    expect([...seen].sort()).toEqual(["ascending", "descending", "none"]);
  });
});

test.describe("the Created By filter", () => {
  test("is found in the Filter dialog, becomes a chip, and is kept by the address", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);
    await expect(page.getByTestId("applied-filter-chip")).toHaveCount(0);

    const createdBy: Locator = await openFilters(page);

    await createdBy.scrollIntoViewIfNeeded();
    await createdBy.getByRole("combobox").click();
    // What is no person comes first; the project's people after it.
    await expect(menu(page).getByRole("option").first()).toHaveText(
      "OneUptime",
    );
    await expect(menu(page).getByRole("option", { name: ADA })).toBeVisible();

    // Two people of one name are told apart by their email, at the row's end.
    const [name, email] = await offeredPerson(page);

    expect(
      Math.abs(email.y + email.height / 2 - (name.y + name.height / 2)),
    ).toBeLessThanOrEqual(1.5);
    expect(email.x).toBeGreaterThan(name.x + name.width);
    await screenshot(page, "record-creator-filter-open");
    await menu(page).getByRole("option", { name: "API key" }).click();
    await menu(page).getByRole("option", { name: ADA }).click();
    await page.keyboard.press("Escape");
    await applyFilters(page);

    const expected: Array<string> = [
      "Checkout API",
      "Primary Database Ping",
      "Orders queue depth",
    ];
    const chip: Locator = page.getByTestId("applied-filter-chip");

    await expect
      .poll(() => {
        return shownMonitors(page);
      })
      .toEqual(expected);
    await expect(chip).toHaveCount(1);
    await expect(chip).toContainText(
      "Created By is any of: API key, Ada Lovelace",
    );
    await screenshot(page, "record-creator-chip");

    // A colleague opens the link: the same list, named the same way.
    await page.reload();
    await settled(page);
    expect(await shownMonitors(page)).toEqual(expected);
    await expect(chip).toContainText(
      "Created By is any of: API key, Ada Lovelace",
    );

    await page.getByTestId("applied-filter-chip-remove").click();
    await expect
      .poll(() => {
        return shownMonitors(page);
      })
      .toHaveLength(CREATORS.length);
  });

  test("finds someone who has left the project by what they created", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page);

    const createdBy: Locator = await openFilters(page);

    await createdBy.getByRole("combobox").click();
    await expect(menu(page).getByRole("option", { name: ADA })).toBeVisible();
    await expect(
      menu(page).getByRole("option", { name: "Katherine Johnson" }),
    ).toHaveCount(0);

    await createdBy.getByRole("combobox").fill("kath");
    await menu(page).getByRole("option", { name: "Katherine Johnson" }).click();
    await page.keyboard.press("Escape");
    await applyFilters(page);

    await expect
      .poll(() => {
        return shownMonitors(page);
      })
      .toEqual(["Payments webhook"]);
    await expect(page.getByTestId("applied-filter-chip")).toContainText(
      "Created By is Katherine Johnson",
    );
  });
});

test.describe("on a phone", () => {
  test.use({ hasTouch: true });

  test("a card names the creator, leaves out what nobody recorded, and fits", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, PHONE);

    const card: Locator = rowOf(page, "Primary Database Ping");
    const legacy: Locator = rowOf(page, "Legacy status page");

    await expect(card).toContainText("Created By");
    await expect(creatorOf(card)).toHaveText("Terraform (API key)");
    await expect(legacy).toContainText("Created");
    await expect(legacy).not.toContainText("Created By");
    await expectNoSidewaysScroll(page);
    await screenshot(page, "record-creator-phone");
  });

  test("a first tap on it says who and when, and the record stays closed", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, PHONE);

    const creator: Locator = rowOf(page, "Checkout API").getByTestId(
      "record-creator",
    );
    const before: string = page.url();

    await creator.tap();
    await expect(page.getByRole("tooltip")).toContainText(ADA);
    expect(page.url()).toBe(before);
  });

  test("the filter names people whole, its chip fits the card, and its dialog the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, PHONE);

    const createdBy: Locator = await openFilters(page);

    await createdBy.scrollIntoViewIfNeeded();
    await createdBy.getByRole("combobox").click();
    await expect(menu(page).getByRole("option", { name: ADA })).toBeVisible();

    // The name is whole, on one line, and the email under it.
    const [name, email] = await offeredPerson(page);

    expect(name.height).toBeLessThanOrEqual(24);
    expect(email.y).toBeGreaterThanOrEqual(name.y + name.height - 1);
    expect(Math.abs(email.x - name.x)).toBeLessThanOrEqual(1);
    await screenshot(page, "record-creator-filter-phone");
    await menu(page).getByRole("option", { name: "Workflow" }).click();
    await expectNoSidewaysScroll(page);
    await page.keyboard.press("Escape");
    await applyFilters(page);
    await expect(page.getByTestId("applied-filter-chip")).toContainText(
      "Created By is Workflow",
    );
    await expectNoSidewaysScroll(page);
  });
});

for (const theme of ["light", "dark"]) {
  test(`every word of it is legible in the ${theme} theme`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { theme: theme });
    await expectNoAxeViolations(page, {
      include: [`#${TABLE_ID}-body`],
      rules: ["color-contrast"],
      message: `the list in the ${theme} theme`,
    });

    await rowOf(page, "Checkout API").getByTestId("record-creator").hover();
    await expect(page.getByRole("tooltip")).toContainText(ADA);
    await settled(page);
    await expectNoAxeViolations(page, {
      include: ["[role=tooltip]"],
      rules: ["color-contrast"],
      message: `what the pointer reads in the ${theme} theme`,
    });
    await screenshot(page, `record-creator-${theme}`);
  });
}

for (const language of ["de", "fa"]) {
  test(`in ${language}, the page's words are the reader's and a name stays as it is written`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { language: language });

    expect(await titles(page)).toEqual(
      expect.arrayContaining([
        dashboardWord(language, "Created By"),
        dashboardWord(language, "Created"),
      ]),
    );
    await expect(creatorOf(rowOf(page, "Checkout API"))).toHaveText(ADA);
    await expect(creatorOf(rowOf(page, "Primary Database Ping"))).toHaveText(
      dashboardWord(language, "{{name}} (API key)").replace(
        "{{name}}",
        "Terraform",
      ),
    );

    const [picture, name] = (await boxesInOneFrame([
      rowOf(page, "Checkout API")
        .getByTestId("record-creator")
        .locator("[aria-hidden]")
        .first(),
      creatorOf(rowOf(page, "Checkout API")),
    ])) as [FrameBox, FrameBox];

    // The picture stands before the name, the way the page reads.
    expect(language === "fa" ? picture.x > name.x : picture.x < name.x).toBe(
      true,
    );
    await expectNoSidewaysScroll(page);
    await screenshot(page, `record-creator-${language}`);
  });
}
