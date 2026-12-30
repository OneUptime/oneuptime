import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import {
  dashboardWord,
  expectPageLoadsOnlyItsLanguage,
} from "../SuiteHelpers/LocaleChunks";

/*
 * CREATE MONITOR, IN A REAL BROWSER.
 *
 * The maintainer: "When I create a new monitor, this UI is extremely
 * confusing to use. Can you please improve it and make it more user friendly
 * and simpler to use." The form asked for a name before what to monitor,
 * then showed a full-width grid of eight large type cards under "32 to choose
 * from" and eight category headings with counts; its criteria step opened
 * every default criteria across about six thousand pixels, with a red
 * "Monitor Destination is required." before anything was typed.
 *
 * The production Create page (Pages/Monitor/Create), the production Tailwind
 * build and Theme.css, against the offline fixture (Fixture/Fixture.js).
 * jsdom applies no CSS and lays nothing out, so what only a browser can show
 * is checked here: what fits on screen, what sits beside what, what the
 * keyboard reaches, what a folded criteria hides, and dark mode.
 *
 * The same guards as MonitorOverview.spec.ts: a network fence, no uncaught
 * page errors, and no request the fixture does not model.
 */

// The fixture server's port: MONITOR_OVERVIEW_FIXTURE_PORT, as the config and server.js read it.
const PORT: string = process.env["MONITOR_OVERVIEW_FIXTURE_PORT"] || "4223";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
const CREATE_PATH: string = `/dashboard/${PROJECT_ID}/monitors/create`;
// Fixture.js answers the create with this id; its page is a stub.
const CREATED_MONITOR_ID: string = "70000000-0000-4000-8000-000000000100";
// The fixture's first probe, "Frankfurt (eu-central-1)".
const FRANKFURT_PROBE_ID: string = "73000000-0000-4000-8000-000000000001";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/monitor-overview-ui",
);

const COMMON_TYPES: Array<string> = [
  "Website",
  "API",
  "Ping",
  "Port",
  "SSL Certificate",
  "Incoming Request",
];

const WHITE_RGB: string = "rgb(255, 255, 255)";

interface RecordedCreate {
  modelName: string;
  data: Record<string, unknown>;
  miscDataProps: Record<string, unknown> | null;
}

const pageErrors: Map<Page, Array<string>> = new Map();
const abortedRequests: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  const aborted: Array<string> = [];
  pageErrors.set(page, errors);
  abortedRequests.set(page, aborted);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture server.
  await page.route("**/*", async (route: PlaywrightRoute) => {
    const target: URL = new URL(route.request().url());
    if (target.hostname === "127.0.0.1" && target.port === PORT) {
      await route.continue();
      return;
    }
    aborted.push(route.request().url());
    await route.abort();
  });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    abortedRequests.get(page) || [],
    "requests that left the fixture server",
  ).toEqual([]);

  const unhandled: Array<unknown> = await page
    .evaluate((): Array<unknown> => {
      const state: { unhandled?: Array<unknown> } | undefined = (
        window as unknown as {
          __monitorOverviewFixture?: { unhandled?: Array<unknown> };
        }
      ).__monitorOverviewFixture;
      return JSON.parse(
        JSON.stringify(state?.unhandled || []),
      ) as Array<unknown>;
    })
    .catch((): Array<unknown> => {
      return [];
    });
  expect(unhandled, "requests the fixture does not model").toEqual([]);
});

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  await page.mouse.move(0, 0);
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    fullPage: true,
    animations: "disabled",
  });
}

async function openCreate(page: Page, query: string = ""): Promise<Locator> {
  await page.clock.setFixedTime(NOW);
  await page.goto(`${CREATE_PATH}${query}`);
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });

  const form: Locator = page.locator("#create-monitor-form");
  await expect(form).toBeVisible({ timeout: 60000 });

  // The picker: its common rows, or the summary of a type a link chose.
  await expect(
    page
      .locator(
        "[data-testid='card-select-common'], [data-testid='card-select-summary']",
      )
      .first(),
  ).toBeVisible({ timeout: 30000 });

  return form;
}

async function shownTypes(page: Page): Promise<Array<string>> {
  return page
    .getByRole("radio")
    .evaluateAll((elements: Array<Element>): Array<string> => {
      return elements.map((element: Element): string => {
        return element.getAttribute("data-card-select-value") || "";
      });
    });
}

/*
 * How many types the picker offers: its radios once More monitor types is
 * open. The search summary counts against all of them, so a new monitor type
 * changes this number without changing this file.
 */
async function offeredTypeCount(page: Page): Promise<number> {
  await openCreate(page);
  await page.getByTestId("card-select-more").click();
  await expect(page.getByTestId("card-select-more")).toHaveAttribute(
    "aria-expanded",
    "true",
  );
  return (await shownTypes(page)).length;
}

function option(page: Page, value: string): Locator {
  return page.getByTestId(`card-select-option-${value}`);
}

function summary(page: Page): Locator {
  return page.getByTestId("card-select-summary");
}

function nameInput(form: Locator): Locator {
  return form.locator("input[placeholder='Monitor Name']");
}

// Where a type whose check is of one address checks: asked with it (#7463).
function addressInput(form: Locator): Locator {
  return form.getByTestId("monitor-address-input");
}

const STOREFRONT_URL: string = "https://storefront.acme-commerce.example";

async function createsRecorded(page: Page): Promise<Array<RecordedCreate>> {
  return page.evaluate((): Array<RecordedCreate> => {
    const state: { creates?: Array<RecordedCreate> } | undefined = (
      window as unknown as {
        __monitorOverviewFixture?: { creates?: Array<RecordedCreate> };
      }
    ).__monitorOverviewFixture;
    return JSON.parse(
      JSON.stringify(state?.creates || []),
    ) as Array<RecordedCreate>;
  });
}

async function boxOf(
  locator: Locator,
): Promise<{ x: number; y: number; width: number; height: number }> {
  const box: { x: number; y: number; width: number; height: number } | null =
    await locator.boundingBox();

  expect(box, "the element is laid out").not.toBeNull();

  return box!;
}

test.describe("Create Monitor's first step", () => {
  test("opens on what to monitor: six common types, two to a line, no headings or counts", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(page);

    expect(await shownTypes(page)).toEqual(COMMON_TYPES);

    // Two compact rows to a line on a desktop.
    const [website, api, ping] = (await boxesInOneFrame([
      option(page, "Website"),
      option(page, "API"),
      option(page, "Ping"),
    ])) as [FrameBox, FrameBox, FrameBox];

    expect(Math.abs(website.y - api.y)).toBeLessThan(2);
    expect(api.x).toBeGreaterThan(website.x);
    expect(ping.y).toBeGreaterThan(website.y);
    expect(Math.abs(ping.x - website.x)).toBeLessThan(2);

    await expect(page.getByTestId("card-select-more")).toHaveText(
      "More monitor types",
    );
    await expect(form).not.toContainText("to choose from");
    await expect(form).not.toContainText("Basic Monitoring");
    await expect(form).not.toContainText("Infrastructure");

    // What to monitor first, then the name.
    const name: { y: number } = await boxOf(nameInput(form));
    expect(name.y).toBeGreaterThan(ping.y);

    // The description folds under More fields with the labels.
    const moreFields: Locator = form.getByRole("button", {
      name: "More fields",
      exact: true,
    });
    await expect(moreFields).toHaveAttribute("aria-expanded", "false");
    await expect(
      form.getByPlaceholder("Description", { exact: true }),
    ).toBeHidden();

    await screenshot(page, "create-monitor-first-step");
  });

  test("the whole first step, Next included, is on screen without scrolling", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(page);

    await expect(
      form.getByRole("button", { name: "Next", exact: true }),
    ).toBeInViewport();
  });

  test("fits a phone: one row a line, nothing wider than the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openCreate(page);

    const [website, api] = (await boxesInOneFrame([
      option(page, "Website"),
      option(page, "API"),
    ])) as [FrameBox, FrameBox];

    expect(Math.abs(api.x - website.x)).toBeLessThan(2);
    expect(api.y).toBeGreaterThan(website.y);

    await expectNoSidewaysScroll(page);

    await screenshot(page, "create-monitor-phone");
  });

  test("More monitor types shows every other type under a plain heading, focus on the first new one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page);

    await page.getByTestId("card-select-more").click();

    // It stays, open (issue #5364: it used to go once pressed).
    await expect(page.getByTestId("card-select-more")).toBeVisible();
    await expect(page.getByTestId("card-select-more")).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    await expect(option(page, "IP")).toBeFocused();

    const moreOptions: Locator = page.getByTestId("card-select-more-options");
    for (const heading of ["Infrastructure", "Telemetry", "Other"]) {
      await expect(
        moreOptions.getByText(heading, { exact: true }),
      ).toBeVisible();
    }

    // Every type the picker offers, each once.
    const shown: Array<string> = await shownTypes(page);
    expect(new Set(shown).size).toBe(shown.length);
    expect(shown).toContain("Kubernetes");
    expect(shown).toContain("Manual");
    expect(shown.slice(0, COMMON_TYPES.length)).toEqual(COMMON_TYPES);

    await screenshot(page, "create-monitor-more-types");
  });

  test("by keyboard: search, Enter, then Change and Escape keep the choice", async ({
    page,
  }: {
    page: Page;
  }) => {
    const total: number = await offeredTypeCount(page);
    await openCreate(page);

    await page.getByTestId("card-select-search").click();
    await page.keyboard.type("k8s");
    await expect(page.getByTestId("card-select-search-summary")).toHaveText(
      `Showing 1 of ${total}`,
    );
    await page.keyboard.press("Enter");

    await expect(summary(page)).toHaveAttribute(
      "data-card-select-value",
      "Kubernetes",
    );
    await expect(page.getByTestId("card-select-change")).toBeFocused();

    // Change from the keyboard: the search box takes focus.
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("card-select-search")).toBeFocused();
    await expect(option(page, "Kubernetes")).toHaveAttribute(
      "aria-checked",
      "true",
    );

    // Escape: the choice made stays.
    await page.keyboard.press("Escape");
    await expect(summary(page)).toHaveAttribute(
      "data-card-select-value",
      "Kubernetes",
    );
    await expect(page.getByTestId("card-select-change")).toBeFocused();
  });

  test("the rows are one tab stop, arrows walk them, Space picks, and Tab goes on to where it is, then the name", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(page);

    await page.getByTestId("card-select-search").focus();
    await page.keyboard.press("Tab");
    await expect(option(page, "Website")).toBeFocused();

    await page.keyboard.press("ArrowRight");
    await expect(option(page, "API")).toBeFocused();
    await page.keyboard.press("ArrowDown");
    await expect(option(page, "Ping")).toBeFocused();

    await page.keyboard.press(" ");
    await expect(summary(page)).toHaveAttribute(
      "data-card-select-value",
      "Ping",
    );
    await expect(page.getByTestId("card-select-change")).toBeFocused();

    // A type of one address asks where it is first (#7463), then the name.
    await page.keyboard.press("Tab");
    await expect(addressInput(form)).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(nameInput(form)).toBeFocused();
  });

  test("a picked type shrinks to one line, and the name moves up to meet it", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(page);

    const before: number = (await boxOf(nameInput(form))).y;

    // A heartbeat has no address to ask, so the name comes right after it.
    await option(page, "Incoming Request").click();

    await expect(summary(page)).toBeVisible();
    await expect(summary(page)).toContainText("Incoming Request");
    await expect(page.getByTestId("card-select-change")).toHaveText("Change");

    const after: number = (await boxOf(nameInput(form))).y;
    expect(before - after).toBeGreaterThan(100);

    await screenshot(page, "create-monitor-picked");
  });

  test("a link that names a type opens on it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?monitorType=Ping");

    await expect(summary(page)).toHaveAttribute(
      "data-card-select-value",
      "Ping",
    );
    expect(await shownTypes(page)).toEqual([]);
  });

  test("dark mode: the rows and the summary sit on dark surfaces", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?theme=dark");

    const rowBackground: string = await option(page, "Website").evaluate(
      (element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      },
    );
    expect(rowBackground).not.toBe(WHITE_RGB);

    await option(page, "API").click();

    const summaryColors: { background: string; title: string } = await summary(
      page,
    ).evaluate((element: Element): { background: string; title: string } => {
      const title: Element | null = element.querySelector(
        "[data-testid='card-select-summary-title']",
      );
      return {
        background: getComputedStyle(element).backgroundColor,
        title: title ? getComputedStyle(title).color : "",
      };
    });
    expect(summaryColors.background).not.toBe(WHITE_RGB);
    expect(summaryColors.title).not.toBe("rgb(17, 24, 39)");

    await screenshot(page, "create-monitor-dark");
  });
});

/*
 * MORE MONITOR TYPES FOLDS AGAIN (issue #5364).
 *
 * "More monitor types" went once pressed - its aria-expanded written as
 * false - so the rest of the catalog stayed open until the page was
 * reloaded, and Change on a type it holds opened the whole catalog with no
 * More at all. It is a disclosure now: it stays where it is, its chevron
 * turns up, aria-expanded follows it, a second press folds the rest away
 * with focus kept on it, and Change opens the rest when the type is one of
 * them. What jsdom cannot show is checked here: the chevron as drawn, the
 * page settling back to the six rows, the keyboard's real tab order, a
 * phone's width, the dark theme, German and Persian, and the monitor
 * template form's dialog, which draws the same picker.
 */

function more(page: Page): Locator {
  return page.getByTestId("card-select-more");
}

// The More chevron's turn as drawn, in degrees (0 down, 180 up), once at rest.
async function chevronTurn(page: Page): Promise<number> {
  return page
    .getByTestId("card-select-more-chevron")
    .evaluate((element: Element): number => {
      const transform: string = getComputedStyle(element).transform;
      const matrix: DOMMatrix = new DOMMatrix(
        transform === "none" ? undefined : transform,
      );
      return Math.round(
        Math.abs((Math.atan2(matrix.b, matrix.a) * 180) / Math.PI),
      );
    });
}

