import {
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
} from "@playwright/test";
import fs from "fs/promises";
import path from "path";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * "Too long description, have this in a tooltip or something."
 *
 * The Traces explorer's Span Type drew three sentences - "Entry spans: where
 * a request or message enters a service. Root spans: where a trace starts.
 * All spans: every operation, including database calls and internal
 * steps." - as a paragraph between its title and its three options, which
 * pushed them, and every facet below, down the sidebar.
 *
 * The production explorer runs on the offline fixture (Fixture/Fixture.js).
 * The title is followed by the options alone. An (i) right after the title
 * says what each option is - on hover, keyboard focus or a tap that keeps
 * it - in a box that opens to the right of the title, in both themes; each
 * option says its own on hover and keyboard focus; and a click anywhere on
 * the header's row but the (i) still folds the section, the chevron too.
 *
 * Escape puts either away however it came up - pointed at, reached with
 * Tab, tapped - with the pointer and the focus left where they were, and
 * nothing else answers that Escape (WCAG 1.4.13).
 */

const PORT: string = process.env["CHART_TIME_ZOOM_FIXTURE_PORT"] || "4233";
const PROJECT_ID: string = "10000000-0000-4000-8000-000000000001";
const NOW: Date = new Date("2026-09-21T12:00:00.000Z");
const TRACES_PATH: string = `/dashboard/${PROJECT_ID}/traces`;

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/chart-time-zoom-ui",
);

// Each option's name, and what it is.
const CHOICES: Array<[string, string]> = [
  ["Entry spans", "Where a request or message enters a service."],
  ["Root spans", "Where a trace starts."],
  [
    "All spans",
    "Every operation, including database calls and internal steps.",
  ],
];

interface SpecWindow {
  __chartTimeZoomFixture: {
    unhandled: Array<Record<string, unknown>>;
  };
}

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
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
    await route.abort();
  });

  // The fixture's moment, and a clock that keeps ticking from it.
  await page.clock.install({ time: NOW });
});

test.afterEach(async ({ page }: { page: Page }) => {
  expect(pageErrors.get(page) || [], "uncaught page errors").toEqual([]);
  expect(
    await page
      .evaluate((): Array<Record<string, unknown>> => {
        const state: SpecWindow["__chartTimeZoomFixture"] | undefined = (
          window as unknown as Partial<SpecWindow>
        ).__chartTimeZoomFixture;
        return state
          ? (JSON.parse(JSON.stringify(state.unhandled)) as Array<
              Record<string, unknown>
            >)
          : [];
      })
      .catch((): Array<Record<string, unknown>> => {
        return [];
      }),
    "requests the fixture does not model",
  ).toEqual([]);
});

async function open(
  page: Page,
  options: { width: number; theme?: "dark" },
): Promise<void> {
  await page.setViewportSize({ width: options.width, height: 1000 });
  await page.goto(
    `${TRACES_PATH}${options.theme === "dark" ? "?theme=dark" : ""}`,
  );
  // The first load parses a large bundle.
  await expect(page.getByTestId("synthetic-banner")).toBeVisible({
    timeout: 60000,
  });

  // Below md the sidebar is folded behind the Filters toggle.
  const toggle: Locator = page.getByTestId("telemetry-viewer-filters-toggle");
  if (await toggle.isVisible()) {
    await toggle.click();
  }

  await expect(
    page.getByRole("radio", { name: "Entry spans", exact: true }),
  ).toBeVisible({ timeout: 30000 });

  // The Span Type in the middle of the screen, with room on every side.
  await spanTypeSection(page).evaluate((element: Element): void => {
    element.scrollIntoView({ block: "center" });
  });
}

/*
 * The button that folds the Span Type section. Its title is the Glossary's
 * Span, a button of its own beside it (#9133), so the title names it.
 */
function spanTypeHeader(page: Page): Locator {
  return page.locator("button[aria-expanded][aria-label='Span Type']").first();
}

// The Span Type's title: the defined word beside the fold button.
function spanTypeTitle(page: Page): Locator {
  return spanTypeSection(page).getByTestId("facet-section-defined-title");
}

// The Span Type section: the header's row's parent.
function spanTypeSection(page: Page): Locator {
  return spanTypeHeader(page).locator("xpath=../..");
}

/*
 * From the fold button, Tab reaches the title first - the Glossary's Span, a
 * word with its definition (#9133) - then its definition's Read more, and
 * then the (i). Tab past Read more puts the definition away.
 */
