import { JSONObject } from "Common/Types/JSON";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import OneUptimeDate from "Common/Types/Date";
import Includes from "Common/Types/BaseDatabase/Includes";
import QueryOperator from "Common/Types/BaseDatabase/QueryOperator";
import DashboardTraceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTraceChartComponent";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import DashboardVariableInterpolation from "Common/Utils/Dashboard/VariableInterpolation";
import { getAppliedDictionaryFilterValue } from "Common/UI/Components/Dictionary/DictionaryFilterOperator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import { getSpanStatusPresentation } from "../../../Utils/SpanStatusPresentation";
import {
  getDateDisplayLanguage,
  getReaderNumberLocale,
  writeFigureInLanguage,
} from "Common/Types/DateLanguage";
import {
  formatDurationInUnit,
  formatMilliseconds,
} from "../../../Utils/Milliseconds";

/*
 * Pure, React-free data helpers for the trace chart widget. Kept out of the
 * .tsx (which imports recharts) so the request-building and pivot logic — the
 * core of "does the chart render the right thing" — can be unit-tested in the
 * node test environment.
 */

export type TraceChartArguments = DashboardTraceChartComponent["arguments"];

export interface TimeseriesRow {
  time: string;
  value: number;
  groupValues: Record<string, string>;
}

export interface PivotedRow {
  time: string;
  [series: string]: number | string;
}

export interface PivotResult {
  pivotedData: Array<PivotedRow>;
  seriesKeys: Array<string>;
}

/*
 * Default series palette. Order matters — series are colored by index, so a
 * stable order keeps colors from shuffling between refreshes.
 */
