import { describe, expect, test } from "@jest/globals";
import {
  CommentsLayout,
  FOLLOWING,
  FollowState,
  getFirstThreadIdInView,
  getFollowingScrollTop,
  getGlideStep,
  getMaxScrollTop,
  getScrollTopInPlace,
  getScrollTopToJump,
  getScrollTopToShow,
  getThreadIdsOnScreen,
  getThreadsElsewhere,
  GLIDE_MS,
  holdComments,
  isShowingThreadsOnScreen,
  NO_THREADS_ELSEWHERE,
  scrollPostmortem,
  Stretch,
  THREAD_SHOWN_PX,
  ThreadPlace,
  ThreadsDirection,
  ThreadsElsewhere,
  turnToPostmortem,
  WORDS_SHOWN_PX,
} from "../../FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentsFollow";

/*
 * Where the comments beside a postmortem stand as it is read, as plain
 * reckoning (issue #16271). On a long postmortem they drifted away from the
 * text: by its eighth page the threads beside it were about something else.
 * Now they scroll along with it - and what that means is here: which threads
 * are in view for every place in a postmortem, that they never run back or
 * skip one, what is counted above and below, and when the comments are the
 * reader's own. What is true of one postmortem is checked on many, made up
 * from a seed, so the same ones are made up every time.
 */

const LINE_PX: number = 24;
const WINDOW_PX: number = 800;
const LIST_PX: number = 640;

interface MadeUpThread {
  // How tall it is among the comments.
  height: number;
  // How far down the postmortem each piece of its words starts: none for one on the whole postmortem.
  at: Array<number>;
}

// The threads one under the other, as the list shows them, each on a line of the postmortem.
function layoutOf(data: {
  threads: Array<MadeUpThread>;
  documentHeight: number;
  listHeight?: number;
  // The room over the first thread, as the page leaves a little.
  overThem?: number;
  // What is under the open threads: the resolved ones.
  underThem?: number;
}): CommentsLayout {
  let end: number = data.overThem ?? 0;

  const threads: Array<ThreadPlace> = data.threads.map(
    (thread: MadeUpThread, index: number): ThreadPlace => {
      const top: number = end;
      end += thread.height;

      return {
        threadId: `thread-${index + 1}`,
        item: { top: top, bottom: end },
        words: thread.at.map((at: number): Stretch => {
          return { top: at, bottom: at + LINE_PX };
        }),
      };
    },
  );

  return {
    threads: threads,
    documentHeight: data.documentHeight,
    listHeight: data.listHeight ?? LIST_PX,
    listContentHeight: end + (data.underThem ?? 0),
  };
}

function readingAt(top: number, height: number = WINDOW_PX): Stretch {
  return { top: top, bottom: top + height };
}

function follow(
  layout: CommentsLayout,
  readingTop: number,
  openThreadId: string | null = null,
): number {
  return getFollowingScrollTop({
    layout: layout,
    reading: readingAt(readingTop),
    openThreadId: openThreadId,
  });
}

// Numbers from a seed (mulberry32): the same ones on every run.
function numbersFrom(seed: number): (from: number, to: number) => number {
  let state: number = seed;

  return (from: number, to: number): number => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed: number = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    const share: number = ((mixed ^ (mixed >>> 14)) >>> 0) / 4294967296;

    return Math.floor(from + share * (to - from + 1));
  };
}

/*
 * A postmortem of any length with threads anywhere in it: pages with none,
 * pages with ten, several on one line, some as tall as a long argument; and
 * a few on the whole postmortem, listed after them.
 */
