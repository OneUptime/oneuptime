import { expect, Locator, Page, test, TestInfo } from "@playwright/test";
import fs from "fs";
import path from "path";
import {
  DashboardWidgetMinimumSize,
  getWidgetMinimumSize,
} from "Common/Types/Dashboard/DashboardWidgetMinimumSize";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import {
  DASHBOARD_BOARD_GAP_IN_PX,
  DASHBOARD_MIN_ROW_HEIGHT_IN_PX,
} from "Common/Utils/Dashboard/DashboardBoardLayout";

/*
 * How small a dashboard's widgets can be made, and how tall its rows are
 * (issue #22008), in a real browser, on both of a dashboard's surfaces: the
 * dashboard inside OneUptime (its real view layout and Dashboard page) and
 * the public dashboard (its own index.ejs and app), with only the data
 * boundary answered from fixture data (Fixture). See README.md.
 *
 * The customer's ask: no widget could be made smaller than 6 by 3, so few
 * fitted on a screen, and on a wide one every row grew with the window. So:
 *
 *   - every kind of widget at the smallest it can be made, with nothing it
 *     says cut off: its title on one line, two rows of a list, a chart's
 *     lines, no control half out of sight - while viewing and editing, with
 *     long names, with nothing to show, in German and Persian, on a phone;
 *   - a chart saved when 6 by 3 was the smallest can be made smaller too;
 *   - Row height: Standard draws a board as it always was, Compact keeps
 *     its rows as short on a wide screen as on a laptop - while viewing,
 *     editing, in full screen and on the public page.
 *
 * And what a smaller window did to it (issue #22194): a value widget one
 * column wide cut its number off, and the toolbar of a dashboard being
 * edited took four lines.
 *
 * Screenshots are saved for review under
 * output/playwright/dashboard-widget-sizes-ui.
 */

interface SavedWidget {
  componentId: { value: string };
  componentType: string;
  widthInDashboardUnits: number;
  heightInDashboardUnits: number;
  minWidthInDashboardUnits: number;
  minHeightInDashboardUnits: number;
}

interface SavedConfig {
  components: Array<SavedWidget>;
  rowHeight?: string | undefined;
}

interface FixtureRecord {
  saves?: Array<{ dashboardViewConfig: SavedConfig }> | undefined;
  unexpected: Array<string>;
}

declare global {
  interface Window {
    __dashboardWidgetSizesFixture?: FixtureRecord | undefined;
  }
}

const PROJECT_ID: string = "10000000-0000-4000-8000-000000022008";
const DASHBOARD_ID: string = "db000000-0000-4000-8000-000000022008";

const APP_PATH: string = `/dashboard/${PROJECT_ID}/dashboards/${DASHBOARD_ID}`;
const PUBLIC_PATH: string = `/public-dashboard/${DASHBOARD_ID}`;

const SCREENSHOTS: string = "../../output/playwright/dashboard-widget-sizes-ui";

const WIDE_SCREEN: { width: number; height: number } = {
  width: 1920,
  height: 1080,
};

// The widgets of Fixture/Boards.js, in the order it numbers them.
const WIDGET_KEYS: Array<string> = [
  "chart",
  "dataSourceChart",
  "logChart",
  "traceChart",
  "table",
  "dataSourceTable",
  "traceTable",
  "networkMap",
  "incidentList",
  "alertList",
  "monitorList",
  "sloList",
  "podList",
  "hostList",
  "logStream",
  "traceList",
  "monitorHoneycomb",
  "securityEventsList",
  "securityEventsFlow",
  "gauge",
  "slo",
  "clock",
  "value",
  "text",
];

const CHARTS: Array<string> = [
  "chart",
  "dataSourceChart",
  "logChart",
  "traceChart",
];

const LISTS: Array<string> = [
  "table",
  "dataSourceTable",
  "traceTable",
  "incidentList",
  "alertList",
  "monitorList",
  "sloList",
  "podList",
  "hostList",
  "traceList",
  "securityEventsList",
];

const BOX: string = "[data-dashboard-widget-box]";

const ROW_HEIGHT_PICKER: string = "dashboard-row-height";

const idOf: (key: string) => string = (key: string): string => {
  const index: number = WIDGET_KEYS.indexOf(key);

  expect(index, `the ${key} widget of the fixture`).toBeGreaterThanOrEqual(0);

  return `c0000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`;
};

const widget: (page: Page, key: string) => Locator = (
  page: Page,
  key: string,
): Locator => {
  return page.locator(`[id="dashboard-component-${idOf(key)}"]`);
};

const atDesktopOnly: () => void = (): void => {
  test.skip(
    test.info().project.name !== "chromium",
    "a desktop flow; the phone runs its own",
  );
};

const record: (page: Page) => Promise<FixtureRecord> = async (
  page: Page,
): Promise<FixtureRecord> => {
  return page.evaluate((): FixtureRecord => {
    return window.__dashboardWidgetSizesFixture || { unexpected: ["none"] };
  });
};

