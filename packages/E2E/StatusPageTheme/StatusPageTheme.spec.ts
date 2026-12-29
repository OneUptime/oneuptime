import {
  APIRequestContext,
  BrowserContext,
  expect,
  Locator,
  Page,
  Route as PlaywrightRoute,
  test,
  TestInfo,
} from "@playwright/test";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";

/*
 * A status page's theme, in a real browser, on the real status page: its own
 * index.ejs rendered as its servers render it and its own app
 * (App/FeatureSet/StatusPage/src/Index.tsx), with only its API answered from
 * fixture data (StatusPageTheme/Fixture). See README.md.
 *
 *   - Light and Dark are what they say; System follows the device's
 *     prefers-color-scheme, live, and offers the visitor a switch in the
 *     footer that their browser remembers.
 *   - The theme is applied before the first paint: with Tailwind and the
 *     app held back, the page is already in its scheme.
 *   - In the dark theme no surface of the overview, the incident, the
 *     announcement, the maintenance event, the subscribe form, the sign-in
 *     pages or the not-found page is left a light box; status text reads at
 *     4.5:1; the very dark red of a long outage's bar has an edge; a Dark
 *     page and one that follows the device put the logo on a light backdrop.
 *   - A logo made for the dark theme is shown instead while the page is
 *     dark, with no backdrop, in the header and on the sign-in pages.
 *   - On its own domain a Light or Dark page offers no switch; on the
 *     Dashboard's preview (its OneUptime address, where the rest of this
 *     suite opens it) every page does, for the visit only.
 *   - The SSO page offers Sign in with password under its providers, lined
 *     up with them.
 *   - The footer's language and theme controls sit centred on a phone, and
 *     the switch is a target a thumb can hit.
 *   - The visitor's browser going offline puts "You're offline" in the
 *     page's place, under the page's logo and its tabs, in its theme.
 *
 * Screenshots of every surface in both themes are saved for review under
 * output/playwright/status-page-theme-ui.
 */

interface FixtureRecord {
  requests: Array<string>;
  unexpected: Array<string>;
}

declare global {
  interface Window {
    __statusPageThemeFixture: FixtureRecord;
  }
}

const PAGE: string = "/status-page/00000000-0000-4000-8000-000000000001";
const INCIDENT: string = `${PAGE}/incidents/00000000-0000-4000-8000-000000000500`;
const ANNOUNCEMENT: string = `${PAGE}/announcements/00000000-0000-4000-8000-000000000600`;
const MAINTENANCE: string = `${PAGE}/scheduled-events/00000000-0000-4000-8000-000000000700`;

/*
 * The same page on its own domain: the fixture answers the app's lookup of
 * this host with the page, as the API answers for a verified custom domain.
 * PAGE above is its OneUptime address - the Dashboard's preview.
 */
const OWN_DOMAIN: string = "/";

const LIGHT_CANVAS: string = "rgb(249, 250, 251)";
const DARK_CANVAS: string = "rgb(15, 23, 42)";
const DARK_CARD: string = "rgb(23, 32, 51)";
const DARK_LOGO_PLATE: string = "rgba(255, 255, 255, 0.96)";

const STORAGE_KEY: string = "oneuptime-status-page-theme";

const SCREENSHOTS: string = "../../output/playwright/status-page-theme-ui";

type Scheme = "light" | "dark";

interface DrawnPage {
  htmlClass: string;
  dataTheme: string | null;
  colorScheme: string;
  themeColor: string | null;
  setting: string | null;
  canvas: string;
}

const drawnPage: (page: Page) => Promise<DrawnPage> = async (
  page: Page,
): Promise<DrawnPage> => {
  return page.evaluate((): DrawnPage => {
    const root: HTMLElement = document.documentElement;

    return {
      htmlClass: root.className,
      dataTheme: root.getAttribute("data-theme"),
      colorScheme: root.style.colorScheme,
      themeColor:
        document
          .querySelector('meta[name="theme-color"]')
          ?.getAttribute("content") || null,
      setting: root.getAttribute("data-status-page-theme"),
      /*
       * What the visitor sees behind everything: the body's ground, or, while
       * the parser is still in <head>, the page's own.
       */
      canvas: getComputedStyle(document.body || root).backgroundColor,
    };
  });
};

const expectScheme: (page: Page, scheme: Scheme) => Promise<void> = async (
  page: Page,
  scheme: Scheme,
): Promise<void> => {
  await expect
    .poll(async (): Promise<string> => {
      return (await drawnPage(page)).dataTheme || "";
    })
    .toBe(scheme);

  const drawn: DrawnPage = await drawnPage(page);

  expect(drawn.htmlClass.split(" ").includes("dark")).toBe(scheme === "dark");
  expect(drawn.colorScheme).toBe(scheme);
  expect(drawn.themeColor).toBe(scheme === "dark" ? "#0f172a" : "#f9fafb");
};

