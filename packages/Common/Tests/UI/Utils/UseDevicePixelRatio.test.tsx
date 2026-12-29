import useDevicePixelRatio, {
  getDevicePixelRatio,
} from "../../../UI/Utils/UseDevicePixelRatio";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * How many of the screen's pixels a CSS pixel covers, which a strip of day
 * bars is laid out by (#14992): right in the first render, and again when the
 * reader zooms or moves the window to another screen.
 */

interface FakeQuery {
  query: string;
  listeners: Set<() => void>;
}

const originalRatio: number = window.devicePixelRatio;
const originalMatchMedia: typeof window.matchMedia = window.matchMedia;

// Every query asked of the window, each with whoever still listens to it.
let queries: Array<FakeQuery> = [];

const setRatio: (ratio: number | undefined) => void = (
  ratio: number | undefined,
): void => {
  Object.defineProperty(window, "devicePixelRatio", {
    configurable: true,
    writable: true,
    value: ratio,
  });
};

const watchedQueries: () => Array<string> = (): Array<string> => {
  return queries
    .filter((entry: FakeQuery): boolean => {
      return entry.listeners.size > 0;
    })
    .map((entry: FakeQuery): string => {
      return entry.query;
    });
};

// The window is on another screen now: the query for the last one tells.
const moveToScreen: (ratio: number) => void = (ratio: number): void => {
  setRatio(ratio);

  act(() => {
    for (const entry of [...queries]) {
      for (const listener of [...entry.listeners]) {
        listener();
      }
    }
  });
};

const zoomTo: (ratio: number) => void = (ratio: number): void => {
  setRatio(ratio);

  act(() => {
    window.dispatchEvent(new Event("resize"));
  });
};

let renders: number = 0;

const Reader: FunctionComponent<{ id: string }> = (props: {
  id: string;
}): ReactElement => {
  renders++;

  return <span data-testid={props.id}>{useDevicePixelRatio()}</span>;
};

beforeEach(() => {
  queries = [];
  renders = 0;
  setRatio(1);

  window.matchMedia = ((query: string): MediaQueryList => {
    const entry: FakeQuery = { query: query, listeners: new Set() };

    queries.push(entry);

    return {
      addEventListener: (_type: string, listener: () => void): void => {
        entry.listeners.add(listener);
      },
      removeEventListener: (_type: string, listener: () => void): void => {
        entry.listeners.delete(listener);
      },
    } as unknown as MediaQueryList;
  }) as typeof window.matchMedia;
});

afterEach(() => {
  cleanup();
  setRatio(originalRatio);
  window.matchMedia = originalMatchMedia;
  jest.restoreAllMocks();
});

describe("useDevicePixelRatio", () => {
  test("knows the screen in the first render, with no second one to correct it", () => {
    setRatio(1.25);
    render(<Reader id="ratio" />);

    expect(screen.getByTestId("ratio")).toHaveTextContent("1.25");
    expect(renders).toBe(1);
  });

  test("follows the reader's zoom, which resizes the window", () => {
    render(<Reader id="ratio" />);

    zoomTo(1.5);

    expect(screen.getByTestId("ratio")).toHaveTextContent("1.5");
  });

  test("draws nothing again for a window resized on the same screen", () => {
    render(<Reader id="ratio" />);

    zoomTo(1);
    zoomTo(1);

    expect(renders).toBe(1);
  });

  test("follows the window from screen to screen, each time", () => {
    render(<Reader id="ratio" />);
    expect(watchedQueries()).toEqual(["(resolution: 1dppx)"]);

    moveToScreen(2);

    expect(screen.getByTestId("ratio")).toHaveTextContent("2");
    expect(watchedQueries()).toEqual(["(resolution: 2dppx)"]);

    moveToScreen(1);

    expect(screen.getByTestId("ratio")).toHaveTextContent("1");
    expect(watchedQueries()).toEqual(["(resolution: 1dppx)"]);
  });

  test("watches the window once, however many strips are on the page, and not at all after the last", () => {
    const added: ReturnType<typeof jest.spyOn> = jest.spyOn(
      window,
      "addEventListener",
    );
    const removed: ReturnType<typeof jest.spyOn> = jest.spyOn(
      window,
      "removeEventListener",
    );
    const resizeCallsOf: (spy: ReturnType<typeof jest.spyOn>) => number = (
      spy: ReturnType<typeof jest.spyOn>,
    ): number => {
      return spy.mock.calls.filter((call: Array<unknown>): boolean => {
        return call[0] === "resize";
      }).length;
    };

    const first: ReturnType<typeof render> = render(<Reader id="first" />);
    const second: ReturnType<typeof render> = render(<Reader id="second" />);

    expect(resizeCallsOf(added)).toBe(1);
    expect(watchedQueries()).toHaveLength(1);

    moveToScreen(3);

    expect(screen.getByTestId("first")).toHaveTextContent("3");
    expect(screen.getByTestId("second")).toHaveTextContent("3");

    first.unmount();

    expect(resizeCallsOf(removed)).toBe(0);
    expect(watchedQueries()).toHaveLength(1);

    second.unmount();

    expect(resizeCallsOf(removed)).toBe(1);
    expect(watchedQueries()).toEqual([]);
  });

  test("works by the resize alone where there are no media queries", () => {
    (window as { matchMedia: unknown }).matchMedia = undefined;

    render(<Reader id="ratio" />);
    zoomTo(2);

    expect(screen.getByTestId("ratio")).toHaveTextContent("2");
  });
});

describe("getDevicePixelRatio", () => {
  test.each([undefined, 0, NaN])(
    "is 1 for a window that says %p",
    (ratio: number | undefined) => {
      setRatio(ratio);

      expect(getDevicePixelRatio()).toBe(1);
    },
  );
});
