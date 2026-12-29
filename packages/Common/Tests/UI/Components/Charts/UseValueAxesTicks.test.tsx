import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, renderHook } from "@testing-library/react";
import * as React from "react";
import ValueFormatter from "../../../../Utils/ValueFormatter";
import {
  ValueAxisFormatter,
  ValueAxisPrecision,
} from "../../../../UI/Components/Charts/Types/YAxis/YAxis";
import {
  ChartSecondYAxis,
  SECOND_Y_AXIS_ID,
} from "../../../../UI/Components/Charts/ChartLibrary/Utils/SecondYAxis";
import {
  ChartValueAxesPlan,
  useValueAxesTicks,
} from "../../../../UI/Components/Charts/ChartLibrary/Utils/UseValueAxesTicks";
import {
  ChartRoom,
  ChartRoomContext,
  NARROW_VALUE_AXIS_WIDTH_IN_PX,
  ROOMY_CHART,
} from "../../../../UI/Components/Charts/ChartGroup/ChartRoom";
import { getYAxisWidthForLabelsInPx } from "../../../../UI/Components/Charts/Utils/YAxisWidth";

/*
 * THE VALUE AXES' TICKS AND TICK FORMATTERS STAY THE SAME OBJECTS WHILE WHAT
 * THEY ARE WORKED OUT FROM STAYS (issues #10079, #10117, #10118).
 *
 * recharts reads a value axis again whenever its ticks or its tick formatter
 * are new objects. Before the axes were stepped, a chart handed recharts its
 * host's own formatter, the same function at every drawing. A chart now hands
 * it the ticks and the tick formatter useValueAxesTicks works out for every
 * axis, in round steps: they too stay the same objects while the ticks are
 * the same numbers and the axis's formatter, step and largest tick stay:
 * when the chart is drawn again because its legend was hovered, and when its
 * host draws it again with new arrays holding the same values. A new
 * formatter, a new unit of time, or values or an end of an axis that give
 * new ticks, give new ones.
 */

// Every axis recharts is handed, as it is handed it, in order.
const axesHanded: Array<{
  kind: "XAxis" | "YAxis";
  props: Record<string, unknown>;
}> = [];

jest.mock("recharts", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "recharts",
  ) as Record<string, unknown>;
  const react: typeof React = jest.requireActual("react") as typeof React;
  const RealXAxis: React.ComponentType<Record<string, unknown>> = actual[
    "XAxis"
  ] as React.ComponentType<Record<string, unknown>>;
  const RealYAxis: React.ComponentType<Record<string, unknown>> = actual[
    "YAxis"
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
        height: 320,
      } as Record<string, unknown>);
    },
    XAxis: (props: Record<string, unknown>): React.ReactElement => {
      axesHanded.push({ kind: "XAxis", props: props });
      return react.createElement(RealXAxis, props);
    },
    YAxis: (props: Record<string, unknown>): React.ReactElement => {
      axesHanded.push({ kind: "YAxis", props: props });
      return react.createElement(RealYAxis, props);
    },
  };
});

import { LineChart } from "../../../../UI/Components/Charts/ChartLibrary/LineChart/LineChart";
import { AreaChart } from "../../../../UI/Components/Charts/ChartLibrary/AreaChart/AreaChart";
import { BarChart } from "../../../../UI/Components/Charts/ChartLibrary/BarChart/BarChart";
import { CHART_DATA_POINT_X_AXIS_KEY } from "../../../../UI/Components/Charts/ChartLibrary/Types/ChartDataPoint";

afterEach(() => {
  cleanup();
  axesHanded.length = 0;
});

type AxesInput = Parameters<typeof useValueAxesTicks>[0];

// As recharts calls a tick formatter: with the tick's index after its value.
type RechartsTickFormatter = (value: number, index: number) => string;

function unitFormatter(unit: string): ValueAxisFormatter {
  return (value: number, precision?: ValueAxisPrecision): string => {
    return ValueFormatter.formatValue(value, unit, {
      step: precision?.step,
      largestTick: precision?.largestTick,
    });
  };
}

const BYTES: ValueAxisFormatter = unitFormatter("By");
const PERCENT: ValueAxisFormatter = unitFormatter("%");