const lastSave: (page: Page) => Promise<SavedConfig> = async (
  page: Page,
): Promise<SavedConfig> => {
  const saves: Array<{ dashboardViewConfig: SavedConfig }> =
    (await record(page)).saves || [];

  expect(saves.length, "a save").toBeGreaterThan(0);

  return saves[saves.length - 1]!.dashboardViewConfig;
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
    path: `${SCREENSHOTS}/${testInfo.project.name}-${name}.png`,
    fullPage: true,
  });
};

/*
 * Opens a board and draws all of it: a widget reads its data once its box
 * has been on screen. The fixture answers at once, so the page is still
 * when no widget draws its skeleton any more.
 */
const open: (page: Page, path: string, query: string) => Promise<void> = async (
  page: Page,
  path: string,
  query: string,
): Promise<void> => {
  await page.goto(`${path}?${query}`);
  await expect(page.locator(BOX).first()).toBeVisible({ timeout: 60000 });
  await drawAll(page);
};

const drawAll: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  const boxes: Locator = page.locator(BOX);
  const count: number = await boxes.count();

  for (let index: number = 0; index < count; index++) {
    await boxes.nth(index).scrollIntoViewIfNeeded();
  }

  await expect(page.locator(`${BOX} .animate-pulse`)).toHaveCount(0, {
    timeout: 60000,
  });
  await page.evaluate((): void => {
    window.scrollTo(0, 0);
  });
};

const edit: (page: Page, word?: string) => Promise<void> = async (
  page: Page,
  word: string = "Edit",
): Promise<void> => {
  await page.getByRole("button", { name: word, exact: true }).click();
  await expect(
    page.getByTestId("dashboard-widget-drag-bar").first(),
  ).toBeVisible();
  await drawAll(page);
};

// What the Dashboard draws for an English label in another language.
const wordIn: (language: string, english: string) => string = (
  language: string,
  english: string,
): string => {
  const words: Record<string, string> = JSON.parse(
    fs.readFileSync(
      path.resolve(
        __dirname,
        `../../App/FeatureSet/Dashboard/src/Locales/${language}.json`,
      ),
      "utf8",
    ),
  );
  const word: string | undefined = words[english];

  expect(word, `a word for "${english}" in ${language}`).toBeTruthy();

  return word!;
};

const save: (page: Page) => Promise<void> = async (
  page: Page,
): Promise<void> => {
  await page.getByRole("button", { name: "Save Changes" }).click();
  await expect(page.getByTestId(ROW_HEIGHT_PICKER)).toHaveCount(0);
};

// A choice in the Row height picker's open menu.
const rowHeightChoice: (page: Page, value: string) => Locator = (
  page: Page,
  value: string,
): Locator => {
  return page.getByTestId(`${ROW_HEIGHT_PICKER}-${value.toLowerCase()}`);
};

const pickRowHeight: (page: Page, value: string) => Promise<void> = async (
  page: Page,
  value: string,
): Promise<void> => {
  await page.getByTestId(ROW_HEIGHT_PICKER).click();
  await rowHeightChoice(page, value).click();
  await expect(page.getByTestId(ROW_HEIGHT_PICKER)).toHaveText(
    new RegExp(value),
  );
};

/*
 * What a widget cuts off: every piece of text and every control drawn past
 * the edge of something that hides what is past it, up to the widget's own
 * box. A line that ends in "..." is cut on purpose, and what a list's or a
 * table's own scroll area holds is a scroll away.
 */
