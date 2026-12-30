import { ElementHandle, Locator, Page } from "@playwright/test";

/*
 * Element boxes read in ONE frame, for a test that compares where two or
 * more elements are.
 *
 * Each locator.boundingBox() is a round trip of its own: two of them read
 * while the page moves come from two moments, and a gap or an alignment
 * between them is off by however far things moved in between. Things move
 * right after the actions tests take: a side panel slides in (SideOver, 200
 * ms), a dialog grows from 95% (Modal), More fields scrolls its fields into
 * view (FoldedSection's smooth scroll), a menu or a fold opens. Two suites
 * failed that way on master in October 2026: the Profiles function panel's
 * notice and the words it lines up with read 54 to 126 pixels apart (13 runs
 * in 15 on a busy machine), and the Auto-Remediation picker's hint read 96
 * pixels under its box for a gap of a few. Reading every box in one evaluate
 * measures them at the same moment, so how they sit relative to each other
 * is right even while they move.
 */

export interface FrameBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

// What one element is drawn as in a frame: its bounding box and its pieces.
interface DrawnElement {
  bounds: FrameBox;
  pieces: Array<FrameBox>;
}

type FoundElement = ElementHandle<HTMLElement | SVGElement>;

// How often elements the page keeps replacing are looked for again.
const MOST_READS: number = 20;

/*
 * What `read` makes of the locators' elements. Each locator waits for its
 * element as boundingBox() does. The page can draw an element again between
 * the moment it is found and the moment it is read - the rows of a list,
 * once the library that drags them has arrived - and what was found is then
 * on the page no more. It is found and read again, instead of being taken
 * for an element that is not displayed.
 */
async function readFound<T>(
  locators: Array<Locator>,
  read: (page: Page, elements: Array<FoundElement>) => Promise<T>,
): Promise<T> {
  const page: Page = locators[0]!.page();

  for (let reads: number = 1; ; reads++) {
    const elements: Array<FoundElement> = [];

    try {
      for (const locator of locators) {
        elements.push((await locator.elementHandle()) as FoundElement);
      }

      const result: T = await read(page, elements);

      // On the page after the read, so on it while it was read.
      const areOnPage: boolean = await page.evaluate(
        (nodes: Array<HTMLElement | SVGElement>): boolean => {
          return nodes.every((node: HTMLElement | SVGElement): boolean => {
            return node.isConnected;
          });
        },
        elements,
      );

      if (areOnPage || reads === MOST_READS) {
        return result;
      }
    } finally {
      await Promise.all(
        elements.map((element: FoundElement): Promise<void> => {
          return element.dispose();
        }),
      );
    }
  }
}

/*
 * The locators' elements as drawn in one frame of the page they belong to,
 * in the order given: each one's bounding box and its client rects. Each
 * locator waits for its element as boundingBox() does. An element that is
 * not displayed (display: none, or nothing of it in the layout) has no box,
 * and the read fails naming it, as the boundingBox() reads this replaced
 * failed on their null: a box of zeros would let a comparison pass that
 * never saw the element.
 */
async function drawnInOneFrame(
  locators: Array<Locator>,
  reader: string,
): Promise<Array<DrawnElement>> {
  if (locators.length === 0) {
    return [];
  }

  const drawn: Array<DrawnElement | null> = await readFound(
    locators,
    async (
      page: Page,
      elements: Array<FoundElement>,
    ): Promise<Array<DrawnElement | null>> => {
      return await page.evaluate(
        (
          nodes: Array<HTMLElement | SVGElement>,
        ): Array<DrawnElement | null> => {
          const boxOf: (rect: DOMRect) => FrameBox = (
            rect: DOMRect,
          ): FrameBox => {
            return {
              x: rect.x,
              y: rect.y,
              width: rect.width,
              height: rect.height,
            };
          };

          return nodes.map(
            (node: HTMLElement | SVGElement): DrawnElement | null => {
              const rects: Array<DOMRect> = Array.from(node.getClientRects());

              // No box at all, where boundingBox() answers null.
              if (rects.length === 0) {
                return null;
              }

              return {
                bounds: boxOf(node.getBoundingClientRect()),
                pieces: rects.map(boxOf),
              };
            },
          );
        },
        elements,
      );
    },
  );

  const notDisplayed: Array<string> = locators
    .filter((_locator: Locator, index: number): boolean => {
      return drawn[index] === null;
    })
    .map((locator: Locator): string => {
      return String(locator);
    });

  if (notDisplayed.length > 0) {
    throw new Error(
      `${reader}: not displayed, so there is no box to compare: ${notDisplayed.join(", ")}`,
    );
  }

  return drawn as Array<DrawnElement>;
}