function makeUp(seed: number): CommentsLayout {
  const next: (from: number, to: number) => number = numbersFrom(seed);
  const documentHeight: number = next(200, 30000);
  const places: Array<number> = [];

  for (let count: number = next(0, 80); count > 0; count--) {
    places.push(next(0, Math.max(0, documentHeight - LINE_PX)));
  }

  places.sort((a: number, b: number): number => {
    return a - b;
  });

  return layoutOf({
    threads: [
      ...places.map((at: number): MadeUpThread => {
        return {
          height: next(0, 9) === 0 ? next(600, 1500) : next(90, 320),
          at: [at],
        };
      }),
      ...Array.from({ length: next(0, 4) }, (): MadeUpThread => {
        return { height: next(90, 320), at: [] };
      }),
    ],
    documentHeight: documentHeight,
    listHeight: next(200, 900),
    overThem: next(0, 12),
    underThem: next(0, 1) * next(40, 400),
  });
}

const MADE_UP: Array<CommentsLayout> = Array.from(
  { length: 60 },
  (_value: unknown, index: number): CommentsLayout => {
    return makeUp(index + 1);
  },
);

// Every place a postmortem can be scrolled to, from before its start on, in steps of a wheel's notch or less.
function placesIn(layout: CommentsLayout): Array<number> {
  const places: Array<number> = [];

  for (let top: number = -500; top <= layout.documentHeight; top += 37) {
    places.push(top);
  }

  return places;
}

interface Place {
  layout: CommentsLayout;
  readingTop: number;
  scrollTop: number;
  // The threads whose words are on screen, in the order they are listed.
  onScreen: Array<ThreadPlace>;
}

/*
 * What is wrong anywhere in any of these postmortems, in words: `check` says
 * what is wrong at one place, or null; undefined where it has nothing to
 * check. How many places it did check comes with it, so a check that never
 * looked does not pass for one that found nothing.
 */
function lookEverywhere(
  layouts: Array<CommentsLayout>,
  check: (place: Place) => string | null | undefined,
): { wrong: Array<string>; checked: number } {
  const wrong: Array<string> = [];
  let checked: number = 0;

  layouts.forEach((layout: CommentsLayout, index: number): void => {
    for (const readingTop of placesIn(layout)) {
      const onScreen: Set<string> = getThreadIdsOnScreen(
        layout,
        readingAt(readingTop),
      );
      const said: string | null | undefined = check({
        layout: layout,
        readingTop: readingTop,
        scrollTop: follow(layout, readingTop),
        onScreen: layout.threads.filter((thread: ThreadPlace): boolean => {
          return onScreen.has(thread.threadId);
        }),
      });

      if (said === undefined) {
        continue;
      }

      checked++;

      if (said) {
        wrong.push(`postmortem ${index}, at ${readingTop}: ${said}`);
      }
    }
  });

  return { wrong: wrong, checked: checked };
}

// Where a thread starts in the list: the first of all at its very top, the room over it included.
function startOf(layout: CommentsLayout, thread: ThreadPlace): number {
  return thread === layout.threads[0] ? 0 : thread.item.top;
}

// Whether they fit in the list together; null for none.
function doFit(place: Place): boolean | null {
  const { layout, onScreen } = place;

  return onScreen.length === 0
    ? null
    : onScreen[onScreen.length - 1]!.item.bottom -
        startOf(layout, onScreen[0]!) <=
        layout.listHeight;
}

function threadsOnWords(layout: CommentsLayout): Array<ThreadPlace> {
  return layout.threads.filter((thread: ThreadPlace): boolean => {
    return thread.words.length > 0;
  });
}

function isWhollyInView(
  layout: CommentsLayout,
  scrollTop: number,
  thread: ThreadPlace,
): boolean {
  return (
    thread.item.top >= scrollTop - 1 &&
    thread.item.bottom <= scrollTop + layout.listHeight + 1
  );
}

/*
 * The postmortem of the issue: 22 pages (some 21,000 pixels) and 200 open
 * threads, on a line every hundred pixels - but none on its middle pages.
 */
const LONG: CommentsLayout = layoutOf({
  threads: Array.from({ length: 200 }, (_value: unknown, index: number) => {
    return {
      height: 230,
      at: [index < 100 ? 200 + index * 90 : 12000 + (index - 100) * 90],
    };
  }),
  documentHeight: 21000,
});

