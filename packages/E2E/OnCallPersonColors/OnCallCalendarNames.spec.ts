import { expect, Locator, Page, test } from "@playwright/test";
import fs from "fs";
import path from "path";

/*
 * "Long names are cut off in the calendar although the block has room" - a
 * customer (#16338).
 *
 * The final schedule's calendar in a browser, against the offline fixture
 * (OnCallPersonColors/Fixture): what each block shows of who is on call and
 * of whom they cover for. A block's words
 *
 *   - run on for as many lines as the block has room for, and are cut only
 *     where it is full, at the end of a line;
 *   - are on one line where that is all there is: a shift of an hour or less,
 *     a month's block. The name comes first, and the time gives way to it;
 *   - are written down the block where it is too narrow for a word, in a
 *     phone's week;
 *   - never leave the block, and are cut at their own end whichever way the
 *     page and the name read;
 *   - lie over the line of the current time, which passes behind them (#22174).
 *
 * Its hours, over them, are never cut through a time: where the day is too
 * narrow for both, until when is on a line of its own (#22204).
 *
 * The agenda says all of them, a day's shifts beside its date.
 *
 * Screenshots land in output/playwright/on-call-person-colors-ui/, named
 * *-synthetic.png because every record in them is fabricated.
 */

const PROJECT_ID: string = "10000000-0000-4000-8000-000000013789";
const PRIMARY_ID: string = "50000000-0000-4000-8000-000000000001";
const SCHEDULE_PATH: string = `/dashboard/${PROJECT_ID}/on-call-duty/schedules/${PRIMARY_ID}`;

/*
 * Wednesday of the week every page draws, at a time of the day no shift
 * starts at: the line of the current time is then on nobody's name.
 */
const NOW: Date = new Date("2026-12-09T20:30:00.000Z");

const ALEXANDRA: string = "Alexandra Papadopoulos-Whitfield";
const HUBERT: string = "Hubert Wolfeschlegelsteinhausenbergerdorff";
const MAXIMILIANA: string =
  "Maximiliana Konstantinopoulou de la Fontaine-Beauregard";
const SHIRIN: string = "شیرین محمدی‌نژاد تهرانی";
const YAMADA: string = "山田太郎左衛門尉信長";

const SCREENSHOTS: string = path.resolve(
  __dirname,
  "../../../output/playwright/on-call-person-colors-ui",
);

const PHONE: { width: number; height: number } = { width: 390, height: 844 };
// A week's days beside the side menu: about 70px of words each.
const TABLET: { width: number; height: number } = { width: 768, height: 1024 };

// Half a pixel of rounding either way is no overlap.
const ROUNDING: number = 1;