const openPage: (
  page: Page,
  path: string,
  query: string,
  ready?: string,
) => Promise<void> = async (
  page: Page,
  path: string,
  query: string,
  ready: string = "status-page-overview",
): Promise<void> => {
  await page.goto(`${path}?${query}`);

  if (ready) {
    await expect(page.getByTestId(ready)).toBeVisible();
  }

  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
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
 * Every box drawn in a light colour on the page: a background whose
 * luminance is near white, on an element the visitor can see. In the dark
 * theme there is none, but the logo's own backdrop and what is inside it. A
 * ground Chrome reports as color(srgb r g b / a) - a color-mix(), such as a
 * grid cell's pill - is read as well as one it reports as rgb() (#6989).
 */
const lightBoxes: (page: Page) => Promise<Array<string>> = async (
  page: Page,
): Promise<Array<string>> => {
  return page.evaluate((): Array<string> => {
    const RGB: RegExp =
      /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/;
    const SRGB: RegExp =
      /color\(\s*srgb\s+([\d.e+-]+)\s+([\d.e+-]+)\s+([\d.e+-]+)(?:\s*\/\s*([\d.e+-]+))?\s*\)/;
    // [red, green, blue] from 0 to 255, then alpha, or null for neither.
    const read: (value: string) => [number, number, number, number] | null = (
      value: string,
    ): [number, number, number, number] | null => {
      const rgb: RegExpExecArray | null = RGB.exec(value);

      if (rgb) {
        return [
          Number(rgb[1]),
          Number(rgb[2]),
          Number(rgb[3]),
          rgb[4] === undefined ? 1 : Number(rgb[4]),
        ];
      }

      const srgb: RegExpExecArray | null = SRGB.exec(value);

      if (srgb) {
        return [
          Number(srgb[1]) * 255,
          Number(srgb[2]) * 255,
          Number(srgb[3]) * 255,
          srgb[4] === undefined ? 1 : Number(srgb[4]),
        ];
      }

      return null;
    };
    const linear: (channel: number) => number = (channel: number): number => {
      const value: number = channel / 255;
      return value <= 0.03928
        ? value / 12.92
        : Math.pow((value + 0.055) / 1.055, 2.4);
    };
    const found: Array<string> = [];

    for (const element of Array.from(document.querySelectorAll("body *"))) {
      if (element.closest("[data-ou-logo-plate]")) {
        continue;
      }

      const box: DOMRect = element.getBoundingClientRect();

      if (box.width < 4 || box.height < 4) {
        continue;
      }

      const style: CSSStyleDeclaration = getComputedStyle(element);

      if (style.visibility === "hidden" || style.display === "none") {
        continue;
      }

      const colour: [number, number, number, number] | null = read(
        style.backgroundColor,
      );

      if (!colour) {
        continue;
      }

      if (colour[3] < 0.5) {
        continue;
      }

      const luminance: number =
        0.2126 * linear(colour[0]) +
        0.7152 * linear(colour[1]) +
        0.0722 * linear(colour[2]);

      if (luminance > 0.8) {
        /*
         * Neutral dark-mode primary CTAs (Subscribe, Sign In, Submit) use a
         * deliberate light slate surface (#f1f5f9) with dark slate ink
         * (#0f172a) in StatusPageNeutral.css for crisp contrast on dark
         * canvases: the form buttons, and the header's Subscribe, which is a
         * link. Allow them only when their ink is dark so a broken
         * white-on-light button would still fail.
         */
        if (
          (element.tagName === "BUTTON" &&
            element.matches(
              ".bg-indigo-600, .bg-indigo-500, .bg-indigo-700",
            )) ||
          element.matches("a.status-page-header-subscribe")
        ) {
          const ink: [number, number, number, number] | null = read(
            style.color,
          );
          const inkLuminance: number = ink
            ? 0.2126 * linear(ink[0]) +
              0.7152 * linear(ink[1]) +
              0.0722 * linear(ink[2])
            : 1;

          if (inkLuminance < 0.05) {
            continue;
          }
        }

        const testId: string | null = element.getAttribute("data-testid");
        found.push(
          `${element.tagName.toLowerCase()}${testId ? `[${testId}]` : ""} ${style.backgroundColor}`,
        );
      }
    }

    return found;
  });
};

/*
 * Where a status text is drawn: a grid cell, a group's rollup, or a row of
 * the page (a resource's status, or its Not monitored).
 */
type StatusTextPlace = "grid" | "rollup" | "row";

interface StatusTextContrast {
  text: string;
  place: StatusTextPlace;
  contrast: number;
}

/*
 * Each status text against the ground behind it, as WCAG measures it: the
 * text's colour over every layer behind it, blended down to the first
 * opaque one. A grid cell's pill is the card's own surface at 85% over the
 * cell's tint (color-mix in Overview.tsx), which Chrome reports as
 * color(srgb r g b / a), not rgba(): a reader of rgb() and rgba() alone
 * walked past the pill and measured the text against the card (#6989).
 */
const statusTextContrasts: (
  page: Page,
) => Promise<Array<StatusTextContrast>> = async (
  page: Page,
): Promise<Array<StatusTextContrast>> => {
  return page.evaluate((): Array<StatusTextContrast> => {
    // [red, green, blue] from 0 to 255, and alpha from 0 to 1.
    type Colour = [number, number, number, number];

    const RGB: RegExp =
      /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)(?:\s*[,/]\s*([\d.]+%?))?\s*\)$/;
    const SRGB: RegExp =
      /^color\(\s*srgb\s+([\d.e+-]+%?)\s+([\d.e+-]+%?)\s+([\d.e+-]+%?)(?:\s*\/\s*([\d.e+-]+%?))?\s*\)$/;

    // A number of a colour, a percentage as its share.
    const share: (value: string) => number = (value: string): number => {
      return value.endsWith("%")
        ? Number(value.slice(0, -1)) / 100
        : Number(value);
    };

    const parse: (value: string) => Colour | null = (
      value: string,
    ): Colour | null => {
      const css: string = value.trim();

      if (css === "transparent") {
        return [0, 0, 0, 0];
      }

      const rgb: RegExpExecArray | null = RGB.exec(css);

      if (rgb) {
        return [
          Number(rgb[1]),
          Number(rgb[2]),
          Number(rgb[3]),
          rgb[4] === undefined ? 1 : share(rgb[4]),
        ];
      }

      const srgb: RegExpExecArray | null = SRGB.exec(css);

      if (srgb) {
        return [
          share(srgb[1]!) * 255,
          share(srgb[2]!) * 255,
          share(srgb[3]!) * 255,
          srgb[4] === undefined ? 1 : share(srgb[4]),
        ];
      }

      return null;
    };

    // A colour over another, as the browser composites the two.
    const over: (top: Colour, bottom: Colour) => Colour = (
      top: Colour,
      bottom: Colour,
    ): Colour => {
      const alpha: number = top[3];

      return [
        top[0] * alpha + bottom[0] * (1 - alpha),
        top[1] * alpha + bottom[1] * (1 - alpha),
        top[2] * alpha + bottom[2] * (1 - alpha),
        1,
      ];
    };

    const luminance: (rgb: Colour) => number = (rgb: Colour): number => {
      const linear: (channel: number) => number = (channel: number): number => {
        const value: number = channel / 255;
        return value <= 0.03928
          ? value / 12.92
          : Math.pow((value + 0.055) / 1.055, 2.4);
      };

      return (
        0.2126 * linear(rgb[0]) +
        0.7152 * linear(rgb[1]) +
        0.0722 * linear(rgb[2])
      );
    };

    const unread: Array<string> = [];
    const measured: Array<StatusTextContrast> = [];

    for (const element of Array.from(
      document.querySelectorAll("[data-ou-status-text]"),
    )) {
      const box: DOMRect = element.getBoundingClientRect();

      // Not drawn: nothing to read.
      if (box.width === 0 || box.height === 0) {
        continue;
      }

      const text: Colour | null = parse(getComputedStyle(element).color);

      /*
       * Every layer behind the text, nearest first, down to the first
       * opaque one; the page's canvas when none is.
       */
      const layers: Array<Colour> = [];
      let ancestor: Element | null = element;
      let isOpaque: boolean = false;

      while (ancestor && !isOpaque) {
        const background: string = getComputedStyle(ancestor).backgroundColor;
        const layer: Colour | null = parse(background);

        if (!layer) {
          unread.push(background);
        } else if (layer[3] > 0) {
          layers.push(layer);
          isOpaque = layer[3] >= 0.999;
        }

        ancestor = ancestor.parentElement;
      }

      if (!text) {
        unread.push(getComputedStyle(element).color);
        continue;
      }

      let ground: Colour = isOpaque
        ? (layers.pop() as Colour)
        : [255, 255, 255, 1];

      while (layers.length > 0) {
        ground = over(layers.pop() as Colour, ground);
      }

      const first: number = luminance(over(text, ground));
      const second: number = luminance(ground);

      measured.push({
        text: (element.textContent || "").trim(),
        place: element.closest("[data-testid='status-page-grid']")
          ? "grid"
          : element.closest("[data-testid='status-page-group-rollup']")
            ? "rollup"
            : "row",
        contrast:
          (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05),
      });
    }

    // A colour this cannot read would be skipped, and its contrast unmeasured.
    if (unread.length > 0) {
      throw new Error(`Colours not read: ${unread.join(", ")}`);
    }

    return measured;
  });
};

test.afterEach(async ({ page }: { page: Page }) => {
  const record: FixtureRecord | null = await page
    .evaluate((): FixtureRecord | null => {
      return window.__statusPageThemeFixture || null;
    })
    .catch((): null => {
      return null;
    });

  expect(record?.unexpected || []).toEqual([]);
});

