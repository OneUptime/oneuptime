import { expect, Locator, Page, Route, test, TestInfo } from "@playwright/test";
import fs from "fs";
import path from "path";

/*
 * What the suites of this folder share: the fixture's page (Fixture/) - what
 * it recorded, its widgets and their settings, its toolbar, its words - and
 * whether a text can be read.
 */

// How the followed monitor is read: its status, or not at all.
export type MonitorState = "down" | "up" | "unread";

export interface HostReading {
  host: string;
  cpu: number;
  memory: number;
  freeDisk: number | null;
  load: number;
}

// What the pages ask the fixture for (Fixture/AppFixture.js, PublicFixture.js).
export interface FixtureRecord {
  aggregates?: Array<{ metricName: string }> | undefined;
  // The queries the public page's widgets ask for, by the widget's id.
  queries?: Array<{ componentId: string; sort: string | null }> | undefined;
  // The queries that widgets of the dashboard inside OneUptime sent.
  asked?: Array<string> | undefined;
  // Those of them, and of the PromQL tab, whose empty result was asked about.
  explained?: Array<string> | undefined;
  // The reads of the monitor that the second dashboard's widgets follow.
  monitorReads?: number | undefined;
  setMonitor?: ((state: MonitorState) => void) | undefined;
  saves?: Array<{ dashboardViewConfig: Record<string, unknown> }> | undefined;
  unexpected: Array<string>;
  readings?: { hosts: Array<HostReading>; cpuOverTime: Array<number> };
}

declare global {
  interface Window {
    __dashboardTableThresholdsFixture?: FixtureRecord | undefined;
  }
}

// The fixture's port, as its config and server read it.
const PORT: string =
  process.env["DASHBOARD_TABLE_THRESHOLDS_FIXTURE_PORT"] || "4452";

const SCREENSHOTS: string =
  "../../output/playwright/dashboard-table-thresholds-ui";

// The numbers in a computed colour.
const COLOUR_CHANNELS: RegExp = /[\d.]+/g;

// The German Dashboard's words, as its locale file has them.
const GERMAN: Record<string, string> = JSON.parse(
  fs.readFileSync(
    path.resolve(
      __dirname,
      "../../App/FeatureSet/Dashboard/src/Locales/de.json",
    ),
    "utf8",
  ),
);

// What the German Dashboard draws for an English label.
export const german: (english: string) => string = (
  english: string,
): string => {
  const drawn: string | undefined = GERMAN[english];

  expect(drawn, `a German word for "${english}"`).toBeTruthy();

  return drawn!;
};

const english: (text: string) => string = (text: string): string => {
  return text;
};

export const record: (page: Page) => Promise<FixtureRecord> = async (
  page: Page,
): Promise<FixtureRecord> => {
  return page.evaluate((): FixtureRecord => {
    return window.__dashboardTableThresholdsFixture || { unexpected: [] };
  });
};

/*
 * For each test of the file that calls it: nothing the pages ask for leaves
 * the fixture, and every request they make is one that it models.
 */
export const keepToTheFixture: () => void = (): void => {
  test.beforeEach(async ({ page }: { page: Page }) => {
    await page.route("**/*", async (route: Route) => {
      const url: URL = new URL(route.request().url());

      if (url.hostname === "127.0.0.1" && url.port === PORT) {
        await route.continue();
        return;
      }

      await route.abort();
    });
  });

  test.afterEach(async ({ page }: { page: Page }) => {
    const unexpected: Array<string> = await record(page)
      .then((fixture: FixtureRecord): Array<string> => {
        return fixture.unexpected;
      })
      .catch((): Array<string> => {
        return [];
      });

    expect(unexpected).toEqual([]);
  });
};

export const atDesktopOnly: () => void = (): void => {
  test.skip(
    test.info().project.name !== "chromium",
    "a desktop flow; the phone runs its own",
  );
};

export const shoot: (
  page: Page,
  testInfo: TestInfo,
  name: string,
  target?: Locator,
) => Promise<void> = async (
  page: Page,
  testInfo: TestInfo,
  name: string,
  target?: Locator,
): Promise<void> => {
  const file: string = `${SCREENSHOTS}/${testInfo.project.name}-${name}.png`;

  if (target) {
    await target.screenshot({ path: file });
    return;
  }

  await page.screenshot({ path: file, fullPage: true });
};

