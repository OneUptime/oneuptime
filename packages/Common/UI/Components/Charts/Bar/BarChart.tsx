import { BarChart } from "../ChartLibrary/BarChart/BarChart";
import {
  AvailableChartColorsKeys,
  ChartColorValue,
} from "../ChartLibrary/Utils/ChartColors";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useMemo,
} from "react";
import SeriesPoint from "../Types/SeriesPoints";
import { XAxis } from "../Types/XAxis/XAxis";
import YAxis, { OwnScaleYAxis, SecondYAxis } from "../Types/YAxis/YAxis";
import ChartDataPoint, {
  CHART_DATA_POINT_X_AXIS_KEY,
} from "../ChartLibrary/Types/ChartDataPoint";
import FormattedReferenceRegion from "../ChartLibrary/Types/FormattedReferenceRegion";
import FormattedTimeReferenceLine from "../ChartLibrary/Types/FormattedTimeReferenceLine";
import DataPointUtil from "../Utils/DataPoint";
import TimeAnnotationUtil from "../Utils/TimeAnnotation";
import ChartReferenceLineProps from "../Types/ReferenceLineProps";
import ChartReferenceRegionProps from "../Types/ReferenceRegionProps";
import ChartTimeReferenceLineProps from "../Types/TimeReferenceLineProps";
import XAxisType from "../Types/XAxis/XAxisType";
import { getTimeAxisTickInterval } from "../Utils/TimeAxisTicks";
import { LegendGrowth, useLegendGrowth } from "../Utils/UseLegendGrowth";
import NoDataMessage from "../ChartGroup/NoDataMessage";
import { ChartValueAxes, getChartValueAxes } from "../Utils/ValueAxes";
import {
  ChartAxesRoom,
  getChartAxesRoom,
  useChartRoom,
} from "../ChartGroup/ChartRoom";
import { ChartOwnScale } from "../ChartLibrary/Utils/SecondYAxis";
import Dictionary from "../../../../Types/Dictionary";
import {
  ChartTimeRangeZoomContextValue,
  ChartTimeRangeZoomHandlers,
  resolveChartTimeRangeZoom,
  useChartTimeRangeZoom,
} from "../TimeRangeZoom/TimeRangeZoomContext";

export const BarChartPalette: Array<AvailableChartColorsKeys> = [
  "indigo",
  "rose",
  "emerald",
  "amber",
  "cyan",
  "gray",
  "pink",
  "lime",
  "fuchsia",
];

export interface ComponentProps {
  data: Array<SeriesPoint>;
  xAxis: XAxis;
  yAxis: YAxis;
  sync: boolean;
  heightInPx?: number | undefined;
  referenceLines?: Array<ChartReferenceLineProps> | undefined;
  /*
   * Time-anchored annotations: vertical event markers and shaded regions.
   * Dates are snapped onto the categorical x-axis buckets; annotations
   * outside the charted window are dropped (regions clamp to the edge).
   */
  timeReferenceLines?: Array<ChartTimeReferenceLineProps> | undefined;
  referenceRegions?: Array<ChartReferenceRegionProps> | undefined;
  showLegend?: boolean | undefined;
  /*
   * A chart drawn at a fixed heightInPx keeps its plot that tall when its
   * legend wraps onto more lines than one: it grows by those lines, instead
   * of taking them from the plot (UseLegendGrowth, issues #6562, #7125).
   * Three long series names on a phone took a 176px card chart's plot from
   * 78px down to 30px (Product Analytics' Active users). false keeps the
   * height heightInPx gives, the legend's lines coming out of it: for a
   * chart that has to fit a box of its own size (a dashboard widget).
   */
  growsWhenLegendWraps?: boolean | undefined;
  /*
   * Optional per-series color override. Each entry may be a named palette key
   * or a raw hex string. When provided (and non-empty), it replaces the
   * default BarChartPalette so callers can assign custom colors; the array is
   * indexed by series position (index % length), matching the default palette.
   */
  colors?: Array<ChartColorValue> | undefined;
  /*
   * When provided, the chart supports drag-to-select: dragging across bars
   * calls back with the [start, end) of the time they cover. Left unset,
   * the chart zooms the enclosing page instead, when the page offers that
   * (TimeRangeZoomScope).
   */
  onTimeRangeSelect?: ((startTime: Date, endTime: Date) => void) | undefined;
  /*
   * Double-click on the plot: undoes whatever drag-to-select produced, on
   * this chart or a neighbouring one. Supply it only when a reset is
   * actually possible.
   */
  onTimeRangeReset?: (() => void) | undefined;
  /*
   * Keeps this chart out of drag-to-zoom altogether, including the page's:
   * for a chart whose window is not the page's time range.
   */
  disableTimeRangeZoom?: boolean | undefined;
  /*
   * The series' bars one on top of another in each bucket rather than side
   * by side: for series that split one total between them - a day's spend
   * that is final, and one still being reported - so each bucket keeps one
   * bar at its place.
   */
  stacked?: boolean | undefined;
  /*
   * A second value axis, on the right, for the series it names (issue
   * #10042): bytes overlaid on a chart in percent. Each axis is as wide as
   * its own ticks, and the tooltip writes a series' values as its axis does.
   */
  secondYAxis?: SecondYAxis | undefined;
  /*
   * Scales of their own, with no axis drawn, for the series each names
   * (issue #10080): an overlaid query in a unit neither axis can say. Each
   * series' line keeps its shape, the axes keep theirs, and the tooltip
   * writes its values with its scale's formatter.
   */
  ownScaleYAxes?: Array<OwnScaleYAxis> | undefined;
  /*
   * How the tooltip writes a series' values, by its name, for a series whose
   * unit is neither axis's. Left out, a series' values are written as the
   * axis it is drawn against writes its ticks.
   */
  seriesValueFormatters?: Dictionary<(value: number) => string> | undefined;
}

