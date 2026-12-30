import {
  expect,
  JSHandle,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs";
import path from "path";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { luminanceOf } from "../SuiteHelpers/Popups";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * WHAT A PICKER LISTS CAN BE READ, AND TOLD APART (#14304).
 *
 * "Add responder" listed two on-call schedules as "Alpha Service - Team X..."
 * and "Alpha Service - Team X...": a list 320 pixels wide in a dialog twice
 * as wide, every name cut to one line, Primary and Secondary cut off with
 * it, and under each name a line repeating the heading above.
 *
 * Drawn from the production components over names that differ only at their
 * end (Fixture/Pickers.js, `?section=pickers`): the escalation rule's Notify
 * field in its dialog, the same list opened from a small button, a record's
 * dropdown, a plain one and a list's filter. Measured here is what jsdom
 * cannot: that no name is cut at any width, up to the 100 characters a name
 * can have, that a heading stays in sight without covering the row the
 * keyboard is on, and that the list is as wide as its field only when a name
 * needs it. It stays open after a pick, and as wide as its field it lay over
 * the button that saves the dialog.
 *
 * On a phone that button is as wide as the dialog, at the foot of the screen,
 * and the list under a field lay over it whatever its width, with a single row
 * in sight in "Create New On-Call Schedule" (#22203): it stands on its own
 * button there, and goes where that goes.
 */

const PORT: string = process.env["SHARED_UI_FIXTURE_PORT"] || "4329";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const ROUTE: string = `/dashboard/${PROJECT_ID}/shared-ui?section=pickers`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/shared-ui",
);

const PRIMARY: string = "Alpha Service - Team X - Business Hours - Primary";
const SECONDARY: string = "Alpha Service - Team X - Business Hours - Secondary";
const OUT_OF_HOURS: string = "Alpha Service - Team X - Out of Hours - Primary";
// 100 characters, the most a schedule's name can have.
const LONGEST: string =
  "Customer payments platform (EMEA, APAC) - Follow the sun, weekends and bank holidays - Escalation 02";

interface FixtureRecord {
  unmodelled: Array<string>;
}

// What the browser says of the page itself: "ResizeObserver loop …".
interface WindowErrors {
  __windowErrors: Array<string>;
}

interface WindowSize {
  name: string;
  width: number;
  height: number;
}

const LAPTOP: WindowSize = { name: "a laptop", width: 1280, height: 900 };
const PHONE: WindowSize = { name: "a phone", width: 390, height: 844 };
const SMALL_PHONE: WindowSize = {
  name: "a small phone",
  width: 360,
  height: 740,
};
const SIZES: Array<WindowSize> = [LAPTOP, PHONE, SMALL_PHONE];

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });
  // A size changed while the browser hands sizes out is no "pageerror".
  await page.addInitScript((): void => {
    const heard: WindowErrors = window as unknown as WindowErrors;
    heard.__windowErrors = [];
    window.addEventListener("error", (event: ErrorEvent): void => {
      heard.__windowErrors.push(event.message);
    });
  });

  // Nothing may leave the fixture.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());

    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }

    await route.abort();
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || []).toEqual([]);
  expect(
    await page.evaluate((): Array<string> => {
      return (window as unknown as WindowErrors).__windowErrors;
    }),
  ).toEqual([]);
  expect(
    (
      await page.evaluate((): FixtureRecord => {
        return (window as unknown as { __fixture: FixtureRecord }).__fixture;
      })
    ).unmodelled,
  ).toEqual([]);
});

async function openPage(
  page: Page,
  size: WindowSize,
  query: string = "",
): Promise<void> {
  await page.setViewportSize({ width: size.width, height: size.height });
  await page.goto(`${ROUTE}${query}`);
  await expect(page.getByTestId("section-pickers")).toBeVisible({
    timeout: 60000,
  });
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
}

