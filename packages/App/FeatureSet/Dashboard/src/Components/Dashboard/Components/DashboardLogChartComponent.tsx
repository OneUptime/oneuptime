import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import ChartSkeleton from "Common/UI/Components/Skeleton/ChartSkeleton";
import {
  Area,
  AreaChart,
  Bar,
  BarChart,
  CartesianGrid,
  Line,
  LineChart,
  ReferenceArea,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import DashboardLogChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardLogChartComponent";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import { RangeStartAndEndDateTimeUtil } from "Common/Types/Time/RangeStartAndEndDateTime";
import API from "Common/UI/Utils/API/API";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import { APP_API_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import DashboardWidgetError from "./DashboardWidgetError";
import DashboardWidgetEmpty from "./DashboardWidgetEmpty";
import IconProp from "Common/Types/Icon/IconProp";
import WidgetPlaceholder from "./WidgetPlaceholder";
import JSONFunctions from "Common/Types/JSONFunctions";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import HistogramTooltip from "Common/UI/Components/LogsViewer/components/HistogramTooltip";
import {
  SeverityColor,
  getSeverityColor,
} from "Common/UI/Components/LogsViewer/components/severityColors";
import { DashboardBaseComponentProps } from "./DashboardBaseComponent";
import {
  LogHistogramBucket,
  LogChartTimeRange,
  buildLogHistogramRequest,
  formatLogChartTickTime,
  formatLogCount,
  pivotLogHistogramBuckets,
  resolveLogChartType,
} from "./LogChartData";
import DashboardResourceList from "../Utils/DashboardResourceList";
import DashboardChartType from "Common/Types/Dashboard/Chart/ChartType";
import { HistogramRangeSelectionState } from "Common/UI/Components/Charts/Utils/useHistogramRangeSelection";
import DashboardWidgetTimeRangeZoom, {
  DashboardWidgetTimeRangeZoomHandlers,
} from "../Utils/DashboardWidgetTimeRangeZoom";
import useDashboardHistogramZoom from "../Utils/UseDashboardHistogramZoom";
import DashboardWidgetZoomHint from "./DashboardWidgetZoomHint";
import {
  DashboardWidgetRoom,
  useDashboardWidgetRoom,
} from "./DashboardWidgetRoom";
import {
  NARROW_VALUE_AXIS_WIDTH_IN_PX,
  SHORT_TIME_AXIS_HEIGHT_IN_PX,
  TIME_AXIS_HEIGHT_IN_PX,
} from "Common/UI/Components/Charts/ChartGroup/ChartRoom";
import {
  getChartRowValues,
  getYAxisWidthForValuesInPx,
} from "Common/UI/Components/Charts/Utils/YAxisWidth";
import DashboardChartTitle from "./DashboardChartTitle";
import DashboardChartLegend, {
  DashboardChartLegendEntry,
} from "./DashboardChartLegend";

export interface ComponentProps extends DashboardBaseComponentProps {
  component: DashboardLogChartComponent;
}

const DashboardLogChartComponentElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { isShort, isNarrow }: DashboardWidgetRoom = useDashboardWidgetRoom();
  // Its ticks are the reader's dates and figures: drawn again as those change.
  const translator: Translator = useTranslator();
  const [buckets, setBuckets] = useState<Array<LogHistogramBucket>>([]);
  const [chartTimeRange, setChartTimeRange] =
    useState<LogChartTimeRange | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const requestSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const fetchData: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestSequence: number = ++requestSequenceRef.current;
      const isStale: () => boolean = (): boolean => {
        return requestSequence !== requestSequenceRef.current;
      };

      setIsLoading(true);

      if (DashboardResourceList.isPublic()) {
        setBuckets([]);
        setChartTimeRange(null);
        setIsLoading(false);
        setError("Log charts are not available on public dashboards.");
        return;
      }

      const startAndEndDate: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(
          props.dashboardStartAndEndDate,
        );

      if (!startAndEndDate.startValue || !startAndEndDate.endValue) {
        setIsLoading(false);
        setError("Please select a valid start and end date.");
        return;
      }

      try {
        const requestData: JSONObject = buildLogHistogramRequest({
          arguments: props.component.arguments,
          startTime: startAndEndDate.startValue,
          endTime: startAndEndDate.endValue,
          variables: props.variables,
        });

        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/logs/histogram",
            ),
            data: requestData,
            headers: {
              ...ModelAPI.getCommonHeaders(),
            },
          });

        if (response instanceof HTTPErrorResponse) {
          throw response;
        }
        if (isStale()) {
          return;
        }

        setBuckets(
          (response.data["buckets"] ||
            []) as unknown as Array<LogHistogramBucket>,
        );
        setChartTimeRange({
          startTime: startAndEndDate.startValue,
          endTime: startAndEndDate.endValue,
          bucketSizeInMinutes: Number(requestData["bucketSizeInMinutes"]),
        });
        setError(null);
      } catch (err: unknown) {
        if (isStale()) {
          return;
        }
        setBuckets([]);
        setChartTimeRange(null);
        setError(API.getFriendlyErrorMessage(err as Error));
      }

      if (!isStale()) {
        setIsLoading(false);
      }
    }, [
      props.dashboardStartAndEndDate,
      props.component.arguments.severityFilters,
      props.component.arguments.bodyContains,
      props.component.arguments.attributeFilters,
      props.component.arguments.attributeFilterQuery,
      props.variables,
    ]);

  useEffect(() => {
    void fetchData();
  }, [fetchData, props.refreshTick]);

  const { pivotedData, severities } = useMemo(() => {
    return pivotLogHistogramBuckets(buckets, chartTimeRange || undefined);
  }, [buckets, chartTimeRange]);

  /*
   * Drag-to-zoom retimes the whole board, the gesture every time-series
   * panel on it answers to: the window goes up to the dashboard shell and
   * comes back down as dashboardStartAndEndDate, which refetches this
   * histogram with it. None in edit mode; the reset only while zoomed.
   */
  const timeRangeZoom: DashboardWidgetTimeRangeZoomHandlers =
    DashboardWidgetTimeRangeZoom.getHandlers(props);

  const selection: HistogramRangeSelectionState = useDashboardHistogramZoom({
    zoom: timeRangeZoom,
    fetchedWindow: chartTimeRange,
  });

  // The one condition the plot is drawn on; the hint reads it too.
  const isChartShown: boolean = !error && pivotedData.length > 0;

  /*
   * recharts sets cursor: default inline on its own wrapper, so a crosshair
   * class on the box around the chart never shows over the plot. The chart
   * root takes it as a style instead, and only while a drag can zoom.
   */
  const chartCursor: { style?: React.CSSProperties } =
    timeRangeZoom.onTimeRangeSelect ? { style: { cursor: "crosshair" } } : {};

  const includeDateInTicks: boolean = Boolean(
    chartTimeRange &&
      chartTimeRange.endTime.getTime() - chartTimeRange.startTime.getTime() >
        24 * 60 * 60 * 1000,
  );
  const chartType: DashboardChartType = resolveLogChartType(
    props.component.arguments.chartType,
  );

  // In a narrow widget the axis is as wide as its figures, no wider.
  const yAxisWidth: number = useMemo(() => {
    return isNarrow
      ? getYAxisWidthForValuesInPx({
          values: getChartRowValues(pivotedData, severities, {
            isStacked: true,
          }),
          formatter: formatLogCount,
          minWidthInPx: NARROW_VALUE_AXIS_WIDTH_IN_PX,
        })
      : 56;
  }, [isNarrow, pivotedData, severities, translator.language]);

  const sharedChartElements: ReactElement = (
    <>
      <CartesianGrid
        strokeDasharray="none"
        stroke="var(--ou-chart-grid, #f1f5f9)"
        vertical={false}
      />
      <XAxis
        dataKey="time"
        tickFormatter={(time: string): string => {
          return formatLogChartTickTime(time, includeDateInTicks);
        }}
        tick={{ fontSize: 10, fill: "var(--ou-chart-tick, #94a3b8)" }}
        axisLine={{ stroke: "var(--ou-chart-grid, #e2e8f0)" }}
        tickLine={false}
        minTickGap={40}
        interval="preserveStartEnd"
        dy={4}
        height={isShort ? SHORT_TIME_AXIS_HEIGHT_IN_PX : TIME_AXIS_HEIGHT_IN_PX}
      />
      <YAxis
        tick={{ fontSize: 10, fill: "var(--ou-chart-tick, #94a3b8)" }}
        axisLine={false}
        tickLine={false}
        width={yAxisWidth}
        allowDecimals={false}
        tickFormatter={formatLogCount}
      />
      {/*
       * Pinned shut for the length of a drag: it would otherwise sit over
       * the very bars the reader is picking a window from. Dropping the
       * prop hands control back to recharts once the drag ends.
       */}
      <Tooltip
        content={<HistogramTooltip />}
        cursor={
          chartType === DashboardChartType.Bar
            ? { fill: "rgba(99,102,241,0.06)" }
            : {
                stroke: "rgba(99,102,241,0.45)",
                strokeWidth: 1,
                strokeDasharray: "3 3",
              }
        }
        {...(selection.isDragging ? { active: false } : {})}
      />
    </>
  );

  // The window a drag in progress has covered so far.
  const selectionBand: ReactElement | null =
    selection.selectionStart && selection.selectionEnd ? (
      <ReferenceArea
        x1={selection.selectionStart}
        x2={selection.selectionEnd}
        fill="rgba(99,102,241,0.12)"
        stroke="rgba(99,102,241,0.5)"
        strokeWidth={1}
      />
    ) : null;

  const syncProps: { syncId?: string } = props.chartSyncId
    ? { syncId: props.chartSyncId }
    : {};

  const renderChart: () => ReactElement = (): ReactElement => {
    const margin: { top: number; right: number; bottom: number; left: number } =
      { top: 6, right: 12, bottom: 2, left: 0 };

    if (chartType === DashboardChartType.Line) {
      return (
        <LineChart
          data={pivotedData}
          margin={margin}
          {...syncProps}
          onMouseDown={selection.onMouseDown}
          {...selection.chartRootProps}
          onMouseMove={selection.onMouseMove}
          onMouseUp={selection.onMouseUp}
          {...chartCursor}
        >
          {sharedChartElements}
          {severities.map((severity: string) => {
            return (
              <Line
                key={severity}
                dataKey={severity}
                stroke={getSeverityColor(severity).fill}
                strokeWidth={1.75}
                dot={false}
                connectNulls={true}
                isAnimationActive={false}
              />
            );
          })}
          {selectionBand}
        </LineChart>
      );
    }

    if (chartType === DashboardChartType.Area) {
      return (
        <AreaChart
          data={pivotedData}
          margin={margin}
          {...syncProps}
          onMouseDown={selection.onMouseDown}
          {...selection.chartRootProps}
          onMouseMove={selection.onMouseMove}
          onMouseUp={selection.onMouseUp}
          {...chartCursor}
        >
          {sharedChartElements}
          {severities.map((severity: string) => {
            const fill: string = getSeverityColor(severity).fill;
            return (
              <Area
                key={severity}
                dataKey={severity}
                stackId="severity"
                stroke={fill}
                strokeWidth={1.5}
                fill={fill}
                fillOpacity={0.28}
                dot={false}
                connectNulls={true}
                isAnimationActive={false}
              />
            );
          })}
          {selectionBand}
        </AreaChart>
      );
    }

    return (
      <BarChart
        data={pivotedData}
        margin={margin}
        barCategoryGap="18%"
        barGap={0}
        {...syncProps}
        onMouseDown={selection.onMouseDown}
        {...selection.chartRootProps}
        onMouseMove={selection.onMouseMove}
        onMouseUp={selection.onMouseUp}
        {...chartCursor}
      >
        {sharedChartElements}
        {severities.map((severity: string, index: number) => {
          return (
            <Bar
              key={severity}
              dataKey={severity}
              stackId="severity"
              fill={getSeverityColor(severity).fill}
              radius={
                index === severities.length - 1 ? [3, 3, 0, 0] : [0, 0, 0, 0]
              }
              isAnimationActive={false}
              maxBarSize={28}
            />
          );
        })}
        {selectionBand}
      </BarChart>
    );
  };

  return (
    <div className="group/zoomhint relative flex h-full w-full flex-col">
      {props.component.arguments.title && (
        <DashboardChartTitle
          title={props.component.arguments.title}
          zoom={timeRangeZoom}
          isChartShown={isChartShown}
        />
      )}

      {severities.length > 0 && (
        <DashboardChartLegend
          entries={severities.map(
            (severity: string): DashboardChartLegendEntry => {
              const color: SeverityColor = getSeverityColor(severity);

              return {
                key: severity,
                label: color.label || severity,
                color: color.fill,
              };
            },
          )}
        />
      )}

      {/*
       * The double-click lands here rather than on the chart so that it also
       * works on the "No logs" state: a zoom into a quiet stretch leaves no
       * bars to double-click, and the way back should be where the pointer
       * already is. It does nothing unless the board is zoomed, and while it
       * is armed the words in here are not selectable: a double-click on
       * text would also select a word.
       */}
      <div
        className={`min-h-0 flex-1 ${
          timeRangeZoom.onTimeRangeReset ? "select-none" : ""
        }`}
        onDoubleClick={selection.onDoubleClick}
      >
        {isLoading && buckets.length === 0 && (
          <div className="flex h-full items-center justify-center">
            <ChartSkeleton hasLegend={false} fillsHeight={true} />
          </div>
        )}
        {!isLoading &&
          error &&
          /*
           * A public dashboard reads no logs: the widget says so, quietly,
           * where its data would be - as every widget it cannot draw does.
           */
          (DashboardResourceList.isPublic() ? (
            <WidgetPlaceholder icon={IconProp.Logs} message={error} />
          ) : (
            <DashboardWidgetError icon={IconProp.Logs} error={error} />
          ))}
        {/*
         * Nothing in the window: the widget's icon over the shared no-data
         * line (#8038), inside the box that still takes the double-click.
         */}
        {!isLoading && !error && pivotedData.length === 0 && (
          <DashboardWidgetEmpty
            icon={IconProp.Logs}
            message="No logs for the selected time range and filters"
          />
        )}
        {isChartShown && (
          /*
           * Dimmed, not replaced, while a new window loads: a zoom refetches
           * straight away, and the bars the reader just dragged across
           * should stay put (and double-clickable) until the answer lands.
           */
          <div
            className={`h-full w-full ${
              timeRangeZoom.onTimeRangeSelect
                ? "cursor-crosshair select-none"
                : ""
            }`}
            style={{
              opacity: isLoading ? 0.5 : 1,
              transition: "opacity 0.2s ease-in-out",
            }}
          >
            <ResponsiveContainer width="100%" height="100%">
              {renderChart()}
            </ResponsiveContainer>
          </div>
        )}
      </div>

      {/*
       * Untitled, which is how a new widget starts, there is no header row
       * for the hint, and adding one would take height from a small widget
       * for a line shown only on hover. It floats over the top corner
       * instead: after the chart, so the chart does not paint over it, and
       * it never takes the pointer from the chart beneath.
       */}
      {!props.component.arguments.title && (
        <DashboardWidgetZoomHint
          zoom={timeRangeZoom}
          isChartShown={isChartShown}
          className="absolute right-1 top-0"
        />
      )}
    </div>
  );
};

function arePropsEqual(prev: ComponentProps, next: ComponentProps): boolean {
  if (
    prev.componentId.toString() !== next.componentId.toString() ||
    prev.refreshTick !== next.refreshTick ||
    prev.isEditMode !== next.isEditMode ||
    prev.isSelected !== next.isSelected ||
    prev.chartSyncId !== next.chartSyncId ||
    !DashboardWidgetTimeRangeZoom.isSameZoom(prev, next) ||
    prev.dashboardComponentWidthInPx !== next.dashboardComponentWidthInPx ||
    prev.dashboardComponentHeightInPx !== next.dashboardComponentHeightInPx
  ) {
    return false;
  }

  if (
    !JSONFunctions.deepEqual(
      prev.dashboardStartAndEndDate,
      next.dashboardStartAndEndDate,
    )
  ) {
    return false;
  }

  return (
    JSONFunctions.deepEqual(
      prev.component.arguments,
      next.component.arguments,
    ) && JSONFunctions.deepEqual(prev.variables, next.variables)
  );
}

export default React.memo(DashboardLogChartComponentElement, arePropsEqual);