// Waits until no finite animation or transition is running.
async function atRest(page: Page): Promise<void> {
  await page.waitForFunction((): boolean => {
    return document.getAnimations().every((animation: Animation): boolean => {
      return (
        animation.playState !== "running" ||
        animation.effect?.getTiming().iterations === Infinity
      );
    });
  });
}

/*
 * HOW MORE'S LINE NAMES THE CHOICE IT FOLDS AWAY, AS DRAWN (#8380).
 *
 * Folded, More's line names the type it holds after a dot: "Weitere
 * Monitortypen · Ausgewählt: Kubernetes". The words keep the dot on their
 * line, and the choice is one unit (inline-block, never wider than the
 * column): it sits on the words' line when it fits beside them, and goes
 * under them, whole, when it does not, as a More fields line's entries do
 * (FoldedSection). Only a choice wider than a line by itself wraps, between
 * its words: German's "Ausgewählt: Benutzerdefinierter JavaScript-Code" is
 * wider than a 390px phone's line. It is never cut off - a fold never cuts
 * off what it holds (Docs/ux/README.md#folds) - since a phone has no pointer
 * to show a cut name's tooltip, and the line is there so that nothing in
 * force is out of sight.
 *
 * Everything is read in one frame (one evaluate), as SuiteHelpers/Frames
 * reads boxes: the words, the choice, and each line the browser broke the
 * choice into, from where it drew each of its letters.
 */

interface LineBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface ChoiceLine {
  // What the line holds, from its first letter to its last.
  text: string;
  // Where the line starts, in the page's reading direction.
  start: number;
  // This line's last letter, what follows it, and the next line's first.
  breakAfter: string;
}

type ReadingDirection = "ltr" | "rtl";

interface MoreLineLayout {
  direction: ReadingDirection;
  title: LineBox;
  choice: LineBox;
  // The column the words and the choice share: as wide as a line can be.
  column: LineBox;
  lines: Array<ChoiceLine>;
  text: string;
  // The choice's width on one line, unbroken.
  widthOnOneLine: number;
  // The elements of the line that hold more than they show.
  cutOff: Array<string>;
  textOverflow: string;
  viewportWidth: number;
  lineHeight: number;
}

