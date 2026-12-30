/*
 * A PAGE THAT SCROLLS UNDER ITS TOP SECTION, IN JSDOM.
 *
 * jsdom lays nothing out, and has neither IntersectionObserver nor
 * ResizeObserver. This stands in for the parts of a browser the top bar's
 * record name needs (Navbar/NavBarRecordName): a top section (<header>) that
 * stays at the top of the window and has a height, and one element further
 * down - the page's title - that moves up as the page is scrolled. Whoever
 * watches it is told, as a browser tells them, when it comes into the part of
 * the window they watch and when it leaves it, and once when they start.
 *
 * Call it before the page is drawn, inside a test or its beforeEach; restore
 * takes it back. What it tells is state in React: scroll inside act().
 */

export interface ScrolledPage {
  // Scrolls the page so far down, in pixels, and tells whoever watches.
  scrollTo: (offsetInPx: number) => void;
  // The top section takes another height, as it does at another width.
  setTopSectionHeight: (heightInPx: number) => void;
  // The elements watched now, one for each watcher.
  getWatchedElements: () => Array<Element>;
  restore: () => void;
}

export interface ScrolledPageOptions {
  topSectionHeightInPx: number;
  // How far down the page the title starts, and how tall it is.
  titleTopInPx: number;
  titleHeightInPx: number;
  windowHeightInPx: number;
}

const DEFAULT_OPTIONS: ScrolledPageOptions = {
  topSectionHeightInPx: 117,
  titleTopInPx: 170,
  titleHeightInPx: 28,
  windowHeightInPx: 800,
};

export default function standInForScrolledPage(
  given: Partial<ScrolledPageOptions> = {},
): ScrolledPage {
  const options: ScrolledPageOptions = { ...DEFAULT_OPTIONS, ...given };
  let topSectionHeightInPx: number = options.topSectionHeightInPx;
  let scrolledInPx: number = 0;

  const intersectionObservers: Set<StandInIntersectionObserver> = new Set();
  const resizeObservers: Set<StandInResizeObserver> = new Set();

  class StandInIntersectionObserver {
    // What each watched element's watcher was last told; undefined, nothing yet.
    public readonly watched: Map<Element, boolean | undefined> = new Map();
    private readonly callback: IntersectionObserverCallback;
    private readonly topMarginInPx: number;

    public constructor(
      callback: IntersectionObserverCallback,
      init?: IntersectionObserverInit,
    ) {
      this.callback = callback;
      // "-117px 0px 0px 0px": the window without what the top section covers.
      this.topMarginInPx = Number.parseFloat(init?.rootMargin || "0");
      intersectionObservers.add(this);
    }

    public observe(element: Element): void {
      this.watched.set(element, undefined);
    }

    public unobserve(element: Element): void {
      this.watched.delete(element);
    }

    public disconnect(): void {
      this.watched.clear();
      intersectionObservers.delete(this);
    }

    public takeRecords(): Array<IntersectionObserverEntry> {
      return [];
    }

    public tell(): void {
      const top: number = options.titleTopInPx - scrolledInPx;
      const bottom: number = top + options.titleHeightInPx;
      const isIntersecting: boolean =
        bottom > -this.topMarginInPx && top < options.windowHeightInPx;

      for (const [element, told] of [...this.watched]) {
        if (told === isIntersecting) {
          continue;
        }

        this.watched.set(element, isIntersecting);
        this.callback(
          [
            {
              target: element,
              isIntersecting: isIntersecting,
              boundingClientRect: {
                top: top,
                bottom: bottom,
              } as DOMRectReadOnly,
            } as IntersectionObserverEntry,
          ],
          this as unknown as IntersectionObserver,
        );
      }
    }
  }

  class StandInResizeObserver {
    public readonly callback: ResizeObserverCallback;

    public constructor(callback: ResizeObserverCallback) {
      this.callback = callback;
    }

    public observe(): void {
      resizeObservers.add(this);
    }

    public unobserve(): void {
      resizeObservers.delete(this);
    }

    public disconnect(): void {
      resizeObservers.delete(this);
    }
  }

  const globals: Record<string, unknown> = globalThis as unknown as Record<
    string,
    unknown
  >;
  const former: Record<string, unknown> = {
    IntersectionObserver: globals["IntersectionObserver"],
    ResizeObserver: globals["ResizeObserver"],
  };
  const formerOffsetHeight: PropertyDescriptor =
    Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight")!;

  globals["IntersectionObserver"] = StandInIntersectionObserver;
  globals["ResizeObserver"] = StandInResizeObserver;
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get(this: HTMLElement): number {
      return this.tagName === "HEADER" ? topSectionHeightInPx : 0;
    },
  });

  const tellWatchers: () => void = (): void => {
    for (const observer of [...intersectionObservers]) {
      observer.tell();
    }
  };

  return {
    scrollTo: (offsetInPx: number): void => {
      scrolledInPx = offsetInPx;
      tellWatchers();
    },
    setTopSectionHeight: (heightInPx: number): void => {
      topSectionHeightInPx = heightInPx;

      for (const observer of [...resizeObservers]) {
        observer.callback([], observer as unknown as ResizeObserver);
      }

      tellWatchers();
    },
    getWatchedElements: (): Array<Element> => {
      return [...intersectionObservers].flatMap(
        (observer: StandInIntersectionObserver): Array<Element> => {
          return [...observer.watched.keys()];
        },
      );
    },
    restore: (): void => {
      Object.assign(globals, former);
      Object.defineProperty(
        HTMLElement.prototype,
        "offsetHeight",
        formerOffsetHeight,
      );
    },
  };
}