const cutOff: (page: Page) => Promise<Array<string>> = async (
  page: Page,
): Promise<Array<string>> => {
  return page.evaluate((boxSelector: string): Array<string> => {
    // Half a pixel of rounding on each side, and a line box's own leading.
    const SIDEWAYS_SLACK_IN_PX: number = 1.5;
    const DOWN_SLACK_IN_PX: number = 2;
    const CONTROLS: Array<string> = ["A", "BUTTON", "INPUT", "SELECT"];
    const found: Array<string> = [];

    document.querySelectorAll(boxSelector).forEach((box: Element): void => {
      box.querySelectorAll("*").forEach((element: Element): void => {
        const texts: Array<ChildNode> = Array.from(element.childNodes).filter(
          (node: ChildNode): boolean => {
            return (
              node.nodeType === 3 && Boolean((node.textContent || "").trim())
            );
          },
        );
        const isControl: boolean = CONTROLS.includes(element.tagName);

        if (
          (!isControl && texts.length === 0) ||
          element.closest(".sr-only, title") ||
          !element.checkVisibility({ opacityProperty: true })
        ) {
          return;
        }

        const rects: Array<DOMRect> = isControl
          ? [element.getBoundingClientRect()]
          : texts.flatMap((node: ChildNode): Array<DOMRect> => {
              const range: Range = document.createRange();
              range.selectNodeContents(node);
              return Array.from(range.getClientRects());
            });

        let left: number = -Infinity;
        let right: number = Infinity;
        let top: number = -Infinity;
        let bottom: number = Infinity;
        let isShortened: boolean = false;
        let isShortenedDown: boolean = false;

        for (
          let ancestor: Element | null = element;
          ancestor && ancestor !== box.parentElement;
          ancestor = ancestor.parentElement
        ) {
          const style: CSSStyleDeclaration = getComputedStyle(ancestor);

          if (
            [style.overflowX, style.overflowY].some(
              (value: string): boolean => {
                return value === "auto" || value === "scroll";
              },
            )
          ) {
            return;
          }

          const edges: DOMRect = ancestor.getBoundingClientRect();

          if (style.overflowX !== "visible") {
            left = Math.max(left, edges.left);
            right = Math.min(right, edges.right);
            isShortened = isShortened || style.textOverflow === "ellipsis";
          }

          if (style.overflowY !== "visible") {
            top = Math.max(top, edges.top);
            bottom = Math.min(bottom, edges.bottom);
            isShortenedDown =
              isShortenedDown || style.webkitLineClamp !== "none";
          }
        }

        const isCut: boolean = rects.some((rect: DOMRect): boolean => {
          if (rect.width < 1 || rect.height < 1) {
            return false;
          }

          return (
            (!isShortened &&
              Math.max(left - rect.left, rect.right - right) >
                SIDEWAYS_SLACK_IN_PX) ||
            (!isShortenedDown &&
              Math.max(top - rect.top, rect.bottom - bottom) > DOWN_SLACK_IN_PX)
          );
        });

        if (isCut) {
          found.push(
            `${box.id}: ${element.tagName} "${(element.textContent || "").trim().slice(0, 40)}"`,
          );
        }
      });
    });

    return found;
  }, BOX);
};

// On the whole board, or in the widgets of `keys`.
const expectNothingCutOff: (
  page: Page,
  what: string,
  keys?: Array<string>,
) => Promise<void> = async (
  page: Page,
  what: string,
  keys?: Array<string>,
): Promise<void> => {
  // A chart lays its axes out again a moment after its own size is read.
  await expect
    .poll(
      async (): Promise<Array<string>> => {
        return (await cutOff(page)).filter((found: string): boolean => {
          return (
            !keys ||
            keys.some((key: string): boolean => {
              return found.includes(idOf(key));
            })
          );
        });
      },
      { message: `what is cut off ${what}` },
    )
    .toEqual([]);
};

// How many of a list's rows are drawn whole, under its header.
const wholeRowsOf: (list: Locator) => Promise<number> = async (
  list: Locator,
): Promise<number> => {
  return list.evaluate((box: Element): number => {
    const table: HTMLTableElement | null = box.querySelector("table");
    const area: Element | null = table?.parentElement || null;

    if (!table?.tHead || !area) {
      return 0;
    }

    const top: number = table.tHead.getBoundingClientRect().bottom - 1;
    const bottom: number = area.getBoundingClientRect().bottom + 1;

    return Array.from(table.tBodies[0]!.rows).filter(
      (row: HTMLTableRowElement): boolean => {
        const rect: DOMRect = row.getBoundingClientRect();
        return rect.top >= top && rect.bottom <= bottom;
      },
    ).length;
  });
};

interface Box {
  width: number;
  height: number;
  left: number;
  top: number;
}

const boxesOf: (page: Page) => Promise<Record<string, Box>> = async (
  page: Page,
): Promise<Record<string, Box>> => {
  return page.evaluate((boxSelector: string): Record<string, Box> => {
    const boxes: Array<Element> = Array.from(
      document.querySelectorAll(boxSelector),
    );
    const first: DOMRect = boxes[0]!.getBoundingClientRect();

    return Object.fromEntries(
      boxes.map((element: Element): [string, Box] => {
        const rect: DOMRect = element.getBoundingClientRect();

        return [
          element.id,
          {
            width: rect.width,
            height: rect.height,
            left: rect.left - first.left,
            top: rect.top - first.top,
          },
        ];
      }),
    );
  }, BOX);
};

const boxOf: (page: Page, key: string) => Promise<Box> = async (
  page: Page,
  key: string,
): Promise<Box> => {
  const box: Box | undefined = (await boxesOf(page))[
    `dashboard-component-${idOf(key)}`
  ];

  expect(box, `the ${key} widget's box`).toBeTruthy();

  return box!;
};

const unitsInPx: (units: number, unitInPx: number) => number = (
  units: number,
  unitInPx: number,
): number => {
  return units * unitInPx + (units - 1) * DASHBOARD_BOARD_GAP_IN_PX;
};

/*
 * The height of a row of the board, read off its first chart: three rows
 * and the two gaps between them.
 */
