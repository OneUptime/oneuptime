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
import { expectNoAxeViolations } from "../SuiteHelpers/Axe";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { NO_BREAK_SPACE } from "../SuiteHelpers/NoBreakSpaces";
import { describePageLanguages } from "../SuiteHelpers/LocaleChunks";

/*
 * The shared buttons, dialogs and cards, drawn by the production components
 * in a real browser against the offline fixture (SharedUi/Fixture), where
 * jsdom cannot show them: what a button draws, how it looks when it cannot
 * be pressed and under the pointer, where a dialog's first focus lands once
 * its form has drawn, what a card says on a phone, how tall an open section
 * gets, what the pills, stat tiles and chips look like, and a team's avatar
 * on a dark card - at 1280 and 390 pixels, beside a side menu at 1024 and
 * 768, in the dark theme, and in German, Persian, Japanese and Chinese.
 */

const PORT: string = process.env["SHARED_UI_FIXTURE_PORT"] || "4329";

const ROUTE: string =
  "/dashboard/10000000-0000-4000-8000-000000000001/shared-ui";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/shared-ui",
);

const LOCALES: string = path.resolve(
  __dirname,
  "../../App/FeatureSet/Dashboard/src/Locales",
);

// Every ButtonStyleType, as the gallery draws a row for each.
const OUTLINE_STYLES: Array<string> = [
  "OUTLINE",
  "HOVER_DANGER_OUTLINE",
  "HOVER_PRIMARY_OUTLINE",
];

const ALL_STYLES: Array<string> = [
  "PRIMARY",
  "OUTLINE",
  "NORMAL",
  "DANGER",
  "DANGER_OUTLINE",
  "SUCCESS_OUTLINE",
  "LINK",
  "SECONDARY_LINK",
  "ICON",
  "HOVER_DANGER_OUTLINE",
  "HOVER_PRIMARY_OUTLINE",
];

// The styles that draw a fill of their own.
const FILLED_STYLES: Array<string> = ["PRIMARY", "DANGER"];

// Tailwind 3.4's colours, as the browser reports them.
const GRAY_50: string = "rgb(249, 250, 251)";
const GRAY_100: string = "rgb(243, 244, 246)";
const RED_50: string = "rgb(254, 242, 242)";
const RED_700: string = "rgb(185, 28, 28)";
const INDIGO_50: string = "rgb(238, 242, 255)";
const INDIGO_700: string = "rgb(67, 56, 202)";

// Why the fixture's switch is locked, behind the help icon after its title.
const LOCKED_SWITCH_REASON: string =
  "You need one of these permissions: Project Owner, Project Admin.";

interface FixtureRecord {
  reads: Array<{ kind: string; tableName: string; id?: string }>;
  updates: Array<{ tableName: string; id: string; deleted?: boolean }>;
  unmodelled: Array<string>;
}

const pageErrors: Map<Page, Array<string>> = new Map();

test.beforeEach(async ({ page }: { page: Page }) => {
  const errors: Array<string> = [];
  pageErrors.set(page, errors);
  page.on("pageerror", (error: Error) => {
    errors.push(error.message);
  });

  // Nothing may leave the fixture: a request to a real host is a test bug.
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
  // Every read the page made is one the fixture answers as the API does.
  expect((await fixture(page)).unmodelled).toEqual([]);
});

async function fixture(page: Page): Promise<FixtureRecord> {
  return await page.evaluate((): FixtureRecord => {
    return (window as unknown as { __fixture: FixtureRecord }).__fixture;
  });
}

async function open(page: Page, query: string): Promise<void> {
  await page.goto(`${ROUTE}?${query}`);
  await expect(page.getByTestId("shared-ui-gallery")).toBeVisible();
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
}

async function screenshot(
  page: Page,
  name: string,
  options: { fullPage?: boolean } = {},
): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.screenshot({
    path: path.join(SCREENSHOTS, `${name}.png`),
    fullPage: options.fullPage !== false,
    animations: "disabled",
  });
}

async function styleOf(locator: Locator, property: string): Promise<string> {
  return await locator.evaluate((element: Element, name: string): string => {
    return window.getComputedStyle(element).getPropertyValue(name);
  }, property);
}

/*
 * The first ancestor that cuts the element off below - one that clips its
 * overflow and ends above the element's own end - or null when nothing
 * does. Read without scrolling: a clipped box scrolls inside itself, so
 * scrolling the element into view would hide the cut.
 */
async function clippingAncestor(locator: Locator): Promise<string | null> {
  return await locator.evaluate((element: Element): string | null => {
    const bottom: number = element.getBoundingClientRect().bottom;
    let ancestor: Element | null = element.parentElement;

    while (ancestor && ancestor !== document.body) {
      const style: CSSStyleDeclaration = window.getComputedStyle(ancestor);

      if (
        style.overflowY !== "visible" &&
        bottom > ancestor.getBoundingClientRect().bottom + 1
      ) {
        return `${ancestor.tagName.toLowerCase()} (max-height ${style.maxHeight})`;
      }

      ancestor = ancestor.parentElement;
    }

    return null;
  });
}

function button(page: Page, testId: string): Locator {
  return page.getByTestId(testId).first();
}

function dialog(page: Page): Locator {
  return page.getByTestId("modal");
}

function card(page: Page, title: string): Locator {
  return page
    .getByTestId("card")
    .filter({ has: page.getByRole("heading", { name: title, exact: true }) });
}

interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number;
}

const COLOUR: RegExp = /rgba?\(([^)]+)\)/g;

function coloursIn(value: string): Array<Rgba> {
  return Array.from(value.matchAll(COLOUR), (match: RegExpMatchArray) => {
    const parts: Array<number> = match[1]!
      .split(/[\s,/]+/)
      .filter(Boolean)
      .map(Number);

    return {
      r: parts[0]!,
      g: parts[1]!,
      b: parts[2]!,
      a: parts.length > 3 ? parts[3]! : 1,
    };
  });
}

function colourOf(value: string): Rgba {
  const colour: Rgba | undefined = coloursIn(value)[0];

  if (!colour) {
    throw new Error(`Not a colour: ${value}`);
  }

  return colour;
}

function channel(value: number): number {
  const srgb: number = value / 255;

  return srgb <= 0.04045 ? srgb / 12.92 : Math.pow((srgb + 0.055) / 1.055, 2.4);
}

function luminance(colour: Rgba): number {
  return (
    0.2126 * channel(colour.r) +
    0.7152 * channel(colour.g) +
    0.0722 * channel(colour.b)
  );
}

function contrast(first: Rgba, second: Rgba): number {
  const a: number = luminance(first);
  const b: number = luminance(second);

  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

function readLocale(language: string): Record<string, string> {
  return JSON.parse(
    fs.readFileSync(path.join(LOCALES, `${language}.json`), "utf8"),
  ) as Record<string, string>;
}

// The background of the card an element sits on.
async function cardBackground(inside: Locator): Promise<Rgba> {
  return colourOf(
    await inside.evaluate((element: Element): string => {
      const surface: Element | null = element.closest('[data-testid="card"]');

      if (!surface) {
        throw new Error("The element is on no card");
      }

      return window.getComputedStyle(surface).backgroundColor;
    }),
  );
}

/*
 * The colour an element's words are read on: the nearest background behind
 * it that is painted. A card's own box is clear - its surface is painted by
 * a box inside it - so the card's background alone reads as transparent
 * black.
 */
async function paintedBackground(inside: Locator): Promise<Rgba> {
  return colourOf(
    await inside.evaluate((element: Element): string => {
      for (
        let node: Element | null = element;
        node;
        node = node.parentElement
      ) {
        const colour: string = window.getComputedStyle(node).backgroundColor;

        if (colour !== "transparent" && colour !== "rgba(0, 0, 0, 0)") {
          return colour;
        }
      }

      return window.getComputedStyle(document.documentElement).backgroundColor;
    }),
  );
}

test.describe("an outline button draws a border, a fill, a hover and a focus ring", () => {
  test("every outline style, as the gallery draws it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    for (const style of OUTLINE_STYLES) {
      const control: Locator = button(page, `button-${style}`);

      expect(await styleOf(control, "border-top-width")).toBe("1px");
      expect(await styleOf(control, "border-top-style")).toBe("solid");
      const border: Rgba = colourOf(await styleOf(control, "border-top-color"));
      expect(border.a).toBeGreaterThan(0);
      expect(contrast(border, await cardBackground(control))).toBeGreaterThan(
        1.3,
      );
      expect(await styleOf(control, "background-color")).toBe(
        "rgb(255, 255, 255)",
      );
      expect(await styleOf(control, "border-top-left-radius")).toBe("6px");
    }

    await screenshot(page, "buttons-1280");
  });

  test("each outline style's hover is the tint its name says", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const hovers: Array<[string, string, string | undefined]> = [
      ["OUTLINE", GRAY_50, undefined],
      ["HOVER_DANGER_OUTLINE", RED_50, RED_700],
      ["HOVER_PRIMARY_OUTLINE", INDIGO_50, INDIGO_700],
    ];

    for (const [style, fill, text] of hovers) {
      const control: Locator = button(page, `button-${style}`);

      await control.hover();
      await expect
        .poll(async () => {
          return await styleOf(control, "background-color");
        })
        .toBe(fill);

      if (text) {
        await expect
          .poll(async () => {
            return await styleOf(control, "color");
          })
          .toBe(text);
      }
    }

    await button(page, "button-HOVER_DANGER_OUTLINE").hover();
    await screenshot(page, "buttons-hover-danger-outline-1280", {
      fullPage: false,
    });
  });

  test("the keyboard's focus draws a ring round an outline button", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const control: Locator = button(page, "button-OUTLINE");
    await control.focus();
    // A focus placed by script is not :focus-visible; a Tab is.
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Tab");
    await expect(control).toBeFocused();

    await expect
      .poll(async () => {
        return await styleOf(control, "box-shadow");
      })
      .toContain("rgb(99, 102, 241)");
  });

  test("a network device's Ping and Traceroute are bordered buttons, in both themes", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await open(
        page,
        `section=buttons${theme === "dark" ? "&theme=dark" : ""}`,
      );

      const tools: Locator = card(page, "Connectivity");

      for (const name of ["Ping", "Traceroute"]) {
        const control: Locator = tools.getByRole("button", {
          name: name,
          exact: true,
        });

        await expect(control).toBeVisible();
        expect(await styleOf(control, "border-top-width")).toBe("1px");
        const border: Rgba = colourOf(
          await styleOf(control, "border-top-color"),
        );
        expect(contrast(border, await cardBackground(control))).toBeGreaterThan(
          theme === "dark" ? 2 : 1.3,
        );
      }

      await tools.scrollIntoViewIfNeeded();
      await screenshot(page, `connectivity-tools-${theme}`, {
        fullPage: false,
      });
    }
  });

  test("in the dark theme an outline button is a dark control with a light edge, not a white block", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons&theme=dark");

    for (const style of OUTLINE_STYLES) {
      const control: Locator = button(page, `button-${style}`);
      const fill: Rgba = colourOf(await styleOf(control, "background-color"));
      const surface: Rgba = await cardBackground(control);

      expect(luminance(fill)).toBeLessThan(0.1);
      expect(
        contrast(colourOf(await styleOf(control, "border-top-color")), surface),
      ).toBeGreaterThan(2);
      expect(
        contrast(colourOf(await styleOf(control, "color")), fill),
      ).toBeGreaterThan(4.5);
    }

    await screenshot(page, "buttons-dark-1280");
  });
});

/*
 * A secondary link - Show More Details under a monitor's summary, and every
 * other SECONDARY_LINK - was text-gray-400: 2.5:1 on a white card, read as
 * a hint rather than something to press (#5281). It is text-gray-600 now,
 * the body text's contrast, and darker still under the pointer.
 */
test.describe("a secondary link reads as a link that works", () => {
  for (const theme of ["light", "dark"]) {
    test(`its words are at least 4.5:1 on their card, and stronger under the pointer, in the ${theme} theme`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        `section=buttons${theme === "dark" ? "&theme=dark" : ""}`,
      );

      const control: Locator = button(page, "button-SECONDARY_LINK");
      const surface: Rgba = await paintedBackground(control);

      // A painted surface: white on a light card, near black on a dark one.
      expect(surface.a).toBe(1);
      if (theme === "dark") {
        expect(luminance(surface)).toBeLessThan(0.1);
      } else {
        expect(surface).toEqual({ r: 255, g: 255, b: 255, a: 1 });
      }

      const atRest: number = contrast(
        colourOf(await styleOf(control, "color")),
        surface,
      );

      expect(atRest).toBeGreaterThanOrEqual(4.5);

      await control.hover();
      await expect
        .poll(async (): Promise<number> => {
          return contrast(colourOf(await styleOf(control, "color")), surface);
        })
        .toBeGreaterThan(atRest);
    });
  }
});

/*
 * The gap between a button's icon and its words, in pixels, on the words'
 * side: the icon's end to the words' start, whichever way the page reads.
 */