async function moreLineLayout(page: Page): Promise<MoreLineLayout> {
  await expect(page.getByTestId("card-select-more-selection")).toBeVisible();

  return more(page).evaluate((button: Element): MoreLineLayout => {
    interface Letter {
      offset: number;
      rect: DOMRect;
    }

    const boxOfElement: (element: Element) => LineBox = (
      element: Element,
    ): LineBox => {
      const rect: DOMRect = element.getBoundingClientRect();
      return { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
    };
    const offsetOf: (letter: Letter) => number = (letter: Letter): number => {
      return letter.offset;
    };

    const title: Element = button.querySelector(
      "[data-testid='card-select-more-title']",
    )!;
    const choice: HTMLElement = button.querySelector(
      "[data-testid='card-select-more-selection']",
    ) as HTMLElement;
    const column: HTMLElement = choice.parentElement!;
    const direction: ReadingDirection =
      getComputedStyle(button).direction === "rtl" ? "rtl" : "ltr";

    // Each letter where the browser drew it; a space has no place of its own.
    const letters: Array<Letter> = [];
    let text: string = "";
    const range: Range = document.createRange();
    const walker: TreeWalker = document.createTreeWalker(
      choice,
      NodeFilter.SHOW_TEXT,
    );

    const space: RegExp = /\s/;

    for (
      let node: Node | null = walker.nextNode();
      node;
      node = walker.nextNode()
    ) {
      const value: string = node.nodeValue || "";

      for (let index: number = 0; index < value.length; index++) {
        if (space.test(value[index]!)) {
          continue;
        }

        range.setStart(node, index);
        range.setEnd(node, index + 1);
        const rect: DOMRect = range.getBoundingClientRect();

        // A joiner (Persian's half-space) is drawn as nothing.
        if (rect.width === 0 && rect.height === 0) {
          continue;
        }

        letters.push({ offset: text.length + index, rect });
      }

      text += value;
    }

    // A letter whose middle is a line below the line's first starts a new line.
    const groups: Array<Array<Letter>> = [];

    for (const letter of letters) {
      const group: Array<Letter> | undefined = groups[groups.length - 1];
      const middleOf: (rect: DOMRect) => number = (rect: DOMRect): number => {
        return rect.top + rect.height / 2;
      };

      if (
        group &&
        Math.abs(middleOf(letter.rect) - middleOf(group[0]!.rect)) <
          letter.rect.height / 2
      ) {
        group.push(letter);
      } else {
        groups.push([letter]);
      }
    }

    const lines: Array<ChoiceLine> = groups.map(
      (group: Array<Letter>, index: number): ChoiceLine => {
        const first: number = Math.min(...group.map(offsetOf));
        const last: number = Math.max(...group.map(offsetOf));
        const next: Array<Letter> | undefined = groups[index + 1];
        const starts: Array<number> = group.map((letter: Letter): number => {
          return direction === "ltr" ? letter.rect.left : letter.rect.right;
        });

        return {
          text: text.slice(first, last + 1),
          start:
            direction === "ltr" ? Math.min(...starts) : Math.max(...starts),
          breakAfter: next
            ? text.slice(last, Math.min(...next.map(offsetOf)) + 1)
            : "",
        };
      },
    );

    // The choice once more, on one line and out of the flow, to measure it.
    const unbroken: HTMLElement = choice.cloneNode(true) as HTMLElement;
    unbroken.removeAttribute("id");
    unbroken.removeAttribute("data-testid");
    unbroken.style.position = "absolute";
    unbroken.style.visibility = "hidden";
    unbroken.style.whiteSpace = "nowrap";
    unbroken.style.maxWidth = "none";
    unbroken.style.width = "auto";
    column.appendChild(unbroken);
    const widthOnOneLine: number = unbroken.getBoundingClientRect().width;
    unbroken.remove();

    const cutOff: Array<string> = [];
    const parts: Array<[string, Element]> = [
      ["the choice", choice],
      ["its column", column],
      ["More", button],
    ];

    for (const [name, element] of parts) {
      if (element.scrollWidth > element.clientWidth + 1) {
        cutOff.push(name);
      }
    }

    return {
      direction,
      title: boxOfElement(title),
      choice: boxOfElement(choice),
      column: boxOfElement(column),
      lines,
      text: choice.textContent || "",
      widthOnOneLine,
      cutOff,
      textOverflow: getComputedStyle(choice).textOverflow,
      viewportWidth: window.innerWidth,
      lineHeight: parseFloat(getComputedStyle(button).lineHeight),
    };
  });
}

// Where a box starts, in the page's reading direction.
function startOf(box: LineBox, direction: ReadingDirection): number {
  return direction === "ltr" ? box.x : box.x + box.width;
}

// A space, where a line may break between words.
const SPACE: RegExp = /\s/;

type ChoicePlace =
  | "beside its words"
  | "under its words"
  | "wrapped under its words";

/*
 * The choice is named whole: on the words' line and one line tall, or on a
 * line of its own under them and flush with them - wrapped there, between
 * its words, only when it is wider than a line by itself - and nothing of
 * it cut off or past the screen's edge. Answers where it went.
 */
function expectChoiceNamedWhole(
  layout: MoreLineLayout,
  what: string,
): ChoicePlace {
  const { title, choice, lines, direction }: MoreLineLayout = layout;

  expect(lines.length, `${what}: its letters are drawn`).toBeGreaterThan(0);
  expect(layout.cutOff, `${what}: nothing holds more than it shows`).toEqual(
    [],
  );
  expect(layout.textOverflow, `${what}: no ellipsis`).not.toBe("ellipsis");
  expect(choice.x, `${what}: inside the screen`).toBeGreaterThanOrEqual(-0.5);
  expect(
    choice.x + choice.width,
    `${what}: inside the screen`,
  ).toBeLessThanOrEqual(layout.viewportWidth + 0.5);

  // On the words' line: all of it, never its start there and the rest under.
  if (choice.y < title.y + title.height - 2) {
    expect(lines.length, `${what}: beside its words, on one line`).toBe(1);
    expect(
      Math.abs(choice.y + choice.height / 2 - (title.y + title.height / 2)),
      `${what}: beside its words, level with them`,
    ).toBeLessThan(2);
    return "beside its words";
  }

  expect(
    Math.abs(startOf(choice, direction) - startOf(title, direction)),
    `${what}: flush with its words`,
  ).toBeLessThan(2);
  expect(choice.width, `${what}: no wider than its column`).toBeLessThanOrEqual(
    layout.column.width + 0.5,
  );

  // Each of its lines starts where its words do.
  for (const line of lines) {
    expect(
      Math.abs(line.start - startOf(title, direction)),
      `${what}: "${line.text}" starts under its words`,
    ).toBeLessThan(2);
  }

  if (lines.length === 1) {
    expect(choice.height, `${what}: one line tall`).toBeLessThanOrEqual(
      layout.lineHeight + 1,
    );
    return "under its words";
  }

  // Wrapped only because it is wider than a line by itself...
  expect(
    layout.widthOnOneLine,
    `${what}: wraps only when wider than a line by itself`,
  ).toBeGreaterThan(layout.column.width - 1);

  // ...and only between its words: at a space, or after a hyphen.
  for (const line of lines.slice(0, -1)) {
    expect(
      SPACE.test(line.breakAfter) || line.breakAfter.startsWith("-"),
      `${what}: "${line.text}" ends between words, not inside one (${JSON.stringify(line.breakAfter)})`,
    ).toBe(true);
  }

  return "wrapped under its words";
}

// A link that names a type among the rest, then Change, then More folded.
async function foldAwayLinkedChoice(
  page: Page,
  type: string,
  language: "en" | "de" | "fa",
): Promise<void> {
  await openCreate(
    page,
    `?monitorType=${encodeURIComponent(type)}${language === "en" ? "" : `&lang=${language}`}`,
  );

  await expect(summary(page)).toHaveAttribute("data-card-select-value", type);
  await page.getByTestId("card-select-change").click();
  await expect(more(page)).toHaveAttribute("aria-expanded", "true");
  await more(page).click();
  await expect(more(page)).toHaveAttribute("aria-expanded", "false");
}

test.describe("More monitor types folds the rest away again", () => {
  test("pressed again, it folds the rest away: aria-expanded, the chevron, focus, and the form back where it was", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    const form: Locator = await openCreate(page);

    const nameBefore: number = (await boxOf(nameInput(form))).y;

    await expect(more(page)).toHaveAttribute("aria-expanded", "false");
    await expect
      .poll(() => {
        return chevronTurn(page);
      })
      .toBe(0);

    await more(page).click();

    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    await expect(more(page)).toHaveText("More monitor types");
    await expect
      .poll(() => {
        return chevronTurn(page);
      })
      .toBe(180);
    await expect(option(page, "IP")).toBeFocused();
    await expect(option(page, "Kubernetes")).toBeVisible();
    expect((await boxOf(nameInput(form))).y).toBeGreaterThan(nameBefore + 400);

    await atRest(page);
    await screenshot(page, "create-monitor-more-open");

    await more(page).click();

    await expect(more(page)).toHaveAttribute("aria-expanded", "false");
    await expect(more(page)).toBeFocused();
    await expect
      .poll(() => {
        return chevronTurn(page);
      })
      .toBe(0);
    expect(await shownTypes(page)).toEqual(COMMON_TYPES);
    await expect(page.getByTestId("card-select-more-options")).toHaveCount(0);
    await expect(form).not.toContainText("Infrastructure");
    // Nothing else moved: the name is back where it was.
    expect(
      Math.abs((await boxOf(nameInput(form))).y - nameBefore),
    ).toBeLessThan(2);

    // And it opens again, as often as it is pressed.
    await more(page).click();
    await expect(option(page, "Kubernetes")).toBeVisible();

    await atRest(page);
    await screenshot(page, "create-monitor-more-folded-again");
  });

  test("by keyboard: Enter opens it, Shift+Tab is back on More, Space folds it and focus stays", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(page);

    // The rows are one tab stop, then More.
    await page.getByTestId("card-select-search").focus();
    await page.keyboard.press("Tab");
    await expect(option(page, "Website")).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(more(page)).toBeFocused();

    await page.keyboard.press("Enter");
    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    await expect(option(page, "IP")).toBeFocused();

    // Arrows walk on through what it brought.
    await page.keyboard.press("ArrowRight");
    await expect(option(page, "Domain")).toBeFocused();

    await page.keyboard.press("Shift+Tab");
    await expect(more(page)).toBeFocused();

    await page.keyboard.press(" ");
    await expect(more(page)).toHaveAttribute("aria-expanded", "false");
    await expect(more(page)).toBeFocused();
    expect(await shownTypes(page)).toEqual(COMMON_TYPES);

    // On to the name, past the rows More folded away.
    await page.keyboard.press("Tab");
    await expect(nameInput(form)).toBeFocused();
  });

  test("a type among the rest picked, then Change: the rest open on it, More folds it, Escape keeps it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?monitorType=Kubernetes");

    await expect(summary(page)).toHaveAttribute(
      "data-card-select-value",
      "Kubernetes",
    );

    await page.getByTestId("card-select-change").click();

    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    await expect(option(page, "Kubernetes")).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await expect(page.getByTestId("card-select-search")).toBeFocused();

    await more(page).click();

    await expect(more(page)).toHaveAttribute("aria-expanded", "false");
    expect(await shownTypes(page)).toEqual(COMMON_TYPES);
    await expect(more(page)).toBeFocused();

    /*
     * No row on screen is checked, though Kubernetes is still the choice:
     * More's line names it after a dot, as the More fields line under it
     * names what it holds - on the same line, More's name its words alone.
     */
    const selection: Locator = page.getByTestId("card-select-more-selection");
    await expect(selection).toHaveText("Selected: Kubernetes");
    await expect(more(page)).toHaveAccessibleName("More monitor types");
    await expect(more(page)).toHaveAccessibleDescription(
      "Selected: Kubernetes",
    );
    // On the words' line: their middles level.
    const [title, named] = (await boxesInOneFrame([
      page.getByTestId("card-select-more-title"),
      selection,
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(named.y + named.height / 2 - (title.y + title.height / 2)),
    ).toBeLessThan(2);

    await atRest(page);
    await screenshot(page, "create-monitor-more-folded-selection");

    await page.keyboard.press("Escape");

    await expect(summary(page)).toHaveAttribute(
      "data-card-select-value",
      "Kubernetes",
    );
    await expect(page.getByTestId("card-select-change")).toBeFocused();
  });

  test("More's line and the More fields line under it are one style: the same indigo, weight and size, chevrons in line with the rows", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openCreate(page);

    const styleOf: (locator: Locator) => Promise<Array<string>> = (
      locator: Locator,
    ): Promise<Array<string>> => {
      return locator.evaluate((element: Element): Array<string> => {
        const style: CSSStyleDeclaration = getComputedStyle(element);
        return [style.color, style.fontWeight, style.fontSize];
      });
    };

    const moreTitle: Locator = page.getByTestId("card-select-more-title");
    const fieldsTitle: Locator = page
      .getByTestId("folded-section-title")
      .first();

    expect(await styleOf(moreTitle)).toEqual(await styleOf(fieldsTitle));

    // Both chevrons start where the rows do (to the pixel, give or take one).
    const [rows, moreChevron, fieldsChevron] = (await boxesInOneFrame([
      page.getByTestId("card-select-common"),
      page.getByTestId("card-select-more-chevron"),
      page.getByTestId("folded-section-chevron").first(),
    ])) as [FrameBox, FrameBox, FrameBox];
    expect(Math.abs(moreChevron.x - rows.x)).toBeLessThan(2);
    expect(Math.abs(fieldsChevron.x - rows.x)).toBeLessThan(2);

    // Under the pointer, its words underline, as a link's do.
    await more(page).hover();
    await expect
      .poll(() => {
        return moreTitle.evaluate((element: Element): string => {
          return getComputedStyle(element).textDecorationLine;
        });
      })
      .toBe("underline");
  });

  /*
   * On a phone, More's line names the choice it folds away whole (#8380).
   * This test used to open on Custom JavaScript Code, whose name was English
   * in every language - "Ausgewählt: Custom JavaScript Code" fit a 390px
   * line under the words - and held the choice to one line. Since the type
   * names are worded in every language (2351d870f14), German's
   * "Ausgewählt: Benutzerdefinierter JavaScript-Code" is wider than that
   * line by itself, and wraps under the words. The German is right, and so
   * is the wrap: a fold never cuts off what it holds (Docs/ux/README.md#folds),
   * and a phone has no pointer for a cut name's tooltip. So a choice that
   * fits a line is held to one line, and one that does not to wrapping only
   * between its words, never cut off, each test with a type of its kind.
   */
  test("on a phone, in German, a choice that does not fit beside its words goes under them, whole, on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await foldAwayLinkedChoice(page, "Synthetic Monitor", "de");

    const selection: Locator = page.getByTestId("card-select-more-selection");
    await expect(selection).toHaveText("Ausgewählt: Synthetischer Monitor");
    await expect(page.getByTestId("card-select-more-title")).toHaveText(
      "Weitere Monitortypen",
    );
    await expect(more(page)).toHaveAccessibleDescription(
      "Ausgewählt: Synthetischer Monitor",
    );

    // On a line of its own, under the words: one line tall, never cut in two.
    const layout: MoreLineLayout = await moreLineLayout(page);
    expect(expectChoiceNamedWhole(layout, "Synthetic Monitor")).toBe(
      "under its words",
    );
    expect(
      layout.lines.map((line: ChoiceLine): string => {
        return line.text;
      }),
    ).toEqual(["Ausgewählt: Synthetischer Monitor"]);
    await expectNoSidewaysScroll(page);

    await atRest(page);
    await screenshot(page, "create-monitor-more-folded-selection-de-phone");
  });

  test("on a phone, in German, a choice wider than a line by itself wraps under its words, between its words, and is never cut off", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await foldAwayLinkedChoice(page, "Custom JavaScript Code", "de");

    // The type's own German words, whole: on the line and in its description.
    const selection: Locator = page.getByTestId("card-select-more-selection");
    await expect(selection).toHaveText(
      "Ausgewählt: Benutzerdefinierter JavaScript-Code",
    );
    await expect(more(page)).toHaveAccessibleName("Weitere Monitortypen");
    await expect(more(page)).toHaveAccessibleDescription(
      "Ausgewählt: Benutzerdefinierter JavaScript-Code",
    );

    const layout: MoreLineLayout = await moreLineLayout(page);
    expect(expectChoiceNamedWhole(layout, "Custom JavaScript Code")).toBe(
      "wrapped under its words",
    );

    // Every letter of it is drawn, on lines that end between its words.
    expect(
      layout.lines
        .map((line: ChoiceLine): string => {
          return line.text;
        })
        .join(" ")
        .replace(/- /g, "-"),
    ).toBe("Ausgewählt: Benutzerdefinierter JavaScript-Code");
    expect(layout.lines.length).toBeLessThanOrEqual(3);
    // Wider than the line, so it fills the column, no more.
    expect(Math.abs(layout.choice.width - layout.column.width)).toBeLessThan(1);
    await expectNoSidewaysScroll(page);

    /*
     * More grows to hold its last line, so nothing under it is drawn over
     * it: the form's More fields line is further down.
     */
    const [selectionBox, moreBox, fieldsLine] = await boxesInOneFrame([
      selection,
      more(page),
      page.getByTestId("folded-section-header").first(),
    ]);
    expect(selectionBox!.y + selectionBox!.height).toBeLessThanOrEqual(
      moreBox!.y + moreBox!.height + 0.5,
    );
    expect(fieldsLine!.y).toBeGreaterThanOrEqual(moreBox!.y + moreBox!.height);

    await atRest(page);
    await screenshot(
      page,
      "create-monitor-more-folded-selection-de-phone-wrapped",
    );
  });

  test("on a phone, in English, a short choice stays on its words' line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await foldAwayLinkedChoice(page, "IP", "en");

    await expect(page.getByTestId("card-select-more-selection")).toHaveText(
      "Selected: IP",
    );

    const layout: MoreLineLayout = await moreLineLayout(page);
    expect(expectChoiceNamedWhole(layout, "IP")).toBe("beside its words");
    await expectNoSidewaysScroll(page);
  });

  for (const language of ["en", "de", "fa"]) {
    test(`on a phone, in ${language}, every type More folds away is named whole: beside its words, or under them, wrapped only when wider than a line`, async ({
      page,
    }: {
      page: Page;
    }) => {
      // Three clicks a type, for every type More holds.
      test.setTimeout(240000);
      await page.setViewportSize({ width: 390, height: 844 });
      await openCreate(page, language === "en" ? "" : `?lang=${language}`);

      await more(page).click();
      await expect(more(page)).toHaveAttribute("aria-expanded", "true");
      const folded: Array<string> = (await shownTypes(page)).filter(
        (type: string): boolean => {
          return !COMMON_TYPES.includes(type);
        },
      );

      // The catalog's rest, the long German and Persian names among them.
      expect(folded.length).toBeGreaterThan(20);
      expect(folded).toContain("Custom JavaScript Code");

      const places: Map<string, ChoicePlace> = new Map();

      for (const type of folded) {
        // More is open: pick the type, then Change, then fold More away.
        await option(page, type).click();
        await expect(summary(page)).toHaveAttribute(
          "data-card-select-value",
          type,
        );
        await page.getByTestId("card-select-change").click();
        await expect(more(page)).toHaveAttribute("aria-expanded", "true");
        await expect(option(page, type)).toHaveAttribute(
          "aria-checked",
          "true",
        );
        await more(page).click();
        await expect(more(page)).toHaveAttribute("aria-expanded", "false");

        const layout: MoreLineLayout = await moreLineLayout(page);

        expect(layout.direction).toBe(language === "fa" ? "rtl" : "ltr");
        places.set(type, expectChoiceNamedWhole(layout, `${language} ${type}`));

        // Open again, for the next type.
        await more(page).click();
        await expect(more(page)).toHaveAttribute("aria-expanded", "true");
      }

      await expectNoSidewaysScroll(page);

      // Each way of naming it is met, so none of the checks above went unread.
      if (language === "en") {
        expect(places.get("IP")).toBe("beside its words");
      }

      if (language === "de") {
        expect(places.get("Synthetic Monitor")).toBe("under its words");
        expect(places.get("Custom JavaScript Code")).toBe(
          "wrapped under its words",
        );
      }
    });
  }

  test("a search hides More, and clearing it brings More back as it was left", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page);

    await more(page).click();
    await page.getByTestId("card-select-search").fill("k8s");

    await expect(more(page)).toHaveCount(0);
    expect(await shownTypes(page)).toEqual(["Kubernetes"]);

    await page.getByTestId("card-select-search-clear").click();

    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    await expect(option(page, "Kubernetes")).toBeVisible();

    await more(page).click();
    expect(await shownTypes(page)).toEqual(COMMON_TYPES);
  });

  test("on a phone: it opens and folds with nothing wider than the screen, and stays in sight", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openCreate(page);

    await more(page).click();
    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    await expectNoSidewaysScroll(page);

    // One type a line, as the common rows are.
    const [ip, domain] = (await boxesInOneFrame([
      option(page, "IP"),
      option(page, "Domain"),
    ])) as [FrameBox, FrameBox];
    expect(Math.abs(ip.x - domain.x)).toBeLessThan(2);
    expect(domain.y).toBeGreaterThan(ip.y);

    await atRest(page);
    await screenshot(page, "create-monitor-more-open-phone");

    await more(page).click();

    await expect(more(page)).toHaveAttribute("aria-expanded", "false");
    await expect(more(page)).toBeInViewport();
    await expectNoSidewaysScroll(page);
    expect(await shownTypes(page)).toEqual(COMMON_TYPES);
  });

  test("dark mode: More reads on the dark surface, open and folded", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?theme=dark");

    const colorOf: () => Promise<string> = (): Promise<string> => {
      return page
        .getByTestId("card-select-more-title")
        .evaluate((element: Element): string => {
          return getComputedStyle(element).color;
        });
    };

    // Not the light theme's indigo-600, which is too dark to read there.
    expect(await colorOf()).not.toBe("rgb(79, 70, 229)");

    await more(page).click();
    await page.mouse.move(0, 0);
    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    expect(await colorOf()).not.toBe("rgb(79, 70, 229)");

    const headingColor: string = await page
      .getByTestId("card-select-more-options")
      .getByText("Infrastructure", { exact: true })
      .evaluate((element: Element): string => {
        return getComputedStyle(element).color;
      });
    expect(headingColor).not.toBe("rgb(107, 114, 128)");

    await atRest(page);
    await screenshot(page, "create-monitor-more-open-dark");
  });

  test("in German: Weitere Monitortypen opens and folds the rest", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openCreate(page, "?lang=de");

    await expect(more(page)).toHaveText("Weitere Monitortypen");

    await more(page).click();
    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    await expect(option(page, "Kubernetes")).toBeVisible();

    await atRest(page);
    await screenshot(page, "create-monitor-more-open-de");

    await more(page).click();
    await expect(more(page)).toHaveAttribute("aria-expanded", "false");
    expect(await shownTypes(page)).toEqual(COMMON_TYPES);
  });

  test("in Persian: More sits at the line's start, its chevron points down and up as in English, and fits a phone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openCreate(page, "?lang=fa");

    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(more(page)).toHaveText("انواع دیگر مانیتور");

    /*
     * The start of a right-to-left line is its right edge: the chevron is
     * there, in line with the rows' edge (the button reaches a little past
     * it, for room inside its focus ring).
     */
    const [chevron, rows] = (await boxesInOneFrame([
      page.getByTestId("card-select-more-chevron"),
      page.getByTestId("card-select-common"),
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(chevron.x + chevron.width - (rows.x + rows.width)),
    ).toBeLessThan(2);

    // A chevron that points down or up is not mirrored.
    const scale: string = await page
      .getByTestId("card-select-more-chevron")
      .evaluate((element: Element): string => {
        return getComputedStyle(element).scale;
      });
    expect(scale === "none" || scale === "1").toBe(true);

    await more(page).click();
    await expect(more(page)).toHaveAttribute("aria-expanded", "true");
    await expect
      .poll(() => {
        return chevronTurn(page);
      })
      .toBe(180);
    await expectNoSidewaysScroll(page);

    await atRest(page);
    await screenshot(page, "create-monitor-more-open-fa-phone");

    await more(page).click();
    await expect(more(page)).toHaveAttribute("aria-expanded", "false");
    await expect
      .poll(() => {
        return chevronTurn(page);
      })
      .toBe(0);
  });
});

/*
 * The monitor template form (Settings > Monitor Templates, Create) draws the
 * same picker on its Monitor Defaults step, in a dialog: More folds there
 * too, and Escape after Change keeps the type picked without closing it.
 */