// A filesystem at 17.2 GB, give or take a few megabytes: its axis is stepped.
const FILESYSTEM: Array<number> = [
  17.2013e9, 17.2021e9, 17.2034e9, 17.2047e9, 17.2039e9, 17.2026e9,
];
// A CPU that holds still around 91.25%: its axis is stepped too.
const STILL_CPU_PERCENT: Array<number> = [
  91.251, 91.2525, 91.254, 91.2515, 91.253, 91.252,
];
// A load from 12% to 64%: an axis whose own figures read apart already.
const WIDE_PERCENT: Array<number> = [12, 30, 64, 41, 22, 50];
// A batch job's run, from 15 minutes to two hours, in seconds.
const JOB_SECONDS: Array<number> = [900, 2400, 4000, 7000, 5200, 3100];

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
    const row: Record<string, number | string> = {
      [CHART_DATA_POINT_X_AXIS_KEY]: `10:${String(index).padStart(2, "0")}`,
    };

    for (const [name, values] of Object.entries(series)) {
      row[name] = values[index] as number;
    }

    rows.push(row);
  }

  return rows;
}

const ROWS: Array<Record<string, number | string>> = rowsOf({
  used: FILESYSTEM,
  cpu: STILL_CPU_PERCENT,
});
const CATEGORIES: Array<string> = ["used", "cpu"];
const CPU_ON_THE_RIGHT: ChartSecondYAxis = {
  categories: ["cpu"],
  valueFormatter: PERCENT,
  width: 56,
  autoMinValue: true,
};

/*
 * What a chart hands the hook at a drawing: the same rows, categories,
 * formatter and second axis as the drawing before, and its axes' ends as
 * new arrays holding the same ends, as getYAxisDomain writes them.
 */
function inputAt(overrides: Partial<AxesInput> = {}): AxesInput {
  return {
    data: ROWS,
    categories: CATEGORIES,
    secondYAxis: CPU_ON_THE_RIGHT,
    referenceLines: undefined,
    firstDomain: ["auto", "auto"],
    secondDomain: ["auto", "auto"],
    allowDecimals: true,
    valueFormatter: BYTES,
    yAxisWidth: 56,
    ...overrides,
  };
}

function drawPlan(initialInput: AxesInput): {
  plan: () => ChartValueAxesPlan;
  drawAgain: (input: AxesInput) => void;
} {
  const { result, rerender } = renderHook(
    (input: AxesInput): ChartValueAxesPlan => {
      return useValueAxesTicks(input);
    },
    { initialProps: initialInput },
  );

  return {
    plan: (): ChartValueAxesPlan => {
      return result.current;
    },
    drawAgain: (input: AxesInput): void => {
      rerender(input);
    },
  };
}