const rowHeightOf: (page: Page) => Promise<number> = async (
  page: Page,
): Promise<number> => {
  const chart: Box = await boxOf(page, "chart");

  return (chart.height - 2 * DASHBOARD_BOARD_GAP_IN_PX) / 3;
};

// The width of a column, off the same chart: six of them.
const columnWidthOf: (page: Page) => Promise<number> = async (
  page: Page,
): Promise<number> => {
  const chart: Box = await boxOf(page, "chart");

  return (chart.width - 5 * DASHBOARD_BOARD_GAP_IN_PX) / 6;
};

test.afterEach(async ({ page }: { page: Page }): Promise<void> => {
  // A test left to the other project opened no page.
  if (test.info().status === "skipped") {
    return;
  }

  expect((await record(page)).unexpected, "reads the fixture answers").toEqual(
    [],
  );
});

test.describe("every kind of widget at the smallest it can be made", () => {
  test("the board of the fixture is each kind at its smallest, and a widget that cut something off would be found", async ({
    page,
  }: {
    page: Page;
  }): Promise<void> => {
    atDesktopOnly();
    await open(page, APP_PATH, "board=minimum");

    const chart: DashboardWidgetMinimumSize = getWidgetMinimumSize(
      DashboardComponentType.Chart,
    );
    const box: Box = await boxOf(page, "chart");

    expect(chart).toEqual({
      minWidthInDashboardUnits: 3,
      minHeightInDashboardUnits: 2,
    });
    expect(box.height).toBeCloseTo(
      unitsInPx(
        chart.minHeightInDashboardUnits,
        DASHBOARD_MIN_ROW_HEIGHT_IN_PX,
      ),
      0,
    );
    await expect(page.locator(BOX)).toHaveCount(WIDGET_KEYS.length);

    // The clock on half a row: its words stand across the box's edge.
    expect(await cutOff(page)).toEqual([]);
    await widget(page, "clock").evaluate((element: Element): void => {
      (element as HTMLElement).style.height = "35px";
    });
    expect((await cutOff(page)).join("\n")).toContain(idOf("clock"));
  });

  test("while viewing, nothing is cut off, with short names and long ones", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    await open(page, APP_PATH, "board=minimum");
    await expectNothingCutOff(page, "of the smallest widgets");
    await shoot(page, testInfo, "smallest");

    await open(page, APP_PATH, "board=minimum&titles=long");
    await expectNothingCutOff(page, "of the smallest widgets, long names");
    await shoot(page, testInfo, "smallest-long-names");
  });

  test("a list shows two rows at least, and a chart its lines", async ({
    page,
  }: {
    page: Page;
  }): Promise<void> => {
    atDesktopOnly();

    for (const query of ["board=minimum", "board=minimum&titles=long"]) {
      await open(page, APP_PATH, query);

      for (const list of LISTS) {
        expect(
          await wholeRowsOf(widget(page, list)),
          `${list} (${query})`,
        ).toBeGreaterThanOrEqual(2);
      }

      for (const chart of CHARTS) {
        const plot: Locator = widget(page, chart).locator(
          ".recharts-cartesian-grid",
        );

        // Past a tenth of an inch it reads as a line rather than a border.
        await expect
          .poll(async (): Promise<number> => {
            return (await plot.boundingBox())?.height || 0;
          }, `${chart}'s plot (${query})`)
          .toBeGreaterThanOrEqual(40);
        await expect(
          widget(page, chart)
            .locator(".recharts-line, .recharts-bar, .recharts-area")
            .first(),
        ).toBeAttached();
      }
    }
  });

  test("as narrow, but four rows tall, nothing is cut off either", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();

    for (const [name, query] of [
      ["en", ""],
      ["long-names", "&titles=long"],
      ["de", "&lang=de"],
    ] as Array<[string, string]>) {
      await open(page, APP_PATH, `board=narrow${query}`);
      await expectNothingCutOff(page, `of narrow, tall widgets, ${name}`);
      await shoot(page, testInfo, `narrow-tall-${name}`);
    }
  });

  test("while editing, nothing is cut off, and each can still be dragged and opened", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();
    await open(page, APP_PATH, "board=minimum");
    await edit(page);
    await expectNothingCutOff(page, "while the smallest widgets are edited");
    await shoot(page, testInfo, "smallest-editing");

    for (const key of WIDGET_KEYS) {
      const box: Locator = widget(page, key);

      await expect(box.getByTestId("dashboard-widget-edit")).toBeVisible();

      /*
       * The bar's start is what a widget is dragged by: none of the buttons
       * may cover it, however narrow the widget.
       */
      const buttonAtStart: string | null = await box.evaluate(
        (element: Element): string | null => {
          const rect: DOMRect = element.getBoundingClientRect();

          element.scrollIntoView({ block: "center" });

          const now: DOMRect = element.getBoundingClientRect();
          const top: Element | null = document.elementFromPoint(
            now.left + Math.min(12, rect.width / 4),
            now.top + 12,
          );

          return top?.closest("button")?.getAttribute("data-testid") || null;
        },
      );

      expect(buttonAtStart, `${key}: a button over its drag handle`).toBeNull();
    }
  });

  test("with nothing to show, and before it is set up, each says so whole", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    await open(page, APP_PATH, "board=minimum&data=empty");
    await expectNothingCutOff(page, "of the smallest widgets, empty");
    await shoot(page, testInfo, "smallest-empty");

    await open(page, APP_PATH, "board=minimum&data=setup");
    await expectNothingCutOff(page, "of the smallest widgets, not set up");
    await shoot(page, testInfo, "smallest-not-set-up");
  });

  /*
   * A widget that follows a variable of the dashboard says so when it was
   * removed, to everyone. What to do about it is a line of its own, on the
   * board being edited only: the SLO widget told a visitor of a public
   * dashboard to edit it (issue #22194).
   */
  test("whose variable was removed, each says so whole, and sends only who edits to its settings", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    const removed: string = "This widget's variable was removed.";
    const pickOne: string = "Click to select an SLO";
    const followers: Array<string> = [
      "slo",
      "sloList",
      "monitorList",
      "monitorHoneycomb",
    ];

    for (const [name, path, language, isEdited] of [
      ["viewed", APP_PATH, "en", false],
      ["public", PUBLIC_PATH, "en", false],
      ["edited", APP_PATH, "en", true],
      ["edited-de", APP_PATH, "de", true],
    ] as Array<[string, string, string, boolean]>) {
      await open(page, path, `board=minimum&data=removed&lang=${language}`);

      if (isEdited) {
        await edit(page, wordIn(language, "Edit"));
      }

      for (const key of followers) {
        await expect(widget(page, key), `${name}: ${key}`).toContainText(
          wordIn(language, removed),
        );
      }

      await expect(
        page.getByText(wordIn(language, pickOne), { exact: true }),
        `${name}: what to do about it`,
      ).toHaveCount(isEdited ? 1 : 0);
      await expectNothingCutOff(
        page,
        `of the smallest widgets whose variable was removed, ${name}`,
        followers,
      );
      await shoot(page, testInfo, `smallest-variable-removed-${name}`);
    }
  });

  test("in German and in Persian, and in the dark theme", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    for (const [name, query] of [
      ["de", "lang=de"],
      ["fa", "lang=fa"],
      ["dark", "theme=dark"],
    ] as Array<[string, string]>) {
      await open(page, APP_PATH, `board=minimum&${query}`);
      await expectNothingCutOff(page, `of the smallest widgets, ${name}`);
      await shoot(page, testInfo, `smallest-${name}`);
    }
  });

  test("on the public dashboard, Light and Dark", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    for (const theme of ["light", "dark"]) {
      await open(page, PUBLIC_PATH, `board=minimum&theme=${theme}`);
      await expectNothingCutOff(page, `on the public dashboard, ${theme}`);
      await shoot(page, testInfo, `smallest-public-${theme}`);
    }
  });
});