async function tabPastTheTitle(page: Page): Promise<void> {
  await page.keyboard.press("Tab");
  await expect(spanTypeTitle(page).getByTestId("defined-term")).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(page.getByTestId("defined-term-read-more")).toBeFocused();
  await page.keyboard.press("Tab");
}

function helpButton(page: Page): Locator {
  return page.getByRole("button", { name: "About Span Type", exact: true });
}

// One of the Span Type's options, by its name.
function spanTypeOption(page: Page, name: string): Locator {
  return spanTypeSection(page).getByRole("radio", { name: name, exact: true });
}

// A Tippy box on the page, by what it says.
function tooltipSaying(page: Page, text: string | RegExp): Locator {
  return page.getByRole("tooltip").filter({ hasText: text });
}

// An option's own tooltip: its sentence and nothing else.
function optionTooltip(page: Page, sentence: string): Locator {
  return page.getByRole("tooltip", { name: sentence, exact: true });
}

// The help's names and sentences, as its definition list draws them.
async function helpEntries(tooltip: Locator): Promise<Array<[string, string]>> {
  const names: Array<string> = await tooltip.locator("dt").allTextContents();
  const sentences: Array<string> = await tooltip
    .locator("dd")
    .allTextContents();

  return names.map((name: string, index: number): [string, string] => {
    return [name, sentences[index] || ""];
  });
}

type Box = { x: number; y: number; width: number; height: number };

async function boxOf(locator: Locator): Promise<Box> {
  const box: Box | null = await locator.boundingBox();
  expect(box).not.toBeNull();
  return box as Box;
}

// WCAG's contrast of two computed colours, "rgb(r, g, b)".
async function contrastOf(text: Locator, background: Locator): Promise<number> {
  const colours: [string, string] = [
    await text.evaluate((element: Element): string => {
      return getComputedStyle(element).color;
    }),
    await background.evaluate((element: Element): string => {
      return getComputedStyle(element).backgroundColor;
    }),
  ];

  const luminance: (colour: string) => number = (colour: string): number => {
    const channels: Array<number> = (colour.match(/[\d.]+/g) || [])
      .slice(0, 3)
      .map((value: string): number => {
        const channel: number = Number(value) / 255;
        return channel <= 0.03928
          ? channel / 12.92
          : Math.pow((channel + 0.055) / 1.055, 2.4);
      });
    return (
      0.2126 * (channels[0] || 0) +
      0.7152 * (channels[1] || 0) +
      0.0722 * (channels[2] || 0)
    );
  };

  const [lighter, darker] = colours
    .map(luminance)
    .sort((a: number, b: number): number => {
      return b - a;
    }) as [number, number];

  return (lighter + 0.05) / (darker + 0.05);
}