async function iconGap(control: Locator): Promise<number> {
  return await control.evaluate((element: Element): number => {
    const icon: Element | null = element.querySelector("svg");
    const walker: TreeWalker = document.createTreeWalker(
      element,
      NodeFilter.SHOW_TEXT,
    );
    let words: Node | null = walker.nextNode();

    while (words && !(words.textContent || "").trim()) {
      words = walker.nextNode();
    }

    if (!icon || !words) {
      throw new Error("The button has no icon or no words");
    }

    const range: Range = document.createRange();
    range.selectNodeContents(words);
    const text: DOMRect = range.getBoundingClientRect();
    const glyph: DOMRect = icon.getBoundingClientRect();
    const isRightToLeft: boolean =
      window.getComputedStyle(element).direction === "rtl";

    return isRightToLeft ? glyph.left - text.right : text.left - glyph.right;
  });
}

test.describe("a button's icon keeps its gap from the words, in either direction", () => {
  test("in English and in Persian, where the icon sits to the right of the words", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const language of ["en", "fa"]) {
      await open(page, `section=buttons${language === "fa" ? "&lang=fa" : ""}`);

      for (const style of ["NORMAL", "OUTLINE", "PRIMARY", "LINK"]) {
        const gap: number = await iconGap(button(page, `button-${style}`));

        // me-1 is 4px; the icon's own box adds none.
        expect(gap).toBeGreaterThanOrEqual(3);
        expect(gap).toBeLessThanOrEqual(12);
      }
    }

    await screenshot(page, "buttons-fa-1280");
  });
});

test.describe("a button that cannot be pressed looks it", () => {
  test("every style fades and shows the not-allowed cursor when locked; pressable and busy ones do not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    for (const style of ALL_STYLES) {
      const enabled: Locator = button(page, `button-${style}`);
      const locked: Locator = button(page, `button-${style}-disabled`);

      await expect(locked).toBeDisabled();
      expect(await styleOf(locked, "opacity")).toBe("0.5");
      expect(await styleOf(locked, "cursor")).toBe("not-allowed");
      expect(await styleOf(enabled, "opacity")).toBe("1");
      expect(await styleOf(enabled, "cursor")).not.toBe("not-allowed");

      // Busy, not locked: a loading button keeps its look.
      const busy: Locator = page.getByTestId(`button-${style}-loading`);

      if ((await busy.count()) > 0) {
        expect(await styleOf(busy.first(), "opacity")).toBe("1");
      }
    }
  });

  test("a locked button keeps its look under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    for (const style of ["NORMAL", "OUTLINE", "PRIMARY", "DANGER"]) {
      const locked: Locator = button(page, `button-${style}-disabled`);
      const before: string = await styleOf(locked, "background-color");

      await locked.hover({ force: true });

      expect(await styleOf(locked, "background-color")).toBe(before);
    }
  });

  test("a locked filled button keeps its own fill and fades, in both themes", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await open(
        page,
        `section=buttons${theme === "dark" ? "&theme=dark" : ""}`,
      );

      for (const style of FILLED_STYLES) {
        const enabled: string = await styleOf(
          button(page, `button-${style}`),
          "background-color",
        );
        const locked: Locator = button(page, `button-${style}-disabled`);

        expect(await styleOf(locked, "background-color")).toBe(enabled);
        expect(await styleOf(locked, "opacity")).toBe("0.5");
      }
    }
  });

  test("a locked button with a reason says why on hover, under the not-allowed cursor", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const wrapper: Locator = page.getByTestId(
      "locked-with-reason-disabled-wrapper",
    );

    expect(await styleOf(wrapper, "cursor")).toBe("not-allowed");
    await wrapper.hover();
    await expect(page.getByRole("tooltip")).toContainText(
      "Your role cannot change this monitor.",
    );
    await screenshot(page, "locked-with-a-reason", { fullPage: false });
  });

  test("a locked switch's help icon is a button after its title that says why under the pointer and on the keyboard's focus", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const help: Locator = page.getByTestId("locked-switch-toggle-help");

    await expect(help).toHaveAttribute("type", "button");
    await expect(help).toHaveAccessibleName("About Show on status page");
    expect(await styleOf(help, "cursor")).toBe("help");

    await help.hover();
    await expect(page.getByRole("tooltip")).toHaveText(LOCKED_SWITCH_REASON);
    await page.mouse.move(0, 0);
    await expect(page.getByRole("tooltip")).toHaveCount(0);

    // From the keyboard: the switch, then its help icon, which says why.
    await page.getByRole("switch", { name: "Show on status page" }).focus();
    await page.keyboard.press("Tab");
    await expect(help).toBeFocused();
    await expect(page.getByRole("tooltip")).toHaveText(LOCKED_SWITCH_REASON);
    // The keyboard's focus is drawn: an indigo ring...
    const ring: string = await styleOf(help, "box-shadow");
    expect(ring).toContain("rgb(99, 102, 241)");
    /*
     * ...inside the button's own square: drawn outside it, 2px from the
     * title, the ring ran into the title's last letter.
     */
    expect(ring).toContain("inset");
  });

  test("a busy link keeps its spinner beside its words", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    for (const style of ["LINK", "SECONDARY_LINK"]) {
      const busy: Locator = button(page, `button-${style}-loading`);
      const spinner: Locator = busy.locator(".animate-spin").first();
      const words: Locator = busy.getByText("Ping", { exact: true });

      const [spinnerBox, wordsBox] = await boxesInOneFrame([spinner, words]);

      expect(spinnerBox).not.toBeNull();
      expect(wordsBox).not.toBeNull();

      const spinnerMiddle: number = spinnerBox!.y + spinnerBox!.height / 2;

      // The spinner's middle is on the words' line.
      expect(spinnerMiddle).toBeGreaterThan(wordsBox!.y);
      expect(spinnerMiddle).toBeLessThan(wordsBox!.y + wordsBox!.height);
    }
  });
});

/*
 * A DROPDOWN THAT CANNOT BE CHANGED LOOKS IT (the UI review of #6389).
 *
 * The control carried !bg-white always and !bg-gray-100 as well when
 * locked: two !important fills, so the stylesheet's order decided, and it
 * painted white. A Project Member's locked Remove after (Discovered
 * Devices > More settings > Unseen Devices) looked exactly as open as an
 * Admin's until hovered. The control now carries one fill or the other.
 * jsdom has no stylesheet, so this reads what the browser paints.
 */
test.describe("a dropdown that cannot be changed looks it", () => {
  const WHITE: string = "rgb(255, 255, 255)";

  function control(page: Page, testId: string): Locator {
    return page.getByTestId(testId).locator(".ou-select__control");
  }

  test("a locked one is grey and does not point, an open one is white and points, also under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=pills");

    const unlocked: Locator = control(page, "single-select");
    const locked: Locator = control(page, "single-select-locked");

    await expect(locked).toHaveClass(/ou-select__control--is-disabled/);
    await expect(unlocked).not.toHaveClass(/ou-select__control--is-disabled/);

    // Read once Tailwind has written the classes the page holds.
    await expect
      .poll(async (): Promise<string> => {
        return await styleOf(unlocked, "background-color");
      })
      .toBe(WHITE);
    await expect
      .poll(async (): Promise<string> => {
        return await styleOf(locked, "background-color");
      })
      .toBe(GRAY_100);
    expect(await styleOf(unlocked, "cursor")).toBe("pointer");
    expect(await styleOf(locked, "cursor")).not.toBe("pointer");

    // Only the box is grey: what it is set to still reads.
    await expect(page.getByTestId("single-select-locked")).toContainText(
      "30 days",
    );

    await locked.hover({ force: true });
    expect(await styleOf(locked, "background-color")).toBe(GRAY_100);

    await page.getByTestId("single-select").scrollIntoViewIfNeeded();
    await screenshot(page, "dropdown-open-and-locked", { fullPage: false });
  });

  test("in the dark theme too, a locked one is filled apart from an open one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=pills&theme=dark");

    const fills: () => Promise<{
      unlocked: string;
      locked: string;
    }> = async (): Promise<{ unlocked: string; locked: string }> => {
      return {
        unlocked: await styleOf(
          control(page, "single-select"),
          "background-color",
        ),
        locked: await styleOf(
          control(page, "single-select-locked"),
          "background-color",
        ),
      };
    };

    // Read once the theme's rules have been applied to both.
    await expect
      .poll(
        async (): Promise<{
          unlockedIsWhite: boolean;
          lockedIsWhite: boolean;
          sameFill: boolean;
        }> => {
          const { unlocked, locked } = await fills();

          return {
            unlockedIsWhite: unlocked === WHITE,
            lockedIsWhite: locked === WHITE,
            sameFill: locked === unlocked,
          };
        },
      )
      .toEqual({
        unlockedIsWhite: false,
        lockedIsWhite: false,
        sameFill: false,
      });
  });
});

// How the help switch's title and its help icon lie on the page.
interface HelpSwitchTitleReading {
  // The title's one-line width, its line's width and the icon's, with its margin.
  titleWidth: number;
  lineWidth: number;
  iconWidth: number;
  titleLines: number;
  lastLineMiddle: number;
  lastLineRight: number;
  lastLineWords: string;
  iconMiddle: number;
  iconLeft: number;
}

/*
 * Reads the help switch's title, its lines and its help icon, with the
 * title's letters spaced as `letterSpacing` says ("": as the font has
 * them).
 *
 * With `fillsItsLine`, the title's line is first made just too narrow for
 * the title and its icon together: the title fits it alone, the icon by
 * half its width does not - as "When filters match, create an alert"
 * filled a phone's line where the question mark went on to a line of its
 * own. The widths are this machine's own measure of the title, so the line
 * is that line on every machine. At 390 pixels it happened to be on CI's
 * Linux, whose fonts make the title 244 pixels of a 260 pixel line, the
 * icon 26 more; a Mac's fonts make it narrower, so the title and the icon
 * fitted on one line there and the test failed (#11277).
 */
async function readHelpSwitchTitle(
  page: Page,
  options: { fillsItsLine: boolean; letterSpacing: string },
): Promise<HelpSwitchTitleReading> {
  return await page.evaluate(
    (given: {
      fillsItsLine: boolean;
      letterSpacing: string;
    }): HelpSwitchTitleReading => {
      const icon: HTMLElement = document.querySelector(
        "[data-testid='help-switch-toggle-help']",
      ) as HTMLElement;
      const title: HTMLElement = Array.from(
        document.querySelectorAll("label"),
      ).find((label: Element): boolean => {
        return label.textContent === "When filters match, create an alert";
      }) as HTMLElement;
      // The title's line, which the icon ends.
      const line: HTMLElement = title.parentElement as HTMLElement;
      const text: Text = title.querySelector("span")!.firstChild as Text;
      const range: Range = document.createRange();
      range.selectNodeContents(text);

      title.style.letterSpacing = given.letterSpacing;
      line.style.width = "";

      // The title on one line, and the icon after it with its margin.
      line.style.whiteSpace = "nowrap";
      const titleWidth: number = range.getBoundingClientRect().width;
      line.style.whiteSpace = "";
      const iconWidth: number =
        icon.getBoundingClientRect().width +
        parseFloat(window.getComputedStyle(icon).marginLeft);

      if (given.fillsItsLine) {
        line.style.width = `${titleWidth + iconWidth / 2}px`;
      }

      // One rect a line (a line's words are one run of text here).
      const lines: Array<DOMRect> = Array.from(range.getClientRects());
      const last: DOMRect = lines[lines.length - 1] as DOMRect;
      // The words on the title's last line.
      const words: Array<string> = [];
      const content: string = text.textContent || "";
      for (let index: number = 0; index < content.length; index++) {
        const letter: Range = document.createRange();
        letter.setStart(text, index);
        letter.setEnd(text, index + 1);
        const box: DOMRect = letter.getBoundingClientRect();
        if (Math.abs(box.top - last.top) < 2) {
          words.push(content[index] as string);
        }
      }
      const iconBox: DOMRect = icon.getBoundingClientRect();
      return {
        titleWidth: titleWidth,
        lineWidth: line.getBoundingClientRect().width,
        iconWidth: iconWidth,
        titleLines: lines.length,
        lastLineMiddle: last.top + last.height / 2,
        lastLineRight: last.right,
        lastLineWords: words.join("").trim(),
        iconMiddle: iconBox.top + iconBox.height / 2,
        iconLeft: iconBox.left,
      };
    },
    options,
  );
}

// The help icon ends the title's last line, after a word of the title: never alone on a line.
function expectIconBesideTheLastWord(reading: HelpSwitchTitleReading): void {
  expect(reading.lastLineWords.length).toBeGreaterThan(0);
  expect(Math.abs(reading.iconMiddle - reading.lastLineMiddle)).toBeLessThan(4);
  expect(reading.iconLeft).toBeGreaterThanOrEqual(reading.lastLineRight);
}

/*
 * ON A PHONE, A TAP IS HOW SOMEBODY ASKS WHY.
 *
 * A locked button keeps its reason in a tooltip, and a locked switch keeps
 * its reason behind the help icon after its title. Both opened on hover
 * alone, and a tap ends with the pointer leaving - Chrome sends mouseleave
 * as the finger lifts - so the reason showed for a moment and went: a
 * locked switch or button just looked broken. Now a tap shows the reason
 * and keeps it until the next tap. Real touch events, at a phone's width.
 */