describe("the plan, drawn again over the same values", () => {
  test("a stepped axis keeps its ticks and its tick formatter, on either side", () => {
    const { plan, drawAgain } = drawPlan(inputAt());
    const before: ChartValueAxesPlan = plan();

    // Both axes are stepped: their default ticks would read alike.
    expect(before.first.ticks.precision).toBeDefined();
    expect(before.second?.ticks.precision).toBeDefined();

    drawAgain(inputAt());
    drawAgain(inputAt());

    const after: ChartValueAxesPlan = plan();

    expect(after.first.ticks.ticks).toBe(before.first.ticks.ticks);
    expect(after.first.tickFormatter).toBe(before.first.tickFormatter);
    expect(after.first.width).toBe(before.first.width);
    expect(after.second?.ticks.ticks).toBe(before.second?.ticks.ticks);
    expect(after.second?.tickFormatter).toBe(before.second?.tickFormatter);
    expect(after.second?.width).toBe(before.second?.width);
  });

  test("a host that hands new arrays holding the same values: the same ticks and tick formatters", () => {
    const { plan, drawAgain } = drawPlan(inputAt());
    const before: ChartValueAxesPlan = plan();

    drawAgain(
      inputAt({
        data: ROWS.map(
          (
            row: Record<string, number | string>,
          ): Record<string, number | string> => {
            return { ...row };
          },
        ),
        categories: [...CATEGORIES],
        secondYAxis: { ...CPU_ON_THE_RIGHT },
      }),
    );

    expect(plan().first.ticks.ticks).toBe(before.first.ticks.ticks);
    expect(plan().first.tickFormatter).toBe(before.first.tickFormatter);
    expect(plan().second?.ticks.ticks).toBe(before.second?.ticks.ticks);
    expect(plan().second?.tickFormatter).toBe(before.second?.tickFormatter);
  });

  test("new values that give the same ticks: the ticks handed before", () => {
    const { plan, drawAgain } = drawPlan(inputAt());
    const before: ChartValueAxesPlan = plan();
    // One value moves by 100 kB, inside the axis's ticks.
    const nudged: Array<number> = [...FILESYSTEM];

    nudged[2] = (nudged[2] as number) + 1e5;
    drawAgain(
      inputAt({ data: rowsOf({ used: nudged, cpu: STILL_CPU_PERCENT }) }),
    );

    expect(plan().first.ticks.ticks).toEqual(before.first.ticks.ticks);
    expect(plan().first.ticks.ticks).toBe(before.first.ticks.ticks);
    expect(plan().first.tickFormatter).toBe(before.first.tickFormatter);
  });

  test("an axis whose own figures read apart is stepped roundly too, and keeps its ticks and its one tick formatter", () => {
    const rows: Array<Record<string, number | string>> = rowsOf({
      load: WIDE_PERCENT,
    });
    const { plan, drawAgain } = drawPlan(
      inputAt({
        data: rows,
        categories: ["load"],
        secondYAxis: undefined,
        valueFormatter: PERCENT,
        firstDomain: [0, "auto"],
      }),
    );
    const before: ChartValueAxesPlan = plan();

    // In quarters, written with the fewest figures (#10117).
    expect(before.first.ticks.ticks).toEqual([0, 25, 50, 75]);
    expect(before.first.ticks.labels).toEqual(["0%", "25%", "50%", "75%"]);
    expect(before.first.ticks.precision).toEqual({ step: 25, largestTick: 75 });
    // The tooltip keeps the formatter's own figures: "64.00%".
    expect(before.first.ticks.tooltipPrecision).toBeUndefined();
    expect(before.second).toBeUndefined();

    drawAgain(
      inputAt({
        data: rows,
        categories: ["load"],
        secondYAxis: undefined,
        valueFormatter: PERCENT,
        firstDomain: [0, "auto"],
      }),
    );

    expect(plan().first.tickFormatter).toBe(before.first.tickFormatter);
    expect(plan().first.ticks.ticks).toBe(before.first.ticks.ticks);
  });

  test("a narrow axis hands its tooltip its ticks' precision; a wide one, none", () => {
    const narrow: ChartValueAxesPlan = drawPlan(inputAt()).plan();

    // "17.2 GB" on every tick in its own figures: the tooltip takes the step's.
    expect(narrow.first.ticks.tooltipPrecision).toEqual(
      narrow.first.ticks.precision,
    );
    expect(narrow.second?.ticks.tooltipPrecision).toEqual(
      narrow.second?.ticks.precision,
    );

    const wide: ChartValueAxesPlan = drawPlan(
      inputAt({
        data: rowsOf({ load: WIDE_PERCENT }),
        categories: ["load"],
        secondYAxis: undefined,
        valueFormatter: PERCENT,
        firstDomain: [0, "auto"],
      }),
    ).plan();

    expect(wide.first.ticks.precision).toBeDefined();
    expect(wide.first.ticks.tooltipPrecision).toBeUndefined();
  });

  test("the tick formatter hands the host's formatter the step, never recharts' tick index", () => {
    const calls: Array<Array<unknown>> = [];
    const recording: ValueAxisFormatter = (
      ...args: [number, ValueAxisPrecision?]
    ): string => {
      calls.push(args);
      return BYTES(...args);
    };
    const stepped: ChartValueAxesPlan = drawPlan(
      inputAt({ valueFormatter: recording, secondYAxis: undefined }),
    ).plan();

    calls.length = 0;
    (stepped.first.tickFormatter as unknown as RechartsTickFormatter)(
      17.202e9,
      3,
    );
    expect(calls).toEqual([[17.202e9, stepped.first.ticks.precision]]);

    const apart: ChartValueAxesPlan = drawPlan(
      inputAt({
        data: rowsOf({ load: WIDE_PERCENT }),
        categories: ["load"],
        valueFormatter: recording,
        secondYAxis: undefined,
        firstDomain: [0, "auto"],
      }),
    ).plan();

    // Every axis is stepped now: its step and largest tick, never the index.
    calls.length = 0;
    (apart.first.tickFormatter as unknown as RechartsTickFormatter)(30, 2);
    expect(calls).toEqual([[30, { step: 25, largestTick: 75 }]]);
  });
});

