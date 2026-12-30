import "@testing-library/jest-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import * as React from "react";
import ValueWidgetView, {
  TREND_TEST_ID,
  VALUE_WIDGET_NUMBER_TEST_ID,
  VALUE_WIDGET_TEST_ID,
  ValueWidgetState,
  ValueWidgetViewProps,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Dashboard/Components/ValueWidgetView";
import { DashboardValueMappingMatch } from "../../../Types/Dashboard/DashboardValueMapping";
import {
  getMeanOfValues,
  getValueWidgetTrend,
  ValueWidgetPoint,
  ValueWidgetTrend,
} from "../../../Utils/Dashboard/ValueWidgetSeries";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * A Value widget one row high - the size every template's numbers are - on
 * the board's shortest row. Rows are 70px on every board 500 to 950px wide
 * (a laptop beside the side menu, a tablet) and on a phone, where the
 * widgets are one under another, each the board's width
 * (Common/Utils/Dashboard/DashboardBoardLayout). The widget gave its title
 * up there by half a pixel, so the numbers were bare; and a title is words
 * someone wrote, which reads its own way on a page of the other direction.
 */

const HOUR_MS: number = 60 * 60 * 1000;
const WEEK_START_MS: number = Date.UTC(2026, 9, 15, 10, 0, 0);

// The board's shortest row, and a 3x1 tile's width beside the side menu at 1280.
const SHORTEST_ROW_IN_PX: number = 70;
const THREE_BY_ONE_AT_1280_IN_PX: number = 199;

// A phone's stacked board, in production: 390 less the page's and the board's insets.
const PHONE_BOARD_WIDTH_IN_PX: number = 332;

const PERSIAN_TITLE: string = "درخواست‌های فعال";

function risingWeek(): Array<ValueWidgetPoint> {
  return Array.from({ length: 168 }, (_unused: unknown, hour: number) => {
    return {
      timestamp: new Date(WEEK_START_MS + hour * HOUR_MS),
      value: hour < 84 ? 40 : 44,
    };
  });
}

function trendOf(points: Array<ValueWidgetPoint>): ValueWidgetTrend {
  return getValueWidgetTrend({
    points: points,
    reduce: getMeanOfValues,
    windowStart: new Date(WEEK_START_MS),
    windowEnd: new Date(WEEK_START_MS + 168 * HOUR_MS),
    bucketWidthMs: HOUR_MS,
  })!;
}

function viewProps(data: {
  title: string;
  widthInPx: number;
}): ValueWidgetViewProps {
  const points: Array<ValueWidgetPoint> = risingWeek();

  return {
    widthInPx: data.widthInPx,
    heightInPx: SHORTEST_ROW_IN_PX,
    isEditMode: false,
    isLoading: false,
    hasEverLoaded: true,
    error: null,
    value: 44,
    points: points,
    trend: trendOf(points),
    noDataMessage: "No data for the selected time range",
    isConfigured: true,
    setupTitle: "Value Widget",
    setupMessage: "Click to configure a metric",
    title: data.title,
    rawUnit: "",
    metricName: "http.server.active_requests",
    hideUnit: false,
    warningThreshold: undefined,
    criticalThreshold: undefined,
    trendDirection: undefined,
  };
}

afterEach(() => {
  cleanup();
});

describe("a Value widget one row high, on the board's 70px row", () => {
  test("keeps its title over its number in a 1280 window's 3x1 tile", () => {
    render(
      <ValueWidgetView
        {...viewProps({
          title: "Active Requests",
          widthInPx: THREE_BY_ONE_AT_1280_IN_PX,
        })}
      />,
    );

    expect(screen.getByText("Active Requests")).toBeVisible();
    expect(screen.getByText("44")).toBeVisible();
  });

  test("on a phone, as wide as the board, its title and its trend share the line above the number", () => {
    render(
      <ValueWidgetView
        {...viewProps({
          title: "Active Requests",
          widthInPx: PHONE_BOARD_WIDTH_IN_PX,
        })}
      />,
    );

    const title: HTMLElement = screen.getByText("Active Requests");
    const trend: HTMLElement = screen.getByTestId(TREND_TEST_ID);

    // One header line holds both.
    expect(title.parentElement).toBe(trend.parentElement);
  });

  test("an English title reads left to right, cut at its own end, whole under the pointer", () => {
    render(
      <ValueWidgetView
        {...viewProps({
          title: "Active Requests",
          widthInPx: THREE_BY_ONE_AT_1280_IN_PX,
        })}
      />,
    );

    const title: HTMLElement = screen.getByText("Active Requests");

    expect(title.tagName).toBe("BDI");
    expect(title).toHaveAttribute("dir", "ltr");
    expect(title).toHaveAttribute("title", "Active Requests");
    expect(title.className.split(" ")).toContain("truncate");
  });

  test("a Persian title reads right to left, on any page", () => {
    render(
      <ValueWidgetView
        {...viewProps({
          title: PERSIAN_TITLE,
          widthInPx: THREE_BY_ONE_AT_1280_IN_PX,
        })}
      />,
    );

    expect(screen.getByText(PERSIAN_TITLE)).toHaveAttribute("dir", "rtl");
  });
});

/*
 * One column of a laptop's board is 59 pixels wide: the smallest a number
 * can be made (issue #22008). A tile with a number to show shows it; one
 * without said "No d...", or "Clic...", the start of a sentence cut at its
 * first word. A sign says it there, and the pointer the rest.
 */
describe("a Value widget one cell large, with no number to show", () => {
  const ONE_COLUMN_AT_1280_IN_PX: number = 59;
  const NO_DATA: string = "No data for the selected time range";

  function tile(
    overrides: Partial<ValueWidgetViewProps>,
    widthInPx: number = ONE_COLUMN_AT_1280_IN_PX,
  ): HTMLElement {
    render(
      <ValueWidgetView
        {...viewProps({ title: "Active Requests", widthInPx })}
        {...overrides}
      />,
    );

    return screen.getByTestId(VALUE_WIDGET_TEST_ID);
  }

  // What is drawn, without what only a screen reader reads out.
  function drawnText(element: HTMLElement): string {
    const drawn: HTMLElement = element.cloneNode(true) as HTMLElement;

    drawn.querySelectorAll(".sr-only").forEach((hidden: Element): void => {
      hidden.remove();
    });

    return (drawn.textContent || "").trim();
  }

  test("with one, it says it", () => {
    expect(drawnText(tile({}))).toContain("44");
  });

  test("no data: the dash every tile has for a figure it does not have", () => {
    const empty: HTMLElement = tile({ value: null, points: [], trend: null });

    expect(empty).toHaveAttribute("data-state", ValueWidgetState.NoData);
    expect(drawnText(empty)).toBe("—");
    // What it is, and why it is empty: under the pointer and read out.
    expect(empty).toHaveAttribute("title", `Active Requests\n${NO_DATA}`);
    expect(empty).toHaveTextContent(NO_DATA);
  });

  test("not set up, or with an error: the widget's icon, and no word cut short", () => {
    const setup: HTMLElement = tile({ isConfigured: false });

    expect(setup).toHaveAttribute("data-state", ValueWidgetState.Setup);
    expect(drawnText(setup)).toBe("");
    expect(setup.querySelector("svg")).not.toBeNull();
    expect(setup.getAttribute("title")).toContain("Click to configure");
    cleanup();

    const error: HTMLElement = tile({ error: "The metric was not found." });

    expect(error).toHaveAttribute("data-state", ValueWidgetState.Error);
    expect(drawnText(error)).toBe("");
    expect(error.querySelector("svg")).not.toBeNull();
    expect(error.getAttribute("title")).toContain("The metric was not found.");
  });

  test("a wider tile says each in words, as it did", () => {
    for (const overrides of [
      { value: null, points: [], trend: null },
      { isConfigured: false },
      { error: "The metric was not found." },
    ]) {
      expect(
        drawnText(tile(overrides, THREE_BY_ONE_AT_1280_IN_PX)).length,
      ).toBeGreaterThan(5);
      cleanup();
    }
  });

  /*
   * Its number is whole there in a smaller window too, 1024 pixels wide,
   * where a column is 38 (issue #22194). "12.35K" cut to "12.3..." read as
   * twelve: a number with no room for all its figures is written with fewer,
   * and is whole under the pointer.
   */
  describe("with a number too long for it", () => {
    const ONE_COLUMN_AT_1024_IN_PX: number = 38.33;

    // What the number's line says, and says under the pointer.
    function numberOf(
      overrides: Partial<ValueWidgetViewProps>,
      widthInPx: number,
    ): { drawn: string; whole: string | null; element: HTMLElement } {
      tile({ points: [], trend: null, ...overrides }, widthInPx);

      const element: HTMLElement = screen.getByTestId(
        VALUE_WIDGET_NUMBER_TEST_ID,
      );
      const said: {
        drawn: string;
        whole: string | null;
        element: HTMLElement;
      } = {
        drawn: element.textContent || "",
        whole: element.getAttribute("title"),
        element,
      };

      cleanup();

      return said;
    }

    test.each([
      // [the value, its unit, one column at 1024, whole on a wider tile]
      [54.93, "", "54.9", "54.9"],
      [99.95, "%", "99.95", "99.95%"],
      [100, "%", "100", "100.00%"],
      [12345.6, "", "12.3K", "12.35K"],
      [123456, "", "123K", "123.46K"],
      [-12345.6, "", "-12K", "-12.35K"],
      [1234567, "", "1.2M", "1.23M"],
      [0.00123, "", "0.001", "0.0012"],
      [0, "", "0", "0"],
    ] as Array<[number, string, string, string]>)(
      "%d%s says %s in a 1024 window's column, and %s under the pointer",
      (value: number, unit: string, short: string, whole: string) => {
        expect(
          numberOf({ value, rawUnit: unit }, ONE_COLUMN_AT_1024_IN_PX),
        ).toMatchObject({ drawn: short, whole });
        expect(
          numberOf({ value, rawUnit: unit }, THREE_BY_ONE_AT_1280_IN_PX),
        ).toMatchObject({ drawn: whole, whole });
      },
    );

    test("it is drawn as wide as its size says, which is what it is sized by", () => {
      expect(
        numberOf({ value: 12345.6 }, ONE_COLUMN_AT_1024_IN_PX).element.style
          .textRendering,
      ).toBe("geometricPrecision");
    });

    test("words in its place are the words, whole under the pointer as before", () => {
      expect(
        numberOf(
          {
            value: 0,
            valueMappings: {
              mappings: [
                {
                  match: DashboardValueMappingMatch.Value,
                  value: "0",
                  text: "DOWN",
                },
              ],
            },
          },
          ONE_COLUMN_AT_1024_IN_PX,
        ),
      ).toMatchObject({ drawn: "DOWN", whole: "DOWN\n0" });
    });
  });

  test("after a zoom into a stretch with no data, a double-click on it still goes back", () => {
    const onTimeRangeReset: MockFunction = getJestMockFunction();
    const empty: HTMLElement = tile({
      value: null,
      points: [],
      trend: null,
      onTimeRangeReset,
    });

    fireEvent.doubleClick(empty);
    expect(onTimeRangeReset).toHaveBeenCalledTimes(1);
  });
});
