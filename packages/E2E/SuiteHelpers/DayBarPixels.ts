import {
  Browser,
  BrowserContext,
  CDPSession,
  chromium,
  Page,
} from "@playwright/test";

/*
 * The strips of day bars (Common/UI/Components/Graphs/DayBars) as the screen
 * shows them, pixel by pixel (#14992).
 *
 * Read from a picture rather than from the bars' boxes: a box can start a
 * third of the way through a pixel of the screen, and which way the browser
 * rounds it is the whole of what makes one bar wider than the next.
 *
 * And in a browser started at the screen's own scale rather than with
 * Playwright's deviceScaleFactor: that one draws the page for a plain screen
 * and enlarges it, so a bar rounds to CSS pixels, as no real screen does.
 */

export interface ScreenAtScale {
  page: Page;
  // Resizes the browser's window, as its owner would.
  resizeTo: (size: { width: number; height: number }) => Promise<void>;
  close: () => Promise<void>;
}

export async function openScreenAtScale(data: {
  scale: number;
  width: number;
  height: number;
  baseURL: string;
}): Promise<ScreenAtScale> {
  const browser: Browser = await chromium.launch({
    args: [
      `--force-device-scale-factor=${data.scale}`,
      `--window-size=${data.width},${data.height}`,
    ],
  });
  // Nothing of the project's own device, which would come with its scale.
  const asTheScreenIs: Record<string, unknown> = {
    viewport: null,
    deviceScaleFactor: undefined,
    isMobile: undefined,
    hasTouch: undefined,
  };
  const context: BrowserContext = await browser.newContext({
    ...asTheScreenIs,
    baseURL: data.baseURL,
    timezoneId: "UTC",
    locale: "en-GB",
  });
  const page: Page = await context.newPage();
  const session: CDPSession = await context.newCDPSession(page);

  return {
    page: page,
    resizeTo: async (size: {
      width: number;
      height: number;
    }): Promise<void> => {
      const { windowId } = await session.send("Browser.getWindowForTarget");

      await session.send("Browser.setWindowBounds", {
        windowId: windowId,
        bounds: size,
      });
      /*
       * To within a pixel, since a width need not be whole in the screen's
       * own, and at rest: a window can pass a pixel wider on its way.
       */
      await page.evaluate(async (width: number): Promise<void> => {
        const nextFrame: () => Promise<void> = async (): Promise<void> => {
          await new Promise<void>((resolve: () => void) => {
            requestAnimationFrame(() => {
              resolve();
            });
          });
        };
        let framesAtRest: number = 0;
        let last: number = 0;

        while (framesAtRest < 10) {
          await nextFrame();

          const isThere: boolean =
            Math.abs(window.innerWidth - width) <= 1 &&
            window.innerWidth === last;

          framesAtRest = isThere ? framesAtRest + 1 : 0;
          last = window.innerWidth;
        }
      }, size.width);
    },
    close: async (): Promise<void> => {
      await browser.close();
    },
  };
}

export interface DrawnStrip {
  barCount: number;
  // Each width found among the bars, and among the gaps, in screen pixels.
  barWidths: Array<number>;
  gapWidths: Array<number>;
  // Pixels from the first bar to the last that are neither bar nor gap.
  blurredPixels: number;
  // Where the first bar starts and the last one ends, from the page's left.
  start: number;
  end: number;
}

interface StripPlace {
  middle: number;
  left: number;
  right: number;
}

/*
 * Every strip in the window. While the picture is taken the bars are black on
 * white, whatever their days and the theme: the hatched ones have pale pixels
 * of their own. Only colours change, so nothing moves.
 */