test.describe("each theme, as a visitor first sees it", () => {
  test("Light is light, on a dark device too", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(page, PAGE, "theme=Light");

    await expectScheme(page, "light");
    expect((await drawnPage(page)).canvas).toBe(LIGHT_CANVAS);
    await shoot(page, testInfo, "overview-light");
  });

  test("Dark is dark, on a light device too", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=Dark");

    await expectScheme(page, "dark");
    expect((await drawnPage(page)).canvas).toBe(DARK_CANVAS);
    await shoot(page, testInfo, "overview-dark");
  });

  test("System follows a dark device, and a light one", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(page, PAGE, "theme=System");
    await expectScheme(page, "dark");
    await shoot(page, testInfo, "overview-system-dark");

    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=System");
    await expectScheme(page, "light");
  });
});

test.describe("before the first paint", () => {
  const holdAndOpen: (
    page: Page,
    request: APIRequestContext,
    query: string,
  ) => Promise<void> = async (
    page: Page,
    request: APIRequestContext,
    query: string,
  ): Promise<void> => {
    // Tailwind and the app's bundle are held back by the fixture's server.
    await request.get("/hold");
    await page.goto(`${PAGE}?${query}`, { waitUntil: "commit" });
    /*
     * Wait for both the inline theme script (sets data-theme) and the
     * inline <head> <style> block (sets the dark canvas before Tailwind
     * arrives). With waitUntil: "commit", polling only data-theme can
     * resolve while the HTML parser is still paused on /status-page/env.js
     * before <style> has been parsed.
     *
     * Poll on a timer rather than Playwright's default "raf": once the parser
     * reaches the held <script src=".../tailwind-3.4.5.js"> in <head>,
     * Chromium keeps the document render-blocked and never fires
     * requestAnimationFrame until /release.
     */
    await page.waitForFunction(
      (): boolean => {
        return (
          Boolean(document.documentElement.getAttribute("data-theme")) &&
          document.styleSheets.length > 0
        );
      },
      undefined,
      { polling: 25 },
    );
  };

  test.afterEach(async ({ request }: { request: APIRequestContext }) => {
    await request.get("/release");
  });

  test("a Dark page is dark with nothing but its HTML", async ({
    page,
    request,
  }: {
    page: Page;
    request: APIRequestContext;
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await holdAndOpen(page, request, "theme=Dark");

    const drawn: DrawnPage = await drawnPage(page);

    // Tailwind has not run, and the app has not started.
    expect(
      await page.evaluate((): boolean => {
        return "tailwind" in window;
      }),
    ).toBe(false);
    expect(await page.getByTestId("status-page-overview").count()).toBe(0);

    expect(drawn.htmlClass).toBe("dark");
    expect(drawn.dataTheme).toBe("dark");
    expect(drawn.colorScheme).toBe("dark");
    expect(drawn.themeColor).toBe("#0f172a");
    expect(drawn.canvas).toBe(DARK_CANVAS);
  });

  test("a System page on a dark device is dark with nothing but its HTML", async ({
    page,
    request,
  }: {
    page: Page;
    request: APIRequestContext;
  }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await holdAndOpen(page, request, "theme=System");

    const drawn: DrawnPage = await drawnPage(page);

    expect(drawn.setting).toBe("system");
    expect(drawn.dataTheme).toBe("dark");
    expect(drawn.canvas).toBe(DARK_CANVAS);
  });

  test("a System page keeps the visitor's own pick from an earlier visit, before anything loads", async ({
    page,
    request,
  }: {
    page: Page;
    request: APIRequestContext;
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await page.goto("/release");
    await page.evaluate((key: string): void => {
      window.localStorage.setItem(key, "dark");
    }, STORAGE_KEY);

    await holdAndOpen(page, request, "theme=System");

    expect((await drawnPage(page)).dataTheme).toBe("dark");
  });

  test("a page its server could not read is sent light, and drawn in its own theme once it loads", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=Dark&seoTheme=none");

    expect((await drawnPage(page)).setting).toBe("dark");
    await expectScheme(page, "dark");
  });
});

test.describe("a page that follows the visitor's device", () => {
  test("changes with the device while it is open", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=System");
    await expectScheme(page, "light");

    await page.emulateMedia({ colorScheme: "dark" });
    await expectScheme(page, "dark");

    await page.emulateMedia({ colorScheme: "light" });
    await expectScheme(page, "light");
  });

  test("offers the visitor a switch that their browser remembers", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=System");

    const toDark: Locator = page.getByRole("button", {
      name: "Switch to dark theme",
    });

    await expect(toDark).toBeVisible();
    await toDark.click();
    await expectScheme(page, "dark");
    expect(
      await page.evaluate((key: string): string | null => {
        return window.localStorage.getItem(key);
      }, STORAGE_KEY),
    ).toBe("dark");

    await page.getByTestId("status-page-theme-switch").scrollIntoViewIfNeeded();
    await page.screenshot({
      path: `${SCREENSHOTS}/${testInfo.project.name}-footer-switch-dark.png`,
    });

    // Remembered on the next visit, whatever the device says.
    await openPage(page, PAGE, "theme=System");
    await expectScheme(page, "dark");

    // Back to what the device asks for: forgotten, and the device decides.
    await page.getByRole("button", { name: "Switch to light theme" }).click();
    await expectScheme(page, "light");
    expect(
      await page.evaluate((key: string): string | null => {
        return window.localStorage.getItem(key);
      }, STORAGE_KEY),
    ).toBeNull();

    await page.emulateMedia({ colorScheme: "dark" });
    await expectScheme(page, "dark");
  });

  test("sits beside the language switcher, in the footer's one row", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, PAGE, "theme=System");

    const themeSwitch: Locator = page.getByTestId("status-page-theme-switch");
    const language: Locator = page.getByRole("combobox", {
      name: "Switch language",
    });

    const [switchBox, languageBox] = await boxesInOneFrame([
      themeSwitch,
      language,
    ]);

    expect(switchBox).not.toBeNull();
    expect(languageBox).not.toBeNull();

    // On one line: their middles within a few pixels of each other.
    expect(
      Math.abs(
        switchBox!.y +
          switchBox!.height / 2 -
          (languageBox!.y + languageBox!.height / 2),
      ),
    ).toBeLessThan(6);
  });
});

test.describe("the footer's controls for the visitor", () => {
  test("the light / dark switch is a target a thumb can hit", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, PAGE, "theme=System");

    const box: { width: number; height: number } | null = await page
      .getByTestId("status-page-theme-switch")
      .boundingBox();

    expect(box).not.toBeNull();
    // WCAG 2.2's 24px minimum; the switch is 28px around its 16px icon.
    expect(box!.width).toBeGreaterThanOrEqual(24);
    expect(box!.height).toBeGreaterThanOrEqual(24);
  });

  for (const theme of ["Light", "Dark", "System"]) {
    test(`${theme}: on a phone they sit centred, like every other entry of the footer`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await openPage(page, PAGE, `theme=${theme}`);

      const controls: Locator = page.getByTestId(
        "status-page-footer-visitor-controls",
      );

      await controls.scrollIntoViewIfNeeded();

      // The middle of what the entry draws: the language switcher, and the switch.
      const middle: number = await controls.evaluate(
        (element: Element): number => {
          const boxes: Array<DOMRect> = Array.from(element.children)
            .map((child: Element): DOMRect => {
              return child.getBoundingClientRect();
            })
            .filter((box: DOMRect): boolean => {
              return box.width > 0;
            });

          const left: number = Math.min(
            ...boxes.map((box: DOMRect): number => {
              return box.left;
            }),
          );
          const right: number = Math.max(
            ...boxes.map((box: DOMRect): number => {
              return box.right;
            }),
          );

          return (left + right) / 2;
        },
      );

      expect(Math.abs(middle - 390 / 2)).toBeLessThanOrEqual(2);
    });
  }
});