test.describe("a locked button or switch says why on a tap", () => {
  test.use({
    hasTouch: true,
    isMobile: true,
    viewport: { width: 390, height: 844 },
  });

  // Long enough for a reason shown only until the finger lifted to be gone.
  async function afterTheFingerLifts(page: Page): Promise<void> {
    await page.waitForTimeout(700);
  }

  test("a tap on a locked button shows its reason, which stays once the finger lifts, and a second tap puts it away", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const wrapper: Locator = page.getByTestId(
      "locked-with-reason-disabled-wrapper",
    );

    await wrapper.scrollIntoViewIfNeeded();
    await wrapper.tap();
    await afterTheFingerLifts(page);
    await expect(page.getByRole("tooltip")).toHaveText(
      "Your role cannot change this monitor.",
    );
    await expect(page.getByRole("tooltip")).toBeVisible();
    await screenshot(page, "locked-button-tapped-phone", { fullPage: false });

    await wrapper.tap();
    await expect(page.getByRole("tooltip")).toHaveCount(0);
  });

  test("a tap on a locked switch's help icon says why it is locked, which stays, and the switch stays as it was", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const theSwitch: Locator = page.getByRole("switch", {
      name: "Show on status page",
    });
    const help: Locator = page.getByTestId("locked-switch-toggle-help");

    await help.scrollIntoViewIfNeeded();
    await help.tap();
    await afterTheFingerLifts(page);

    await expect(page.getByRole("tooltip")).toHaveText(LOCKED_SWITCH_REASON);
    await expect(page.getByRole("tooltip")).toBeVisible();
    await expect(theSwitch).toHaveAttribute("aria-checked", "true");
    await expect(theSwitch).toHaveAttribute("aria-disabled", "true");

    // The reason fits the phone's width, wrapped rather than cut.
    const tip: { left: number; right: number } = await page
      .getByRole("tooltip")
      .evaluate((element: Element): { left: number; right: number } => {
        const box: DOMRect = element.getBoundingClientRect();
        return { left: box.left, right: box.right };
      });
    expect(tip.left).toBeGreaterThanOrEqual(0);
    expect(tip.right).toBeLessThanOrEqual(390);

    await screenshot(page, "locked-switch-tapped-phone", { fullPage: false });

    await help.tap();
    await expect(page.getByRole("tooltip")).toHaveCount(0);
  });

  test("a switch's help icon is a target a finger can hit: 24 pixels square, on the title's line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const help: Locator = page.getByTestId("locked-switch-toggle-help");
    const [box, title] = await boxesInOneFrame([
      help,
      page.getByText("Show on status page", { exact: true }),
    ]);

    expect(box).not.toBeNull();
    expect(title).not.toBeNull();
    expect(box!.width).toBeGreaterThanOrEqual(24);
    expect(box!.height).toBeGreaterThanOrEqual(24);
    // On the title's line: their middles within a few pixels.
    expect(
      Math.abs(box!.y + box!.height / 2 - (title!.y + title!.height / 2)),
    ).toBeLessThan(4);
  });

  /*
   * "When filters match, create an alert" fills a phone's line, and the
   * question mark after it went on to a line of its own. The title's line
   * wraps "pretty" now: its last word goes down with the help icon.
   */
  test("a switch whose title wraps keeps its last word beside the help icon, never the icon alone on a line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    // At 390 pixels, wherever this machine's fonts break the title, the icon is beside its last word.
    expectIconBesideTheLastWord(
      await readHelpSwitchTitle(page, {
        fillsItsLine: false,
        letterSpacing: "",
      }),
    );

    /*
     * A title that fills its line, as this one filled a phone's: the title
     * takes two lines, and the icon ends the second after a word of it. So
     * too with the letters half a pixel closer or wider, as another
     * machine's fonts may set them (#11277).
     */
    for (const letterSpacing of ["", "-0.5px", "0.5px"]) {
      const reading: HelpSwitchTitleReading = await readHelpSwitchTitle(page, {
        fillsItsLine: true,
        letterSpacing: letterSpacing,
      });

      // The line it was given: the title fits it, the title and the icon do not.
      expect(reading.lineWidth).toBeGreaterThanOrEqual(reading.titleWidth);
      expect(reading.lineWidth).toBeLessThan(
        reading.titleWidth + reading.iconWidth,
      );
      expect({ letterSpacing, lines: reading.titleLines }).toEqual({
        letterSpacing,
        lines: 2,
      });
      expectIconBesideTheLastWord(reading);
    }
  });

  test("a tap on a switch's help icon shows what the switch does, and never flips it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const theSwitch: Locator = page.getByRole("switch", {
      name: "When filters match, create an alert",
    });

    await page.getByTestId("help-switch-toggle-help").scrollIntoViewIfNeeded();
    await page.getByTestId("help-switch-toggle-help").tap();
    await afterTheFingerLifts(page);

    await expect(page.getByRole("tooltip")).toHaveText(
      "Alerts notify the team but are not shown on the status page.",
    );
    await expect(theSwitch).toHaveAttribute("aria-checked", "false");
  });

  test("in the dark theme a tapped reason reads on the dark page (?theme=dark)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons&theme=dark");

    const help: Locator = page.getByTestId("locked-switch-toggle-help");

    await help.scrollIntoViewIfNeeded();
    await help.tap();
    await afterTheFingerLifts(page);
    await expect(page.getByRole("tooltip")).toHaveText(LOCKED_SWITCH_REASON);
    await screenshot(page, "locked-switch-tapped-phone-dark", {
      fullPage: false,
    });
  });
});

/*
 * A Test or a Save whose caller locks it for as long as it works -
 * disabled={isTesting} with isLoading={isTesting}, as some fifty callers
 * do - is busy, not locked: it keeps its look beside its spinner.
 */
test.describe("a busy button looks busy, not locked", () => {
  test("its caller's lock while it works neither fades it nor shows the not-allowed cursor", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const theme of ["light", "dark"]) {
      await open(
        page,
        `section=buttons${theme === "dark" ? "&theme=dark" : ""}`,
      );

      for (const testId of ["busy-locked", "busy-locked-primary"]) {
        const busy: Locator = button(page, testId);

        await expect(busy).toBeDisabled();
        await expect(busy.locator(".animate-spin")).toHaveCount(1);
        expect(await styleOf(busy, "opacity")).toBe("1");
        expect(await styleOf(busy, "cursor")).not.toBe("not-allowed");
      }

      // The same button locked and not at work fades, as every locked one.
      const locked: Locator = button(page, "locked-primary");

      expect(await styleOf(locked, "opacity")).toBe("0.5");
      expect(
        await styleOf(button(page, "busy-locked-primary"), "background-color"),
      ).toBe(await styleOf(locked, "background-color"));
    }
  });

  test("and gives no hover wash under the pointer", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    // Busy alone, and busy while its caller also locks it.
    for (const testId of [
      "button-NORMAL-loading",
      "button-OUTLINE-loading",
      "busy-locked",
    ]) {
      const busy: Locator = button(page, testId);
      const before: string = await styleOf(busy, "background-color");

      await busy.hover({ force: true });
      // Past the 150ms colour transition a hover wash would run.
      await page.waitForTimeout(400);

      expect(await styleOf(busy, "background-color"), testId).toBe(before);
    }
  });
});

/*
 * A button that is only its icon: a phone's menu toggle (the Dashboard's
 * and a status page's), a rule's trash can. Its icon kept the gap it keeps
 * from words that never came, so it sat off the middle; an outline one,
 * newly bordered, was a wide box round it.
 */
test.describe("a button that is only its icon has it in its middle", () => {
  test("an outline one is a square, and every one centres its icon, in both directions", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const language of ["en", "fa"]) {
      await open(page, `section=buttons${language === "fa" ? "&lang=fa" : ""}`);

      for (const testId of [
        "icon-only-toggle",
        "icon-only-trash",
        "icon-only-danger-trash",
      ]) {
        const control: Locator = button(page, testId);
        const [box, glyph] = (await boxesInOneFrame([
          control,
          control.locator("svg").first(),
        ])) as [FrameBox, FrameBox];

        const offCentre: number = Math.abs(
          glyph.x + glyph.width / 2 - (box.x + box.width / 2),
        );

        expect(offCentre, `${testId}'s icon, in ${language}`).toBeLessThan(1);

        if (testId !== "icon-only-danger-trash") {
          // A square round its icon.
          expect(
            Math.abs(box.width - box.height),
            `${testId}'s sides, in ${language}`,
          ).toBeLessThan(1);
        }
      }
    }

    // The phone's toggle: 8px round its 20px icon and its 1px border.
    const toggle: { width: number; height: number } = (await button(
      page,
      "icon-only-toggle",
    ).boundingBox())!;

    expect(toggle.width).toBeCloseTo(38, 0);
    expect(toggle.height).toBeCloseTo(38, 0);
  });

  test("and is named for a screen reader", async ({ page }: { page: Page }) => {
    await open(page, "section=buttons");

    await expect(
      page.getByRole("button", { name: "Remove attribute filter 1" }),
    ).toBeVisible();
    await screenshot(page, "icon-only-and-busy-1280", { fullPage: false });
  });
});

test.describe("a menu's own ⋯ is a bare icon button", () => {
  test("no box until the pointer is over it, then a grey wash; it opens its menu", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const trigger: Locator = page.getByTestId("bare-more-menu");

    expect(colourOf(await styleOf(trigger, "background-color")).a).toBe(0);
    expect(colourOf(await styleOf(trigger, "border-top-color")).a).toBe(0);
    await expect(trigger).toHaveAttribute("aria-label", "Row options");

    await trigger.hover();
    await expect
      .poll(async () => {
        return await styleOf(trigger, "background-color");
      })
      .toBe(GRAY_100);

    await trigger.click();
    await expect(page.getByRole("menu")).toBeVisible();
    await expect(
      page.getByRole("menuitem", { name: "Copy ID", exact: true }),
    ).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("menu")).toHaveCount(0);
  });

  test("a menu with words shows them beside its icon, on one line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=buttons");

    const trigger: Locator = page.getByTestId("worded-more-menu");
    await expect(trigger).toHaveText("1m");

    const [icon, words] = await boxesInOneFrame([
      trigger.locator("svg").first(),
      trigger.getByText("1m", { exact: true }),
    ]);
    const iconMiddle: number = icon!.y + icon!.height / 2;

    expect(iconMiddle).toBeGreaterThan(words!.y);
    expect(iconMiddle).toBeLessThan(words!.y + words!.height);
  });
});

test.describe("a dialog's first focus waits for its form", () => {
  test("an edit dialog that reads its record first starts on its first field once it draws", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=dialogs&read=800");

    await card(page, "Probes").getByTestId("card-button").click();
    await expect(dialog(page)).toBeVisible();

    // While the record is read there is nothing to fill in.
    await expect(page.getByTestId("modal-footer-submit-button")).toBeFocused();

    // It starts on a switch, which no field's autoFocus reaches.
    const toggle: Locator = dialog(page).getByRole("switch");
    await expect(toggle).toBeVisible();
    await expect(toggle).toBeFocused();
    await expect(
      page.getByTestId("modal-footer-submit-button"),
    ).not.toBeFocused();

    // From there the keyboard walks the form in order.
    await page.keyboard.press("Tab");
    await expect(dialog(page).getByPlaceholder("Probe name")).toBeFocused();
    await screenshot(page, "edit-dialog-first-field", { fullPage: false });
  });

  test("a person who moved the focus before the form drew keeps their place", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=dialogs&read=1500");

    await card(page, "Probes").getByTestId("card-button").click();
    await expect(page.getByTestId("modal-footer-submit-button")).toBeFocused();

    await page.getByTestId("modal-footer-close-button").focus();
    await expect(dialog(page).getByRole("switch")).toBeVisible();

    await expect(page.getByTestId("modal-footer-close-button")).toBeFocused();
    await expect(dialog(page).getByRole("switch")).not.toBeFocused();
  });
});

// What Duplicate says of a workflow's copy, on its card and in its dialog.
const WORKFLOW_COPY: string =
  "The copy has this workflow's steps, description and labels, and starts off. Variables, Run As, the webhook secret and owners stay with the original.";