async function screenshot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}.png`),
    animations: "disabled",
  });
}

const list: (page: Page) => Locator = (page: Page): Locator => {
  return page.getByTestId("people-search-popup");
};

// The rule's dialog, and the list its Notify field opens.
async function openResponders(
  page: Page,
  rule: "new" | "saved" = "new",
): Promise<void> {
  await page
    .getByTestId(
      rule === "new" ? "open-new-escalation-rule" : "open-escalation-rule",
    )
    .click();
  await page.getByTestId("people-picker-add-button").click();
  await expect(list(page)).toBeVisible();
  await expect(rowNamed(page, PRIMARY).first()).toBeVisible();
}

// The rows of any open list that hold a name.
function rowNamed(page: Page, name: string): Locator {
  return page.getByRole("option").filter({ hasText: name });
}

interface DrawnName {
  text: string;
  // Pixels of its text below, or beside, what is drawn of it.
  cutBy: number;
}

/*
 * Every name in the open lists, and by how much each is cut: what its text
 * takes against the box it is drawn in, and against the row and the list
 * around it.
 */
async function readNames(page: Page): Promise<Array<DrawnName>> {
  return await page.evaluate((): Array<DrawnName> => {
    return Array.from(document.querySelectorAll('[role="option"]')).map(
      (row: Element): DrawnName => {
        const text: Text | null = document
          .createTreeWalker(row, NodeFilter.SHOW_TEXT, {
            acceptNode: (node: Node): number => {
              // Past an avatar's initials, to the name.
              return (node.textContent || "").trim().length > 3
                ? NodeFilter.FILTER_ACCEPT
                : NodeFilter.FILTER_SKIP;
            },
          })
          .nextNode() as Text | null;

        if (!text) {
          return { text: row.textContent || "", cutBy: Number.NaN };
        }

        const range: Range = document.createRange();
        range.selectNodeContents(text);
        const drawn: DOMRect = range.getBoundingClientRect();
        let cutBy: number = 0;

        for (
          let box: Element | null = text.parentElement;
          box;
          box = box === row ? null : box.parentElement
        ) {
          const around: DOMRect = box.getBoundingClientRect();
          cutBy = Math.max(
            cutBy,
            drawn.right - around.right,
            around.left - drawn.left,
            drawn.bottom - around.bottom,
          );
        }

        return { text: text.textContent || "", cutBy: Math.round(cutBy) };
      },
    );
  });
}

async function expectWholeNames(
  page: Page,
  names: Array<string>,
): Promise<void> {
  await expect
    .poll(async (): Promise<Array<string>> => {
      return (await readNames(page)).map((drawn: DrawnName): string => {
        return drawn.text;
      });
    })
    .toEqual(expect.arrayContaining(names));

  expect(
    (await readNames(page)).filter((drawn: DrawnName): boolean => {
      return drawn.cutBy !== 0;
    }),
  ).toEqual([]);
}

async function boxOf(
  locator: Locator,
): Promise<{ x: number; y: number; width: number; height: number }> {
  const box: Awaited<ReturnType<Locator["boundingBox"]>> =
    await locator.boundingBox();
  expect(box).not.toBeNull();
  return box!;
}

interface ActiveRow {
  name: string;
  // What of the row the list shows: 0 when all of it is.
  above: number;
  below: number;
}

// The row Enter would pick, against its heading and the list's two edges.
async function readActiveRow(page: Page): Promise<ActiveRow> {
  return await page.evaluate((): ActiveRow => {
    const search: Element = document.activeElement!;
    const row: HTMLElement = document.getElementById(
      search.getAttribute("aria-activedescendant") || "",
    )!;
    const listbox: Element = document.getElementById(
      search.getAttribute("aria-controls") || "",
    )!;
    const heading: Element | null | undefined = row
      .closest('[role="group"]')
      ?.querySelector("[data-list-heading]");
    const box: DOMRect = row.getBoundingClientRect();
    const around: DOMRect = listbox.getBoundingClientRect();
    const top: number = heading
      ? heading.getBoundingClientRect().bottom
      : around.top;

    return {
      name: row.textContent || "",
      above: Math.max(0, Math.round(top - box.top)),
      below: Math.max(0, Math.round(box.bottom - around.bottom)),
    };
  });
}

/*
 * The list lies over its field, from edge to edge of it - on a phone, where
 * a dialog leaves the field little, as far as the window has room.
 */
async function expectAsWideAsItsField(
  page: Page,
  size: WindowSize,
): Promise<void> {
  const [field, popup] = (await boxesInOneFrame([
    page.getByTestId("people-picker"),
    list(page),
  ])) as [FrameBox, FrameBox];

  if (size === LAPTOP) {
    expect(Math.abs(popup.x - field.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(popup.width - field.width)).toBeLessThanOrEqual(1);
    return;
  }

  expect(popup.x).toBeLessThanOrEqual(field.x + 1);
  expect(popup.x + popup.width).toBeGreaterThanOrEqual(
    field.x + field.width - 1,
  );
  expect(popup.x).toBeGreaterThanOrEqual(8);
  expect(popup.x + popup.width).toBeLessThanOrEqual(size.width - 8);
}

// A name goes on to a second line in a list this wide, and no further.
const NARROW_LIST_PX: number = 320;

test("names that fit on two lines leave the dialog's button free, so it can be pressed right after a pick", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, LAPTOP, "&names=usual");
  await openResponders(page);

  await expectWholeNames(page, [PRIMARY, SECONDARY, OUT_OF_HOURS]);

  const [field, popup] = (await boxesInOneFrame([
    page.getByTestId("people-picker"),
    list(page),
  ])) as [FrameBox, FrameBox];
  expect(Math.round(popup.width)).toBe(NARROW_LIST_PX);
  expect(Math.abs(popup.x - field.x)).toBeLessThanOrEqual(1);
  expect(field.width).toBeGreaterThan(NARROW_LIST_PX);

  await rowNamed(page, PRIMARY).first().click();
  await expect(
    page.getByTestId("people-chip").filter({ hasText: PRIMARY }),
  ).toBeVisible();
  // Open for the next pick, over what stands under the field.
  await expect(list(page)).toBeVisible();
  await screenshot(page, "picker-names-button-beside-the-list");

  /*
   * One press, on the button's middle: Playwright does not press a button
   * that something else covers there.
   */
  await page
    .getByRole("dialog", { name: "Edit Escalation Rule" })
    .getByRole("button", { name: /^Save Changes/ })
    .click({ timeout: 5000 });
  await expect(
    page.getByRole("dialog", { name: "Edit Escalation Rule" }),
  ).toBeHidden();
  await expect(list(page)).toBeHidden();
});

interface PhoneDialog {
  what: string;
  title: string;
  opensWith: string;
  submit: RegExp;
  // Who is picked in it.
  pick: string;
}

const PHONE_DIALOGS: Array<PhoneDialog> = [
  {
    what: "a new schedule",
    title: "Create New On-Call Schedule",
    opensWith: "open-new-schedule",
    submit: /^Create On-Call Schedule/,
    pick: "Dana Kim",
  },
  {
    what: "a new rule",
    title: "Edit Escalation Rule",
    opensWith: "open-new-escalation-rule",
    submit: /^Save Changes/,
    pick: SECONDARY,
  },
  {
    what: "a rule with four responders",
    title: "Edit Escalation Rule",
    opensWith: "open-escalation-rule",
    submit: /^Save Changes/,
    pick: SECONDARY,
  },
];

// How many of the list's rows are in sight as a whole.
async function rowsInSight(page: Page): Promise<number> {
  return await page.getByRole("listbox").evaluate((box: Element): number => {
    const around: DOMRect = box.getBoundingClientRect();

    return Array.from(box.querySelectorAll('[role="option"]')).filter(
      (row: Element): boolean => {
        const drawn: DOMRect = row.getBoundingClientRect();
        return drawn.top >= around.top && drawn.bottom <= around.bottom;
      },
    ).length;
  });
}

// The list stands on the button that opened it: what is picked is under it.
async function expectListOnItsButton(page: Page): Promise<void> {
  await expect
    .poll(async (): Promise<number> => {
      const [popup, button] = (await boxesInOneFrame([
        list(page),
        page.getByTestId("people-picker-add-button"),
      ])) as [FrameBox, FrameBox];
      return Math.round(button.y - popup.y - popup.height);
    })
    .toBe(4);

  for (const chip of await page.getByTestId("people-chip").all()) {
    const [popup, box] = (await boxesInOneFrame([list(page), chip])) as [
      FrameBox,
      FrameBox,
    ];
    expect(box.y).toBeGreaterThanOrEqual(popup.y + popup.height);
  }
}

interface Followed {
  // Every place it was drawn at, in pixels from the top.
  places: Set<number>;
  isOver: boolean;
}

/*
 * Where the search box is, in every frame until it is asked for: a list that
 * jumps for a frame under somebody's typing is seen too.
 */
async function followSearchBox(
  page: Page,
): Promise<() => Promise<Array<number>>> {
  const following: JSHandle<Followed> = await page
    .getByTestId("people-search-input")
    .evaluateHandle((box: Element): Followed => {
      const followed: Followed = { places: new Set<number>(), isOver: false };
      const look: () => void = (): void => {
        followed.places.add(Math.round(box.getBoundingClientRect().y));

        if (!followed.isOver) {
          window.requestAnimationFrame(look);
        }
      };
      look();
      return followed;
    });

  return async (): Promise<Array<number>> => {
    return await following.evaluate((followed: Followed): Array<number> => {
      followed.isOver = true;
      return Array.from(followed.places);
    });
  };
}

for (const size of [PHONE, SMALL_PHONE]) {
  for (const dialog of PHONE_DIALOGS) {
    test(`${size.name}: the list of ${dialog.what} stands on its button, and leaves what is picked and the dialog's buttons free`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openPage(page, size);
      await page.getByTestId(dialog.opensWith).click();
      const sheet: Locator = page.getByRole("dialog", { name: dialog.title });

      if (dialog.opensWith === "open-new-schedule") {
        await sheet.getByRole("textbox", { name: /^Name/ }).fill("Platform");
      }

      await page.getByTestId("people-picker-add-button").click();
      await expect(rowNamed(page, dialog.pick).first()).toBeVisible();
      await expectListOnItsButton(page);
      expect(await rowsInSight(page)).toBeGreaterThanOrEqual(3);
      await screenshot(
        page,
        `picker-phone-${dialog.opensWith.replace("open-", "")}-${size.width}`,
      );

      // The dialog grows upwards, and the list goes up with its button.
      const button: Locator = page.getByTestId("people-picker-add-button");
      const buttonBefore: number = (await boxOf(button)).y;
      await rowNamed(page, dialog.pick).first().click();
      await expect(
        page.getByTestId("people-chip").filter({ hasText: dialog.pick }),
      ).toBeVisible();
      expect((await boxOf(button)).y).toBeLessThan(buttonBefore - 20);
      await expectListOnItsButton(page);

      // Many rows, two, none and many again: the box typed in stays put.
      const search: Locator = page.getByTestId("people-search-input");
      const rows: number = await page.getByRole("option").count();
      const readPlaces: () => Promise<Array<number>> =
        await followSearchBox(page);
      await search.fill("dana");
      await expect(page.getByRole("option")).toHaveCount(2);
      await search.fill("nobody of this name");
      await expect(page.getByRole("option")).toHaveCount(0);
      await expect(page.getByText("No matches found.")).toBeVisible();
      await expectListOnItsButton(page);
      await search.fill("");
      await expect(page.getByRole("option")).toHaveCount(rows);
      expect(await readPlaces()).toHaveLength(1);
      await screenshot(
        page,
        `picker-phone-${dialog.opensWith.replace("open-", "")}-picked-${size.width}`,
      );

      // One press, with the list still open.
      await sheet
        .getByRole("button", { name: dialog.submit })
        .click({ timeout: 5000 });
      await expect(sheet).toBeHidden();
      await expect(list(page)).toBeHidden();
    });
  }
}