async function screenshot(page: Page, name: string): Promise<void> {
  await fs.mkdir(SCREENSHOTS, { recursive: true });
  const tooltipLocators: Array<Locator> = await page.getByRole("tooltip").all();
  const [section, ...tooltips] = (await boxesInOneFrame([
    spanTypeSection(page),
    ...tooltipLocators,
  ])) as [FrameBox, ...Array<FrameBox>];
  const left: number = Math.max(0, section.x - 16);
  const top: number = Math.max(
    0,
    Math.min(
      section.y - 64,
      ...tooltips.map((box: Box): number => {
        return box.y - 16;
      }),
    ),
  );
  const right: number = Math.max(
    section.x + section.width + 16,
    ...tooltips.map((box: Box): number => {
      return box.x + box.width + 16;
    }),
  );
  const bottom: number = Math.max(
    section.y + section.height + 48,
    ...tooltips.map((box: Box): number => {
      return box.y + box.height + 16;
    }),
  );
  const viewport: { width: number; height: number } | null =
    page.viewportSize();

  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}-synthetic.png`),
    clip: {
      x: left,
      y: top,
      width: Math.min(right, viewport?.width || right) - left,
      height: Math.min(bottom, viewport?.height || bottom) - top,
    },
    animations: "disabled",
  });
}

test.describe("Traces explorer: what each Span Type option is", () => {
  test("REGRESSION: the title is followed by the options alone, with no paragraph between them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    const section: Locator = spanTypeSection(page);
    // The header's row: the title is beside the fold button, not in it.
    const [header, firstOption] = (await boxesInOneFrame([
      spanTypeHeader(page).locator("xpath=.."),
      section.getByRole("radio", { name: "Entry spans", exact: true }),
    ])) as [FrameBox, FrameBox];

    // The first option starts right under the title, where the paragraph was.
    expect(firstOption.y - (header.y + header.height)).toBeLessThan(12);

    // None of the sentences is drawn in the sidebar until asked for.
    for (const [, sentence] of CHOICES) {
      await expect(
        section.getByText(sentence, { exact: true }).filter({ visible: true }),
      ).toHaveCount(0);
    }
    await expect(
      page.getByText(/where a request or message enters a service/i).filter({
        visible: true,
      }),
    ).toHaveCount(0);

    // Three options and the title: the section is that tall, and no more.
    expect((await boxOf(section)).height).toBeLessThan(150);

    await screenshot(page, "span-type-1440");
  });

  test("pointing at the (i) lists each option with what it is, to the right of the title", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    const info: Locator = helpButton(page);
    await expect(info).toBeVisible();

    // Right after the title, on the header's row.
    const [title, infoBox] = (await boxesInOneFrame([
      spanTypeTitle(page),
      info,
    ])) as [FrameBox, FrameBox];
    expect(infoBox.x).toBeGreaterThanOrEqual(title.x + title.width);
    expect(infoBox.x - (title.x + title.width)).toBeLessThan(16);
    expect(
      Math.abs(infoBox.y + infoBox.height / 2 - (title.y + title.height / 2)),
    ).toBeLessThan(4);

    await info.hover();

    const tooltip: Locator = tooltipSaying(page, "Where a trace starts.");
    await expect(tooltip).toBeVisible();
    expect(await helpEntries(tooltip)).toEqual(CHOICES);

    // Opened to the right of the (i): the title and the options' names stay in view.
    expect(await tooltip.getAttribute("data-placement")).toMatch(/^right/);
    const [tooltipBox, ...labelBoxes] = (await boxesInOneFrame([
      tooltip,
      ...CHOICES.map(([name]: [string, string]): Locator => {
        return spanTypeSection(page)
          .getByRole("radio", { name: name, exact: true })
          .getByText(name, { exact: true });
      }),
    ])) as [FrameBox, ...Array<FrameBox>];
    expect(tooltipBox.x).toBeGreaterThanOrEqual(infoBox.x + infoBox.width);
    for (const label of labelBoxes) {
      expect(label.x + label.width).toBeLessThanOrEqual(tooltipBox.x);
    }

    await screenshot(page, "span-type-help-1440");

    // Moving away puts it away.
    await page.mouse.move(1400, 960);
    await expect(page.getByRole("tooltip")).toHaveCount(0);
  });

  test("each option says what it is when pointed at", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    for (const [name, sentence] of CHOICES) {
      const option: Locator = spanTypeSection(page).getByRole("radio", {
        name: name,
        exact: true,
      });

      await option.hover();
      await expect(optionTooltip(page, sentence)).toBeVisible();
      await expect(page.getByRole("tooltip")).toHaveCount(1);
    }

    await screenshot(page, "span-type-option-1440");
  });

  test("the keyboard: Tab reaches the (i) after the title, and then each option, each saying what it is", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    await spanTypeHeader(page).focus();
    await tabPastTheTitle(page);

    await expect(helpButton(page)).toBeFocused();
    const help: Locator = tooltipSaying(page, "Where a trace starts.");
    await expect(help).toBeVisible();
    expect(await helpEntries(help)).toEqual(CHOICES);

    await page.keyboard.press("Tab");

    await expect(
      spanTypeSection(page).getByRole("radio", {
        name: "Entry spans",
        exact: true,
      }),
    ).toBeFocused();
    await expect(
      optionTooltip(page, "Where a request or message enters a service."),
    ).toBeVisible();
    // The (i)'s help went with the focus.
    await expect(page.getByRole("tooltip")).toHaveCount(1);

    await page.keyboard.press("Tab");
    await expect(optionTooltip(page, "Where a trace starts.")).toBeVisible();
    await expect(page.getByRole("tooltip")).toHaveCount(1);
  });

  test("a click anywhere on the header's row folds the section - the chevron too - and a click on the (i) does not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    const header: Locator = spanTypeHeader(page);
    const chevron: Box = await boxOf(
      spanTypeSection(page).getByTestId("facet-section-chevron"),
    );

    // Where a reader clicks: the chevron at the row's end.
    await page.mouse.click(
      chevron.x + chevron.width / 2,
      chevron.y + chevron.height / 2,
    );
    await expect(header).toHaveAttribute("aria-expanded", "false");
    await expect(
      page.getByRole("radio", { name: "Entry spans", exact: true }),
    ).toHaveCount(0);

    // The (i) answers its own click, folded or not, and folds nothing.
    await helpButton(page).click();
    await expect(tooltipSaying(page, "Where a trace starts.")).toBeVisible();
    await expect(header).toHaveAttribute("aria-expanded", "false");

    // The empty stretch between the (i) and the chevron opens it again.
    const info: Box = await boxOf(helpButton(page));
    await page.mouse.click(
      (info.x + info.width + chevron.x) / 2,
      chevron.y + chevron.height / 2,
    );
    await expect(header).toHaveAttribute("aria-expanded", "true");
    await expect(
      page.getByRole("radio", { name: "Root spans", exact: true }),
    ).toBeVisible();
  });

  test("dark theme: the help's box is dark and its words easy to read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await open(page, { width: 1440, theme: "dark" });

    await helpButton(page).hover();

    const tooltip: Locator = tooltipSaying(page, "Where a trace starts.");
    await expect(tooltip).toBeVisible();

    // A dark box, not a near-white one on a dark page.
    const background: string = await tooltip.evaluate(
      (element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      },
    );
    const channels: Array<number> = (background.match(/[\d.]+/g) || [])
      .slice(0, 3)
      .map(Number);
    expect(Math.max(...channels)).toBeLessThan(80);

    expect(
      await contrastOf(tooltip.locator("dt").first(), tooltip),
    ).toBeGreaterThanOrEqual(4.5);
    expect(
      await contrastOf(tooltip.locator("dd").first(), tooltip),
    ).toBeGreaterThanOrEqual(4.5);

    await screenshot(page, "span-type-help-dark-1440");
  });
});

test.describe("Traces explorer: the Span Type's title says what a span is", () => {
  /*
   * About 180 strings in Traces say "span", and nothing said what one is
   * (#9133). The Span Type, where the explorer first says it, draws its
   * title as the Glossary's Span: a press shows the definition and its Read
   * more, and folds nothing.
   */
  for (const theme of [undefined, "dark"] as const) {
    test(`a press on the title shows its definition and keeps the section open${theme ? " (dark)" : ""}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, { width: 1440, ...(theme ? { theme } : {}) });

      const word: Locator = spanTypeTitle(page).getByTestId("defined-term");
      await expect(word).toBeVisible();
      // Small capitals, as every other facet's title.
      expect(
        await word.evaluate((element: Element): string => {
          return getComputedStyle(element).textTransform;
        }),
      ).toBe("uppercase");

      await word.click();

      await expect(page.getByTestId("defined-term-read-more")).toBeVisible();
      // The definition is drawn after the title, not in its small capitals.
      await expect(
        spanTypeTitle(page).getByTestId("defined-term-read-more"),
      ).toHaveCount(0);
      expect(
        await page
          .getByTestId("defined-term-read-more")
          .evaluate((element: Element): string => {
            return getComputedStyle(element).textTransform;
          }),
      ).toBe("none");
      await expect(spanTypeHeader(page)).toHaveAttribute(
        "aria-expanded",
        "true",
      );

      await screenshot(page, `span-type-defined-title${theme ? "-dark" : ""}`);
    });
  }
});