test.describe("Duplicate and Reset say what happens", () => {
  test("Duplicate says what the copy has and what stays, and Reset what stops working, never 'Are you sure'", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=dialogs");

    await card(page, "Duplicate Workflow").getByTestId("card-button").click();
    await expect(dialog(page)).toContainText(WORKFLOW_COPY);
    await expect(dialog(page)).not.toContainText("Are you sure");
    await screenshot(page, "duplicate-dialog-1280", { fullPage: false });
    await page.getByTestId("modal-footer-close-button").click();
    await expect(dialog(page)).toHaveCount(0);

    await card(page, "Reset API Key").getByTestId("card-button").click();
    await expect(dialog(page)).toContainText(
      "The API Key gets a new value. Anything that still uses the old value stops working until you give it the new one.",
    );
    await expect(dialog(page)).not.toContainText("Are you sure");
    await screenshot(page, "reset-dialog-1280", { fullPage: false });
  });

  for (const language of ["de", "fa"]) {
    test(`in ${language === "de" ? "German" : "Persian"} too`, async ({
      page,
    }: {
      page: Page;
    }) => {
      const words: Record<string, string> = readLocale(language);
      const duplicate: string = words[WORKFLOW_COPY]!;

      expect(duplicate).toBeTruthy();
      expect(duplicate).not.toBe(WORKFLOW_COPY);

      await open(page, `section=dialogs&lang=${language}`);

      await page.getByTestId("card-button").nth(1).click();
      await expect(dialog(page)).toContainText(duplicate);
      await screenshot(page, `duplicate-dialog-${language}`, {
        fullPage: false,
      });
      await page.getByTestId("modal-footer-close-button").click();

      await page.getByTestId("card-button").nth(2).click();
      const reset: string =
        words[
          "The {{columnName}} gets a new value. Anything that still uses the old value stops working until you give it the new one."
        ]!;
      expect(reset).toContain("{{columnName}}");
      // The template's words after the column's name, as translated.
      const afterName: string = reset.split("}}").pop()!.trim();
      await expect(dialog(page)).toContainText(afterName);
      await screenshot(page, `reset-dialog-${language}`, { fullPage: false });
    });
  }
});

test.describe("a card with nothing under its title keeps its description on a phone", () => {
  test("Duplicate, Reset and Delete say what they do at 390 pixels, not just a title and a button", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 900 });
    await open(page, "section=dialogs");

    const expectations: Array<[string, string]> = [
      ["Duplicate Workflow", WORKFLOW_COPY],
      ["Reset API Key", "Reset the API Key to a new value."],
      ["Delete Workflow", "This action cannot be undone."],
    ];

    for (const [title, words] of expectations) {
      const description: Locator = card(page, title).getByTestId(
        "card-description",
      );

      await expect(description).toBeVisible();
      await expect(description).toContainText(words);
    }

    // A card with a body still keeps its description for wider screens.
    await expect(
      card(page, "Probes").getByTestId("card-description"),
    ).toBeHidden();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "cards-390");
  });

  test("beside a side menu, at a laptop's and a tablet's width", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1024, 768]) {
      await page.setViewportSize({ width: width, height: 900 });
      await open(page, "section=dialogs&layout=side-menu");

      await expect(page.getByTestId("side-menu-layout")).toBeVisible();

      for (const title of [
        "Duplicate Workflow",
        "Reset API Key",
        "Delete Workflow",
      ]) {
        await expect(
          card(page, title).getByTestId("card-description"),
        ).toBeVisible();
      }

      await expectNoSidewaysScroll(page);
      await screenshot(page, `cards-side-menu-${width}`);
    }
  });

  test("on a phone in the dark theme and in Persian", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 900 });

    await open(page, "section=dialogs&theme=dark");
    await expect(
      card(page, "Delete Workflow").getByTestId("card-description"),
    ).toBeVisible();
    await screenshot(page, "cards-dark-390");

    await open(page, "section=dialogs&lang=fa");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(page.getByTestId("card-description").last()).toBeVisible();
    await expectNoSidewaysScroll(page);
    await screenshot(page, "cards-fa-390");
  });
});

test.describe("a Delete dialog in Japanese and Chinese", () => {
  for (const language of ["ja", "zh-CN"]) {
    test(`${language}: no space after the full-width question mark`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, `section=dialogs&lang=${language}`);

      await page.getByTestId("card-button").last().click();
      const content: Locator = page.getByTestId("modal-content");
      await expect(content).toContainText("？");

      const text: string = (await content.textContent()) || "";
      expect(text).not.toMatch(/？\s/u);
      expect(text).toMatch(/？\S/u);
      await screenshot(page, `delete-dialog-${language}`, { fullPage: false });
    });
  }
});

test.describe("an open section is as tall as what it holds", () => {
  test("a folded section opens all the way: the end of a 6,400 pixel body is there to press", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=sections");

    await page.getByRole("button", { name: "Advanced Options" }).click();

    const end: Locator = page.getByTestId("collapsible-end");
    await expect(end).toBeVisible();
    // Measured before anything scrolls: a cut section scrolls inside itself.
    await expect
      .poll(async () => {
        return await clippingAncestor(end);
      })
      .toBeNull();
    await end.scrollIntoViewIfNeeded();
    await end.click();

    const body: { height: number } | null = await page
      .getByTestId("collapsible-tall-body")
      .boundingBox();
    expect(body!.height).toBeGreaterThanOrEqual(6400);
  });

  test("a side menu section of 90 pages shows its last one", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=sections");

    await page
      .getByTestId("tall-side-menu")
      .getByRole("button", { name: "Pages" })
      .click();

    const last: Locator = page.getByTestId("side-menu-last");
    await expect(last).toBeVisible();
    await expect
      .poll(async () => {
        return await clippingAncestor(last);
      })
      .toBeNull();
    await last.scrollIntoViewIfNeeded();
    await expect(last).toBeInViewport();

    const menu: { height: number } | null = await page
      .getByTestId("tall-side-menu")
      .boundingBox();
    expect(menu!.height).toBeGreaterThan(2000);
  });
});

test.describe("one pill, plain stat tiles and whole chips", () => {
  test("a label, a yes/no and a choice are one pill: the same height, corners, type and dot", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=pills");

    const label: Locator = page
      .getByTestId("pill-row-label")
      .locator("[data-ou-pill]")
      .first();
    const yes: Locator = page.locator('[data-boolean-value="yes"]').first();
    const no: Locator = page.locator('[data-boolean-value="no"]').first();
    const choice: Locator = card(page, "One pill")
      .locator("[data-ou-pill]")
      .filter({ hasText: "High" })
      .first();

    const pills: Array<Locator> = [label, yes, no, choice];
    const heights: Array<number> = [];
    const dots: Array<number> = [];

    for (const pill of pills) {
      await expect(pill).toBeVisible();
      const height: number = (await pill.boundingBox())!.height;
      heights.push(height);
      // A capsule: its corners at least half its height.
      expect(
        parseFloat(await styleOf(pill, "border-top-left-radius")),
      ).toBeGreaterThanOrEqual(height / 2 - 0.5);
      expect(await styleOf(pill, "font-size")).toBe(
        await styleOf(label, "font-size"),
      );
      expect(await styleOf(pill, "padding-left")).toBe(
        await styleOf(label, "padding-left"),
      );
      const dot: Locator = pill.locator("span.rounded-full").first();
      dots.push((await dot.boundingBox())!.width);
    }

    for (const height of heights) {
      expect(Math.abs(height - heights[0]!)).toBeLessThanOrEqual(1);
    }

    for (const dot of dots) {
      expect(Math.abs(dot - dots[0]!)).toBeLessThanOrEqual(0.5);
    }

    await screenshot(page, "pills-1280");
  });

  test("a stat tile names what it counts in plain words: no capitals, no tracking, no dot", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=pills");

    for (const name of ["Ready", "Restarts", "Uptime"]) {
      const title: Locator = page.getByText(name, { exact: true }).first();

      await expect(title).toBeVisible();
      expect(await styleOf(title, "text-transform")).toBe("none");
      expect(await styleOf(title, "letter-spacing")).toBe("normal");
      // The label's own line holds its words, and the (i) when it has one.
      const line: Locator = title.locator("xpath=..");
      expect(await line.locator("span.rounded-full").count()).toBe(0);
    }
  });

  test("on a phone a multi-select's chips show whole names, wrapping inside the field", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 900 });
    await open(page, "section=pills");

    for (const scope of ["multi-select", "entity-multi-select"]) {
      const field: Locator = page.getByTestId(scope);
      const fieldBox: { x: number; width: number } | null =
        await field.boundingBox();

      for (const name of [
        "Singapore (ap-southeast-1) - Global probe",
        "Frankfurt (eu-central-1) - Global probe",
        "N. Virginia (us-east-1) - Global probe",
      ]) {
        const words: Locator = field.getByText(name, { exact: true }).first();

        await expect(words).toBeVisible();
        const cut: boolean = await words.evaluate(
          (element: Element): boolean => {
            return element.scrollWidth > element.clientWidth + 1;
          },
        );
        expect(cut).toBe(false);
        expect(await styleOf(words, "text-overflow")).not.toBe("ellipsis");

        const box: { x: number; width: number } | null =
          await words.boundingBox();
        expect(box!.x).toBeGreaterThanOrEqual(fieldBox!.x - 1);
        expect(box!.x + box!.width).toBeLessThanOrEqual(
          fieldBox!.x + fieldBox!.width + 1,
        );
      }
    }

    await expectNoSidewaysScroll(page);
    await screenshot(page, "pills-390");
  });

  test("in the dark theme and in German", async ({ page }: { page: Page }) => {
    await open(page, "section=pills&theme=dark");
    await expect(
      page.locator('[data-boolean-value="yes"]').first(),
    ).toBeVisible();
    await screenshot(page, "pills-dark-1280");

    await open(page, "section=pills&lang=de");
    await expect(
      page.locator('[data-boolean-value="yes"]').first(),
    ).toBeVisible();
    await screenshot(page, "pills-de-1280");
  });
});

test.describe("a team's avatar on a dark card", () => {
  test("every edge of a team's tile stands out from the card at 3:1, its initials at 4.5:1", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=avatars&theme=dark");

    const tiles: Locator = page.locator(
      '[data-testid^="avatar-"][data-kind="team"] div.bg-gradient-to-br',
    );
    const count: number = await tiles.count();
    expect(count).toBeGreaterThanOrEqual(5);

    for (let index: number = 0; index < count; index++) {
      const tile: Locator = tiles.nth(index);
      const surface: Rgba = await cardBackground(tile);
      const stops: Array<Rgba> = coloursIn(
        await styleOf(tile, "background-image"),
      );

      expect(stops.length).toBeGreaterThanOrEqual(2);

      for (const stop of stops) {
        expect(contrast(stop, surface)).toBeGreaterThanOrEqual(3);
        expect(
          contrast(colourOf(await styleOf(tile, "color")), stop),
        ).toBeGreaterThanOrEqual(4.5);
      }
    }

    await screenshot(page, "avatars-dark-1280");
  });

  test("and in the light theme a team is still a dark tile", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=avatars");

    const tile: Locator = page
      .locator(
        '[data-testid^="avatar-"][data-kind="team"] div.bg-gradient-to-br',
      )
      .first();

    for (const stop of coloursIn(await styleOf(tile, "background-image"))) {
      // slate-700 to slate-900: 0.052 and 0.009.
      expect(luminance(stop)).toBeLessThan(0.06);
    }

    await screenshot(page, "avatars-1280");
  });
});

/*
 * Radios and checkboxes. In the dark scheme the browser drew its own: flat
 * neutral-grey discs and squares on the slate card, the choice cards' radios
 * (ChoiceRows) reading as holes in it. The dark theme draws them in its own
 * colours (Theme.css): an unchecked one is the card with the strong border,
 * a checked one is filled with the brand indigo and carries a white dot or
 * tick. The light theme keeps the browser's own.
 */