export type BoxesInOneFrameFunction = (
  locators: Array<Locator>,
) => Promise<Array<FrameBox>>;

/*
 * The boxes of the locators' elements, in the order given, read in one
 * frame of the page they belong to. Each locator waits for its element as
 * boundingBox() does. An element that is not displayed (display: none, or
 * nothing of it in the layout) has no box, and the read fails naming it, as
 * the boundingBox() reads this replaced failed on their null: a box of
 * zeros would let a comparison pass that never saw the element.
 *
 * An inline element that wraps has one box over every line it is drawn on:
 * compare what sits beside it on a line with lineBoxesInOneFrame.
 */
export const boxesInOneFrame: BoxesInOneFrameFunction = async (
  locators: Array<Locator>,
): Promise<Array<FrameBox>> => {
  return (await drawnInOneFrame(locators, "boxesInOneFrame")).map(
    (element: DrawnElement): FrameBox => {
      return element.bounds;
    },
  );
};

/*
 * The boxes of a line's pieces, joined into one box per line, top to
 * bottom. Two pieces are on one line when each one's vertical middle is
 * within the other's height: a Latin word and a Persian one on a line can
 * sit a pixel apart, but a line is never half a line below another. A
 * piece with no width - the space a line wraps at - draws nothing, and is
 * left out where the element draws anything else.
 */
export const joinPiecesByLine: (pieces: Array<FrameBox>) => Array<FrameBox> = (
  pieces: Array<FrameBox>,
): Array<FrameBox> => {
  const drawing: Array<FrameBox> = pieces.filter((piece: FrameBox): boolean => {
    return piece.width > 0;
  });
  const read: Array<FrameBox> = (drawing.length > 0 ? drawing : pieces)
    .slice()
    .sort((a: FrameBox, b: FrameBox): number => {
      return a.y - b.y || a.x - b.x;
    });
  const lines: Array<FrameBox> = [];

  const middleOf: (box: FrameBox) => number = (box: FrameBox): number => {
    return box.y + box.height / 2;
  };

  const isWithin: (middle: number, box: FrameBox) => boolean = (
    middle: number,
    box: FrameBox,
  ): boolean => {
    return middle >= box.y && middle <= box.y + box.height;
  };

  for (const piece of read) {
    const line: FrameBox | undefined = lines[lines.length - 1];

    if (
      line &&
      isWithin(middleOf(piece), line) &&
      isWithin(middleOf(line), piece)
    ) {
      const left: number = Math.min(line.x, piece.x);
      const top: number = Math.min(line.y, piece.y);
      const right: number = Math.max(
        line.x + line.width,
        piece.x + piece.width,
      );
      const bottom: number = Math.max(
        line.y + line.height,
        piece.y + piece.height,
      );

      lines[lines.length - 1] = {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
      };
    } else {
      lines.push({ ...piece });
    }
  }

  return lines;
};

export type LineBoxesInOneFrameFunction = (
  locators: Array<Locator>,
) => Promise<Array<Array<FrameBox>>>;