export interface BarInternalProps extends ComponentProps {
  syncid: string;
}

const BarChartElement: FunctionComponent<BarInternalProps> = (
  props: BarInternalProps,
): ReactElement => {
  const [records, setRecords] = React.useState<Array<ChartDataPoint>>([]);
  // Taller by the legend's extra lines, unless it must fit its box.
  const legendGrowth: LegendGrowth = useLegendGrowth({
    heightInPx: props.heightInPx,
    growsWhenLegendWraps: props.growsWhenLegendWraps,
    showLegend: props.showLegend,
  });

  /*
   * Drag-to-zoom: the host's own handlers, or else the enclosing page's
   * (TimeRangeZoomScope), so a drag here retimes every chart on the page.
   */
  const pageZoom: ChartTimeRangeZoomContextValue | null =
    useChartTimeRangeZoom();
  const timeRangeZoom: ChartTimeRangeZoomHandlers = resolveChartTimeRangeZoom({
    onTimeRangeSelect: props.onTimeRangeSelect,
    onTimeRangeReset: props.onTimeRangeReset,
    isTimeAxis:
      props.xAxis.options.type === XAxisType.Time ||
      props.xAxis.options.type === XAxisType.Date,
    disableTimeRangeZoom: props.disableTimeRangeZoom,
    pageZoom: pageZoom,
  });

  const categories: Array<string> = props.data.map((item: SeriesPoint) => {
    return item.seriesName;
  });

  useEffect(() => {
    const records: Array<ChartDataPoint> = DataPointUtil.getChartDataPoints({
      seriesPoints: props.data || [],
      xAxis: props.xAxis,
      yAxis: props.yAxis,
    });

    setRecords(records);
  }, [props.data]);

  // Snap time annotations onto the categorical x-axis bucket labels
  const formattedTimeReferenceLines: Array<FormattedTimeReferenceLine> =
    useMemo(() => {
      if (!props.timeReferenceLines || props.timeReferenceLines.length === 0) {
        return [];
      }
      return TimeAnnotationUtil.formatTimeReferenceLines({
        timeReferenceLines: props.timeReferenceLines,
        xAxis: props.xAxis,
        // Same series the rows were built from — keeps marker indexes aligned.
        seriesPoints: props.data || [],
      });
    }, [props.timeReferenceLines, props.xAxis, props.data]);

  const formattedReferenceRegions: Array<FormattedReferenceRegion> =
    useMemo(() => {
      if (!props.referenceRegions || props.referenceRegions.length === 0) {
        return [];
      }
      return TimeAnnotationUtil.formatReferenceRegions({
        referenceRegions: props.referenceRegions,
        xAxis: props.xAxis,
        // Same series the rows were built from — keeps region indexes aligned.
        seriesPoints: props.data || [],
      });
    }, [props.referenceRegions, props.xAxis, props.data]);

  /*
   * The value axis is as wide as the widest tick it draws, and never under
   * the 64 pixels it always had: a tick too wide for it broke over two
   * lines and was cut at the card's edge (YAxisWidth, #8049). A second axis
   * is measured over its own series, and the first over the rest. A narrow
   * chart has no 64 pixels to keep for short ticks (ChartRoom).
   */
  const { minValueAxisWidthInPx }: ChartAxesRoom =
    getChartAxesRoom(useChartRoom());
  const valueAxes: ChartValueAxes = useMemo(() => {
    return getChartValueAxes({
      data: props.data,
      yAxis: props.yAxis,
      secondYAxis: props.secondYAxis,
      ownScaleYAxes: props.ownScaleYAxes,
      minWidthInPx: minValueAxisWidthInPx,
    });
  }, [
    props.data,
    props.yAxis,
    props.secondYAxis,
    props.ownScaleYAxes,
    minValueAxisWidthInPx,
  ]);
  const yAxisWidthInPx: number = valueAxes.firstYAxisWidthInPx;

  const hasNoData: boolean =
    !props.data ||
    props.data.length === 0 ||
    props.data.every((series: SeriesPoint) => {
      return series.data.length === 0;
    });

  return (
    <div
      /*
       * `isolate` opens a stacking context so the recharts tooltip's
       * z-index competes only inside this chart — without it the tooltip
       * (zIndex 10, pinned to the chart's top edge) ties with the app
       * header's sticky z-10 in the root context and paints over the
       * navbar on half-scrolled charts.
       */
      className="relative isolate flex flex-1"
      style={
        legendGrowth.chartHeightInPx
          ? { height: `${legendGrowth.chartHeightInPx}px` }
          : undefined
      }
    >
      <BarChart
        data={records}
        tickGap={30}
        // A day axis labels its first and last day (TimeAxisTicks, #7126).
        intervalType={getTimeAxisTickInterval(props.xAxis)}
        onLegendExtraRowsHeightChange={
          legendGrowth.onLegendExtraRowsHeightChange
        }
        index={CHART_DATA_POINT_X_AXIS_KEY}
        categories={categories}
        type={props.stacked ? "stacked" : "default"}
        colors={
          props.colors && props.colors.length > 0
            ? props.colors
            : BarChartPalette
        }
        valueFormatter={props.yAxis.options.formatter || undefined}
        // A duration axis steps in natural units of time (issue #10118).
        valueDurationUnitInSeconds={props.yAxis.options.durationUnitInSeconds}
        showTooltip={true}
        showLegend={props.showLegend !== false}
        yAxisWidth={yAxisWidthInPx}
        syncid={props.sync ? props.syncid : undefined}
        onValueChange={() => {}}
        referenceLines={props.referenceLines}
        formattedTimeReferenceLines={
          formattedTimeReferenceLines.length > 0
            ? formattedTimeReferenceLines
            : undefined
        }
        formattedReferenceRegions={
          formattedReferenceRegions.length > 0
            ? formattedReferenceRegions
            : undefined
        }
        onTimeRangeSelect={timeRangeZoom.onTimeRangeSelect}
        onTimeRangeReset={timeRangeZoom.onTimeRangeReset}
        /*
         * Bars stand on zero on both axes, as the first axis's always have:
         * the axis's own lower and upper ends are not read here.
         */
        secondYAxis={
          valueAxes.secondYAxis
            ? {
                ...valueAxes.secondYAxis,
                autoMinValue: false,
                minValue: undefined,
                maxValue: undefined,
              }
            : undefined
        }
        // Bars stand on zero on their own scales too.
        ownScales={valueAxes.ownScales.map(
          (ownScale: ChartOwnScale): ChartOwnScale => {
            return {
              ...ownScale,
              autoMinValue: false,
              minValue: undefined,
              maxValue: undefined,
            };
          },
        )}
        categoryValueFormatters={props.seriesValueFormatters}
      />
      {hasNoData && <NoDataMessage />}
    </div>
  );
};

export default BarChartElement;