/*
 * One column is the narrowest a value widget can be, and 38 pixels in a
 * 1024px window beside the side menu. Less its padding that was no room for
 * a number: "54.9" was drawn "5..." (issue #22194). A number that is still
 * too long is written with fewer figures, and is whole under the pointer.
 */
test.describe("the number of a value widget one column wide", () => {
  const FIGURES: Array<{ figure: number; whole: string }> = [
    { figure: 54.9, whole: "54.9" },
    { figure: 12345.6, whole: "12.35K" },
    { figure: -123456, whole: "-123.46K" },
  ];

  const numberOf: (page: Page) => Locator = (page: Page): Locator => {
    return widget(page, "value").getByTestId("value-widget-number");
  };

  const expectWholeInEveryWindow: (
    page: Page,
    what: { whole: string; mode: string },
  ) => Promise<void> = async (
    page: Page,
    what: { whole: string; mode: string },
  ): Promise<void> => {
    const number: Locator = numberOf(page);

    // The widget reads its data once it has been on screen.
    await widget(page, "value").scrollIntoViewIfNeeded();
    await expect(number).toHaveAttribute("title", what.whole, {
      timeout: 60000,
    });

    // From the widest down: a number still at its size for a wider tile is cut.
    for (const width of [1280, 1150, 1080, 1024]) {
      await page.setViewportSize({ width, height: 900 });
      await expect
        .poll(
          async (): Promise<{ isCut: boolean; isRead: boolean }> => {
            return number.evaluate(
              (element: Element): { isCut: boolean; isRead: boolean } => {
                return {
                  // Past its line, it would end in an ellipsis.
                  isCut: element.scrollWidth > element.clientWidth,
                  // The small print's floor (Docs/ux/README.md) is 11px; a number may be 10.
                  isRead: parseFloat(getComputedStyle(element).fontSize) >= 10,
                };
              },
            );
          },
          { message: `${what.whole} at ${width}px, ${what.mode}` },
        )
        .toEqual({ isCut: false, isRead: true });
    }
  };

  test("is whole in every window from 1024px, while viewing and while editing", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();

    for (const { figure, whole } of FIGURES) {
      await page.goto(`${APP_PATH}?board=minimum&figure=${figure}`);
      await expectWholeInEveryWindow(page, { whole, mode: "viewed" });
      await page.getByRole("button", { name: "Edit", exact: true }).click();
      await expect(
        widget(page, "value").getByTestId("dashboard-widget-drag-bar"),
      ).toBeVisible();
      await expectWholeInEveryWindow(page, { whole, mode: "edited" });
    }

    await shoot(page, testInfo, "value-one-column-1024");
  });
});