test("a laptop: the list stays where it opened while names are picked", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, LAPTOP, "&names=usual");
  await openResponders(page);
  const [popup, button] = (await boxesInOneFrame([
    list(page),
    page.getByTestId("people-picker-add-button"),
  ])) as [FrameBox, FrameBox];
  expect(Math.round(popup.y - button.y - button.height)).toBe(4);

  await rowNamed(page, PRIMARY).first().click();
  await expect(
    page.getByTestId("people-chip").filter({ hasText: PRIMARY }),
  ).toBeVisible();

  expect((await boxOf(list(page))).y).toBe(popup.y);
});

test("the list grows for a long name a search brings, and gets no narrower until it closes", async ({
  page,
}: {
  page: Page;
}) => {
  const widthOf: () => Promise<number> = async (): Promise<number> => {
    return Math.round((await boxOf(list(page))).width);
  };

  await openPage(page, LAPTOP, "&names=usual");
  await openResponders(page);
  expect(await widthOf()).toBe(NARROW_LIST_PX);

  await page.getByTestId("people-search-input").fill("customer");
  await expectWholeNames(page, [LONGEST]);
  await expectAsWideAsItsField(page, LAPTOP);

  await page.getByTestId("people-search-input").fill("");
  await expectWholeNames(page, [PRIMARY, SECONDARY]);
  await expect(rowNamed(page, LONGEST)).toHaveCount(0);
  await expectAsWideAsItsField(page, LAPTOP);

  await page.keyboard.press("Escape");
  await expect(list(page)).toBeHidden();
  await page.getByTestId("people-picker-add-button").click();
  await expect(rowNamed(page, PRIMARY).first()).toBeVisible();
  expect(await widthOf()).toBe(NARROW_LIST_PX);
});

