import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { act, cleanup, render } from "@testing-library/react";
import * as React from "react";
import { setDateDisplayLanguage } from "../../../../Types/DateLanguage";
import ValueFormatter from "../../../../Utils/ValueFormatter";
import {
  ValueAxisFormatter,
  ValueAxisPrecision,
} from "../../../../UI/Components/Charts/Types/YAxis/YAxis";
import { ChartSecondYAxis } from "../../../../UI/Components/Charts/ChartLibrary/Utils/SecondYAxis";
import {
  Y_AXIS_WIDTH_IN_PX,
  getYAxisWidthForLabelsInPx,
} from "../../../../UI/Components/Charts/Utils/YAxisWidth";
import { getNiceTickValues } from "recharts";

/*
 * ISSUES #10079, #10117 AND #10118, DRAWN: THE TICKS A VALUE AXIS DRAWS READ
 * APART, EVENLY, IN ROUND STEPS OF THEIR UNIT.
 *
 * The line, area and bar charts, drawn by recharts at a size: a series that
 * moves over a range small beside its values (a filesystem at 17.2 GB, give
 * or take a few megabytes) wrote "17.2 GB" on every tick of its axis, and an
 * axis whose ticks read apart stepped by recharts' uneven steps. Now every
 * axis, on either side of the chart, steps in round steps of its unit, with
 * the fewest figures; a duration axis in natural units of time. The tooltip
 * writes a narrow axis's series to its ticks' figures, a wide one's as it
 * always did, and the axis is as wide as its widest tick, never narrower
 * than its host measured.
 */

// The chart's root, as recharts is handed it: its clicks, for a bucket's.
const chartRootProps: { current: Record<string, unknown> } = { current: {} };

// How tall recharts lays each chart out: a card's short chart sets it lower.
const chartBox: { height: number } = { height: 320 };

jest.mock("recharts", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "recharts",
  ) as Record<string, unknown>;
  const react: typeof React = jest.requireActual("react") as typeof React;
  const RealLineChart: React.ComponentType<Record<string, unknown>> = actual[
    "LineChart"
  ] as React.ComponentType<Record<string, unknown>>;

  return {
    ...actual,
    ResponsiveContainer: ({
      children,
    }: {
      children: React.ReactElement;
    }): React.ReactElement => {
      return react.cloneElement(children, {
        width: 640,
        height: chartBox.height,
      } as Record<string, unknown>);
    },
    LineChart: (props: Record<string, unknown>): React.ReactElement => {
      chartRootProps.current = props;
      return react.createElement(RealLineChart, props);
    },
  };
});

import { LineChart } from "../../../../UI/Components/Charts/ChartLibrary/LineChart/LineChart";
import { AreaChart } from "../../../../UI/Components/Charts/ChartLibrary/AreaChart/AreaChart";
import { BarChart } from "../../../../UI/Components/Charts/ChartLibrary/BarChart/BarChart";
import {
  CHART_DATA_POINT_DATE_KEY,
  CHART_DATA_POINT_X_AXIS_KEY,
} from "../../../../UI/Components/Charts/ChartLibrary/Types/ChartDataPoint";

const NBSP: string = "\u00A0";

afterEach(() => {
  cleanup();
  chartBox.height = 320;
  setDateDisplayLanguage("en");
});

function unitFormatter(unit: string, language?: string): ValueAxisFormatter {
  return (value: number, precision?: ValueAxisPrecision): string => {
    return ValueFormatter.formatValue(value, unit, {
      language: language,
      step: precision?.step,
    });
  };
}