test.describe("Traces explorer: Escape puts what the Span Type says away", () => {
  test("pointed at, the (i)'s help goes on Escape and stays away while the pointer rests there; pointing at it again brings it back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    const info: Locator = helpButton(page);
    await info.hover();
    await expect(tooltipSaying(page, "Where a trace starts.")).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    // The pointer has not moved, and the help does not come back on its own.
    await page.waitForTimeout(600);
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    // Nothing else answered the key: the section is open, the choice the same.
    await expect(spanTypeHeader(page)).toHaveAttribute("aria-expanded", "true");
    await expect(spanTypeOption(page, "Entry spans")).toHaveAttribute(
      "aria-checked",
      "true",
    );

    await page.mouse.move(1400, 960);
    await info.hover();
    await expect(tooltipSaying(page, "Where a trace starts.")).toBeVisible();
  });

  test("reached with Tab, the (i)'s help and then an option's sentence go on Escape, and the focus stays where it was", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    await spanTypeHeader(page).focus();
    await tabPastTheTitle(page);
    await expect(helpButton(page)).toBeFocused();
    await expect(tooltipSaying(page, "Where a trace starts.")).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expect(helpButton(page)).toBeFocused();
    await expect(spanTypeHeader(page)).toHaveAttribute("aria-expanded", "true");

    await page.keyboard.press("Tab");
    const entrySpans: Locator = spanTypeOption(page, "Entry spans");
    await expect(entrySpans).toBeFocused();
    await expect(
      optionTooltip(page, "Where a request or message enters a service."),
    ).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expect(entrySpans).toBeFocused();
    await expect(entrySpans).toHaveAttribute("aria-checked", "true");

    // The next option says its sentence when Tab reaches it, as before.
    await page.keyboard.press("Tab");
    await expect(spanTypeOption(page, "Root spans")).toBeFocused();
    await expect(optionTooltip(page, "Where a trace starts.")).toBeVisible();
  });

  test("an option's sentence, pointed at, goes on Escape, and what is chosen stays chosen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 1440 });

    const allSpans: Locator = spanTypeOption(page, "All spans");
    await allSpans.hover();
    await expect(
      optionTooltip(
        page,
        "Every operation, including database calls and internal steps.",
      ),
    ).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expect(allSpans).toHaveAttribute("aria-checked", "false");
    await expect(spanTypeOption(page, "Entry spans")).toHaveAttribute(
      "aria-checked",
      "true",
    );
  });
});

