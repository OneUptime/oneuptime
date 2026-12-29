import { describe, expect, test } from "@jest/globals";
import {
  ChartAxesRoom,
  ChartRoom,
  NARROW_CHART_WIDTH_IN_PX,
  NARROW_VALUE_AXIS_WIDTH_IN_PX,
  ROOMY_CHART,
  SHORT_CHART_HEIGHT_IN_PX,
  SHORT_CHART_HEIGHT_WITH_STACKED_CONTROLS_IN_PX,
  STACKED_CONTROLS_CHART_WIDTH_IN_PX,
  VERY_SHORT_CHART_HEIGHT_IN_PX,
  getChartAxesRoom,
  getChartRoom,
} from "../../../../UI/Components/Charts/ChartGroup/ChartRoom";
import { Y_AXIS_WIDTH_IN_PX } from "../../../../UI/Components/Charts/Utils/YAxisWidth";

/*
 * How much room a chart has, in a dashboard's widget (issue #22008): what
 * its title, its series' controls and its axes may take before its plot.
 */

const roomOf: (
  widthInPx: number | undefined,
  heightInPx: number | undefined,
  chartCount?: number | undefined,
) => ChartRoom = (
  widthInPx: number | undefined,
  heightInPx: number | undefined,
  chartCount?: number | undefined,
): ChartRoom => {
  return getChartRoom({ widthInPx, heightInPx, chartCount: chartCount ?? 1 });
};

describe("getChartRoom", () => {
  test("a chart on a page that can grow has all it needs", () => {
    expect(roomOf(undefined, undefined)).toEqual(ROOMY_CHART);
    expect(roomOf(undefined, undefined, 6)).toEqual(ROOMY_CHART);
  });

  /*
   * The sizes a dashboard really draws, beside the side menu: at 1280 a
   * chart as it is added (6x3) is 408 by 230px, and the smallest 199 by
   * 150px; at 1920 the first is 728 by 359px; a phone stacks it 300 by 390px.
   */
  test.each([
    ["the smallest chart on a laptop", 199, 150, true, true, true],
    ["one as it is added, on a laptop", 408, 230, true, false, false],
    ["the same, a row taller", 408, 310, true, false, false],
    ["the same, two rows taller", 408, 390, false, false, false],
    ["the smallest on a 2560px screen", 518, 343, true, false, false],
    ["one as it is added, on a 1920px screen", 728, 359, false, false, false],
    ["a phone's", 300, 390, false, false, true],
  ])(
    "%s",
    (
      _name: string,
      widthInPx: number,
      heightInPx: number,
      isShort: boolean,
      isVeryShort: boolean,
      isNarrow: boolean,
    ) => {
      expect(roomOf(widthInPx, heightInPx)).toEqual({
        isShort,
        isVeryShort,
        isNarrow,
      });
    },
  );

  test("the charts of one widget share its height, one under the other", () => {
    expect(roomOf(1200, 800, 1).isShort).toBe(false);
    expect(roomOf(1200, 800, 2).isShort).toBe(false);
    expect(roomOf(1200, 800, 3).isShort).toBe(true);
    expect(roomOf(1200, 800, 4).isVeryShort).toBe(true);
    // None at all is a chart without data, not a division by nothing.
    expect(roomOf(1200, 800, 0).isShort).toBe(false);
  });

  test("a chart too narrow for its controls on one line needs more height for them", () => {
    const between: number =
      (SHORT_CHART_HEIGHT_IN_PX +
        SHORT_CHART_HEIGHT_WITH_STACKED_CONTROLS_IN_PX) /
      2;

    expect(roomOf(STACKED_CONTROLS_CHART_WIDTH_IN_PX, between).isShort).toBe(
      false,
    );
    expect(
      roomOf(STACKED_CONTROLS_CHART_WIDTH_IN_PX - 1, between).isShort,
    ).toBe(true);
  });

  test("each turns at its own size, and a size on the line has the room", () => {
    expect(roomOf(1200, SHORT_CHART_HEIGHT_IN_PX).isShort).toBe(false);
    expect(roomOf(1200, SHORT_CHART_HEIGHT_IN_PX - 1).isShort).toBe(true);
    expect(roomOf(1200, VERY_SHORT_CHART_HEIGHT_IN_PX).isVeryShort).toBe(false);
    expect(roomOf(1200, VERY_SHORT_CHART_HEIGHT_IN_PX - 1).isVeryShort).toBe(
      true,
    );
    expect(roomOf(NARROW_CHART_WIDTH_IN_PX, 400).isNarrow).toBe(false);
    expect(roomOf(NARROW_CHART_WIDTH_IN_PX - 1, 400).isNarrow).toBe(true);
  });

  test("a very short chart is a short one, however wide", () => {
    for (const width of [100, 199, 320, 599, 600, 2000]) {
      for (let height: number = 10; height <= 500; height += 10) {
        const room: ChartRoom = roomOf(width, height);

        expect([width, height, room.isVeryShort && !room.isShort]).toEqual([
          width,
          height,
          false,
        ]);
      }
    }
  });
});

describe("getChartAxesRoom", () => {
  test("a chart with room keeps the axes every chart of a page shares", () => {
    expect(getChartAxesRoom(ROOMY_CHART)).toEqual({
      minValueAxisWidthInPx: Y_AXIS_WIDTH_IN_PX,
      timeAxisHeightInPx: 30,
      timeAxisPaddingInPx: 20,
      underTimeAxisInPx: 24,
    });
  });

  test("a short one gives its time axis the height its labels need, and nothing under it", () => {
    const axes: ChartAxesRoom = getChartAxesRoom({
      ...ROOMY_CHART,
      isShort: true,
    });

    expect(axes.timeAxisHeightInPx).toBe(22);
    expect(axes.underTimeAxisInPx).toBe(0);
    // Its value axis still lines up with its neighbours'.
    expect(axes.minValueAxisWidthInPx).toBe(Y_AXIS_WIDTH_IN_PX);
  });

  test("a narrow one draws its value axis as narrow as three digits, and less blank beside its plot", () => {
    const axes: ChartAxesRoom = getChartAxesRoom({
      ...ROOMY_CHART,
      isNarrow: true,
    });

    expect(axes.minValueAxisWidthInPx).toBe(NARROW_VALUE_AXIS_WIDTH_IN_PX);
    expect(NARROW_VALUE_AXIS_WIDTH_IN_PX).toBeLessThan(Y_AXIS_WIDTH_IN_PX);
    expect(axes.timeAxisPaddingInPx).toBe(8);
    expect(axes.timeAxisHeightInPx).toBe(30);
  });
});
