import { Context, createContext, useContext } from "react";
import { Y_AXIS_WIDTH_IN_PX } from "../Utils/YAxisWidth";

/*
 * WHAT A CHART LEAVES OUT WHERE IT HAS LITTLE ROOM (issue #22008).
 *
 * A dashboard's widget cannot grow, so everything a chart draws around its
 * plot is taken from the plot: its title, its series' search and sort, a
 * chip for each, and the blank room around its axes. In a widget three rows
 * tall, on a laptop, they left nothing at all - a chart with every control
 * and no line on it - and a widget can be two rows tall and three columns
 * wide. The plot comes first there:
 *
 *   - a short chart draws its series on one line under the plot, in place
 *     of their controls - and none for a single one, which has no other to
 *     be told apart from - and its time axis in the height its labels need;
 *   - a very short one also gives up a title its widget says already, right
 *     above it;
 *   - a narrow one draws its value axis as wide as its ticks need, and
 *     leaves its title's line to the title: the words for the zoom's drag do
 *     not fit beside it.
 *
 * All are read off the room each chart of the widget gets, and a chart on a
 * page that can grow has all it needs.
 */
export interface ChartRoom {
  isShort: boolean;
  isVeryShort: boolean;
  isNarrow: boolean;
}

export const ROOMY_CHART: ChartRoom = {
  isShort: false,
  isVeryShort: false,
  isNarrow: false,
};

/*
 * What a widget needs to draw a chart's title and all of its series'
 * controls, and still have a plot between them. In a chart under 600px wide
 * the controls take more lines, and the chart needs more height for them:
 * three rows of a wide screen's board have it at six columns, not at four.
 */
export const SHORT_CHART_HEIGHT_IN_PX: number = 320;
export const SHORT_CHART_HEIGHT_WITH_STACKED_CONTROLS_IN_PX: number = 360;
export const STACKED_CONTROLS_CHART_WIDTH_IN_PX: number = 600;

// Less than three of a dashboard's rows on a laptop.
export const VERY_SHORT_CHART_HEIGHT_IN_PX: number = 230;

/*
 * Four of a dashboard's twelve columns on a laptop, three on a wider screen,
 * and a phone's width.
 */
export const NARROW_CHART_WIDTH_IN_PX: number = 320;

export const getChartRoom: (data: {
  // The box the charts share, one under the other. None: they can grow.
  heightInPx: number | undefined;
  widthInPx: number | undefined;
  chartCount: number;
}) => ChartRoom = (data: {
  heightInPx: number | undefined;
  widthInPx: number | undefined;
  chartCount: number;
}): ChartRoom => {
  const heightPerChart: number =
    (data.heightInPx ?? Number.POSITIVE_INFINITY) /
    Math.max(data.chartCount, 1);
  const width: number = data.widthInPx ?? Number.POSITIVE_INFINITY;

  return {
    isShort:
      heightPerChart <
      (width < STACKED_CONTROLS_CHART_WIDTH_IN_PX
        ? SHORT_CHART_HEIGHT_WITH_STACKED_CONTROLS_IN_PX
        : SHORT_CHART_HEIGHT_IN_PX),
    isVeryShort: heightPerChart < VERY_SHORT_CHART_HEIGHT_IN_PX,
    isNarrow: width < NARROW_CHART_WIDTH_IN_PX,
  };
};

/*
 * The room of the charts under it. ChartGroup says it, and the line, area
 * and bar charts read it: there is no prop for it on every chart between.
 */
export const ChartRoomContext: Context<ChartRoom> =
  createContext<ChartRoom>(ROOMY_CHART);

export const useChartRoom: () => ChartRoom = (): ChartRoom => {
  return useContext(ChartRoomContext);
};

/*
 * What a chart's axes take of it. Charts under one another on a page line up
 * by a value axis of one width, over a time axis with a blank band under its
 * labels. In little room each takes what its labels need, and the plot has
 * the rest.
 */
export interface ChartAxesRoom {
  minValueAxisWidthInPx: number;
  timeAxisHeightInPx: number;
  // Before the first point and after the last.
  timeAxisPaddingInPx: number;
  underTimeAxisInPx: number;
}

// Three digits, or two and their unit.
export const NARROW_VALUE_AXIS_WIDTH_IN_PX: number = 28;

export const TIME_AXIS_HEIGHT_IN_PX: number = 30;
export const SHORT_TIME_AXIS_HEIGHT_IN_PX: number = 22;

export const getChartAxesRoom: (room: ChartRoom) => ChartAxesRoom = (
  room: ChartRoom,
): ChartAxesRoom => {
  return {
    minValueAxisWidthInPx: room.isNarrow
      ? NARROW_VALUE_AXIS_WIDTH_IN_PX
      : Y_AXIS_WIDTH_IN_PX,
    timeAxisHeightInPx: room.isShort
      ? SHORT_TIME_AXIS_HEIGHT_IN_PX
      : TIME_AXIS_HEIGHT_IN_PX,
    timeAxisPaddingInPx: room.isNarrow ? 8 : 20,
    underTimeAxisInPx: room.isShort ? 0 : 24,
  };
};

/*
 * A legend kept to one line where a second would take the plot's height:
 * its entries (each shrink-0) keep their width and the line scrolls
 * sideways, with no scroll bar over what is under it.
 */
export const LEGEND_LINE_CLASS_NAME: string =
  "flex items-center gap-x-3 overflow-x-auto whitespace-nowrap [scrollbar-width:none] [&::-webkit-scrollbar]:hidden";