// Rows a minute apart, each holding the values of `series` at its time.
function rowsOf(
  series: Record<string, Array<number>>,
): Array<Record<string, number | string>> {
  const length: number = Math.max(
    ...Object.values(series).map((values: Array<number>): number => {
      return values.length;
    }),
  );
  const rows: Array<Record<string, number | string>> = [];

  for (let index: number = 0; index < length; index++) {
    const time: Date = new Date(Date.UTC(2026, 10, 19, 10, index));
    const row: Record<string, number | string> = {
      [CHART_DATA_POINT_X_AXIS_KEY]: `10:${String(index).padStart(2, "0")}`,
      [CHART_DATA_POINT_DATE_KEY]: time.getTime(),
    };

    for (const [name, values] of Object.entries(series)) {
      if (values[index] !== undefined) {
        row[name] = values[index] as number;
      }
    }

    rows.push(row);
  }

  return rows;
}

// A filesystem at 17.2 GB, give or take a few megabytes.
const FILESYSTEM: Array<number> = [
  17.2013e9, 17.2021e9, 17.2034e9, 17.2047e9, 17.2039e9, 17.2026e9,
];
// A CPU on a host that is busy and stays busy: its own two decimals read apart.
const CPU_PERCENT: Array<number> = [91.2, 91.3, 91.25, 91.31, 91.28, 91.22];
// One that holds still: its two decimals would read "91.25%" on every tick.
const STILL_CPU_PERCENT: Array<number> = [
  91.251, 91.2525, 91.254, 91.2515, 91.253, 91.252,
];
// A CPU's load, from 12% to 64%: an axis that reads apart already.
const WIDE_PERCENT: Array<number> = [12, 30, 64, 41, 22, 50];

// The value axes drawn, left first: what each one's ticks say.
function valueAxesIn(container: HTMLElement): Array<Array<string>> {
  return Array.from(container.querySelectorAll(".recharts-yAxis-tick-labels"))
    .map((axis: Element): { x: number; ticks: Array<string> } => {
      const ticks: Array<Element> = Array.from(
        axis.querySelectorAll(".recharts-cartesian-axis-tick-value"),
      );

      return {
        x: Math.min(
          ...ticks.map((tick: Element): number => {
            return Number(tick.getAttribute("x") || 0);
          }),
        ),
        ticks: ticks.map((tick: Element): string => {
          return (tick.textContent || "").trim();
        }),
      };
    })
    .sort(
      (
        a: { x: number; ticks: Array<string> },
        b: { x: number; ticks: Array<string> },
      ): number => {
        return a.x - b.x;
      },
    )
    .map((axis: { x: number; ticks: Array<string> }): Array<string> => {
      return axis.ticks;
    });
}

// Where the plot starts and ends: its horizontal grid line.
function plotEdges(container: HTMLElement): { left: number; right: number } {
  const line: Element | null = container.querySelector(
    ".recharts-cartesian-grid-horizontal line",
  );

  return {
    left: Number(line?.getAttribute("x1") || 0),
    right: Number(line?.getAttribute("x2") || 0),
  };
}

function expectApart(ticks: Array<string>): void {
  expect(ticks.length).toBeGreaterThanOrEqual(3);
  for (let index: number = 1; index < ticks.length; index++) {
    expect(ticks[index]).not.toBe(ticks[index - 1]);
  }
}