/*
 * Each element's boxes, one per line it is drawn on, top to bottom, read in
 * one frame as boxesInOneFrame reads (and failing as it does on an element
 * not displayed).
 *
 * An inline element that wraps is drawn on two or more lines, and its
 * bounding box spans them all: from the start of its first line's piece to
 * the far edge of the next line, at its first line's top. Beside what
 * shares its first line, that box overlaps, though nothing is drawn over
 * anything: Cloud Connect's Persian Azure health line read Azure's
 * sentence over OneUptime's words, which went on to the next line (#8690).
 * Its client rects are its pieces, one or more on each line - a line that
 * runs both ways, Latin words in a Persian sentence, is drawn in more than
 * one - so they are joined into one box per line (joinPiecesByLine).
 */
export const lineBoxesInOneFrame: LineBoxesInOneFrameFunction = async (
  locators: Array<Locator>,
): Promise<Array<Array<FrameBox>>> => {
  return (await drawnInOneFrame(locators, "lineBoxesInOneFrame")).map(
    (element: DrawnElement): Array<FrameBox> => {
      return joinPiecesByLine(element.pieces);
    },
  );
};

/*
 * A word target for wordBoxesInOneFrame: all visible words of an element
 * (wordsOf(locator)), the first run of some words inside it
 * (wordsOf(locator, "text")), or the first visible character where its first
 * line starts (firstLineOf(locator)).
 */
export interface WordBoxTarget {
  readonly locator: Locator;
  readonly mode: "all" | "match" | "first-line";
  readonly text?: string | undefined;
}

export type FrameBoxTarget = Locator | WordBoxTarget;

export const wordsOf: (locator: Locator, text?: string) => WordBoxTarget = (
  locator: Locator,
  text?: string,
): WordBoxTarget => {
  if (text !== undefined) {
    return { locator, mode: "match", text };
  }

  return { locator, mode: "all" };
};

export const firstLineOf: (locator: Locator) => WordBoxTarget = (
  locator: Locator,
): WordBoxTarget => {
  return { locator, mode: "first-line" };
};

function isWordBoxTarget(target: FrameBoxTarget): target is WordBoxTarget {
  return (
    typeof target === "object" &&
    target !== null &&
    "locator" in target &&
    "mode" in target
  );
}

interface WordReadSpec {
  mode: "element" | "all" | "match" | "first-line";
  text: string | null;
}

export type WordBoxesInOneFrameFunction = (
  targets: Array<FrameBoxTarget>,
) => Promise<Array<FrameBox>>;

/*
 * The boxes of elements, and of words inside them, read in one frame of the
 * page they belong to, in the order given. Each locator waits for its
 * element as boundingBox() does, and an element that is not displayed fails
 * the read naming it, as boxesInOneFrame does.
 *
 * Words and edges of words have no element of their own to pass to
 * boxesInOneFrame: pass a Locator for an element's bounding box,
 * wordsOf(locator) for the bounding box of its visible text,
 * wordsOf(locator, "words") for the first run of "words" in its text nodes,
 * or firstLineOf(locator) for its first visible character (skipping .sr-only).
 */