test.describe("radios and checkboxes in the dark theme are the theme's own", () => {
  const CHOICES: Array<string> = [
    "choice-light",
    "choice-dark",
    "choice-system",
  ];

  // What a control sits on: its nearest ancestor that paints a background.
  async function surfaceBehind(inside: Locator): Promise<Rgba> {
    return colourOf(
      await inside.evaluate((element: Element): string => {
        let ancestor: Element | null = element.parentElement;

        while (ancestor) {
          const colour: string =
            window.getComputedStyle(ancestor).backgroundColor;

          if (colour !== "rgba(0, 0, 0, 0)" && colour !== "transparent") {
            return colour;
          }

          ancestor = ancestor.parentElement;
        }

        return window.getComputedStyle(document.body).backgroundColor;
      }),
    );
  }

  // Indigo-500, the filled state, and slate-500, the theme's strong border.
  const INDIGO_500: string = "rgb(99, 102, 241)";
  const SLATE_500: string = "rgb(100, 116, 139)";

  test("an unchecked radio is the card with a border, a checked one indigo with a white dot", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=choices&theme=dark");

    for (const id of CHOICES) {
      const radio: Locator = page.getByTestId(id);
      const isChecked: boolean = await radio.isChecked();

      expect([id, await styleOf(radio, "appearance")]).toEqual([id, "none"]);
      expect([id, await styleOf(radio, "border-radius")]).toEqual([
        id,
        "9999px",
      ]);

      const box: { width: number; height: number } | null =
        await radio.boundingBox();
      expect([id, box?.width, box?.height]).toEqual([id, 16, 16]);

      if (isChecked) {
        expect([id, await styleOf(radio, "background-color")]).toEqual([
          id,
          INDIGO_500,
        ]);
        expect(await styleOf(radio, "background-image")).toContain("svg");
        // The fill stands out from the card at 3:1, as a control must.
        expect(
          contrast(
            colourOf(await styleOf(radio, "background-color")),
            await surfaceBehind(radio),
          ),
        ).toBeGreaterThanOrEqual(3);
      } else {
        expect(colourOf(await styleOf(radio, "background-color"))).toEqual(
          await surfaceBehind(radio),
        );
        expect([id, await styleOf(radio, "border-top-color")]).toEqual([
          id,
          SLATE_500,
        ]);
        expect(
          contrast(
            colourOf(await styleOf(radio, "border-top-color")),
            await surfaceBehind(radio),
          ),
        ).toBeGreaterThanOrEqual(3);
      }
    }

    expect(await page.getByTestId("choice-dark").isChecked()).toBe(true);
    await screenshot(page, "choices-dark-1280");
  });

  test("a radio keeps its place beside its title: margins and sizes stay the component's", async ({
    page,
  }: {
    page: Page;
  }) => {
    const offsets: Record<string, number> = {};

    for (const theme of ["light", "dark"]) {
      await open(
        page,
        theme === "dark" ? "section=choices&theme=dark" : "section=choices",
      );

      const radio: Locator = page.getByTestId("choice-light");
      const title: Locator = page
        .getByTestId("choice-light-row")
        .getByText("Light", { exact: true });

      const [radioBox, titleBox] = await boxesInOneFrame([radio, title]);

      offsets[theme] =
        radioBox!.y +
        radioBox!.height / 2 -
        (titleBox!.y + titleBox!.height / 2);
    }

    // The dot sits on the title's line in both themes, not a pixel apart.
    expect(Math.abs(offsets["dark"]! - offsets["light"]!)).toBeLessThan(0.5);
    expect(Math.abs(offsets["dark"]!)).toBeLessThan(3);
  });

  test("picking another choice moves the indigo fill to it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=choices&theme=dark");

    await page.getByTestId("choice-system").check();

    expect(await page.getByTestId("choice-system").isChecked()).toBe(true);
    expect(
      await styleOf(page.getByTestId("choice-system"), "background-color"),
    ).toBe(INDIGO_500);
    expect(
      colourOf(
        await styleOf(page.getByTestId("choice-dark"), "background-color"),
      ),
    ).toEqual(await surfaceBehind(page.getByTestId("choice-dark")));
  });

  test("the keyboard's focus is an indigo ring, not the browser's white box", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=choices&theme=dark");

    await page.getByTestId("choice-dark").focus();
    await page.keyboard.press("ArrowDown");

    const focused: Locator = page.getByTestId("choice-system");

    await expect(focused).toBeFocused();
    expect(await styleOf(focused, "outline-style")).toBe("solid");
    expect(await styleOf(focused, "outline-color")).toBe("rgb(129, 140, 248)");
    await screenshot(page, "choices-dark-focus-1280");
  });

  test("a locked choice fades, picked or not", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=choices&theme=dark");

    for (const id of CHOICES) {
      const radio: Locator = page.getByTestId(`locked-${id}`);

      await expect(radio).toBeDisabled();
      expect([id, await styleOf(radio, "opacity")]).toEqual([id, "0.5"]);
    }

    expect(
      await styleOf(page.getByTestId("locked-choice-dark"), "background-color"),
    ).toBe(INDIGO_500);
  });

  test("checkboxes: the card with a border, indigo with a white tick, a dash when partly ticked", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=choices&theme=dark");

    // Checkbox puts its test id on the box itself.
    const ticked: Locator = page.getByTestId("checkbox-ticked");
    const unticked: Locator = page.getByTestId("checkbox-unticked");
    const partly: Locator = page.getByTestId("checkbox-partly");

    for (const box of [ticked, unticked, partly]) {
      expect(await styleOf(box, "appearance")).toBe("none");
      expect(await styleOf(box, "border-radius")).toBe("4px");
    }

    expect(await styleOf(ticked, "background-color")).toBe(INDIGO_500);
    expect(await styleOf(ticked, "background-image")).toContain("svg");
    expect(colourOf(await styleOf(unticked, "background-color"))).toEqual(
      await surfaceBehind(unticked),
    );
    expect(await styleOf(unticked, "border-top-color")).toBe(SLATE_500);
    expect(await styleOf(partly, "background-color")).toBe(INDIGO_500);
    expect(await styleOf(partly, "background-image")).toContain("svg");

    // Ticking and unticking moves the fill with it.
    await ticked.click();
    expect(colourOf(await styleOf(ticked, "background-color"))).toEqual(
      await surfaceBehind(ticked),
    );
    await ticked.click();
    expect(await styleOf(ticked, "background-color")).toBe(INDIGO_500);

    await screenshot(page, "checkboxes-dark-1280");
  });

  test("the light theme keeps the browser's own radios and checkboxes", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=choices");

    expect(await styleOf(page.getByTestId("choice-dark"), "appearance")).toBe(
      "auto",
    );
    expect(
      await styleOf(page.getByTestId("checkbox-ticked"), "appearance"),
    ).toBe("auto");
    await screenshot(page, "choices-1280");
  });

  test("a phone draws them the same, with nothing past the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await open(page, "section=choices&theme=dark");

    const box: { width: number; height: number } | null = await page
      .getByTestId("choice-dark")
      .boundingBox();

    expect([box?.width, box?.height]).toEqual([16, 16]);
    await expectNoSidewaysScroll(page);
    await screenshot(page, "choices-dark-390");
  });
});

/*
 * A RULE'S CONDITIONS, LAID OUT BY THEIR OWN WIDTH (RuleCriteriaRowLayout).
 *
 * A condition's row - "If [Incident Title] [Does not match pattern]
 * [^staging-]" - went onto one line at the window's 1024px, so in a dialog
 * beside its steps (478px of conditions at any window) the reminder rule's
 * Match step squeezed its pickers to "Lab..." and "H..." (#5282). Each row
 * now reads the width of its list of conditions: on a phone the word and
 * the remove button take a line over full-width pickers; beside a dialog's
 * steps one picker a line; in a dialog with no steps the field and the
 * operator side by side over the value; on a page one line. The gallery
 * draws the builder at each of those widths (?section=rules), with the
 * longest operator there is.
 */
interface ConditionCell {
  left: number;
  right: number;
  top: number;
  bottom: number;
  width: number;
}

interface ConditionRow {
  connector: ConditionCell;
  field: ConditionCell;
  operator: ConditionCell;
  value: ConditionCell;
  remove: ConditionCell;
  // Each picker's chosen value cut short ("Does not match patt...").
  cutWords: Array<string>;
}

// Every condition of one gallery entry, read in one go once drawn.
async function readConditions(
  page: Page,
  name: string,
): Promise<Array<ConditionRow>> {
  const entry: Locator = page.getByTestId(`rules-${name}`);

  await expect(entry.getByTestId("rule-criteria-row-1")).toBeVisible();

  return await entry.evaluate((element: Element): Array<ConditionRow> => {
    const read: (cell: Element) => ConditionCell = (
      cell: Element,
    ): ConditionCell => {
      const box: DOMRect = cell.getBoundingClientRect();
      return {
        left: Math.round(box.left),
        right: Math.round(box.right),
        top: Math.round(box.top),
        bottom: Math.round(box.bottom),
        width: Math.round(box.width),
      };
    };

    return Array.from(
      element.querySelectorAll("[data-testid^='rule-criteria-row-']"),
    ).map((row: Element): ConditionRow => {
      const cells: Array<Element> = Array.from(row.children);

      return {
        connector: read(cells[0] as Element),
        field: read(cells[1] as Element),
        operator: read(cells[2] as Element),
        value: read(cells[3] as Element),
        remove: read(cells[4] as Element),
        /*
         * A picker's value is cut where its words are wider than the box
         * that shows them. Its scrollWidth does not say so (it reads the
         * box's own width, ellipsis or not): the words are measured by
         * their own text.
         */
        cutWords: Array.from(row.querySelectorAll(".ou-select__single-value"))
          .filter((value: Element): boolean => {
            const words: Range = document.createRange();
            words.selectNodeContents(value.firstChild || value);
            return words.getBoundingClientRect().width > value.clientWidth + 1;
          })
          .map((value: Element): string => {
            return value.textContent || "";
          }),
      };
    });
  });
}

test.describe("a rule's conditions at every width", () => {
  test("on a phone: the word and the remove button on a line, then the field, the operator and the value at the row's full width", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=rules");

    for (const row of await readConditions(page, "phone")) {
      expect(row.remove.top).toBe(row.connector.top);
      expect(row.field.top).toBeGreaterThanOrEqual(row.connector.bottom);
      expect(row.operator.top).toBeGreaterThanOrEqual(row.field.bottom);
      expect(row.value.top).toBeGreaterThanOrEqual(row.operator.bottom);
      // The pickers start where the word does, and take the row's width.
      expect(row.field.left).toBe(row.connector.left);
      expect(row.field.width).toBe(row.operator.width);
      expect(row.field.width).toBe(row.value.width);
      expect(row.field.right).toBe(row.remove.right);
      expect(row.cutWords).toEqual([]);
    }
  });

  test("in a dialog beside its steps: one picker a line, after the word, the remove button at the first line's end - the Match step's 'Lab...' and 'H...' whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=rules");

    for (const row of await readConditions(page, "dialog")) {
      expect(row.field.top).toBe(row.connector.top);
      expect(row.remove.top).toBe(row.connector.top);
      expect(row.field.left).toBeGreaterThan(row.connector.right);
      expect(row.remove.left).toBeGreaterThan(row.field.right);
      expect(row.operator.top).toBeGreaterThanOrEqual(row.field.bottom);
      expect(row.value.top).toBeGreaterThanOrEqual(row.operator.bottom);
      expect(row.operator.left).toBe(row.field.left);
      expect(row.value.left).toBe(row.field.left);
      // Wide enough for the longest operator, whole.
      expect(row.operator.width).toBeGreaterThanOrEqual(240);
      expect(row.cutWords).toEqual([]);
    }
  });

  test("in a dialog with no steps: the field and the operator side by side, the value under both", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=rules");

    for (const row of await readConditions(page, "wide-dialog")) {
      expect(row.field.top).toBe(row.connector.top);
      expect(row.operator.top).toBe(row.connector.top);
      expect(row.remove.top).toBe(row.connector.top);
      expect(row.operator.left).toBeGreaterThan(row.field.right);
      expect(row.value.top).toBeGreaterThanOrEqual(row.field.bottom);
      // From the field's start to the operator's end.
      expect(row.value.left).toBe(row.field.left);
      expect(row.value.right).toBe(row.operator.right);
      expect(row.cutWords).toEqual([]);
    }
  });

  test("on a page: one line - the word, the field, the operator, the value and the remove button", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=rules");

    for (const row of await readConditions(page, "page")) {
      for (const cell of [row.field, row.operator, row.value, row.remove]) {
        expect(cell.top).toBe(row.connector.top);
      }
      expect(row.field.left).toBeGreaterThan(row.connector.right);
      expect(row.operator.left).toBeGreaterThan(row.field.right);
      expect(row.value.left).toBeGreaterThan(row.operator.right);
      expect(row.remove.left).toBeGreaterThan(row.value.right);
      expect(row.cutWords).toEqual([]);
    }

    await screenshot(page, "rule-conditions-every-width-1280");
  });

  test("the layout follows the room, not the window: at 1280 every width draws its own", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=rules");

    const lines: Array<number> = [];

    for (const name of ["phone", "dialog", "wide-dialog", "page"]) {
      const row: ConditionRow = (await readConditions(page, name))[0]!;
      const tops: Set<number> = new Set<number>(
        [row.field, row.operator, row.value].map(
          (cell: ConditionCell): number => {
            return cell.top;
          },
        ),
      );
      lines.push(tops.size);
    }

    // Three lines of pickers, three, two, one.
    expect(lines).toEqual([3, 3, 2, 1]);
  });

  test("on a 390px phone every entry is a phone's: nothing past the screen", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await open(page, "section=rules");

    for (const name of ["phone", "dialog", "wide-dialog", "page"]) {
      for (const row of await readConditions(page, name)) {
        expect(row.remove.top).toBe(row.connector.top);
        expect(row.field.top).toBeGreaterThanOrEqual(row.connector.bottom);
        expect(row.cutWords).toEqual([]);
      }
    }

    await expectNoSidewaysScroll(page);
    await screenshot(page, "rule-conditions-390");
  });

  test("right to left the word is at the right and the remove button at the left (?lang=fa)", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "section=rules&lang=fa");

    for (const row of (await readConditions(page, "dialog")).concat(
      await readConditions(page, "page"),
    )) {
      expect(row.connector.left).toBeGreaterThan(row.field.right);
      expect(row.remove.right).toBeLessThan(row.field.left);
      expect(row.cutWords).toEqual([]);
    }

    // Beside a dialog's steps, one picker a line there too.
    for (const row of await readConditions(page, "dialog")) {
      expect(row.operator.top).toBeGreaterThanOrEqual(row.field.bottom);
      expect(row.operator.right).toBe(row.field.right);
    }

    await screenshot(page, "rule-conditions-fa-1280");
  });

  /*
   * Add condition is an outline button that starts where the pickers do
   * (#9116): it adds a row to them, and is not the form's action. It was a
   * tinted indigo button under the word "If", the one coloured button of a
   * rule's dialog.
   */
  test("Add condition is an outline button, under the pickers' start, both directions", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const lang of ["en", "fa"]) {
      await open(page, `section=rules&lang=${lang}`);

      for (const name of ["phone", "dialog", "wide-dialog", "page"]) {
        const entry: Locator = page.getByTestId(`rules-${name}`);
        await expect(entry.getByTestId("rule-criteria-row-1")).toBeVisible();
        const drawn: {
          field: { left: number; right: number };
          add: {
            x: number;
            width: number;
            background: string;
            border: string;
          };
        } = await entry.evaluate((element: Element) => {
          const row: Element = element.querySelector(
            "[data-testid^='rule-criteria-row-']",
          )!;
          const fieldRect: DOMRect = (
            row.children[1] as Element
          ).getBoundingClientRect();
          const addElement: Element = element.querySelector(
            "[data-testid='rule-criteria-add']",
          )!;
          const addRect: DOMRect = addElement.getBoundingClientRect();
          const style: CSSStyleDeclaration = getComputedStyle(addElement);

          return {
            field: {
              left: Math.round(fieldRect.left),
              right: Math.round(fieldRect.right),
            },
            add: {
              x: addRect.left,
              width: addRect.width,
              background: style.backgroundColor,
              border: style.borderTopColor,
            },
          };
        });

        // A white fill and a grey edge: not the tinted indigo it was.
        expect([name, drawn.add.background]).toEqual([
          name,
          "rgb(255, 255, 255)",
        ]);
        expect([name, drawn.add.border]).not.toEqual([
          name,
          "rgba(0, 0, 0, 0)",
        ]);

        const start: number =
          lang === "fa"
            ? Math.round(drawn.add.x + drawn.add.width)
            : Math.round(drawn.add.x);
        const pickersStart: number =
          lang === "fa" ? drawn.field.right : drawn.field.left;

        expect([lang, name, Math.abs(start - pickersStart) <= 1]).toEqual([
          lang,
          name,
          true,
        ]);
      }
    }
  });

  test("in the dark theme (?theme=dark)", async ({ page }: { page: Page }) => {
    await open(page, "section=rules&theme=dark");

    for (const row of await readConditions(page, "dialog")) {
      expect(row.cutWords).toEqual([]);
    }

    await screenshot(page, "rule-conditions-dark-1280");
  });
});