export const press: (target: Locator) => Promise<void> = async (
  target: Locator,
): Promise<void> => {
  // It scrolls there itself, and looks again when the control was drawn anew.
  await target.click();
};

// A widget on the board, by the id the canvas gives its box.
export const widgetTitled: (
  scope: Page | Locator,
  widgetId: string,
) => Locator = (scope: Page | Locator, widgetId: string): Locator => {
  return scope.locator(`[id="dashboard-component-${widgetId}"]`);
};

// The toolbar's "More dashboard options" menu, then its "Edit Dashboard".
export const enterEditMode: (
  page: Page,
  words?: (english: string) => string,
) => Promise<void> = async (
  page: Page,
  words?: (english: string) => string,
): Promise<void> => {
  const word: (text: string) => string = words || english;

  await press(
    page.getByRole("button", { name: word("More dashboard options") }),
  );
  await press(page.getByRole("menuitem", { name: word("Edit Dashboard") }));
  // The editing toolbar's Save Changes: a button, named by its words.
  await expect(
    page.getByRole("button", { name: word("Save Changes"), exact: true }),
  ).toBeVisible();
};

/*
 * A widget off the screen reads again when it is seen (#12438), and on a
 * phone, which stacks them, most are.
 */
export const seen: (page: Page, id: string) => Promise<void> = async (
  page: Page,
  id: string,
): Promise<void> => {
  await widgetTitled(page, id).scrollIntoViewIfNeeded();
};

// A click on a widget while its dashboard is edited opens its settings.
export const openSettings: (
  page: Page,
  id: string,
) => Promise<Locator> = async (page: Page, id: string): Promise<Locator> => {
  await widgetTitled(page, id).scrollIntoViewIfNeeded();
  await widgetTitled(page, id).click({ position: { x: 12, y: 40 } });

  const modal: Locator = page.getByTestId("modal");

  await expect(modal).toBeVisible();

  return modal;
};

// Closes the settings, and saves the dashboard: the one save of its test.
export const applyAndSave: (
  page: Page,
  modal: Locator,
) => Promise<void> = async (page: Page, modal: Locator): Promise<void> => {
  await press(modal.getByRole("button", { name: "Apply", exact: true }));
  await expect(modal).toHaveCount(0);
  await press(page.getByRole("button", { name: "Save Changes" }));
  await expect
    .poll(async (): Promise<number> => {
      return ((await record(page)).saves || []).length;
    })
    .toBe(1);
};

// A widget's settings, as that save sent them.
export const savedArgumentsOf: (
  page: Page,
  id: string,
) => Promise<Record<string, unknown>> = async (
  page: Page,
  id: string,
): Promise<Record<string, unknown>> => {
  const saves: FixtureRecord["saves"] = (await record(page)).saves;
  const components: Array<Record<string, unknown>> = saves![0]!
    .dashboardViewConfig["components"] as Array<Record<string, unknown>>;
  const saved: Record<string, unknown> | undefined = components.find(
    (component: Record<string, unknown>): boolean => {
      return JSON.stringify(component["componentId"]).includes(id);
    },
  );

  expect(saved, `the saved widget ${id}`).toBeTruthy();

  return saved!["arguments"] as Record<string, unknown>;
};

/*
 * Contrast of every visible text inside `scope` against what is behind it:
 * at least 4.5:1 (3:1 for large text), as WCAG asks of text. The quiet dash
 * of a value that is not there says nothing to read (TableEmptyValue).
 */