test.describe("A monitor template's More monitor types", () => {
  const TEMPLATES_PATH: string = `/dashboard/${PROJECT_ID}/monitors/settings/templates`;

  async function openTemplateDefaults(page: Page): Promise<Locator> {
    await page.clock.setFixedTime(NOW);
    await page.goto(TEMPLATES_PATH);
    await expect(page.getByTestId("synthetic-banner")).toBeVisible({
      timeout: 60000,
    });

    await page
      .getByRole("button", { name: "Create Monitor Template" })
      .first()
      .click();

    const dialog: Locator = page.getByTestId("modal");
    await expect(dialog).toBeVisible({ timeout: 30000 });

    await dialog
      .getByPlaceholder("Production API Health")
      .fill("Checkout API health");
    await dialog.getByRole("button", { name: "Next", exact: true }).click();

    await expect(dialog.getByTestId("card-select-common")).toBeVisible({
      timeout: 30000,
    });
    await atRest(page);

    return dialog;
  }

  test("More opens the rest in the dialog and folds it again, focus kept", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    const dialog: Locator = await openTemplateDefaults(page);

    const toggle: Locator = dialog.getByTestId("card-select-more");

    await expect(toggle).toHaveAttribute("aria-expanded", "false");

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expect(dialog.getByTestId("card-select-option-IP")).toBeFocused();
    await expect(
      dialog.getByTestId("card-select-option-Kubernetes"),
    ).toBeVisible();

    await atRest(page);
    await screenshot(page, "monitor-template-more-open");

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(toggle).toBeFocused();
    await expect(dialog.getByTestId("card-select-more-options")).toHaveCount(0);
    await expect(dialog).toBeVisible();
  });

  test("a type among the rest, then Change: More open, folds it, and Escape keeps the type and the dialog", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openTemplateDefaults(page);

    await dialog.getByTestId("card-select-more").click();
    await dialog.getByTestId("card-select-option-Kubernetes").click();
    await expect(dialog.getByTestId("card-select-summary")).toHaveAttribute(
      "data-card-select-value",
      "Kubernetes",
    );

    await dialog.getByTestId("card-select-change").click();
    await expect(dialog.getByTestId("card-select-more")).toHaveAttribute(
      "aria-expanded",
      "true",
    );

    await dialog.getByTestId("card-select-more").click();
    await expect(dialog.getByTestId("card-select-more")).toHaveAttribute(
      "aria-expanded",
      "false",
    );

    // The template's type is out of sight, so More's line names it.
    await expect(dialog.getByTestId("card-select-more-selection")).toHaveText(
      "Selected: Kubernetes",
    );

    await atRest(page);
    await screenshot(page, "monitor-template-more-folded-selection");

    await page.keyboard.press("Escape");

    await expect(dialog.getByTestId("card-select-summary")).toHaveAttribute(
      "data-card-select-value",
      "Kubernetes",
    );
    await expect(dialog).toBeVisible();
  });

  test("on a phone, in the dialog: it opens and folds with nothing wider than the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const dialog: Locator = await openTemplateDefaults(page);

    const toggle: Locator = dialog.getByTestId("card-select-more");

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "true");
    await expectNoSidewaysScroll(page);

    await atRest(page);
    await screenshot(page, "monitor-template-more-open-phone");

    await toggle.click();
    await expect(toggle).toHaveAttribute("aria-expanded", "false");
    await expect(toggle).toBeInViewport();
  });
});

/*
 * WHAT TO MONITOR ASKS WHERE IT IS, WITH THE TYPE (#7463).
 *
 * The walker picked Website, named the monitor, and found the address on
 * the next step - named "Criteria" - beside a fold called "URL placeholder
 * help". The address is asked right after the type now, the name follows
 * it, and the fold under a website's or an API's address says what it is
 * for. What only a browser can show: it fits a phone, sits on a dark
 * surface in dark mode, and on a right-to-left page its label starts the
 * line while the address reads left to right.
 */
test.describe("What to Monitor asks where it is", () => {
  test("on a phone: the address, its help and the name fit, nothing wider than the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const form: Locator = await openCreate(page);

    await option(page, "Website").click();
    await addressInput(form).fill(STOREFRONT_URL);
    await expect(nameInput(form)).toHaveValue(
      "storefront.acme-commerce.example",
    );

    for (const shown of [
      addressInput(form),
      nameInput(form),
      form.getByText("Bypass caches on every check", { exact: true }),
    ]) {
      const box: { x: number; width: number } = await boxOf(shown);
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(390);
    }

    await expectNoSidewaysScroll(page);
    await atRest(page);
    await screenshot(page, "create-monitor-address-phone");
  });

  test("dark mode: the address box sits on a dark surface", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(page, "?theme=dark");

    await option(page, "API").click();
    await addressInput(form).fill("https://api.acme-commerce.example/health");

    const colors: { background: string; text: string } = await addressInput(
      form,
    ).evaluate((element: Element): { background: string; text: string } => {
      return {
        background: getComputedStyle(element).backgroundColor,
        text: getComputedStyle(element).color,
      };
    });
    expect(colors.background).not.toBe(WHITE_RGB);
    expect(colors.text).not.toBe("rgb(17, 24, 39)");
    await expect(nameInput(form)).toHaveValue(
      "api.acme-commerce.example/health",
    );

    await atRest(page);
    await screenshot(page, "create-monitor-address-dark");
  });

  test("in Persian, on a phone: the label starts the line, and the address reads left to right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const form: Locator = await openCreate(page, "?lang=fa");

    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await option(page, "Website").click();

    const address: Locator = addressInput(form);
    await expect(address).toHaveAttribute("dir", "ltr");
    await address.fill(STOREFRONT_URL);

    const label: Locator = form
      .getByTestId("monitor-address-field")
      .getByText(dashboardWord("fa", "Website URL"), { exact: true });
    await expect(label).toBeVisible();
    await expect(
      form.getByText(dashboardWord("fa", "Bypass caches on every check"), {
        exact: true,
      }),
    ).toBeVisible();

    // The start of a right-to-left line is its right edge.
    const [labelBox, addressBox] = (await boxesInOneFrame([
      label,
      address,
    ])) as [FrameBox, FrameBox];
    expect(
      Math.abs(labelBox.x + labelBox.width - (addressBox.x + addressBox.width)),
    ).toBeLessThan(24);

    await expectNoSidewaysScroll(page);
    await atRest(page);
    await screenshot(page, "create-monitor-address-fa-phone");
  });

  test("a Port monitor asks its port beside the host, is named after both, and the criteria step says so", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    const form: Locator = await openCreate(page);

    await option(page, "Port").click();
    await addressInput(form).fill("db.acme-commerce.example");

    // No port yet: the step says so, by the field, and stays.
    await form.getByRole("button", { name: "Next", exact: true }).click();
    await expect(
      form.getByText("Enter the port to check, like 443."),
    ).toBeVisible();

    await form.getByRole("textbox", { name: /^Port/ }).fill("5432");
    await expect(nameInput(form)).toHaveValue("db.acme-commerce.example:5432");

    await form.getByRole("button", { name: "Next", exact: true }).click();
    await expect(form.getByTestId("monitor-target-address")).toHaveText(
      "Checks db.acme-commerce.example:5432.",
      { timeout: 60000 },
    );
    // Asked once: no second host or port box on the criteria step.
    await expect(form.getByPlaceholder("443", { exact: true })).toHaveCount(0);
  });

  // #14359: a directory server that hangs still accepts connections.
  test("a directory's port offers to require an LDAP answer, and the monitor is created with it", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(150000);

    const form: Locator = await openCreate(page);

    await option(page, "Port").click();
    await addressInput(form).fill("dc01.corp.example.com");
    await form.getByRole("textbox", { name: /^Port/ }).fill("389");
    await form.getByRole("button", { name: "Next", exact: true }).click();
    await expect(form.getByTestId("monitor-target-address")).toHaveText(
      "Checks dc01.corp.example.com:389.",
      { timeout: 60000 },
    );

    const ldapAnswer: Locator = form.getByRole("checkbox", {
      name: "Require an LDAP answer",
    });
    await expect(ldapAnswer).not.toBeChecked();
    await ldapAnswer.check();
    await expect(ldapAnswer).toBeChecked();
    await atRest(page);
    await screenshot(page, "create-monitor-ldap-answer");

    await page.setViewportSize({ width: 390, height: 844 });
    await expect(ldapAnswer).toBeInViewport();
    await expectNoSidewaysScroll(page);
    await atRest(page);
    // The host in a criteria's name breaks before it runs into the criteria's number.
    const [criteriaName, criteriaPosition] = (await boxesInOneFrame([
      form.getByText("Check if dc01.corp.example.com:389 is offline", {
        exact: true,
      }),
      form.getByTestId("monitor-criteria-position").first(),
    ])) as [FrameBox, FrameBox];
    expect(criteriaName.x + criteriaName.width).toBeLessThanOrEqual(
      criteriaPosition.x,
    );
    await screenshot(page, "create-monitor-ldap-answer-phone");
    await page.setViewportSize({ width: 1440, height: 1000 });

    await form.getByRole("button", { name: "Next", exact: true }).click();
    await page.getByRole("combobox", { name: /^Probes/ }).click();
    await page
      .getByRole("option", { name: "Frankfurt (eu-central-1)", exact: true })
      .click();
    await page.keyboard.press("Escape");
    await page.getByTestId("Create Monitor").click();
    await expect(page).toHaveURL(
      `/dashboard/${PROJECT_ID}/monitors/${CREATED_MONITOR_ID}`,
      { timeout: 30000 },
    );

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates).toHaveLength(1);
    expect(creates[0]!.data["monitorType"]).toBe("Port");
    expect(JSON.stringify(creates[0]!.data["monitorSteps"])).toContain(
      '"requireLdapAnswer":true',
    );
  });
});

/*
 * TEST MONITOR ON CREATE MONITOR'S CRITERIA STEP (#7985, #7074).
 *
 * Select Probe started empty, though the project had one probe or the form
 * had picked its probes, and the result said what the probe found and
 * nothing of what it meant. It starts on a probe the monitor is checked
 * from - the only one, asking nothing - and the result says first which
 * criteria the answer matched and what would follow: the status, the
 * incident or alert, who is told.
 *
 * The fixture's probe answers on the first read of the test row
 * (?monitorTest=), which the dialog polls every fifteen seconds.
 */
test.describe("Test Monitor on Create Monitor", () => {
  async function openCriteriaOf(
    page: Page,
    query: string,
    language: string = "en",
  ): Promise<Locator> {
    const form: Locator = await openCreate(
      page,
      `?monitorType=Website${query}`,
    );

    await addressInput(form).fill(STOREFRONT_URL);
    await form
      .getByPlaceholder(dashboardWord(language, "Monitor Name"), {
        exact: true,
      })
      .fill("Storefront");
    await form.getByTestId("form-next-button").click();
    await expect(form.getByTestId("monitor-target-address")).toBeVisible({
      timeout: 60000,
    });

    return form;
  }

  function verdict(page: Page): Locator {
    return page.getByTestId("monitor-test-verdict");
  }

  /*
   * Runs the test, and moves the page's clock past Test Monitor's poll -
   * fifteen seconds (MONITOR_TEST_POLL_INTERVAL_IN_MS) - rather than wait
   * it out: the probe's answer is read on the poll's first tick.
   */
  async function runTest(page: Page, buttonName: string): Promise<void> {
    await page
      .getByTestId("modal")
      .getByRole("button", { name: buttonName, exact: true })
      .click();
    await expect(page.getByTestId("modal")).toBeVisible();
    await page.clock.fastForward("00:16");
  }

  test("with one probe in all it runs there and asks nothing; the result says which criteria matched and what follows", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(150000);

    await openCriteriaOf(page, "&probes=self-hosted");

    await page.getByTestId("test-monitor-button").click();

    const dialog: Locator = page.getByTestId("modal");
    await expect(dialog).toBeVisible();
    await expect(dialog.getByTestId("test-monitor-only-probe")).toHaveText(
      "The check runs from Self-hosted probe.",
    );
    await expect(dialog.getByText("Select Probe")).toHaveCount(0);

    await runTest(page, "Run Test");

    await expect(verdict(page)).toBeVisible({ timeout: 60000 });
    await expect(verdict(page)).toHaveAttribute("data-matched", "true");
    await expect(verdict(page)).toContainText(
      "This result matches Check if Storefront is online.",
    );
    await expect(
      page.getByTestId("monitor-test-verdict-follows"),
    ).not.toBeEmpty();

    await atRest(page);
    await screenshot(page, "create-monitor-test-result");
  });

  test("starts on the probe the form picked", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(150000);

    const form: Locator = await openCriteriaOf(page, "");

    // Pick Frankfurt on Probes & Interval, then walk back to the criteria.
    await form.getByRole("button", { name: "Next", exact: true }).click();
    await page.getByRole("combobox", { name: /^Probes/ }).click();
    await page
      .getByRole("option", { name: "Frankfurt (eu-central-1)", exact: true })
      .click();
    await page.keyboard.press("Escape");
    await page
      .getByRole("navigation", { name: "Progress" })
      .getByRole("button", { name: "Criteria", exact: true })
      .click();
    await expect(form.getByTestId("monitor-target-address")).toBeVisible({
      timeout: 60000,
    });

    await page.getByTestId("test-monitor-button").click();

    const dialog: Locator = page.getByTestId("modal");
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText("Frankfurt (eu-central-1)");

    await runTest(page, "Run Test");
    await expect(verdict(page)).toBeVisible({ timeout: 60000 });

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates[0]!.modelName).toBe("MonitorTest");
    expect(JSON.stringify(creates[0]!.data["probeId"])).toContain(
      FRANKFURT_PROBE_ID,
    );
  });

  test("an answer that is down, in dark mode on a phone: the incident and who is told, inside the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(150000);
    await page.setViewportSize({ width: 390, height: 844 });

    await openCriteriaOf(
      page,
      "&probes=self-hosted&monitorTest=offline&theme=dark",
    );

    await page.getByTestId("test-monitor-button").click();
    await runTest(page, "Run Test");

    await expect(verdict(page)).toBeVisible({ timeout: 60000 });
    await expect(verdict(page)).toContainText(
      "This result matches Check if Storefront is offline.",
    );
    await expect(
      page.getByTestId("monitor-test-verdict-follows"),
    ).toContainText("Ana Lopez");

    const background: string = await verdict(page).evaluate(
      (element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      },
    );
    expect(background).not.toBe(WHITE_RGB);

    const box: { x: number; width: number } = await boxOf(verdict(page));
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(390);
    await expectNoSidewaysScroll(page);

    await atRest(page);
    await screenshot(page, "create-monitor-test-result-dark-phone");
  });

  test("in Persian: the result says it in Persian, right to left", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(150000);

    await openCriteriaOf(
      page,
      "&probes=self-hosted&monitorTest=offline&lang=fa",
      "fa",
    );

    await page.getByTestId("test-monitor-button").click();
    await runTest(page, dashboardWord("fa", "Run Test"));

    await expect(verdict(page)).toBeVisible({ timeout: 60000 });
    // Matched by what it does, whatever its name's language.
    await expect(verdict(page)).toHaveAttribute("data-matched", "true");
    await expect(
      page.getByTestId("monitor-test-verdict-follows"),
    ).toContainText("Ana Lopez");

    // The sentence's own words, around the criteria's name.
    const matches: string = dashboardWord(
      "fa",
      "This result matches {{criteria}}.",
    );
    const before: string = matches.split("{{criteria}}")[0]!.trim();
    expect(before).not.toBe("");
    await expect(verdict(page)).toContainText(before);
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");

    await atRest(page);
    await screenshot(page, "create-monitor-test-result-fa");
  });
});

