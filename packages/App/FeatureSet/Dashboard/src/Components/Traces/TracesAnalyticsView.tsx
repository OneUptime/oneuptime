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
import API from "Common/UI/Utils/API/API";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import URL from "Common/Types/API/URL";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import Timezone from "Common/Types/Timezone";
import {
  formatHistogramTick,
  getHistogramRequestTimezone,
  isDayBar,
  readHistogramBucketTimezone,
} from "Common/UI/Components/Charts/Utils/HistogramDayBars";
import { APP_API_URL } from "Common/UI/Config";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import OneUptimeDate from "Common/Types/Date";
import { formatTickTime, formatTooltipLabel } from "./TraceTimeFormat";
import {
  TRACE_SPAN_TYPE_OPTIONS,
  TraceSpanType,
  TraceSpanTypeOption,
  getTraceSpanTypeDescriptions,
  parseTraceSpanType,
} from "Common/Types/Telemetry/TraceSpanType";
import {
  FacetHelp,
  buildFacetHelp,
} from "Common/UI/Components/TelemetryViewer/FacetHelp";
import FacetHelpButton from "Common/UI/Components/TelemetryViewer/components/FacetHelpButton";
import AnalyticsQueryPicker from "Common/UI/Components/TelemetryViewer/components/AnalyticsQueryPicker";
import {
  AnalyticsChartType,
  getChartFields,
  isFieldNeeded,
  isSecondFieldOffered,
} from "Common/UI/Components/TelemetryViewer/AnalyticsChart";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { TelemetryEntityNameMap } from "Common/UI/Utils/Telemetry/TelemetryEntityNames";
import useTelemetryEntityNames from "Common/UI/Utils/Telemetry/UseTelemetryEntityNames";
import {
  TraceAnalyticsPivotedRow,
  buildTraceAnalyticsValueLabels,
  collectTraceAnalyticsEntityIds,
  getTraceAnalyticsStatusColor,
  pivotTraceAnalyticsTimeseries,
} from "./TracesEntityDisplay";
import useHistogramRangeSelection, {
  HistogramRangeSelectionState,
} from "Common/UI/Components/Charts/Utils/useHistogramRangeSelection";
import {
  ChartTimeRangeZoomContextValue,
  ChartTimeRangeZoomHandlers,
  resolveChartTimeRangeZoom,
  useChartTimeRangeZoom,
} from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import {
  formatReaderNumber,
  getReaderNumberLocale,
} from "Common/Types/DateLanguage";
import {
  formatCount as formatTraceChartCount,
  formatDurationMsInLanguage,
} from "../Dashboard/Components/TraceChartData";
import {
  getChartRowValues,
  getYAxisWidthForValuesInPx,
} from "Common/UI/Components/Charts/Utils/YAxisWidth";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";

interface TimeseriesRow {
  time: string;
  value: number;
  groupValues: Record<string, string>;
}

interface TopItem {
  value: string;
  metricValue: number;
  count: number;
}

interface TableRow {
  groupValues: Record<string, string>;
  count: number;
  errorCount: number;
  avgDurationMs: number;
  p50DurationMs: number;
  p90DurationMs: number;
  p95DurationMs: number;
  p99DurationMs: number;
  minDurationMs: number;
  maxDurationMs: number;
}

export interface TraceAnalyticsState {
  metric: string;
  groupBy: Array<string>;
}

export interface TracesAnalyticsViewProps {
  /*
   * The shared aggregation filter payload from TracesViewer — the exact
   * object the histogram/facets requests use (startTime, endTime, rootOnly,
   * span name / attribute / service filters). Every explorer filter applies
   * to the analytics automatically.
   */
  baseFilters: JSONObject;
  attributeKeys: Array<string>;
  serviceNameMap: Record<string, string>;
  /*
   * When provided, renders a "Create metric…" action that hands the current
   * analysis (metric + group-by) to the caller — used to prefill a Trace
   * Recording Rule so the analysis persists as a queryable metric.
   */
  onCreateMetric?: ((state: TraceAnalyticsState) => void) | undefined;
  // Bump to force a refetch (toolbar Refresh button).
  refreshTick?: number | undefined;
  /*
   * Drag-to-zoom for the timeseries chart. Without these the chart zooms
   * whatever the enclosing traces viewer offers — the same zoom its volume
   * histogram uses — so a drag here retimes the whole viewer, and a
   * double-click (or "Reset zoom" beside the picker) puts it back.
   */
  onTimeRangeSelect?: ((startTime: Date, endTime: Date) => void) | undefined;
  // Set only while there is a zoom to undo: it holds single clicks open.
  onTimeRangeReset?: (() => void) | undefined;
  /*
   * Which spans the analysis covers - the explorer's Span Type (Entry, Root
   * or All spans), already in baseFilters. Shown and changed here because
   * the sidebar that holds it is hidden in this view. Both or neither.
   */
  spanType?: TraceSpanType | undefined;
  onSpanTypeChange?: ((spanType: TraceSpanType) => void) | undefined;
}

/*
 * What each Span Type choice is, for the (i) beside its select: the
 * sentences the sidebar's Span Type says (Types/Telemetry/TraceSpanType),
 * each under its choice's name, in the reader's language.
 */
const SPAN_TYPE_HELP: FacetHelp | undefined = buildFacetHelp({
  valueDescriptionMap: getTraceSpanTypeDescriptions(),
  values: [],
  valueDisplayMap: Object.fromEntries(
    TRACE_SPAN_TYPE_OPTIONS.map(
      (option: TraceSpanTypeOption): [string, string] => {
        return [option.value, option.label];
      },
    ),
  ),
});

export const TRACES_ANALYTICS_TIMESERIES_TEST_ID: string =
  "traces-analytics-timeseries";
export const TRACES_ANALYTICS_ZOOM_HINT_TEST_ID: string =
  "traces-analytics-zoom-hint";