describe("a single axis over a narrow range", () => {
  test("the line chart: its ticks read apart, to the figures their step needs", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({ used: FILESYSTEM })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["used"]}
        valueFormatter={unitFormatter("By")}
        autoMinValue={true}
        showLegend={false}
      />,
    );

    const [ticks] = valueAxesIn(container);

    expect(ticks).toEqual([
      `17.201${NBSP}GB`,
      `17.202${NBSP}GB`,
      `17.203${NBSP}GB`,
      `17.204${NBSP}GB`,
      `17.205${NBSP}GB`,
    ]);
  });

  test("the area chart", () => {
    const { container } = render(
      <AreaChart
        data={rowsOf({ used: FILESYSTEM })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["used"]}
        valueFormatter={unitFormatter("By")}
        autoMinValue={true}
        showLegend={false}
      />,
    );

    expectApart(valueAxesIn(container)[0]!);
    expect(valueAxesIn(container)[0]).toContain(`17.203${NBSP}GB`);
  });

  test("the bar chart, a percent near zero from its zero", () => {
    const { container } = render(
      <BarChart
        data={rowsOf({ errors: [0.0011, 0.0024, 0.0017] })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["errors"]}
        valueFormatter={unitFormatter("%")}
        showLegend={false}
      />,
    );

    const [ticks] = valueAxesIn(container);

    expectApart(ticks!);
    // Ticks half a thousandth of a percent apart, from the bars' zero, to just past the top bar.
    expect(ticks).toEqual([
      "0.0000%",
      "0.0005%",
      "0.0010%",
      "0.0015%",
      "0.0020%",
      "0.0025%",
    ]);
  });

  test("stacked bars: the axis reaches the stacks' sums, and reads apart", () => {
    const { container } = render(
      <BarChart
        data={rowsOf({
          a: [0.0011, 0.0012, 0.0013],
          b: [0.0009, 0.0011, 0.001],
        })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["a", "b"]}
        type="stacked"
        valueFormatter={unitFormatter("%")}
        showLegend={false}
      />,
    );

    const [ticks] = valueAxesIn(container);

    expectApart(ticks!);
    const top: number = Number(ticks![ticks!.length - 1]!.replace("%", ""));
    expect(top).toBeGreaterThanOrEqual(0.0023);
  });

  test.each([
    ["de", "17,201", "17,205"],
    ["fa", "۱۷٫۲۰۱", "۱۷٫۲۰۵"],
  ])(
    "%s: in the reader's digits",
    (language: string, first: string, last: string) => {
      const { container } = render(
        <LineChart
          data={rowsOf({ used: FILESYSTEM })}
          index={CHART_DATA_POINT_X_AXIS_KEY}
          categories={["used"]}
          valueFormatter={unitFormatter("By", language)}
          autoMinValue={true}
          showLegend={false}
        />,
      );

      const [ticks] = valueAxesIn(container);

      expectApart(ticks!);
      expect(ticks![0]).toContain(first);
      expect(ticks![ticks!.length - 1]).toContain(last);
    },
  );

  test("bars drawn to a hundred percent: the page's digits and percent sign (#22160)", () => {
    const sharesIn: (language: string) => Array<string> | undefined = (
      language: string,
    ): Array<string> | undefined => {
      setDateDisplayLanguage(language);

      const { container, unmount } = render(
        <BarChart
          data={rowsOf({ ok: [3, 1, 2], failed: [1, 3, 2] })}
          index={CHART_DATA_POINT_X_AXIS_KEY}
          categories={["ok", "failed"]}
          type="percent"
          showLegend={false}
        />,
      );
      const [ticks] = valueAxesIn(container);

      unmount();

      return ticks;
    };

    expect(sharesIn("en")).toEqual(["0%", "25%", "50%", "75%", "100%"]);
    expect(sharesIn("de")).toEqual([
      `0${NBSP}%`,
      `25${NBSP}%`,
      `50${NBSP}%`,
      `75${NBSP}%`,
      `100${NBSP}%`,
    ]);
    expect(sharesIn("fa")).toEqual(["۰٪", "۲۵٪", "۵۰٪", "۷۵٪", "۱۰۰٪"]);
  });

  test("the axis is as wide as its widest tick: the plot starts after it", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({ used: FILESYSTEM })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["used"]}
        valueFormatter={unitFormatter("By")}
        autoMinValue={true}
        showLegend={false}
        yAxisWidth={Y_AXIS_WIDTH_IN_PX}
      />,
    );

    const [ticks] = valueAxesIn(container);
    const widest: number = getYAxisWidthForLabelsInPx({ labels: ticks! });

    expect(widest).toBeGreaterThan(Y_AXIS_WIDTH_IN_PX);
    expect(plotEdges(container).left).toBeGreaterThanOrEqual(widest);
  });
});