test.describe("a Light or Dark page, on its own domain", () => {
  for (const theme of ["Light", "Dark"]) {
    test(`${theme} offers no switch, and the device does not move it`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.emulateMedia({ colorScheme: "light" });
      await openPage(page, OWN_DOMAIN, `theme=${theme}`);

      await expect(page.getByTestId("status-page-theme-switch")).toHaveCount(0);

      const scheme: Scheme = theme === "Dark" ? "dark" : "light";

      await expectScheme(page, scheme);
      await page.emulateMedia({
        colorScheme: scheme === "dark" ? "light" : "dark",
      });
      await expectScheme(page, scheme);
    });
  }
});

/*
 * At its OneUptime address - the Dashboard's preview, /status-page/<id> - a
 * Light or Dark page offers the footer's switch too, so its owner can see
 * it in the other theme, and its logo for the dark theme, without changing
 * what its visitors get. It opens in its own theme every time: the pick
 * lasts for the visit and is kept nowhere, not even as the pick that pages
 * following the device remember.
 */
test.describe("the Dashboard's preview of a Light or Dark page", () => {
  const PREVIEWS: Array<[string, Scheme, Scheme]> = [
    ["Light", "light", "dark"],
    ["Dark", "dark", "light"],
  ];

  const switchTo: (scheme: Scheme) => string = (scheme: Scheme): string => {
    return scheme === "dark" ? "Switch to dark theme" : "Switch to light theme";
  };

  const storedPick: (page: Page) => Promise<string | null> = async (
    page: Page,
  ): Promise<string | null> => {
    return page.evaluate((key: string): string | null => {
      return window.localStorage.getItem(key);
    }, STORAGE_KEY);
  };

  for (const [theme, own, other] of PREVIEWS) {
    test(`${theme}: the footer's switch shows it ${other}, and back, whatever the device`, async ({
      page,
    }: { page: Page }, testInfo: TestInfo) => {
      // A device set the other way does not move it, before or after.
      await page.emulateMedia({ colorScheme: other });
      await openPage(page, PAGE, `theme=${theme}`);
      await expectScheme(page, own);

      await page.getByRole("button", { name: switchTo(other) }).click();
      await expectScheme(page, other);
      expect(await storedPick(page)).toBeNull();

      await page.emulateMedia({ colorScheme: own });
      await expectScheme(page, other);
      await shoot(page, testInfo, `preview-${theme.toLowerCase()}-as-${other}`);

      await page.getByRole("button", { name: switchTo(own) }).click();
      await expectScheme(page, own);
      expect(await storedPick(page)).toBeNull();
    });

    test(`${theme}: opens in its own theme again on the next visit`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await page.emulateMedia({ colorScheme: "light" });
      await openPage(page, PAGE, `theme=${theme}`);
      await page.getByRole("button", { name: switchTo(other) }).click();
      await expectScheme(page, other);

      await openPage(page, PAGE, `theme=${theme}`);
      await expectScheme(page, own);
      expect(await storedPick(page)).toBeNull();
    });
  }

  test("the pick lasts while the owner moves around the page", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=Light");
    await page.getByRole("button", { name: switchTo("dark") }).click();
    await expectScheme(page, "dark");

    // On a phone the page's links are behind the navigation button.
    const navigation: Locator = page.getByRole("button", {
      name: "Navigation",
    });

    if (await navigation.isVisible()) {
      await navigation.click();
    }

    await page.getByRole("link", { name: "Incidents", exact: true }).click();
    await expect(
      page.getByText("Webhook deliveries are delayed", { exact: true }).first(),
    ).toBeVisible();
    await expectScheme(page, "dark");
  });

  test("a page that follows the device keeps the visitor's remembered pick there, as on its own domain", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=System");
    await page.getByRole("button", { name: switchTo("dark") }).click();
    await expectScheme(page, "dark");

    expect(await storedPick(page)).toBe("dark");
  });
});

