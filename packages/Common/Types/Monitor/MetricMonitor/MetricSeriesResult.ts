import AggregatedResult from "../../BaseDatabase/AggregatedResult";
import Dictionary from "../../Dictionary";
import { JSONObject } from "../../JSON";
import MetricSeriesArrival from "./MetricSeriesArrival";

/*
 * A series' labels read back to the attributes they came from, when the
 * series is named otherwise (#10559): a PromQL series is named by its
 * labels, which spell each attribute's key the way PromQL does
 * (`resource_host_name` for `resource.host.name`), while its logs and spans
 * carry the attributes (PromQLLabelOrigins).
 */
export interface SeriesLabelAttributes {
  // The attributes, by key as stored, each with its value.
  attributes: Dictionary<string>;
  /*
   * The labels that came from no one attribute, by name: a label the
   * expression made, one only a metric has (`le`, `quantile`, its name),
   * and one more than one attribute made in what the check read.
   */
  notCarried: Array<string>;
}

/**
 * One series within a metric monitor evaluation. When a metric monitor
 * is configured with group-by attributes (e.g. host.name), the worker
 * splits the aggregated results into one entry per unique label
 * combination. Each series is then evaluated independently so the
 * criteria can fire one incident per affected series.
 *
 * `aggregatedResults` is aligned with the monitor's queryConfigs +
 * formulaConfigs arrays (same length, same order) so per-series
 * formula evaluation reuses the same indexing the criteria evaluator
 * expects.
 */
export default interface MetricSeriesResult {
  fingerprint: string;
  labels: JSONObject;
  aggregatedResults: Array<AggregatedResult>;
  /*
   * When this series' data arrived (MetricSeriesArrival), aligned with
   * `aggregatedResults`: null for a query or formula whose arrivals were not
   * read. Absent when none were (see MetricMonitorResponse
   * .metricResultArrivals).
   */
  arrivals?: Array<MetricSeriesArrival | null> | undefined;
  /*
   * A PromQL series' labels as the attributes they came from (above), for
   * what reads the series by its attributes: the links of its incident's
   * root cause to its logs and traces. Absent on any other series, whose
   * labels are its attributes' keys.
   */
  labelAttributes?: SeriesLabelAttributes | undefined;
}
