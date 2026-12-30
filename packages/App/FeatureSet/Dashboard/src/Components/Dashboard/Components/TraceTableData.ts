import { JSONObject } from "Common/Types/JSON";
import DashboardTraceTableComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTraceTableComponent";
import { DashboardWidgetSortChoice } from "Common/Types/Dashboard/DashboardWidgetSort";
import DashboardVariable from "Common/Types/Dashboard/DashboardVariable";
import { getResourceFacetLabelMap } from "Common/Types/Telemetry/ResourceFacetCatalog";
import {
  TraceAttributeFilters,
  computeBucketSizeInMinutes,
  formatCount,
  formatDurationMsInLanguage,
  resolveTraceAttributeFilters,
} from "./TraceChartData";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import { getSpanStatusDisplayLabelMap } from "../../../Utils/SpanStatusPresentation";
import { isTraceEntityFacetKey } from "../../Traces/TracesEntityDisplay";

/*
 * Pure, React-free data helpers for the trace table widget. Kept out of the
 * .tsx so the request-building logic — the core of "does the table query the
 * right thing" — can be unit-tested in the node test environment. The
 * formatting + filter-parsing helpers are shared with the trace chart widget
 * (TraceChartData) so the two stay byte-for-byte consistent.
 */

export type TraceTableArguments = DashboardTraceTableComponent["arguments"];

/*
 * One aggregated row from POST /telemetry/traces/analytics with
 * chartType="table". The backend always returns the full duration stat set
 * (see TraceAggregationService.getAnalyticsTable), so a single query answers
 * "requests and median response time per dimension".
 */
export interface TraceTableRow {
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

export { formatCount, formatDurationMsInLanguage };

export interface BuildTraceTableRequestParams {
  arguments: TraceTableArguments;
  startTime: Date;
  endTime: Date;
  variables?: Array<DashboardVariable> | undefined;
  /*
   * The table's order (issue #5082): the server ranks the groups by it
   * before the top limit, so the table shows the top groups of the whole
   * window by that column. Left out, the busiest groups come first.
   */
  sort?: DashboardWidgetSortChoice | null | undefined;
}

/*
 * Whether a table grouped by this dimension can sort by its group column.
 * A resource dimension (a service, a host, a cluster) is grouped by an id
 * that gets its name only after the server has ranked the rows, so ordering
 * by it would order by ids, not by the names shown.
 */
export function isTraceTableGroupSortable(
  groupByAttribute: string | undefined,
): boolean {
  const key: string = (groupByAttribute || "").trim();

  if (!key) {
    return false;
  }

  return (
    !isTraceEntityFacetKey(key) &&
    !Object.prototype.hasOwnProperty.call(getResourceFacetLabelMap(), key)
  );
}

/*
 * Build the POST body for /telemetry/traces/analytics (chartType="table")
 * from the widget's stored arguments. The group-by dimension is required for
 * a table — the caller guards against an unset value before reaching here, so
 * this still emits it defensively when present.
 */
export function buildTraceTableRequest(
  params: BuildTraceTableRequestParams,
): JSONObject {
  const args: TraceTableArguments = params.arguments;

  const requestData: JSONObject = {
    startTime: params.startTime.toISOString(),
    endTime: params.endTime.toISOString(),
    bucketSizeInMinutes: computeBucketSizeInMinutes(
      params.startTime,
      params.endTime,
    ),
    chartType: "table",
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

  if (
    params.sort &&
    (params.sort.column !== "group" ||
      isTraceTableGroupSortable(groupByAttribute))
  ) {
    requestData["tableSort"] = {
      column: params.sort.column,
      direction: params.sort.direction,
    };
  }

  return requestData;
}

/*
 * Friendly labels for the built-in top-level dimensions a row can group by.
 * The resource dimensions below are not offered by the widget's own split
 * picker (TraceChartQueryEditor deliberately omits opaque ids) — they arrive
 * from dashboard templates, which use them because grouping by one also
 * constrains the query to that resource type server-side. Their VALUES come
 * back as display names, except for services (UseTraceServiceLabels); only
 * the column header is named here.
 *
 * Every resource type in ResourceFacetCatalog is named with its facet label
 * ("vCenter", "Docker Swarm Cluster", "IoT Fleet"), so a template grouping by
 * any of them never shows the raw key as its header.
 */
const DIMENSION_LABELS: Record<string, string> = {
  name: "Span Name",
  statusCode: "Status Code",
  kind: "Span Kind",
  primaryEntityId: "Service",
  ...getResourceFacetLabelMap(),
  // Keeps the shorter header existing dashboards already show.
  rumApplicationId: "Application",
};

export function dimensionLabel(key: string): string {
  return DIMENSION_LABELS[key] || key;
}

const STATUS_LABELS: Record<string, string> = getSpanStatusDisplayLabelMap();

const KIND_LABELS: Record<string, string> = {
  "0": translationKey("Unspecified"),
  "1": translationKey("Internal"),
  "2": translationKey("Server"),
  "3": translationKey("Client"),
  "4": translationKey("Producer"),
  "5": translationKey("Consumer"),
};

/*
 * Render a grouped dimension value for display. statusCode/kind come back as
 * the raw OTel enum, so map them to readable names, in the reader's language
 * with their translator; everything else is shown verbatim (an empty value
 * becomes "(empty)").
 */
export function displayGroupValue(
  key: string,
  raw: string,
  translator?: Translator | undefined,
): string {
  const word: (english: string) => string = (english: string): string => {
    return translator ? translator.translateTerm(english) : english;
  };

  if (!raw) {
    return word(translationKey("(empty)"));
  }

  const label: string | undefined =
    key === "statusCode"
      ? STATUS_LABELS[raw]
      : key === "kind"
        ? KIND_LABELS[raw]
        : undefined;

  return label ? word(label) : raw;
}
