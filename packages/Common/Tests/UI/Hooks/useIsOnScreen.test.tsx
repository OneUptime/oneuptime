import useIsOnScreen, { watchOnScreen } from "../../../UI/Hooks/useIsOnScreen";
import "@testing-library/jest-dom";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { FunctionComponent, ReactElement, useState } from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHETHER AN ELEMENT IS ON SCREEN (#12438).
 *
 * A dashboard widget reads on the board's auto-refresh only while its box
 * is on screen. One IntersectionObserver watches every element asked
 * about; until it has said where an element is, and wherever there is no
 * IntersectionObserver, the element counts as on screen.
 */

class FakeIntersectionObserver {
  public static instances: Array<FakeIntersectionObserver> = [];

  public readonly callback: IntersectionObserverCallback;
  public readonly observed: Set<Element> = new Set<Element>();
  public observeCalls: number = 0;
  public isDisconnected: boolean = false;

  public constructor(callback: IntersectionObserverCallback) {
    this.callback = callback;
    FakeIntersectionObserver.instances.push(this);
  }

  public observe(element: Element): void {
    this.observeCalls++;
    this.observed.add(element);
  }

  public unobserve(element: Element): void {
    this.observed.delete(element);
  }

  public disconnect(): void {
    this.observed.clear();
    this.isDisconnected = true;
  }

  public takeRecords(): Array<IntersectionObserverEntry> {
    return [];
  }

  // Where the browser says the elements are now.
  public report(
    places: Array<{ element: Element; isOnScreen: boolean }>,
  ): void {
    act(() => {
      this.callback(
        places.map((place: { element: Element; isOnScreen: boolean }) => {
          return {
            target: place.element,
            isIntersecting: place.isOnScreen,
          } as unknown as IntersectionObserverEntry;
        }),
        this as unknown as IntersectionObserver,
      );
    });
  }
}

function latestObserver(): FakeIntersectionObserver {
  const observer: FakeIntersectionObserver | undefined =
    FakeIntersectionObserver.instances[
      FakeIntersectionObserver.instances.length - 1
    ];

  if (!observer) {
    throw new Error("No IntersectionObserver was made");
  }

  return observer;
}

interface ProbeProps {
  id: string;
  isEnabled?: boolean | undefined;
}

const OnScreenProbe: FunctionComponent<ProbeProps> = (
  props: ProbeProps,
): ReactElement => {
  const [element, setElement] = useState<HTMLDivElement | null>(null);
  const isOnScreen: boolean = useIsOnScreen(element, {
    isEnabled: props.isEnabled,
  });

  return (
    <div
      ref={setElement}
      data-testid={props.id}
      data-on-screen={String(isOnScreen)}
    />
  );
};

function isShownOnScreen(id: string): string | null {
  return screen.getByTestId(id).getAttribute("data-on-screen");
}

const globalScope: Record<string, unknown> = globalThis as unknown as Record<
  string,
  unknown
>;
const ORIGINAL_INTERSECTION_OBSERVER: unknown =
  globalScope["IntersectionObserver"];

beforeEach(() => {
  FakeIntersectionObserver.instances = [];
  globalScope["IntersectionObserver"] = FakeIntersectionObserver;
});

afterEach(() => {
  cleanup();
  globalScope["IntersectionObserver"] = ORIGINAL_INTERSECTION_OBSERVER;
  jest.restoreAllMocks();
});

describe("useIsOnScreen", () => {
  test("on screen until the browser says otherwise, then as it says", () => {
    render(<OnScreenProbe id="widget" />);

    expect(isShownOnScreen("widget")).toBe("true");

    const element: HTMLElement = screen.getByTestId("widget");
    latestObserver().report([{ element, isOnScreen: false }]);
    expect(isShownOnScreen("widget")).toBe("false");

    latestObserver().report([{ element, isOnScreen: true }]);
    expect(isShownOnScreen("widget")).toBe("true");
  });

  test("where there is no IntersectionObserver, every element is on screen", () => {
    delete globalScope["IntersectionObserver"];

    render(<OnScreenProbe id="widget" />);

    expect(isShownOnScreen("widget")).toBe("true");
    expect(FakeIntersectionObserver.instances).toHaveLength(0);
  });

  test("one observer watches every element, and what it says of one changes only that one", () => {
    render(
      <>
        <OnScreenProbe id="top" />
        <OnScreenProbe id="middle" />
        <OnScreenProbe id="bottom" />
      </>,
    );

    expect(FakeIntersectionObserver.instances).toHaveLength(1);
    expect(latestObserver().observed.size).toBe(3);

    latestObserver().report([
      { element: screen.getByTestId("bottom"), isOnScreen: false },
    ]);

    expect(isShownOnScreen("top")).toBe("true");
    expect(isShownOnScreen("middle")).toBe("true");
    expect(isShownOnScreen("bottom")).toBe("false");
  });

  test("an element that leaves the page is no longer watched; the last one to go ends the observer, and the next element gets a new one", () => {
    const { rerender, unmount } = render(
      <>
        <OnScreenProbe key="first" id="first" />
        <OnScreenProbe key="second" id="second" />
      </>,
    );

    const observer: FakeIntersectionObserver = latestObserver();

    rerender(
      <>
        <OnScreenProbe key="first" id="first" />
      </>,
    );
    expect(observer.observed.size).toBe(1);
    expect(observer.isDisconnected).toBe(false);

    unmount();
    expect(observer.observed.size).toBe(0);
    expect(observer.isDisconnected).toBe(true);

    render(<OnScreenProbe id="again" />);
    expect(FakeIntersectionObserver.instances).toHaveLength(2);
    expect(latestObserver()).not.toBe(observer);
    expect(latestObserver().observed.size).toBe(1);
  });

  test("turned off, an element is on screen wherever it is, and is not watched", () => {
    render(<OnScreenProbe id="playlist-widget" isEnabled={false} />);

    expect(isShownOnScreen("playlist-widget")).toBe("true");
    expect(FakeIntersectionObserver.instances).toHaveLength(0);
  });

  test("turned off after the browser said it was away: on screen again, and no longer watched", () => {
    const { rerender } = render(<OnScreenProbe id="widget" />);
    const element: HTMLElement = screen.getByTestId("widget");

    latestObserver().report([{ element, isOnScreen: false }]);
    expect(isShownOnScreen("widget")).toBe("false");

    rerender(<OnScreenProbe id="widget" isEnabled={false} />);

    expect(isShownOnScreen("widget")).toBe("true");
    expect(latestObserver().observed.size).toBe(0);
  });
});

describe("watchOnScreen", () => {
  test("two listeners on one element: watched once, until both stop", () => {
    const element: HTMLDivElement = document.createElement("div");
    const heardByFirst: Array<boolean> = [];
    const heardBySecond: Array<boolean> = [];

    const stopFirst: (() => void) | null = watchOnScreen(
      element,
      (isOnScreen: boolean) => {
        heardByFirst.push(isOnScreen);
      },
    );
    const stopSecond: (() => void) | null = watchOnScreen(
      element,
      (isOnScreen: boolean) => {
        heardBySecond.push(isOnScreen);
      },
    );

    const observer: FakeIntersectionObserver = latestObserver();
    expect(observer.observeCalls).toBe(1);

    observer.report([{ element, isOnScreen: false }]);
    expect(heardByFirst).toStrictEqual([false]);
    expect(heardBySecond).toStrictEqual([false]);

    stopFirst!();
    expect(observer.observed.has(element)).toBe(true);

    observer.report([{ element, isOnScreen: true }]);
    expect(heardByFirst).toStrictEqual([false]);
    expect(heardBySecond).toStrictEqual([false, true]);

    stopSecond!();
    expect(observer.observed.has(element)).toBe(false);
    expect(observer.isDisconnected).toBe(true);

    // Stopping twice changes nothing.
    stopSecond!();
  });

  test("answers null where the browser cannot say", () => {
    delete globalScope["IntersectionObserver"];

    expect(
      watchOnScreen(document.createElement("div"), () => {
        return undefined;
      }),
    ).toBeNull();
  });
});