test.describe("Create Monitor, start to finish", () => {
  test("a website monitor: folded default criteria, no early error, then Create Monitor", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);

    const form: Locator = await openCreate(page);

    await option(page, "Website").click();

    /*
     * Where it is comes right after the type, before the name (#7463): the
     * field says what to type, with an example in the box, and the fold
     * under it says what it is for.
     */
    const url: Locator = addressInput(form);
    await expect(url).toBeVisible();
    await expect(url).toHaveAttribute("placeholder", "https://example.com");
    await expect(
      form.getByText("The page to check, like https://example.com."),
    ).toBeVisible();
    await expect(
      form.getByText("Bypass caches on every check", { exact: true }),
    ).toBeVisible();
    await expect(form.getByText("URL placeholder help")).toHaveCount(0);
    const [urlBox, nameBox] = (await boxesInOneFrame([
      url,
      nameInput(form),
    ])) as [FrameBox, FrameBox];

    expect(urlBox.y).toBeLessThan(nameBox.y);

    // No error before anything is typed.
    await expect(form.getByText("Enter the address to check.")).toHaveCount(0);

    await screenshot(page, "create-monitor-what-to-monitor");

    // Next with no address: the step says what is missing, by the field.
    await form.getByRole("button", { name: "Next", exact: true }).click();
    const missing: Locator = form.getByText("Enter the address to check.");
    await expect(missing).toBeVisible();
    await expect(missing).toBeInViewport();

    // The name follows the address, until one of the person's own is written.
    await url.fill(STOREFRONT_URL);
    await expect(nameInput(form)).toHaveValue(
      "storefront.acme-commerce.example",
    );
    await nameInput(form).fill("Storefront checkout");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    // The criteria step: what it checks first, the criteria folded below.
    await expect(
      form
        .getByTestId("card-details-heading")
        .getByText("Criteria", { exact: true })
        .first(),
    ).toBeVisible({ timeout: 60000 });
    const headers: Locator = page.getByTestId("monitor-criteria-header");
    await expect(headers).toHaveCount(2, { timeout: 30000 });

    for (const toggle of await headers.locator("button[aria-expanded]").all()) {
      await expect(toggle).toHaveAttribute("aria-expanded", "false");
    }

    // Folded criteria are out of sight - and out of the keyboard's reach.
    const bodies: Locator = page.getByTestId("monitor-criteria-body");
    for (const body of await bodies.all()) {
      await expect(body).toBeHidden();
    }
    const focusable: boolean = await page
      .getByTestId("monitor-criteria-body")
      .first()
      .evaluate((body: Element): boolean => {
        const field: HTMLElement | null = body.querySelector("input");
        field?.focus();
        return Boolean(field) && document.activeElement === field;
      });
    expect(focusable).toBe(false);

    // ...and they do not stretch the page with blank space below the form.
    const blankBelow: number = await page.evaluate((): number => {
      const formElement: HTMLElement | null = document.getElementById(
        "create-monitor-form",
      );
      const bottom: number = formElement
        ? formElement.getBoundingClientRect().bottom + window.scrollY
        : 0;
      return document.documentElement.scrollHeight - bottom;
    });
    expect(blankBelow).toBeLessThan(300);

    // No error, and no second box for the address: it says what it checks.
    await expect(
      form.getByText("Monitor Destination is required."),
    ).toHaveCount(0);
    await expect(
      form.getByPlaceholder("https://example.com", { exact: true }),
    ).toHaveCount(0);
    await expect(form.getByTestId("monitor-target-address")).toContainText(
      `Checks ${STOREFRONT_URL}`,
    );

    await screenshot(page, "create-monitor-criteria");

    await form.getByRole("button", { name: "Next", exact: true }).click();

    // Probes & Interval: the default interval, and one probe picked.
    await expect(
      form.getByText("Every 5 Minutes", { exact: true }),
    ).toBeVisible({ timeout: 30000 });
    await expect(
      form.getByText(
        "How often to check. Every 5 minutes suits most monitors.",
      ),
    ).toBeVisible();
    await page.getByRole("combobox", { name: /^Probes/ }).click();
    await page
      .getByRole("option", { name: "Frankfurt (eu-central-1)", exact: true })
      .click();
    await page.keyboard.press("Escape");

    await page.getByTestId("Create Monitor").click();

    await expect(page).toHaveURL(
      `/dashboard/${PROJECT_ID}/monitors/${CREATED_MONITOR_ID}`,
      { timeout: 30000 },
    );
    await expect(page.getByTestId("stub-page")).toHaveAttribute(
      "data-page",
      "created-monitor",
    );

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates).toHaveLength(1);
    expect(creates[0]!.modelName).toBe("Monitor");
    expect(creates[0]!.data["monitorType"]).toBe("Website");
    expect(creates[0]!.data["name"]).toBe("Storefront checkout");
    expect(creates[0]!.data["monitoringInterval"]).toBe("*/5 * * * *");
    expect(JSON.stringify(creates[0]!.data["monitorSteps"])).toContain(
      "storefront.acme-commerce.example",
    );
    expect(creates[0]!.miscDataProps?.["probes"]).toEqual([FRANKFURT_PROBE_ID]);
  });

  test("a manual monitor: one step, Create Monitor right there, no interval", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    const form: Locator = await openCreate(page);

    await page.getByTestId("card-select-more").click();
    await option(page, "Manual").click();
    await nameInput(form).fill("Payment provider status");

    await expect(
      form.getByRole("button", { name: "Next", exact: true }),
    ).toHaveCount(0);

    await page.getByTestId("Create Monitor").click();

    await expect(page).toHaveURL(
      `/dashboard/${PROJECT_ID}/monitors/${CREATED_MONITOR_ID}`,
      { timeout: 30000 },
    );

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates).toHaveLength(1);
    expect(creates[0]!.data["monitorType"]).toBe("Manual");
    expect(creates[0]!.data["name"]).toBe("Payment provider status");
    expect(creates[0]!.data["monitoringInterval"]).toBeUndefined();
  });
});

/*
 * QUICK SETUP'S ALERT TEMPLATES, ON AN INFRASTRUCTURE MONITOR.
 *
 * Kubernetes (and nine other infrastructure types) start their criteria
 * step on Quick Setup: pick a template, and it fills in the metric, the
 * thresholds and the criteria. The list carried every template's whole
 * description - up to 509 characters of metric names and formulas,
 * seventeen cards one under the other. Now each template is one compact
 * row (name, severity, one line saying when it fires), two to a line on a
 * wide screen. Once one is picked the list folds into it, the way the type
 * picker on step one does: its row with Change, its full description
 * behind Show more, and its Time Range right under it - where the list's
 * seventeen rows used to put them a screen away from the row clicked.
 */
