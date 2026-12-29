import {
  CDPSession,
  expect,
  Locator,
  Page,
  test,
  TestInfo,
} from "@playwright/test";
import {
  DrawnStrip,
  openScreenAtScale,
  readDrawnStrips,
  ScreenAtScale,
} from "../SuiteHelpers/DayBarPixels";
import { boxesInOneFrame, FrameBox } from "../SuiteHelpers/Frames";
import { expectNoSidewaysScroll } from "../SuiteHelpers/PageFit";

/*
 * The day bars of a status page, on the pixels of the screen (#14992).
 *
 * Ninety-one bars that share out the width of their card come out 8 pixels
 * wide here and 9 there. Every bar is the same whole number of the screen's
 * pixels instead, and every gap, and what is left over goes to both ends of
 * the list: at any width of the window and any scale of the screen, from the
 * first frame, with the names and dates lined up with the bars. See README.md.
 */

const PAGE: string = "/status-page/00000000-0000-4000-8000-000000000001";
const OVERVIEW: string = `${PAGE}?theme=Light&allOperational=1`;

const BAR_COUNT: number = 91;

const openOverview: (page: Page, path?: string) => Promise<void> = async (
  page: Page,
  path: string = OVERVIEW,
): Promise<void> => {
  await page.goto(path);
  await expect(page.getByTestId("day-uptime-graph").first()).toBeVisible();
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
};

const firstStrip: (page: Page) => Locator = (page: Page): Locator => {
  return page.getByTestId("day-uptime-graph").first();
};

/*
 * A plain screen, a laptop scaled to 125% or 150%, the browser's own zoom, a
 * dense laptop and three phones.
 */
const SCALES: Array<number> = [0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.625, 3];

const WINDOW_WIDTHS: Array<number> = [1280, 1111, 1000, 768, 640, 500, 390];

test.describe("every day bar and gap is the same whole number of pixels", () => {
  test.beforeEach(() => {
    test.skip(
      test.info().project.name !== "chromium",
      "Each test starts a browser of its own, at a phone's width too.",
    );
  });

  for (const scale of SCALES) {
    test(`on a screen at ${Math.round(scale * 100)}%, as its window is resized`, async ({
      baseURL,
    }: {
      baseURL: string | undefined;
    }) => {
      const screen: ScreenAtScale = await openScreenAtScale({
        scale: scale,
        width: WINDOW_WIDTHS[0]!,
        height: 1000,
        baseURL: baseURL || "",
      });
      const page: Page = screen.page;

      try {
        await openOverview(page);

        for (const width of WINDOW_WIDTHS) {
          await screen.resizeTo({ width: width, height: 1000 });

          const message: string = `a window ${width} pixels wide`;

          // Before the picture, after which Chromium can lay out a pixel off.
          const [list, header, axis]: Array<FrameBox> = await boxesInOneFrame([
            page.getByTestId("status-page-group-body").first(),
            page.getByTestId("status-page-resource-header").first(),
            page.getByTestId("uptime-time-axis").first(),
          ]);
          const strips: Array<DrawnStrip> = await readDrawnStrips(page);

          expect(strips.length, message).toBeGreaterThan(0);

          for (const strip of strips) {
            expect(strip, message).toMatchObject({
              barCount: BAR_COUNT,
              barWidths: [expect.any(Number)],
              gapWidths: [expect.any(Number)],
              blurredPixels: 0,
            });
          }

          // The names and the dates start and end with the bars.
          const strip: DrawnStrip = strips[0]!;

          for (const box of [header!, axis!]) {
            expect(
              Math.abs(box.x * scale - strip.start),
              message,
            ).toBeLessThanOrEqual(1);
            expect(
              Math.abs((box.x + box.width) * scale - strip.end),
              message,
            ).toBeLessThanOrEqual(1);
          }

          // Less is left over than would make every bar a pixel wider.
          const before: number = strip.start - list!.x * scale;
          const after: number = (list!.x + list!.width) * scale - strip.end;

          expect(before + after, message).toBeLessThan(BAR_COUNT + 1);
          expect(Math.abs(before - after), message).toBeLessThan(3);
        }
      } finally {
        await screen.close();
      }
    });
  }

  test("at every width a card can have", async ({ page }: { page: Page }) => {
    await openOverview(page);

    /*
     * Laid out, not painted: each bar and gap a whole number of pixels, give
     * or take the sixty-fourths a browser lays out in.
     */
    const uneven: Array<string> = await page.evaluate((): Array<string> => {
      const list: HTMLElement = document
        .querySelector('[data-testid="day-uptime-graph"]')!
        .closest<HTMLElement>('[data-testid="status-page-group-body"]')!;
      const strip: Element = list.querySelector(".day-bars")!;
      const found: Array<string> = [];

      for (let width: number = 260; width <= 900; width += 0.5) {
        list.style.width = `${width}px`;

        const boxes: Array<DOMRect> = Array.from(strip.children).map(
          (bar: Element): DOMRect => {
            return bar.getBoundingClientRect();
          },
        );
        const sizes: Set<number> = new Set<number>();
        const gaps: Set<number> = new Set<number>();

        boxes.forEach((box: DOMRect, index: number): void => {
          sizes.add(Math.round(box.width * 16) / 16);

          if (index > 0) {
            gaps.add(
              Math.round((box.left - boxes[index - 1]!.right) * 16) / 16,
            );
          }
        });

        const all: Array<number> = [...sizes, ...gaps];

        if (
          sizes.size !== 1 ||
          gaps.size !== 1 ||
          !all.every(Number.isInteger) ||
          Math.min(...all) < 1
        ) {
          found.push(`${width}: bars ${[...sizes]}, gaps ${[...gaps]}`);
        }
      }

      list.style.width = "";

      return found;
    });

    expect(uneven).toEqual([]);
  });
});