interface Box {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

interface Block {
  // What a screen reader hears: the names, then when.
  label: string;
  // What the block shows.
  words: string;
  block: Box;
  // The box of the words, cut or whole.
  title: Box;
  // The lines of words in that box: where each of them is.
  lines: Array<Box>;
  lineHeight: number;
  // Whether any of the words are cut short.
  isCut: boolean;
  // Whether the words are written down the block.
  isVertical: boolean;
  // Whether the block's time is shown over them.
  showsItsTime: boolean;
  // Where the block's padding begins under its words.
  roomUntil: number;
}

async function open(page: Page, query: string, now: Date = NOW): Promise<void> {
  await page.clock.setFixedTime(now);
  await page.goto(`${SCHEDULE_PATH}?${query}`);
  await expect(
    page.getByTestId("layers-preview-calendar-event").first(),
  ).toBeVisible();

  if (query.includes("away=1")) {
    // The calendar is drawn again once the time away is read.
    await expect(
      page.locator(".oneuptime-calendar-event-subtitle").first(),
    ).toBeAttached();
  }

  // The words are measured in the Dashboard's own font.
  await page.evaluate(async (): Promise<void> => {
    await document.fonts.ready;
  });
}

async function showView(
  page: Page,
  view: "month" | "week" | "day" | "agenda",
): Promise<void> {
  const button: Locator = page.getByTestId(`calendar-view-switch-${view}`);

  await button.click();
  await expect(button).toHaveAttribute("aria-pressed", "true");
  // The pointer off the blocks, which draw differently under it.
  await page.mouse.move(0, 0);
}

async function readBlocks(page: Page): Promise<Array<Block>> {
  return page
    .getByTestId("layers-preview-calendar-event")
    .evaluateAll((buttons: Array<HTMLElement>): Array<Block> => {
      const boxOf: (rect: DOMRect) => Box = (rect: DOMRect): Box => {
        return {
          left: rect.left,
          top: rect.top,
          right: rect.right,
          bottom: rect.bottom,
        };
      };

      return buttons.map((button: HTMLElement): Block => {
        const block: HTMLElement = button.closest<HTMLElement>(".rbc-event")!;
        const title: HTMLElement = button.querySelector<HTMLElement>(
          ".oneuptime-calendar-event-title",
        )!;
        const titleStyle: CSSStyleDeclaration = window.getComputedStyle(title);
        const blockStyle: CSSStyleDeclaration = window.getComputedStyle(block);
        const titleBox: Box = boxOf(title.getBoundingClientRect());
        const isVertical: boolean =
          titleStyle.writingMode.startsWith("vertical");

        const range: Range = document.createRange();
        range.selectNodeContents(title);

        // Pieces of a line - a sign, a name - are one line; one cut off is none.
        const lines: Array<Box> = [];

        for (const rect of Array.from(range.getClientRects())) {
          const middle: number = isVertical
            ? (rect.left + rect.right) / 2
            : (rect.top + rect.bottom) / 2;
          const isInView: boolean =
            rect.width > 0 &&
            rect.height > 0 &&
            (isVertical
              ? middle > titleBox.left && middle < titleBox.right
              : middle > titleBox.top && middle < titleBox.bottom);

          if (!isInView) {
            continue;
          }

          const line: Box | undefined = lines.find((each: Box): boolean => {
            return isVertical
              ? middle > each.left && middle < each.right
              : middle > each.top && middle < each.bottom;
          });

          if (line) {
            line.left = Math.min(line.left, rect.left);
            line.top = Math.min(line.top, rect.top);
            line.right = Math.max(line.right, rect.right);
            line.bottom = Math.max(line.bottom, rect.bottom);
          } else {
            lines.push(boxOf(rect));
          }
        }

        const label: HTMLElement | null =
          block.querySelector<HTMLElement>(".rbc-event-label");

        return {
          label: button.getAttribute("aria-label") || "",
          words: title.textContent || "",
          block: boxOf(block.getBoundingClientRect()),
          title: titleBox,
          lines: lines,
          lineHeight: parseFloat(titleStyle.lineHeight),
          isCut: [title, ...Array.from(title.querySelectorAll("*"))].some(
            (each: Element): boolean => {
              return (
                (each.scrollWidth > each.clientWidth + 1 ||
                  each.scrollHeight > each.clientHeight + 1) &&
                // An inline box has no size of its own to be cut to.
                window.getComputedStyle(each).display !== "inline"
              );
            },
          ),
          isVertical: isVertical,
          showsItsTime: Boolean(label && label.offsetWidth > 1),
          roomUntil:
            block.getBoundingClientRect().bottom -
            parseFloat(blockStyle.paddingBottom) -
            parseFloat(blockStyle.borderBottomWidth),
        };
      });
    });
}

function blocksOf(blocks: Array<Block>, name: string): Array<Block> {
  const found: Array<Block> = blocks.filter((block: Block): boolean => {
    return block.words.includes(name);
  });

  expect({ name, drawn: found.length > 0 }).toEqual({ name, drawn: true });

  return found;
}

function heightOf(box: Box): number {
  return box.bottom - box.top;
}

// Whatever a block shows of its words is inside it: nothing is drawn over its edge.
function expectWordsInTheirBlocks(blocks: Array<Block>): void {
  expect(blocks.length).toBeGreaterThan(0);

  for (const block of blocks) {
    expect({
      block: block.label,
      shown: block.lines.length > 0,
      left: block.title.left >= block.block.left - ROUNDING,
      right: block.title.right <= block.block.right + ROUNDING,
      top: block.title.top >= block.block.top - ROUNDING,
      bottom: block.title.bottom <= block.block.bottom + ROUNDING,
    }).toEqual({
      block: block.label,
      shown: true,
      left: true,
      right: true,
      top: true,
      bottom: true,
    });
  }
}

/*
 * The rule: words are cut only where the block is full - with less than a
 * line left under them - and at the end of a line, never through one.
 */
function expectCutOnlyWhereFull(blocks: Array<Block>): void {
  for (const block of blocks) {
    const roomLeft: number = block.roomUntil - block.title.bottom;

    expect({
      block: block.label,
      cutWithRoomLeft: block.isCut && roomLeft >= block.lineHeight,
      // What it shows of its words is whole lines.
      partOfALine:
        Math.abs(
          heightOf(block.title) / block.lineHeight -
            Math.round(heightOf(block.title) / block.lineHeight),
        ) > 0.1,
    }).toEqual({
      block: block.label,
      cutWithRoomLeft: false,
      partOfALine: false,
    });
  }
}

async function shot(page: Page, name: string): Promise<void> {
  fs.mkdirSync(SCREENSHOTS, { recursive: true });
  await page.getByTestId("layers-preview").screenshot({
    path: path.join(SCREENSHOTS, `calendar-names-${name}-synthetic.png`),
  });
}

test.describe("a week", () => {
  test("a name longer than its day is wide runs on under itself, whole, where its block has room", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "people=long&hours=office");

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);
    expectCutOnlyWhereFull(blocks);

    // Office hours and the nights around them: every block has room for its name.
    for (const name of [ALEXANDRA, HUBERT, MAXIMILIANA]) {
      for (const block of blocksOf(blocks, name)) {
        expect({ block: block.label, isCut: block.isCut }).toEqual({
          block: block.label,
          isCut: false,
        });
        expect(block.lines.length).toBeGreaterThan(1);
        // Under its time, which is still there.
        expect(block.showsItsTime).toBe(true);
      }
    }

    await shot(page, "week");
  });

  test("where the block is full the name is cut, at the end of its last line", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "people=long&hours=short");

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);
    expectCutOnlyWhereFull(blocks);

    // Three hours: room for some of her names, and no more than some.
    const releases: Array<Block> = blocksOf(blocks, MAXIMILIANA).filter(
      (block: Block): boolean => {
        return block.label.endsWith("14:00 – 17:00");
      },
    );

    expect(releases.length).toBeGreaterThan(0);

    for (const block of releases) {
      expect({ block: block.label, isCut: block.isCut }).toEqual({
        block: block.label,
        isCut: true,
      });
      expect(block.lines.length).toBeGreaterThan(1);
    }

    await shot(page, "week-short-shifts");
  });

  test("a shift of an hour or less shows who has it, not only when", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "people=long&hours=short");

    const short: Array<Block> = (await readBlocks(page)).filter(
      (block: Block): boolean => {
        return (
          block.label.endsWith("09:00 – 10:00") ||
          block.label.endsWith("12:00 – 12:30")
        );
      },
    );

    // Seven days of each.
    expect(short).toHaveLength(14);

    for (const block of short) {
      expect({
        block: block.label,
        lines: block.lines.length,
        showsItsTime: block.showsItsTime,
      }).toEqual({ block: block.label, lines: 1, showsItsTime: false });
    }

    /*
     * On top of whatever is drawn under it, too: half an hour takes less of
     * the grid than a block's least height, and the next shift covers its
     * foot.
     */
    const covered: Array<string> = await page
      .getByTestId("layers-preview-calendar-event")
      .evaluateAll((buttons: Array<HTMLElement>): Array<string> => {
        return buttons
          .filter((button: HTMLElement): boolean => {
            const title: DOMRect = button
              .querySelector(".oneuptime-calendar-event-title")!
              .getBoundingClientRect();
            const seen: Element | null = document.elementFromPoint(
              title.left + 4,
              title.top + title.height / 2,
            );

            return title.top > 0 && title.bottom < window.innerHeight
              ? !button.contains(seen) && !seen?.contains(button)
              : false;
          })
          .map((button: HTMLElement): string => {
            return button.getAttribute("aria-label") || "";
          });
      });

    expect(covered).toEqual([]);
  });

  test("a cover names both people, each on a line of their own, with no line through either", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "away=1");

    const covers: Locator = page
      .getByTestId("layers-preview-calendar-event")
      .filter({ hasText: "for Catherine Cole" });

    expect(await covers.count()).toBeGreaterThan(0);

    const drawn: Array<{
      name: string;
      subtitle: string;
      isUnderIt: boolean;
      startsWithIt: boolean;
      struck: boolean;
    }> = await covers.evaluateAll((buttons: Array<HTMLElement>) => {
      return buttons.map((button: HTMLElement) => {
        const name: Element = button.querySelector(
          ".oneuptime-calendar-event-name",
        )!;
        const subtitle: Element = button.querySelector(
          ".oneuptime-calendar-event-subtitle",
        )!;
        const lineOf: (element: Element) => DOMRect = (
          element: Element,
        ): DOMRect => {
          const range: Range = document.createRange();
          range.selectNodeContents(element);
          return range.getBoundingClientRect();
        };

        return {
          name: name.textContent || "",
          subtitle: subtitle.textContent || "",
          isUnderIt:
            lineOf(subtitle).top >= lineOf(name).bottom - 4 &&
            lineOf(subtitle).height > 0,
          startsWithIt: Math.abs(lineOf(subtitle).left - lineOf(name).left) < 1,
          struck: Array.from(button.querySelectorAll("*")).some(
            (each: Element): boolean => {
              return window
                .getComputedStyle(each)
                .textDecorationLine.includes("line-through");
            },
          ),
        };
      });
    });

    for (const cover of drawn) {
      expect(cover).toEqual({
        name: "⇄ Emory Evans",
        subtitle: "for Catherine Cole",
        isUnderIt: true,
        startsWithIt: true,
        struck: false,
      });
    }

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);
    expectCutOnlyWhereFull(blocks);
    await shot(page, "week-covers");
  });

  test("a cover of an hour has one line: who is on call first, then what fits of whom for", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "hours=short&away=1");

    const [cover] = blocksOf(
      (await readBlocks(page)).filter((block: Block): boolean => {
        return block.label.endsWith("09:00 – 10:00");
      }),
      "for Catherine Cole",
    );

    expect(cover!.lines).toHaveLength(1);
    expect(cover!.label).toContain("Emory Evans, for Catherine Cole, ");

    const name: Locator = page
      .getByTestId("layers-preview-calendar-event")
      .filter({ hasText: "for Catherine Cole" })
      .first()
      .locator(".oneuptime-calendar-event-name");

    // All of the name of whoever is on call.
    expect(
      await name.evaluate((element: Element): boolean => {
        return Array.from(element.children).every((each: Element): boolean => {
          return each.scrollWidth <= each.clientWidth + 1;
        });
      }),
    ).toBe(true);
  });

  test("a keyboard stops once on each shift, and Enter there says more about it", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "away=1");

    const shifts: Locator = page.getByTestId("layers-preview-calendar-event");

    await shifts.first().focus();
    await page.keyboard.press("Tab");
    await expect(shifts.nth(1)).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(shifts.nth(2)).toBeFocused();

    await page.keyboard.press("Enter");
    await expect(
      page.getByTestId("layers-preview-shift-popover"),
    ).toBeVisible();
    await expect(shifts.nth(2)).toHaveAttribute("aria-expanded", "true");

    await page.keyboard.press("Escape");
    await expect(page.getByTestId("layers-preview-shift-popover")).toHaveCount(
      0,
    );
    await expect(shifts.nth(2)).toBeFocused();
  });
});

