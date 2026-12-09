import { PrometheusExporter } from "@opentelemetry/exporter-prometheus";
import { InstrumentType } from "@opentelemetry/sdk-metrics";

/*
 * OneUptime's own metrics in Prometheus's text format (issue #12831), for the
 * Prometheus that already watches the rest of an installation: an HTTP
 * endpoint, off unless OPENTELEMETRY_PROMETHEUS_PORT is set, served by a
 * second metric reader beside the OTLP one (see Telemetry.getMeterProvider),
 * or alone. Telemetry.init builds it; the Helm chart sets the port from
 * metrics.prometheus.port.
 *
 * It listens on a port of its own, which nothing public serves: the Helm
 * chart reaches it through a ClusterIP Service per workload
 * (templates/metrics.yaml), and Docker Compose publishes nothing on it. The
 * NodeSDK is never given it, as it is given no metric reader at all (see
 * Telemetry.init).
 *
 * Each reader keeps its own copy of every metric: this one sends running
 * totals (cumulative), whatever the OTLP exporter's temporality is, and keeps
 * as many series per instrument as the OTLP reader does.
 */

export const PROMETHEUS_PORT_SETTING: string = "OPENTELEMETRY_PROMETHEUS_PORT";

export const PROMETHEUS_PORT_HELM_VALUE: string = "metrics.prometheus.port";

export const PROMETHEUS_METRICS_PATH: string = "/metrics";

/*
 * The series each reader keeps per instrument, above the SDK's default of
 * 2,000, so that the HTTP, database and ingest instruments, with their many
 * routes, do not overflow into otel.metric.overflow. The OTLP reader and the
 * Prometheus one keep the same number.
 */
export const METRIC_CARDINALITY_LIMIT: number = 5_000;

const PORT_REGEX: RegExp = /^[0-9]{1,5}$/;

// A Node system error's code, such as EADDRNOTAVAIL.
const ERROR_CODE_REGEX: RegExp = /^[A-Z_]+$/;

const HIGHEST_PORT: number = 65535;

export interface PrometheusPortSetting {
  // The port to serve the metrics on; null when they are not served.
  port: number | null;
  // The line for the operator when the setting is set but holds no port.
  problem: string | null;
}

/*
 * OPENTELEMETRY_PROMETHEUS_PORT as Telemetry.init reads it: empty, or not
 * set, serves nothing and says nothing; a port from 1 to 65535 serves the
 * metrics on it; anything else serves nothing, and says why.
 */
export const readPrometheusPort: (
  setting: string | undefined,
) => PrometheusPortSetting = (
  setting: string | undefined,
): PrometheusPortSetting => {
  const written: string = (setting || "").trim();

  if (!written) {
    return { port: null, problem: null };
  }

  const port: number = Number(written);

  if (!PORT_REGEX.test(written) || port < 1 || port > HIGHEST_PORT) {
    return {
      port: null,
      problem: `${PROMETHEUS_PORT_SETTING} (${PROMETHEUS_PORT_HELM_VALUE} in the Helm chart) is not a port from 1 to ${HIGHEST_PORT}, so OneUptime serves no Prometheus metrics. Set a free port, such as 9464, or leave it empty.`,
    };
  }

  return { port: port, problem: null };
};

/*
 * The line for a port the metrics cannot be served on, by the error's code
 * only: it never holds anything else the error says.
 */
export const describeServeFailure: (port: number, error: unknown) => string = (
  port: number,
  error: unknown,
): string => {
  const code: unknown =
    error && typeof error === "object"
      ? (error as { code?: unknown }).code
      : undefined;

  let reason: string = "it cannot listen on it";

  if (code === "EADDRINUSE") {
    reason = "another process already listens on it";
  } else if (code === "EACCES") {
    reason = "it is not allowed to listen on it";
  } else if (typeof code === "string" && ERROR_CODE_REGEX.test(code)) {
    reason = `it cannot listen on it (${code})`;
  }

  return `${PROMETHEUS_PORT_SETTING} (${PROMETHEUS_PORT_HELM_VALUE} in the Helm chart): OneUptime serves no Prometheus metrics on port ${port}: ${reason}. Set a free port.`;
};

/*
 * The line for a port set where OneUptime's own telemetry is turned off
 * (DISABLE_TELEMETRY): Telemetry.init then records no metric, so it serves
 * none. Docker Compose turns it off unless told otherwise.
 */
export const NOT_SERVED_WITH_TELEMETRY_OFF: string = [
  `${PROMETHEUS_PORT_SETTING} is set, but OneUptime's own telemetry is turned off in this service (DISABLE_TELEMETRY is true),`,
  "so it serves no Prometheus metrics.",
  "In Docker Compose, set DISABLE_TELEMETRY_FOR_APP (or DISABLE_TELEMETRY_FOR_PROBE for a probe) to false;",
  "in the Helm chart, the workload's disableTelemetryCollection.",
].join(" ");

/*
 * The Prometheus exporter, as a reader that keeps METRIC_CARDINALITY_LIMIT
 * series per instrument: the exporter takes no cardinality setting of its
 * own, and the SDK would keep 2,000.
 */
export class OneUptimePrometheusExporter extends PrometheusExporter {
  public override selectCardinalityLimit(
    _instrumentType: InstrumentType,
  ): number {
    return METRIC_CARDINALITY_LIMIT;
  }
}

/*
 * Starts serving the metrics on `port`, at PROMETHEUS_METRICS_PATH, on every
 * address of the pod or container (OTEL_EXPORTER_PROMETHEUS_HOST narrows it).
 * A port that cannot be listened on is told to `onServeFailure`, once, and
 * OneUptime carries on without the endpoint.
 *
 * Without the instrumentation scope as a label on every series: OneUptime
 * records nearly every metric through one meter, so the label would say
 * nothing. target_info holds the resource - service, version, pod.
 */
export const createPrometheusMetricReader: (data: {
  port: number;
  onServeFailure: (line: string) => void;
}) => OneUptimePrometheusExporter = (data: {
  port: number;
  onServeFailure: (line: string) => void;
}): OneUptimePrometheusExporter => {
  return new OneUptimePrometheusExporter(
    {
      port: data.port,
      endpoint: PROMETHEUS_METRICS_PATH,
      withoutScopeInfo: true,
    },
    (error: Error | void): void => {
      if (error) {
        data.onServeFailure(describeServeFailure(data.port, error));
      }
    },
  );
};