describe("an axis whose own figures read apart is stepped roundly too (#10117)", () => {
  test("round ticks with the fewest figures, at the host's width", () => {
    const formatter: ValueAxisFormatter = unitFormatter("%");
    const { container } = render(
      <LineChart
        data={rowsOf({ cpu: WIDE_PERCENT })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["cpu"]}
        valueFormatter={formatter}
        autoMinValue={true}
        showLegend={false}
        yAxisWidth={Y_AXIS_WIDTH_IN_PX}
      />,
    );

    // Recharts' own steps read "0.00%", "15.00%", ...; now quarters.
    expect(
      getNiceTickValues([12, 64], 5, true, "adaptive").map(
        (tick: number): string => {
          return formatter(tick);
        },
      ),
    ).not.toEqual(valueAxesIn(container)[0]);
    expect(valueAxesIn(container)[0]).toEqual(["0%", "25%", "50%", "75%"]);
    // The plot starts where it always did: after the host's 64 pixels.
    expect(plotEdges(container).left).toBe(Y_AXIS_WIDTH_IN_PX);
  });

  test("the issue's memory axis: a tenth of a gigabyte a tick, on the right too", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({
          cpu: WIDE_PERCENT,
          memory: [7.53e9, 7.61e9, 7.94e9, 7.7e9, 7.82e9, 7.66e9],
        })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["cpu", "memory"]}
        valueFormatter={unitFormatter("%")}
        autoMinValue={true}
        secondYAxis={{
          categories: ["memory"],
          valueFormatter: unitFormatter("By"),
          width: Y_AXIS_WIDTH_IN_PX,
          autoMinValue: true,
        }}
        showLegend={false}
      />,
    );

    const [, right] = valueAxesIn(container);

    expect(right).toEqual([
      `7.5${NBSP}GB`,
      `7.6${NBSP}GB`,
      `7.7${NBSP}GB`,
      `7.8${NBSP}GB`,
      `7.9${NBSP}GB`,
      `8.0${NBSP}GB`,
    ]);
  });
});

describe("both axes over narrow ranges", () => {
  const filesystemOnTheRight: ChartSecondYAxis = {
    categories: ["used"],
    valueFormatter: unitFormatter("By"),
    width: Y_AXIS_WIDTH_IN_PX,
    autoMinValue: true,
  };

  test.each([
    ["line", LineChart],
    ["area", AreaChart],
    ["bar", BarChart],
  ])(
    "the %s chart: each axis reads apart, in its own unit",
    (
      kind: string,
      Chart: typeof LineChart | typeof AreaChart | typeof BarChart,
    ) => {
      const ChartElement: React.ElementType = Chart as React.ElementType;
      const { container } = render(
        <ChartElement
          data={rowsOf({ cpu: STILL_CPU_PERCENT, used: FILESYSTEM })}
          index={CHART_DATA_POINT_X_AXIS_KEY}
          categories={["cpu", "used"]}
          valueFormatter={unitFormatter("%")}
          autoMinValue={true}
          secondYAxis={filesystemOnTheRight}
          showLegend={false}
        />,
      );

      const [left, right] = valueAxesIn(container);

      expect(kind).toBeTruthy();
      expect(valueAxesIn(container)).toHaveLength(2);
      expectApart(right!);
      for (const tick of right!) {
        expect(tick).toMatch(/GB$/);
      }
      expectApart(left!);
      for (const tick of left!) {
        expect(tick).toMatch(/^91\.\d{3}%$/);
      }
    },
  );

  test("bars that stand on zero: each axis from zero reads apart as it always did", () => {
    const { container } = render(
      <BarChart
        data={rowsOf({ cpu: STILL_CPU_PERCENT, used: FILESYSTEM })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["cpu", "used"]}
        valueFormatter={unitFormatter("%")}
        secondYAxis={{ ...filesystemOnTheRight, autoMinValue: false }}
        showLegend={false}
      />,
    );

    const [left, right] = valueAxesIn(container);

    // From zero, with the fewest figures: "0%", not "0.00%".
    expect(left![0]).toBe("0%");
    expect(right![0]).toBe(`0${NBSP}B`);
    expectApart(left!);
    expectApart(right!);
  });

  test("a narrow left axis beside a wide right one: each in round steps of its own", () => {
    const formatter: ValueAxisFormatter = unitFormatter("By");
    const { container } = render(
      <LineChart
        data={rowsOf({
          cpu: STILL_CPU_PERCENT,
          used: [1e9, 9e9, 4e9, 12e9, 2e9, 7e9],
        })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["cpu", "used"]}
        valueFormatter={unitFormatter("%")}
        autoMinValue={true}
        secondYAxis={{
          ...filesystemOnTheRight,
          valueFormatter: formatter,
        }}
        showLegend={false}
      />,
    );

    const [left, right] = valueAxesIn(container);

    expectApart(left!);
    for (const tick of left!) {
      expect(tick).toMatch(/^91\.\d{3}%$/);
    }
    // Two and a half gigabytes a tick, not recharts' 3 GB.
    expect(right).toEqual([
      `0${NBSP}B`,
      `2.5${NBSP}GB`,
      `5.0${NBSP}GB`,
      `7.5${NBSP}GB`,
      `10.0${NBSP}GB`,
      `12.5${NBSP}GB`,
    ]);
  });
});