describe("where the comments stand as a postmortem is read", () => {
  test("at its start they are at their top, and are there already while the page is not down to it yet", () => {
    for (const layout of [LONG, ...MADE_UP]) {
      expect(
        [-400, -100, 0].map((place: number): number => {
          return follow(layout, place);
        }),
      ).toEqual([0, 0, 0]);
    }
  });

  test("on a page far down, the threads of that page are in view, and none of the first ones", () => {
    // By the tenth page the comments used to be some 40 threads behind.
    const scrollTop: number = follow(LONG, 6000);
    const onScreen: Set<string> = getThreadIdsOnScreen(LONG, readingAt(6000));
    const inView: Array<ThreadPlace> = LONG.threads.filter(
      (thread: ThreadPlace): boolean => {
        return isWhollyInView(LONG, scrollTop, thread);
      },
    );

    expect(onScreen.size).toBe(9);
    expect(inView.length).toBeGreaterThanOrEqual(2);

    for (const thread of inView) {
      expect(onScreen.has(thread.threadId)).toBe(true);
    }
  });

  test("at its end the last thread on its words is in view", () => {
    for (const layout of [LONG, ...MADE_UP]) {
      const last: ThreadPlace | undefined = threadsOnWords(layout).pop();

      if (!last || layout.documentHeight <= WINDOW_PX) {
        continue;
      }

      const scrollTop: number = follow(
        layout,
        layout.documentHeight - WINDOW_PX,
      );

      // Its end, for one taller than the list.
      expect(last.item.bottom).toBeLessThanOrEqual(
        scrollTop + layout.listHeight + 1,
      );
      expect(last.item.bottom).toBeGreaterThan(scrollTop);
    }
  });

  test("every thread whose words are on screen is in view, wherever they fit in the list together", () => {
    const { wrong, checked } = lookEverywhere(
      [LONG, ...MADE_UP],
      (place: Place): string | null | undefined => {
        if (doFit(place) !== true) {
          return undefined;
        }

        const missing: Array<ThreadPlace> = place.onScreen.filter(
          (thread: ThreadPlace): boolean => {
            return !isWhollyInView(place.layout, place.scrollTop, thread);
          },
        );

        return missing.length > 0 ? `${missing[0]!.threadId} is not` : null;
      },
    );

    expect(wrong).toEqual([]);
    expect(checked).toBeGreaterThan(1000);
  });

  test("more threads on screen than fit: the list shows nothing but them", () => {
    const { wrong, checked } = lookEverywhere(
      [LONG, ...MADE_UP],
      (place: Place): string | null | undefined => {
        if (doFit(place) !== false) {
          return undefined;
        }

        const first: ThreadPlace = place.onScreen[0]!;
        const last: ThreadPlace = place.onScreen[place.onScreen.length - 1]!;

        return place.scrollTop >= startOf(place.layout, first) - 1 &&
          place.scrollTop + place.layout.listHeight <= last.item.bottom + 1
          ? null
          : `${place.scrollTop} shows others too`;
      },
    );

    expect(wrong).toEqual([]);
    expect(checked).toBeGreaterThan(1000);
  });

  test("they never run back while the postmortem goes on, nor on while it goes back", () => {
    let before: Place | null = null;
    const { wrong, checked } = lookEverywhere(
      [LONG, ...MADE_UP],
      (place: Place): string | null | undefined => {
        const last: Place | null = before;
        before = place;

        if (!last || last.layout !== place.layout) {
          return undefined;
        }

        return place.scrollTop >= last.scrollTop - 0.001
          ? null
          : `back from ${last.scrollTop} to ${place.scrollTop}`;
      },
    );

    expect(wrong).toEqual([]);
    expect(checked).toBeGreaterThan(10000);
  });

  test("a page without a thread leaves them where they are", () => {
    // Between thread 100, at 9,110 pixels, and thread 101, at 12,000.
    const places: Array<number> = [9200, 9600, 10000, 10400, 10800, 11199].map(
      (place: number): number => {
        return follow(LONG, place);
      },
    );

    expect(new Set<number>(places).size).toBe(1);
    // With the last thread that went by and the next one to come both in view.
    expect(isWhollyInView(LONG, places[0]!, LONG.threads[99]!)).toBe(true);
    expect(isWhollyInView(LONG, places[0]!, LONG.threads[100]!)).toBe(true);
  });

  test("the open thread stays in view for as long as its words are on screen, and no longer", () => {
    for (const thread of [LONG.threads[40]!, LONG.threads[47]!]) {
      const at: number = thread.words[0]!.top;

      for (
        let place: number = at - WINDOW_PX + LINE_PX;
        place < at;
        place += 10
      ) {
        expect(
          isWhollyInView(LONG, follow(LONG, place, thread.threadId), thread),
        ).toBe(true);
      }

      // Its words went by: the comments are where they would be without it.
      expect(follow(LONG, at + 100, thread.threadId)).toBe(
        follow(LONG, at + 100),
      );
    }
  });

  test("threads on the whole postmortem have no place in it: they never pull the comments along", () => {
    const threads: Array<MadeUpThread> = [
      { height: 200, at: [100] },
      { height: 200, at: [2000] },
      { height: 200, at: [3000] },
    ];
    const without: CommentsLayout = layoutOf({
      threads: threads,
      documentHeight: 4000,
      listHeight: 300,
      underThem: 5 * 200,
    });
    const withThem: CommentsLayout = layoutOf({
      threads: [
        ...threads,
        ...Array.from({ length: 5 }, (): MadeUpThread => {
          return { height: 200, at: [] };
        }),
      ],
      documentHeight: 4000,
      listHeight: 300,
    });

    for (const place of placesIn(without)) {
      expect(follow(withThem, place)).toBe(follow(without, place));
    }

    // At the postmortem's end the last thread on words is in view, the first of them under it.
    expect(getThreadsElsewhere(withThem, follow(withThem, 3200))).toEqual({
      above: 2,
      below: 4,
    });
  });

  test("no thread on words, no postmortem or no window to read it in: they are at their top", () => {
    const none: CommentsLayout = layoutOf({
      threads: [],
      documentHeight: 9000,
    });
    const onAllOfIt: CommentsLayout = layoutOf({
      threads: Array.from({ length: 12 }, (): MadeUpThread => {
        return { height: 200, at: [] };
      }),
      documentHeight: 9000,
    });

    for (const layout of [none, onAllOfIt]) {
      for (const place of [-300, 0, 4000, 9000]) {
        expect(follow(layout, place)).toBe(0);
      }
    }

    expect(
      getFollowingScrollTop({
        layout: LONG,
        reading: { top: 0, bottom: 0 },
        openThreadId: null,
      }),
    ).toBe(0);
  });

  test("wherever it is, they stand somewhere they can be scrolled to", () => {
    const small: Array<CommentsLayout> = [0, 1, 300, 799, 800, 801, 900].map(
      (documentHeight: number): CommentsLayout => {
        return layoutOf({
          threads: [
            { height: 300, at: [0] },
            { height: 300, at: [Math.max(0, documentHeight - LINE_PX)] },
            { height: 300, at: [Math.max(0, documentHeight - LINE_PX)] },
          ],
          documentHeight: documentHeight,
        });
      },
    );

    const { wrong, checked } = lookEverywhere(
      [...small, ...MADE_UP],
      (place: Place): string | null | undefined => {
        return place.scrollTop >= 0 &&
          place.scrollTop <= getMaxScrollTop(place.layout)
          ? null
          : String(place.scrollTop);
      },
    );

    expect(wrong).toEqual([]);
    expect(checked).toBeGreaterThan(10000);
  });
});