test.describe("a dashboard saved when 6 by 3 was the smallest", () => {
  test("its widgets can be made smaller, and are saved so", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();
    await open(page, APP_PATH, "board=saved");

    const before: Box = await boxOf(page, "chart");

    await edit(page);

    // Opening it to edit moves nothing.
    expect(await boxOf(page, "chart")).toEqual(before);

    const corner: { x: number; y: number } = await widget(
      page,
      "chart",
    ).evaluate((element: Element): { x: number; y: number } => {
      element.scrollIntoView({ block: "center" });

      const rect: DOMRect = element.getBoundingClientRect();

      // On the handle, inside the rounded corner.
      return { x: rect.right - 6, y: rect.bottom - 6 };
    });

    // The handles are drawn once the pointer is over the widget.
    await page.mouse.move(corner.x - 40, corner.y - 40);
    await page.mouse.move(corner.x, corner.y);
    await page.mouse.down();
    // Well past the smallest it can be: it stops there.
    await page.mouse.move(corner.x - 150, corner.y - 80, { steps: 5 });
    await page.mouse.move(corner.x - 380, corner.y - 200, { steps: 10 });
    await page.mouse.up();

    await expect
      .poll(async (): Promise<number> => {
        return (await boxOf(page, "chart")).height;
      })
      .toBeCloseTo(unitsInPx(2, DASHBOARD_MIN_ROW_HEIGHT_IN_PX), 0);
    await shoot(page, testInfo, "saved-made-smaller");
    await save(page);

    const chart: SavedWidget = (await lastSave(page)).components.find(
      (component: SavedWidget): boolean => {
        return component.componentType === DashboardComponentType.Chart;
      },
    )!;

    expect(chart.widthInDashboardUnits).toBe(3);
    expect(chart.heightInDashboardUnits).toBe(2);

    // Reopened, it is as it was left, and whole.
    await open(page, APP_PATH, "board=saved");
    expect((await boxOf(page, "chart")).width).toBeLessThan(before.width / 1.9);
    await expectNothingCutOff(page, "of a chart made smaller");
  });
});