test.describe("Quick Setup's alert templates", () => {
  /*
   * Every template getAllKubernetesAlertTemplates() returns
   * (Common/Types/Monitor/KubernetesAlertTemplates): twenty-one since #5518
   * added node pressure, a StatefulSet's replica mismatch and a DaemonSet's
   * pods not ready, twenty-four since #9548 added the cost templates,
   * twenty-five since #9539 added PVC Almost Full, and twenty-six since
   * #9843 added Node Image Disk Almost Full. The spec cannot import the
   * list: it loads Common's TypeORM models, whose decorators Playwright's
   * transpiler does not run.
   */
  const KUBERNETES_TEMPLATE_COUNT: number = 26;
  const ETCD_DESCRIPTION_START: string =
    "Requires the agent's control-plane scrape";

  async function openKubernetesCriteria(
    page: Page,
    query: string = "",
  ): Promise<Locator> {
    const form: Locator = await openCreate(
      page,
      `?monitorType=Kubernetes${query ? `&${query}` : ""}`,
    );

    await nameInput(form).fill("Production cluster health");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    // A new monitor starts on the type's default alert, folded.
    await expect(page.getByTestId("alert-template-picked-name")).toHaveText(
      "Cluster Stopped Reporting",
      { timeout: 60000 },
    );

    return form;
  }

  // The list of templates, opened with Change from the default alert.
  async function openKubernetesQuickSetup(
    page: Page,
    query: string = "",
  ): Promise<Locator> {
    const form: Locator = await openKubernetesCriteria(page, query);

    await page.getByTestId("alert-template-change").click();

    const templates: Locator = page.getByRole("radiogroup", {
      name: "Alert templates",
    });
    await expect(templates).toBeVisible({ timeout: 60000 });

    return form;
  }

  test("a new monitor starts on Stopped Reporting under What to alert on, its criteria in, and More fields folded", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    await openKubernetesCriteria(page);

    const setup: Locator = page.getByTestId("infrastructure-monitor-setup");
    await expect(
      setup
        .getByTestId("infrastructure-monitor-alert-section")
        .getByText("What to alert on"),
    ).toBeVisible();
    await expect(page.getByTestId("alert-template-picked-summary")).toHaveText(
      "The cluster's agent sends no data for 10 minutes.",
    );

    /*
     * The rule the default made: Stopped Reporting's own, a count of the
     * cluster's heartbeat over ten minutes that fires when nothing arrives
     * (RecommendationCriteriaBuilder), not the new monitor's "is offline"
     * criteria it replaced - the picker and the rule say the same alert.
     */
    await expect(page.getByTestId("telemetry-rule-editor")).toBeVisible();
    await expect(page.getByTestId("telemetry-rule-sentence")).toContainText(
      "samples_received over the last 10 minutes",
    );
    await expect(
      page
        .getByTestId("telemetry-rule-incident")
        .getByPlaceholder("e.g., {{monitorName}} is down"),
    ).toHaveValue(
      "[K8s] Cluster Stopped Reporting - Production cluster health",
    );

    // A metric of your own, or a query, waits under More fields.
    const moreFields: Locator = setup.getByTestId("folded-section").filter({
      has: page.getByTestId("infrastructure-monitor-more-fields"),
    });
    await expect(moreFields).toHaveAttribute("data-collapsed", "true");
    await expect(
      page.getByTestId("infrastructure-monitor-more-fields"),
    ).toBeHidden();

    await moreFields.getByTestId("folded-section-header").click();
    await expect(moreFields).toHaveAttribute("data-collapsed", "false");
    await expect(
      page
        .getByTestId("infrastructure-monitor-more-fields")
        .getByText("Custom Metric", { exact: true }),
    ).toBeVisible();
    await expect(
      page
        .getByTestId("infrastructure-monitor-more-fields")
        .getByText("Advanced", { exact: true }),
    ).toBeVisible();

    await screenshot(page, "create-monitor-infrastructure-default-alert");
  });

  test("one row per template, two to a line, and no long description on the list", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    await openKubernetesQuickSetup(page);

    const rows: Locator = page
      .getByRole("radiogroup", { name: "Alert templates" })
      .getByRole("radio");
    await expect(rows).toHaveCount(KUBERNETES_TEMPLATE_COUNT);

    // Under the picker's headings, in its order: Cost last, since #9548.
    await expect(
      page.getByTestId("alert-template-picker").getByRole("heading"),
    ).toHaveText([
      "Availability",
      "Workload",
      "Node",
      "Control Plane",
      "Storage",
      "Scheduling",
      "Cost",
    ]);

    // Two to a line: the first two Workload templates share a top.
    const workloadRows: Locator = page
      .getByTestId("alert-template-group-Workload")
      .getByRole("radio");
    const [first, second] = (await boxesInOneFrame([
      workloadRows.nth(0),
      workloadRows.nth(1),
    ])) as [FrameBox, FrameBox];
    expect(Math.abs(first.y - second.y)).toBeLessThan(2);
    expect(second.x).toBeGreaterThan(first.x + first.width - 2);

    // Compact: a name line and a summary of one or two short lines.
    for (const row of await rows.all()) {
      expect((await boxOf(row)).height).toBeLessThan(90);
    }

    // Each says in one line when it fires; the formula stays off the list.
    await expect(
      page.getByTestId("alert-template-summary-k8s-high-cpu"),
    ).toHaveText("A node uses more than 90% of its allocatable CPU.");
    await expect(
      page.getByText(ETCD_DESCRIPTION_START, { exact: false }),
    ).toHaveCount(0);
    await expect(
      page.getByText("k8s.node.cpu.usage", { exact: false }),
    ).toHaveCount(0);

    // The default is the one picked, and the list's one tab stop.
    const stoppedReporting: Locator = page.getByTestId(
      "alert-template-k8s-cluster-stopped-reporting",
    );
    await expect(stoppedReporting).toHaveAttribute("aria-checked", "true");
    await expect(stoppedReporting).toHaveAttribute("tabindex", "0");
    await expect(
      page
        .getByRole("radiogroup", { name: "Alert templates" })
        .locator('[role="radio"][aria-checked="true"]'),
    ).toHaveCount(1);
    await expect(rows.nth(1)).toHaveAttribute("tabindex", "-1");

    await screenshot(page, "create-monitor-alert-templates");
  });

  test("a picked template folds the list: the template, Change, its Time Range, and the criteria it made, all in one screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(150000);

    const form: Locator = await openKubernetesQuickSetup(page);

    // The cluster the monitor watches.
    await form
      .locator(".ou-select__control", { hasText: "Select a cluster..." })
      .click();
    await page
      .locator(".ou-select__option", {
        hasText: "Production cluster (eu-west-1)",
      })
      .click();

    // A row well down the list.
    await page.getByTestId("alert-template-k8s-etcd-no-leader").click();

    // The list folded into the template.
    await expect(
      page.getByRole("radiogroup", { name: "Alert templates" }),
    ).toHaveCount(0);
    const picked: Locator = page.getByTestId("alert-template-picked");
    await expect(picked).toBeVisible();
    await expect(picked.getByTestId("alert-template-picked-name")).toHaveText(
      "etcd No Leader",
    );
    await expect(
      picked.getByTestId("alert-template-picked-summary"),
    ).toHaveText(
      "etcd has no leader. Needs control plane metrics, so not on EKS, GKE or AKS.",
    );
    await expect(page.getByTestId("alert-template-change")).toBeFocused();

    // Its full description is one press away, not on screen by default.
    await expect(page.getByText(ETCD_DESCRIPTION_START)).toHaveCount(0);
    await picked.getByRole("button", { name: "Show more" }).click();
    await expect(
      picked.getByTestId("alert-template-description"),
    ).toContainText(ETCD_DESCRIPTION_START);

    // Its Time Range right under it, and the criteria it made right after.
    const timeRange: Locator = page.getByTestId("alert-template-configuration");
    await expect(timeRange.getByText("Time Range")).toBeVisible();
    await expect(
      timeRange.getByText("How far back each check looks."),
    ).toBeVisible();
    const [pickedBox, timeRangeBox] = (await boxesInOneFrame([
      picked,
      timeRange,
    ])) as [FrameBox, FrameBox];
    expect(timeRangeBox.y - (pickedBox.y + pickedBox.height)).toBeLessThan(40);

    const ruleEditor: Locator = page.getByTestId("telemetry-rule-editor");
    await expect(ruleEditor).toBeVisible();
    await expect(page.getByTestId("telemetry-rule-sentence")).toContainText(
      "etcd_has_leader",
    );
    await expect(
      page
        .getByTestId("telemetry-rule-incident")
        .getByPlaceholder("e.g., {{monitorName}} is down"),
    ).toHaveValue(/etcd No Leader/);
    // Everything a pick changed fits one screen under the cluster picker.
    expect((await boxOf(ruleEditor)).y - pickedBox.y).toBeLessThan(600);

    await screenshot(page, "create-monitor-alert-template-picked");

    await page.getByTestId("Create Monitor").click();
    await expect(page).toHaveURL(
      `/dashboard/${PROJECT_ID}/monitors/${CREATED_MONITOR_ID}`,
      { timeout: 30000 },
    );

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates).toHaveLength(1);
    expect(creates[0]!.data["monitorType"]).toBe("Kubernetes");

    const steps: string = JSON.stringify(creates[0]!.data["monitorSteps"]);
    expect(steps).toContain("prod-eu-west-1");
    expect(steps).toContain("etcd No Leader");
  });

  test("Change opens the list again on the picked row; picking it again, or Escape, keeps the criteria as edited", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(150000);

    await openKubernetesQuickSetup(page);

    await page.getByTestId("alert-template-k8s-high-cpu").click();
    // Change what the template made: its incident's title in the rule editor (#11673).
    const incidentTitle: Locator = page
      .getByTestId("telemetry-rule-incident")
      .getByPlaceholder("e.g., {{monitorName}} is down");
    await expect(incidentTitle).toHaveValue(/High CPU/);
    await incidentTitle.fill("CPU is pegged on a node");

    await page.getByTestId("alert-template-change").click();

    // The list, on the picked row: checked, focused, scrolled to.
    const highCpu: Locator = page.getByTestId("alert-template-k8s-high-cpu");
    await expect(highCpu).toHaveAttribute("aria-checked", "true");
    await expect(highCpu).toBeFocused();
    await expect(highCpu).toBeInViewport();
    await expect(page.getByTestId("alert-template-configuration")).toHaveCount(
      0,
    );

    // The same template again: folded, and the template is not applied anew.
    await highCpu.click();
    await expect(page.getByTestId("alert-template-picked")).toHaveAttribute(
      "data-alert-template-id",
      "k8s-high-cpu",
    );
    await expect(incidentTitle).toHaveValue("CPU is pegged on a node");

    // Escape after Change keeps it too.
    await page.getByTestId("alert-template-change").click();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("alert-template-picked")).toHaveAttribute(
      "data-alert-template-id",
      "k8s-high-cpu",
    );
    await expect(page.getByTestId("alert-template-change")).toBeFocused();
    await expect(incidentTitle).toHaveValue("CPU is pegged on a node");

    // Another template is a new pick: folded into it, its rule in.
    await page.getByTestId("alert-template-change").click();
    await page.getByTestId("alert-template-k8s-node-not-ready").click();
    await expect(page.getByTestId("alert-template-picked-name")).toHaveText(
      "Node Not Ready",
    );
    await expect(incidentTitle).toHaveValue(/Node Not Ready/);
  });

  test("fits a phone: one row a line, and the folded template uses the screen's width", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);
    await page.setViewportSize({ width: 390, height: 844 });

    await openKubernetesQuickSetup(page);

    const rows: Locator = page
      .getByRole("radiogroup", { name: "Alert templates" })
      .getByRole("radio");
    // One a line: the second Workload template sits under the first.
    const workloadRows: Locator = page
      .getByTestId("alert-template-group-Workload")
      .getByRole("radio");
    const [first, second] = (await boxesInOneFrame([
      workloadRows.nth(0),
      workloadRows.nth(1),
    ])) as [FrameBox, FrameBox];
    expect(second.y).toBeGreaterThan(first.y);

    for (const row of await rows.all()) {
      const box: { x: number; width: number } = await boxOf(row);
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(390);
    }

    await rows.nth(2).click();

    const [picked, summaryLine, change, timeRange] = (await boxesInOneFrame([
      page.getByTestId("alert-template-picked"),
      page.getByTestId("alert-template-picked-summary"),
      page.getByTestId("alert-template-change"),
      page.getByTestId("alert-template-configuration"),
    ])) as [FrameBox, FrameBox, FrameBox, FrameBox];

    expect(picked.x + picked.width).toBeLessThanOrEqual(390);
    expect(timeRange.x + timeRange.width).toBeLessThanOrEqual(390);
    // On a phone Change goes under the words, which keep the frame's width.
    expect(change.y).toBeGreaterThan(picked.y + 40);
    expect(summaryLine.width).toBeGreaterThan(picked.width - 40);
    await expectNoSidewaysScroll(page, { tolerance: 1 });

    await screenshot(page, "create-monitor-alert-templates-phone");
  });

  test("dark mode: the rows, the folded template and its Change sit on dark surfaces", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    await openKubernetesQuickSetup(page, "theme=dark");

    const row: Locator = page.getByTestId("alert-template-k8s-high-cpu");
    expect(
      await row.evaluate((element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      }),
    ).not.toBe(WHITE_RGB);

    await row.click();

    for (const element of [
      page.getByTestId("alert-template-picked"),
      page.getByTestId("alert-template-change"),
    ]) {
      expect(
        await element.evaluate((node: Element): string => {
          return getComputedStyle(node).backgroundColor;
        }),
      ).not.toBe(WHITE_RGB);
    }

    // The name reads light on the dark frame.
    expect(
      await page
        .getByTestId("alert-template-picked-name")
        .evaluate((node: Element): string => {
          return getComputedStyle(node).color;
        }),
    ).not.toBe("rgb(17, 24, 39)");

    await screenshot(page, "create-monitor-alert-templates-dark");
  });
});

/*
 * PLAINER FIELDS ON THE CRITERIA STEP.
 *
 * The maintainer, on a switch whose help explained two modes: "Shouldnt this
 * be two buttons ... to make it easier for people to understand whats going
 * on", with the simpler mode the default, and shorter descriptions
 * everywhere. On Create Monitor:
 *
 *   - SQL Server's sign-in is an Authentication choice of two, Username and
 *     password first, each saying in one line what it means; Windows
 *     Integrated Authentication takes the username and password away (it was
 *     a switch, "Use Windows Integrated Authentication", whose help said the
 *     fields it left on screen were ignored);
 *   - a Synthetic monitor starts on Chromium at Desktop, and asks for at
 *     least one browser before it goes on (an empty list ran nothing, and
 *     never failed);
 *   - Retries on Failure says what it is in one line; its full rule, which
 *     ran to five lines under the field, waits in the (i) by its title.
 */