describe("the threads whose words are on screen", () => {
  const layout: CommentsLayout = layoutOf({
    threads: [
      { height: 200, at: [100] },
      { height: 200, at: [500, 1500] },
      { height: 200, at: [] },
    ],
    documentHeight: 3000,
  });

  function onScreen(top: number, bottom: number): Array<string> {
    return Array.from(
      getThreadIdsOnScreen(layout, { top: top, bottom: bottom }),
    );
  }

  test("those with a line of their words, or enough of one to read, between its edges", () => {
    expect(onScreen(0, 400)).toEqual(["thread-1"]);
    expect(onScreen(0, 800)).toEqual(["thread-1", "thread-2"]);

    // The line from 100 to 124, going out over the top edge, and coming in under the bottom one.
    expect(onScreen(124 - WORDS_SHOWN_PX, 400)).toEqual(["thread-1"]);
    expect(onScreen(124 - WORDS_SHOWN_PX + 1, 400)).toEqual([]);
    expect(onScreen(0, 100 + WORDS_SHOWN_PX)).toEqual(["thread-1"]);
    expect(onScreen(0, 100 + WORDS_SHOWN_PX - 1)).toEqual([]);
  });

  test("one whose words come in several pieces, with any of them; one on the whole postmortem, never", () => {
    expect(onScreen(600, 1400)).toEqual([]);
    expect(onScreen(1400, 2200)).toEqual(["thread-2"]);
    expect(onScreen(-5000, 9000)).toEqual(["thread-1", "thread-2"]);
  });

  test("words of no height - a picture that has not loaded - break nothing", () => {
    const flat: CommentsLayout = {
      ...layout,
      threads: [
        {
          threadId: "flat",
          item: { top: 0, bottom: 200 },
          words: [{ top: 300, bottom: 300 }],
        },
      ],
    };

    expect(getThreadIdsOnScreen(flat, { top: 0, bottom: 800 }).size).toBe(1);
    expect(getThreadIdsOnScreen(flat, { top: 301, bottom: 800 }).size).toBe(0);
  });

  test("the comments show what is read when those are in view, as many as fit; with none on screen, anywhere", () => {
    const isShowing: (readingTop: number, scrollTop: number) => boolean = (
      readingTop: number,
      scrollTop: number,
    ): boolean => {
      return isShowingThreadsOnScreen({
        layout: LONG,
        reading: readingAt(readingTop),
        scrollTop: scrollTop,
      });
    };

    expect(
      lookEverywhere([LONG, ...MADE_UP], (place: Place): string | null => {
        return isShowingThreadsOnScreen({
          layout: place.layout,
          reading: readingAt(place.readingTop),
          scrollTop: place.scrollTop,
        })
          ? null
          : "it says they do not where they follow";
      }).wrong,
    ).toEqual([]);

    // Threads 1 to 7 are on the first screen.
    expect(isShowing(0, 0)).toBe(true);
    expect(isShowing(0, 7 * 230 - LIST_PX)).toBe(true);
    expect(isShowing(0, 7 * 230 - LIST_PX + 40)).toBe(false);
    expect(isShowing(0, 20000)).toBe(false);
    // Nothing on screen asks for anything.
    expect(isShowing(10000, 0)).toBe(true);
    expect(isShowing(10000, 20000)).toBe(true);
  });
});