for (const size of SIZES) {
  test(`${size.name}: the list is as wide as its field for a long name, and every name is whole`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, size);
    await openResponders(page);
    await expectAsWideAsItsField(page, size);

    await expectWholeNames(page, [
      PRIMARY,
      SECONDARY,
      OUT_OF_HOURS,
      LONGEST,
      "payments-platform-production-eu-west-1-checkout-latency-primary",
      "Maximiliana Konstantinopolski-Featherstonehaugh",
      "Platform Engineering - Observability and Reliability - EMEA",
    ]);

    // The list scrolls down, never sideways.
    expect(
      await page.getByRole("listbox").evaluate((element: Element): number => {
        return element.scrollWidth - element.clientWidth;
      }),
    ).toBe(0);
    await expectNoSidewaysScroll(page);
    await screenshot(page, `picker-names-responders-${size.width}`);
  });

  test(`${size.name}: a record's dropdown, a plain one, a filter and a small list show whole names`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, size);

    await page.getByTestId("record-picker").getByRole("combobox").click();
    await expectWholeNames(page, [
      "Alpha Service - Team X - Critical alerts - Primary",
      "Alpha Service - Team X - Critical alerts - Secondary",
      LONGEST,
    ]);
    await page.keyboard.press("Escape");

    await page.getByTestId("option-picker").getByRole("combobox").click();
    await expectWholeNames(page, [PRIMARY, SECONDARY, LONGEST]);
    await page.keyboard.press("Escape");

    await page.getByRole("button", { name: /^Rule/ }).click();
    await expectWholeNames(page, [
      "Alpha Service - Team X - Pages the primary on-call engineer",
      "Alpha Service - Team X - Pages the secondary on-call engineer",
    ]);
    await page.keyboard.press("Escape");

    await page.getByTestId("open-small-list").click();
    await expectWholeNames(page, [
      "Maximiliana Konstantinopolski-Featherstonehaugh",
      "Platform Engineering - Observability and Reliability - APAC",
    ]);
    const popup: { x: number; width: number } = await boxOf(list(page));
    expect(popup.width).toBeLessThanOrEqual(384);
    expect(popup.x).toBeGreaterThanOrEqual(0);
    expect(popup.x + popup.width).toBeLessThanOrEqual(size.width);
    await expectNoSidewaysScroll(page);
  });
}