export const TRACE_CHART_PALETTE: Array<string> = [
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

export interface TraceSeriesColorOptions {
  // The widget's lead color override (arguments.color), if any.
  color?: string | undefined;
  // Per-series pins keyed by "key=value" segment (arguments.colorsByGroup).
  colorsByGroup?: Record<string, string> | undefined;
  // The split dimension the pins are keyed under (arguments.groupByAttribute).
  groupByAttribute?: string | undefined;
}

/*
 * A chart split by span status gets one series per stored status value,
 * "0" / "1" / "2" (Unset / Ok / Error).
 */
const STATUS_SPLIT_ATTRIBUTE: string = "statusCode";
const STATUS_SERIES_KEYS: ReadonlySet<string> = new Set<string>([
  "0",
  "1",
  "2",
]);

function isStatusSeries(
  seriesKey: string,
  groupByAttribute: string | undefined,
): boolean {
  return (
    groupByAttribute?.trim() === STATUS_SPLIT_ATTRIBUTE &&
    STATUS_SERIES_KEYS.has(seriesKey)
  );
}

/*
 * Resolve the color for one series, mirroring the metric Chart widget: a
 * per-series pin wins first, then the effective palette by series position —
 * the lead `color` heads the palette, so a single-series chart with only a
 * lead color renders exactly that color. A status split is the exception to
 * the palette: each status keeps its own color (Error red, Unset green, Ok
 * cyan), where going by position could paint Error green.
 */
export function resolveTraceSeriesColor(
  seriesKey: string,
  index: number,
  options: TraceSeriesColorOptions,
): string {
  const groupBy: string | undefined = options.groupByAttribute?.trim();
  if (groupBy && options.colorsByGroup) {
    const pinned: string | undefined =
      options.colorsByGroup[`${groupBy}=${seriesKey}`];
    if (pinned) {
      return pinned;
    }
  }
  if (isStatusSeries(seriesKey, groupBy)) {
    return getSpanStatusPresentation(seriesKey).color;
  }
  const palette: Array<string> = options.color
    ? [options.color, ...TRACE_CHART_PALETTE]
    : TRACE_CHART_PALETTE;
  return palette[index % palette.length]!;
}

/*
 * Legend and tooltip text for one series. A status split comes back as the
 * raw stored value, so name it, in the reader's language with their
 * translator; every other series key is shown as is.
 */
export function formatTraceSeriesLabel(
  seriesKey: string,
  groupByAttribute: string | undefined,
  translator?: Translator | undefined,
): string {
  if (isStatusSeries(seriesKey, groupByAttribute)) {
    const label: string = getSpanStatusPresentation(seriesKey).displayLabel;

    return translator ? translator.translateTerm(label) : label;
  }
  return seriesKey;
}

/*
 * "#rgb"/"#rrggbb" → "rgba(r,g,b,alpha)", for the soft area fill under a
 * single duration series. Falls back to the default indigo on malformed input
 * so a hand-edited widget can't break rendering.
 */
const SHORT_HEX_PATTERN: RegExp = /^[0-9a-fA-F]{3}$/;
const FULL_HEX_PATTERN: RegExp = /^[0-9a-fA-F]{6}$/;

export function hexToRgba(hex: string, alpha: number): string {
  let normalized: string = hex.trim().replace(/^#/, "");
  if (SHORT_HEX_PATTERN.test(normalized)) {
    normalized = normalized
      .split("")
      .map((char: string): string => {
        return char + char;
      })
      .join("");
  }
  if (!FULL_HEX_PATTERN.test(normalized)) {
    return `rgba(99,102,241,${alpha})`;
  }
  const r: number = parseInt(normalized.substring(0, 2), 16);
  const g: number = parseInt(normalized.substring(2, 4), 16);
  const b: number = parseInt(normalized.substring(4, 6), 16);
  return `rgba(${r},${g},${b},${alpha})`;
}

// Count-style metrics render as bars; everything else is a duration (ms).
export function isDurationMetric(metric: string): boolean {
  return metric !== "count" && metric !== "errorCount";
}

/*
 * A span's duration in the unit that reads best ("500 µs", "5.0 ms", "42
 * ms", "1.50 s", "1.5 min"), in the reader's words and digits: "۴۲
 * میلی‌ثانیه", "1,50 Sek.", "1,5 Min.". In a table's cell, and on a chart's
 * value axis and in its tooltip alike, which write their figures as the
 * tiles beside them do (#8349). English reads exactly as it always did.
 */
export function formatDurationMsInLanguage(
  ms: number,
  translator: Translator,
): string {
  if (!isFinite(ms)) {
    return EMPTY_VALUE_MARK;
  }
  if (ms < 1) {
    return formatDurationInUnit(translator, ms * 1000, "microsecond", {
      decimals: 0,
    });
  }
  if (ms < 1000) {
    // "5.0 ms" under ten, "42 ms" from ten up.
    return ms < 10
      ? formatMilliseconds(translator, ms, {
          minimumFractionDigits: 1,
          maximumFractionDigits: 1,
        })
      : formatMilliseconds(translator, ms, { maximumFractionDigits: 0 });
  }
  if (ms < 60000) {
    return formatDurationInUnit(translator, ms / 1000, "second", {
      decimals: 2,
    });
  }
  return formatDurationInUnit(translator, ms / 60000, "minute", {
    decimals: 1,
  });
}

/*
 * A count of spans: "42", "1.5K", "12K", "1.2M", in the page's digits and
 * decimal sign ("1,5K", "۱٫۵K"), the scale letter kept, as a chart's axis
 * and the tiles beside it write a count (#8349).
 */
export function formatCount(value: number): string {
  if (value >= 1000000) {
    return writeFigureInLanguage(
      `${(value / 1000000).toFixed(1)}M`,
      getDateDisplayLanguage(),
    );
  }
  if (value >= 1000) {
    return writeFigureInLanguage(
      `${(value / 1000).toFixed(value >= 10000 ? 0 : 1)}K`,
      getDateDisplayLanguage(),
    );
  }
  return Math.round(value).toLocaleString(getReaderNumberLocale());
}

export function formatTickTime(time: string): string {
  const date: Date = OneUptimeDate.fromString(time);
  if (isNaN(date.getTime())) {
    return time;
  }
  return OneUptimeDate.getLocalTimeString(date, {
    use12HourFormat: OneUptimeDate.getUserPrefers12HourFormat(),
  });
}

export function computeBucketSizeInMinutes(
  startTime: Date,
  endTime: Date,
): number {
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
  return 360;
}

/*
 * Normalize the saved attribute filters into a record the trace analytics
 * endpoint expects. Accepts structured records (scalars, QueryOperator
 * instances such as Search, Wildcard, NotEqual, GreaterThan, Includes, and
 * lists of them) as well as the legacy "key=value; key2=value2" string.
 */
export function parseAttributeFilters(
  raw: string | Record<string, unknown> | undefined,
): Record<string, unknown> {
  const filters: Record<string, unknown> = {};
  if (!raw) {
    return filters;
  }

  if (typeof raw === "string") {
    for (const pair of raw.split(";")) {
      const eqIndex: number = pair.indexOf("=");
      if (eqIndex <= 0) {
        continue;
      }
      const key: string = pair.substring(0, eqIndex).trim();
      const value: string = pair.substring(eqIndex + 1).trim();
      if (key && value) {
        filters[key] = value;
      }
    }
    return filters;
  }

  for (const rawKey of Object.keys(raw)) {
    const key: string = rawKey.trim();
    const rawValue: unknown = raw[rawKey];
    if (!key || rawValue === undefined || rawValue === null) {
      continue;
    }

    if (rawValue instanceof QueryOperator) {
      filters[key] = rawValue;
      continue;
    }

    /*
     * Every filter on one attribute (a range, a two-sided pattern), which the
     * endpoint ANDs. A row that is still being filled in is none of them.
     */
    if (Array.isArray(rawValue)) {
      const applied: unknown = getAppliedDictionaryFilterValue(rawValue);
      if (applied !== undefined) {
        filters[key] = applied;
      }
      continue;
    }

    if (
      typeof rawValue === "object" &&
      !Array.isArray(rawValue) &&
      typeof (rawValue as { _type?: unknown })._type === "string"
    ) {
      filters[key] = rawValue as JSONObject;
      continue;
    }

    /*
     * Equality filters serialize to scalars; a plain wrapper object without
     * an operator `_type` is unwrapped defensively so a value still reaches
     * the query.
     */
    const scalar: unknown =
      typeof rawValue === "object"
        ? (rawValue as { value?: unknown }).value
        : rawValue;
    if (scalar === undefined || scalar === null) {
      continue;
    }
    const value: string = String(scalar).trim();
    if (value) {
      filters[key] = value;
    }
  }
  return filters;
}

/*
 * The attribute predicate map the trace analytics endpoint expects:
 * scalars (`attributes[key] = v`), lists (`IN (...)`), QueryOperator JSON
 * (`{_type, value}`) and lists of it, which are AND-ed.
 */
export type TraceAttributeFilters = Record<
  string,
  string | Array<string> | JSONObject | Array<JSONObject>
>;

/*
 * Layer the dashboard's TelemetryAttribute variable selections on top of the
 * widget's own saved attribute filters, so a toolbar picker narrows trace
 * widgets the same way it narrows the metric charts and log stream beside
 * them. A variable set to "All" removes any widget filter on that key, which
 * is the same precedence the metric widgets use.
 */
export function resolveTraceAttributeFilters(data: {
  attributeFilters?: string | Record<string, unknown> | undefined;
  variables?: Array<DashboardVariable> | undefined;
}): TraceAttributeFilters {
  const interpolated: Record<string, unknown> =
    DashboardVariableInterpolation.applyToAttributes(
      parseAttributeFilters(data.attributeFilters),
      data.variables,
    );

  const filters: TraceAttributeFilters = {};
  for (const [key, value] of Object.entries(interpolated)) {
    if (value instanceof Includes) {
      const values: Array<string> = value.values.map(
        (item: unknown): string => {
          return String(item);
        },
      );
      if (values.length > 0) {
        filters[key] = values;
      }
      continue;
    }
    if (value instanceof QueryOperator) {
      filters[key] = value.toJSON();
      continue;
    }
    if (Array.isArray(value)) {
      filters[key] = value.map((entry: unknown): JSONObject => {
        return entry instanceof QueryOperator
          ? entry.toJSON()
          : (entry as JSONObject);
      });
      continue;
    }
    if (
      value &&
      typeof value === "object" &&
      !Array.isArray(value) &&
      typeof (value as { _type?: unknown })._type === "string"
    ) {
      filters[key] = value as JSONObject;
      continue;
    }
    if (value === undefined || value === null) {
      continue;
    }
    const scalar: string = String(value).trim();
    if (scalar) {
      filters[key] = scalar;
    }
  }
  return filters;
}

export interface BuildTraceAnalyticsRequestParams {
  arguments: TraceChartArguments;
  startTime: Date;
  endTime: Date;
  variables?: Array<DashboardVariable> | undefined;
}

/*
 * Build the POST body for /telemetry/traces/analytics from the widget's
 * stored arguments. Optional filters are only included when set so the
 * backend doesn't receive empty objects.
 */
export function buildTraceAnalyticsRequest(
  params: BuildTraceAnalyticsRequestParams,
): JSONObject {
  const args: TraceChartArguments = params.arguments;
  const metric: string = args.metric || "count";

  const requestData: JSONObject = {
    startTime: params.startTime.toISOString(),
    endTime: params.endTime.toISOString(),
    bucketSizeInMinutes: computeBucketSizeInMinutes(
      params.startTime,
      params.endTime,
    ),
    chartType: "timeseries",
    metric,
    /*
     * Dashboard form arguments may arrive as strings — coerce so the
     * server-side numeric check doesn't silently fall back to 10.
     */
    limit: Number(args.topLimit) || 10,
    /*
     * Root spans only by default, matching the traces explorer the user
     * compares against. Including child spans flips it off.
     */
    rootOnly: !args.includeChildSpans,
  };

  const spanNameContains: string | undefined =
    args.spanNameContains?.trim() || undefined;
  if (spanNameContains) {
    requestData["spanNameSearches"] = [spanNameContains];
  }

  const attributes: TraceAttributeFilters = resolveTraceAttributeFilters({
    attributeFilters: args.attributeFilters,
    variables: params.variables,
  });
  if (Object.keys(attributes).length > 0) {
    requestData["attributes"] = attributes;
  }

  const groupByAttribute: string | undefined =
    args.groupByAttribute?.trim() || undefined;
  if (groupByAttribute) {
    requestData["groupBy"] = [groupByAttribute];
  }

  return requestData;
}

/*
 * Collapse the flat timeseries rows the endpoint returns into one row per
 * timestamp with a column per series. A row with no groupValues is the
 * single, unsplit series and is keyed by the metric name.
 */
export function pivotTimeseries(
  rows: Array<TimeseriesRow>,
  metric: string,
): PivotResult {
  const map: Map<string, PivotedRow> = new Map();
  const seriesKeysSet: Set<string> = new Set();

  for (const row of rows) {
    let pivotRow: PivotedRow | undefined = map.get(row.time);
    if (!pivotRow) {
      pivotRow = { time: row.time };
      map.set(row.time, pivotRow);
    }
    const seriesKey: string =
      Object.values(row.groupValues || {}).join(" / ") || metric;
    seriesKeysSet.add(seriesKey);
    pivotRow[seriesKey] = row.value;
  }

  return {
    pivotedData: Array.from(map.values()),
    seriesKeys: Array.from(seriesKeysSet),
  };
}