// A label as it is drawn: every space a no-break one.
function drawn(text: string): string {
  return text.replace(/ /g, NBSP);
}

// A batch job's run, from 15 minutes to two hours, in seconds.
const JOB_SECONDS: Array<number> = [900, 2400, 4000, 7000, 5200, 3100];
// The issue's job: an hour and a half, give or take two seconds.
const STILL_JOB_SECONDS: Array<number> = [
  5398.2, 5399.1, 5400.4, 5401.7, 5400.9, 5399.6,
];

describe("a duration axis steps in natural units of time (#10118)", () => {
  test.each([
    ["line", LineChart],
    ["area", AreaChart],
    ["bar", BarChart],
  ])(
    "the %s chart: half an hour a tick, in hours and minutes",
    (
      kind: string,
      Chart: typeof LineChart | typeof AreaChart | typeof BarChart,
    ) => {
      const ChartElement: React.ElementType = Chart as React.ElementType;
      const { container } = render(
        <ChartElement
          data={rowsOf({ job: JOB_SECONDS })}
          index={CHART_DATA_POINT_X_AXIS_KEY}
          categories={["job"]}
          valueFormatter={unitFormatter("s")}
          valueDurationUnitInSeconds={1}
          showLegend={false}
        />,
      );

      expect(kind).toBeTruthy();
      expect(valueAxesIn(container)[0]).toEqual(
        ["0 min", "30 min", "1 h", "1 h 30 min", "2 h"].map(drawn),
      );
    },
  );

  test("the issue's job: a clock a second a tick, never 1.5003 hours", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({ job: STILL_JOB_SECONDS })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["job"]}
        valueFormatter={unitFormatter("s")}
        valueDurationUnitInSeconds={1}
        autoMinValue={true}
        showLegend={false}
      />,
    );

    expect(valueAxesIn(container)[0]).toEqual([
      "1:29:58",
      "1:29:59",
      "1:30:00",
      "1:30:01",
      "1:30:02",
    ]);
  });

  test("in Persian: Persian digits and words", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({ job: JOB_SECONDS })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["job"]}
        valueFormatter={unitFormatter("s", "fa")}
        valueDurationUnitInSeconds={1}
        showLegend={false}
      />,
    );

    expect(valueAxesIn(container)[0]).toEqual(
      ["۰ دقیقه", "۳۰ دقیقه", "۱ ساعت", "۱ ساعت ۳۰ دقیقه", "۲ ساعت"].map(drawn),
    );
  });

  test("a second axis in a unit of time steps in its own natural units", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({ cpu: WIDE_PERCENT, job: JOB_SECONDS })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["cpu", "job"]}
        valueFormatter={unitFormatter("%")}
        secondYAxis={{
          categories: ["job"],
          valueFormatter: unitFormatter("s"),
          width: Y_AXIS_WIDTH_IN_PX,
          autoMinValue: false,
          durationUnitInSeconds: 1,
        }}
        showLegend={false}
      />,
    );

    const [left, right] = valueAxesIn(container);

    expect(left).toEqual(["0%", "25%", "50%", "75%"]);
    expect(right).toEqual(
      ["0 min", "30 min", "1 h", "1 h 30 min", "2 h"].map(drawn),
    );
  });

  test("the issue's job's clicked moment reads to its axis's second", () => {
    const clicks: Array<(category: string, value: number) => string> = [];

    render(
      <LineChart
        data={rowsOf({ job: STILL_JOB_SECONDS })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["job"]}
        valueFormatter={unitFormatter("s")}
        valueDurationUnitInSeconds={1}
        autoMinValue={true}
        showLegend={false}
        onBucketClick={(
          _start: Date,
          _end: Date,
          _values: Record<string, number | string>,
          formatValue?: (category: string, value: number) => string,
        ): void => {
          clicks.push(formatValue!);
        }}
      />,
    );

    act(() => {
      (
        chartRootProps.current["onClick"] as (
          state: Record<string, unknown>,
        ) => void
      )({ activeTooltipIndex: 3 });
    });

    // Its own figures read "1.5 hours" on every tick: the axis's second, as a clock.
    expect(clicks[0]!("job", 5401.7)).toBe("1:30:02");
  });

  test("a wide duration axis hands its values over as they always read", () => {
    const clicks: Array<(category: string, value: number) => string> = [];

    render(
      <LineChart
        data={rowsOf({ job: JOB_SECONDS })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["job"]}
        valueFormatter={unitFormatter("s")}
        valueDurationUnitInSeconds={1}
        showLegend={false}
        onBucketClick={(
          _start: Date,
          _end: Date,
          _values: Record<string, number | string>,
          formatValue?: (category: string, value: number) => string,
        ): void => {
          clicks.push(formatValue!);
        }}
      />,
    );

    act(() => {
      (
        chartRootProps.current["onClick"] as (
          state: Record<string, unknown>,
        ) => void
      )({ activeTooltipIndex: 2 });
    });

    expect(clicks[0]!("job", 4000)).toBe(`1.11${NBSP}hours`);
  });

  test("the prop is the chart's own: it is never spread onto the chart's root", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({ job: JOB_SECONDS })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["job"]}
        valueFormatter={unitFormatter("s")}
        valueDurationUnitInSeconds={1}
        showLegend={false}
      />,
    );

    expect(container.innerHTML).not.toMatch(/durationunitinseconds/i);
  });
});