describe("the plan, worked out again when what it is worked out from changes", () => {
  test("a new formatter: a new tick formatter, which writes with it", () => {
    const { plan, drawAgain } = drawPlan(inputAt());
    const before: ChartValueAxesPlan = plan();
    const inGigabytes: ValueAxisFormatter = (
      value: number,
      precision?: ValueAxisPrecision,
    ): string => {
      return `${BYTES(value, precision)} (new)`;
    };

    drawAgain(inputAt({ valueFormatter: inGigabytes }));

    expect(plan().first.tickFormatter).not.toBe(before.first.tickFormatter);
    expect(plan().first.tickFormatter(17.202e9)).toMatch(/ \(new\)$/);
    expect(before.first.tickFormatter(17.202e9)).not.toMatch(/ \(new\)$/);
  });

  test("new values: new ticks, over the new values", () => {
    const { plan, drawAgain } = drawPlan(inputAt());
    const before: ChartValueAxesPlan = plan();
    const moved: Array<Record<string, number | string>> = rowsOf({
      used: FILESYSTEM.map((value: number): number => {
        return value + 1e9;
      }),
      cpu: STILL_CPU_PERCENT,
    });

    drawAgain(inputAt({ data: moved }));

    const ticks: Array<number> = plan().first.ticks.ticks || [];

    expect(plan().first.ticks.ticks).not.toBe(before.first.ticks.ticks);
    expect(ticks.length).toBeGreaterThan(2);
    expect(Math.min(...ticks)).toBeGreaterThan(18e9);
  });

  test("a new end of the first axis: worked out from it", () => {
    const { plan, drawAgain } = drawPlan(inputAt());
    const before: ChartValueAxesPlan = plan();

    // From zero, the filesystem's axis reads 0 to 20 GB, five gigabytes a tick.
    drawAgain(inputAt({ firstDomain: [0, "auto"] }));

    expect(plan().first.ticks.ticks).toEqual([0, 5e9, 10e9, 15e9, 20e9]);
    expect(plan().first.ticks.precision).toEqual({
      step: 5e9,
      largestTick: 20e9,
    });
    expect(plan().first.ticks.tooltipPrecision).toBeUndefined();
    expect(plan().first.tickFormatter).not.toBe(before.first.tickFormatter);
  });

  test("a new end of the second axis, or its formatter: the second axis is worked out again", () => {
    const { plan, drawAgain } = drawPlan(inputAt());
    const before: ChartValueAxesPlan = plan();

    drawAgain(inputAt({ secondDomain: [0, "auto"] }));

    // From zero, the still CPU's axis reads 0% to 100% in quarters.
    expect(plan().second?.ticks.ticks).toEqual([0, 25, 50, 75, 100]);
    expect(plan().second?.ticks.labels).toEqual([
      "0%",
      "25%",
      "50%",
      "75%",
      "100%",
    ]);
    expect(plan().second?.ticks.tooltipPrecision).toBeUndefined();
    expect(plan().second?.tickFormatter).not.toBe(before.second?.tickFormatter);
    // The first axis, whose ends and formatter stay, is handed as before.
    expect(plan().first.ticks.ticks).toBe(before.first.ticks.ticks);
    expect(plan().first.tickFormatter).toBe(before.first.tickFormatter);

    drawAgain(
      inputAt({
        secondYAxis: {
          ...CPU_ON_THE_RIGHT,
          valueFormatter: unitFormatter("%"),
        },
      }),
    );

    expect(plan().second?.tickFormatter).not.toBe(before.second?.tickFormatter);
    expect(plan().second?.ticks.precision).toEqual(
      before.second?.ticks.precision,
    );
  });
});

// A label as it is drawn: every space a no-break one.
function drawn(text: string): string {
  return text.replace(/ /g, String.fromCharCode(0xa0));
}

