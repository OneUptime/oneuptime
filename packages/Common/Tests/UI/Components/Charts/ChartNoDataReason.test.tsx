import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";

/*
 * ResponsiveContainer measures its parent, which is always 0x0 in jsdom, so
 * the chart is given a fixed size. Same shim the other chart suites use.
 */
jest.mock("recharts", () => {
  const actual: Record<string, any> = jest.requireActual("recharts") as Record<
    string,
    any
  >;

  return {
    ...actual,
    ResponsiveContainer: ({ children }: { children: React.ReactElement }) => {
      return React.cloneElement(children, { width: 600, height: 300 });
    },
  };
});

import AreaChartElement from "../../../../UI/Components/Charts/Area/AreaChart";
import BarChartElement from "../../../../UI/Components/Charts/Bar/BarChart";
import {
  CHART_NO_DATA_REASON_TEST_ID,
  ChartNoDataReasonContext,
} from "../../../../UI/Components/Charts/ChartGroup/NoDataMessage";
import LineChartElement from "../../../../UI/Components/Charts/Line/LineChart";
import ChartCurve from "../../../../UI/Components/Charts/Types/ChartCurve";
import SeriesPoint from "../../../../UI/Components/Charts/Types/SeriesPoints";
import {
  XAxis as ChartXAxis,
  XAxisAggregateType,
} from "../../../../UI/Components/Charts/Types/XAxis/XAxis";
import XAxisType from "../../../../UI/Components/Charts/Types/XAxis/XAxisType";
import YAxis, {
  YAxisPrecision,
} from "../../../../UI/Components/Charts/Types/YAxis/YAxis";
import YAxisType from "../../../../UI/Components/Charts/Types/YAxis/YAxisType";

/*
 * A chart with nothing in it says so, and why where that is known (issue
 * #22007): a dashboard's widget gives the reason through a context, so every
 * kind of chart says it without a prop on each chart between.
 */

const REASON: string =
  "There is no metric called http_requsts_total. Did you mean http_requests_total?";

const START: Date = new Date("2026-12-29T00:00:00.000Z");
const END: Date = new Date("2026-12-29T01:00:00.000Z");

const X_AXIS: ChartXAxis = {
  legend: "Time",
  options: {
    type: XAxisType.Time,
    min: START,
    max: END,
    aggregateType: XAxisAggregateType.Average,
  },
};

const Y_AXIS: YAxis = {
  legend: "",
  options: {
    type: YAxisType.Number,
    min: "auto",
    max: "auto",
    precision: YAxisPrecision.TwoDecimals,
    formatter: (value: number): string => {
      return `${value}`;
    },
  },
};

const EMPTY: Array<SeriesPoint> = [{ seriesName: "Requests", data: [] }];

const DRAWN: Array<SeriesPoint> = [
  {
    seriesName: "Requests",
    data: [
      { x: START, y: 1 },
      { x: new Date(START.getTime() + 60 * 1000), y: 2 },
    ],
  },
];

type DrawFunction = (data: Array<SeriesPoint>) => React.ReactElement;

const CHARTS: Array<[string, DrawFunction]> = [
  [
    "line",
    (data: Array<SeriesPoint>): React.ReactElement => {
      return (
        <LineChartElement
          data={data}
          xAxis={X_AXIS}
          yAxis={Y_AXIS}
          curve={ChartCurve.LINEAR}
          heightInPx={300}
          sync={false}
          syncid="no-data-reason"
        />
      );
    },
  ],
  [
    "area",
    (data: Array<SeriesPoint>): React.ReactElement => {
      return (
        <AreaChartElement
          data={data}
          xAxis={X_AXIS}
          yAxis={Y_AXIS}
          curve={ChartCurve.LINEAR}
          heightInPx={300}
          sync={false}
          syncid="no-data-reason"
        />
      );
    },
  ],
  [
    "bar",
    (data: Array<SeriesPoint>): React.ReactElement => {
      return (
        <BarChartElement
          data={data}
          xAxis={X_AXIS}
          yAxis={Y_AXIS}
          heightInPx={300}
          sync={false}
          syncid="no-data-reason"
        />
      );
    },
  ],
];

afterEach(() => {
  cleanup();
});

describe.each(CHARTS)(
  "a %s chart with no data",
  (_kind: string, draw: DrawFunction) => {
    test("says why, where that is known", () => {
      render(
        <ChartNoDataReasonContext.Provider value={REASON}>
          {draw(EMPTY)}
        </ChartNoDataReasonContext.Provider>,
      );

      expect(screen.getByText("No data available")).toBeInTheDocument();
      expect(
        screen.getByTestId(CHART_NO_DATA_REASON_TEST_ID),
      ).toHaveTextContent(REASON);
    });

    test("says only that there is none where it is not", () => {
      render(draw(EMPTY));

      expect(screen.getByText("No data available")).toBeInTheDocument();
      expect(screen.queryByTestId(CHART_NO_DATA_REASON_TEST_ID)).toBeNull();
    });

    test("says neither once it draws something", () => {
      render(
        <ChartNoDataReasonContext.Provider value={REASON}>
          {draw(DRAWN)}
        </ChartNoDataReasonContext.Provider>,
      );

      expect(screen.queryByText("No data available")).toBeNull();
      expect(screen.queryByTestId(CHART_NO_DATA_REASON_TEST_ID)).toBeNull();
    });
  },
);