test.describe("Create Monitor's plainer fields", () => {
  async function goToProbesAndCreate(page: Page, form: Locator): Promise<void> {
    await form.getByRole("button", { name: "Next", exact: true }).click();

    const probes: Locator = page.getByRole("combobox", { name: /^Probes/ });
    await expect(probes).toBeVisible({ timeout: 30000 });
    await probes.click();
    await page
      .getByRole("option", { name: "Frankfurt (eu-central-1)", exact: true })
      .click();
    await page.keyboard.press("Escape");

    await page.getByTestId("Create Monitor").click();

    await expect(page).toHaveURL(
      `/dashboard/${PROJECT_ID}/monitors/${CREATED_MONITOR_ID}`,
      { timeout: 30000 },
    );
  }

  /*
   * The step list beside the form is as wide as its titles. Only a step not
   * reached yet kept its title on one line, so on the last step "Probes &
   * Interval" and "Monitor Info" - What to Monitor now (#7463) - wrapped and
   * the form beside them moved, and a two-step form wrapped it from the
   * start.
   */
  async function stepList(page: Page): Promise<{
    width: number;
    titleHeights: Array<number>;
  }> {
    const list: Locator = page.getByRole("navigation", { name: "Progress" });
    await expect(list).toBeVisible({ timeout: 30000 });

    const steps: Array<Locator> = await list.getByRole("listitem").all();
    const [listBox, ...stepBoxes] = await boxesInOneFrame([list, ...steps]);
    const titleHeights: Array<number> = stepBoxes.map(
      (stepBox: FrameBox): number => {
        return stepBox.height;
      },
    );

    return { width: listBox!.width, titleHeights: titleHeights };
  }

  test("the step list keeps every title on one line, and its width, on every step", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);

    /*
     * 1280px, a common laptop width: the list is squeezed by the form beside
     * it, and on the last step "Probes & Interval" wrapped.
     */
    await page.setViewportSize({ width: 1280, height: 1000 });

    const form: Locator = await openCreate(page, "?monitorType=Website");
    await addressInput(form).fill(STOREFRONT_URL);
    await nameInput(form).fill("Storefront");

    const onFirstStep: { width: number; titleHeights: Array<number> } =
      await stepList(page);

    await form.getByRole("button", { name: "Next", exact: true }).click();
    await expect(form.getByTestId("monitor-target-address")).toBeVisible({
      timeout: 60000,
    });

    const onCriteria: { width: number; titleHeights: Array<number> } =
      await stepList(page);
    expect(onCriteria.titleHeights).toHaveLength(3);

    await form.getByRole("button", { name: "Next", exact: true }).click();
    await expect(page.getByRole("combobox", { name: /^Probes/ })).toBeVisible({
      timeout: 30000,
    });

    const onLastStep: { width: number; titleHeights: Array<number> } =
      await stepList(page);

    // One line each (a two-line title is about 40px tall).
    for (const height of [
      ...onFirstStep.titleHeights,
      ...onCriteria.titleHeights,
      ...onLastStep.titleHeights,
    ]) {
      expect(height).toBeLessThan(28);
    }
    // The list, and so the form beside it, did not move.
    expect(Math.abs(onCriteria.width - onFirstStep.width)).toBeLessThan(1);
    expect(Math.abs(onLastStep.width - onCriteria.width)).toBeLessThan(1);
  });

  test("a two-step form keeps What to Monitor on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    const form: Locator = await openCreate(
      page,
      "?monitorType=Incoming%20Request",
    );
    await nameInput(form).fill("Nightly billing export");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    const list: { width: number; titleHeights: Array<number> } =
      await stepList(page);
    expect(list.titleHeights).toHaveLength(2);
    for (const height of list.titleHeights) {
      expect(height).toBeLessThan(28);
    }
  });

  test("SQL Server asks how to sign in: two plain choices, and Windows Integrated Authentication drops the username and password", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);

    const form: Locator = await openCreate(page, "?monitorType=SQL%20Query");

    await nameInput(form).fill("Orders database");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    const authentication: Locator = page.getByRole("radiogroup", {
      name: /^Authentication/,
    });

    // PostgreSQL first: nothing to choose, a username and a password.
    await expect(form.getByText("Database Type", { exact: true })).toBeVisible({
      timeout: 60000,
    });
    await expect(authentication).toHaveCount(0);

    /*
     * Host and Port share a line, their boxes level: neither has a line of
     * help (one under Host alone pushed its box below Port's), and the port
     * takes a quarter of the line.
     */
    const [hostBox, portBox] = (await boxesInOneFrame([
      form.getByPlaceholder("db.internal", { exact: true }),
      form.getByPlaceholder("5432", { exact: true }),
    ])) as [FrameBox, FrameBox];
    expect(Math.abs(hostBox.y - portBox.y)).toBeLessThan(1);
    expect(portBox.x).toBeGreaterThan(hostBox.x + hostBox.width);
    expect(portBox.width).toBeLessThan(hostBox.width / 2);

    const databaseType: Locator = form
      .locator("div")
      .filter({ has: page.getByText("Database Type", { exact: true }) })
      .filter({ has: page.getByRole("combobox") })
      .last();
    await databaseType.getByRole("combobox").click();
    await page
      .getByRole("option", { name: "Microsoft SQL Server", exact: true })
      .click();

    await expect(authentication).toBeVisible();

    const usernameAndPassword: Locator = authentication.getByRole("radio", {
      name: "Username and password",
      exact: true,
    });
    const windows: Locator = authentication.getByRole("radio", {
      name: "Windows Integrated Authentication",
      exact: true,
    });
    await expect(usernameAndPassword).toBeChecked();
    await expect(windows).not.toBeChecked();
    await expect(usernameAndPassword).toHaveAccessibleDescription(
      "Sign in with a SQL Server login.",
    );
    await expect(windows).toHaveAccessibleDescription(
      "Sign in as the account the probe runs as. No password needed.",
    );

    // Each option's line sits under its label, and its radio on the label's line.
    const [label, line, radio] = (await boxesInOneFrame([
      authentication.getByText("Windows Integrated Authentication", {
        exact: true,
      }),
      authentication.getByText(
        "Sign in as the account the probe runs as. No password needed.",
        { exact: true },
      ),
      windows,
    ])) as [FrameBox, FrameBox, FrameBox];
    expect(line.y).toBeGreaterThan(label.y);
    expect(Math.abs(line.x - label.x)).toBeLessThan(2);
    expect(
      Math.abs(radio.y + radio.height / 2 - (label.y + label.height / 2)),
    ).toBeLessThan(4);
    expect(radio.x + radio.width).toBeLessThan(label.x);

    const username: Locator = form.getByPlaceholder("readonly_user", {
      exact: true,
    });
    const password: Locator = form.getByPlaceholder(
      "{{monitorSecrets.dbPassword}}",
      { exact: true },
    );
    await expect(username).toBeVisible();
    await expect(password).toBeVisible();

    await windows.check();

    await expect(windows).toBeChecked();
    await expect(usernameAndPassword).not.toBeChecked();
    await expect(username).toHaveCount(0);
    await expect(password).toHaveCount(0);

    await screenshot(page, "create-monitor-sql-server-authentication");

    await form
      .getByPlaceholder("db.internal", { exact: true })
      .fill("sql.acme-commerce.internal");
    await form.getByPlaceholder("orders", { exact: true }).fill("orders");
    await form
      .getByPlaceholder(
        "SELECT COUNT(*) FROM orders WHERE status = 'CANCELLED'",
        { exact: true },
      )
      .fill("SELECT COUNT(*) FROM orders");

    await goToProbesAndCreate(page, form);

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates).toHaveLength(1);
    expect(creates[0]!.data["monitorType"]).toBe("SQL Query");
    const steps: string = JSON.stringify(creates[0]!.data["monitorSteps"]);
    expect(steps).toContain('"databaseType":"Microsoft SQL Server"');
    expect(steps).toContain('"useWindowsIntegratedAuthentication":true');
  });

  test("a synthetic monitor starts on Chromium at Desktop, and asks for a browser before it goes on", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(180000);

    const form: Locator = await openCreate(
      page,
      "?monitorType=Synthetic%20Monitor",
    );

    await nameInput(form).fill("Checkout journey");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    const chromium: Locator = form.getByRole("checkbox", {
      name: "Chromium",
      exact: true,
    });
    await expect(chromium).toBeVisible({ timeout: 60000 });
    await expect(chromium).toBeChecked();
    await expect(
      form.getByRole("checkbox", { name: "Firefox", exact: true }),
    ).not.toBeChecked();
    await expect(
      form.getByRole("checkbox", { name: "Desktop", exact: true }),
    ).toBeChecked();
    for (const size of ["Mobile", "Tablet"]) {
      await expect(
        form.getByRole("checkbox", { name: size, exact: true }),
      ).not.toBeChecked();
    }
    await expect(
      form.getByText("The browsers to run the script in.", { exact: true }),
    ).toBeVisible();

    await screenshot(page, "create-monitor-synthetic-defaults");

    await form
      .getByTestId("code-editor-input")
      .fill(
        "await page.goto('https://storefront.acme-commerce.example');\nreturn { data: {} };",
      );

    // No browser: the step says so, by Next, and goes nowhere.
    await chromium.uncheck();
    await form.getByRole("button", { name: "Next", exact: true }).click();
    const noBrowser: Locator = form.getByText(
      "Pick at least one browser to run the script in.",
    );
    await expect(noBrowser).toBeVisible();
    await expect(noBrowser).toBeInViewport();
    await expect(page.getByRole("combobox", { name: /^Probes/ })).toHaveCount(
      0,
    );

    await chromium.check();
    await goToProbesAndCreate(page, form);

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates).toHaveLength(1);
    const steps: string = JSON.stringify(creates[0]!.data["monitorSteps"]);
    expect(steps).toContain('"browserTypes":["Chromium"]');
    expect(steps).toContain('"screenSizeTypes":["Desktop"]');
  });

  test("Retries on Failure says what it is in one line, and its rule waits in the (i), inside the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    const form: Locator = await openCreate(page, "?monitorType=Website");

    await addressInput(form).fill(STOREFRONT_URL);
    await nameInput(form).fill("Storefront");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    const moreFields: Locator = page.getByTestId("monitor-step-more-fields");
    await expect(moreFields).toBeVisible({ timeout: 60000 });
    await moreFields.getByTestId("folded-section-header").click();

    await expect(
      moreFields.getByText(
        "How many times to try again before the check fails. Up to 3.",
        { exact: true },
      ),
    ).toBeVisible();
    await expect(
      moreFields.getByText(
        "How long to wait for each attempt, up to 60 seconds.",
        { exact: true },
      ),
    ).toBeVisible();
    // The rule is not under the field any more.
    await expect(moreFields.getByText(/0 means one attempt/)).toHaveCount(0);

    const about: Locator = moreFields.getByRole("button", {
      name: "About Retries on Failure",
      exact: true,
    });
    await about.focus();

    const tooltip: Locator = page.getByRole("tooltip");
    await expect(tooltip).toBeVisible();
    await expect(tooltip).toContainText(
      "How many times to retry after a failed attempt: 0 means one attempt, 2 means up to 3.",
    );
    await expect(tooltip).toContainText(
      "Invalid or blocked targets, oversized responses, and too many redirects are not retried.",
    );

    // The long rule wraps inside the window instead of running off it.
    const box: { x: number; width: number } = await boxOf(tooltip);
    const viewport: { width: number; height: number } | null =
      page.viewportSize();
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(viewport!.width);
    expect(box.width).toBeLessThan(600);

    await screenshot(page, "create-monitor-retries-tooltip");
  });

  /*
   * "Can we make this more subtle, this needs to be done across the
   * project for more fields. Takes up too much real estate right now." -
   * the maintainer, on the More fields card. The monitor form draws its own
   * More fields (a fold titled More fields, not a field of a form's list),
   * and it is the same quiet line as every form's.
   */
  test("the request settings' More fields is the same quiet line as every form's", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    const form: Locator = await openCreate(page, "?monitorType=Website");

    await addressInput(form).fill(STOREFRONT_URL);
    await nameInput(form).fill("Storefront");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    const moreFields: Locator = page.getByTestId("monitor-step-more-fields");
    await expect(moreFields).toBeVisible({ timeout: 60000 });
    await expect(moreFields).toHaveAttribute("data-variant", "line");

    /*
     * In the Monitor Target card, under what it checks - the URL asked
     * with the type (#7463): no card of its own any more, so drawn after
     * the card it would open its fields loose between two cards.
     */
    // The card nearest the title: the page's own card holds this one too.
    const target: Locator = page
      .getByText("Monitor Target", { exact: true })
      .locator("xpath=ancestor::*[@data-testid='card'][1]");
    await expect(target).toHaveCount(1);
    await expect(target.getByTestId("monitor-step-more-fields")).toHaveCount(1);
    await expect(target.getByTestId("monitor-target-address")).toContainText(
      `Checks ${STOREFRONT_URL}`,
    );

    const [url, line] = await boxesInOneFrame([
      target.getByTestId("monitor-target-address"),
      moreFields,
    ]);
    expect(line!.y).toBeGreaterThan(url!.y);

    const header: Locator = moreFields.getByTestId("folded-section-header");
    await expect(header).toHaveAttribute("aria-expanded", "false");
    await expect(header).toHaveAccessibleName("More fields");
    // What it holds, after its title.
    await expect(header).toContainText(/^More fields\s*·\s*\S/);

    // A line or two of text, never the card it was; no frame, no tile.
    const folded: { height: number } | null = await moreFields.boundingBox();
    expect(folded!.height).toBeLessThanOrEqual(56);

    const frame: () => Promise<string> = async (): Promise<string> => {
      return await moreFields.evaluate((element: Element) => {
        return getComputedStyle(element).borderTopWidth;
      });
    };

    expect(await frame()).toBe("0px");
    await expect(moreFields.getByTestId("folded-section-icon")).toHaveCount(0);

    await header.click();
    await expect(header).toHaveAttribute("aria-expanded", "true");
    await expect(
      moreFields.getByText(
        "How many times to try again before the check fails. Up to 3.",
        { exact: true },
      ),
    ).toBeVisible();
    // Open, still no box: its fields follow the line.
    expect(await frame()).toBe("0px");

    await screenshot(page, "create-monitor-more-fields-line");
  });
});

/*
 * PROBES' DEFINITION OPENS FROM THE WORD, AND ONLY FROM THE WORD (#7543).
 *
 * "Probes" is a defined term: the field's title is a button that opens what
 * the word means. A dropdown's title has no control to point at (no `for`),
 * and a <label> with no `for` takes the first button inside it, the word's,
 * for the control it labels: the browser handed that button a click on
 * any of the label's own words or space. The title's row spans the
 * field's width, so most of it was empty space that opened the definition.
 * Such a title is no longer a <label> (Forms/Fields/FieldLabel); the names
 * b762ca7f750 gave the dropdown and the word hold.
 */
test.describe("Create Monitor's Probes definition", () => {
  /*
   * The product reads the glossary from its own host (DOCS_URL); the
   * fixture is served from another, and its page allows reads from itself
   * alone (connect-src 'self'): the browser sets that aside here, and the
   * route below answers the read.
   */
  test.use({ bypassCSP: true });

  const PROBE_DEFINITION: string =
    "A machine that runs monitors' checks on a schedule: it requests a page, calls an API or pings a host.";

  // Waits for what a click started: Tippy draws a definition in a frame.
  async function nextFrames(page: Page): Promise<void> {
    await page.evaluate(async (): Promise<void> => {
      for (let frame: number = 0; frame < 2; frame++) {
        await new Promise<void>((resolve: () => void) => {
          requestAnimationFrame(() => {
            resolve();
          });
        });
      }
    });
  }

  test("a click on the empty end of its title's row leaves the definition closed; a press on the word opens it, and the dropdown is still named Probes alone", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.route(
      /\/docs\/glossary\/en\.json$/,
      async (route: PlaywrightRoute) => {
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          headers: { "Access-Control-Allow-Origin": "*" },
          body: JSON.stringify({
            lang: "en",
            entries: [
              { id: "probe", term: "Probe", definition: PROBE_DEFINITION },
            ],
          }),
        });
      },
    );

    const form: Locator = await openCreate(page, "?monitorType=Website");
    await addressInput(form).fill(STOREFRONT_URL);
    await nameInput(form).fill("Storefront");
    await form.getByRole("button", { name: "Next", exact: true }).click();
    await expect(form.getByTestId("monitor-target-address")).toBeVisible({
      timeout: 60000,
    });
    await form.getByRole("button", { name: "Next", exact: true }).click();

    const probes: Locator = page.getByRole("combobox", { name: /^Probes/ });
    await expect(probes).toBeVisible({ timeout: 30000 });

    // The title's row, which names the dropdown, and the word in it.
    const rowId: string | null = await probes.getAttribute("aria-labelledby");
    expect(rowId).toBeTruthy();
    const row: Locator = page.locator(`[id="${rowId}"]`);
    const word: Locator = row.getByTestId("defined-term");

    // The names b762ca7f750 holds: the dropdown's, and the word's own.
    await expect(probes).toHaveAccessibleName("Probes");
    await expect(word).toHaveAccessibleName("Probes");

    const definition: Locator = page.getByRole("dialog", { name: "Probes" });

    // The empty end of the row, well past the word: the row itself is there.
    const [rowBox, wordBox] = (await boxesInOneFrame([row, word])) as [
      FrameBox,
      FrameBox,
    ];
    const end: { x: number; y: number } = {
      x: rowBox.x + rowBox.width - 8,
      y: rowBox.y + rowBox.height / 2,
    };
    expect(end.x).toBeGreaterThan(wordBox.x + wordBox.width + 100);
    expect(
      await page.evaluate((point: { x: number; y: number }): string | null => {
        return document.elementFromPoint(point.x, point.y)?.id || null;
      }, end),
    ).toBe(rowId);
    // Under an arrow, as every title's row is: a label's.
    expect(
      await row.evaluate((element: Element): string => {
        return getComputedStyle(element).cursor;
      }),
    ).toBe("default");

    await page.mouse.click(end.x, end.y);
    await nextFrames(page);

    await expect(definition).toBeHidden();
    await expect(word).toHaveAttribute("aria-expanded", "false");

    // A press on the word opens it, and keeps it once the pointer moves away.
    await word.click();
    await expect(definition).toBeVisible();
    await expect(definition.getByTestId("defined-term-definition")).toHaveText(
      PROBE_DEFINITION,
    );
    await page.mouse.move(0, 0);
    await nextFrames(page);
    await expect(definition).toBeVisible();
    await expect(word).toHaveAttribute("aria-expanded", "true");

    /*
     * While it shows, the dropdown is still named Probes alone (#7561). The
     * row names the dropdown with every word inside it, and the definition
     * was drawn in it: "Probes Probe A machine that runs ... Read more". It
     * is drawn right after the row now.
     */
    await expect(
      page.getByRole("combobox", { name: "Probes", exact: true }),
    ).toBeVisible();
    await expect(probes).toHaveAccessibleName("Probes");

    // It still shows by the word: just above or below it, and over it.
    const [definitionBox, wordNow] = (await boxesInOneFrame([
      definition,
      word,
    ])) as [FrameBox, FrameBox];
    expect(
      Math.min(
        Math.abs(wordNow.y - (definitionBox.y + definitionBox.height)),
        Math.abs(definitionBox.y - (wordNow.y + wordNow.height)),
      ),
    ).toBeLessThan(24);
    expect(definitionBox.x).toBeLessThan(wordNow.x + wordNow.width);
    expect(definitionBox.x + definitionBox.width).toBeGreaterThan(wordNow.x);

    // The keyboard still goes from the word to Read more, and back.
    await word.focus();
    await page.keyboard.press("Tab");
    await expect(
      definition.getByTestId("defined-term-read-more"),
    ).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(word).toBeFocused();
    await expect(definition).toBeVisible();
  });
});