const CHART_COLORS: Array<string> = [
  "#6366f1",
  "#ec4899",
  "#10b981",
  "#f59e0b",
  "#06b6d4",
  "#8b5cf6",
  "#f43f5e",
  "#14b8a6",
  "#64748b",
  "#84cc16",
];

const CHART_COLORS_MUTED: Array<string> = [
  "rgba(99,102,241,0.15)",
  "rgba(236,72,153,0.15)",
  "rgba(16,185,129,0.15)",
  "rgba(245,158,11,0.15)",
  "rgba(6,182,212,0.15)",
  "rgba(139,92,246,0.15)",
  "rgba(244,63,94,0.15)",
  "rgba(20,184,166,0.15)",
  "rgba(100,116,139,0.15)",
  "rgba(132,204,22,0.15)",
];

const METRIC_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "count", label: "Request Count" },
  { value: "errorCount", label: "Error Count" },
  { value: "avgDuration", label: "Avg Response Time" },
  { value: "p50Duration", label: "Median Response Time (P50)" },
  { value: "p90Duration", label: "P90 Response Time" },
  { value: "p95Duration", label: "P95 Response Time" },
  { value: "p99Duration", label: "P99 Response Time" },
  { value: "minDuration", label: "Min Response Time" },
  { value: "maxDuration", label: "Max Response Time" },
];

const DIMENSION_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "name", label: "Span Name" },
  { value: "primaryEntityId", label: "Service" },
  { value: "statusCode", label: "Status" },
  { value: "kind", label: "Span Kind" },
];

const TOP_LIST_LIMITS: Array<number> = [5, 10, 25, 50, 100];

function isDurationMetric(metric: string): boolean {
  return metric !== "count" && metric !== "errorCount";
}

/*
 * A duration as the trace widgets write it (TraceChartData), in the
 * reader's words on the chart's value axis, in its tooltip, its top list
 * and its table alike (issues #7418, #8349).
 */
export { formatDurationMsInLanguage };

/*
 * A count on the value axis, as the trace widgets write it: "1.5K" in the
 * page's digits and decimal sign ("1,5K", "۱٫۵K"), as the tooltip beside it
 * writes its counts (TraceChartData's formatCount).
 */
const formatCount: (value: number) => string = formatTraceChartCount;

function computeDefaultBucketSize(startTime: Date, endTime: Date): number {
  const diffMinutes: number =
    (endTime.getTime() - startTime.getTime()) / (1000 * 60);
  if (diffMinutes <= 60) {
    return 1;
  }
  if (diffMinutes <= 360) {
    return 5;
  }
  if (diffMinutes <= 1440) {
    return 15;
  }
  if (diffMinutes <= 10080) {
    return 60;
  }
  if (diffMinutes <= 43200) {
    return 360;
  }
  return 1440;
}

interface AnalyticsTooltipProps {
  active?: boolean;
  label?: string;
  payload?: Array<{ dataKey: string; value: number; color?: string }>;
  isDuration: boolean;
}

const AnalyticsTooltip: FunctionComponent<AnalyticsTooltipProps> = (
  props: AnalyticsTooltipProps,
): ReactElement | null => {
  const translator: Translator = useTranslator();

  if (!props.active || !props.payload || props.payload.length === 0) {
    return null;
  }

  return (
    <div className="rounded-lg border border-gray-200/80 bg-white/95 px-3.5 py-2.5 shadow-lg backdrop-blur-sm">
      <p className="mb-2 border-b border-gray-100 pb-2 font-mono text-xs font-medium text-gray-500">
        {formatTooltipLabel(props.label)}
      </p>
      <div className="space-y-1">
        {props.payload.map(
          (entry: { dataKey: string; value: number; color?: string }) => {
            return (
              <div
                key={entry.dataKey}
                className="flex items-center justify-between gap-8"
              >
                <div className="flex items-center gap-2">
                  <span
                    className="inline-block h-2.5 w-2.5 rounded-[3px]"
                    style={{ backgroundColor: entry.color || "#cbd5e1" }}
                  />
                  <span className="max-w-[260px] truncate text-xs text-gray-600">
                    {entry.dataKey}
                  </span>
                </div>
                <span className="font-mono text-xs font-semibold tabular-nums text-gray-800">
                  {getValueOrQuietDash(
                    props.isDuration
                      ? formatDurationMsInLanguage(entry.value, translator)
                      : entry.value.toLocaleString(getReaderNumberLocale()),
                    { isSmall: true },
                  )}
                </span>
              </div>
            );
          },
        )}
      </div>
    </div>
  );
};

/*
 * The table's columns after what its rows are grouped by: the ids of their
 * widths, and the English its headers are drawn from in the reader's
 * language, beside the columns of what the rows are split by - named as the
 * toolbar names them.
 */
const TRACES_ANALYTICS_METRIC_HEADERS: Array<string> = [
  translationKey("Requests"),
  translationKey("Errors"),
  translationKey("Avg"),
  translationKey("P50"),
  translationKey("P90"),
  translationKey("P95"),
  translationKey("P99"),
  translationKey("Min"),
  translationKey("Max"),
];

// A control's choice: what it sets, and the words it is drawn with.
interface SelectOption {
  value: string | number;
  label: string;
}