export const lowContrastTextsIn: (
  scope: Locator,
) => Promise<Array<string>> = async (
  scope: Locator,
): Promise<Array<string>> => {
  return scope.evaluateAll((roots: Array<Element>): Array<string> => {
    const RGB: RegExp =
      /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/;
    const parse: (value: string) => Array<number> | null = (
      value: string,
    ): Array<number> | null => {
      const match: RegExpExecArray | null = RGB.exec(value);

      if (!match) {
        return null;
      }

      return [
        Number(match[1]),
        Number(match[2]),
        Number(match[3]),
        match[4] === undefined ? 1 : Number(match[4]),
      ];
    };
    const luminance: (rgb: Array<number>) => number = (
      rgb: Array<number>,
    ): number => {
      const linear: (channel: number) => number = (channel: number): number => {
        const value: number = channel / 255;
        return value <= 0.03928
          ? value / 12.92
          : Math.pow((value + 0.055) / 1.055, 2.4);
      };

      return (
        0.2126 * linear(rgb[0]!) +
        0.7152 * linear(rgb[1]!) +
        0.0722 * linear(rgb[2]!)
      );
    };
    // What is behind an element: every see-through background down to a solid one.
    const groundOf: (element: Element) => Array<number> | null = (
      element: Element,
    ): Array<number> | null => {
      const washes: Array<Array<number>> = [];
      let solid: Array<number> | null = null;
      let ancestor: Element | null = element;

      while (ancestor && !solid) {
        const ground: Array<number> | null = parse(
          getComputedStyle(ancestor).backgroundColor,
        );

        if (ground && ground[3]! >= 0.999) {
          solid = ground;
        } else if (ground && ground[3]! > 0) {
          washes.push(ground);
        }

        ancestor = ancestor.parentElement;
      }

      let seen: Array<number> | null =
        solid ||
        parse(getComputedStyle(document.body).backgroundColor) ||
        parse(getComputedStyle(document.documentElement).backgroundColor);

      if (!seen || seen[3]! < 0.999) {
        seen = [255, 255, 255, 1];
      }

      for (let index: number = washes.length - 1; index >= 0; index--) {
        const wash: Array<number> = washes[index]!;
        const alpha: number = wash[3]!;

        seen = [
          wash[0]! * alpha + seen[0]! * (1 - alpha),
          wash[1]! * alpha + seen[1]! * (1 - alpha),
          wash[2]! * alpha + seen[2]! * (1 - alpha),
          1,
        ];
      }

      return seen;
    };

    const found: Array<string> = [];

    for (const root of roots) {
      for (const element of [root, ...Array.from(root.querySelectorAll("*"))]) {
        if (element.closest('svg, [data-testid="table-empty-value"]')) {
          continue;
        }

        const hasText: boolean = Array.from(element.childNodes).some(
          (node: ChildNode): boolean => {
            return (
              node.nodeType === Node.TEXT_NODE &&
              (node.textContent || "").trim().length > 0
            );
          },
        );

        if (!hasText) {
          continue;
        }

        const style: CSSStyleDeclaration = getComputedStyle(element);
        const box: DOMRect = element.getBoundingClientRect();

        if (
          style.visibility === "hidden" ||
          style.display === "none" ||
          box.width < 1 ||
          box.height < 1
        ) {
          continue;
        }

        const text: Array<number> | null = parse(style.color);
        const ground: Array<number> | null = groundOf(element);

        if (!text || !ground) {
          continue;
        }

        const lighter: number = Math.max(luminance(text), luminance(ground));
        const darker: number = Math.min(luminance(text), luminance(ground));
        const ratio: number = (lighter + 0.05) / (darker + 0.05);
        const size: number = parseFloat(style.fontSize);
        const isLarge: boolean =
          size >= 24 || (size >= 18.66 && Number(style.fontWeight) >= 700);

        if (ratio < (isLarge ? 3 : 4.5)) {
          found.push(
            `${ratio.toFixed(2)} "${(element.textContent || "").trim().slice(0, 40)}" ${style.color} on rgb(${ground.slice(0, 3).join(", ")})`,
          );
        }
      }
    }

    return found;
  });
};

export const channelsOf: (colour: string) => Array<number> = (
  colour: string,
): Array<number> => {
  return (colour.match(COLOUR_CHANNELS) || []).map(Number);
};

// Whether a computed background is see-through: no fill of its own.
export const isClear: (colour: string) => boolean = (
  colour: string,
): boolean => {
  const channels: Array<number> = channelsOf(colour);
  return channels.length === 4 && channels[3] === 0;
};