/*
 * THE CRITERIA CARD'S HEADING, WITH ITS WORD'S DEFINITION OPEN (#7594).
 *
 * The Criteria card's title is a defined term. Its definition - a dialog
 * named by its word - was drawn inside the card's heading, beside the word,
 * and a heading is named by the words inside it: while it showed, Chromium
 * named the heading "Criteria Criteria", and a screen reader's list of
 * headings read it so. It is drawn on the page's body now, as every
 * tooltip is (Tooltip/TooltipLayer, #9863): the heading holds its title
 * alone, the definition still shows by the word, and Tab goes from the word
 * to Read more, then on from the word to the card's Learn more
 * (keepTabOrder).
 */
test.describe("Create Monitor's Criteria definition", () => {
  // The glossary is read from the product's host, as for Probes above.
  test.use({ bypassCSP: true });

  const CRITERIA_DEFINITION: string =
    "A monitor's rules: what each check result means, and what to do then.";

  test("while it shows, the card's heading holds its title alone; it shows by the word, and Tab goes from Read more to Learn more", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.route(
      /\/docs\/glossary\/en\.json$/,
      async (route: PlaywrightRoute) => {
        await route.fulfill({
          status: 200,
          contentType: "application/json",
          headers: { "Access-Control-Allow-Origin": "*" },
          body: JSON.stringify({
            lang: "en",
            entries: [
              {
                id: "criteria",
                term: "Criteria",
                definition: CRITERIA_DEFINITION,
              },
            ],
          }),
        });
      },
    );

    const form: Locator = await openCreate(page, "?monitorType=Website");
    await addressInput(form).fill(STOREFRONT_URL);
    await nameInput(form).fill("Storefront");
    await form.getByRole("button", { name: "Next", exact: true }).click();

    // The Criteria card's heading, and the word in it.
    const heading: Locator = form
      .getByTestId("card-details-heading")
      .filter({ has: page.locator("[data-glossary-term='criteria']") });
    await expect(heading).toBeVisible({ timeout: 60000 });
    await expect(heading).toHaveText("Criteria");
    const word: Locator = heading.getByTestId("defined-term");

    await word.click();
    const definition: Locator = page.getByRole("dialog", { name: "Criteria" });
    await expect(definition.getByTestId("defined-term-definition")).toHaveText(
      CRITERIA_DEFINITION,
    );

    // The heading holds its title alone: the definition is not in it.
    await expect(heading).toHaveText("Criteria");
    await expect(heading.getByRole("dialog")).toHaveCount(0);

    // It still shows by the word: just above or below it, and over it.
    const [definitionBox, wordBox] = (await boxesInOneFrame([
      definition,
      word,
    ])) as [FrameBox, FrameBox];
    expect(
      Math.min(
        Math.abs(wordBox.y - (definitionBox.y + definitionBox.height)),
        Math.abs(definitionBox.y - (wordBox.y + wordBox.height)),
      ),
    ).toBeLessThan(24);
    expect(definitionBox.x).toBeLessThan(wordBox.x + wordBox.width);
    expect(definitionBox.x + definitionBox.width).toBeGreaterThan(wordBox.x);

    // The keyboard goes from the word to Read more, then on past the heading.
    await word.focus();
    await page.keyboard.press("Tab");
    await expect(
      definition.getByTestId("defined-term-read-more"),
    ).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(page.getByTestId("monitor-criteria-learn-more")).toBeFocused();
  });
});

/*
 * THE PLAN'S LIMIT ON ACTIVE MONITORS, ON CREATE MONITOR.
 *
 * The support report: a project bought from a reseller with a plan of 500
 * active monitors had 2,881. The server now refuses every new active
 * monitor at the limit (Common/Server/Utils/Billing/ActiveMonitorLimit);
 * the page says so above the form before anything is filled in
 * (Components/Monitor/ActiveMonitorLimitNotice), from
 * GET /monitor/active-monitor-limit (?monitorLimit= in the fixture), on a
 * billed install (?billing=true): a self-hosted one has no plans and asks
 * nothing. The form stays: a Manual monitor never counts, and one can still
 * be made from it. On the Free plan (?plan=free) the notice comes first,
 * above the pricing card, which fills a phone's screen.
 */
test.describe("Create Monitor at the plan's monitor limit", () => {
  function notice(page: Page): Locator {
    return page.getByTestId("active-monitor-limit-notice");
  }

  async function limitRequests(page: Page): Promise<number> {
    return page.evaluate((): number => {
      const state:
        | { apiRequests?: Array<{ method: string; url: string }> }
        | undefined = (
        window as unknown as {
          __monitorOverviewFixture?: {
            apiRequests?: Array<{ method: string; url: string }>;
          };
        }
      ).__monitorOverviewFixture;

      return (state?.apiRequests || []).filter(
        (request: { method: string; url: string }): boolean => {
          return (
            request.method === "GET" &&
            new URL(request.url).pathname ===
              "/api/monitor/active-monitor-limit"
          );
        },
      ).length;
    });
  }

  test("a project with no limit sees nothing above the form, and asks once", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?billing=true");

    await expect
      .poll(() => {
        return limitRequests(page);
      })
      .toBe(1);
    await expect(notice(page)).toHaveCount(0);
  });

  test("a self-hosted install has no plans: nothing is asked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?monitorLimit=over");

    await expect(option(page, "Website")).toBeVisible();
    expect(await limitRequests(page)).toBe(0);
    await expect(notice(page)).toHaveCount(0);
  });

  test("under the limit, nothing", async ({ page }: { page: Page }) => {
    await openCreate(page, "?billing=true&monitorLimit=under");

    await expect
      .poll(() => {
        return limitRequests(page);
      })
      .toBe(1);
    await expect(notice(page)).toHaveCount(0);
  });

  test("at a plan's own limit: above the form, which limit, how many, what to do and what counts, with the plan a click away", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(
      page,
      "?billing=true&monitorLimit=at",
    );

    await expect(notice(page)).toBeVisible();
    await expect(notice(page)).toContainText(
      "You've reached your plan's monitor limit",
    );
    await expect(notice(page)).toContainText(
      "Your plan includes 500 active monitors, and this project has 500.",
    );
    await expect(notice(page)).toContainText(
      "To add more, delete monitors you no longer need or change your plan.",
    );
    await expect(notice(page)).toContainText(
      "Manual monitors don't count towards the limit, so you can still add them. Monitors that are turned off or archived do count.",
    );
    await expect(notice(page)).not.toContainText("keep running");

    const viewPlan: Locator = notice(page).getByRole("link", {
      name: "View plan",
    });
    await expect(viewPlan).toHaveAttribute(
      "href",
      `/dashboard/${PROJECT_ID}/settings/billing`,
    );

    // Above the form, which stays: a Manual monitor never counts.
    const [noticeBox, formBox] = (await boxesInOneFrame([
      notice(page),
      form,
    ])) as [FrameBox, FrameBox];
    expect(noticeBox.y + noticeBox.height).toBeLessThanOrEqual(formBox.y);
    await expect(option(page, "Website")).toBeVisible();

    await screenshot(page, "create-monitor-limit-at");
  });

  // The support report's project: 2,881 active monitors on a plan of 500.
  test("past a plan's own limit: its monitors keep running, and when it can add again", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?billing=true&monitorLimit=over");

    await expect(notice(page)).toContainText(
      "You're over your plan's monitor limit",
    );
    await expect(notice(page)).toContainText(
      "Your plan includes 500 active monitors, and this project has 2,881.",
    );
    await expect(notice(page)).toContainText(
      "All of them keep running, but no more can be added until the project has fewer than 500.",
    );

    await screenshot(page, "create-monitor-limit-over");
  });

  test("at the Free plan's limit: first on the page, above the pricing card, and upgrade", async ({
    page,
  }: {
    page: Page;
  }) => {
    const form: Locator = await openCreate(
      page,
      "?billing=true&plan=free&monitorLimit=free-at",
    );

    await expect(notice(page)).toContainText(
      "You've reached the Free plan's monitor limit",
    );
    // Each active monitor on the Free plan is paid as you go: it allows them.
    await expect(notice(page)).toContainText(
      "The Free plan allows up to 10 active monitors, and this project has 10.",
    );
    await expect(notice(page)).toContainText("Upgrade your plan to add more.");
    await expect(
      notice(page).getByRole("link", { name: "View plans" }),
    ).toHaveAttribute("href", `/dashboard/${PROJECT_ID}/settings/billing`);

    // The notice, then the Free plan's pricing card, then the form.
    const pricing: Locator = page.getByTestId("monitor-pay-as-you-go-card");
    await expect(pricing).toBeVisible();
    const [noticeBox, pricingBox, formBox] = (await boxesInOneFrame([
      notice(page),
      pricing,
      form,
    ])) as [FrameBox, FrameBox, FrameBox];
    expect(noticeBox.y + noticeBox.height).toBeLessThanOrEqual(pricingBox.y);
    expect(pricingBox.y + pricingBox.height).toBeLessThanOrEqual(formBox.y);

    await screenshot(page, "create-monitor-limit-free");
  });

  test("on a phone, on the Free plan, the notice is on the first screen, not under the prices", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openCreate(page, "?billing=true&plan=free&monitorLimit=free-at");

    await expect(notice(page)).toBeVisible();
    await expect(page.getByTestId("monitor-pay-as-you-go-card")).toBeVisible();

    await page.evaluate((): void => {
      window.scrollTo(0, 0);
    });

    const box: { y: number; height: number } = await boxOf(notice(page));
    expect(box.y + box.height).toBeLessThanOrEqual(844);
  });

  test("at the limit, a Manual monitor - which never counts - is still made from the same form", async ({
    page,
  }: {
    page: Page;
  }) => {
    test.setTimeout(120000);

    const form: Locator = await openCreate(
      page,
      "?billing=true&monitorLimit=at",
    );

    await expect(notice(page)).toContainText("so you can still add them");

    await page.getByTestId("card-select-more").click();
    await option(page, "Manual").click();
    await nameInput(form).fill("Payment provider status");
    await page.getByTestId("Create Monitor").click();

    await expect(page).toHaveURL(
      `/dashboard/${PROJECT_ID}/monitors/${CREATED_MONITOR_ID}`,
      { timeout: 30000 },
    );

    const creates: Array<RecordedCreate> = await createsRecorded(page);
    expect(creates).toHaveLength(1);
    expect(creates[0]!.data["monitorType"]).toBe("Manual");
  });

  test("a limit that cannot be read draws nothing, and the form works", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?billing=true&monitorLimit=fail");

    await expect
      .poll(() => {
        return limitRequests(page);
      })
      .toBe(1);
    await expect(notice(page)).toHaveCount(0);
    await expect(option(page, "Website")).toBeVisible();
  });

  test("fits a phone: the notice wraps inside the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openCreate(page, "?billing=true&monitorLimit=over");

    await expect(notice(page)).toBeVisible();

    await expectNoSidewaysScroll(page);

    const box: { x: number; width: number } = await boxOf(notice(page));
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(390);

    await screenshot(page, "create-monitor-limit-phone");
  });

  test("dark mode: the notice sits on a dark surface", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCreate(page, "?theme=dark&billing=true&monitorLimit=over");

    await expect(notice(page)).toBeVisible();

    const background: string = await notice(page).evaluate(
      (element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      },
    );
    expect(background).not.toBe(WHITE_RGB);

    await screenshot(page, "create-monitor-limit-dark");
  });
});

/*
 * The fixture loads its locales as the Dashboard does (#8366). It imported
 * German and Persian whole, 15 MB of JSON in every page's scripts, parsed on
 * every page load of every test. English is in the bundle now, and each
 * other language a chunk of its own, loaded only by a page drawn in it
 * (SuiteHelpers/FixtureLocales.js), built as the Dashboard ships it
 * (SuiteHelpers/FixtureLocalesBuild.js).
 */
test.describe("the page's language, loaded as the Dashboard loads it", () => {
  for (const language of ["en", "de", "fa"]) {
    test(`a page in ${language} loads its own locale and no other, in its words`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.clock.setFixedTime(NOW);
      await expectPageLoadsOnlyItsLanguage(
        page,
        {
          address: (code: string): string => {
            return code === "en" ? CREATE_PATH : `${CREATE_PATH}?lang=${code}`;
          },
          ready: (shown: Page, code: string): Locator => {
            return shown.getByTestId("card-select-more-title").filter({
              hasText: dashboardWord(code, "More monitor types"),
            });
          },
        },
        language,
      );
    });
  }
});