// The plot's height as recharts laid it out: its horizontal grid lines' span.
function plotHeight(container: HTMLElement): number {
  const lines: Array<number> = Array.from(
    container.querySelectorAll(".recharts-cartesian-grid-horizontal line"),
  ).map((line: Element): number => {
    return Number(line.getAttribute("y1") || 0);
  });

  return Math.max(...lines) - Math.min(...lines);
}

// A cluster's network throughput, up to 1.1 MB/s, as its overview's card draws it.
const NETWORK_RATE: Array<number> = [0, 2.1e5, 4.2e5, 8.8e5, 1.1e6, 6.4e5];

describe("a short plot takes only the ticks it has room for (#10117)", () => {
  test.each([
    ["line", LineChart],
    ["area", AreaChart],
    ["bar", BarChart],
  ])(
    "the %s chart in a card: a tick every 20px or more, from its zero",
    (
      kind: string,
      Chart: typeof LineChart | typeof AreaChart | typeof BarChart,
    ) => {
      chartBox.height = 130;
      const ChartElement: React.ElementType = Chart as React.ElementType;
      const { container } = render(
        <ChartElement
          data={rowsOf({ network: NETWORK_RATE })}
          index={CHART_DATA_POINT_X_AXIS_KEY}
          categories={["network"]}
          valueFormatter={unitFormatter("By/s")}
          showLegend={false}
        />,
      );

      const [ticks] = valueAxesIn(container);
      const height: number = plotHeight(container);

      expect(kind).toBeTruthy();
      // A short plot, measured once recharts laid it out.
      expect(height).toBeLessThan(100);
      expect(height / (ticks!.length - 1)).toBeGreaterThanOrEqual(20);
      expect(ticks![0]).toBe(`0${NBSP}B/s`);
      expectApart(ticks!);
    },
  );

  test("the same values on a tall plot keep six ticks a quarter of a megabyte apart", () => {
    const { container } = render(
      <LineChart
        data={rowsOf({ network: NETWORK_RATE })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["network"]}
        valueFormatter={unitFormatter("By/s")}
        showLegend={false}
      />,
    );

    expect(valueAxesIn(container)[0]).toEqual([
      `0${NBSP}B/s`,
      `250${NBSP}KB/s`,
      `500${NBSP}KB/s`,
      `750${NBSP}KB/s`,
      `1.00${NBSP}MB/s`,
      `1.25${NBSP}MB/s`,
    ]);
  });
});