export const wordBoxesInOneFrame: WordBoxesInOneFrameFunction = async (
  targets: Array<FrameBoxTarget>,
): Promise<Array<FrameBox>> => {
  if (targets.length === 0) {
    return [];
  }

  const locators: Array<Locator> = targets.map(
    (target: FrameBoxTarget): Locator => {
      return isWordBoxTarget(target) ? target.locator : target;
    },
  );
  const specs: Array<WordReadSpec> = targets.map(
    (target: FrameBoxTarget): WordReadSpec => {
      if (!isWordBoxTarget(target)) {
        return { mode: "element", text: null };
      }

      return { mode: target.mode, text: target.text ?? null };
    },
  );
  const drawn: Array<FrameBox | null> = await readFound(
    locators,
    async (
      page: Page,
      elements: Array<FoundElement>,
    ): Promise<Array<FrameBox | null>> => {
      return await page.evaluate(
        ([nodes, readSpecs]: [
          Array<HTMLElement | SVGElement>,
          Array<WordReadSpec>,
        ]): Array<FrameBox | null> => {
          const boxOf: (rect: DOMRect) => FrameBox = (
            rect: DOMRect,
          ): FrameBox => {
            return {
              x: rect.x,
              y: rect.y,
              width: rect.width,
              height: rect.height,
            };
          };

          return nodes.map(
            (
              element: HTMLElement | SVGElement,
              index: number,
            ): FrameBox | null => {
              if (element.getClientRects().length === 0) {
                return null;
              }

              const spec: WordReadSpec = readSpecs[index]!;

              if (spec.mode === "element") {
                return boxOf(element.getBoundingClientRect());
              }

              const range: Range = document.createRange();

              if (spec.mode === "all") {
                const walker: TreeWalker = document.createTreeWalker(
                  element,
                  NodeFilter.SHOW_TEXT,
                );
                let left: number = Number.POSITIVE_INFINITY;
                let top: number = Number.POSITIVE_INFINITY;
                let right: number = Number.NEGATIVE_INFINITY;
                let bottom: number = Number.NEGATIVE_INFINITY;
                let foundText: boolean = false;

                for (
                  let node: Node | null = walker.nextNode();
                  node;
                  node = walker.nextNode()
                ) {
                  if (
                    (node.parentElement &&
                      node.parentElement.closest(".sr-only")) ||
                    !(node.textContent || "").trim()
                  ) {
                    continue;
                  }

                  range.selectNodeContents(node);
                  const rect: DOMRect = range.getBoundingClientRect();

                  if (rect.width > 0 || rect.height > 0) {
                    left = Math.min(left, rect.left);
                    top = Math.min(top, rect.top);
                    right = Math.max(right, rect.right);
                    bottom = Math.max(bottom, rect.bottom);
                    foundText = true;
                  }
                }

                if (foundText) {
                  return {
                    x: left,
                    y: top,
                    width: right - left,
                    height: bottom - top,
                  };
                }

                range.selectNodeContents(element);
                return boxOf(range.getBoundingClientRect());
              }

              if (spec.mode === "first-line") {
                const walker: TreeWalker = document.createTreeWalker(
                  element,
                  NodeFilter.SHOW_TEXT,
                );
                let node: Node | null = walker.nextNode();

                while (
                  node &&
                  ((node.parentElement &&
                    node.parentElement.closest(".sr-only")) ||
                    !(node.textContent || "").trim())
                ) {
                  node = walker.nextNode();
                }

                if (!node) {
                  throw new Error(
                    "wordBoxesInOneFrame: element has no visible text for firstLineOf",
                  );
                }

                const text: string = node.textContent || "";
                let offset: number = 0;

                while (
                  offset < text.length &&
                  text.charAt(offset).trim() === ""
                ) {
                  offset++;
                }

                range.setStart(node, offset);
                range.setEnd(node, offset + 1);
                return boxOf(range.getBoundingClientRect());
              }

              const needle: string = spec.text || "";
              const walker: TreeWalker = document.createTreeWalker(
                element,
                NodeFilter.SHOW_TEXT,
              );

              for (
                let node: Node | null = walker.nextNode();
                node;
                node = walker.nextNode()
              ) {
                const at: number = (node.textContent || "").indexOf(needle);

                if (at >= 0) {
                  range.setStart(node, at);
                  range.setEnd(node, at + needle.length);
                  return boxOf(range.getBoundingClientRect());
                }
              }

              throw new Error(`"${needle}" is not in the element's words`);
            },
          );
        },
        [elements, specs] as [
          Array<ElementHandle<HTMLElement | SVGElement>>,
          Array<WordReadSpec>,
        ],
      );
    },
  );

  const notDisplayed: Array<string> = locators
    .filter((_locator: Locator, index: number): boolean => {
      return drawn[index] === null;
    })
    .map((locator: Locator): string => {
      return String(locator);
    });

  if (notDisplayed.length > 0) {
    throw new Error(
      `wordBoxesInOneFrame: not displayed, so there is no box to compare: ${notDisplayed.join(", ")}`,
    );
  }

  return drawn as Array<FrameBox>;
};