describe("the ticks a plot has room for (#10117)", () => {
  const RATE: Array<number> = [0, 2.1e5, 4.2e5, 8.8e5, 1.1e6, 6.4e5];
  const RATE_ROWS: Array<Record<string, number | string>> = rowsOf({
    rate: RATE,
  });
  const BYTE_RATE: ValueAxisFormatter = unitFormatter("By/s");
  const rateInput: (mostTicks?: number) => AxesInput = (
    mostTicks?: number,
  ): AxesInput => {
    return inputAt({
      data: RATE_ROWS,
      categories: ["rate"],
      secondYAxis: undefined,
      valueFormatter: BYTE_RATE,
      firstDomain: [0, "auto"],
      mostTicks: mostTicks,
    });
  };

  test("both axes take no more ticks than the plot has room for", () => {
    const roomy: ChartValueAxesPlan = drawPlan(rateInput()).plan();
    const short: ChartValueAxesPlan = drawPlan(rateInput(5)).plan();
    const both: ChartValueAxesPlan = drawPlan(
      inputAt({
        data: rowsOf({ rate: RATE, cpu: WIDE_PERCENT }),
        categories: ["rate", "cpu"],
        valueFormatter: unitFormatter("By/s"),
        firstDomain: [0, "auto"],
        secondYAxis: { ...CPU_ON_THE_RIGHT, categories: ["cpu"] },
        secondDomain: [0, "auto"],
        mostTicks: 4,
      }),
    ).plan();

    expect(roomy.first.ticks.ticks).toHaveLength(6);
    expect(short.first.ticks.ticks).toEqual([0, 5e5, 1e6, 1.5e6]);
    expect(both.first.ticks.ticks!.length).toBeLessThanOrEqual(4);
    expect(both.second?.ticks.ticks!.length).toBeLessThanOrEqual(4);
  });

  test("the plot measured once laid out: the axis is worked out again only when its room changes", () => {
    const { plan, drawAgain } = drawPlan(rateInput());
    const before: ChartValueAxesPlan = plan();

    drawAgain(rateInput(5));
    const measured: ChartValueAxesPlan = plan();

    expect(measured.first.ticks.ticks).not.toEqual(before.first.ticks.ticks);
    expect(measured.first.tickFormatter).not.toBe(before.first.tickFormatter);

    // Measured again at the same room (a resize by a few pixels): the same objects.
    drawAgain(rateInput(5));
    expect(plan().first.ticks.ticks).toBe(measured.first.ticks.ticks);
    expect(plan().first.tickFormatter).toBe(measured.first.tickFormatter);
  });
});

/*
 * In a widget three columns wide an axis of 64 pixels is a third of the
 * chart (issue #22008). There it is as wide as the ticks it draws, and no
 * tick is cut or broken over two lines for it.
 */