/*
 * Over the words, the line hid when a shift began and then, for as long as it
 * takes to pass a name, whose it is: who is on call now, just after they came
 * on call.
 */
test.describe("the line of the current time", () => {
  interface AtTheLine {
    // The words the line meets.
    words: Array<string>;
    // Those of them it is drawn over.
    hidden: Array<string>;
    // Those it goes on beside without a little air between.
    touched: Array<string>;
    // How much of the line is seen, over the block and beside its words.
    lineInPx: number;
  }

  async function readTheLine(page: Page): Promise<AtTheLine> {
    const line: Locator = page.locator(".rbc-current-time-indicator");

    await expect(line).toHaveCount(1);

    return line.evaluate((element: HTMLElement): AtTheLine => {
      element.scrollIntoView({ block: "center" });

      const box: DOMRect = element.getBoundingClientRect();
      const height: number = (box.top + box.bottom) / 2;
      // From its dot, at the day's start, it goes on to the day's end.
      const goesOnLeft: boolean =
        window.getComputedStyle(element).direction === "rtl";
      const words: Set<string> = new Set();
      const hidden: Set<string> = new Set();
      const touched: Set<string> = new Set();

      // A press goes through the line to its block, and so would this look.
      element.style.pointerEvents = "auto";

      /*
       * What is seen there is the first box from the top that paints a ground:
       * a title lies over the line as a whole, and is see-through beside its
       * words.
       */
      const isLineAt: (x: number) => boolean = (x: number): boolean => {
        const seen: Element | undefined = document
          .elementsFromPoint(x, height)
          .find((each: Element): boolean => {
            const style: CSSStyleDeclaration = window.getComputedStyle(each);

            return (
              style.backgroundClip !== "text" &&
              style.backgroundColor !== "rgba(0, 0, 0, 0)"
            );
          });

        return seen === element;
      };

      for (const block of Array.from(
        element.parentElement!.querySelectorAll(".rbc-event"),
      )) {
        const around: DOMRect = block.getBoundingClientRect();
        const walker: TreeWalker = document.createTreeWalker(
          block,
          NodeFilter.SHOW_TEXT,
        );

        while (walker.nextNode()) {
          const text: Text = walker.currentNode as Text;

          // As they are read: a time's own spaces are no-break ones.
          const itsWords: string = text.data.replace(/\u00A0/g, " ").trim();

          // What only a screen reader is told has no line of its own.
          if (!itsWords || text.parentElement!.offsetWidth <= 1) {
            continue;
          }

          const isVertical: boolean = window
            .getComputedStyle(text.parentElement!)
            .writingMode.startsWith("vertical");
          const range: Range = document.createRange();
          range.selectNodeContents(text);

          for (const part of Array.from(range.getClientRects())) {
            // A name cut short goes on, unseen, under its block's edge...
            if (
              height < Math.max(part.top, around.top) ||
              height > Math.min(part.bottom, around.bottom)
            ) {
              continue;
            }

            // ...and on one line, past the end of the box it is cut in.
            let left: number = part.left;
            let right: number = part.right;

            for (
              let each: HTMLElement = text.parentElement!;
              each !== block;
              each = each.parentElement!
            ) {
              const style: CSSStyleDeclaration = window.getComputedStyle(each);

              if (style.display !== "inline") {
                const its: DOMRect = each.getBoundingClientRect();
                left = Math.max(left, its.left + parseFloat(style.paddingLeft));
                right = Math.min(
                  right,
                  its.right - parseFloat(style.paddingRight),
                );
              }
            }

            words.add(itsWords);

            for (let x: number = left + 1; x < right - 1; x += 2) {
              if (isLineAt(x)) {
                hidden.add(itsWords);
              }
            }

            // Words written down their block have the line beside them.
            if (!isVertical && isLineAt(goesOnLeft ? left - 2 : right + 2)) {
              touched.add(itsWords);
            }
          }
        }
      }

      let lineInPx: number = 0;

      for (let x: number = Math.ceil(box.left); x < box.right; x++) {
        lineInPx += isLineAt(x) ? 1 : 0;
      }

      element.style.pointerEvents = "";

      return {
        words: Array.from(words),
        hidden: Array.from(hidden),
        touched: Array.from(touched),
        lineInPx: lineInPx,
      };
    });
  }

  async function expectWordsOverTheLine(
    page: Page,
    words: Array<string>,
  ): Promise<void> {
    const read: AtTheLine = await readTheLine(page);

    expect(read).toEqual({
      words: words,
      hidden: [],
      touched: [],
      lineInPx: read.lineInPx,
    });
    // It still says what time it is.
    expect(read.lineInPx).toBeGreaterThan(5);
  }

  const MOMENTS: Array<{
    name: string;
    at: string;
    query: string;
    words: Array<string>;
  }> = [
    {
      name: "when the shift began",
      at: "2026-12-09T09:20",
      query: "people=long",
      words: ["09:00 –"],
    },
    {
      name: "the first line of a name",
      at: "2026-12-09T09:45",
      query: "people=long",
      words: [MAXIMILIANA],
    },
    {
      name: "a later line of it",
      at: "2026-12-09T10:20",
      query: "people=long",
      words: [MAXIMILIANA],
    },
    {
      name: "a cover's sign and name",
      at: "2026-12-09T09:45",
      query: "people=long&away=1",
      words: ["⇄", YAMADA],
    },
    {
      name: "the one line of a shift of an hour",
      at: "2026-12-09T09:30",
      query: "hours=short",
      words: ["Catherine Cole"],
    },
    {
      name: "a name that reads the other way from its page",
      at: "2026-12-10T09:45",
      query: "people=long",
      words: [SHIRIN],
    },
    {
      name: "a name on a page read right to left",
      at: "2026-12-09T09:45",
      query: "people=long&lang=fa",
      words: [MAXIMILIANA],
    },
    {
      name: "a name in the dark theme",
      at: "2026-12-09T09:45",
      query: "people=long&theme=dark",
      words: [MAXIMILIANA],
    },
  ];

  for (const moment of MOMENTS) {
    test(`passes behind ${moment.name}`, async ({ page }: { page: Page }) => {
      await open(page, moment.query, new Date(`${moment.at}:00.000Z`));
      await expectWordsOverTheLine(page, moment.words);
      await shot(page, `line-${moment.name.replace(/[^a-z]+/g, "-")}`);
    });
  }

  /*
   * How much is drawn in the last 8px of a line of words cut short: its "..."
   * takes them, and no letter reaches them.
   */
  async function readTheCut(page: Page): Promise<number> {
    const title: Locator = page.locator(
      ".rbc-now .oneuptime-calendar-event--now .oneuptime-calendar-event-title",
    );

    await expect(title).toHaveCount(1);

    const end: Box = await title.evaluate((element: HTMLElement): Box => {
      element.scrollIntoView({ block: "center" });

      const box: DOMRect = element.getBoundingClientRect();
      const style: CSSStyleDeclaration = window.getComputedStyle(element);
      const right: number = box.right - parseFloat(style.paddingRight);

      return {
        left: right - 8,
        top: box.top,
        right: right,
        bottom: box.bottom,
      };
    });
    const picture: Buffer = await page.screenshot({
      clip: {
        x: end.left,
        y: end.top,
        width: end.right - end.left,
        height: end.bottom - end.top,
      },
      // The line has its own tests.
      style: ".rbc-current-time-indicator { visibility: hidden; }",
    });

    return page.evaluate(async (base64: string): Promise<number> => {
      const image: HTMLImageElement = new Image();
      image.src = `data:image/png;base64,${base64}`;
      await image.decode();

      const canvas: HTMLCanvasElement = document.createElement("canvas");
      canvas.width = image.width;
      canvas.height = image.height;

      const context: CanvasRenderingContext2D = canvas.getContext("2d")!;
      context.drawImage(image, 0, 0);

      const { data } = context.getImageData(0, 0, image.width, image.height);
      let drawn: number = 0;

      // Every pixel that is not the ground's, which is in the first corner.
      for (let at: number = 0; at < data.length; at += 4) {
        const difference: number =
          Math.abs(data[at]! - data[0]!) +
          Math.abs(data[at + 1]! - data[1]!) +
          Math.abs(data[at + 2]! - data[2]!);

        drawn += difference > 90 ? 1 : 0;
      }

      return drawn;
    }, picture.toString("base64"));
  }

  for (const language of ["en", "fa"]) {
    test(`leaves a name cut short its "...", on a page in "${language}"`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(
        page,
        `hours=short&people=long&lang=${language}`,
        new Date("2026-12-09T09:30:00.000Z"),
      );
      await expectWordsOverTheLine(page, [MAXIMILIANA]);
      expect(await readTheCut(page)).toBeGreaterThan(2);
    });
  }

  test("and stays behind them while the pointer is on the block", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "people=long", new Date("2026-12-09T09:45:00.000Z"));
    await page
      .locator(".rbc-now .rbc-event")
      .filter({ hasText: MAXIMILIANA })
      .hover();
    await expectWordsOverTheLine(page, [MAXIMILIANA]);
  });

  test("passes behind a shift's hours on either of their two lines, in a narrow day", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(TABLET);

    for (const at of ["2026-12-09T09:20", "2026-12-09T09:50"]) {
      await open(page, "hours=office", new Date(`${at}:00.000Z`));
      await expectWordsOverTheLine(page, ["09:00 – 17:00"]);
    }

    await shot(page, "line-hours-on-two-lines");
  });

  test("passes behind a name in a phone's day, and one written down a block of its week", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(PHONE);
    await open(page, "people=long", new Date("2026-12-09T09:45:00.000Z"));
    await expectWordsOverTheLine(page, [MAXIMILIANA]);

    await showView(page, "week");
    await expectWordsOverTheLine(page, [MAXIMILIANA]);
  });
});