test.describe("the dark theme on every surface", () => {
  // A surface, where it is, its page's query, and words it shows once drawn.
  const SURFACES: Array<[string, string, string, string]> = [
    ["overview", PAGE, "theme=Dark", "Core services"],
    [
      "incidents",
      `${PAGE}/incidents`,
      "theme=Dark",
      "Webhook deliveries are delayed",
    ],
    ["incident", INCIDENT, "theme=Dark", "Webhook deliveries are delayed"],
    ["announcement", ANNOUNCEMENT, "theme=Dark", "New EU region"],
    [
      "scheduled-events",
      `${PAGE}/scheduled-events`,
      "theme=Dark",
      "Database upgrade",
    ],
    ["maintenance", MAINTENANCE, "theme=Dark", "Database upgrade"],
    [
      "subscribe",
      `${PAGE}/subscribe/email`,
      "theme=Dark",
      "Subscribe by Email",
    ],
    ["sign-in", `${PAGE}/login`, "theme=Dark&private=1&sso=1", "Welcome back!"],
    ["sso", `${PAGE}/sso`, "theme=Dark&private=1&sso=1", "Acme Okta"],
    ["not-found", `${PAGE}/no-such-page`, "theme=Dark", "Page not found."],
  ];

  for (const [name, path, query, words] of SURFACES) {
    test(`${name}: no light box anywhere`, async ({
      page,
    }: { page: Page }, testInfo: TestInfo) => {
      await openPage(page, path, query, "");
      await expect(
        page.getByText(words, { exact: true }).first(),
      ).toBeVisible();
      await page.waitForLoadState("networkidle");
      await expectScheme(page, "dark");

      expect(await lightBoxes(page)).toEqual([]);
      await shoot(page, testInfo, `${name}-dark`);
    });
  }

  test("status text reads at 4.5:1 on its ground", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, PAGE, "theme=Dark");

    const contrasts: Array<StatusTextContrast> =
      await statusTextContrasts(page);

    // The resources' statuses, the groups' rollups and the grid's cells.
    expect(contrasts.length).toBeGreaterThan(5);
    expect(
      new Set(
        contrasts.map((measured: StatusTextContrast): StatusTextPlace => {
          return measured.place;
        }),
      ),
    ).toEqual(new Set<StatusTextPlace>(["grid", "rollup", "row"]));

    for (const measured of contrasts) {
      expect(
        measured.contrast,
        `${measured.text} (${measured.place})`,
      ).toBeGreaterThanOrEqual(4.5);
    }
  });

  /*
   * #6989: a resource whose monitoring is off is drawn as Not monitored, in
   * gray, in its row, in its group's rollup and in a grid cell. Its dark
   * shade is right at 4.5:1, so each of the three is measured, on the
   * layers it is drawn over - the grid cell's pill among them.
   */
  test("Not monitored reads at 4.5:1 in a row, a group's rollup and a grid cell, in the dark", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, PAGE, "theme=Dark&notMonitored=1");

    const notMonitored: Array<StatusTextContrast> = (
      await statusTextContrasts(page)
    ).filter((measured: StatusTextContrast): boolean => {
      return measured.text === "Not monitored";
    });

    expect(
      notMonitored
        .map((measured: StatusTextContrast): StatusTextPlace => {
          return measured.place;
        })
        .sort(),
    ).toEqual(["grid", "rollup", "row"]);

    for (const measured of notMonitored) {
      expect(
        measured.contrast,
        `Not monitored (${measured.place})`,
      ).toBeGreaterThanOrEqual(4.5);
    }

    await expect(
      page
        .getByTestId("status-page-grid-cell-status")
        .filter({ hasText: "Not monitored" }),
    ).toHaveCount(1);
  });

  test("the very dark red of a long outage has an edge that stands out from the card", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, PAGE, "theme=Dark");

    const edged: Locator = page.locator("[data-ou-bar-edge]");

    expect(await edged.count()).toBeGreaterThan(0);

    const shadows: Array<string> = await edged.evaluateAll(
      (bars: Array<Element>): Array<string> => {
        return bars.map((bar: Element): string => {
          return getComputedStyle(bar).boxShadow;
        });
      },
    );

    for (const shadow of shadows) {
      expect(shadow).toContain("inset");
      expect(shadow).not.toBe("none");
    }

    // The same bars carry no edge on the light page.
    await openPage(page, PAGE, "theme=Light");
    const lightShadow: string = await page
      .locator("[data-ou-bar-edge]")
      .first()
      .evaluate((bar: Element): string => {
        return getComputedStyle(bar).boxShadow;
      });

    expect(lightShadow).toBe("none");
  });

  /*
   * An event's card and a group's card are the dark card. The page's own
   * description is no card: it sits on the canvas as the page's intro, in
   * words light enough to read there.
   */
  test("the cards are the dark card, under light text", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openPage(page, PAGE, "theme=Dark");

    for (const selector of [
      ".status-page-event-card",
      ".status-page-group-card",
    ]) {
      expect(
        await page
          .locator(selector)
          .first()
          .evaluate((element: Element): string => {
            return getComputedStyle(element).backgroundColor;
          }),
        selector,
      ).toBe(DARK_CARD);
    }

    const intro: Locator = page.locator("#status-page-description");

    expect(
      await intro.evaluate((element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      }),
    ).toBe("rgba(0, 0, 0, 0)");

    // The intro's words: light, on the dark canvas.
    const inkLuminance: number = await intro
      .locator("p")
      .first()
      .evaluate((element: Element): number => {
        const channels: Array<number> = (
          getComputedStyle(element).color.match(/[\d.]+/g) || []
        )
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
      });

    expect(inkLuminance).toBeGreaterThan(0.4);
  });
});

test.describe("the logo", () => {
  const plateOf: (page: Page) => Promise<string> = async (
    page: Page,
  ): Promise<string> => {
    return page
      .locator("#status-page-logo")
      .evaluate((element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      });
  };

  test("sits on a light backdrop on the dark page of a page that follows the device", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(page, PAGE, "theme=System");

    expect(await plateOf(page)).toBe(DARK_LOGO_PLATE);
    await page.locator("#status-page-logo").screenshot({
      path: `${SCREENSHOTS}/${testInfo.project.name}-logo-plate.png`,
    });

    // And on nothing on its light page.
    await page.emulateMedia({ colorScheme: "light" });
    await expectScheme(page, "light");
    expect(await plateOf(page)).toBe("rgba(0, 0, 0, 0)");
  });

  test("sits on the backdrop on a Dark page too, whatever the device: the one logo is made for light", async ({
    page,
  }: {
    page: Page;
  }) => {
    /*
     * The page's one logo is the light page's and the emails' too, so a
     * Dark page puts it on the backdrop as well: its owner has nothing to
     * change, and nothing to break in their emails.
     */
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=Dark");

    expect(await plateOf(page)).toBe(DARK_LOGO_PLATE);
  });

  test("sits on nothing on a Light page, on a dark device too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(page, OWN_DOMAIN, "theme=Light");

    expect(await plateOf(page)).toBe("rgba(0, 0, 0, 0)");
    await expect(page.locator("[data-ou-logo-plate]")).toHaveCount(0);
  });

  test("on the Dashboard's preview of a Light page: on nothing, then on the backdrop once switched dark", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=Light");

    expect(await plateOf(page)).toBe("rgba(0, 0, 0, 0)");

    await page.getByRole("button", { name: "Switch to dark theme" }).click();
    await expectScheme(page, "dark");

    expect(await plateOf(page)).toBe(DARK_LOGO_PLATE);
  });

  test("sits on the backdrop on a sign-in page too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(page, `${PAGE}/login`, "theme=System&private=1", "");
    await expectScheme(page, "dark");

    const plate: Locator = page.locator("[data-ou-logo-plate]");

    await expect(plate).toHaveCount(1);
    expect(
      await plate.evaluate((element: Element): string => {
        return getComputedStyle(element).backgroundColor;
      }),
    ).toBe(DARK_LOGO_PLATE);
  });
});

/*
 * A logo made for the dark theme (Branding's Dark Theme Logo): light
 * lettering (Fixture/logo-dark.svg) where the logo is dark lettering. While
 * the page is dark it is drawn instead of the logo, as it is, on nothing;
 * while it is light the logo is drawn, as before.
 */