describe("a narrow chart's value axes", () => {
  const NARROW: ChartRoom = { ...ROOMY_CHART, isNarrow: true };

  const planIn: (room: ChartRoom, input: AxesInput) => ChartValueAxesPlan = (
    room: ChartRoom,
    input: AxesInput,
  ): ChartValueAxesPlan => {
    return renderHook(
      (): ChartValueAxesPlan => {
        return useValueAxesTicks(input);
      },
      {
        wrapper: ({
          children,
        }: {
          children: React.ReactNode;
        }): React.ReactElement => {
          return React.createElement(
            ChartRoomContext.Provider,
            { value: room },
            children,
          );
        },
      },
    ).result.current;
  };

  const percent: (overrides?: Partial<AxesInput>) => AxesInput = (
    overrides: Partial<AxesInput> = {},
  ): AxesInput => {
    return inputAt({
      data: rowsOf({ load: WIDE_PERCENT }),
      categories: ["load"],
      secondYAxis: undefined,
      valueFormatter: PERCENT,
      firstDomain: [0, "auto"],
      yAxisWidth: 64,
      ...overrides,
    });
  };

  test("are as wide as their ticks, where a roomy chart's keep the width of the page's", () => {
    const roomy: ChartValueAxesPlan = planIn(ROOMY_CHART, percent());
    const narrow: ChartValueAxesPlan = planIn(NARROW, percent());

    // The same ticks: only the room around them is given to the plot.
    expect(narrow.first.ticks.labels).toEqual(["0%", "25%", "50%", "75%"]);
    expect(narrow.first.ticks.labels).toEqual(roomy.first.ticks.labels);
    expect(roomy.first.width).toBe(64);
    expect(narrow.first.width).toBeLessThan(40);
    // Room for every label, as it is measured, and for a wide sign.
    expect(narrow.first.width).toBeGreaterThan(
      getYAxisWidthForLabelsInPx({
        labels: narrow.first.ticks.labels,
        minWidthInPx: 0,
      }),
    );
  });

  test("grow with a long tick, past the width a roomy chart's have", () => {
    const words: ValueAxisFormatter = (value: number): string => {
      return `${value} requests a second`;
    };
    const narrow: ChartValueAxesPlan = planIn(
      NARROW,
      percent({ valueFormatter: words }),
    );

    expect(narrow.first.width).toBeGreaterThan(64);
    expect(narrow.first.width).toBeGreaterThanOrEqual(
      getYAxisWidthForLabelsInPx({
        labels: narrow.first.ticks.labels,
        minWidthInPx: 0,
      }),
    );
  });

  test("keep room for three digits when their ticks are single ones", () => {
    const narrow: ChartValueAxesPlan = planIn(
      NARROW,
      percent({
        data: rowsOf({ load: [0, 1, 2, 3] }),
        valueFormatter: (value: number): string => {
          return String(value);
        },
      }),
    );

    expect(narrow.first.width).toBeGreaterThanOrEqual(
      NARROW_VALUE_AXIS_WIDTH_IN_PX,
    );
    expect(narrow.first.width).toBeLessThan(40);
  });

  test("the axis at the other side does the same", () => {
    const both: AxesInput = inputAt({
      data: rowsOf({ load: WIDE_PERCENT, cpu: WIDE_PERCENT }),
      categories: ["load", "cpu"],
      valueFormatter: PERCENT,
      firstDomain: [0, "auto"],
      secondYAxis: { ...CPU_ON_THE_RIGHT, width: 64 },
      secondDomain: [0, "auto"],
      yAxisWidth: 64,
    });

    expect(planIn(ROOMY_CHART, both).second?.width).toBe(64);
    expect(planIn(NARROW, both).second?.width).toBeLessThan(40);
  });

  test("a short chart that is not narrow keeps the page's axis", () => {
    expect(
      planIn({ isShort: true, isVeryShort: true, isNarrow: false }, percent())
        .first.width,
    ).toBe(64);
  });
});

describe("an axis of spans of time (issue #10118)", () => {
  const SECONDS: ValueAxisFormatter = unitFormatter("s");

  test("told the seconds a value stands for, the first axis steps in natural units of time", () => {
    const rows: Array<Record<string, number | string>> = rowsOf({
      job: JOB_SECONDS,
    });
    const decimal: ChartValueAxesPlan = drawPlan(
      inputAt({
        data: rows,
        categories: ["job"],
        secondYAxis: undefined,
        valueFormatter: SECONDS,
        firstDomain: [0, "auto"],
      }),
    ).plan();
    const natural: ChartValueAxesPlan = drawPlan(
      inputAt({
        data: rows,
        categories: ["job"],
        secondYAxis: undefined,
        valueFormatter: SECONDS,
        firstDomain: [0, "auto"],
        durationUnitInSeconds: 1,
      }),
    ).plan();

    // Round decimal seconds, 2,000 at a time, read "33 min 20 sec".
    expect(decimal.first.ticks.precision?.step).toBe(2000);
    // Natural units: half an hour at a time.
    expect(natural.first.ticks.ticks).toEqual([0, 1800, 3600, 5400, 7200]);
    expect(natural.first.ticks.labels).toEqual(
      ["0 min", "30 min", "1 h", "1 h 30 min", "2 h"].map(drawn),
    );
  });

  test("the second axis steps in its own unit of time", () => {
    const plan: ChartValueAxesPlan = drawPlan(
      inputAt({
        data: rowsOf({ used: FILESYSTEM, job: JOB_SECONDS }),
        categories: ["used", "job"],
        secondYAxis: {
          categories: ["job"],
          valueFormatter: SECONDS,
          width: 56,
          autoMinValue: false,
          durationUnitInSeconds: 1,
        },
        secondDomain: [0, "auto"],
      }),
    ).plan();

    expect(plan.second?.ticks.ticks).toEqual([0, 1800, 3600, 5400, 7200]);
    // The first axis, in bytes, keeps its round decimal steps.
    expect(plan.first.ticks.precision?.step).toBe(1e6);
  });

  test("a new unit of time: the axis is worked out again, with a new tick formatter", () => {
    const input: AxesInput = inputAt({
      data: rowsOf({ job: JOB_SECONDS }),
      categories: ["job"],
      secondYAxis: undefined,
      valueFormatter: SECONDS,
      firstDomain: [0, "auto"],
    });
    const { plan, drawAgain } = drawPlan(input);
    const before: ChartValueAxesPlan = plan();

    drawAgain({ ...input, durationUnitInSeconds: 1 });

    expect(plan().first.ticks.ticks).not.toEqual(before.first.ticks.ticks);
    expect(plan().first.tickFormatter).not.toBe(before.first.tickFormatter);

    // Drawn again with the same unit: the same objects.
    const natural: ChartValueAxesPlan = plan();
    drawAgain({ ...input, durationUnitInSeconds: 1 });
    expect(plan().first.ticks.ticks).toBe(natural.first.ticks.ticks);
    expect(plan().first.tickFormatter).toBe(natural.first.tickFormatter);
  });

  test("the tick formatter hands a duration's formatter the axis's largest tick, so every tick takes its units", () => {
    const calls: Array<Array<unknown>> = [];
    const recording: ValueAxisFormatter = (
      ...args: [number, ValueAxisPrecision?]
    ): string => {
      calls.push(args);
      return SECONDS(...args);
    };
    const plan: ChartValueAxesPlan = drawPlan(
      inputAt({
        data: rowsOf({ job: [3598, 3600, 3602] }),
        categories: ["job"],
        secondYAxis: undefined,
        valueFormatter: recording,
        durationUnitInSeconds: 1,
      }),
    ).plan();

    calls.length = 0;
    expect(plan.first.tickFormatter(3599)).toBe("0:59:59");
    expect(calls).toEqual([[3599, { step: 1, largestTick: 3602 }]]);
  });
});