test.describe("the strip is drawn once, right", () => {
  test("from its first frame", async ({ page }: { page: Page }) => {
    /*
     * Every place the first strip's bars are laid out in, from the moment
     * React puts it in the page - before anything of it is painted - on.
     */
    await page.addInitScript((): void => {
      const layouts: Array<string> = [];

      (window as unknown as { __stripLayouts: Array<string> }).__stripLayouts =
        layouts;

      const read: () => void = (): void => {
        const strip: Element | null = document.querySelector(
          '[data-testid="day-uptime-graph"]',
        );

        if (!strip) {
          return;
        }

        const left: number = strip.getBoundingClientRect().left;
        const layout: string = Array.from(strip.children)
          .map((bar: Element): string => {
            const box: DOMRect = bar.getBoundingClientRect();

            return `${(box.left - left).toFixed(2)}+${box.width.toFixed(2)}`;
          })
          .join(" ");

        if (layouts[layouts.length - 1] !== layout) {
          layouts.push(layout);
        }
      };

      new MutationObserver(read).observe(document, {
        childList: true,
        subtree: true,
      });

      const everyFrame: () => void = (): void => {
        read();
        requestAnimationFrame(everyFrame);
      };
      requestAnimationFrame(everyFrame);
    });

    await openOverview(page);
    await page.waitForTimeout(500);

    const layouts: Array<string> = await page.evaluate((): Array<string> => {
      return (window as unknown as { __stripLayouts: Array<string> })
        .__stripLayouts;
    });

    expect(layouts).toHaveLength(1);
    expect(layouts[0]!.split(" ")).toHaveLength(BAR_COUNT);
  });

  test("again when the reader zooms, without a reload", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    test.skip(
      testInfo.project.name !== "chromium",
      "A desktop browser's zoom: a phone's leaves the layout as it is.",
    );

    await openOverview(page);

    const session: CDPSession = await page.context().newCDPSession(page);

    // To a page, a zoomed window has fewer pixels, each of more of the screen's.
    for (const zoom of [1.5, 2, 1.25, 0.8, 1]) {
      await session.send("Emulation.setDeviceMetricsOverride", {
        width: Math.round(1280 / zoom),
        height: Math.round(720 / zoom),
        deviceScaleFactor: zoom,
        mobile: false,
      });

      // How far any bar's place and width are from whole pixels of the screen.
      await expect
        .poll(
          async (): Promise<number> => {
            return firstStrip(page).evaluate((strip: Element): number => {
              const ratio: number = window.devicePixelRatio;
              const boxes: Array<DOMRect> = Array.from(strip.children).map(
                (bar: Element): DOMRect => {
                  return bar.getBoundingClientRect();
                },
              );
              const start: number = boxes[0]!.left;
              const step: number = Math.round((boxes[1]!.left - start) * ratio);

              return Math.max(
                ...boxes.map((box: DOMRect, index: number): number => {
                  const place: number = (box.left - start) * ratio;
                  const width: number = box.width * ratio;

                  return Math.max(
                    Math.abs(place - index * step),
                    Math.abs(width - Math.round(width)),
                  );
                }),
              );
            });
          },
          { message: `zoomed to ${zoom * 100}%` },
        )
        .toBeLessThan(0.1);

      expect(
        await page.evaluate((): number => {
          return window.devicePixelRatio;
        }),
      ).toBeCloseTo(zoom, 5);
    }
  });
});