test.describe("a logo made for the dark theme", () => {
  interface DrawnLogo {
    // Which logo LogoPlate drew: "light" (the logo) or "dark".
    variant: string | null;
    // The lettering of the image that is drawn: "dark" (#111827) or "light".
    lettering: string;
    backdrop: string;
  }

  // What the header draws, read from the image's own bytes.
  const headerLogo: (page: Page) => Promise<DrawnLogo> = async (
    page: Page,
  ): Promise<DrawnLogo> => {
    return page
      .locator("#status-page-logo")
      .evaluate(async (element: Element): Promise<DrawnLogo> => {
        const image: HTMLImageElement | null = element.querySelector("img");
        const svg: string = image ? await (await fetch(image.src)).text() : "";

        return {
          variant: element.getAttribute("data-ou-logo-variant"),
          lettering: svg.includes('fill="#f8fafc"')
            ? "light"
            : svg.includes('fill="#111827"')
              ? "dark"
              : "none",
          backdrop: getComputedStyle(element).backgroundColor,
        };
      });
  };

  const DARK_LOGO_DRAWN: DrawnLogo = {
    variant: "dark",
    lettering: "light",
    backdrop: "rgba(0, 0, 0, 0)",
  };

  test("is the logo of a Dark page, on nothing, whatever the device", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, OWN_DOMAIN, "theme=Dark&darkLogo=1");

    await expect
      .poll(async (): Promise<DrawnLogo> => {
        return headerLogo(page);
      })
      .toEqual(DARK_LOGO_DRAWN);
    await expect(page.locator("[data-ou-logo-plate]")).toHaveCount(0);
    await page.locator("#status-page-logo").screenshot({
      path: `${SCREENSHOTS}/${testInfo.project.name}-dark-theme-logo.png`,
    });
  });

  test("takes turns with the logo on a page that follows the device, live", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(page, PAGE, "theme=System&darkLogo=1");

    await expect
      .poll(async (): Promise<DrawnLogo> => {
        return headerLogo(page);
      })
      .toEqual(DARK_LOGO_DRAWN);

    await page.emulateMedia({ colorScheme: "light" });
    await expectScheme(page, "light");
    await expect
      .poll(async (): Promise<DrawnLogo> => {
        return headerLogo(page);
      })
      .toEqual({
        variant: "light",
        lettering: "dark",
        backdrop: "rgba(0, 0, 0, 0)",
      });

    await page.emulateMedia({ colorScheme: "dark" });
    await expect
      .poll(async (): Promise<DrawnLogo> => {
        return headerLogo(page);
      })
      .toEqual(DARK_LOGO_DRAWN);
  });

  test("is not drawn on a Light page, on a dark device too", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(page, OWN_DOMAIN, "theme=Light&darkLogo=1");

    await expect
      .poll(async (): Promise<DrawnLogo> => {
        return headerLogo(page);
      })
      .toEqual({
        variant: "light",
        lettering: "dark",
        backdrop: "rgba(0, 0, 0, 0)",
      });
  });

  test("is what the Dashboard's preview of a Light page shows once switched dark", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, PAGE, "theme=Light&darkLogo=1");
    expect((await headerLogo(page)).variant).toBe("light");

    await page.getByRole("button", { name: "Switch to dark theme" }).click();
    await expectScheme(page, "dark");
    await expect
      .poll(async (): Promise<DrawnLogo> => {
        return headerLogo(page);
      })
      .toEqual(DARK_LOGO_DRAWN);
    await shoot(page, testInfo, "preview-light-as-dark-with-dark-theme-logo");
  });

  test("is the sign-in page's logo while it is dark, from its own address", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await openPage(
      page,
      `${PAGE}/login`,
      "theme=System&private=1&darkLogo=1",
      "",
    );
    await expectScheme(page, "dark");

    const image: Locator = page.locator("[data-ou-logo-variant] img");

    /*
     * Each image from its own route, its file's id with it (#12390): a new
     * upload is an address no browser has kept.
     */
    await expect(image).toHaveCount(1);
    await expect(image).toHaveAttribute(
      "src",
      /\/status-page-api\/dark-theme-logo\/00000000-0000-4000-8000-000000000001\?v=00000000-0000-4000-8000-000000000901$/,
    );
    await expect(page.locator("[data-ou-logo-variant]")).toHaveAttribute(
      "data-ou-logo-variant",
      "dark",
    );
    await expect(page.locator("[data-ou-logo-plate]")).toHaveCount(0);
    await expect
      .poll(async (): Promise<number> => {
        return image.evaluate((element: Element): number => {
          return (element as HTMLImageElement).naturalWidth;
        });
      })
      .toBeGreaterThan(0);

    // Light again: the logo, from its own address.
    await page.emulateMedia({ colorScheme: "light" });
    await expectScheme(page, "light");
    await expect(image).toHaveAttribute(
      "src",
      /\/status-page-api\/logo\/00000000-0000-4000-8000-000000000001\?v=00000000-0000-4000-8000-000000000900$/,
    );
  });
});

/*
 * The SSO page, while it lists the page's providers (#4911 follow-up): under
 * them, "or" and Sign in with password, back to the email and password form,
 * as the sign-in page offers Sign in with SSO the other way.
 */
test.describe("the SSO page", () => {
  test("offers the way back to the password form under its providers", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, `${PAGE}/sso`, "theme=System&private=1&sso=1", "");
    await expect(page.getByText("Acme Okta", { exact: true })).toBeVisible();

    const back: Locator = page.getByRole("link", {
      name: "Sign in with password",
    });

    await expect(back).toBeVisible();
    await expect(page.getByTestId("sign-in-options-divider")).toBeVisible();

    // Under the providers, as wide as they are.
    const [provider, link] = await boxesInOneFrame([
      page.getByText("Acme Okta", { exact: true }),
      back,
    ]);

    expect(provider).not.toBeNull();
    expect(link).not.toBeNull();
    expect(link!.y).toBeGreaterThan(provider!.y);

    // The provider's card and the link line up, edge to edge.
    const [card, linkBox] = await boxesInOneFrame([
      page
        .getByText("Acme Okta", { exact: true })
        .locator("xpath=ancestor::div[contains(@class, 'rounded-lg')][1]"),
      back,
    ]);

    expect(card).not.toBeNull();
    expect(Math.abs(card!.x - linkBox!.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(card!.width - linkBox!.width)).toBeLessThanOrEqual(1);
    await shoot(page, testInfo, "sso-light");

    await back.click();
    await expect(
      page.getByText("Welcome back!", { exact: true }),
    ).toBeVisible();
    expect(new URL(page.url()).pathname).toBe(`${PAGE}/login`);
  });

  /*
   * A page with SAML and OpenID Connect providers. Each list drew a frame
   * of its own - padding, a margin under it and a scroll box - so the two
   * read as two lists far apart; a long description ran out past its card,
   * which made that scroll box the one thing Tab stopped on; and no
   * provider could be chosen from the keyboard.
   */
  test("SAML and OpenID Connect providers read as one evenly spaced list, each chosen from the keyboard", async ({
    page,
  }: { page: Page }, testInfo: TestInfo) => {
    const SAML_PROVIDERS: Array<{
      _id: string;
      name: string;
      description: string;
    }> = [
      {
        _id: "00000000-0000-4000-8000-000000000801",
        name: "Acme Okta",
        description: "Sign in with your Acme account.",
      },
      {
        _id: "00000000-0000-4000-8000-000000000802",
        name: "Contractors (Microsoft Entra ID)",
        description:
          "For agency and contractor accounts managed in Microsoft Entra ID, in the contractors tenant.",
      },
    ];
    const OIDC_PROVIDER_ID: string = "00000000-0000-4000-8000-000000000803";

    await page.route(
      "**/status-page-api/sso/**",
      async (route: PlaywrightRoute): Promise<void> => {
        await route.fulfill({
          contentType: "application/json",
          body: JSON.stringify(SAML_PROVIDERS),
        });
      },
    );
    await page.route(
      "**/status-page-api/oidc/**",
      async (route: PlaywrightRoute): Promise<void> => {
        await route.fulfill({
          contentType: "application/json",
          body: JSON.stringify([
            {
              _id: OIDC_PROVIDER_ID,
              name: "Auth0",
              description: "Customers sign in here.",
            },
          ]),
        });
      },
    );
    // Where choosing the OpenID Connect provider goes: its sign-in's start.
    await page.route(
      "**/status-page-oidc/**",
      async (route: PlaywrightRoute): Promise<void> => {
        await route.fulfill({ contentType: "text/plain", body: "OIDC start" });
      },
    );

    await page.emulateMedia({ colorScheme: "light" });
    await openPage(page, `${PAGE}/sso`, "theme=System&private=1&sso=1", "");
    await expect(page.getByText("Auth0", { exact: true })).toBeVisible();

    const providers: Locator = page.getByTestId("model-list-row");

    await expect(providers).toHaveCount(3);

    const [firstProvider, secondProvider, thirdProvider, back] =
      (await boxesInOneFrame([
        providers.nth(0),
        providers.nth(1),
        providers.nth(2),
        page.getByRole("link", { name: "Sign in with password" }),
      ])) as [FrameBox, FrameBox, FrameBox, FrameBox];
    const boxes: Array<FrameBox> = [
      firstProvider,
      secondProvider,
      thirdProvider,
    ];

    // As far apart from one list to the other as within one.
    const firstGap: number = boxes[1]!.y - (boxes[0]!.y + boxes[0]!.height);
    const secondGap: number = boxes[2]!.y - (boxes[1]!.y + boxes[1]!.height);

    expect(Math.abs(firstGap - secondGap)).toBeLessThanOrEqual(1);
    expect(secondGap).toBeLessThan(16);

    // Every card as wide as Sign in with password, in line with it.
    for (const box of boxes) {
      expect(Math.abs(box.x - back.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(box.width - back.width)).toBeLessThanOrEqual(1);
    }

    // The long description wraps inside its card, and nothing scrolls.
    const description: { x: number; width: number } = (await page
      .getByText(SAML_PROVIDERS[1]!.description, { exact: true })
      .boundingBox())!;

    expect(description.x + description.width).toBeLessThanOrEqual(
      boxes[1]!.x + boxes[1]!.width,
    );
    expect(
      await page
        .getByTestId("status-page-sso-provider-lists")
        .evaluate((element: Element): boolean => {
          return element.scrollWidth <= element.clientWidth;
        }),
    ).toBe(true);

    await shoot(page, testInfo, "sso-providers-one-list");

    // Tab: each provider in turn, then the way back.
    const focused: () => Promise<string> = async (): Promise<string> => {
      return page.evaluate((): string => {
        return (document.activeElement?.textContent || "").trim();
      });
    };

    const visited: Array<string> = [];

    for (let press: number = 0; press < 4; press++) {
      await page.keyboard.press("Tab");
      visited.push(await focused());
    }

    expect(visited[0]).toContain("Acme Okta");
    expect(visited[1]).toContain("Contractors (Microsoft Entra ID)");
    expect(visited[2]).toContain("Auth0");
    expect(visited[3]).toBe("Sign in with password");

    // Enter on a provider starts its sign-in.
    await page.keyboard.press("Shift+Tab");
    expect(await focused()).toContain("Auth0");

    const started: Promise<string> = page
      .waitForRequest("**/status-page-oidc/**")
      .then((request: { url: () => string }): string => {
        return request.url();
      });

    await page.keyboard.press("Enter");

    expect(new URL(await started).pathname).toContain(
      `/status-page-oidc/00000000-0000-4000-8000-000000000001/${OIDC_PROVIDER_ID}`,
    );
  });
});

