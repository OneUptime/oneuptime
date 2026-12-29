import DayBars, {
  DAY_BAR_CLASS_NAME,
  DayBarsColumn,
  getDayBarStyle,
} from "../../../../UI/Components/Graphs/DayBars";
import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import fs from "fs";
import path from "path";
import React, { ReactElement } from "react";

/*
 * What DayBars hands to its stylesheet: how many bars, how large a pixel of
 * the screen is, and which bar each one is (#14992). Where that puts the bars
 * is for a real browser to say: E2E/StatusPageTheme/StatusPageDayBars.spec.ts.
 */

const originalRatio: number = window.devicePixelRatio;

const setRatio: (ratio: number) => void = (ratio: number): void => {
  Object.defineProperty(window, "devicePixelRatio", {
    configurable: true,
    writable: true,
    value: ratio,
  });
};

const variable: (element: HTMLElement, name: string) => string = (
  element: HTMLElement,
  name: string,
): string => {
  return element.style.getPropertyValue(`--day-${name}`);
};

afterEach(() => {
  cleanup();
  setRatio(originalRatio);
});

describe("DayBars", () => {
  test("tells its stylesheet the bars, and a pixel of the screen, from the first render", () => {
    setRatio(1.25);

    render(
      <DayBars
        barCount={3}
        className="flex gap-[1px]"
        role="group"
        data-testid="strip"
      >
        {[0, 1, 2].map((index: number): ReactElement => {
          return (
            <span
              key={index}
              data-testid="bar"
              className={DAY_BAR_CLASS_NAME}
              style={getDayBarStyle(index)}
            />
          );
        })}
      </DayBars>,
    );

    const strip: HTMLElement = screen.getByTestId("strip");

    expect(strip).toHaveClass("day-bars", "flex", "gap-[1px]");
    expect(strip).toHaveAttribute("role", "group");
    expect(variable(strip, "bars-count")).toBe("3");
    expect(variable(strip, "bars-pixel")).toBe("0.8px");

    const bars: Array<HTMLElement> = screen.getAllByTestId("bar");

    expect(
      bars.map((bar: HTMLElement): string => {
        return variable(bar, "bar-index");
      }),
    ).toEqual(["0", "1", "2"]);

    // DayBars.css lays out the strip's own children.
    for (const bar of bars) {
      expect(bar.parentElement).toBe(strip);
    }
  });

  test("takes the new screen's pixel when the page is zoomed", () => {
    setRatio(1);
    render(<DayBars barCount={90} data-testid="strip" />);

    setRatio(2);
    act(() => {
      window.dispatchEvent(new Event("resize"));
    });

    expect(variable(screen.getByTestId("strip"), "bars-pixel")).toBe("0.5px");
  });

  test("runs left to right in every language", () => {
    render(
      <div dir="rtl">
        <DayBars barCount={90} data-testid="strip" />
      </div>,
    );

    expect(screen.getByTestId("strip")).toHaveAttribute("dir", "ltr");
  });

  test("leaves the gap to the stylesheet unless it is given one", () => {
    render(
      <>
        <DayBars barCount={90} data-testid="usual" />
        <DayBars barCount={30} gapInPx={3} data-testid="wide" />
      </>,
    );

    expect(variable(screen.getByTestId("usual"), "bars-gap-asked")).toBe("");
    expect(variable(screen.getByTestId("wide"), "bars-gap-asked")).toBe("3px");
  });
});

describe("DayBarsColumn", () => {
  test("is measured as the strips in it are, and keeps the page's direction", () => {
    setRatio(2);

    render(
      <DayBarsColumn
        barCount={91}
        gapInPx={2}
        className="space-y-4"
        data-testid="column"
      >
        <DayBars barCount={91} gapInPx={2} data-testid="strip" />
      </DayBarsColumn>,
    );

    const column: HTMLElement = screen.getByTestId("column");
    const strip: HTMLElement = screen.getByTestId("strip");

    expect(column).toHaveClass("day-bars-column", "space-y-4");
    expect(column).not.toHaveClass("day-bars");
    expect(column).not.toHaveAttribute("dir");

    for (const name of ["bars-count", "bars-pixel", "bars-gap-asked"]) {
      expect(variable(column, name)).toBe(variable(strip, name));
    }
  });

  test("divides by one bar, never by none, on a page without a strip", () => {
    render(<DayBarsColumn barCount={0} data-testid="column" />);

    expect(variable(screen.getByTestId("column"), "bars-count")).toBe("1");
  });
});

/*
 * The names this file and DayBars.css share, which nothing else checks: a
 * misspelt custom property is no error in a browser, only a strip laid out
 * without it.
 */
describe("DayBars.css", () => {
  const css: string = fs.readFileSync(
    path.join(__dirname, "../../../../UI/Components/Graphs/DayBars.css"),
    "utf8",
  );
  const USED: RegExp = /var\((--day-[a-z-]+)\)/g;
  const DEFINED: RegExp = /^\s*(--day-[a-z-]+):/gm;

  const namesOf: (pattern: RegExp) => Set<string> = (
    pattern: RegExp,
  ): Set<string> => {
    return new Set(
      Array.from(css.matchAll(pattern)).map((match: RegExpMatchArray) => {
        return match[1]!;
      }),
    );
  };

  test("uses only what it defines, or what DayBars hands it", () => {
    render(<DayBars barCount={1} data-testid="strip" />);

    const handed: Array<string> = [
      ...Array.from(screen.getByTestId("strip").style),
      ...Object.keys(getDayBarStyle(0)),
    ];
    const known: Set<string> = new Set([...namesOf(DEFINED), ...handed]);

    expect(namesOf(USED).size).toBeGreaterThan(0);
    expect(
      Array.from(namesOf(USED)).filter((name: string): boolean => {
        return !known.has(name);
      }),
    ).toEqual([]);

    // And nothing DayBars hands it goes unread.
    expect(
      handed.filter((name: string): boolean => {
        return !namesOf(USED).has(name);
      }),
    ).toEqual([]);
  });

  test("lays out the classes DayBars gives its boxes and bars", () => {
    for (const className of [
      "day-bars",
      "day-bars-column",
      DAY_BAR_CLASS_NAME,
    ]) {
      expect(css).toContain(`.${className} {`);
    }
  });

  test("needs round() of a percentage for all of it, and leaves other browsers their row", () => {
    const COMMENT: RegExp = /\/\*[\s\S]*?\*\//g;
    const DECLARED: RegExp = /^\s*([a-z-]+):/gm;
    const support: string = "@supports (width: round(down, 100%, 1px))";

    expect(css).toContain(support);

    const outside: string = css
      .slice(0, css.indexOf(support))
      .replace(COMMENT, "");

    expect(
      Array.from(outside.matchAll(DECLARED)).map((match: RegExpMatchArray) => {
        return match[1];
      }),
    ).toEqual(["--day-bars-gap-asked", "--day-bars-gap-asked"]);
  });
});