/*
 * The charts, drawn again with the same props: every value axis recharts is
 * handed carries the same ticks and tick formatter as at the drawing before.
 */
type ChartComponent = React.ComponentType<Record<string, unknown>>;

interface DrawnChart {
  name: string;
  chart: ChartComponent;
  props: Record<string, unknown>;
  // Which axis of the chart reads its values, and whether it is stepped.
  valueAxis: "XAxis" | "YAxis";
  isStepped: boolean;
  hasSecondAxis: boolean;
}

const COMMON_PROPS: Record<string, unknown> = {
  data: ROWS,
  index: CHART_DATA_POINT_X_AXIS_KEY,
  categories: CATEGORIES,
  valueFormatter: BYTES,
  autoMinValue: true,
  secondYAxis: CPU_ON_THE_RIGHT,
  showLegend: false,
};

const CHARTS: Array<DrawnChart> = [
  {
    name: "the line chart",
    chart: LineChart as unknown as ChartComponent,
    props: COMMON_PROPS,
    valueAxis: "YAxis",
    isStepped: true,
    hasSecondAxis: true,
  },
  {
    name: "the area chart",
    chart: AreaChart as unknown as ChartComponent,
    props: COMMON_PROPS,
    valueAxis: "YAxis",
    isStepped: true,
    hasSecondAxis: true,
  },
  {
    name: "the bar chart",
    chart: BarChart as unknown as ChartComponent,
    props: COMMON_PROPS,
    valueAxis: "YAxis",
    isStepped: true,
    hasSecondAxis: true,
  },
  {
    name: "the vertical bar chart, whose values run along its bottom",
    chart: BarChart as unknown as ChartComponent,
    props: {
      ...COMMON_PROPS,
      layout: "vertical",
      secondYAxis: undefined,
    },
    valueAxis: "XAxis",
    isStepped: false,
    hasSecondAxis: false,
  },
];

// The props recharts was last handed for an axis.
function lastHanded(
  kind: "XAxis" | "YAxis",
  yAxisId: string | undefined,
): Record<string, unknown> | undefined {
  for (let index: number = axesHanded.length - 1; index >= 0; index--) {
    const handed: { kind: "XAxis" | "YAxis"; props: Record<string, unknown> } =
      axesHanded[index]!;

    if (handed.kind === kind && handed.props["yAxisId"] === yAxisId) {
      return handed.props;
    }
  }

  return undefined;
}

