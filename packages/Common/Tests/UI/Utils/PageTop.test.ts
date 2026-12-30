import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  LANDS_UNDER_SLIM_BAR_CLASS_NAME,
  measurePageTop,
  PAGE_TOP_HEIGHT_VARIABLE,
  PANEL_BESIDE_PAGE_FROM_LG_CLASS_NAME,
  PANEL_BESIDE_PAGE_FROM_XL_CLASS_NAME,
  PageTopPart,
  TOP_BAR_HEIGHT_VARIABLE,
} from "../../../UI/Utils/PageTop";

/*
 * What covers the top of the window while a page scrolls (UI/Utils/PageTop):
 * the top bar, and on an incident's page the slim bar under it. Whatever
 * stays in sight sticks under the two together, and the slim bar under the
 * first (#22181).
 */

function published(variable: string): string {
  return document.documentElement.style.getPropertyValue(variable);
}

function reach(): string {
  return published(PAGE_TOP_HEIGHT_VARIABLE);
}

function topBar(): string {
  return published(TOP_BAR_HEIGHT_VARIABLE);
}

// jsdom lays nothing out, so an element says how tall it is.
interface Sized {
  element: HTMLElement;
  setHeight: (height: number) => void;
}

function sized(height: number): Sized {
  const element: HTMLElement = document.createElement("div");
  let now: number = height;

  Object.defineProperty(element, "offsetHeight", {
    get: (): number => {
      return now;
    },
  });

  return {
    element: element,
    setHeight: (next: number): void => {
      now = next;
    },
  };
}

const stops: Array<() => void> = [];

function measure(part: PageTopPart, element: HTMLElement | null): () => void {
  const stop: () => void = measurePageTop(part, element);
  stops.push(stop);

  return stop;
}

afterEach(() => {
  for (const stop of stops.splice(0)) {
    stop();
  }
});

describe("how far down the top of the window is covered", () => {
  test("by the top bar alone, as tall as it is", () => {
    measure(PageTopPart.TopBar, sized(118).element);

    expect(reach()).toBe("118px");
    expect(topBar()).toBe("118px");
  });

  test("further while a slim bar is under it, which itself sits at the top bar's foot", () => {
    measure(PageTopPart.TopBar, sized(118).element);
    const slimBarIsGone: () => void = measure(
      PageTopPart.SlimBar,
      sized(49).element,
    );

    expect(reach()).toBe("167px");
    expect(topBar()).toBe("118px");

    slimBarIsGone();

    expect(reach()).toBe("118px");
    expect(topBar()).toBe("118px");
  });

  test("not at all by a bar that scrolls away with its page", () => {
    measure(PageTopPart.TopBar, null);

    expect(reach()).toBe("0px");
    expect(topBar()).toBe("0px");
  });

  test("by the slim bar alone, on a page with no top bar", () => {
    measure(PageTopPart.SlimBar, sized(49).element);

    expect(reach()).toBe("49px");
    expect(topBar()).toBe("0px");
  });

  test("a page that goes leaves nothing behind", () => {
    const gone: () => void = measure(PageTopPart.TopBar, sized(118).element);
    document.documentElement.style.setProperty("--page-dock-width", "440px");

    gone();

    expect(reach()).toBe("");
    expect(topBar()).toBe("");
    // What else <html> carries is not its own to take.
    expect(published("--page-dock-width")).toBe("440px");
    document.documentElement.style.removeProperty("--page-dock-width");
  });
});

describe("the classes that start from there", () => {
  test("a panel beside the page is the same from either width", () => {
    expect(
      PANEL_BESIDE_PAGE_FROM_LG_CLASS_NAME.replace(/(^| )lg:/g, "$1xl:"),
    ).toBe(PANEL_BESIDE_PAGE_FROM_XL_CLASS_NAME);

    // Below that width it is a part of the page like any other.
    for (const utility of PANEL_BESIDE_PAGE_FROM_LG_CLASS_NAME.split(" ")) {
      expect(utility).toMatch(/^lg:/);
    }
  });

  test("a panel's place and its height, and the place a button goes to, follow what covers the top", () => {
    const placeOrHeight: RegExp = /:(top|max-h)-/;
    const utilities: Array<string> = [
      ...PANEL_BESIDE_PAGE_FROM_LG_CLASS_NAME.split(" ").filter(
        (utility: string): boolean => {
          return placeOrHeight.test(utility);
        },
      ),
      LANDS_UNDER_SLIM_BAR_CLASS_NAME,
    ];

    expect(utilities).toHaveLength(3);

    for (const utility of utilities) {
      expect(utility).toContain(`var(${PAGE_TOP_HEIGHT_VARIABLE},0px)`);
    }
  });
});

describe("a bar that grows or shrinks", () => {
  test("is measured again as the window is resized, where the browser has nothing better", () => {
    const bar: Sized = sized(118);
    const gone: () => void = measure(PageTopPart.TopBar, bar.element);

    bar.setHeight(140);
    window.dispatchEvent(new Event("resize"));
    expect(reach()).toBe("140px");

    gone();
    window.dispatchEvent(new Event("resize"));
    expect(reach()).toBe("");
  });

  describe("where the browser tells of every change", () => {
    const original: unknown = (globalThis as Record<string, unknown>)[
      "ResizeObserver"
    ];
    let tell: (() => void) | null = null;
    let watched: Array<Element> = [];
    let disconnected: number = 0;

    beforeEach(() => {
      tell = null;
      watched = [];
      disconnected = 0;

      class FakeResizeObserver {
        public constructor(callback: () => void) {
          tell = callback;
        }
        public observe(element: Element): void {
          watched.push(element);
        }
        public unobserve(): void {}
        public disconnect(): void {
          disconnected++;
        }
      }

      (globalThis as Record<string, unknown>)["ResizeObserver"] =
        FakeResizeObserver;
    });

    afterEach(() => {
      (globalThis as Record<string, unknown>)["ResizeObserver"] = original;
    });

    test("a banner that comes into the top bar moves everything under it", () => {
      const bar: Sized = sized(118);
      measure(PageTopPart.SlimBar, null);
      const gone: () => void = measure(PageTopPart.TopBar, bar.element);

      expect(watched).toEqual([bar.element]);

      bar.setHeight(166);
      tell!();

      expect(reach()).toBe("166px");
      expect(topBar()).toBe("166px");

      gone();

      expect(disconnected).toBe(1);
    });
  });
});