test("two words in any order find the one name that holds them, in every list", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, LAPTOP);
  await openResponders(page);
  await page.keyboard.type("hours primary alpha business");

  // Offered twice: whoever is on call in it, and the next in its rotation.
  await expect
    .poll(async (): Promise<Array<string>> => {
      return (await readNames(page)).map((drawn: DrawnName): string => {
        return drawn.text;
      });
    })
    .toEqual([PRIMARY, PRIMARY]);
  await page.keyboard.press("Escape");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);

  for (const [open, typed, found] of [
    [
      page.getByTestId("record-picker").getByRole("combobox"),
      "primary alpha",
      "Alpha Service - Team X - Critical alerts - Primary",
    ],
    [
      page.getByTestId("option-picker").getByRole("combobox"),
      "secondary alpha business",
      SECONDARY,
    ],
    [
      page.getByRole("button", { name: /^Rule/ }),
      "secondary alpha",
      "Alpha Service - Team X - Pages the secondary on-call engineer",
    ],
    [page.getByRole("button", { name: /^Owner/ }), "kim dana robot", null],
  ] as Array<[Locator, string, string | null]>) {
    await open.click();
    await page.keyboard.type(typed);

    await expect
      .poll(async (): Promise<Array<string>> => {
        return (await readNames(page)).map((drawn: DrawnName): string => {
          return drawn.text;
        });
      })
      .toEqual(found ? [found] : []);
    await page.keyboard.press("Escape");
  }
});