describe("the threads elsewhere", () => {
  const five: CommentsLayout = layoutOf({
    threads: Array.from({ length: 5 }, (_value: unknown, index: number) => {
      return { height: 200, at: [index * 500] };
    }),
    documentHeight: 4000,
    listHeight: 400,
  });

  test("are counted above and below: 3 above and 4 below say where they are", () => {
    expect(getThreadsElsewhere(five, 0)).toEqual({ above: 0, below: 3 });
    expect(getThreadsElsewhere(five, 200)).toEqual({ above: 1, below: 2 });
    expect(getThreadsElsewhere(five, 600)).toEqual({ above: 3, below: 0 });
  });

  test("a thread counts as seen while enough of it shows to read a line of", () => {
    const seen: number = 200 - THREAD_SHOWN_PX;

    expect(getThreadsElsewhere(five, seen).above).toBe(0);
    expect(getThreadsElsewhere(five, seen + 1).above).toBe(1);
    expect(getThreadsElsewhere(five, THREAD_SHOWN_PX).below).toBe(2);
    expect(getThreadsElsewhere(five, THREAD_SHOWN_PX - 1).below).toBe(3);
  });

  test("each open thread is in view or counted, never both and never neither", () => {
    for (const layout of MADE_UP) {
      for (
        let scrollTop: number = 0;
        scrollTop <= getMaxScrollTop(layout);
        scrollTop += 173
      ) {
        const elsewhere: ThreadsElsewhere = getThreadsElsewhere(
          layout,
          scrollTop,
        );
        const first: string | null = getFirstThreadIdInView(layout, scrollTop);

        expect(elsewhere.above + elsewhere.below).toBeLessThanOrEqual(
          layout.threads.length,
        );
        // Something is in view exactly when not all of them are elsewhere.
        expect(first !== null).toBe(
          elsewhere.above + elsewhere.below < layout.threads.length,
        );
      }
    }
  });

  test("with none, it is always the same nothing: nobody is told of a change", () => {
    const one: CommentsLayout = layoutOf({
      threads: [{ height: 200, at: [0] }],
      documentHeight: 4000,
    });

    expect(getThreadsElsewhere(one, 0)).toBe(NO_THREADS_ELSEWHERE);
    expect(
      getThreadsElsewhere(layoutOf({ threads: [], documentHeight: 0 }), 0),
    ).toBe(NO_THREADS_ELSEWHERE);
  });

  test("pressed, “below” brings the next thread to the top of the list, and “above” the one before to its bottom", () => {
    // 200 to 600 of the list in view: thread 2 and thread 3.
    expect(getScrollTopToJump(five, 200, "below")).toBe(600);
    expect(getScrollTopToJump(five, 600, "above")).toBe(200);
    // Cut in half, a thread is the next one: it is not skipped.
    expect(getScrollTopToJump(five, 100, "below")).toBe(400);
    expect(getScrollTopToJump(five, 500, "above")).toBe(200);
  });

  test("pressed again and again, they go through every thread and skip none", () => {
    const directions: Array<ThreadsDirection> = ["below", "above"];

    for (const layout of MADE_UP) {
      for (const direction of directions) {
        let scrollTop: number =
          direction === "below" ? 0 : getMaxScrollTop(layout);
        const read: Set<string> = new Set<string>();
        let presses: number = 0;

        const look: () => void = (): void => {
          for (const thread of layout.threads) {
            const isTall: boolean =
              thread.item.bottom - thread.item.top > layout.listHeight;

            // One taller than the list is read from where it comes in: its first line, or its last.
            if (
              isWhollyInView(layout, scrollTop, thread) ||
              (isTall &&
                (direction === "below"
                  ? Math.abs(thread.item.top - scrollTop) <= 1
                  : Math.abs(
                      thread.item.bottom - scrollTop - layout.listHeight,
                    ) <= 1 || thread.item.top <= scrollTop))
            ) {
              read.add(thread.threadId);
            }
          }
        };

        look();

        while (getThreadsElsewhere(layout, scrollTop)[direction] > 0) {
          const next: number = getScrollTopToJump(layout, scrollTop, direction);

          // Each press goes somewhere: a button that does nothing is broken.
          if (direction === "below") {
            expect(next).toBeGreaterThan(scrollTop);
          } else {
            expect(next).toBeLessThan(scrollTop);
          }

          scrollTop = next;
          presses++;
          look();
          expect(presses).toBeLessThanOrEqual(layout.threads.length);
        }

        const missed: Array<string> = layout.threads
          .filter((thread: ThreadPlace): boolean => {
            // What the last press left cut at the edge is in view as it is.
            const isStillInView: boolean =
              thread.item.bottom > scrollTop &&
              thread.item.top < scrollTop + layout.listHeight;

            return !read.has(thread.threadId) && !isStillInView;
          })
          .map((thread: ThreadPlace): string => {
            return thread.threadId;
          });

        expect(missed).toEqual([]);
      }
    }
  });
});

