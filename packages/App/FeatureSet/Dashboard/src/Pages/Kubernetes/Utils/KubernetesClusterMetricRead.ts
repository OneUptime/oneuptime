import { getSeriesNamedBy } from "../../../Utils/MetricSeriesKeys";
import AggregateModel from "Common/Types/BaseDatabase/AggregatedModel";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import MetricQueryConfigData, {
  ChartSeries,
} from "Common/Types/Metrics/MetricQueryConfigData";
import MetricQueryData from "Common/Types/Metrics/MetricQueryData";

/*
 * HOW A KUBERNETES CLUSTER'S CONTROL PLANE AND SERVICE MESH CHARTS READ ONE
 * METRIC (#12713, part 2).
 *
 * Each chart read its metric over the whole cluster, grouped by each
 * series' whole attribute map, with no getSeries: MetricCharts drew every
 * series as one zig-zag line (part 1, f830e336c9e, fixed the Insights page
 * the same way). Every fleet-wide chart now draws what its words say, by
 * the kind of metric it reads:
 *
 *   - A gauge (database size, requests in flight, pending pods, queue
 *     depth, cache entries, connections): a line each scrape target - the
 *     etcd member, API server, scheduler, CoreDNS or proxy the agent
 *     scraped it from - named for it, and MetricView's top 10 by default.
 *   - A counter (`*_total`): one exact line of the cluster's rate. A rate
 *     is taken per series - a counter's own labels and its target are its
 *     identity - so the read keeps each series' whole map, takes each one's
 *     latest value in the bucket (Max), turns each into a per-second rate,
 *     and adds them up (transformAsRate, sumSeries). A grouping by fewer
 *     keys would add samples or series together before the rate, and Sum
 *     counted each counter once per sample in the bucket. Before, these
 *     charts drew the running totals.
 *   - A histogram's `_sum`: the OpenTelemetry Prometheus receiver keeps a
 *     histogram under its base name, with its sum and count, so `*_sum` is
 *     no metric of its own and these charts drew nothing. They read the
 *     base name, whose average the server weighs by count - sum over count,
 *     a mean duration - a line each scrape target.
 */

// A line each scrape target: the endpoint a component's metrics came from.
export const SCRAPE_TARGET_SERIES_KEYS: Array<string> = [
  "resource.service.instance.id",
];

export type ClusterMetricKind = "counter" | "histogram" | "gauge";

/*
 * A series by its whole attribute map, keys in order: each counter series
 * on its own, so its rate is its own before sumSeries adds them up.
 */
export const getSeriesOfItsMap: (data: AggregateModel) => ChartSeries = (
  data: AggregateModel,
): ChartSeries => {
  const attributes: Record<string, unknown> =
    ((data as unknown as Record<string, unknown>)["attributes"] as
      | Record<string, unknown>
      | undefined) || {};

  const identity: string = Object.keys(attributes)
    .sort()
    .map((key: string): string => {
      return `${key}=${String(attributes[key])}`;
    })
    .join(",");

  return { title: identity };
};

const HISTOGRAM_SUM_SUFFIX: string = "_sum";
const COUNTER_SUFFIX: string = "_total";

export function getClusterMetricKind(metricName: string): ClusterMetricKind {
  if (metricName.endsWith(COUNTER_SUFFIX)) {
    return "counter";
  }

  if (metricName.endsWith(HISTOGRAM_SUM_SUFFIX)) {
    return "histogram";
  }

  return "gauge";
}

export interface ClusterMetricRead {
  // The metric read: a histogram's base name for its `_sum`.
  metricName: string;
  aggregation: AggregationType;
  grouping: Pick<MetricQueryData, "groupBy" | "groupByAttributeKeys">;
  drawing: Pick<
    MetricQueryConfigData,
    "getSeries" | "transformAsRate" | "sumSeries"
  >;
}

export function getClusterMetricRead(data: {
  metricName: string;
  aggregation: AggregationType;
  legend: string;
}): ClusterMetricRead {
  const kind: ClusterMetricKind = getClusterMetricKind(data.metricName);

  if (kind === "counter") {
    return {
      metricName: data.metricName,
      aggregation: AggregationType.Max,
      // Each series' whole map on purpose: a counter's rate is taken per series.
      grouping: { groupBy: { attributes: true } },
      drawing: {
        // Each series kept apart for its own rate; sumSeries adds them up.
        getSeries: getSeriesOfItsMap,
        transformAsRate: true,
        sumSeries: true,
      },
    };
  }

  return {
    metricName:
      kind === "histogram"
        ? data.metricName.slice(0, -HISTOGRAM_SUM_SUFFIX.length)
        : data.metricName,
    aggregation: kind === "histogram" ? AggregationType.Avg : data.aggregation,
    grouping: { groupByAttributeKeys: SCRAPE_TARGET_SERIES_KEYS },
    drawing: {
      getSeries: getSeriesNamedBy(SCRAPE_TARGET_SERIES_KEYS, data.legend),
    },
  };
}
