import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  CommentsLayout,
  getFollowingScrollTop,
  NO_THREADS_ELSEWHERE,
  ThreadsElsewhere,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentsFollow";
import PostmortemCommentsFollower, {
  MORE_ABOVE_ATTRIBUTE,
  MORE_BELOW_ATTRIBUTE,
  ON_SCREEN_ATTRIBUTE,
  REST_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentsFollower";
import { COMMENT_THREAD_ATTRIBUTE } from "../../../UI/Components/CollaborativeEditor/CollaborativeEditorExtensions";

/*
 * The comments beside a postmortem, scrolled along with it (issue #16271):
 * what moves them, what stops them at once, and what sets them going again -
 * frame by frame, on a page made up here. jsdom lays nothing out, so each
 * box of this page says where it is, as a browser would: the postmortem goes
 * up as it is scrolled, a thread as the list is. PostmortemCommentsFollow.test
 * (App) holds the reckoning itself, and the browser suite (test-postmortems-ui)
 * the real page.
 */

const HEADER_PX: number = 64;
const WINDOW_PX: number = 864;
const LIST_TOP_PX: number = 200;
const LIST_PX: number = 640;
const THREAD_PX: number = 230;
const LINE_PX: number = 24;
const FRAME_MS: number = 16;

// Whether the reader's device asks for less motion.
let isMotionReduced: boolean = false;

const boxOf: (top: number, height: number) => DOMRect = (
  top: number,
  height: number,
): DOMRect => {
  return {
    top: top,
    bottom: top + height,
    height: height,
    left: 0,
    right: 300,
    width: 300,
    x: 0,
    y: top,
    toJSON: (): unknown => {
      return {};
    },
  };
};

interface PageThread {
  id: string;
  height: number;
  at: Array<number>;
}

class Page {
  public scrollY: number = 0;
  // Where the postmortem starts on the page: under the header and its own.
  public documentTop: number = HEADER_PX + 100;
  public documentHeight: number = 21000;
  public threads: Array<PageThread>;

  public documentElement: HTMLElement = document.createElement("div");
  public scroller: HTMLElement = document.createElement("div");
  public list: HTMLElement = document.createElement("div");
  public content: HTMLElement = document.createElement("div");
  public openThreads: HTMLElement = document.createElement("ol");
  public outside: HTMLElement = document.createElement("button");

  // How often the words were looked up on the page: each one its own box.
  public wordsRead: number = 0;

  private listScrollTop: number = 0;
  private sizeListeners: Array<() => void> = [];

  public constructor(threads: Array<PageThread>) {
    this.threads = threads;

    this.scroller.append(this.documentElement);
    this.content.append(this.openThreads);
    this.list.append(this.content);
    this.list.style.overflowY = "auto";
    document.body.append(this.scroller, this.list, this.outside);

    this.documentElement.getBoundingClientRect = (): DOMRect => {
      return boxOf(this.documentTop - this.scrollY, this.documentHeight);
    };
    this.list.getBoundingClientRect = (): DOMRect => {
      return boxOf(LIST_TOP_PX, LIST_PX);
    };

    Object.defineProperties(this.list, {
      clientHeight: {
        get: (): number => {
          return LIST_PX;
        },
      },
      scrollHeight: {
        get: (): number => {
          return Math.max(LIST_PX, this.getContentHeight());
        },
      },
      // As a browser: never past its end, and said in an event of its own a moment later.
      scrollTop: {
        get: (): number => {
          return Math.min(
            this.listScrollTop,
            Math.max(0, this.getContentHeight() - LIST_PX),
          );
        },
        set: (value: number): void => {
          this.listScrollTop = Math.max(0, value);
          setTimeout((): void => {
            this.list.dispatchEvent(new Event("scroll"));
          }, 1);
        },
      },
    });

    (window as unknown as { ResizeObserver: unknown }).ResizeObserver = jest.fn(
      (listener: () => void): unknown => {
        return {
          observe: (): void => {
            this.sizeListeners.push(listener);
          },
          disconnect: (): void => {
            this.sizeListeners = [];
          },
        };
      },
    );

    this.draw();
  }

  // The threads and their words, as React and the editor draw them; what is there already stays the same element.
  public draw(): void {
    const items: Map<string, HTMLElement> = new Map<string, HTMLElement>();

    for (const item of Array.from(this.openThreads.children)) {
      items.set(
        (item as HTMLElement).dataset["threadId"] || "",
        item as HTMLElement,
      );
    }

    this.openThreads.replaceChildren(
      ...this.threads.map((thread: PageThread): HTMLElement => {
        const item: HTMLElement =
          items.get(thread.id) || document.createElement("li");

        if (!item.dataset["threadId"]) {
          item.dataset["threadId"] = thread.id;
          item.append(
            document.createElement("button"),
            document.createElement("button"),
          );
        }

        item.getBoundingClientRect = (): DOMRect => {
          let top: number = 0;

          for (const other of this.threads) {
            if (other === thread) {
              break;
            }

            top += other.height;
          }

          return boxOf(LIST_TOP_PX - this.list.scrollTop + top, thread.height);
        };

        return item;
      }),
    );

    this.documentElement.replaceChildren(
      ...this.threads.flatMap((thread: PageThread): Array<HTMLElement> => {
        return thread.at.map((at: number, piece: number): HTMLElement => {
          const words: HTMLElement = document.createElement("span");
          words.setAttribute(COMMENT_THREAD_ATTRIBUTE, thread.id.toUpperCase());
          words.getBoundingClientRect = (): DOMRect => {
            this.wordsRead++;
            return boxOf(
              this.documentTop - this.scrollY + thread.at[piece]!,
              LINE_PX,
            );
          };
          words.dataset["at"] = String(at);
          return words;
        });
      }),
    );
  }

  public resize(): void {
    for (const listener of [...this.sizeListeners]) {
      listener();
    }
  }

  public getContentHeight(): number {
    return this.threads.reduce((height: number, thread: PageThread): number => {
      return height + thread.height;
    }, 0);
  }

  // The postmortem scrolled, by whatever scrolls it: the window's scroll is said on the document.
  public scrollPostmortem(to: number): void {
    this.scrollY = to;
    document.dispatchEvent(new Event("scroll"));
  }

  // By the reader's wheel, over it.
  public wheelPostmortem(to: number): void {
    this.scroller.dispatchEvent(new Event("wheel", { bubbles: true }));
    this.scrollPostmortem(to);
  }

  // By the reader's wheel over the comments.
  public wheelComments(to: number): void {
    this.list.dispatchEvent(new Event("wheel", { bubbles: true }));
    this.list.scrollTop = to;
  }

  public getItem(id: string): HTMLElement {
    return Array.from(this.openThreads.children).find(
      (item: Element): boolean => {
        return (item as HTMLElement).dataset["threadId"] === id;
      },
    ) as HTMLElement;
  }

  public getMarked(): Array<string> {
    return Array.from(this.openThreads.children)
      .filter((item: Element): boolean => {
        return item.getAttribute(ON_SCREEN_ATTRIBUTE) === "true";
      })
      .map((item: Element): string => {
        return (item as HTMLElement).dataset["threadId"] || "";
      });
  }

  // Where they stand when they follow: as PostmortemCommentsFollow reckons it.
  public getFollowed(openThreadId: string | null = null): number {
    let top: number = 0;
    const layout: CommentsLayout = {
      threads: this.threads.map((thread: PageThread) => {
        const from: number = top;
        top += thread.height;

        return {
          threadId: thread.id,
          item: { top: from, bottom: top },
          words: thread.at.map((at: number) => {
            return { top: at, bottom: at + LINE_PX };
          }),
        };
      }),
      documentHeight: this.documentHeight,
      listHeight: LIST_PX,
      listContentHeight: this.getContentHeight(),
    };
    const start: number = this.documentTop - this.scrollY;

    return getFollowingScrollTop({
      layout: layout,
      reading: { top: HEADER_PX - start, bottom: WINDOW_PX - start },
      openThreadId: openThreadId,
    });
  }

  public isInView(id: string): boolean {
    const box: DOMRect = this.getItem(id).getBoundingClientRect();

    return (
      box.top >= LIST_TOP_PX - 1 && box.bottom <= LIST_TOP_PX + LIST_PX + 1
    );
  }
}

// 60 threads on words, one every 300 pixels, and two on the whole postmortem.
const someThreads: () => Array<PageThread> = (): Array<PageThread> => {
  return [
    ...Array.from({ length: 60 }, (_value: unknown, index: number) => {
      return {
        id: `thread-${index + 1}`,
        height: THREAD_PX,
        at: [200 + index * 300],
      };
    }),
    { id: "on-all-1", height: THREAD_PX, at: [] },
    { id: "on-all-2", height: THREAD_PX, at: [] },
  ];
};

let page: Page;
let follower: PostmortemCommentsFollower;
let stop: () => void;

// The page drawn, with the comments beside the postmortem; `prepare` is what it is like before that.
const start: (
  threads?: Array<PageThread>,
  prepare?: (page: Page) => void,
) => void = (
  threads: Array<PageThread> = someThreads(),
  prepare?: (page: Page) => void,
): void => {
  page = new Page(threads);
  prepare?.(page);
  follower = new PostmortemCommentsFollower({
    getDocument: (): HTMLElement => {
      return page.documentElement;
    },
    getList: (): HTMLElement => {
      return page.list;
    },
    getContent: (): HTMLElement => {
      return page.content;
    },
    getThreads: (): HTMLElement => {
      return page.openThreads;
    },
    getReadingBox: () => {
      return { top: HEADER_PX, bottom: WINDOW_PX };
    },
  });
  stop = follower.start();
  follower.refresh();
};

const frame: () => void = (): void => {
  jest.advanceTimersByTime(FRAME_MS);
};

// As many frames as it takes for everything to come to rest, and then some.
const settle: () => void = (): void => {
  jest.advanceTimersByTime(3000);
};

beforeEach(() => {
  jest.useFakeTimers();
  isMotionReduced = false;
  window.matchMedia = ((query: string): unknown => {
    return {
      matches: query.includes("reduced-motion") && isMotionReduced,
      addEventListener: (): void => {},
      removeEventListener: (): void => {},
    };
  }) as never;
});

afterEach(() => {
  stop();
  document.body.replaceChildren();
  delete (window as unknown as { ResizeObserver?: unknown }).ResizeObserver;
  jest.useRealTimers();
});

describe("the comments go along with the postmortem", () => {
  test("drawn, they are at their top: the threads on screen are marked, and the others counted", () => {
    start();

    expect(page.list.scrollTop).toBe(0);
    // Words at 200, 500 and - the last line of the window - not yet 800.
    expect(page.getMarked()).toEqual(["thread-1", "thread-2"]);
    // 640 pixels show two threads and most of a third.
    expect(follower.getElsewhere()).toEqual({ above: 0, below: 59 });
    expect(page.list.getAttribute(MORE_ABOVE_ATTRIBUTE)).toBe("false");
    expect(page.list.getAttribute(MORE_BELOW_ATTRIBUTE)).toBe("true");
  });

  test("scrolled, the threads of the text on screen come into view, are marked, and the counts say where the rest are", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
    expect(page.getMarked()).toEqual(["thread-20", "thread-21", "thread-22"]);

    // Two of the three fit, and the third shows in part: none of them is far away.
    const elsewhere: ThreadsElsewhere = follower.getElsewhere();

    expect(elsewhere.above).toBeGreaterThanOrEqual(18);
    expect(elsewhere.above).toBeLessThanOrEqual(20);
    expect(elsewhere.above + elsewhere.below).toBeGreaterThanOrEqual(58);
    expect(page.isInView("thread-21")).toBe(true);
    expect(page.list.getAttribute(MORE_ABOVE_ATTRIBUTE)).toBe("true");
  });

  test("they glide there, frame by frame, rather than jump", () => {
    start();
    page.wheelPostmortem(1500);

    const stops: Array<number> = [page.list.scrollTop];

    for (let index: number = 0; index < 6; index++) {
      frame();
      stops.push(page.list.scrollTop);
    }

    for (let index: number = 1; index < stops.length; index++) {
      expect(stops[index]).toBeGreaterThan(stops[index - 1]!);
      expect(stops[index]).toBeLessThan(page.getFollowed());
    }

    settle();
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("back at the start of the postmortem, they are back at theirs", () => {
    start();
    page.wheelPostmortem(9000);
    settle();
    page.wheelPostmortem(0);
    settle();

    expect(page.list.scrollTop).toBe(0);
    expect(page.getMarked()).toEqual(["thread-1", "thread-2"]);
  });

  test("a page opened further down - it was scrolled there before - has them there at once, before anything is seen to move", () => {
    start(someThreads(), (drawn: Page): void => {
      drawn.scrollY = 9000;
    });

    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);

    // The browser puts the page back where it was only now: still at once.
    page.scrollPostmortem(12000);
    frame();
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("gone full screen, or come back, they are in their place at once", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    page.documentTop = 40;
    page.documentHeight = 14000;
    page.threads.forEach((thread: PageThread, index: number): void => {
      thread.at = thread.at.length > 0 ? [100 + index * 200] : [];
    });
    page.draw();
    follower.realign();

    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
    expect(page.getMarked()).toHaveLength(4);
  });

  test("the scroll of something else on the page - a menu, a table in the postmortem - is none of theirs", () => {
    start();
    page.scrollY = 6000;

    const table: HTMLElement = document.createElement("div");
    page.documentElement.append(table);
    table.dispatchEvent(new Event("scroll"));
    page.outside.dispatchEvent(new Event("scroll"));
    settle();

    expect(page.list.scrollTop).toBe(0);
  });

  test("full screen the postmortem scrolls in a box of its own, and they follow that", () => {
    start();
    page.scroller.dispatchEvent(new Event("wheel", { bubbles: true }));
    page.scrollY = 6000;
    page.scroller.dispatchEvent(new Event("scroll"));
    settle();

    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });
});

describe("two hundred threads, and smooth", () => {
  const twoHundred: () => Array<PageThread> = (): Array<PageThread> => {
    return Array.from({ length: 200 }, (_value: unknown, index: number) => {
      return {
        id: `thread-${index + 1}`,
        height: THREAD_PX,
        at: [index * 100],
      };
    });
  };

  test("their places are read once, not for every frame of a scroll", () => {
    start(twoHundred());
    settle();

    const readOnce: number = page.wordsRead;

    expect(readOnce).toBeGreaterThanOrEqual(200);

    for (let to: number = 0; to < 18000; to += 180) {
      page.wheelPostmortem(to);
      frame();
    }

    settle();
    expect(page.wordsRead).toBe(readOnce);
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("however many scrolls come in a frame, the comments are moved once", () => {
    start(twoHundred());
    settle();

    const asked: Array<unknown> = [];
    const request: typeof window.requestAnimationFrame =
      window.requestAnimationFrame;
    window.requestAnimationFrame = (
      callback: Parameters<typeof request>[0],
    ): number => {
      asked.push(callback);
      return request(callback);
    };

    for (let to: number = 100; to <= 1000; to += 100) {
      page.wheelPostmortem(to);
    }

    window.requestAnimationFrame = request;
    expect(asked).toHaveLength(1);
  });

  test("the counts are said again only when they are others, and a thread's mark is set only when it changes", () => {
    start(twoHundred());
    settle();

    let said: number = 0;
    const leave: () => void = follower.subscribe((): void => {
      said++;
    });
    const marks: Array<string> = [];
    const setAttribute: Element["setAttribute"] =
      Element.prototype.setAttribute;
    Element.prototype.setAttribute = function (
      this: Element,
      name: string,
      value: string,
    ): void {
      if (name === ON_SCREEN_ATTRIBUTE) {
        marks.push(value);
      }

      setAttribute.call(this, name, value);
    };

    try {
      const before: ThreadsElsewhere = follower.getElsewhere();

      page.wheelPostmortem(2);
      settle();
      expect(follower.getElsewhere()).toBe(before);
      expect(said).toBe(0);
      expect(marks).toEqual([]);

      page.wheelPostmortem(4000);
      settle();
      expect(said).toBeGreaterThan(0);
      expect(marks.length).toBeGreaterThan(0);
      // Each of the 40 that went by, on once and off once at most.
      expect(marks.length).toBeLessThan(120);
    } finally {
      Element.prototype.setAttribute = setAttribute;
      leave();
    }
  });
});

describe("the comments are the reader's own", () => {
  test("a wheel over them stops them at once, on their way, and they stay where the reader put them", () => {
    start();
    page.wheelPostmortem(6000);
    frame();
    frame();

    const underWay: number = page.list.scrollTop;

    expect(underWay).toBeLessThan(page.getFollowed() - 10);

    page.wheelComments(underWay - 50);
    settle();
    expect(page.list.scrollTop).toBe(underWay - 50);

    // Marked and counted all the same.
    expect(page.getMarked()).toEqual(["thread-20", "thread-21", "thread-22"]);
    expect(follower.getElsewhere().above).toBe(
      Math.floor((underWay - 50 + 36) / THREAD_PX),
    );
  });

  test("they go on when the reader scrolls the postmortem again", () => {
    start();
    page.wheelPostmortem(6000);
    settle();
    page.wheelComments(300);
    settle();
    expect(page.list.scrollTop).toBe(300);

    page.wheelPostmortem(6100);
    settle();
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("by keyboard as by mouse: a key in the comments holds them, one in the postmortem that scrolls it lets them go", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;

    page
      .getItem("thread-21")
      .querySelector("button")!
      .dispatchEvent(
        new KeyboardEvent("keydown", { key: "Tab", bubbles: true }),
      );
    page.scrollPostmortem(9000);
    settle();
    expect(page.list.scrollTop).toBe(at);

    page.documentElement.dispatchEvent(
      new KeyboardEvent("keydown", { key: "PageDown", bubbles: true }),
    );
    page.scrollPostmortem(9600);
    settle();
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("a press in them holds them, and so does the focus coming in", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;

    page
      .getItem("thread-21")
      .dispatchEvent(new Event("pointerdown", { bubbles: true }));
    page.scrollPostmortem(9000);
    settle();
    expect(page.list.scrollTop).toBe(at);

    page.wheelPostmortem(6000);
    settle();
    page.getItem("thread-21").querySelector("button")!.focus();
    page.scrollPostmortem(9000);
    settle();
    expect(page.list.scrollTop).toBe(at);
  });

  test("scrolled by their scrollbar, or by the browser to what it found in them, they stay there", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    page.list.scrollTop = 1234;
    settle();
    expect(page.list.scrollTop).toBe(1234);

    // Their own scrolling, said back to them, holds nothing.
    page.wheelPostmortem(3000);
    settle();
    page.scrollPostmortem(3600);
    settle();
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("a postmortem on its way to a thread's words, pressed in the comments, does not take them along", () => {
    start();
    page.wheelPostmortem(6000);
    settle();
    page.wheelComments(300);
    page
      .getItem("thread-2")
      .dispatchEvent(new Event("pointerdown", { bubbles: true }));

    for (let to: number = 6000; to >= 0; to -= 500) {
      page.scrollPostmortem(to);
      frame();
    }

    settle();
    expect(page.list.scrollTop).toBe(300);
    expect(page.getMarked()).toEqual(["thread-1", "thread-2"]);
  });

  test("a reply half written stays where it is, however far the postmortem is scrolled; sent or given up, they go on", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;
    const box: HTMLTextAreaElement = document.createElement("textarea");

    page.getItem("thread-21").append(box);
    box.focus();
    // Nothing written yet, and the reader looks up something in the postmortem: the box still has the focus.
    page.wheelPostmortem(9000);
    settle();
    expect(page.list.scrollTop).toBe(at);

    box.value = "It was the retention job, see";
    box.blur();
    page.wheelPostmortem(12000);
    settle();
    expect(page.list.scrollTop).toBe(at);

    box.remove();
    page.wheelPostmortem(12100);
    settle();
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });
});

describe("a thread opened from its words", () => {
  test("in view already, nothing moves; the comments stay with it until the postmortem is scrolled again", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;

    page.documentElement.dispatchEvent(
      new Event("pointerdown", { bubbles: true }),
    );
    follower.setOpenThread("thread-21");
    expect(follower.showThread("thread-21")).toBe(true);
    follower.refresh();
    settle();
    expect(page.list.scrollTop).toBe(at);
    expect(page.isInView("thread-21")).toBe(true);
  });

  test("out of view, it comes in by as little as shows it", () => {
    start();
    page.wheelPostmortem(6000);
    settle();
    page.wheelComments(0);
    settle();

    follower.setOpenThread("thread-21");
    follower.showThread("thread-21");
    settle();

    expect(page.isInView("thread-21")).toBe(true);
    expect(page.list.scrollTop).toBe(21 * THREAD_PX - LIST_PX);
  });

  test("while its words are on screen it stays in view, though the comments follow", () => {
    // Ten threads on one page: they do not all fit.
    start(
      Array.from({ length: 40 }, (_value: unknown, index: number) => {
        return {
          id: `thread-${index + 1}`,
          height: THREAD_PX,
          at: [200 + index * 80],
        };
      }),
    );
    page.wheelPostmortem(1500);
    settle();
    expect(page.isInView("thread-17")).toBe(false);

    follower.setOpenThread("thread-17");
    follower.showThread("thread-17");
    settle();

    for (const to of [1450, 1400, 1300]) {
      page.wheelPostmortem(to);
      settle();
      expect(page.getMarked()).toContain("thread-17");
      expect(page.isInView("thread-17")).toBe(true);
    }

    follower.setOpenThread(null);
    page.wheelPostmortem(1500);
    settle();
    expect(page.isInView("thread-17")).toBe(false);
  });
});

describe("the threads above and below", () => {
  test("pressed, they come into view and stay there; the postmortem scrolled, the comments go on with it", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;

    follower.jump("below", false);
    settle();
    expect(page.list.scrollTop).toBeGreaterThan(at + THREAD_PX);

    const there: number = page.list.scrollTop;

    page.scrollPostmortem(6050);
    settle();
    expect(page.list.scrollTop).toBe(there);

    page.wheelPostmortem(6100);
    settle();
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("pressed again and again, they come to the last thread, and there are none left to go to", () => {
    start(someThreads().slice(0, 9));

    let presses: number = 0;

    while (follower.getElsewhere().below > 0 && presses < 20) {
      follower.jump("below", false);
      settle();
      presses++;
    }

    expect(presses).toBe(3);
    // The one gone to is whole, at the top, and the last one begins under it.
    expect(page.isInView("thread-7")).toBe(true);
    expect(page.getItem("thread-9").getBoundingClientRect().top).toBeLessThan(
      LIST_TOP_PX + LIST_PX,
    );
  });

  test("by keyboard, the focus stays on the button while there are more, and goes along to the last of them", () => {
    start(someThreads().slice(0, 7));
    page.outside.focus();

    follower.jump("below", true);
    settle();
    expect(follower.getElsewhere().below).toBeGreaterThan(0);
    expect(document.activeElement).toBe(page.outside);

    follower.jump("below", true);
    settle();
    expect(follower.getElsewhere().below).toBe(0);
    expect(page.list.contains(document.activeElement)).toBe(true);
    // In view, and not brought there by the browser: the comments were on their way.
    expect(
      page.isInView(
        document.activeElement!.closest<HTMLElement>("[data-thread-id]")!
          .dataset["threadId"]!,
      ),
    ).toBe(true);
  });

  test("with a mouse, the focus is left alone", () => {
    start(someThreads().slice(0, 4));
    page.outside.focus();
    follower.jump("below", false);
    settle();

    expect(follower.getElsewhere().below).toBe(0);
    expect(document.activeElement).toBe(page.outside);
  });

  test("Tab goes into the comments where they stand, at the first thread in view", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    expect(follower.focusThreadInView()).toBe(true);

    const id: string =
      document.activeElement!.closest<HTMLElement>("[data-thread-id]")!.dataset[
        "threadId"
      ]!;

    expect(page.isInView(id)).toBe(true);
  });
});

describe("while others write", () => {
  test("a page written above moves the postmortem's words: while their threads are in view, nothing moves", async () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;

    // Half a line more above what is read.
    page.threads.forEach((thread: PageThread): void => {
      thread.at = thread.at.map((top: number): number => {
        return top + 12;
      });
    });
    page.draw();
    await Promise.resolve();
    settle();

    expect(page.list.scrollTop).toBe(at);
    expect(page.getMarked()).toEqual(["thread-20", "thread-21", "thread-22"]);
  });

  test("so many that other threads come on screen: the comments go to them", async () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    // Ten pages pasted in above, and the reader's place in the text stays what it is on the page.
    page.documentHeight += 3000;
    page.threads.forEach((thread: PageThread): void => {
      thread.at = thread.at.map((top: number): number => {
        return top + 3000;
      });
    });
    page.draw();
    await Promise.resolve();
    settle();

    expect(page.getMarked()).toEqual(["thread-10", "thread-11", "thread-12"]);
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("a reply to a thread above does not push away the one being read", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;
    const top: number = page.getItem("thread-21").getBoundingClientRect().top;

    page.threads[3]!.height += 66;
    page.draw();
    follower.refresh();

    // At once, before the browser paints it.
    expect(page.list.scrollTop).toBe(at + 66);
    expect(page.getItem("thread-21").getBoundingClientRect().top).toBe(top);
  });

  test("a thread above resolved by someone else goes, and the one being read stays in place", () => {
    start();
    page.wheelPostmortem(6000);
    settle();
    page.wheelComments(20 * THREAD_PX);
    settle();

    const top: number = page.getItem("thread-21").getBoundingClientRect().top;

    page.threads.splice(4, 1);
    page.draw();
    follower.refresh();

    expect(page.getItem("thread-21").getBoundingClientRect().top).toBe(top);
  });

  test("the thread someone is writing a reply in stays put, though the one over it grows", () => {
    start();
    page.wheelPostmortem(6000);
    settle();
    page.getItem("thread-21").querySelector("button")!.focus();

    const top: number = page.getItem("thread-21").getBoundingClientRect().top;

    page.threads[19]!.height += 88;
    page.draw();
    follower.refresh();

    expect(page.getItem("thread-21").getBoundingClientRect().top).toBe(top);
  });

  test("a picture that loads in a comment above, or a column that got narrower, is put right as it happens", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const top: number = page.getItem("thread-21").getBoundingClientRect().top;

    page.threads[2]!.height += 300;
    page.resize();

    expect(page.getItem("thread-21").getBoundingClientRect().top).toBe(top);

    // Told again of the same sizes, nothing is read again.
    const read: number = page.wordsRead;

    page.resize();
    expect(page.wordsRead).toBe(read);
  });

  test("the list getting shorter under the reader is not the reader scrolling it", () => {
    start(someThreads().slice(0, 12));
    page.wheelPostmortem(20000);
    settle();

    // The browser keeps it at its new end, and says so with a scroll of its own.
    page.threads.splice(0, 4);
    page.draw();
    page.list.dispatchEvent(new Event("scroll"));
    follower.refresh();
    page.scrollPostmortem(0);
    settle();

    expect(page.list.scrollTop).toBe(0);
  });
});

describe("for someone who asked for less motion", () => {
  beforeEach(() => {
    isMotionReduced = true;
  });

  test("nothing moves beside text that moves; once it rests, the comments are there at once", () => {
    start();
    page.wheelPostmortem(3000);
    frame();

    for (let to: number = 3000; to <= 6000; to += 300) {
      page.wheelPostmortem(to);
      jest.advanceTimersByTime(REST_MS - 50);
      expect(page.list.scrollTop).toBe(0);
    }

    // Marked and counted as ever: that is no motion.
    expect(page.getMarked()).toEqual(["thread-20", "thread-21", "thread-22"]);

    jest.advanceTimersByTime(50 + FRAME_MS + 1);
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });

  test("the threads on screen in view already, nothing moves at all", () => {
    start();
    page.wheelPostmortem(6000);
    settle();

    const at: number = page.list.scrollTop;

    // One notch further, and the same threads are on screen.
    page.wheelPostmortem(6060);
    settle();
    expect(page.list.scrollTop).toBe(at);
  });

  test("a thread asked for is there at once", () => {
    start();
    follower.jump("below", false);
    expect(page.list.scrollTop).toBe(2 * THREAD_PX);

    follower.showThread("thread-30");
    expect(page.isInView("thread-30")).toBe(true);
  });

  test("held by the reader before the postmortem rests, they stay", () => {
    start();
    page.wheelPostmortem(6000);
    jest.advanceTimersByTime(REST_MS - 50);
    page.wheelComments(100);
    settle();

    expect(page.list.scrollTop).toBe(100);
  });
});

describe("under the postmortem, on a narrow window, they are a part of the page", () => {
  test("nothing moves, nothing is marked or counted, and a thread is for the page to scroll to", () => {
    start(someThreads(), (drawn: Page): void => {
      drawn.list.style.overflowY = "visible";
    });
    page.wheelPostmortem(6000);
    settle();

    expect(page.list.scrollTop).toBe(0);
    expect(page.getMarked()).toEqual([]);
    expect(page.getItem("thread-1").hasAttribute(ON_SCREEN_ATTRIBUTE)).toBe(
      false,
    );
    expect(page.list.hasAttribute(MORE_BELOW_ATTRIBUTE)).toBe(false);
    expect(follower.getElsewhere()).toBe(NO_THREADS_ELSEWHERE);
    expect(follower.showThread("thread-30")).toBe(false);
    expect(follower.focusThreadInView()).toBe(false);
    follower.jump("below", true);
    settle();
    expect(page.list.scrollTop).toBe(0);
  });

  test("the window made wide, they are beside it and in their place; made narrow again, the marks go", () => {
    start();
    page.wheelPostmortem(6000);
    settle();
    expect(page.getMarked()).toHaveLength(3);

    page.list.style.overflowY = "visible";
    window.dispatchEvent(new Event("resize"));
    settle();
    expect(page.getItem("thread-21").hasAttribute(ON_SCREEN_ATTRIBUTE)).toBe(
      false,
    );
    expect(page.list.hasAttribute(MORE_ABOVE_ATTRIBUTE)).toBe(false);
    expect(follower.getElsewhere()).toBe(NO_THREADS_ELSEWHERE);

    page.list.style.overflowY = "auto";
    page.scrollY = 9000;
    window.dispatchEvent(new Event("resize"));
    settle();
    expect(page.getMarked()).toHaveLength(3);
    expect(page.list.scrollTop).toBeCloseTo(page.getFollowed(), 0);
  });
});

describe("gone", () => {
  test("nothing is heard, moved or left to run once the comments are closed", () => {
    start();
    page.wheelPostmortem(6000);
    frame();

    const at: number = page.list.scrollTop;

    stop();
    settle();
    expect(page.list.scrollTop).toBe(at);

    page.wheelPostmortem(9000);
    window.dispatchEvent(new Event("resize"));
    page.resize();
    settle();
    expect(page.list.scrollTop).toBe(at);
    expect(jest.getTimerCount()).toBe(0);
  });
});