describe("one thread brought into view", () => {
  const list: CommentsLayout = layoutOf({
    threads: [
      { height: 200, at: [0] },
      { height: 200, at: [500] },
      { height: 1000, at: [900] },
      { height: 200, at: [1500] },
    ],
    documentHeight: 4000,
    listHeight: 400,
  });

  test("in view already, nothing moves; else by as little as shows it", () => {
    expect(getScrollTopToShow(list, 0, "thread-1")).toBe(0);
    expect(getScrollTopToShow(list, 0, "thread-2")).toBe(0);
    expect(getScrollTopToShow(list, 100, "thread-1")).toBe(0);
    expect(getScrollTopToShow(list, 0, "thread-4")).toBe(1200);
  });

  test("taller than the list, from its first line; no thread of that name, nothing moves", () => {
    expect(getScrollTopToShow(list, 0, "thread-3")).toBe(400);
    expect(getScrollTopToShow(list, 1200, "thread-3")).toBe(400);
    expect(getScrollTopToShow(list, 123, "thread-9")).toBe(123);
  });

  test("the first in view is the first that begins in view, or the one the list is in the middle of", () => {
    expect(getFirstThreadIdInView(list, 0)).toBe("thread-1");
    expect(getFirstThreadIdInView(list, 100)).toBe("thread-2");
    expect(getFirstThreadIdInView(list, 700)).toBe("thread-3");
    expect(
      getFirstThreadIdInView(layoutOf({ threads: [], documentHeight: 0 }), 0),
    ).toBeNull();
  });
});