/*
 * A metric chart's title row and its value axis, measured (#8048, #8049).
 *
 * The zoom hint on a chart's title row never gave way: on a 390px phone in
 * Russian its words ("Выделите область, чтобы приблизить") took the row and
 * the Kubernetes Control Plane's etcd titles read "Размер…" - and a finger
 * neither drags a zoom box nor double-clicks. A request rate was written
 * "100 req per Second" on a 64px value axis: every tick broke over two
 * lines and the top one was cut at the card's edge.
 *
 * The charts are the production ChartGroup, in its cards and its card-less
 * stack, on a zoomable page (?section=charts), with an API server request
 * rate whose ticks run past 1.8K req/s.
 */
interface ChartRow {
  title: string;
  titleWhole: boolean;
  hintShown: boolean;
  hintWhole: boolean;
  hintBesideTitle: boolean;
  hintUnderTitle: boolean;
}

async function chartRows(page: Page): Promise<Array<ChartRow>> {
  return await page
    .getByTestId("chart-title-row")
    .evaluateAll((rows: Array<Element>): Array<ChartRow> => {
      return rows.map((row: Element): ChartRow => {
        const heading: HTMLElement = row.querySelector("h2, h3") as HTMLElement;
        const hint: HTMLElement | null = row.querySelector(
          '[data-testid="time-range-zoom-hint"]',
        );
        const titleBox: DOMRect = heading.getBoundingClientRect();
        const hintBox: DOMRect | null = hint
          ? hint.getBoundingClientRect()
          : null;
        const hintShown: boolean = Boolean(
          hint && window.getComputedStyle(hint).display !== "none",
        );

        return {
          title: heading.textContent || "",
          // Whole: its text is no wider than its box, so nothing is cut.
          titleWhole: heading.scrollWidth <= heading.clientWidth + 1,
          hintShown: hintShown,
          hintWhole: Boolean(
            hint && hintShown && hint.scrollWidth <= hint.clientWidth + 1,
          ),
          hintBesideTitle: Boolean(
            hintShown &&
              hintBox &&
              Math.abs(
                hintBox.top +
                  hintBox.height / 2 -
                  (titleBox.top + titleBox.height / 2),
              ) < 6,
          ),
          hintUnderTitle: Boolean(
            hintShown && hintBox && hintBox.top >= titleBox.bottom - 1,
          ),
        };
      });
    });
}

interface AxisTick {
  text: string;
  lines: number;
  cutAtLeft: boolean;
}

/*
 * The value axis's ticks: the chart library draws every tick label in a layer
 * of its own, the value axis's ending at the axis (text-anchor end).
 */
const VALUE_AXIS_TICKS: string =
  'text.recharts-cartesian-axis-tick-value[text-anchor="end"]';

// Every value axis tick on the page: how many lines it takes, and whether it starts off the chart.
async function valueAxisTicks(page: Page): Promise<Array<AxisTick>> {
  return await page
    .locator(VALUE_AXIS_TICKS)
    .evaluateAll((ticks: Array<Element>): Array<AxisTick> => {
      return ticks.map((tick: Element): AxisTick => {
        const svg: SVGSVGElement | null = (tick as SVGElement).ownerSVGElement;
        const left: number = svg ? svg.getBoundingClientRect().left : 0;

        return {
          text: tick.textContent || "",
          lines: Math.max(1, tick.querySelectorAll("tspan").length),
          cutAtLeft: tick.getBoundingClientRect().left < left - 0.5,
        };
      });
    });
}

async function openCharts(page: Page, query: string): Promise<void> {
  await open(page, `section=charts&${query}`);
  await expect(page.getByTestId("section-charts")).toBeVisible();
  await expect(page.locator(VALUE_AXIS_TICKS).first()).toBeVisible();
}

test.describe("a chart's title row and its value axis", () => {
  test("on a 390px phone in Russian: no hint, every title whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 390, height: 900 });
    await openCharts(page, "lang=ru&zoomed=1");

    const rows: Array<ChartRow> = await chartRows(page);
    expect(rows.length).toBe(6);
    for (const row of rows) {
      expect(row).toMatchObject({ titleWhole: true, hintShown: false });
    }
    expect(
      rows.map((row: ChartRow): string => {
        return row.title;
      }),
    ).toContain("Размер базы данных");
    await expectNoSidewaysScroll(page);
    await screenshot(page, "chart-title-rows-ru-390");
  });

  test("at 1280 in English, the hint sits beside each title, both whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openCharts(page, "");

    for (const row of await chartRows(page)) {
      expect(row).toMatchObject({
        titleWhole: true,
        hintShown: true,
        hintWhole: true,
        hintBesideTitle: true,
      });
    }
    await expect(page.getByText("Drag to zoom").first()).toBeVisible();
    await screenshot(page, "chart-title-rows-en-1280");
  });

  test("at 1024 in French while zoomed, a hint too long for the row goes under the title, and the title stays whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize({ width: 1024, height: 900 });
    await openCharts(page, "lang=fr&zoomed=1");

    const rows: Array<ChartRow> = await chartRows(page);
    for (const row of rows) {
      expect(row.titleWhole).toBe(true);
      expect(row.hintShown).toBe(true);
      // Beside the title when it fits, under it when it does not: never over it.
      expect(row.hintBesideTitle || row.hintUnderTitle).toBe(true);
    }
    // The two-column cards have no room for both: the hint went under.
    expect(
      rows.some((row: ChartRow): boolean => {
        return row.hintUnderTitle;
      }),
    ).toBe(true);
    await screenshot(page, "chart-title-rows-fr-1024-zoomed");
  });

  test("no value axis tick wraps or is cut, at 1280 and 390, the rate written req/s", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const width of [1280, 390]) {
      await page.setViewportSize({ width: width, height: 900 });
      await openCharts(page, "");

      const ticks: Array<AxisTick> = await valueAxisTicks(page);
      expect(ticks.length).toBeGreaterThan(6);
      for (const tick of ticks) {
        expect({ width, ...tick }).toEqual({
          width,
          text: tick.text,
          lines: 1,
          cutAtLeft: false,
        });
        expect(tick.text).not.toContain("per");
      }
      expect(
        ticks.some((tick: AxisTick): boolean => {
          // The rate held to its figure (#8748).
          return tick.text.endsWith(`K${NO_BREAK_SPACE}req/s`);
        }),
      ).toBe(true);
    }
  });
});

test.describe("on a touch screen the size of a tablet", () => {
  test.use({
    hasTouch: true,
    isMobile: true,
    viewport: { width: 820, height: 1180 },
  });

  test("no chart names a drag a finger cannot make", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openCharts(page, "");

    // A screen with no hover: the hint's rule is the one that applies.
    expect(
      await page.evaluate((): boolean => {
        return window.matchMedia("(hover: none)").matches;
      }),
    ).toBe(true);
    for (const row of await chartRows(page)) {
      expect(row).toMatchObject({ titleWhole: true, hintShown: false });
    }
  });
});

/*
 * The fixture loads its locales as the Dashboard does (#8645). It imported
 * German, Japanese, Persian and Chinese whole, parsed on every page load of
 * every test. English is in the bundle now, and each other language a chunk
 * of its own, loaded only by a page drawn in it
 * (SuiteHelpers/FixtureLocales.js), built as the Dashboard ships it
 * (SuiteHelpers/FixtureLocalesBuild.js).
 */
describePageLanguages({
  languages: ["de", "ja", "fa", "zh-CN"],
  address: (language: string): string => {
    return `${ROUTE}?section=buttons${language === "en" ? "" : `&lang=${language}`}`;
  },
});

/*
 * #9136: with the keyboard alone, a person can choose a tab, open an item
 * in the header's notification bell and go back to a finished step of a
 * form - each was a div or li with only a click - and a screen reader
 * names each tab panel by its tab. Under a finger, the tabs and steps are
 * 44px targets and attribute chips wrap on a 390px phone.
 */
async function openKeyboard(page: Page, query: string = ""): Promise<void> {
  await open(page, `section=keyboard${query}`);
  await expect(page.getByTestId("section-keyboard")).toBeVisible();
}

// Presses Tab until `target` has the focus, at most `limit` times.
async function tabTo(
  page: Page,
  target: Locator,
  limit: number = 40,
): Promise<void> {
  for (let presses: number = 0; presses < limit; presses++) {
    if (
      await target.evaluate((element: Element): boolean => {
        return element === document.activeElement;
      })
    ) {
      return;
    }

    await page.keyboard.press("Tab");
  }

  await expect(target).toBeFocused();
}

async function focusRingOf(control: Locator): Promise<string> {
  return await control.evaluate((element: Element): string => {
    return window.getComputedStyle(element).getPropertyValue("box-shadow");
  });
}

