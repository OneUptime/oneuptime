// A Prometheus metric type, from metadata.
export enum PrometheusMetricType {
  Unknown = "unknown",
  Counter = "counter",
  Gauge = "gauge",
  Histogram = "histogram",
  GaugeHistogram = "gaugehistogram",
  Summary = "summary",
  Info = "info",
  StateSet = "stateset",
}

// 1.0's and 2.0's metric type enums share their numbers.
const METRIC_TYPE_BY_NUMBER: ReadonlyArray<PrometheusMetricType> = [
  PrometheusMetricType.Unknown,
  PrometheusMetricType.Counter,
  PrometheusMetricType.Gauge,
  PrometheusMetricType.Histogram,
  PrometheusMetricType.GaugeHistogram,
  PrometheusMetricType.Summary,
  PrometheusMetricType.Info,
  PrometheusMetricType.StateSet,
];

// The type a metadata's MetricType number names; Unknown for any other value.
export function metricTypeOf(value: unknown): PrometheusMetricType {
  if (typeof value === "number" && Number.isInteger(value)) {
    return METRIC_TYPE_BY_NUMBER[value] ?? PrometheusMetricType.Unknown;
  }

  return PrometheusMetricType.Unknown;
}