/*
 * A day's column narrower than its shifts' hours cut the end off them - an
 * office day read "09:00 – 1…" - and until when was only in the details that
 * open from the block (#22204).
 */
test.describe("a shift's hours", () => {
  interface Hours {
    // What a screen reader hears of the block: who, then when.
    label: string;
    // The hours shown, line by line.
    lines: Array<string>;
    // Whether any of a time shown is cut, by "..." or by its box.
    isCut: boolean;
  }

  // The hours of the blocks that show them, as they are seen.
  async function readHours(page: Page): Promise<Array<Hours>> {
    return page
      .locator(".rbc-day-slot .rbc-event")
      .evaluateAll((blocks: Array<HTMLElement>): Array<Hours> => {
        return blocks.flatMap((block: HTMLElement): Array<Hours> => {
          const hours: HTMLElement =
            block.querySelector<HTMLElement>(".rbc-event-label")!;

          // Read out only, in a block too low or too narrow for them.
          if (!hours || hours.offsetWidth <= 1) {
            return [];
          }

          const box: DOMRect = hours.getBoundingClientRect();
          // A "..." takes the place of the letters before the cut as well.
          const hasEllipsis: boolean =
            window.getComputedStyle(hours).textOverflow === "ellipsis";
          const text: Text = hours.firstChild as Text;
          const range: Range = document.createRange();
          const lines: Array<{ top: number; text: string }> = [];
          let isCut: boolean = false;

          for (let at: number = 0; at < text.data.length; at++) {
            range.setStart(text, at);
            range.setEnd(text, at + 1);

            const letter: DOMRect | undefined = range.getClientRects()[0];

            // A line under the box's foot is not seen.
            if (!letter || (letter.top + letter.bottom) / 2 > box.bottom) {
              continue;
            }

            // The dash after a time is no part of it.
            if (
              text.data[at]!.trim() &&
              (hasEllipsis || text.data[at] !== "–")
            ) {
              isCut =
                isCut ||
                letter.left < box.left - 1 ||
                letter.right > box.right + 1 ||
                letter.bottom > box.bottom + 1;
            }

            const line: { top: number; text: string } | undefined = lines.find(
              (each: { top: number; text: string }): boolean => {
                return Math.abs(each.top - letter.top) < 2;
              },
            );

            if (line) {
              line.text += text.data[at];
            } else {
              lines.push({ top: letter.top, text: text.data[at]! });
            }
          }

          return [
            {
              label:
                block.querySelector("button")?.getAttribute("aria-label") || "",
              lines: lines.map((line: { text: string }): string => {
                return line.text.replace(/\u00A0/g, " ").trim();
              }),
              isCut: isCut,
            },
          ];
        });
      });
  }

  function linesOf(hours: Array<Hours>, when: string): Array<Array<string>> {
    return hours
      .filter((each: Hours): boolean => {
        return each.label.endsWith(when);
      })
      .map((each: Hours): Array<string> => {
        return each.lines;
      });
  }

  function everyDay(lines: Array<string>): Array<Array<string>> {
    return Array.from({ length: 7 }, (): Array<string> => {
      return lines;
    });
  }

  function expectNoTimeCut(hours: Array<Hours>): void {
    expect(hours.length).toBeGreaterThan(0);
    expect(
      hours.filter((each: Hours): boolean => {
        return each.isCut;
      }),
    ).toEqual([]);
  }

  for (const reader of [
    {
      locale: "en-GB",
      from: "09:00 –",
      until: "17:00",
      narrow: 768,
      wide: 1024,
    },
    {
      locale: "en-US",
      from: "9:00 AM –",
      until: "5:00 PM",
      narrow: 768,
      wide: 1280,
    },
    // A 12-hour clock's hours were cut in a small laptop's window as well.
    {
      locale: "en-US",
      from: "9:00 AM –",
      until: "5:00 PM",
      narrow: 1024,
      wide: 1280,
    },
  ]) {
    test.describe(`${reader.from} ${reader.until}, on a page ${reader.narrow}px wide`, () => {
      test.use({ locale: reader.locale });

      test("say until when on a line of its own, and on one line where the day is wide enough", async ({
        page,
      }: {
        page: Page;
      }) => {
        const when: string = `${reader.from} ${reader.until}`;

        await page.setViewportSize({ width: reader.narrow, height: 1024 });
        await open(page, "people=long&hours=office");

        const hours: Array<Hours> = await readHours(page);

        expect(linesOf(hours, when)).toEqual(
          everyDay([reader.from, reader.until]),
        );
        expectNoTimeCut(hours);

        // Whoever it is has the room that is left, to its last line.
        const blocks: Array<Block> = await readBlocks(page);

        expectWordsInTheirBlocks(blocks);
        expectCutOnlyWhereFull(blocks);
        await shot(page, `hours-${reader.locale}-${reader.narrow}`);

        await page.setViewportSize({ width: reader.wide, height: 1024 });
        expect(linesOf(await readHours(page), when)).toEqual(everyDay([when]));
      });
    });
  }

  for (const reader of [
    { locale: "en-GB", from: "14:00 –", until: "17:00", width: 768 },
    // Room for "10:00 AM", and not for all of the dash after it.
    { locale: "en-US", from: "10:00 AM –", until: "12:00 PM", width: 700 },
  ]) {
    test.describe(`${reader.from} ${reader.until}, on a page ${reader.width}px wide`, () => {
      test.use({ locale: reader.locale });

      test("a low block has its lines for whoever it is, and says from when, whole", async ({
        page,
      }: {
        page: Page;
      }) => {
        await page.setViewportSize({ width: reader.width, height: 1024 });
        await open(page, "people=long&hours=short");

        const hours: Array<Hours> = await readHours(page);

        // The grid's own hours, beside its foot, say until when.
        expect(linesOf(hours, `${reader.from} ${reader.until}`)).toEqual(
          everyDay([reader.from]),
        );
        expectNoTimeCut(hours);

        const blocks: Array<Block> = await readBlocks(page);

        expectWordsInTheirBlocks(blocks);
        expectCutOnlyWhereFull(blocks);
        await shot(page, `hours-low-blocks-${reader.width}`);
      });
    });
  }

  test.describe("on a page read right to left", () => {
    // A 12-hour clock: "۰۹:۰۰ – ۱۷:۰۰" is narrow enough for one line.
    test.use({ locale: "en-US" });

    test("break after the dash there too", async ({ page }: { page: Page }) => {
      await page.setViewportSize(TABLET);
      await open(page, "people=long&hours=office&lang=fa");

      const hours: Array<Hours> = await readHours(page);

      expect(
        hours
          .map((each: Hours): Array<string> => {
            return each.lines;
          })
          .filter((lines: Array<string>): boolean => {
            return lines.length > 1;
          }),
      ).toEqual(everyDay(["۹:۰۰ ق.ظ. –", "۵:۰۰ ب.ظ."]));
      expectNoTimeCut(hours);
      await shot(page, "hours-fa-768");
    });
  });
});