test.describe("each bar is still its own day", () => {
  test("wherever the pointer is on it, and from the keyboard", async ({
    page,
  }: {
    page: Page;
  }, testInfo: TestInfo) => {
    await openOverview(page);
    await firstStrip(page).scrollIntoViewIfNeeded();

    // The bars share one cell of the strip's grid: none may cover another.
    const covered: Array<string> = await firstStrip(page).evaluate(
      (strip: Element): Array<string> => {
        const found: Array<string> = [];

        Array.from(strip.children).forEach(
          (bar: Element, index: number): void => {
            const box: DOMRect = bar.getBoundingClientRect();

            for (const x of [
              box.left + 0.25,
              box.left + box.width / 2,
              box.right - 0.25,
            ]) {
              if (
                document.elementFromPoint(x, box.top + box.height / 2) !== bar
              ) {
                found.push(`bar ${index} at ${x}`);
              }
            }
          },
        );

        return found;
      },
    );

    expect(covered).toEqual([]);

    const bars: Locator = firstStrip(page).getByTestId("uptime-bar");
    const today: Locator = bars.nth(BAR_COUNT - 1);

    await today.focus();
    await page.keyboard.press("ArrowLeft");
    await page.keyboard.press("ArrowLeft");

    const twoDaysAgo: Locator = bars.nth(BAR_COUNT - 3);

    await expect(twoDaysAgo).toBeFocused();
    await expect(twoDaysAgo).toHaveCSS("outline-style", "solid");
    await expect(twoDaysAgo).toHaveCSS("outline-offset", "-2px");

    await page.keyboard.press("Enter");
    await expect(page.getByRole("dialog")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toHaveCount(0);

    if (testInfo.project.name === "mobile-chromium") {
      await bars.nth(40).tap();
    } else {
      await bars.nth(40).click();
    }

    await expect(page.getByRole("dialog")).toBeVisible();
  });

  test("running left to right on a page that reads from the right, its names over its bars", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page, `${OVERVIEW}&lang=fa`);
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");

    const bars: Locator = firstStrip(page).getByTestId("uptime-bar");
    const [first, last, header, axis]: Array<FrameBox> = await boxesInOneFrame([
      bars.first(),
      bars.last(),
      page.getByTestId("status-page-resource-header").first(),
      page.getByTestId("uptime-time-axis").first(),
    ]);

    expect(first!.x).toBeLessThan(last!.x);

    for (const box of [header!, axis!]) {
      expect(Math.abs(box.x - first!.x)).toBeLessThan(0.1);
      expect(
        Math.abs(box.x + box.width - (last!.x + last!.width)),
      ).toBeLessThan(0.1);
    }

    // The words under them are read from the right, in the page's digits.
    await expect(
      page
        .getByTestId("uptime-time-axis")
        .first()
        .getByText("۹۰ روز پیش", { exact: true }),
    ).toHaveCSS("direction", "rtl");
    await expectNoSidewaysScroll(page);
  });

  test("in a row that fills its card in a browser without round()", async ({
    page,
  }: {
    page: Page;
  }) => {
    await openOverview(page);

    const removed: number = await page.evaluate((): number => {
      let count: number = 0;

      for (const sheet of Array.from(document.styleSheets)) {
        let rules: CSSRuleList;

        try {
          rules = sheet.cssRules;
        } catch {
          // Another site's stylesheet, which cannot be read.
          continue;
        }

        for (let index: number = rules.length - 1; index >= 0; index--) {
          const rule: CSSRule = rules[index]!;

          if (
            rule instanceof CSSSupportsRule &&
            rule.cssText.includes(".day-bars")
          ) {
            sheet.deleteRule(index);
            count++;
          }
        }
      }

      return count;
    });

    expect(removed).toBe(1);

    const row: { start: number; end: number; widths: Array<number> } =
      await firstStrip(page).evaluate((strip: Element) => {
        const box: DOMRect = strip.getBoundingClientRect();
        const boxes: Array<DOMRect> = Array.from(strip.children).map(
          (bar: Element): DOMRect => {
            return bar.getBoundingClientRect();
          },
        );

        return {
          start: boxes[0]!.left - box.left,
          end: box.right - boxes[boxes.length - 1]!.right,
          widths: boxes.map((bar: DOMRect): number => {
            return bar.width;
          }),
        };
      });

    expect(row.widths).toHaveLength(BAR_COUNT);
    expect(Math.abs(row.start)).toBeLessThan(0.1);
    expect(Math.abs(row.end)).toBeLessThan(0.1);
    expect(Math.max(...row.widths) - Math.min(...row.widths)).toBeLessThan(0.1);
  });
});