describe("what is looked at stays in place while the comments change", () => {
  function heights(all: Array<number>): CommentsLayout {
    return layoutOf({
      threads: all.map((height: number, index: number): MadeUpThread => {
        return { height: height, at: [index * 100] };
      }),
      documentHeight: 4000,
      listHeight: 400,
    });
  }

  const before: CommentsLayout = heights([200, 200, 200, 200, 200]);

  test("a reply to a thread above it moves the list by as much as it is tall", () => {
    expect(
      getScrollTopInPlace({
        before: before,
        after: heights([260, 200, 200, 200, 200]),
        scrollTop: 250,
        threadIds: ["thread-2"],
      }),
    ).toBe(310);
  });

  test("one under it moves nothing", () => {
    expect(
      getScrollTopInPlace({
        before: before,
        after: heights([200, 200, 200, 260, 200]),
        scrollTop: 250,
        threadIds: ["thread-2"],
      }),
    ).toBe(250);
  });

  test("the thread that matters most and is still there is the one kept", () => {
    const after: CommentsLayout = {
      ...before,
      threads: before.threads
        .filter((thread: ThreadPlace): boolean => {
          return thread.threadId !== "thread-2";
        })
        .map((thread: ThreadPlace): ThreadPlace => {
          return thread.threadId === "thread-1"
            ? thread
            : {
                ...thread,
                item: {
                  top: thread.item.top - 200,
                  bottom: thread.item.bottom - 200,
                },
              };
        }),
      listContentHeight: 800,
    };

    // Thread 2 was resolved by someone else: thread 3 stays where it was.
    expect(
      getScrollTopInPlace({
        before: before,
        after: after,
        scrollTop: 250,
        threadIds: [null, "thread-2", "thread-3"],
      }),
    ).toBe(50);
  });

  test("none of them there, they stay as they are, as far as they reach", () => {
    expect(
      getScrollTopInPlace({
        before: before,
        after: before,
        scrollTop: 250,
        threadIds: [],
      }),
    ).toBe(250);
    expect(
      getScrollTopInPlace({
        before: before,
        after: heights([200, 200, 100]),
        scrollTop: 600,
        threadIds: ["thread-5"],
      }),
    ).toBe(100);
  });
});