test.describe("keyboard only", () => {
  test("tabs: each panel is named by its tab, the arrow keys choose, and two rows share no id", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const rules: Locator = page.getByRole("tablist", {
      name: "Incident On-Call Rules",
    });
    const methods: Locator = page.getByRole("tablist", {
      name: "Notification Methods",
    });

    await expect(rules).toBeVisible();
    await expect(methods).toBeVisible();

    // A name with a space still names its panel.
    await expect(
      page.getByRole("tabpanel", { name: "Incident Rules" }),
    ).toHaveText("Rules for incidents.");

    const first: Locator = rules.getByRole("tab", { name: "Incident Rules" });

    await tabTo(page, first);
    expect(await focusRingOf(first)).not.toBe("none");

    await page.keyboard.press("ArrowRight");
    await expect(
      rules.getByRole("tab", { name: "Episode Rules" }),
    ).toBeFocused();
    await expect(
      page.getByRole("tabpanel", { name: "Episode Rules" }),
    ).toHaveText("Rules for episodes.");

    // Tab leaves the row for its panel, not for the next tab.
    await page.keyboard.press("Tab");
    await expect(
      page.getByRole("tabpanel", { name: "Episode Rules" }),
    ).toBeFocused();

    const ids: Array<string> = await page
      .getByTestId("section-keyboard")
      .evaluate((section: Element): Array<string> => {
        return Array.from(section.querySelectorAll("[id]")).map(
          (element: Element): string => {
            return element.id;
          },
        );
      });

    expect(new Set(ids).size).toBe(ids.length);
    for (const id of ids) {
      expect(id).not.toMatch(/\s/);
    }
  });

  test("the notification bell: Tab reaches an item, Enter opens it, Escape closes the panel", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const bell: Locator = page.getByRole("button", {
      name: "View notifications",
    });

    await tabTo(page, bell);
    await page.keyboard.press("Enter");

    const item: Locator = page.getByRole("button", {
      name: "2 Active Incidents",
    });

    await page.keyboard.press("Tab");
    await expect(item).toBeFocused();
    expect(await focusRingOf(item)).not.toBe("none");

    await page.keyboard.press("Enter");
    await expect(page.getByTestId("keyboard-log")).toHaveText(
      "bell:active-incidents",
    );
    await expect(item).toBeHidden();

    // Open again, and leave with Escape: the focus is back on the bell.
    await bell.focus();
    await page.keyboard.press("Space");
    await page.keyboard.press("Tab");
    await expect(item).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(item).toBeHidden();
    await expect(bell).toBeFocused();
  });

  /*
   * "Finish setting up your notifications" (#7040), as the Dashboard's
   * header draws it in the real bell: under On-Call, amber, with why under
   * its title and Hide beside it - one box, two buttons, neither inside
   * the other - on a laptop and on a phone, light and dark.
   */
  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 390] as const) {
      test(`the bell's setup item reads, opens and hides at ${width} (${theme})`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width: width, height: 900 });
        await openKeyboard(page, theme === "dark" ? "&theme=dark" : "");

        await page.getByRole("button", { name: "View notifications" }).click();

        const box: Locator = page.getByTestId(
          "notification-bell-item-notificationSetup-box",
        );

        await expect(box).toBeVisible();
        await expect(box).toContainText("Finish setting up your notifications");
        await expect(
          page.getByTestId(
            "notification-bell-item-notificationSetup-description",
          ),
        ).toHaveText("Nothing can reach you yet.");

        // Under On-Call, after the duty it is about.
        const onCallHeading: Locator = page.getByText("On-Call", {
          exact: true,
        });
        const onCallItem: Locator = page.getByRole("button", {
          name: "You are on call",
        });
        const [headingBox, onCallItemBox, setupBox] = (await boxesInOneFrame([
          onCallHeading,
          onCallItem,
          box,
        ])) as [FrameBox, FrameBox, FrameBox];

        expect(onCallItemBox.y).toBeGreaterThan(headingBox.y);
        expect(setupBox.y).toBeGreaterThan(onCallItemBox.y);

        // Hide is a button of its own, a finger's size under a finger, inside the panel.
        const hide: Locator = page.getByTestId(
          "notification-bell-item-notificationSetup-dismiss",
        );
        const [hideBox, panelBox] = (await boxesInOneFrame([hide, box])) as [
          FrameBox,
          FrameBox,
        ];

        expect(hideBox.x + hideBox.width).toBeLessThanOrEqual(
          panelBox.x + panelBox.width + 1,
        );
        expect(hideBox.width).toBeGreaterThanOrEqual(20);

        // The page never scrolls sideways, on a phone neither.
        await expectNoSidewaysScroll(page);

        await screenshot(page, `bell-setup-item-${width}-${theme}`, {
          fullPage: false,
        });

        await hide.click();
        await expect(page.getByTestId("keyboard-log")).toHaveText(
          "bell-hide:notificationSetup",
        );
      });
    }
  }

  /*
   * axe's rules on everything the section draws - the tabs and their
   * panels, the bell with its panel open, a form's steps, the chips and
   * the CSV drop area - light and dark, on a laptop and a phone
   * (SuiteHelpers/Axe, #10297).
   */
  for (const theme of ["light", "dark"] as const) {
    for (const width of [1280, 390] as const) {
      test(`axe finds no broken rule in the section, its bell open, at ${width} (${theme})`, async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width: width, height: 900 });
        await openKeyboard(page, theme === "dark" ? "&theme=dark" : "");

        await expectNoAxeViolations(page, {
          include: ['[data-testid="section-keyboard"]'],
          message: `?section=keyboard at ${width} (${theme})`,
        });

        await page.getByRole("button", { name: "View notifications" }).click();
        await expect(
          page.getByRole("button", { name: "2 Active Incidents" }),
        ).toBeVisible();
        await expectNoAxeViolations(page, {
          include: ['[data-testid="bell-holder"]'],
          message: `the bell's panel at ${width} (${theme})`,
        });
      });
    }
  }

  test("a form's steps: a finished step is reached with Tab and opened with Enter or Space", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const finished: Locator = page.getByRole("button", {
      name: "Monitor Info",
    });

    // The step being filled in and the one ahead are not buttons.
    await expect(
      page.getByRole("button", { name: "Criteria", exact: true }),
    ).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "Notifications", exact: true }),
    ).toHaveCount(0);

    await tabTo(page, finished);
    expect(await focusRingOf(finished)).not.toBe("none");

    await page.keyboard.press("Space");
    await expect(page.getByTestId("keyboard-log")).toHaveText(
      "step:monitor-info",
    );
    await expect(page.getByText("Monitor Info")).toHaveAttribute(
      "class",
      /text-indigo-600/,
    );
  });

  // #9223: a cell's help was a dialog opened by a click on the cell.
  test("a table cell's help: Tab reaches its (i), focus shows the words, Escape hides them", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const help: Locator = page
      .getByTestId("keyboard-table")
      .getByRole("button", { name: "About Quota" });

    await tabTo(page, help, 80);
    expect(await focusRingOf(help)).not.toBe("none");
    await expect(page.getByRole("tooltip")).toHaveText(
      "Counted since the first of the month.",
    );

    await page.keyboard.press("Escape");
    await expect(page.getByRole("tooltip")).toBeHidden();
    await expect(help).toBeFocused();
    await expect(page.getByRole("dialog")).toHaveCount(0);
  });

  // #9222: the diagram's bands and addresses answered only a click.
  test("a network diagram: Tab reaches a band and an address, Enter and Space press them, the focus is drawn", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const band: Locator = page.getByRole("button", {
      name: /^10\.0\.0\.5 to 10\.0\.0\.9: /,
    });

    await tabTo(page, band, 100);
    const outline: string = await band.evaluate((element: Element): string => {
      return window.getComputedStyle(element).getPropertyValue("outline-style");
    });
    expect(outline).not.toBe("none");

    await page.keyboard.press("Enter");
    await expect(page.getByTestId("keyboard-log")).toHaveText(
      "conversation:10.0.0.5>10.0.0.9",
    );

    const receiver: Locator = page.getByRole("button", {
      name: /^8\.8\.8\.8 received /,
    });

    await tabTo(page, receiver, 20);
    await page.keyboard.press("Space");
    await expect(page.getByTestId("keyboard-log")).toContainText(
      "destination:8.8.8.8",
    );
  });
});

/*
 * #9224: the CSV upload said "drag and drop" and took no drop; the browser
 * opened the file instead. A dropped file is read now, the area lights up
 * under a drag, and anything but a .csv is refused out loud.
 */
async function dropFiles(
  page: Page,
  target: Locator,
  files: Array<{ name: string; text: string }>,
): Promise<void> {
  const transfer: JSHandle<DataTransfer> = await page.evaluateHandle(
    (list: Array<{ name: string; text: string }>): DataTransfer => {
      const data: DataTransfer = new DataTransfer();
      for (const file of list) {
        data.items.add(new File([file.text], file.name, { type: "text/csv" }));
      }
      return data;
    },
    files,
  );

  await target.dispatchEvent("dragenter", { dataTransfer: transfer });
  await target.dispatchEvent("dragover", { dataTransfer: transfer });
  await target.dispatchEvent("drop", { dataTransfer: transfer });
}

test.describe("the CSV upload area", () => {
  const CSV_TEXT: string =
    "Email,Name\nada@example.com,Ada\ngrace@example.com,Grace\n";

  test("a dragged file lights the area, and a dropped CSV is read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const dropArea: Locator = page.getByTestId("csv-file-upload-area");
    await dropArea.scrollIntoViewIfNeeded();
    await expect(dropArea).toContainText(
      "Click to upload CSV or drag and drop",
    );

    const transfer: JSHandle<DataTransfer> = await page.evaluateHandle(
      (): DataTransfer => {
        const data: DataTransfer = new DataTransfer();
        data.items.add(new File(["x"], "people.csv", { type: "text/csv" }));
        return data;
      },
    );
    await dropArea.dispatchEvent("dragenter", { dataTransfer: transfer });
    await expect(dropArea).toHaveAttribute("data-dragging", "true");
    await expect(dropArea).toContainText("Drop the CSV file to upload it");
    await screenshot(page, "csv-dragging", { fullPage: false });
    await dropArea.dispatchEvent("dragleave", { dataTransfer: transfer });
    await expect(dropArea).not.toHaveAttribute("data-dragging", "true");

    await dropFiles(page, dropArea, [{ name: "people.csv", text: CSV_TEXT }]);
    await expect(page.getByTestId("keyboard-log")).toHaveText("csv:2");
    await expect(
      page.getByText("people.csv - 2 rows ready to import"),
    ).toBeVisible();
    await expect(dropArea).not.toHaveAttribute("data-dragging", "true");
  });

  test("a file that is not a CSV is refused by name, and nothing is read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const dropArea: Locator = page.getByTestId("csv-file-upload-area");
    await dropFiles(page, dropArea, [{ name: "report.xlsx", text: "x" }]);

    await expect(page.getByRole("alert")).toContainText(
      "report.xlsx is not a CSV file. Choose or drop a file that ends in .csv.",
    );
    await expect(page.getByTestId("keyboard-log")).toHaveText("");
  });

  test("the keyboard reaches the area: its focus rings it, and a chosen CSV is read", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openKeyboard(page);

    const dropArea: Locator = page.getByTestId("csv-file-upload-area");
    const input: Locator = dropArea.locator("input[type=file]");

    await tabTo(page, input, 120);
    expect(await focusRingOf(dropArea)).not.toBe("none");

    await input.setInputFiles({
      name: "people.csv",
      mimeType: "text/csv",
      buffer: Buffer.from(CSV_TEXT),
    });
    await expect(page.getByTestId("keyboard-log")).toHaveText("csv:2");
  });
});