for (const size of [LAPTOP, SMALL_PHONE]) {
  test(`${size.name}: a heading stays in sight over its rows, and never over the one the keyboard is on`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, size);
    await openResponders(page);

    const rows: number = await page.getByRole("option").count();
    expect(rows).toBeGreaterThan(20);

    // Down to the last row, and up again to the first.
    for (const key of ["ArrowDown", "ArrowUp"]) {
      for (let press: number = 1; press < rows; press++) {
        await page.keyboard.press(key);

        const row: ActiveRow = await readActiveRow(page);
        expect(row, `${key} ${press}`).toEqual({
          name: row.name,
          above: 0,
          below: 0,
        });
      }
    }

    // Scrolled into the schedules, their heading is at the list's top edge.
    const listbox: Locator = page.getByRole("listbox");
    await listbox.evaluate((element: Element): void => {
      element.scrollTop = 150;
    });
    const heading: Locator = page
      .getByTestId("people-search-group-heading")
      .first();
    await expect(heading).toContainText("On-call schedules");
    const [headingBox, listBox] = (await boxesInOneFrame([
      heading,
      listbox,
    ])) as [FrameBox, FrameBox];
    expect(Math.round(headingBox.y - listBox.y)).toBe(0);
  });
}

test("the list stays where it is under the pointer", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, LAPTOP);
  await openResponders(page);

  const listbox: Locator = page.getByRole("listbox");
  await listbox.evaluate((element: Element): void => {
    element.scrollTop = 90;
  });
  const box: { x: number; y: number; width: number; height: number } =
    await boxOf(listbox);

  // Down over every row in sight, the ones half cut at both edges too.
  for (let y: number = box.y + 2; y < box.y + box.height - 1; y += 12) {
    await page.mouse.move(box.x + box.width / 2, y);
  }

  expect(
    await listbox.evaluate((element: Element): number => {
      return element.scrollTop;
    }),
  ).toBe(90);
  expect((await readActiveRow(page)).name).not.toBe("");
});

test("no row repeats what its section's heading says, and the heading says what a pick does", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, LAPTOP);
  await openResponders(page);

  const headings: Locator = page.getByTestId("people-search-group-heading");
  await expect(headings).toHaveCount(4);
  await expect(headings.nth(1)).toHaveText(/After whoever is on call/);

  // Its name, and no "Schedule" under it.
  await expect(rowNamed(page, SECONDARY).first()).toHaveText(SECONDARY);

  // The two lists a schedule is in read apart to a screen reader.
  await expect(
    page.getByRole("option", { name: `${SECONDARY} (Next in rotation)` }),
  ).toHaveCount(1);
});

test("a name keeps its line beside the pill of a shared one", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, PHONE);
  await openResponders(page);
  await page.keyboard.type("database");
  await expect(rowNamed(page, "The reporting warehouse.")).toBeVisible();

  const lines: Array<number> = await rowNamed(page, "Same name as another")
    .getByText("Database", { exact: true })
    .evaluateAll((names: Array<Element>): Array<number> => {
      return names.map((name: Element): number => {
        const range: Range = document.createRange();
        range.selectNodeContents(name);
        return range.getClientRects().length;
      });
    });

  // The two teams that share it, each on one line.
  expect(lines).toEqual([1, 1]);
});