describe("the way there", () => {
  function step(from: number, to: number, elapsedMs: number): number {
    return getGlideStep({
      from: from,
      to: to,
      elapsedMs: elapsedMs,
      reach: 600,
    });
  }

  test("most of it at once, then ever less, and never past it", () => {
    for (const [from, to] of [
      [0, 300],
      [300, 0],
    ] as Array<[number, number]>) {
      let at: number = from;
      let last: number = Infinity;
      let frames: number = 0;

      while (at !== to) {
        const next: number = step(at, to, 16);

        expect(Math.abs(next - to)).toBeLessThan(Math.abs(at - to));
        expect((next - to) * (from - to)).toBeGreaterThanOrEqual(0);
        expect(Math.abs(next - at)).toBeLessThanOrEqual(last + 1);
        last = Math.abs(next - at);
        at = next;
        frames++;
      }

      // There in well under a second.
      expect(frames * 16).toBeLessThan(600);
      expect(Math.abs(step(from, to, GLIDE_MS) - to)).toBeLessThan(300 / 2);
    }
  });

  test("as fast on a screen of 120 frames a second as on one of 60", () => {
    expect(step(step(0, 500, 8), 500, 8)).toBeCloseTo(step(0, 500, 16), 6);
  });

  test("from far away it starts close by: a hundred threads do not fly past", () => {
    expect(step(0, 40000, 16)).toBeGreaterThan(40000 - 600);
    expect(step(40000, 0, 16)).toBeLessThan(600);
  });

  test("after a frame that took long it is there, and time that did not pass moves nothing", () => {
    expect(step(0, 500, 5000)).toBe(500);
    expect(step(0, 500, 0)).toBe(0);
    expect(step(500, 500, 16)).toBe(500);
  });
});

describe("whose the comments are", () => {
  const reading: { isWritingInComments: boolean } = {
    isWritingInComments: false,
  };
  const writing: { isWritingInComments: boolean } = {
    isWritingInComments: true,
  };

  test("they follow from the first scroll on", () => {
    expect(scrollPostmortem(FOLLOWING, reading).isFollowing).toBe(true);
    expect(FOLLOWING.isFollowing).toBe(true);
  });

  test("scrolled, pressed or written in, they are the reader's at once", () => {
    expect(holdComments().isFollowing).toBe(false);
  });

  test("they follow again when the reader goes back to the postmortem and scrolls it", () => {
    const held: FollowState = holdComments();
    const back: FollowState = turnToPostmortem(held);

    // A press in the postmortem is not a scroll yet.
    expect(back.isFollowing).toBe(false);
    expect(scrollPostmortem(back, reading).isFollowing).toBe(true);
  });

  test("a postmortem that moves by itself - to a thread's words, or as others write - does not take them", () => {
    const held: FollowState = holdComments();

    expect(scrollPostmortem(held, reading)).toBe(held);
    expect(
      scrollPostmortem(scrollPostmortem(held, reading), reading).isFollowing,
    ).toBe(false);
  });

  test("with a reply half written they stay with it, however much is scrolled", () => {
    const back: FollowState = turnToPostmortem(holdComments());

    expect(scrollPostmortem(back, writing).isFollowing).toBe(false);
    // Sent, or given up: the next scroll takes them along.
    expect(
      scrollPostmortem(scrollPostmortem(back, writing), reading).isFollowing,
    ).toBe(true);
  });

  test("each time anew: what was done before the comments were touched last counts for nothing", () => {
    const again: FollowState = holdComments();

    expect(turnToPostmortem(again)).not.toBe(again);
    expect(scrollPostmortem(holdComments(), reading).isFollowing).toBe(false);
    // Nothing to say twice.
    expect(turnToPostmortem(FOLLOWING)).toBe(FOLLOWING);
  });
});