test("nothing scrolls sideways on a phone in the dark theme", async ({
  page,
}: {
  page: Page;
}) => {
  await page.setViewportSize({ width: 360, height: 800 });
  await page.emulateMedia({ colorScheme: "dark" });
  await openPage(page, PAGE, "theme=System");

  await expectNoSidewaysScroll(page);
});

/*
 * The overall status banner ("Some Resources are Offline"):
 *   - In the default Modern visual theme (#11866, #11871), the hero banner is
 *     an ambient status card (white in Light, DARK_CARD in Dark) whose core
 *     emblem carries the owner's status colour with white icon ink, and whose
 *     title uses high-contrast ink for the active scheme.
 *   - In the Bold visual theme (#11871, #11873), the banner fills with the
 *     deepened status colour and renders white title words in both themes.
 */
test.describe("the overall status banner", () => {
  for (const theme of ["Light", "Dark"]) {
    test(`on a ${theme} page, the Modern hero card carries the status colour emblem and readable title`, async ({
      page,
    }: { page: Page }, testInfo: TestInfo) => {
      await openPage(page, PAGE, `theme=${theme}`);

      const banner: Locator = page.locator("#overview-alert");

      await expect(banner).toBeVisible();
      await expect(banner).toHaveCSS(
        "background-color",
        theme === "Light" ? "rgb(255, 255, 255)" : DARK_CARD,
      );
      // The fixture's page has a resource offline: the default Offline red.
      await expect(banner.locator(".status-hero-core")).toHaveCSS(
        "background-color",
        "rgb(253, 98, 94)",
      );
      await expect(banner.locator(".status-hero-core")).toHaveCSS(
        "color",
        "rgb(255, 255, 255)",
      );
      await expect(banner.locator(".status-hero-title")).toHaveCSS(
        "color",
        theme === "Light" ? "rgb(17, 24, 39)" : "rgb(248, 250, 252)",
      );

      await banner.screenshot({
        path: `${SCREENSHOTS}/${testInfo.project.name}-banner-${theme.toLowerCase()}.png`,
      });
    });

    test(`on a ${theme} page, the Bold theme fills the banner with the status colour and white words`, async ({
      page,
    }: { page: Page }, testInfo: TestInfo) => {
      await openPage(page, PAGE, `theme=${theme}&visualTheme=Bold`);

      const banner: Locator = page.locator("#overview-alert");

      await expect(banner).toBeVisible();
      await expect(page.locator("html")).toHaveAttribute(
        "data-status-page-style",
        "bold",
      );
      await expect(banner).not.toHaveCSS(
        "background-color",
        "rgb(255, 255, 255)",
      );
      await expect(banner).not.toHaveCSS("background-color", DARK_CARD);
      await expect(banner.locator(".status-hero-title")).toHaveCSS(
        "color",
        "rgb(255, 255, 255)",
      );

      await banner.screenshot({
        path: `${SCREENSHOTS}/${testInfo.project.name}-banner-bold-${theme.toLowerCase()}.png`,
      });
    });
  }
});

/*
 * The visitor's browser going offline under the page: "You're offline"
 * takes the page's place - its content and its footer - under the page's
 * logo and its tabs, which stay, so the visitor still sees whose page this
 * is. The card is drawn in the page's theme, and the page comes back as it
 * was. The card once stood alone on an empty page.
 */
test.describe("the browser going offline under the page", () => {
  for (const theme of ["Light", "Dark"]) {
    test(`on a ${theme} page, the card takes the page's place under its logo and tabs`, async ({
      page,
      context,
    }: {
      page: Page;
      context: BrowserContext;
    }, testInfo: TestInfo) => {
      await openPage(page, PAGE, `theme=${theme}`);

      await context.setOffline(true);

      const card: Locator = page.getByTestId("offline-screen");

      await expect(card).toBeVisible();
      await expect(page.getByTestId("offline-screen-title")).toHaveText(
        "You're offline",
      );
      await expect(page.getByTestId("offline-screen-try-again")).toBeVisible();

      // Whose page this is, and its tabs - the phone's or the wider one.
      const logo: Locator = page.locator("#status-page-logo");
      const tab: Locator = page
        .locator("#overview-nav-bar-item, #mobile-active-nav-bar-item")
        .filter({ visible: true });

      await expect(logo).toBeVisible();
      await expect(tab).toBeVisible();

      const [tabBox, cardBox] = await boxesInOneFrame([
        tab,
        card.locator(".oueb-card"),
      ]);

      expect(tabBox).not.toBeNull();
      expect(cardBox).not.toBeNull();
      expect(cardBox!.y).toBeGreaterThan(tabBox!.y + tabBox!.height);

      // The page's content is put away under it, not drawn below it.
      await expect(page.getByTestId("status-page-overview")).toBeHidden();

      // In the page's theme: a dark card on a dark page.
      const surface: Array<number> = await card
        .locator(".oueb-card")
        .evaluate((element: Element): Array<number> => {
          const NUMBER: RegExp = /\d+/g;

          return (getComputedStyle(element).backgroundColor.match(NUMBER) || [])
            .slice(0, 3)
            .map(Number);
        });

      expect(surface).toHaveLength(3);

      for (const channel of surface) {
        if (theme === "Dark") {
          expect(channel).toBeLessThan(80);
        } else {
          expect(channel).toBeGreaterThan(200);
        }
      }

      await expectNoSidewaysScroll(page);

      await shoot(page, testInfo, `offline-${theme.toLowerCase()}`);

      await context.setOffline(false);

      await expect(card).toHaveCount(0);
      await expect(page.getByTestId("status-page-overview")).toBeVisible();
      await expect(logo).toBeVisible();
    });
  }
});

