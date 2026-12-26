import AggregatedModel from "../BaseDatabase/AggregatedModel";
import MetricAliasData from "./MetricAliasData";
import MetricQueryData from "./MetricQueryData";
import MetricQueryFallback from "./MetricQueryFallback";
import MetricsQuery from "./MetricsQuery";

export enum MetricChartType {
  LINE = "line",
  BAR = "bar",
  AREA = "area",
}

export interface ChartSeries {
  title: string;
}

export default interface MetricQueryConfigData {
  /*
   * Stable identity for this query, independent of its position in the
   * queryConfigs array. Chart layers key per-chart UI state (hidden
   * series, search, Top-N, sort) on this id so removing/reordering
   * queries doesn't transfer one chart's state to another. Assigned at
   * query-creation sites (ObjectID-based); older persisted configs won't
   * have it, so consumers must tolerate its absence. Intentionally NOT
   * part of the explorer URL serialization.
   */
  id?: string | undefined;
  metricAliasData?: MetricAliasData | undefined;
  metricQueryData: MetricQueryData;
  /**
   * Resource identity for event markers when the metric list is scoped by
   * entity membership instead of telemetry attributes (e.g. RUM, Inventory).
   * Kept separate from the metric filter: these identifiers are not stored
   * in its attributes map. An explicit empty scope suppresses event markers.
   */
  eventScope?: MetricsQuery["attributes"] | undefined;
  getSeries?: ((data: AggregatedModel) => ChartSeries) | undefined;
  chartType?: MetricChartType | undefined;
  /*
   * The chart's own figure for a value - "1.5 GiB", "2.3 GHz" - written in
   * English, as a page's shared formatters write it: the chart draws it
   * on its value axis, in its tooltip and in its series list in the
   * reader's digits and decimal sign, its unit kept (writeFigureInLanguage,
   * #8349, #8428).
   */
  yAxisValueFormatter?: ((value: number) => string) | undefined;
  /*
   * Optional post-aggregation transform of each datapoint's plotted
   * value. Runs before `transformAsRate`. Receives the raw aggregated
   * value plus the full datapoint (so the transform can read grouped
   * attributes like `resource.k8s.node.name`). Used, e.g., to turn a
   * Kubernetes CPU *cores* value into "% of its node's allocatable CPU"
   * by dividing each point by the node's capacity. Unset = no change.
   */
  transformValue?:
    | ((value: number, dataPoint: AggregatedModel) => number)
    | undefined;
  warningThreshold?: number | undefined;
  criticalThreshold?: number | undefined;
  /*
   * Optional user-chosen color for this query's series. Stored as a hex
   * string (e.g. "#6366f1") — the preset swatches write their palette hex
   * and the custom picker writes an arbitrary hex. When set, it becomes the
   * lead color for this query's chart (single-series → the series color;
   * grouped multi-series → the first series, with the default palette filling
   * the rest). Unset = auto-assigned from the chart-type palette.
   */
  color?: string | undefined;
  /*
   * Per-group color pins for GROUP-BY queries. Keyed by the individual
   * "key=value" segment that MetricCharts' series renderer emits for a
   * grouped series — e.g. { "service.name=api": "#f59e0b" }. Use "(unset)"
   * as the value for null/empty groups to match the series name. A series
   * whose composed name contains a pinned segment renders in that color
   * (first matching segment wins for multi-key group-bys); unpinned series
   * fall back to `color` (lead) then the chart-type palette. Stored as hex.
   */
  colorsByGroup?: Record<string, string> | undefined;
  /*
   * When true, the post-aggregation series points are transformed into
   * a per-second rate of change: `(value - previousValue) / Δt`. This is
   * the right view for OTel cumulative counters (e.g. `system.disk.io`,
   * `system.network.io`) — without it, the chart plots monotonically
   * growing bytes-since-process-start. Negative deltas (counter resets
   * on agent restart) are clamped to 0. The Sum and the Count of a
   * histogram are what was measured in each step already
   * (`AggregatedResult.measuredPer`): each is divided by the length of
   * its step.
   */
  transformAsRate?: boolean | undefined;
  /*
   * When true, the query's groups - each a series of its own, after
   * `transformValue` and `transformAsRate` - are added up into ONE line,
   * named for the query's legend: a total taken from its parts (#12713).
   * A cluster's pods' memory is each pod's memory, read per pod and added
   * up per point in time: summed on the server instead, a bucket holding
   * two of a pod's samples would count the pod twice, and averaged, it
   * would be one pod's. Every group is read for it, whatever the chart's
   * Top-N (a total of the top ten is no total), and the chart shows no
   * Top-N controls for it. Plain persisted data like the fields above.
   */
  sumSeries?: boolean | undefined;
  /*
   * When true, this query is drawn on the PREVIOUS query's chart panel,
   * sharing its axes, instead of getting a panel of its own. Consecutive
   * flagged queries chain onto the same panel. Has no effect on the
   * first query, or when the previous query produced no result (the
   * query then falls back to its own panel). Both queries are evaluated
   * over the SAME time window — this is a same-window visual overlay,
   * not a period-over-period time shift. Plain persisted data like the
   * fields above (dashboards, saved views, explorer URLs).
   */
  overlayWithPreviousQuery?: boolean | undefined;
  /*
   * Opt-in: a query the Dashboard's Chart widget draws in this one's place
   * when this one has no data in the window, with a hint saying why (see
   * MetricQueryFallback). Unset = the query is drawn as it is, with no
   * second request. Not part of the explorer URL serialization: a link from
   * a chart opens the query it was drawing.
   */
  fallback?: MetricQueryFallback | undefined;
}