test.describe("Row height", () => {
  test("Standard: a wide screen draws a board as it always did, its rows as tall as its columns are wide", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();
    await page.setViewportSize(WIDE_SCREEN);

    for (const path of [APP_PATH, PUBLIC_PATH]) {
      await open(page, path, "board=rows");

      const row: number = await rowHeightOf(page);

      expect(row).toBeCloseTo(await columnWidthOf(page), 0);
      expect(row).toBeGreaterThan(DASHBOARD_MIN_ROW_HEIGHT_IN_PX * 1.4);
    }

    await shoot(page, testInfo, "rows-standard-1920");
  });

  test("Compact: the same arrangement, its rows as short as a laptop's, wherever it is drawn", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();
    await page.setViewportSize(WIDE_SCREEN);

    const surfaces: Array<{ name: string; path: string; query: string }> = [
      { name: "view", path: APP_PATH, query: "" },
      { name: "full-screen", path: APP_PATH, query: "&view=full-screen" },
      { name: "public", path: PUBLIC_PATH, query: "" },
    ];

    for (const surface of surfaces) {
      await open(page, surface.path, `board=rows${surface.query}`);

      const standard: Record<string, Box> = await boxesOf(page);
      const standardRow: number = await rowHeightOf(page);

      await open(page, surface.path, `board=rows&rows=compact${surface.query}`);

      const compact: Record<string, Box> = await boxesOf(page);

      expect(await rowHeightOf(page), surface.name).toBeCloseTo(
        DASHBOARD_MIN_ROW_HEIGHT_IN_PX,
        0,
      );
      expect(Object.keys(compact)).toEqual(Object.keys(standard));

      for (const id of Object.keys(standard)) {
        const label: string = `${surface.name} ${id}`;
        const from: Box = standard[id]!;
        const to: Box = compact[id]!;

        // As wide, and as far across: only the rows are shorter.
        expect(to.width, label).toBeCloseTo(from.width, 0);
        expect(to.left, label).toBeCloseTo(from.left, 0);
        expect(
          to.top / (DASHBOARD_MIN_ROW_HEIGHT_IN_PX + 10),
          label,
        ).toBeCloseTo(from.top / (standardRow + 10), 1);
      }

      await expectNothingCutOff(page, `on compact rows, ${surface.name}`);
      await shoot(page, testInfo, `rows-compact-1920-${surface.name}`);
    }
  });

  test("is picked while editing, drawn at once, and saved with the dashboard", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();
    await page.setViewportSize(WIDE_SCREEN);
    await open(page, APP_PATH, "board=rows");
    await edit(page);

    const picker: Locator = page.getByTestId(ROW_HEIGHT_PICKER);

    await expect(picker).toHaveText(/Standard/);
    await picker.click();

    const menu: Locator = page.getByTestId(`${ROW_HEIGHT_PICKER}-menu`);

    await expect(menu).toContainText("Taller on a wider screen");
    await expect(menu).toContainText("Short on every screen, so more fits");
    await shoot(page, testInfo, "rows-picker");
    await rowHeightChoice(page, "Compact").click();

    await expect
      .poll(async (): Promise<number> => {
        return Math.round(await rowHeightOf(page));
      })
      .toBe(DASHBOARD_MIN_ROW_HEIGHT_IN_PX);
    await shoot(page, testInfo, "rows-compact-1920-editing");

    await save(page);
    expect((await lastSave(page)).rowHeight).toBe("Compact");

    // It opens so from now on.
    await open(page, APP_PATH, "board=rows");
    expect(Math.round(await rowHeightOf(page))).toBe(
      DASHBOARD_MIN_ROW_HEIGHT_IN_PX,
    );

    // Back on Standard, it is a dashboard that names no row height again.
    await edit(page);
    await pickRowHeight(page, "Standard");
    await expect
      .poll(async (): Promise<number> => {
        return rowHeightOf(page);
      })
      .toBeGreaterThan(DASHBOARD_MIN_ROW_HEIGHT_IN_PX * 1.4);
    await save(page);
    expect(Object.keys(await lastSave(page))).not.toContain("rowHeight");
  });

  test("on a laptop's board and on a phone, both are the same", async ({
    page,
  }: {
    page: Page;
  }): Promise<void> => {
    await open(page, APP_PATH, "board=rows");

    const standard: Record<string, Box> = await boxesOf(page);

    await open(page, APP_PATH, "board=rows&rows=compact");
    expect(await boxesOf(page)).toEqual(standard);
  });

  test("the row of defaults it is in, in German, in Persian and in the dark theme", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();

    for (const [name, query, editWord] of [
      ["de", "lang=de", wordIn("de", "Edit")],
      ["fa", "lang=fa", wordIn("fa", "Edit")],
      ["dark", "theme=dark", "Edit"],
    ] as Array<[string, string, string]>) {
      await open(page, APP_PATH, `board=rows&${query}`);
      await edit(page, editWord);

      /*
       * Its three pickers, each on the line of its own name: German's words
       * are too long for one line at 1280, and a picker that wrapped without
       * its name would read as another's.
       */
      const offNamesInPx: Array<number> = await page
        .getByTestId("dashboard-defaults-bar")
        .getByRole("button")
        .evaluateAll((buttons: Array<Element>): Array<number> => {
          const middleOf: (element: Element) => number = (
            element: Element,
          ): number => {
            const rect: DOMRect = element.getBoundingClientRect();
            return rect.top + rect.height / 2;
          };

          return buttons.map((button: Element): number => {
            const label: Element =
              button.parentElement!.previousElementSibling!;
            return Math.abs(middleOf(button) - middleOf(label));
          });
        });

      expect(offNamesInPx, name).toHaveLength(3);
      expect(Math.max(...offNamesInPx), name).toBeLessThan(2);
      await page.getByTestId(ROW_HEIGHT_PICKER).click();
      await expect(rowHeightChoice(page, "Compact")).toBeVisible();
      await shoot(page, testInfo, `rows-picker-${name}`);
    }
  });
});

/*
 * Twice as much is in the toolbar while a dashboard is edited. At 1280px it
 * took four lines, Full Screen alone on the last, and pushed the board down
 * with each (issue #22194).
 */