test.describe("a month", () => {
  test("a block stays one line high, with the name of whoever is on call first", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "people=long&away=1");
    await showView(page, "month");

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);

    const heights: Array<number> = blocks.map((block: Block): number => {
      return Math.round(heightOf(block.block));
    });

    expect(new Set(heights).size).toBe(1);

    for (const block of blocks) {
      expect({ block: block.label, lines: block.lines.length }).toEqual({
        block: block.label,
        lines: 1,
      });
    }

    await shot(page, "month");
  });
});

test.describe("the agenda", () => {
  for (const theme of ["light", "dark"]) {
    test(`its columns stand under their headings, and a day's date is in no shift's colour, in the ${theme} theme`, async ({
      page,
    }: {
      page: Page;
    }) => {
      await open(page, `away=1&theme=${theme}`);
      await showView(page, "agenda");

      const agenda: {
        card: string;
        headings: Array<number>;
        rows: Array<{
          words: string;
          starts: Array<number>;
          date: { colour: string; height: number; span: number } | null;
          height: number;
          stripe: { colour: string; width: string; isTheirs: boolean };
        }>;
      } = await page
        .locator(".rbc-agenda-view")
        .evaluate((view: HTMLElement) => {
          const startOf: (element: Element) => number = (
            element: Element,
          ): number => {
            return Math.round(element.getBoundingClientRect().left);
          };
          const heightOf: (element: Element) => number = (
            element: Element,
          ): number => {
            return element.getBoundingClientRect().height;
          };
          // The colour a page writes any way it likes, as the browser says it.
          const colourOf: (written: string) => string = (
            written: string,
          ): string => {
            const swatch: HTMLElement = document.createElement("i");
            swatch.style.color = written;
            document.body.append(swatch);
            const said: string = window.getComputedStyle(swatch).color;
            swatch.remove();
            return said;
          };

          return {
            card: window.getComputedStyle(view).backgroundColor,
            headings: Array.from(view.querySelectorAll("th")).map(startOf),
            rows: Array.from(
              view.querySelectorAll<HTMLElement>("tbody > tr"),
            ).map((row: HTMLElement) => {
              const date: HTMLTableCellElement | null =
                row.querySelector<HTMLTableCellElement>(
                  ".rbc-agenda-date-cell",
                );
              const time: CSSStyleDeclaration = window.getComputedStyle(
                row.querySelector(".rbc-agenda-time-cell")!,
              );

              return {
                words: row.querySelector(".rbc-agenda-event-cell")!
                  .textContent!,
                starts: [
                  date,
                  row.querySelector(".rbc-agenda-time-cell"),
                  row.querySelector(".rbc-agenda-event-cell"),
                ]
                  .filter((cell: Element | null): cell is Element => {
                    return cell !== null;
                  })
                  .map(startOf),
                date: date
                  ? {
                      colour: window.getComputedStyle(date).backgroundColor,
                      height: heightOf(date),
                      span: date.rowSpan,
                    }
                  : null,
                height: heightOf(row),
                stripe: {
                  colour: time.borderInlineStartColor,
                  width: time.borderInlineStartWidth,
                  isTheirs:
                    time.borderInlineStartColor ===
                    colourOf(
                      row.style.getPropertyValue("--oneuptime-event-accent"),
                    ),
                },
              };
            }),
          };
        });

      expect(agenda.headings).toHaveLength(3);
      expect(agenda.rows.length).toBeGreaterThan(10);

      agenda.rows.forEach((row: (typeof agenda.rows)[number], at: number) => {
        // Under its heading, but for the pixel or two of a stripe or a line.
        const headings: Array<number> = row.date
          ? agenda.headings
          : agenda.headings.slice(1);

        expect({
          at,
          isUnderItsHeading: row.starts.map(
            (start: number, column: number): boolean => {
              return Math.abs(start - headings[column]!) <= 3;
            },
          ),
        }).toEqual({
          at,
          isUnderItsHeading: headings.map((): boolean => {
            return true;
          }),
        });

        if (row.date) {
          const itsRows: Array<(typeof agenda.rows)[number]> =
            agenda.rows.slice(at, at + row.date.span);

          expect(row.date.colour).toBe(agenda.card);
          expect(row.date.height).toBeCloseTo(
            itsRows.reduce(
              (sum: number, each: (typeof agenda.rows)[number]): number => {
                return sum + each.height;
              },
              0,
            ),
            -1,
          );
        }

        // Whoever is covered for, in their own colour beside the time.
        if (row.words.includes("for Catherine Cole")) {
          expect(row.stripe).toEqual({
            colour: row.stripe.colour,
            width: "4px",
            isTheirs: true,
          });
        }
      });

      expect(
        agenda.rows.filter((row: (typeof agenda.rows)[number]): boolean => {
          return row.words === "⇄ Emory Evans for Catherine Cole";
        }).length,
      ).toBeGreaterThan(0);

      await shot(page, `agenda-${theme}`);
    });
  }
});