test.describe("Traces explorer on a phone: what each Span Type option is", () => {
  test.use({ hasTouch: true, isMobile: true });

  test("a tap on the (i) shows the help, which stays once the finger lifts, and a second tap puts it away", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 390 });

    const info: Locator = helpButton(page);
    await info.scrollIntoViewIfNeeded();

    // Big enough for a finger.
    const infoBox: Box = await boxOf(info);
    expect(infoBox.width).toBeGreaterThanOrEqual(24);
    expect(infoBox.height).toBeGreaterThanOrEqual(24);

    await info.tap();

    const tooltip: Locator = tooltipSaying(page, "Where a trace starts.");
    await expect(tooltip).toBeVisible();
    expect(await helpEntries(tooltip)).toEqual(CHOICES);

    // Still there after the finger has lifted.
    await page.waitForTimeout(800);
    await expect(tooltip).toBeVisible();

    // On the screen, nothing cut off at its edges.
    expect(await tooltip.getAttribute("data-placement")).toMatch(/^top/);
    /*
     * No room to the right on a phone: it opens above the title, so the
     * options it explains stay in view under it.
     */
    const [box, firstOption] = (await boxesInOneFrame([
      tooltip,
      spanTypeSection(page).getByRole("radio", {
        name: "Entry spans",
        exact: true,
      }),
    ])) as [FrameBox, FrameBox];
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(390);
    expect(box.y + box.height).toBeLessThanOrEqual(firstOption.y);

    await screenshot(page, "span-type-help-390");

    await info.tap();
    await expect(page.getByRole("tooltip")).toHaveCount(0);
  });

  test("a tapped (i)'s help goes on Escape too - a keyboard paired with the phone, or a switch - and the next tap brings it back", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 390 });

    const info: Locator = helpButton(page);
    await info.scrollIntoViewIfNeeded();
    await info.tap();
    await expect(tooltipSaying(page, "Where a trace starts.")).toBeVisible();

    await page.keyboard.press("Escape");
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    // The filters it sits among are still open, the section too.
    await expect(spanTypeOption(page, "Entry spans")).toBeVisible();
    await expect(spanTypeHeader(page)).toHaveAttribute("aria-expanded", "true");

    // One tap, not two: Escape left nothing behind that the tap would close.
    await info.tap();
    await expect(tooltipSaying(page, "Where a trace starts.")).toBeVisible();
  });

  test("a tap on an option still chooses it, and nothing it showed stays once the next tap lands elsewhere", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, { width: 390 });

    const rootSpans: Locator = spanTypeSection(page).getByRole("radio", {
      name: "Root spans",
      exact: true,
    });
    await rootSpans.scrollIntoViewIfNeeded();

    await rootSpans.tap();
    await expect(rootSpans).toHaveAttribute("aria-checked", "true");

    // The next tap, somewhere with nothing to do.
    await page.getByTestId("synthetic-banner").tap();
    await expect(page.getByRole("tooltip")).toHaveCount(0);
    await expect(rootSpans).toHaveAttribute("aria-checked", "true");
  });
});