describe("a clicked moment's values and the tooltip write the axis's figures", () => {
  test("the bucket click hands the host the tooltip's writing, per category and axis", () => {
    const clicks: Array<{
      values: Record<string, number | string>;
      formatValue: (category: string, value: number) => string;
    }> = [];

    render(
      <LineChart
        data={rowsOf({
          cpu: STILL_CPU_PERCENT,
          used: FILESYSTEM,
          reserved: [17.2015e9, 17.2025e9, 17.2035e9],
        })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["cpu", "used", "reserved"]}
        valueFormatter={unitFormatter("%")}
        autoMinValue={true}
        secondYAxis={{
          categories: ["used", "reserved"],
          valueFormatter: unitFormatter("By"),
          width: Y_AXIS_WIDTH_IN_PX,
          autoMinValue: true,
        }}
        categoryValueFormatters={{
          reserved: (value: number): string => {
            return `${value} reserved`;
          },
        }}
        showLegend={false}
        onBucketClick={(
          _start: Date,
          _end: Date,
          values: Record<string, number | string>,
          formatValue?: (category: string, value: number) => string,
        ): void => {
          // The chart always hands it over.
          expect(formatValue).toBeDefined();
          clicks.push({ values: values, formatValue: formatValue! });
        }}
      />,
    );

    act(() => {
      (
        chartRootProps.current["onClick"] as (
          state: Record<string, unknown>,
        ) => void
      )({ activeTooltipIndex: 2 });
    });

    expect(clicks).toHaveLength(1);
    const { formatValue } = clicks[0]!;

    // The right axis's series, to the right axis's figures.
    expect(formatValue("used", 17.2034e9)).toBe(`17.203${NBSP}GB`);
    // The left axis's series, to the left axis's figures.
    expect(formatValue("cpu", 91.2534)).toBe("91.253%");
    // A series with its own writing keeps it.
    expect(formatValue("reserved", 5)).toBe("5 reserved");
  });

  test("a chart whose axis reads apart already hands its values over as they always read", () => {
    const clicks: Array<(category: string, value: number) => string> = [];

    render(
      <LineChart
        data={rowsOf({ cpu: CPU_PERCENT })}
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={["cpu"]}
        valueFormatter={unitFormatter("%")}
        autoMinValue={true}
        showLegend={false}
        onBucketClick={(
          _start: Date,
          _end: Date,
          _values: Record<string, number | string>,
          formatValue?: (category: string, value: number) => string,
        ): void => {
          expect(formatValue).toBeDefined();
          clicks.push(formatValue!);
        }}
      />,
    );

    act(() => {
      (
        chartRootProps.current["onClick"] as (
          state: Record<string, unknown>,
        ) => void
      )({ activeTooltipIndex: 1 });
    });

    expect(clicks[0]!("cpu", 91.25)).toBe("91.25%");
  });
});