/*
 * Straight, evenly spaced 90-day uptime bars (#13513).
 *
 * A fractional CSS gap (md:gap-[2.5px]) snaps to alternating 2px and 3px gaps
 * across 91 bars in real browsers, and 3px pill corners on narrow bars turn
 * each bar into an irregular rounded brushstroke. Verify in a real browser
 * that every strip keeps whole-pixel gaps (all equal after pixel snapping),
 * straight 0px corners, uniform layout width, and flush top/bottom edges.
 *
 * Snapped to the screen's pixels, which on the phone are 1/2.75 of a CSS
 * pixel: since #14992 every bar is as many of them wide as every other, which
 * StatusPageDayBars.spec.ts reads off the painted page.
 */
test.describe("the 90-day uptime bars stay straight and evenly spaced (#13513)", () => {
  interface UptimeStripGeometry {
    barCount: number;
    columnGap: string;
    borderRadii: Array<string>;
    uniqueSnappedGaps: Array<number>;
    minExactWidth: number;
    maxExactWidth: number;
    minSnappedWidth: number;
    maxSnappedWidth: number;
    minTop: number;
    maxTop: number;
    minHeight: number;
    maxHeight: number;
  }

  const readStripGeometries: (
    page: Page,
  ) => Promise<Array<UptimeStripGeometry>> = async (
    page: Page,
  ): Promise<Array<UptimeStripGeometry>> => {
    return page.evaluate((): Array<UptimeStripGeometry> => {
      const graphs: Array<Element> = Array.from(
        document.querySelectorAll('[data-testid="day-uptime-graph"]'),
      );

      return graphs.map((graph: Element): UptimeStripGeometry => {
        const graphStyle: CSSStyleDeclaration = getComputedStyle(graph);
        const bars: Array<Element> = Array.from(
          graph.querySelectorAll('[data-testid="uptime-bar"]'),
        );
        const rects: Array<DOMRect> = bars.map((bar: Element) => {
          return bar.getBoundingClientRect();
        });
        const borderRadii: Array<string> = Array.from(
          new Set(
            bars.map((bar: Element) => {
              return getComputedStyle(bar).borderRadius;
            }),
          ),
        );
        const snap: (position: number) => number = (
          position: number,
        ): number => {
          return Math.round(position * window.devicePixelRatio);
        };
        const snappedGaps: Set<number> = new Set<number>();

        for (let index: number = 1; index < rects.length; index++) {
          const previous: DOMRect = rects[index - 1]!;
          const current: DOMRect = rects[index]!;
          snappedGaps.add(snap(current.left) - snap(previous.right));
        }

        const exactWidths: Array<number> = rects.map((rect: DOMRect) => {
          return rect.width;
        });
        const snappedWidths: Array<number> = rects.map((rect: DOMRect) => {
          return snap(rect.right) - snap(rect.left);
        });
        const tops: Array<number> = rects.map((rect: DOMRect) => {
          return rect.top;
        });
        const heights: Array<number> = rects.map((rect: DOMRect) => {
          return rect.height;
        });

        return {
          barCount: bars.length,
          columnGap: graphStyle.columnGap,
          borderRadii: borderRadii,
          uniqueSnappedGaps: Array.from(snappedGaps).sort(
            (first: number, second: number) => {
              return first - second;
            },
          ),
          minExactWidth: Math.min(...exactWidths),
          maxExactWidth: Math.max(...exactWidths),
          minSnappedWidth: Math.min(...snappedWidths),
          maxSnappedWidth: Math.max(...snappedWidths),
          minTop: Math.min(...tops),
          maxTop: Math.max(...tops),
          minHeight: Math.min(...heights),
          maxHeight: Math.max(...heights),
        };
      });
    });
  };

  for (const theme of ["Light", "Dark"]) {
    test(`every 90-day strip on the ${theme} overview draws straight bars with uniform whole-pixel gaps`, async ({
      page,
    }: {
      page: Page;
    }, testInfo: TestInfo) => {
      await openPage(page, PAGE, `theme=${theme}`);

      const strips: Array<UptimeStripGeometry> =
        await readStripGeometries(page);

      expect(strips.length).toBeGreaterThan(0);

      const isPhone: boolean = testInfo.project.name === "mobile-chromium";

      for (const strip of strips) {
        expect(strip.barCount).toBe(91);
        expect(strip.columnGap).toBe(isPhone ? "1px" : "2px");
        expect(strip.borderRadii).toEqual(["0px"]);
        // One CSS pixel of the phone's screen, to the nearest whole one.
        expect(strip.uniqueSnappedGaps).toEqual([isPhone ? 3 : 2]);
        expect(strip.maxExactWidth - strip.minExactWidth).toBeLessThan(0.1);
        expect(strip.maxSnappedWidth - strip.minSnappedWidth).toBe(0);
        expect(strip.maxTop - strip.minTop).toBeLessThan(0.1);
        expect(strip.maxHeight - strip.minHeight).toBeLessThan(0.1);
      }

      await expectNoSidewaysScroll(page);
    });
  }

  test("tablet width (768px) also keeps uniform 2px gaps and straight 0px corners", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    test.skip(
      testInfo.project.name !== "chromium",
      "Tablet viewport is covered once under desktop chromium.",
    );

    await page.setViewportSize({ width: 768, height: 900 });
    await openPage(page, PAGE, "theme=Light");

    const strips: Array<UptimeStripGeometry> = await readStripGeometries(page);

    expect(strips.length).toBeGreaterThan(0);

    for (const strip of strips) {
      expect(strip.barCount).toBe(91);
      expect(strip.columnGap).toBe("2px");
      expect(strip.borderRadii).toEqual(["0px"]);
      expect(strip.uniqueSnappedGaps).toEqual([2]);
      expect(strip.maxExactWidth - strip.minExactWidth).toBeLessThan(0.1);
      expect(strip.maxSnappedWidth - strip.minSnappedWidth).toBe(0);
      expect(strip.maxTop - strip.minTop).toBeLessThan(0.1);
      expect(strip.maxHeight - strip.minHeight).toBeLessThan(0.1);
    }

    await expectNoSidewaysScroll(page);
  });
});
