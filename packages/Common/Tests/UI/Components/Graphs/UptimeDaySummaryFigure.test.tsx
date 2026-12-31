// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import {
  setDateDisplayLanguage,
  withDateDisplayLanguage,
} from "../../../../Types/DateLanguage";
import { Green, Red } from "../../../../Types/BrandColors";
import UptimeDaySummary from "../../../../UI/Components/Graphs/UptimeDaySummary";

/*
 * A DAY'S UPTIME, AS ITS READER WRITES IT (#22154).
 *
 * The tooltip of a bar and the dialog it opens wrote the figure with a point
 * and a "%" in a box of its own. On a Persian status page that was "99.95"
 * between Persian words, with the sign on the wrong side of it. The figure is
 * one text of the page's language now, its sign smaller than its digits.
 */

const figureIn: (language: string, percent: number) => HTMLElement = (
  language: string,
  percent: number,
): HTMLElement => {
  withDateDisplayLanguage(language, (): void => {
    render(
      <UptimeDaySummary
        uptimePercent={percent}
        hasEvents={true}
        statusDurations={[
          {
            label: "Operational",
            seconds: 86_000,
            color: Green,
            isDowntime: false,
          },
          { label: "Offline", seconds: 400, color: Red, isDowntime: true },
        ]}
      />,
    );
  });

  return screen.getByTestId("uptime-day-figure");
};

// A no-break space reads as a space, and no direction marks.
const spaced: (element: HTMLElement) => string = (
  element: HTMLElement,
): string => {
  return (element.textContent || "")
    .replace(/[\u00a0\u202f]/g, " ")
    .replace(/[\u200e\u200f]/g, "");
};

afterEach(() => {
  cleanup();
  setDateDisplayLanguage("en");
});

describe("a day's uptime figure", () => {
  test.each([
    ["en", 99.95, "99.95%"],
    ["en", 99.5, "99.50%"],
    ["en", 100, "100%"],
    ["en", 0, "0.00%"],
    ["de", 99.95, "99,95 %"],
    ["fr", 99.95, "99,95 %"],
    ["pt", 99.95, "99,95%"],
    ["ja", 99.95, "99.95%"],
    ["ar", 99.95, "99.95%"],
    ["fa", 99.95, "۹۹٫۹۵٪"],
    ["fa", 100, "۱۰۰٪"],
  ] as Array<[string, number, string]>)(
    "%s: %d is written %s",
    (language: string, percent: number, expected: string) => {
      expect(spaced(figureIn(language, percent))).toBe(expected);
    },
  );

  test("the percent sign is part of the figure, and smaller than it", () => {
    for (const [language, sign] of [
      ["en", "%"],
      ["de", "%"],
      ["fa", "٪"],
    ] as Array<[string, string]>) {
      const figure: HTMLElement = figureIn(language, 98.4);
      const signs: Array<HTMLElement> = Array.from(
        figure.querySelectorAll("span"),
      );

      // One sign, in the text it belongs to: no flex box puts it elsewhere.
      expect(signs).toHaveLength(1);
      expect((signs[0]!.textContent || "").trim()).toBe(sign);
      expect(figure.lastChild).toBe(signs[0]);
      expect(signs[0]).toHaveStyle({ fontSize: "11px" });
      expect(figure).toHaveStyle({ fontSize: "14px" });
      cleanup();
    }
  });

  test("the bar and the status rows are drawn as before", () => {
    figureIn("de", 99.5);

    expect(screen.getByText("Operational")).toBeInTheDocument();
    expect(screen.getByText("Offline")).toBeInTheDocument();
  });
});