test.describe("on a phone", () => {
  test.use({ viewport: PHONE });

  test("the day it opens on shows every name whole", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "people=long&hours=office&away=1");

    await expect(page.getByTestId("calendar-view-switch-day")).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);

    for (const block of blocks) {
      expect({ block: block.label, isCut: block.isCut }).toEqual({
        block: block.label,
        isCut: false,
      });
    }

    await shot(page, "day-phone");
  });

  test("a week's days are too narrow for a word: names are written down their blocks, in every script", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "people=long&hours=office&away=1");
    await showView(page, "week");

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);

    for (const name of [ALEXANDRA, HUBERT, MAXIMILIANA, SHIRIN, YAMADA]) {
      for (const block of blocksOf(blocks, name)) {
        expect({
          block: block.label,
          isVertical: block.isVertical,
          lines: block.lines.length,
          // Long enough to read a word of, where broken to its width it was two letters.
          isReadable: heightOf(block.title) > 60,
          fromTheTop: block.title.top - block.block.top < 8,
        }).toEqual({
          block: block.label,
          isVertical: true,
          lines: 1,
          isReadable: true,
          fromTheTop: true,
        });
      }
    }

    await shot(page, "week-phone");
  });

  test("a week's day names are whole over their columns", async ({
    page,
  }: {
    page: Page;
  }) => {
    for (const language of ["en", "de", "fa"]) {
      await open(page, `lang=${language}`);
      await showView(page, "week");

      const headers: Array<{ shown: string; isWhole: boolean }> = await page
        .locator(".rbc-time-header-content > .rbc-row > .rbc-header")
        .evaluateAll(
          (
            elements: Array<HTMLElement>,
          ): Array<{ shown: string; isWhole: boolean }> => {
            return elements.map(
              (header: HTMLElement): { shown: string; isWhole: boolean } => {
                // What is drawn of it: a day's other forms are not (Calendar.css).
                const drawn: Array<Text> = [];
                const walker: TreeWalker = document.createTreeWalker(
                  header,
                  NodeFilter.SHOW_TEXT,
                );

                while (walker.nextNode()) {
                  const text: Text = walker.currentNode as Text;

                  if (text.parentElement!.offsetWidth > 1) {
                    drawn.push(text);
                  }
                }

                const column: DOMRect = header.getBoundingClientRect();

                return {
                  shown: drawn
                    .map((text: Text): string => {
                      return text.data;
                    })
                    .join(""),
                  isWhole: drawn.every((text: Text): boolean => {
                    const range: Range = document.createRange();
                    range.selectNodeContents(text);
                    const words: DOMRect = range.getBoundingClientRect();

                    return (
                      words.left >= column.left - 0.5 &&
                      words.right <= column.right + 0.5 &&
                      words.bottom <= column.bottom + 0.5
                    );
                  }),
                };
              },
            );
          },
        );

      expect(headers).toHaveLength(7);

      for (const header of headers) {
        expect({ language, ...header }).toEqual({
          language,
          shown: expect.stringMatching(/\p{L}/u),
          isWhole: true,
        });
      }
    }
  });
});