describe("the charts, drawn again with the same props", () => {
  test.each(CHARTS)(
    "$name hands recharts the same value axes",
    ({ chart, props, valueAxis, isStepped, hasSecondAxis }: DrawnChart) => {
      const { rerender } = render(React.createElement(chart, props));
      const first: Record<string, unknown> | undefined = lastHanded(
        valueAxis,
        undefined,
      );
      const second: Record<string, unknown> | undefined = lastHanded(
        "YAxis",
        SECOND_Y_AXIS_ID,
      );
      const handedBefore: number = axesHanded.length;

      expect(first).toBeDefined();
      expect(typeof first?.["tickFormatter"]).toBe("function");
      expect(Array.isArray(first?.["ticks"])).toBe(isStepped);
      expect(second !== undefined).toBe(hasSecondAxis);

      // Drawn again as it was, then with new arrays holding the same values.
      const drawings: Array<Record<string, unknown>> = [
        { ...props },
        {
          ...props,
          data: ROWS.map(
            (
              row: Record<string, number | string>,
            ): Record<string, number | string> => {
              return { ...row };
            },
          ),
          categories: [...CATEGORIES],
          secondYAxis: props["secondYAxis"]
            ? { ...(props["secondYAxis"] as ChartSecondYAxis) }
            : undefined,
        },
      ];

      for (const drawing of drawings) {
        rerender(React.createElement(chart, drawing));

        // The chart was drawn again, and handed recharts its axes again.
        expect(axesHanded.length).toBeGreaterThan(handedBefore);

        const firstAgain: Record<string, unknown> | undefined = lastHanded(
          valueAxis,
          undefined,
        );

        expect(firstAgain).not.toBe(first);
        expect(firstAgain?.["tickFormatter"]).toBe(first?.["tickFormatter"]);
        expect(firstAgain?.["ticks"]).toBe(first?.["ticks"]);
        expect(firstAgain?.["domain"]).toEqual(first?.["domain"]);

        if (hasSecondAxis) {
          const secondAgain: Record<string, unknown> | undefined = lastHanded(
            "YAxis",
            SECOND_Y_AXIS_ID,
          );

          expect(secondAgain?.["tickFormatter"]).toBe(
            second?.["tickFormatter"],
          );
          expect(secondAgain?.["ticks"]).toBe(second?.["ticks"]);
        }
      }
    },
  );

  test("the vertical bar chart's value axis writes with the host's formatter, never with recharts' tick index", () => {
    const calls: Array<Array<unknown>> = [];
    const recording: ValueAxisFormatter = (
      ...args: [number, ValueAxisPrecision?]
    ): string => {
      calls.push(args);
      return BYTES(...args);
    };

    render(
      React.createElement(BarChart as unknown as ChartComponent, {
        ...COMMON_PROPS,
        layout: "vertical",
        secondYAxis: undefined,
        valueFormatter: recording,
      }),
    );

    const tickFormatter: RechartsTickFormatter = lastHanded(
      "XAxis",
      undefined,
    )?.["tickFormatter"] as RechartsTickFormatter;

    calls.length = 0;
    tickFormatter(17.2e9, 4);
    expect(calls).toEqual([[17.2e9]]);
  });

  test("a host that hands a new formatter has its axis written with it", () => {
    const { rerender } = render(
      React.createElement(LineChart as unknown as ChartComponent, COMMON_PROPS),
    );
    const before: Record<string, unknown> | undefined = lastHanded(
      "YAxis",
      undefined,
    );
    const marked: ValueAxisFormatter = (
      value: number,
      precision?: ValueAxisPrecision,
    ): string => {
      return `${BYTES(value, precision)} (new)`;
    };

    rerender(
      React.createElement(LineChart as unknown as ChartComponent, {
        ...COMMON_PROPS,
        valueFormatter: marked,
      }),
    );

    const after: Record<string, unknown> | undefined = lastHanded(
      "YAxis",
      undefined,
    );

    expect(after?.["tickFormatter"]).not.toBe(before?.["tickFormatter"]);
    expect(
      (after?.["tickFormatter"] as (value: number) => string)(17.202e9),
    ).toMatch(/ \(new\)$/);
  });
});