export async function readDrawnStrips(page: Page): Promise<Array<DrawnStrip>> {
  const style: { remove: () => Promise<void> } = await blackOnWhite(page);

  const places: Array<StripPlace> = await page.evaluate(
    (): Array<StripPlace> => {
      return Array.from(document.querySelectorAll(".day-bars"))
        .map((strip: Element): StripPlace => {
          const box: DOMRect = strip.getBoundingClientRect();
          const scale: number = window.devicePixelRatio;

          return {
            middle: Math.round((box.top + box.height / 2) * scale),
            left: Math.floor(box.left * scale),
            right: Math.ceil(box.right * scale),
          };
        })
        .filter((place: StripPlace): boolean => {
          return (
            place.middle > 0 &&
            place.middle < window.innerHeight * window.devicePixelRatio
          );
        });
    },
  );

  const picture: string = (await page.screenshot()).toString("base64");

  await style.remove();

  return page.evaluate(
    async (data: {
      picture: string;
      places: Array<StripPlace>;
    }): Promise<Array<DrawnStrip>> => {
      const bytes: Uint8Array<ArrayBuffer> = Uint8Array.from(
        atob(data.picture),
        (character: string): number => {
          return character.charCodeAt(0);
        },
      );
      const bitmap: ImageBitmap = await createImageBitmap(
        new Blob([bytes], { type: "image/png" }),
      );
      const canvas: OffscreenCanvas = new OffscreenCanvas(
        bitmap.width,
        bitmap.height,
      );
      const context: OffscreenCanvasRenderingContext2D =
        canvas.getContext("2d")!;
      context.drawImage(bitmap, 0, 0);

      const distinct: (values: Array<number>) => Array<number> = (
        values: Array<number>,
      ): Array<number> => {
        return Array.from(new Set(values)).sort(
          (first: number, second: number): number => {
            return first - second;
          },
        );
      };

      return data.places.map((place: StripPlace): DrawnStrip => {
        // A pixel to either side, for a bar that is drawn past the strip.
        const left: number = Math.max(place.left - 1, 0);
        const right: number = Math.min(place.right + 1, bitmap.width);
        const row: Uint8ClampedArray = context.getImageData(
          left,
          place.middle,
          right - left,
          1,
        ).data;

        const runs: Array<{ kind: string; start: number; length: number }> = [];

        for (let index: number = 0; index < right - left; index++) {
          const lightness: number = row[index * 4]!;
          const kind: string =
            lightness === 0 ? "bar" : lightness === 255 ? "gap" : "blurred";
          const last:
            | { kind: string; start: number; length: number }
            | undefined = runs[runs.length - 1];

          if (last?.kind === kind) {
            last.length++;
          } else {
            runs.push({ kind: kind, start: left + index, length: 1 });
          }
        }

        const kinds: Array<string> = runs.map((run: { kind: string }) => {
          return run.kind;
        });
        const strip: typeof runs = runs.slice(
          Math.max(kinds.indexOf("bar"), 0),
          kinds.lastIndexOf("bar") + 1,
        );
        const lengthsOf: (kind: string) => Array<number> = (
          kind: string,
        ): Array<number> => {
          return strip
            .filter((run: { kind: string }): boolean => {
              return run.kind === kind;
            })
            .map((run: { length: number }): number => {
              return run.length;
            });
        };
        const last: { start: number; length: number } | undefined =
          strip[strip.length - 1];

        return {
          barCount: lengthsOf("bar").length,
          barWidths: distinct(lengthsOf("bar")),
          gapWidths: distinct(lengthsOf("gap")),
          blurredPixels: lengthsOf("blurred").reduce(
            (total: number, length: number): number => {
              return total + length;
            },
            0,
          ),
          start: strip[0]?.start ?? 0,
          end: last ? last.start + last.length : 0,
        };
      });
    },
    { picture: picture, places: places },
  );
}

async function blackOnWhite(
  page: Page,
): Promise<{ remove: () => Promise<void> }> {
  await page.evaluate((): void => {
    const style: HTMLStyleElement = document.createElement("style");

    style.id = "day-bars-black-on-white";
    // An id's weight, over any theme's own rule for a bar with no data.
    style.textContent = `
      :is(#none, .day-bars) { background: #fff !important; }
      :is(#none, .day-bars) > .day-bar {
        background: #000 !important;
        box-shadow: none !important;
        opacity: 1 !important;
        transition: none !important;
      }
      :is(#none, .day-bars) > .day-bar::before,
      :is(#none, .day-bars) > .day-bar > * {
        visibility: hidden !important;
      }
    `;
    document.head.appendChild(style);
  });

  return {
    remove: async (): Promise<void> => {
      await page.evaluate((): void => {
        document.getElementById("day-bars-black-on-white")?.remove();
      });
    },
  };
}