test.describe("the toolbar while a dashboard is edited", () => {
  /*
   * Its lines from the top, each the names of what is on it: the name of the
   * dashboard and every button, by the middle of its box.
   */
  const linesOf: (page: Page) => Promise<Array<Array<string>>> = async (
    page: Page,
  ): Promise<Array<Array<string>>> => {
    return page
      .getByTestId("dashboard-toolbar-row")
      .evaluate((row: Element): Array<Array<string>> => {
        const lines: Array<{ middle: number; names: Array<string> }> = [];

        for (const element of Array.from(row.querySelectorAll("h2, button"))) {
          const rect: DOMRect = element.getBoundingClientRect();
          const middle: number = rect.top + rect.height / 2;
          const name: string =
            element.tagName === "H2"
              ? "name"
              : element.getAttribute("aria-label") ||
                element.getAttribute("title") ||
                (element.textContent || "").trim();
          const line: { middle: number; names: Array<string> } | undefined =
            lines.find((other: { middle: number }): boolean => {
              // The name has the chip under it in a narrow window.
              return Math.abs(other.middle - middle) < 16;
            });

          if (line) {
            line.names.push(name);
          } else {
            lines.push({ middle, names: [name] });
          }
        }

        return lines
          .sort((a: { middle: number }, b: { middle: number }): number => {
            return a.middle - b.middle;
          })
          .map((line: { names: Array<string> }): Array<string> => {
            return line.names;
          });
      });
  };

  const SAVE: RegExp = /^Save Changes/;

  const hasSave: (line: Array<string>) => boolean = (
    line: Array<string>,
  ): boolean => {
    return line.some((name: string): boolean => {
      return SAVE.test(name);
    });
  };

  test("is two lines at most, with a variable too, and one where all of it fits", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    atDesktopOnly();

    for (const { variables, width, lines } of [
      { variables: 0, width: 1024, lines: 2 },
      { variables: 0, width: 1280, lines: 2 },
      { variables: 0, width: 1440, lines: 2 },
      { variables: 0, width: 1920, lines: 1 },
      { variables: 1, width: 1280, lines: 2 },
      { variables: 1, width: 1440, lines: 2 },
      { variables: 1, width: 1920, lines: 1 },
      { variables: 3, width: 1920, lines: 2 },
    ]) {
      const what: string = `${variables} variables at ${width}px`;

      await page.setViewportSize({ width, height: 900 });
      await open(page, APP_PATH, `board=rows&variables=${variables}`);
      await edit(page);

      const drawn: Array<Array<string>> = await linesOf(page);

      expect(drawn, what).toHaveLength(lines);

      // The first: whose dashboard it is, and the way out of editing it.
      expect(drawn[0], what).toContain("name");
      expect(drawn[0], what).toContain("Cancel");
      expect(drawn[0], what).toContain("Full Screen");
      expect(hasSave(drawn[0]!), what).toBe(true);

      // The last: what builds it, all together.
      expect(drawn[lines - 1], what).toEqual(
        expect.arrayContaining(["Add Widget", "Variables", "Version History"]),
      );
      await shoot(
        page,
        testInfo,
        `toolbar-editing-${width}-variables-${variables}`,
      );
    }
  });

  test("on a phone each of its words is on one line, and Cancel and Save Changes come last", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo): Promise<void> => {
    test.skip(test.info().project.name === "chromium", "the phone's own flow");

    await open(page, APP_PATH, "board=rows&variables=1");
    await edit(page);

    const lines: Array<Array<string>> = await linesOf(page);

    expect(lines[0]).toEqual(["name", "Full Screen"]);
    expect(lines[lines.length - 1]).toContain("Cancel");
    expect(hasSave(lines[lines.length - 1]!)).toBe(true);
    expect(lines[lines.length - 2]).toEqual([
      "Add Widget",
      "Variables",
      "Version History",
    ]);

    for (const words of ["Add Widget", "Variables", "History"]) {
      const height: number = await page
        .getByTestId("dashboard-toolbar-controls")
        .getByText(words, { exact: true })
        .evaluate((element: Element): number => {
          return element.getBoundingClientRect().height;
        });

      // text-xs is a 16px line.
      expect(height, words).toBeLessThan(20);
    }

    await shoot(page, testInfo, "toolbar-editing");
  });

  test("a double click on Edit leaves the dashboard being edited", async ({
    page,
  }: {
    page: Page;
  }): Promise<void> => {
    atDesktopOnly();
    await open(page, APP_PATH, "board=rows");

    const editButton: Locator = page.getByRole("button", {
      name: "Edit",
      exact: true,
    });
    const place: { x: number; y: number; width: number; height: number } =
      (await editButton.boundingBox())!;

    await editButton.dblclick();

    // Save Changes is where Edit was, and got the second click.
    expect(
      await page.evaluate(
        ({ x, y }: { x: number; y: number }): string => {
          return (
            document
              .elementFromPoint(x, y)
              ?.closest("button")
              ?.textContent?.trim() || ""
          );
        },
        { x: place.x + place.width / 2, y: place.y + place.height / 2 },
      ),
    ).toContain("Save Changes");
    expect((await record(page)).saves).toEqual([]);
    await expect(
      page.getByTestId("dashboard-widget-drag-bar").first(),
    ).toBeVisible();

    // A click of its own saves.
    await save(page);
    expect((await record(page)).saves).toHaveLength(1);
  });
});