for (const size of [LAPTOP, SMALL_PHONE]) {
  test(`${size.name}: what is picked stays readable in the field`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, size);
    await page.getByTestId("open-escalation-rule").click();

    const chips: Locator = page.getByTestId("people-chip");
    await expect(chips).toHaveCount(4);
    await expect(chips.first()).toContainText(LONGEST);

    for (const chip of await chips.all()) {
      const [field, box, remove] = (await boxesInOneFrame([
        page.getByTestId("people-picker"),
        chip,
        chip.getByRole("button"),
      ])) as [FrameBox, FrameBox, FrameBox];

      expect(box.x).toBeGreaterThanOrEqual(field.x - 1);
      expect(box.x + box.width).toBeLessThanOrEqual(field.x + field.width + 1);
      expect(remove.x + remove.width).toBeLessThanOrEqual(box.x + box.width);
      // Nothing of the name is behind an ellipsis or an edge.
      expect(
        await chip.evaluate((element: Element): number => {
          return Array.from(element.querySelectorAll("span")).reduce(
            (cutBy: number, part: Element): number => {
              return getComputedStyle(part).overflow === "visible"
                ? cutBy
                : Math.max(
                    cutBy,
                    part.scrollWidth - part.clientWidth,
                    part.scrollHeight - part.clientHeight,
                  );
            },
            0,
          );
        }),
      ).toBeLessThanOrEqual(1);
    }
    await expectNoSidewaysScroll(page);
    await screenshot(page, `picker-names-picked-${size.width}`);
  });
}

test("a schedule's icon stands in the middle of its circle", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, LAPTOP);
  await openResponders(page);

  const offCentre: { x: number; y: number } = await rowNamed(page, PRIMARY)
    .first()
    .locator("svg")
    .first()
    .evaluate((icon: Element): { x: number; y: number } => {
      const circle: DOMRect = icon
        .closest(".rounded-full")!
        .getBoundingClientRect();
      const drawn: DOMRect = icon.getBoundingClientRect();
      return {
        x: Math.abs(drawn.x + drawn.width / 2 - circle.x - circle.width / 2),
        y: Math.abs(drawn.y + drawn.height / 2 - circle.y - circle.height / 2),
      };
    });

  expect(offCentre.x).toBeLessThanOrEqual(1);
  expect(offCentre.y).toBeLessThanOrEqual(1);
});

test("in the dark theme the heading covers the rows that scroll under it, and reads", async ({
  page,
}: {
  page: Page;
}) => {
  await openPage(page, LAPTOP, "&theme=dark");
  await openResponders(page);

  const colors: { heading: string; popup: string; words: string } = await page
    .getByTestId("people-search-group-heading")
    .first()
    .evaluate(
      (heading: Element): { heading: string; popup: string; words: string } => {
        return {
          heading: getComputedStyle(heading).backgroundColor,
          popup: getComputedStyle(
            heading.closest('[data-testid="people-search-popup"]')!,
          ).backgroundColor,
          words: getComputedStyle(heading).color,
        };
      },
    );

  expect(colors.heading).toBe(colors.popup);

  const [paper, ink]: Array<number> = [colors.popup, colors.words].map(
    luminanceOf,
  );
  expect(paper!).toBeLessThan(0.05);
  expect((ink! + 0.05) / (paper! + 0.05)).toBeGreaterThanOrEqual(4.5);
  await screenshot(page, "picker-names-dark");
});

for (const size of [LAPTOP, SMALL_PHONE]) {
  test(`${size.name}: in Persian and in German every name is whole too`, async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, size, "&lang=fa");
    await openResponders(page);

    await expectAsWideAsItsField(page, size);
    await expectWholeNames(page, [PRIMARY, SECONDARY, LONGEST]);

    // The avatar at the row's right, and the name against it.
    const row: Locator = rowNamed(page, PRIMARY).first();
    const [icon, name] = (await boxesInOneFrame([
      row.locator("svg").first(),
      row.getByText(PRIMARY),
    ])) as [FrameBox, FrameBox];
    expect(name.x + name.width).toBeLessThanOrEqual(icon.x);
    await screenshot(page, `picker-names-persian-${size.width}`);

    await openPage(page, size, "&lang=de");
    await openResponders(page);
    await expectWholeNames(page, [PRIMARY, SECONDARY, LONGEST]);
    await expectNoSidewaysScroll(page);
  });
}