const TracesAnalyticsView: FunctionComponent<TracesAnalyticsViewProps> = (
  props: TracesAnalyticsViewProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  /*
   * The toolbar's own words - its captions, the charts, the measures, the
   * span fields to split by, None - in the reader's language. What it
   * draws as written: an attribute's key, the Span Type's choices (named
   * the same in every language, as the sidebar and the docs name them) and
   * the numbers of the Top control.
   */
  const translateOptions: (
    options: ReadonlyArray<SelectOption>,
  ) => Array<SelectOption> = (
    options: ReadonlyArray<SelectOption>,
  ): Array<SelectOption> => {
    return options.map((option: SelectOption): SelectOption => {
      return {
        value: option.value,
        label: translator.translateText(option.label) || option.label,
      };
    });
  };

  const [chartType, setChartType] = useState<AnalyticsChartType>("timeseries");
  const [metric, setMetric] = useState<string>("count");
  const [groupByFields, setGroupByFields] = useState<Array<string>>(["name"]);
  const [limit, setLimit] = useState<number>(10);

  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [timeseriesData, setTimeseriesData] = useState<Array<TimeseriesRow>>(
    [],
  );
  /*
   * How much time one timeseries bucket covers, as the request that
   * produced the rows on screen bucketed them. Kept next to the rows so a
   * refetch in flight cannot pair these points with another window's
   * width; it is what lets a click on one bucket zoom into it.
   */
  const [timeseriesBucketMs, setTimeseriesBucketMs] = useState<
    number | undefined
  >(undefined);
  /*
   * The zone the server cut the rows' day buckets in (bucketTimezone,
   * #7923), kept with them: a click on a day bar zooms to its next midnight.
   */
  const [timeseriesBucketTimezone, setTimeseriesBucketTimezone] = useState<
    Timezone | undefined
  >(undefined);
  const [topListData, setTopListData] = useState<Array<TopItem>>([]);
  const [tableData, setTableData] = useState<Array<TableRow>>([]);

  /*
   * Staleness guard: these aggregations can run for many seconds under
   * load; without a sequence check, an older slow response would clobber
   * the result of a newer query after the user changed the controls.
   */
  const requestSequenceRef: React.MutableRefObject<number> = useRef<number>(0);

  const isDuration: boolean = isDurationMetric(metric);

  const allDimensionOptions: Array<{ value: string; label: string }> =
    useMemo(() => {
      const attributeOptions: Array<{ value: string; label: string }> =
        props.attributeKeys
          .filter((attr: string) => {
            return !DIMENSION_OPTIONS.some((opt: { value: string }) => {
              return opt.value === attr;
            });
          })
          .map((attr: string) => {
            return { value: attr, label: attr };
          });

      // The span's own fields in the reader's language; an attribute as written.
      const spanFieldOptions: Array<{ value: string; label: string }> =
        DIMENSION_OPTIONS.map(
          (option: {
            value: string;
            label: string;
          }): { value: string; label: string } => {
            return {
              value: option.value,
              label: translator.translateText(option.label) || option.label,
            };
          },
        );

      return [...spanFieldOptions, ...attributeOptions];
    }, [props.attributeKeys, translator]);

  /*
   * Split by "Service", a group value is a span's primaryEntityId. The
   * server names Services itself, so an id that still arrives as an id is
   * normally a RUM application, a host or another non-Service entity —
   * resolve those so the legend, the top list and the table read as names
   * rather than UUIDs.
   */
  const unnamedEntityIds: Array<string> = useMemo(() => {
    return collectTraceAnalyticsEntityIds({
      rows: [...timeseriesData, ...tableData],
      topList: topListData,
      topListGroupKey: groupByFields[0] || "",
      serviceNameMap: props.serviceNameMap,
    });
  }, [
    timeseriesData,
    tableData,
    topListData,
    groupByFields,
    props.serviceNameMap,
  ]);

  const entityNames: TelemetryEntityNameMap =
    useTelemetryEntityNames(unnamedEntityIds);

  /*
   * Top list labels, unique per raw value: a Service "checkout" and a RUM
   * application "checkout" must not both read "checkout".
   */
  const topListLabels: Map<string, string> = useMemo(() => {
    return buildTraceAnalyticsValueLabels({
      key: groupByFields[0] || "",
      values: topListData.map((item: TopItem): string => {
        return item.value;
      }),
      serviceNameMap: props.serviceNameMap,
      entityNames,
      translator,
    });
  }, [
    topListData,
    groupByFields,
    props.serviceNameMap,
    entityNames,
    translator.language,
  ]);

  // Table cell labels, unique per raw value within each column.
  const tableColumnLabels: Map<string, Map<string, string>> = useMemo(() => {
    const byColumn: Map<string, Map<string, string>> = new Map();

    for (const key of Object.keys(tableData[0]?.groupValues || {})) {
      byColumn.set(
        key,
        buildTraceAnalyticsValueLabels({
          key,
          values: tableData.map((row: TableRow): string => {
            return row.groupValues[key] || "";
          }),
          serviceNameMap: props.serviceNameMap,
          entityNames,
          translator,
        }),
      );
    }

    return byColumn;
  }, [tableData, props.serviceNameMap, entityNames, translator.language]);

  /*
   * The table's columns as wide as a person makes them (Common's
   * Table/ColumnResize), after each row's number: what the rows are grouped
   * by, then the counts and durations, which are never cut.
   */
  const tableGroupKeys: Array<string> = Object.keys(
    tableData[0]?.groupValues || {},
  );
  const resizableColumns: ResizableColumns = useResizableColumns({
    tableKey: "traces-analytics-table",
    columns: [
      ...tableGroupKeys.map(
        (key: string, index: number): { id: string; cellNumber: number } => {
          return { id: `group:${key}`, cellNumber: index + 2 };
        },
      ),
      ...TRACES_ANALYTICS_METRIC_HEADERS.map(
        (title: string, index: number): { id: string; cellNumber: number } => {
          return {
            id: `metric:${title}`,
            cellNumber: tableGroupKeys.length + index + 2,
          };
        },
      ),
    ],
  });

  const fetchAnalytics: () => Promise<void> =
    useCallback(async (): Promise<void> => {
      const requestSequence: number = ++requestSequenceRef.current;
      const isStale: () => boolean = (): boolean => {
        return requestSequence !== requestSequenceRef.current;
      };
      try {
        setIsLoading(true);
        setError("");

        const startTime: Date = props.baseFilters["startTime"]
          ? OneUptimeDate.fromString(props.baseFilters["startTime"] as string)
          : OneUptimeDate.addRemoveHours(OneUptimeDate.getCurrentDate(), -1);
        const endTime: Date = props.baseFilters["endTime"]
          ? OneUptimeDate.fromString(props.baseFilters["endTime"] as string)
          : OneUptimeDate.getCurrentDate();

        const groupBy: Array<string> = getChartFields(chartType, groupByFields);

        const bucketSizeInMinutes: number = computeDefaultBucketSize(
          startTime,
          endTime,
        );

        // A bucket of a day starts at the reader's midnight (#7923).
        const timezone: Timezone | undefined = getHistogramRequestTimezone();

        const requestData: JSONObject = {
          ...props.baseFilters,
          chartType,
          metric,
          bucketSizeInMinutes: bucketSizeInMinutes,
          ...(timezone ? { timezone: timezone } : {}),
          limit,
        };

        if (groupBy.length > 0) {
          requestData["groupBy"] = groupBy;
        }

        const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
          await API.post({
            url: URL.fromString(APP_API_URL.toString()).addRoute(
              "/telemetry/traces/analytics",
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

        const data: unknown = response.data["data"] || [];

        if (chartType === "timeseries") {
          setTimeseriesData(data as Array<TimeseriesRow>);
          setTimeseriesBucketMs(bucketSizeInMinutes * 60 * 1000);
          setTimeseriesBucketTimezone(
            readHistogramBucketTimezone(response.data["bucketTimezone"]),
          );
        } else if (chartType === "toplist") {
          setTopListData(data as Array<TopItem>);
        } else {
          setTableData(data as Array<TableRow>);
        }
      } catch (err) {
        if (isStale()) {
          return;
        }
        setTimeseriesData([]);
        setTimeseriesBucketMs(undefined);
        setTimeseriesBucketTimezone(undefined);
        setTopListData([]);
        setTableData([]);
        setError(API.getFriendlyMessage(err));
      } finally {
        if (!isStale()) {
          setIsLoading(false);
        }
      }
    }, [
      chartType,
      metric,
      groupByFields,
      limit,
      props.baseFilters,
      props.refreshTick,
    ]);

  useEffect(() => {
    void fetchAnalytics();
  }, [fetchAnalytics]);

  /*
   * Series are identified by their RAW group values and labelled uniquely
   * (see pivotTraceAnalyticsTimeseries). Keying them by the display label
   * merged two same-named entities into one series.
   */
  // An unsplit series is named for its measure, as the toolbar names it.
  const metricLabel: string =
    translator.translateText(
      METRIC_OPTIONS.find((opt: { value: string }) => {
        return opt.value === metric;
      })?.label,
    ) || metric;

  const {
    pivotedData,
    seriesKeys,
    seriesGroupValues,
  }: {
    pivotedData: Array<TraceAnalyticsPivotedRow>;
    seriesKeys: Array<string>;
    seriesGroupValues: Record<string, Record<string, string>>;
  } = useMemo(() => {
    return pivotTraceAnalyticsTimeseries({
      rows: timeseriesData,
      serviceNameMap: props.serviceNameMap,
      entityNames,
      metricLabel,
      translator,
    });
  }, [
    timeseriesData,
    metricLabel,
    props.serviceNameMap,
    entityNames,
    translator.language,
  ]);

  /*
   * Only the timeseries has a time axis: a window dragged across a top
   * list or a table would not be a time range. Handlers the host passes win
   * over the zoom the enclosing viewer offers. In analytics mode the volume
   * histogram is hidden, so without this the view had no zoom at all.
   */
  const pageZoom: ChartTimeRangeZoomContextValue | null =
    useChartTimeRangeZoom();
  const zoomHandlers: ChartTimeRangeZoomHandlers = resolveChartTimeRangeZoom({
    onTimeRangeSelect: props.onTimeRangeSelect,
    onTimeRangeReset: props.onTimeRangeReset,
    isTimeAxis: chartType === "timeseries",
    pageZoom: pageZoom,
  });

  /*
   * The same click-or-drag selection the volume histogram uses, over the
   * same bucket-start labels: a drag zooms into every bucket it covered, a
   * click into one bucket, and a double-click zooms back out.
   */
  const selection: HistogramRangeSelectionState = useHistogramRangeSelection({
    onTimeRangeSelect: zoomHandlers.onTimeRangeSelect,
    onZoomOut: zoomHandlers.onTimeRangeReset,
    bucketIntervalMs: timeseriesBucketMs,
    bucketTimezone: timeseriesBucketTimezone,
  });

  /*
   * One function while the bars' width stays: the axis keeps its bars, as a
   * press waiting to become a click needs (#7923). A day bar names its day,
   * a shorter one its time.
   */
  const formatXAxisTick: (time: string) => string = useMemo(() => {
    return (time: string): string => {
      return isDayBar(timeseriesBucketMs)
        ? formatHistogramTick(time, { bucketIntervalMs: timeseriesBucketMs })
        : formatTickTime(time);
    };
  }, [timeseriesBucketMs]);

  const canZoom: boolean = Boolean(zoomHandlers.onTimeRangeSelect);

  /*
   * The crosshair goes on the chart root itself: recharts sets an inline
   * `cursor: default` on the .recharts-wrapper that fills the plot, so a
   * cursor on any element around it never shows over the chart. Left off
   * entirely when nothing can be dragged, so recharts keeps its default.
   */
  const chartRootCursorProps: { style?: React.CSSProperties } = canZoom
    ? { style: { cursor: "crosshair" } }
    : {};

  // A split by status alone keeps each status's color; others go by position.
  const colorForSeries: (seriesKey: string, index: number) => string = (
    seriesKey: string,
    index: number,
  ): string => {
    return (
      getTraceAnalyticsStatusColor(seriesGroupValues[seriesKey]) ||
      CHART_COLORS[index % CHART_COLORS.length]!
    );
  };

  /*
   * One control of the toolbar: its caption (English, a key of the
   * locales: drawn in the reader's language), its select, named by the same
   * words, and the choices it is handed, drawn as they come.
   */
  const renderSelectControl: (
    label: string,
    value: string | number,
    onChange: (val: string) => void,
    options: Array<SelectOption>,
    help?: FacetHelp | undefined,
  ) => ReactElement = (
    label: string,
    value: string | number,
    onChange: (val: string) => void,
    options: Array<SelectOption>,
    help?: FacetHelp | undefined,
  ): ReactElement => {
    const caption: string = translator.translateText(label) || label;

    return (
      <div className="flex items-center">
        <span
          className={`${help ? "mr-0.5" : "mr-2"} text-[11px] font-medium uppercase tracking-wider text-gray-500`}
        >
          {caption}
        </span>
        {/*
         * What the choices mean, as the sidebar's (i) beside the same
         * choice says it there. It opens below the control, over the chart
         * rather than over the controls beside it.
         */}
        {help ? (
          <FacetHelpButton
            title={label}
            help={help}
            placement="bottom"
            className="mr-1"
          />
        ) : (
          <></>
        )}
        <AnalyticsQueryPicker
          ariaLabel={caption}
          isAriaLabelTranslated={true}
          value={value}
          onChange={onChange}
          options={options}
          labels="translated"
        />
      </div>
    );
  };

  const renderQueryBuilder: () => ReactElement = (): ReactElement => {
    const spanType: TraceSpanType | undefined = props.spanType;
    const onSpanTypeChange: ((spanType: TraceSpanType) => void) | undefined =
      props.onSpanTypeChange;

    return (
      <div className="flex flex-wrap items-center gap-4 border-b border-gray-100 px-5 py-3">
        {spanType && onSpanTypeChange && (
          <>
            {renderSelectControl(
              translationKey("Span Type"),
              spanType,
              (val: string) => {
                onSpanTypeChange(parseTraceSpanType(val) || spanType);
              },
              TRACE_SPAN_TYPE_OPTIONS.map(
                (
                  option: TraceSpanTypeOption,
                ): {
                  value: string;
                  label: string;
                } => {
                  return { value: option.value, label: option.label };
                },
              ),
              SPAN_TYPE_HELP,
            )}

            <div className="h-4 w-px bg-gray-200" />
          </>
        )}

        {renderSelectControl(
          translationKey("Chart"),
          chartType,
          (val: string) => {
            const next: AnalyticsChartType = val as AnalyticsChartType;

            setChartType(next);

            // By span name, when nothing is picked.
            if (isFieldNeeded(next) && !groupByFields[0]) {
              setGroupByFields(["name"]);
            }
          },
          translateOptions([
            { value: "timeseries", label: "Timeseries" },
            { value: "toplist", label: "Top List" },
            { value: "table", label: "Table" },
          ]),
        )}

        <div className="h-4 w-px bg-gray-200" />

        {renderSelectControl(
          translationKey("Measure"),
          metric,
          (val: string) => {
            setMetric(val);
          },
          translateOptions(METRIC_OPTIONS),
        )}

        <div className="h-4 w-px bg-gray-200" />

        {renderSelectControl(
          translationKey("Split by"),
          groupByFields[0] || "",
          (val: string) => {
            setGroupByFields((prev: Array<string>) => {
              const next: Array<string> = [...prev];
              next[0] = val;
              return next.filter((f: string) => {
                return f.length > 0;
              });
            });
          },
          isFieldNeeded(chartType)
            ? allDimensionOptions
            : [
                ...translateOptions([{ value: "", label: "None" }]),
                ...allDimensionOptions,
              ],
        )}

        {groupByFields[0] &&
          groupByFields[0].length > 0 &&
          isSecondFieldOffered(chartType) &&
          renderSelectControl(
            translationKey("then by"),
            groupByFields[1] || "",
            (val: string) => {
              setGroupByFields((prev: Array<string>) => {
                const next: Array<string> = [prev[0] || ""];
                if (val.length > 0) {
                  next.push(val);
                }
                return next.filter((f: string) => {
                  return f.length > 0;
                });
              });
            },
            [
              ...translateOptions([{ value: "", label: "None" }]),
              ...allDimensionOptions.filter((opt: { value: string }) => {
                return opt.value !== groupByFields[0];
              }),
            ],
          )}

        <div className="h-4 w-px bg-gray-200" />

        {renderSelectControl(
          translationKey("Top"),
          limit,
          (val: string) => {
            setLimit(Number(val));
          },
          TOP_LIST_LIMITS.map((value: number) => {
            return { value, label: formatReaderNumber(value) };
          }),
        )}

        {props.onCreateMetric && (
          <button
            type="button"
            className="ml-auto inline-flex items-center gap-1.5 rounded-md border border-indigo-200 bg-indigo-50 px-2.5 py-1.5 text-xs font-medium text-indigo-700 shadow-sm transition-colors hover:border-indigo-300 hover:bg-indigo-100"
            onClick={() => {
              props.onCreateMetric?.({
                metric,
                groupBy: getChartFields(chartType, groupByFields),
              });
            }}
            title={translator.translateText(
              "Persist this analysis as a metric via a Trace Recording Rule",
            )}
          >
            {translator.translateText("Create metric…")}
          </button>
        )}
      </div>
    );
  };

  const renderZoomHint: () => ReactElement | null = (): ReactElement | null => {
    if (!canZoom) {
      return null;
    }

    /*
     * In the reader's language, each hint one whole string, as the logs
     * Analytics view words them: a locale translates the way back with the
     * gesture it follows, not as a half glued on.
     */
    return (
      <span
        className="ml-auto shrink-0 whitespace-nowrap text-xs text-gray-500"
        data-testid={TRACES_ANALYTICS_ZOOM_HINT_TEST_ID}
      >
        {translator.translateText(
          selection.canClickToZoom
            ? zoomHandlers.onTimeRangeReset
              ? "Click or drag to zoom · double-click to reset"
              : "Click or drag to zoom"
            : zoomHandlers.onTimeRangeReset
              ? "Drag to zoom · double-click to reset"
              : "Drag to zoom",
        )}
      </span>
    );
  };

  const renderLegend: () => ReactElement = (): ReactElement => {
    if (seriesKeys.length <= 1) {
      return canZoom ? (
        <div className="flex items-center px-5 pb-2">{renderZoomHint()}</div>
      ) : (
        <></>
      );
    }

    return (
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 px-5 pb-2">
        {seriesKeys.map((key: string, index: number) => {
          return (
            <div key={key} className="flex items-center gap-1.5">
              <span
                className="inline-block h-2.5 w-2.5 rounded-[3px]"
                style={{
                  backgroundColor: colorForSeries(key, index),
                }}
              />
              <span className="max-w-[280px] truncate text-xs text-gray-500">
                {key}
              </span>
            </div>
          );
        })}
        {renderZoomHint()}
      </div>
    );
  };

  /*
   * The value axis writes a figure as the tooltip and the top list beside
   * it do, in the reader's language ("۴۲ میلی‌ثانیه", "1,5K"), and is as wide
   * as its widest tick at its 11 px, never narrower than it was (#8349).
   */
  const yAxisFormatter: (value: number) => string = useMemo(() => {
    return isDuration
      ? (value: number): string => {
          return formatDurationMsInLanguage(value, translator);
        }
      : formatCount;
  }, [isDuration, translator.language]);

  const yAxisWidth: number = useMemo(() => {
    return getYAxisWidthForValuesInPx({
      values: getChartRowValues(pivotedData, seriesKeys, {
        isStacked: !isDuration,
      }),
      formatter: yAxisFormatter,
      minWidthInPx: 64,
      tickFontSizeInPx: 11,
    });
  }, [pivotedData, seriesKeys, isDuration, yAxisFormatter]);

  const renderTimeseries: () => ReactElement = (): ReactElement => {
    if (pivotedData.length === 0) {
      /*
       * A zoom into a quiet stretch lands here, with no chart left to
       * double-click; the empty area takes the double-click instead, so the
       * way back is where the reader's pointer already is. select-none: a
       * double-click on the message would otherwise also select a word.
       */
      return (
        <div
          className="select-none"
          onDoubleClick={zoomHandlers.onTimeRangeReset}
        >
          {renderEmptyState()}
        </div>
      );
    }

    /*
     * The band a drag paints across the buckets it covers, in the colours
     * the volume histogram uses.
     */
    const selectionBand: ReactElement | null =
      selection.selectionStart && selection.selectionEnd ? (
        <ReferenceArea
          x1={selection.selectionStart}
          x2={selection.selectionEnd}
          fill="rgba(99,102,241,0.12)"
          stroke="rgba(99,102,241,0.5)"
          strokeWidth={1}
          radius={2}
        />
      ) : null;

    const sharedAxes: ReactElement = (
      <>
        <CartesianGrid
          strokeDasharray="none"
          stroke="var(--ou-chart-grid, #f1f5f9)"
          vertical={false}
        />
        <XAxis
          dataKey="time"
          tickFormatter={formatXAxisTick}
          tick={{ fontSize: 11, fill: "var(--ou-chart-tick, #94a3b8)" }}
          axisLine={{ stroke: "var(--ou-chart-grid, #e2e8f0)" }}
          tickLine={false}
          minTickGap={50}
          interval="preserveStartEnd"
          dy={8}
        />
        <YAxis
          tick={{ fontSize: 11, fill: "var(--ou-chart-tick, #94a3b8)" }}
          axisLine={false}
          tickLine={false}
          width={yAxisWidth}
          allowDecimals={isDuration}
          tickFormatter={yAxisFormatter}
        />
        {/*
         * The tooltip is pinned shut for the length of a drag: it would
         * otherwise sit over the very buckets the reader is picking.
         * Dropping the prop hands control back to recharts afterwards.
         */}
        <Tooltip
          content={<AnalyticsTooltip isDuration={isDuration} />}
          cursor={
            isDuration
              ? {
                  stroke: "var(--ou-accent-muted, #c7d2fe)",
                  strokeWidth: 1,
                  strokeDasharray: "4 4",
                }
              : { fill: "rgba(99,102,241,0.04)" }
          }
          {...(selection.isDragging ? { active: false } : {})}
        />
      </>
    );

    return (
      <div className="px-2 pb-2 pt-4">
        {renderLegend()}
        <div
          className="select-none"
          style={{
            height: 320,
            cursor: canZoom ? "crosshair" : "default",
          }}
          data-testid={TRACES_ANALYTICS_TIMESERIES_TEST_ID}
          onDoubleClick={selection.onDoubleClick}
        >
          <ResponsiveContainer width="100%" height="100%">
            {isDuration ? (
              seriesKeys.length === 1 ? (
                <AreaChart
                  data={pivotedData}
                  margin={{ top: 8, right: 20, bottom: 4, left: 0 }}
                  onMouseDown={selection.onMouseDown}
                  {...selection.chartRootProps}
                  onMouseMove={selection.onMouseMove}
                  onMouseUp={selection.onMouseUp}
                  {...chartRootCursorProps}
                >
                  <defs>
                    <linearGradient
                      id="traceAnalyticsArea"
                      x1="0"
                      y1="0"
                      x2="0"
                      y2="1"
                    >
                      <stop
                        offset="0%"
                        stopColor={colorForSeries(seriesKeys[0] || "value", 0)}
                        stopOpacity={0.2}
                      />
                      <stop
                        offset="95%"
                        stopColor={colorForSeries(seriesKeys[0] || "value", 0)}
                        stopOpacity={0.02}
                      />
                    </linearGradient>
                  </defs>
                  {sharedAxes}
                  <Area
                    dataKey={seriesKeys[0] || "value"}
                    stroke={colorForSeries(seriesKeys[0] || "value", 0)}
                    strokeWidth={2}
                    fill="url(#traceAnalyticsArea)"
                    dot={false}
                    connectNulls={true}
                    isAnimationActive={false}
                  />
                  {selectionBand}
                </AreaChart>
              ) : (
                /*
                 * Duration series are never stacked — stacking percentiles
                 * across dimension values is meaningless. One line each.
                 */
                <LineChart
                  data={pivotedData}
                  margin={{ top: 8, right: 20, bottom: 4, left: 0 }}
                  onMouseDown={selection.onMouseDown}
                  {...selection.chartRootProps}
                  onMouseMove={selection.onMouseMove}
                  onMouseUp={selection.onMouseUp}
                  {...chartRootCursorProps}
                >
                  {sharedAxes}
                  {seriesKeys.map((key: string, index: number) => {
                    return (
                      <Line
                        key={key}
                        dataKey={key}
                        stroke={colorForSeries(key, index)}
                        strokeWidth={1.75}
                        dot={false}
                        connectNulls={true}
                        isAnimationActive={false}
                      />
                    );
                  })}
                  {selectionBand}
                </LineChart>
              )
            ) : (
              <BarChart
                data={pivotedData}
                margin={{ top: 8, right: 20, bottom: 4, left: 0 }}
                barCategoryGap="20%"
                barGap={0}
                onMouseDown={selection.onMouseDown}
                {...selection.chartRootProps}
                onMouseMove={selection.onMouseMove}
                onMouseUp={selection.onMouseUp}
                {...chartRootCursorProps}
              >
                {sharedAxes}
                {seriesKeys.map((key: string, index: number) => {
                  return (
                    <Bar
                      key={key}
                      dataKey={key}
                      stackId="group"
                      fill={colorForSeries(key, index)}
                      radius={
                        index === seriesKeys.length - 1
                          ? [3, 3, 0, 0]
                          : [0, 0, 0, 0]
                      }
                      isAnimationActive={false}
                      maxBarSize={40}
                    />
                  );
                })}
                {selectionBand}
              </BarChart>
            )}
          </ResponsiveContainer>
        </div>
      </div>
    );
  };

  const renderTopList: () => ReactElement = (): ReactElement => {
    if (topListData.length === 0) {
      return renderEmptyState();
    }

    const maxValue: number = Math.max(
      ...topListData.map((item: TopItem) => {
        return item.metricValue;
      }),
      1,
    );

    return (
      <div className="p-5">
        <div className="space-y-1.5">
          {topListData.map((item: TopItem, index: number) => {
            const percentage: number = (item.metricValue / maxValue) * 100;
            const statusColor: string | undefined =
              getTraceAnalyticsStatusColor({
                [groupByFields[0] || ""]: item.value,
              });
            const color: string =
              statusColor ||
              CHART_COLORS[index % CHART_COLORS.length] ||
              CHART_COLORS[0]!;
            // "26" is the 15% alpha the muted palette uses.
            const mutedColor: string = statusColor
              ? `${statusColor}26`
              : CHART_COLORS_MUTED[index % CHART_COLORS_MUTED.length] ||
                CHART_COLORS_MUTED[0]!;

            return (
              <div
                key={index}
                className="group flex items-center gap-3 rounded-lg px-3 py-2 transition-colors hover:bg-gray-50/80"
              >
                <span className="w-5 text-right font-mono text-xs font-medium text-gray-500">
                  {index + 1}
                </span>
                <div
                  className="h-2 w-2 flex-shrink-0 rounded-full"
                  style={{ backgroundColor: color }}
                />
                <div className="w-56 min-w-0 truncate text-sm font-medium text-gray-700">
                  {topListLabels.get(item.value || "") || item.value}
                </div>
                <div className="flex-1">
                  <div className="relative h-7 w-full overflow-hidden rounded-md bg-gray-50">
                    <div
                      className="absolute left-0 top-0 h-full rounded-md transition-all duration-300"
                      style={{
                        width: `${percentage}%`,
                        backgroundColor: mutedColor,
                        borderInlineStart: `3px solid ${color}`,
                      }}
                    />
                  </div>
                </div>
                <div className="flex flex-shrink-0 items-center gap-3">
                  <span className="font-mono text-sm font-semibold tabular-nums text-gray-800">
                    {getValueOrQuietDash(
                      isDuration
                        ? formatDurationMsInLanguage(
                            item.metricValue,
                            translator,
                          )
                        : translator.formatNumber(item.metricValue),
                    )}
                  </span>
                  {isDuration && (
                    <span className="w-20 text-right font-mono text-xs tabular-nums text-gray-500">
                      {translator.translateTemplate("{{count}} req", {
                        count: translator.formatNumber(item.count),
                      })}
                    </span>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    );
  };

  const renderTable: () => ReactElement = (): ReactElement => {
    if (tableData.length === 0) {
      return renderEmptyState();
    }

    const groupKeys: Array<string> = Object.keys(
      tableData[0]?.groupValues || {},
    );

    const dimensionLabel: (key: string) => string = (key: string): string => {
      return (
        allDimensionOptions.find((opt: { value: string }) => {
          return opt.value === key;
        })?.label || key
      );
    };

    const headerCell: string =
      "px-4 py-2.5 text-[11px] font-semibold uppercase tracking-wider text-gray-500";

    return (
      <div className="p-5">
        <div className="overflow-x-auto rounded-lg border border-gray-200/80">
          {resizableColumns.styles}
          <table
            className={resizableColumns.getTableWidthClassName("min-w-full")}
            {...resizableColumns.tableAttributes}
          >
            <thead>
              <tr className="border-b border-gray-200/80 bg-gray-50/80">
                <th className={`w-10 text-left ${headerCell}`}>#</th>
                {groupKeys.map((key: string, keyIndex: number) => {
                  return (
                    <ResizableHeaderCell
                      key={key}
                      className={`text-left ${headerCell}`}
                      resize={resizableColumns.getResize(
                        `group:${key}`,
                        dimensionLabel(key),
                        keyIndex === 0
                          ? ColumnWidthKind.Name
                          : ColumnWidthKind.Text,
                      )}
                    >
                      <span>{dimensionLabel(key)}</span>
                    </ResizableHeaderCell>
                  );
                })}
                {TRACES_ANALYTICS_METRIC_HEADERS.map((title: string) => {
                  const header: string =
                    translator.translateText(title) || title;

                  return (
                    <ResizableHeaderCell
                      key={title}
                      className={`text-right ${headerCell}`}
                      resize={resizableColumns.getResize(
                        `metric:${title}`,
                        header,
                        ColumnWidthKind.Whole,
                      )}
                    >
                      <span>{header}</span>
                    </ResizableHeaderCell>
                  );
                })}
              </tr>
            </thead>
            <tbody>
              {tableData.map((row: TableRow, index: number) => {
                return (
                  <tr
                    key={index}
                    className="border-b border-gray-100/80 transition-colors last:border-b-0 hover:bg-gray-50/50"
                  >
                    <td className="px-4 py-2.5 font-mono text-xs text-gray-500">
                      {index + 1}
                    </td>
                    {groupKeys.map((key: string) => {
                      return (
                        <td
                          key={key}
                          className="max-w-[320px] truncate whitespace-nowrap px-4 py-2.5 text-sm text-gray-700"
                        >
                          {tableColumnLabels
                            .get(key)
                            ?.get(row.groupValues[key] || "") ||
                            row.groupValues[key] ||
                            ""}
                        </td>
                      );
                    })}
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm font-semibold tabular-nums text-gray-800">
                      {row.count.toLocaleString(getReaderNumberLocale())}
                    </td>
                    <td
                      className={`whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm tabular-nums ${
                        row.errorCount > 0
                          ? "font-semibold text-red-600"
                          : "text-gray-500"
                      }`}
                    >
                      {row.errorCount.toLocaleString(getReaderNumberLocale())}
                    </td>
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm tabular-nums text-gray-700">
                      {getValueOrQuietDash(
                        formatDurationMsInLanguage(
                          row.avgDurationMs,
                          translator,
                        ),
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm tabular-nums text-gray-700">
                      {getValueOrQuietDash(
                        formatDurationMsInLanguage(
                          row.p50DurationMs,
                          translator,
                        ),
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm tabular-nums text-gray-700">
                      {getValueOrQuietDash(
                        formatDurationMsInLanguage(
                          row.p90DurationMs,
                          translator,
                        ),
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm tabular-nums text-gray-700">
                      {getValueOrQuietDash(
                        formatDurationMsInLanguage(
                          row.p95DurationMs,
                          translator,
                        ),
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-sm tabular-nums text-gray-700">
                      {getValueOrQuietDash(
                        formatDurationMsInLanguage(
                          row.p99DurationMs,
                          translator,
                        ),
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-xs tabular-nums text-gray-500">
                      {getValueOrQuietDash(
                        formatDurationMsInLanguage(
                          row.minDurationMs,
                          translator,
                        ),
                        { isSmall: true },
                      )}
                    </td>
                    <td className="whitespace-nowrap px-4 py-2.5 text-right font-mono text-xs tabular-nums text-gray-500">
                      {getValueOrQuietDash(
                        formatDurationMsInLanguage(
                          row.maxDurationMs,
                          translator,
                        ),
                        { isSmall: true },
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </div>
    );
  };

  const renderEmptyState: () => ReactElement = (): ReactElement => {
    return (
      <div className="flex h-72 flex-col items-center justify-center gap-3">
        <svg
          className="h-10 w-10 text-gray-200"
          fill="none"
          viewBox="0 0 24 24"
          stroke="currentColor"
          strokeWidth={1.5}
        >
          <path
            strokeLinecap="round"
            strokeLinejoin="round"
            d="M3 13.125C3 12.504 3.504 12 4.125 12h2.25c.621 0 1.125.504 1.125 1.125v6.75C7.5 20.496 6.996 21 6.375 21h-2.25A1.125 1.125 0 013 19.875v-6.75zM9.75 8.625c0-.621.504-1.125 1.125-1.125h2.25c.621 0 1.125.504 1.125 1.125v11.25c0 .621-.504 1.125-1.125 1.125h-2.25a1.125 1.125 0 01-1.125-1.125V8.625zM16.5 4.125c0-.621.504-1.125 1.125-1.125h2.25C20.496 3 21 3.504 21 4.125v15.75c0 .621-.504 1.125-1.125 1.125h-2.25a1.125 1.125 0 01-1.125-1.125V4.125z"
          />
        </svg>
        <p className="text-sm text-gray-400">
          <ErrorInSentence
            message={
              error ||
              translator.translateText(
                "No data available for the selected query",
              )
            }
            showWhereToLook={true}
          />
        </p>
      </div>
    );
  };

  const renderChart: () => ReactElement = (): ReactElement => {
    if (isLoading) {
      /*
       * A zoom refetches, and until the new window lands the loader stands
       * where the timeseries was - just when a reader double-clicks to undo
       * the zoom (issue #4116). It takes that double-click as the chart
       * does, even when the chart replaces it mid-double-click (see
       * placeholderProps).
       */
      return (
        <div
          className="flex h-72 select-none items-center justify-center"
          {...(chartType === "timeseries" ? selection.placeholderProps : {})}
        >
          <ChartSkeleton heightInPx={288} hasLegend={false} />
        </div>
      );
    }

    if (chartType === "timeseries") {
      return renderTimeseries();
    }

    if (chartType === "toplist") {
      return renderTopList();
    }

    return renderTable();
  };

  return (
    <div className="overflow-hidden rounded-lg border border-gray-200/80 bg-white shadow-sm">
      {renderQueryBuilder()}
      {renderChart()}
    </div>
  );
};

export default TracesAnalyticsView;