test.describe("on a 390px touch phone", () => {
  test.use({
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    isMobile: true,
  });

  for (const theme of ["light", "dark"]) {
    test(`tabs and steps are 44px targets and the chips wrap, ${theme}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openKeyboard(page, theme === "dark" ? "&theme=dark" : "");

      for (const target of [
        page.getByRole("tab", { name: "Incident Rules" }),
        page.getByRole("tab", { name: "SMS" }),
        page.getByRole("button", { name: "Monitor Info" }),
      ]) {
        const box: { height: number } | null = await target.boundingBox();

        expect(box).not.toBeNull();
        expect(box!.height).toBeGreaterThanOrEqual(44);
      }

      const chips: Locator = page.getByTestId("filter-attribute-chips");
      const row: { x: number; width: number } | null =
        await chips.boundingBox();
      const viewportWidth: number = 390;

      expect(row).not.toBeNull();

      // Every chip is on the screen, the row on more than one line.
      const chipBoxes: Array<FrameBox> = await boxesInOneFrame(
        await chips.getByTestId("filter-attribute-chip").all(),
      );
      const tops: Array<number> = [];

      for (const box of chipBoxes) {
        expect(box.x).toBeGreaterThanOrEqual(0);
        expect(box.x + box.width).toBeLessThanOrEqual(viewportWidth);
        tops.push(Math.round(box.y));
      }

      expect(new Set(tops).size).toBeGreaterThan(1);
      await expect(chips).toContainText(
        "checkout-7d9f8b6c5d-abcde-with-a-long-suffix",
      );

      await expectNoSidewaysScroll(page);
      await screenshot(page, `keyboard-and-touch-390-${theme}`);
    });
  }
});

/*
 * #9245: a stepped edit dialog (Admin Dashboard > Settings > Email > Edit
 * SMTP Config is one) offers Next on its first step and its save on the
 * last, and its step list opens any step. The steps became buttons in
 * #9231; this walks the real BasicFormModal by pointer, by finger and by
 * keyboard so a dialog that loses its Next, its steps or its save fails.
 */
async function openMailServerDialog(page: Page): Promise<Locator> {
  await openKeyboard(page);
  await page.getByRole("button", { name: "Edit SMTP Config" }).click();

  const dialog: Locator = page.getByRole("dialog");

  await expect(dialog.getByPlaceholder("smtp.server.com")).toHaveValue(
    "smtp.example.com",
  );

  return dialog;
}

function nextButtonOf(dialog: Locator): Locator {
  return dialog.getByTestId("modal-footer-next-button");
}

function saveButtonOf(dialog: Locator): Locator {
  return dialog.getByTestId("modal-footer-submit-button");
}

// The control is whole on the screen: not under the fold or off its side.
async function expectOnScreen(page: Page, control: Locator): Promise<void> {
  await control.scrollIntoViewIfNeeded();

  const box: { x: number; y: number; width: number; height: number } | null =
    await control.boundingBox();
  const viewport: { width: number; height: number } | null =
    page.viewportSize();

  expect(box).not.toBeNull();
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.y).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(viewport!.width);
  expect(box!.y + box!.height).toBeLessThanOrEqual(viewport!.height);
}

test.describe("a stepped dialog's Next, steps and save, at 1280 pixels", () => {
  test("the pointer: Next, a step's row anywhere on it, and Save Changes", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openMailServerDialog(page);
    const progress: Locator = dialog.getByRole("navigation", {
      name: "Progress",
    });

    await expect(saveButtonOf(dialog)).toHaveCount(0);
    await expectOnScreen(page, nextButtonOf(dialog));
    await nextButtonOf(dialog).click();

    await expect(dialog.getByPlaceholder("Company, Inc.")).toHaveValue(
      "Example Status",
    );
    await expect(nextButtonOf(dialog)).toHaveCount(0);
    await expectOnScreen(page, saveButtonOf(dialog));

    /*
     * Back to Server by a click near the far corner of its row, not its
     * words: the button fills the row, so no part of it is dead.
     */
    const serverRow: Locator = progress
      .getByRole("listitem")
      .filter({ hasText: "Server" });
    const row: { x: number; y: number; width: number; height: number } | null =
      await serverRow.boundingBox();

    expect(row).not.toBeNull();

    // Each corner of the row is the button's, the far end too (#9245).
    expect(
      await serverRow.evaluate((item: Element): Array<boolean> => {
        const box: DOMRect = item.getBoundingClientRect();
        const button: Element | null = item.querySelector("button");

        return [
          [box.left + 1, box.top + 1],
          [box.right - 1, box.top + 1],
          [box.left + 1, box.bottom - 1],
          [box.right - 1, box.bottom - 1],
        ].map(([x, y]: Array<number>): boolean => {
          const hit: Element | null = document.elementFromPoint(x!, y!);

          return Boolean(button && hit && button.contains(hit));
        });
      }),
    ).toEqual([true, true, true, true]);

    await page.mouse.click(row!.x + row!.width - 2, row!.y + row!.height - 2);
    await expect(dialog.getByPlaceholder("smtp.server.com")).toBeVisible();
    await expect(saveButtonOf(dialog)).toHaveCount(0);

    // The step list opens the last step directly; Save Changes is there.
    await progress.getByRole("button", { name: "Sender" }).click();
    await expectOnScreen(page, saveButtonOf(dialog));
    await expect(saveButtonOf(dialog)).toHaveText("Save Changes");
    await saveButtonOf(dialog).click();

    await expect(page.getByTestId("keyboard-log")).toHaveText(
      "saved:smtp.example.com|Example Status",
    );
    await expect(dialog).toHaveCount(0);
  });

  test("the keyboard: Tab reaches Next, a step and Save Changes, Enter and Space press them", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openMailServerDialog(page);
    const progress: Locator = dialog.getByRole("navigation", {
      name: "Progress",
    });

    await tabTo(page, nextButtonOf(dialog));
    expect(await focusRingOf(nextButtonOf(dialog))).not.toBe("none");
    await page.keyboard.press("Enter");
    await expect(dialog.getByPlaceholder("Company, Inc.")).toBeVisible();

    const server: Locator = progress.getByRole("button", { name: "Server" });

    await tabTo(page, server);
    expect(await focusRingOf(server)).not.toBe("none");
    await page.keyboard.press("Space");
    await expect(dialog.getByPlaceholder("smtp.server.com")).toBeVisible();

    const sender: Locator = progress.getByRole("button", { name: "Sender" });

    await tabTo(page, sender);
    await page.keyboard.press("Enter");
    await expect(dialog.getByPlaceholder("Company, Inc.")).toBeVisible();

    await tabTo(page, saveButtonOf(dialog));
    expect(await focusRingOf(saveButtonOf(dialog))).not.toBe("none");
    await page.keyboard.press("Enter");

    await expect(page.getByTestId("keyboard-log")).toHaveText(
      "saved:smtp.example.com|Example Status",
    );
  });
});

test.describe("a stepped dialog's Next and save, on a 390px touch phone", () => {
  test.use({
    viewport: { width: 390, height: 844 },
    hasTouch: true,
    isMobile: true,
  });

  for (const theme of ["light", "dark"]) {
    test(`a finger: Next, then Save Changes, both on the screen, ${theme}`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await openKeyboard(page, theme === "dark" ? "&theme=dark" : "");
      await page.getByRole("button", { name: "Edit SMTP Config" }).tap();

      const dialog: Locator = page.getByRole("dialog");

      await expect(dialog.getByPlaceholder("smtp.server.com")).toBeVisible();
      // The step list is folded away on a phone: a count says where you are.
      await expect(dialog.getByText("Step 1 of 2")).toBeVisible();
      await expect(saveButtonOf(dialog)).toHaveCount(0);

      await expectOnScreen(page, nextButtonOf(dialog));
      await screenshot(page, `stepped-dialog-390-first-step-${theme}`, {
        fullPage: false,
      });
      await nextButtonOf(dialog).tap();

      await expect(dialog.getByText("Step 2 of 2")).toBeVisible();
      await expect(dialog.getByPlaceholder("Company, Inc.")).toBeVisible();
      await expectOnScreen(page, saveButtonOf(dialog));
      await expectNoSidewaysScroll(page);
      await screenshot(page, `stepped-dialog-390-last-step-${theme}`, {
        fullPage: false,
      });
      await saveButtonOf(dialog).tap();

      await expect(page.getByTestId("keyboard-log")).toHaveText(
        "saved:smtp.example.com|Example Status",
      );
    });
  }

  test("the keyboard: Next and Save Changes are reached with Tab and pressed with Enter", async ({
    page,
  }: {
    page: Page;
  }) => {
    const dialog: Locator = await openMailServerDialog(page);

    await tabTo(page, nextButtonOf(dialog));
    await page.keyboard.press("Enter");
    await expect(dialog.getByPlaceholder("Company, Inc.")).toBeVisible();

    await tabTo(page, saveButtonOf(dialog));
    await page.keyboard.press("Enter");

    await expect(page.getByTestId("keyboard-log")).toHaveText(
      "saved:smtp.example.com|Example Status",
    );
  });
});

/*
 * Empty and loading states (#9135). An empty card's message used to start
 * 208px under the card's title (EmptyState's 13rem), a quarter of a phone's
 * screen; a card loading drew a bar 208px down (PageLoader) or between 4rem
 * margins in a paler grey (ComponentLoader), and a page's content area a bar
 * 208px down an empty area. Now an empty card is a card's height, a loading
 * card is about as tall as an empty one, every bar is the same grey, and a
 * page loads as a card-shaped skeleton where its first card goes.
 */
test.describe("empty and loading states keep the page still", () => {
  for (const theme of ["light", "dark"]) {
    for (const width of [1280, 390]) {
      test(`at ${width} pixels, ${theme}`, async ({ page }: { page: Page }) => {
        await page.setViewportSize({ width: width, height: 900 });
        await open(
          page,
          `section=states${theme === "dark" ? "&theme=dark" : ""}`,
        );

        // An empty card's message starts near its title, not 208px under it.
        const emptyCard: Locator = page.getByTestId("state-empty-card");
        const message: Locator = emptyCard.getByRole("heading", {
          name: "No probes yet",
        });
        const [title, messageBox] = (await boxesInOneFrame([
          emptyCard.getByRole("heading", { name: "Probes", exact: true }),
          message,
        ])) as [FrameBox, FrameBox];
        expect(messageBox.y - (title.y + title.height)).toBeLessThan(200);

        /*
         * A card that loads is about as tall as the same card empty, with
         * either bar, so nothing under it moves when "No probes yet" arrives.
         */
        const [emptyCardBox, ...loadingCardBoxes] = (await boxesInOneFrame([
          emptyCard,
          page.getByTestId("state-loading-card"),
          page.getByTestId("state-page-loader-card"),
        ])) as [FrameBox, ...Array<FrameBox>];
        for (const loadingCardBox of loadingCardBoxes) {
          expect(
            Math.abs(loadingCardBox.height - emptyCardBox.height),
          ).toBeLessThan(48);
        }

        // Every bar is the same grey.
        const barColours: Array<string> = await page
          .getByTestId("bar-loader")
          .evaluateAll((bars: Array<Element>): Array<string> => {
            return bars.map((bar: Element): string => {
              const fill: Element | null = bar.querySelector("span");
              return fill
                ? window.getComputedStyle(fill).backgroundColor
                : "none";
            });
          });
        expect(barColours.length).toBeGreaterThanOrEqual(2);
        expect(new Set(barColours).size).toBe(1);

        // An inline state is shorter than a card's, a page's taller.
        const [cardStateBox, inlineStateBox, pageStateBox] =
          (await boxesInOneFrame([
            page.locator("#state-empty-card-state"),
            page.locator("#state-empty-inline-state"),
            page.locator("#state-empty-page-state"),
          ])) as [FrameBox, FrameBox, FrameBox];
        expect(inlineStateBox.height).toBeLessThan(cardStateBox.height);
        expect(pageStateBox.height).toBeGreaterThan(cardStateBox.height);

        /*
         * A page that loads draws a card-shaped skeleton right under its
         * header, where its first card goes, and no bar.
         */
        const pageLoading: Locator = page.getByTestId("state-page-loading");
        const skeleton: Locator = pageLoading.getByTestId("page-skeleton");
        await expect(skeleton).toBeVisible();
        await expect(pageLoading.getByTestId("bar-loader")).toHaveCount(0);
        const [header, skeletonBox] = (await boxesInOneFrame([
          pageLoading.getByRole("heading", { name: "Monitor", exact: true }),
          skeleton,
        ])) as [FrameBox, FrameBox];
        expect(skeletonBox.y - (header.y + header.height)).toBeLessThan(80);

        // The skeleton's card is filled as a real card is, in this theme.
        const skeletonFill: Rgba = await paintedBackground(
          skeleton.locator("> div").first().locator("div").first(),
        );
        const cardFill: Rgba = await paintedBackground(message);
        expect(contrast(skeletonFill, cardFill)).toBeLessThan(1.2);

        await expectNoSidewaysScroll(page);
        await screenshot(page, `states-${width}-${theme}`);
      });
    }
  }
});

/*
 * Content skeletons (#9220). A card that loaded drew one grey bar in a box
 * as tall as an empty card, whatever it would show, so a card that loads
 * into rows or a chart still grew when they arrived. Each shared skeleton
 * now draws the shape of its content: the fixture puts each beside the
 * content it stands in for, in the same card.
 */
test.describe("a card that loads draws the shape of its content", () => {
  async function heightOf(locator: Locator): Promise<number> {
    const box: { height: number } | null = await locator.boundingBox();

    if (!box) {
      throw new Error("Not drawn");
    }

    return box.height;
  }

  for (const theme of ["light", "dark"]) {
    for (const width of [1280, 390]) {
      test(`at ${width} pixels, ${theme}`, async ({ page }: { page: Page }) => {
        await page.setViewportSize({ width: width, height: 900 });
        await open(
          page,
          `section=skeletons${theme === "dark" ? "&theme=dark" : ""}`,
        );

        // Each card opens within a few pixels of the height it ends at.
        for (const [loaded, loading, tolerance] of [
          ["skeleton-loaded-tiles", "skeleton-loading-tiles", 8],
          ["skeleton-loaded-details", "skeleton-loading-details", 16],
          ["skeleton-loaded-table", "skeleton-loading-table", 16],
          ["skeleton-loaded-cards", "skeleton-loading-cards", 16],
        ] as Array<[string, string, number]>) {
          const loadedHeight: number = await heightOf(page.getByTestId(loaded));
          const loadingHeight: number = await heightOf(
            page.getByTestId(loading),
          );
          expect(
            Math.abs(loadedHeight - loadingHeight),
            `${loading} is ${loadingHeight}px, ${loaded} ${loadedHeight}px`,
          ).toBeLessThanOrEqual(tolerance);
        }

        // A chart's area is as tall as a chart group's plot.
        expect(
          await heightOf(page.getByTestId("chart-skeleton")),
        ).toBeGreaterThanOrEqual(320);

        // Every skeleton is a busy region named Loading, and no bar is drawn.
        const statuses: Locator = page.getByRole("status", { name: "Loading" });
        expect(await statuses.count()).toBeGreaterThanOrEqual(6);
        for (const status of await statuses.all()) {
          await expect(status).toHaveAttribute("aria-busy", "true");
        }
        await expect(
          page.getByTestId("section-skeletons").getByTestId("bar-loader"),
        ).toHaveCount(0);

        // The bars can be seen on their card, in this theme.
        const row: Locator = page.getByTestId("table-skeleton-row").first();
        const barFill: Rgba = colourOf(
          await row.evaluate((element: Element): string => {
            const bar: Element | null = element.querySelector(
              '[class~="bg-gray-100"]',
            );
            return bar
              ? window.getComputedStyle(bar).backgroundColor
              : "transparent";
          }),
        );
        const cardFill: Rgba = await paintedBackground(row);
        expect(contrast(barFill, cardFill)).toBeGreaterThan(1.04);

        await expectNoSidewaysScroll(page);
        await screenshot(page, `skeletons-${width}-${theme}`);
      });
    }
  }

  test("is still under reduced motion", async ({ page }: { page: Page }) => {
    await page.emulateMedia({ reducedMotion: "reduce" });
    await open(page, "section=skeletons");

    const pulsing: Locator = page
      .getByTestId("section-skeletons")
      .locator('[class~="motion-safe:animate-pulse"]');
    const names: Array<string> = await pulsing.evaluateAll(
      (elements: Array<Element>): Array<string> => {
        return elements.map((element: Element): string => {
          return window.getComputedStyle(element).animationName;
        });
      },
    );
    expect(names.length).toBeGreaterThanOrEqual(6);
    expect(new Set(names)).toEqual(new Set(["none"]));

    await page.emulateMedia({ reducedMotion: "no-preference" });
    expect(
      await pulsing.first().evaluate((element: Element): string => {
        return window.getComputedStyle(element).animationName;
      }),
    ).toBe("pulse");
  });
});