test.describe("on a page read right to left", () => {
  test("a name is cut at its own end, whichever way it reads, and a cover starts at the right", async ({
    page,
  }: {
    page: Page;
  }) => {
    await open(page, "lang=fa&people=long&hours=short&away=1");

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);
    expectCutOnlyWhereFull(blocks);

    // The first letters of every name, and where its box begins for its own reading.
    const names: Array<{
      name: string;
      direction: string;
      startsInView: boolean;
    }> = await page
      .getByTestId("layers-preview-calendar-event")
      .evaluateAll((buttons: Array<HTMLElement>) => {
        return buttons.map((button: HTMLElement) => {
          const name: HTMLElement =
            button.querySelector<HTMLElement>(
              ".oneuptime-calendar-event-name > bdi",
            ) ||
            button.querySelector<HTMLElement>(
              ".oneuptime-calendar-event-title",
            )!;
          const walker: TreeWalker = document.createTreeWalker(
            name,
            NodeFilter.SHOW_TEXT,
          );
          const text: Node = walker.nextNode()!;
          const range: Range = document.createRange();
          range.setStart(text, 0);
          range.setEnd(text, 1);
          const first: DOMRect = range.getBoundingClientRect();
          const box: DOMRect = name.getBoundingClientRect();
          const style: CSSStyleDeclaration = window.getComputedStyle(name);
          const direction: string = style.direction;
          /*
           * The words begin inside it: the block of the shift it is now has a
           * little air there, beside the line of the current time.
           */
          const air: number = parseFloat(style.paddingInlineStart);

          return {
            name: name.textContent || "",
            direction: direction,
            startsInView:
              direction === "rtl"
                ? Math.abs(box.right - air - first.right) < 2
                : Math.abs(first.left - air - box.left) < 2,
          };
        });
      });

    for (const each of names) {
      expect(each).toEqual({
        name: each.name,
        direction: each.name === SHIRIN ? "rtl" : "ltr",
        startsInView: true,
      });
    }

    // Lines start where the page's do.
    const covers: Array<Block> = blocksOf(blocks, "به‌جای");

    for (const cover of covers) {
      expect({
        block: cover.label,
        fromTheRight:
          cover.block.right -
            Math.max(
              ...cover.lines.map((line: Box): number => {
                return line.right;
              }),
            ) <
          20,
      }).toEqual({ block: cover.label, fromTheRight: true });
    }

    await shot(page, "week-persian");
  });

  test("a phone's week writes a cover down its block, beside its stripe", async ({
    page,
  }: {
    page: Page;
  }) => {
    await page.setViewportSize(PHONE);
    await open(page, "lang=fa&people=long&away=1");
    await showView(page, "week");

    const blocks: Array<Block> = await readBlocks(page);

    expectWordsInTheirBlocks(blocks);

    for (const cover of blocksOf(blocks, "به‌جای")) {
      expect({
        block: cover.label,
        isVertical: cover.isVertical,
        fromTheTop: cover.title.top - cover.block.top < 8,
      }).toEqual({ block: cover.label, isVertical: true, fromTheTop: true });
    }

    await shot(page, "week-phone-persian");
  });
});

test("in German, a cover's second line is German", async ({
  page,
}: {
  page: Page;
}) => {
  await open(page, "lang=de&away=1");

  const blocks: Array<Block> = await readBlocks(page);

  expectWordsInTheirBlocks(blocks);
  expectCutOnlyWhereFull(blocks);
  expect(blocksOf(blocks, "vertritt Catherine Cole").length).toBeGreaterThan(0);

  await shot(page, "week-german");
});
