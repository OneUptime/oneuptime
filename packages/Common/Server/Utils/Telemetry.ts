import OpenTelemetryAPI, {
  /*
   * diag,
   * DiagConsoleLogger,
   * DiagLogLevel,
   */
  Meter,
  type AttributeValue,
  type Attributes,
  type ObservableCounter,
  type ObservableGauge,
  type ObservableResult,
  type ObservableUpDownCounter,
  type UpDownCounter,
} from "@opentelemetry/api";
import { Logger, logs, SeverityNumber } from "@opentelemetry/api-logs";
import {
  Counter,
  Histogram,
  MetricOptions,
} from "@opentelemetry/api/build/src/metrics/Metric";
import { OTLPLogExporter } from "@opentelemetry/exporter-logs-otlp-http";
import { OTLPMetricExporter } from "@opentelemetry/exporter-metrics-otlp-proto";
import { OTLPTraceExporter } from "@opentelemetry/exporter-trace-otlp-proto";
import { AWSXRayIdGenerator } from "@opentelemetry/id-generator-aws-xray";
import { CompressionAlgorithm } from "@opentelemetry/otlp-exporter-base";
import { Resource, resourceFromAttributes } from "@opentelemetry/resources";
import {
  LoggerProvider,
  LogRecordProcessor,
  type LoggerProviderConfig,
} from "@opentelemetry/sdk-logs";
import {
  MeterProvider,
  MetricReader,
  PeriodicExportingMetricReader,
} from "@opentelemetry/sdk-metrics";
import type { PushMetricExporter } from "@opentelemetry/sdk-metrics/build/src/export/MetricExporter";
import * as opentelemetry from "@opentelemetry/sdk-node";
import { Sampler, SpanExporter } from "@opentelemetry/sdk-trace-base";
import {
  ATTR_SERVICE_NAME,
  ATTR_SERVICE_VERSION,
} from "@opentelemetry/semantic-conventions";
import URL from "../../Types/API/URL";
import Dictionary from "../../Types/Dictionary";
import { AppVersion, Env, DisableTelemetry } from "../EnvironmentConfig";
import logger, { EXTERNAL_FAULT } from "./Logger";
import GracefulShutdown, { ShutdownPriority } from "./GracefulShutdown";
import ContextSpanProcessor from "./Telemetry/ContextSpanProcessor";
import TraceSampling from "./Telemetry/TraceSampling";
import { createSpanExportProcessor } from "./Telemetry/SpanExportQueue";
import { createLogExportProcessor } from "./Telemetry/LogExportQueue";
import ErrorClassResolver from "./Telemetry/ErrorClassResolver";
import { isAnsweredAsClientRefusal } from "./ClientRefusal";
import ErrorClass, {
  isNonActionableErrorClass,
  markErrorReported,
} from "../../Types/Telemetry/ErrorClass";
import { ERROR_CLASS_ATTRIBUTE_KEY } from "../../Types/Telemetry/UnitOfWork";
import RuntimeMetrics from "./Telemetry/RuntimeMetrics";
import { getKubernetesResourceAttributes } from "./Telemetry/KubernetesResourceAttributes";
import {
  describeSignalsExportedWithoutAHeader,
  describeUnreadableOtlpHeaders,
  exportsOtlpSignal,
  OTLP_EXPORTER_HEADERS_SETTING,
  OTLP_SIGNALS,
  OtlpSignal,
  readOtlpExporterHeaders,
  type OtlpExporterHeaders,
} from "./Telemetry/OtlpExporterHeaders";
import {
  createPrometheusMetricReader,
  METRIC_CARDINALITY_LIMIT,
  NOT_SERVED_WITH_TELEMETRY_OFF,
  OneUptimePrometheusExporter,
  PROMETHEUS_PORT_SETTING,
  readPrometheusPort,
  type PrometheusPortSetting,
} from "./Telemetry/PrometheusMetricsEndpoint";
import SelfMonitoringExport, {
  isSameSelfMonitoringTarget,
  markAsSelfTelemetry,
  type SelfMonitoringTarget,
} from "./Telemetry/SelfMonitoringExport";
import SelfMonitoringState from "./Telemetry/SelfMonitoringState";
import fs from "fs";
import os from "os";

type ResourceWithRawAttributes = Resource & {
  getRawAttributes?: () => Array<[string, AttributeValue | undefined]>;
};

/*
 * Enable this line to see debug logs
 * diag.setLogger(new DiagConsoleLogger(), DiagLogLevel.DEBUG);
 */

export type Span = opentelemetry.api.Span;
export type SpanStatus = opentelemetry.api.SpanStatus;
export type SpanException = opentelemetry.api.Exception;
export type SpanOptions = opentelemetry.api.SpanOptions;
export type TelemetryLogger = Logger;
export { SeverityNumber };
export type TelemetryAttributes = opentelemetry.api.Attributes;
export type TelemetryCounter = Counter<opentelemetry.api.Attributes>;
export type TelemetryHistogram = Histogram<opentelemetry.api.Attributes>;
export type TelemetryUpDownCounter =
  UpDownCounter<opentelemetry.api.Attributes>;
export type TelemetryObservableGauge = ObservableGauge<Attributes>;
export type TelemetryObservableCounter = ObservableCounter<Attributes>;
export type TelemetryObservableUpDownCounter =
  ObservableUpDownCounter<Attributes>;
export type TelemetryObservableCallback = (
  result: ObservableResult<Attributes>,
) => void | Promise<void>;

export enum SpanStatusCode {
  UNSET = 0,
  OK = 1,
  ERROR = 2,
}

export enum SpanKind {
  INTERNAL = 0,
  SERVER = 1,
  CLIENT = 2,
  PRODUCER = 3,
  CONSUMER = 4,
}

/*
 * Tells a descriptive error `code` ("ECONNREFUSED") from one that is really a
 * status number in disguise (an HTTP status, a Postgres SQLSTATE). See
 * Telemetry.getExceptionTypeName.
 */
const NUMERIC_ONLY_REGEX: RegExp = /^\d+$/;

export default class Telemetry {
  public static sdk: opentelemetry.NodeSDK | null = null;

  public static logger: Logger | null = null;

  private static cachedLoggerProvider: LoggerProvider | null = null;

  public static meter: Meter | null = null;

  public static meterProvider: MeterProvider | null = null;

  public static loggerProvider: LoggerProvider | null = null;

  public static metricReader: PeriodicExportingMetricReader | undefined;

  /*
   * The reader that serves OneUptime's own metrics to Prometheus, when
   * OPENTELEMETRY_PROMETHEUS_PORT is set (#12831): beside metricReader, the
   * OTLP one, or alone. See PrometheusMetricsEndpoint.
   */
  public static prometheusReader: OneUptimePrometheusExporter | undefined;

  public static serviceName: string | null = null;

  /*
   * How this process sends its own telemetry to the project that watches
   * OneUptime (#12833), when it may: made by init for the App and the
   * probes (selfMonitoring) when their environment names no OTLP endpoint,
   * and switched on and off by applySelfMonitoring. Null in every other
   * process, and in one whose environment names an endpoint: that wins.
   */
  private static selfMonitoring: SelfMonitoringExport | null = null;

  // The change being applied: one at a time, in the order asked.
  private static selfMonitoringApplying: Promise<void> = Promise.resolve();

  private static isShutdownHandlerRegistered: boolean = false;

  /*
   * True only when init() installed a real OTLP span exporter. @CaptureSpan
   * consults this to skip span creation entirely on deployments that never
   * export traces — without an exporter the spans go nowhere, but the wrapper
   * would still pay attribute flattening, span allocation, and an
   * AsyncLocalStorage context switch on every decorated call, which includes
   * hot ingest paths that run millions of times per minute.
   */
  private static spanExportEnabled: boolean = false;

  public static isSpanExportEnabled(): boolean {
    // Or sent to the project that watches OneUptime (#12833).
    return this.spanExportEnabled || SelfMonitoringState.isExporting();
  }

  public static isLogExportEnabled(): boolean {
    if (SelfMonitoringState.isTelemetryDisabled()) {
      return false;
    }

    return this.loggerProvider !== null;
  }

  /*
   * Whether the operator has been told about a header OneUptime cannot read.
   * They are told once a process, however often the headers are read.
   */
  private static hasWarnedAboutUnreadableHeaders: boolean = false;

  /*
   * The headers the exporters send, from OPENTELEMETRY_EXPORTER_OTLP_HEADERS:
   * name=value pairs separated by ';', or by ',' with percent-encoded values
   * as in OTEL_EXPORTER_OTLP_HEADERS, each split at its first '=' so that a
   * value may hold '=' (see OtlpExporterHeaders).
   */
  public static getHeaders(): Dictionary<string> {
    const read: OtlpExporterHeaders = this.readHeaders();

    this.warnAboutUnreadableHeaders(read);

    return read.headers;
  }

  private static readHeaders(): OtlpExporterHeaders {
    return readOtlpExporterHeaders(process.env[OTLP_EXPORTER_HEADERS_SETTING]);
  }

  private static warnAboutUnreadableHeaders(read: OtlpExporterHeaders): void {
    const unreadable: string | null = describeUnreadableOtlpHeaders(read);

    if (!unreadable || this.hasWarnedAboutUnreadableHeaders) {
      return;
    }

    this.hasWarnedAboutUnreadableHeaders = true;

    /*
     * Logged at WARN severity, through error(): EXTERNAL_FAULT marks a
     * setting the operator wrote, so the line is a warning and never an
     * Issue, yet it still prints under LOG_LEVEL=ERROR - the level
     * config.example.env shipped until #12762, which installs made before
     * then keep - where warn() would print nothing. The line names each
     * header by its place only, never by a name or a value.
     */
    logger.error(unreadable, EXTERNAL_FAULT);
  }

  /*
   * Whether this process's environment names an OTLP endpoint
   * (OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT), without reading it as a URL:
   * one that does sends there, and never to the project that watches
   * OneUptime (#12833).
   */
  public static hasOtlpEndpointSetting(): boolean {
    return Boolean(process.env["OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT"]?.trim());
  }

  public static getOtlpEndpoint(): URL | null {
    const raw: string | undefined =
      process.env["OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT"]?.trim();

    if (!raw) {
      return null;
    }

    return URL.fromString(raw);
  }

  public static getOltpLogsEndpoint(): URL | null {
    const oltpEndpoint: URL | null = this.getOtlpEndpoint();

    if (!oltpEndpoint) {
      return null;
    }

    return oltpEndpoint.addRoute("/v1/logs");
  }

  public static getOltpMetricsEndpoint(): URL | null {
    const oltpEndpoint: URL | null = this.getOtlpEndpoint();

    if (!oltpEndpoint) {
      return null;
    }

    return oltpEndpoint.addRoute("/v1/metrics");
  }

  public static getOltpTracesEndpoint(): URL | null {
    const oltpEndpoint: URL | null = this.getOtlpEndpoint();

    if (!oltpEndpoint) {
      return null;
    }

    return oltpEndpoint.addRoute("/v1/traces");
  }

  private static readBoundedEnvMs(
    envName: string,
    defaultValue: number,
    min: number,
    max: number,
  ): number {
    const raw: string | undefined = process.env[envName]?.trim();

    if (!raw) {
      return defaultValue;
    }

    const parsed: number = Number(raw);

    if (!Number.isFinite(parsed) || parsed <= 0) {
      return defaultValue;
    }

    return Math.min(max, Math.max(min, Math.floor(parsed)));
  }

  public static getResource(data: { serviceName: string }): Resource {
    return resourceFromAttributes({
      /*
       * Kubernetes identity first so the service attributes below can never be
       * shadowed by it. Traces, metrics and logs all share this resource, so
       * all three attribute a OneUptime pod to the same pod — see
       * KubernetesResourceAttributes for why a pod must not look like a host.
       */
      ...getKubernetesResourceAttributes({
        env: process.env,
        hostname: os.hostname(),
        readServiceAccountNamespace: (): string | null => {
          const file: string =
            "/var/run/secrets/kubernetes.io/serviceaccount/namespace";
          return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
        },
      }),
      [ATTR_SERVICE_NAME]: data.serviceName,
      [ATTR_SERVICE_VERSION]: AppVersion,
      ["deployment.environment"]: Env,
      ["deployment.environment.name"]: Env,
    });
  }

  public static init(data: {
    serviceName: string;
    /*
     * Whether this process may send its own telemetry to the project that
     * watches OneUptime, once a master admin turns it on (#12833): the App
     * and the probes. Not when its environment names an OTLP endpoint
     * (OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT): that wins.
     */
    selfMonitoring?: boolean | undefined;
  }): opentelemetry.NodeSDK | null {
    this.serviceName = data.serviceName;

    const monitorsItself: boolean =
      data.selfMonitoring === true && !this.hasOtlpEndpointSetting();

    if (DisableTelemetry) {
      /*
       * Nothing is recorded, so nothing is served: an operator who set the
       * Prometheus port is told why it does not answer.
       */
      if (process.env[PROMETHEUS_PORT_SETTING]?.trim()) {
        logger.error(NOT_SERVED_WITH_TELEMETRY_OFF, EXTERNAL_FAULT);
      }

      /*
       * DISABLE_TELEMETRY, Docker Compose's default for OneUptime's own
       * services, still lets a master admin turn on Monitor This OneUptime
       * (#12833). The MeterProvider is made now, with its one reader, which
       * sends nothing until then: a provider takes its readers only when it
       * is made, and an instrument made before it is registered never
       * records. The rest - the tracer provider, the logger provider, the
       * runtime metrics - waits for it to be turned on.
       */
      if (monitorsItself && !this.selfMonitoring) {
        try {
          this.selfMonitoring = this.createSelfMonitoring(data.serviceName);
          this.meter = null;
          this.meterProvider = null;
          this.getMeterProvider();
          this.getMeter();
          this.registerShutdownHandler();
        } catch (err) {
          this.selfMonitoring = null;
          logger.error(
            "OneUptime could not get ready to send its own telemetry to the project that watches it (Admin Dashboard > Settings > Monitor This OneUptime), so this process sends none.",
          );
          logger.error(err);
        }
      }

      return null;
    }

    if (!this.sdk) {
      /*
       * Read quietly here: the operator is told about a header OneUptime
       * cannot read once the logger provider below is in place, so that,
       * when the other headers can be sent, the warning reaches the exported
       * logs too, not only the process's own output.
       */
      const headersRead: OtlpExporterHeaders = this.readHeaders();

      const headers: Dictionary<string> = headersRead.headers;

      /*
       * A signal is exported only with a header: one of OneUptime's own, or
       * one its exporter reads from OTEL_EXPORTER_OTLP_HEADERS or the
       * signal's own OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS, which every OTLP
       * exporter sends under OneUptime's own headers (#8884). Or without
       * one, when OPENTELEMETRY_EXPORTER_OTLP_HEADERS is none: for a
       * collector that asks for no header (#12834).
       */
      const exportsSignal: (signal: OtlpSignal) => boolean = (
        signal: OtlpSignal,
      ): boolean => {
        return exportsOtlpSignal({
          read: headersRead,
          environment: process.env,
          signal: signal,
        });
      };

      let traceExporter: SpanExporter | undefined = undefined;

      if (this.getOltpTracesEndpoint() && exportsSignal(OtlpSignal.Traces)) {
        traceExporter = new OTLPTraceExporter({
          url: this.getOltpTracesEndpoint()!.toString(),
          headers: headers,
          compression: CompressionAlgorithm.GZIP,
        }) as unknown as SpanExporter;
        this.spanExportEnabled = true;
      }

      if (this.getOltpMetricsEndpoint() && exportsSignal(OtlpSignal.Metrics)) {
        const metricExporter: PushMetricExporter = new OTLPMetricExporter({
          url: this.getOltpMetricsEndpoint()!.toString(),
          headers: headers,
          compression: CompressionAlgorithm.GZIP,
        }) as unknown as PushMetricExporter;

        const exportIntervalMillis: number = this.readBoundedEnvMs(
          "OTEL_METRIC_EXPORT_INTERVAL",
          60_000,
          1_000,
          600_000,
        );
        const exportTimeoutMillis: number = Math.min(
          exportIntervalMillis,
          this.readBoundedEnvMs(
            "OTEL_METRIC_EXPORT_TIMEOUT",
            30_000,
            1_000,
            300_000,
          ),
        );

        /*
         * No aggregation-selector shim is needed anymore: the OTLP metric
         * exporter and the sdk-metrics package now come from the same release
         * line, so the exporter's default selector already matches the SDK.
         * Raise the default per-instrument cardinality limit above the SDK's
         * 2,000 so multi-route HTTP/DB/ingest instruments do not silently
         * overflow into otel.metric.overflow.
         */
        this.metricReader = new PeriodicExportingMetricReader({
          exporter: metricExporter,
          exportIntervalMillis: exportIntervalMillis,
          exportTimeoutMillis: exportTimeoutMillis,
          cardinalityLimits: {
            default: METRIC_CARDINALITY_LIMIT,
          },
        });
      }

      /*
       * OneUptime's own metrics for Prometheus to scrape, on the port
       * OPENTELEMETRY_PROMETHEUS_PORT names (#12831): a second reader, with
       * or without the OTLP one. A setting that is not a port, or a port
       * that is taken, is told to the operator (below, once the logger
       * provider is in place), and nothing is served.
       */
      const prometheusPort: PrometheusPortSetting = readPrometheusPort(
        process.env[PROMETHEUS_PORT_SETTING],
      );

      if (prometheusPort.port !== null) {
        this.prometheusReader = createPrometheusMetricReader({
          port: prometheusPort.port,
          onServeFailure: (line: string): void => {
            logger.error(line, EXTERNAL_FAULT);
          },
        });
      }

      /*
       * A reader more for the App and the probes, which sends nothing until
       * a master admin turns on Monitor This OneUptime (#12833).
       */
      if (monitorsItself && !this.selfMonitoring) {
        this.selfMonitoring = this.createSelfMonitoring(data.serviceName);
      }

      /*
       * Build the MeterProvider before the span/log export queues so both
       * SpanExportQueue and LogExportQueue can register their self-observability
       * drop/queue metrics on the live provider. Also clear any pre-init
       * cached meter so instruments created after init() bind to the real
       * MeterProvider rather than a pre-init no-op meter.
       */
      this.meter = null;
      if (
        (this.metricReader || this.prometheusReader || this.selfMonitoring) &&
        this.meterProvider
      ) {
        this.meterProvider = null;
      }
      const meterProvider: MeterProvider = this.getMeterProvider();
      this.getMeter();

      const resource: Resource = this.getResource({
        serviceName: data.serviceName,
      });

      const logRecordProcessors: Array<LogRecordProcessor> = [];

      const loggerProviderResource: ResourceWithRawAttributes =
        resource as unknown as ResourceWithRawAttributes;

      if (typeof loggerProviderResource.getRawAttributes !== "function") {
        loggerProviderResource.getRawAttributes = () => {
          return Object.entries(resource.attributes) as Array<
            [string, AttributeValue | undefined]
          >;
        };
      }

      if (this.getOltpLogsEndpoint() && exportsSignal(OtlpSignal.Logs)) {
        const logExporter: OTLPLogExporter = new OTLPLogExporter({
          url: this.getOltpLogsEndpoint()!.toString(),
          headers: headers,
          compression: CompressionAlgorithm.GZIP,
        });

        logRecordProcessors.push(
          createLogExportProcessor({
            exporter: logExporter,
            meterProvider: meterProvider,
          }),
        );
      }

      if (logRecordProcessors.length > 0) {
        const loggerProviderConfig: LoggerProviderConfig & {
          processors?: Array<LogRecordProcessor>;
          meterProvider?: MeterProvider;
        } = {
          resource: loggerProviderResource,
          processors: logRecordProcessors,
          meterProvider: meterProvider,
        };

        this.loggerProvider = new LoggerProvider(loggerProviderConfig);
        this.cachedLoggerProvider = this.loggerProvider;
        this.logger = this.loggerProvider.getLogger("default");

        logs.setGlobalLoggerProvider(this.loggerProvider);
      } else {
        this.loggerProvider = null;
        this.cachedLoggerProvider = null;
        this.logger = null;
      }

      this.warnAboutUnreadableHeaders(headersRead);

      if (prometheusPort.problem) {
        logger.error(prometheusPort.problem, EXTERNAL_FAULT);
      }

      /*
       * Every signal is exported only with a header, or with headers set to
       * none. An endpoint set without one used to send nothing and say
       * nothing, so the operator found an empty backend and no reason for
       * it. With no header for any signal the line is
       * NOTHING_EXPORTED_WITHOUT_A_HEADER; with headers for some signals
       * only, in their own OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS, it names
       * the others.
       */
      if (this.getOtlpEndpoint()) {
        const notExported: string | null =
          describeSignalsExportedWithoutAHeader(
            OTLP_SIGNALS.filter((signal: OtlpSignal): boolean => {
              return !exportsSignal(signal);
            }),
          );

        if (notExported) {
          logger.error(notExported, EXTERNAL_FAULT);
        }
      }

      const hasAnyExporter: boolean = Boolean(
        traceExporter || this.metricReader || logRecordProcessors.length > 0,
      );

      /*
       * Which traces are kept (TraceSampling): every request, job and cron
       * run, and one telemetry ingest request in ten, unless the operator
       * set other ratios - or OTEL_TRACES_SAMPLER, which the SDK then reads
       * itself. Without a trace exporter there is nothing to sample, unless
       * the spans may go to the project that watches OneUptime (#12833).
       */
      const sampler: Sampler | undefined =
        traceExporter || this.selfMonitoring
          ? TraceSampling.createSampler()
          : undefined;

      /*
       * Explicitly pass empty arrays for signals managed directly by
       * Telemetry (metrics via this.meterProvider, logs via
       * this.loggerProvider) or disabled (traces when traceExporter is
       * undefined). Leaving metricReaders, spanProcessors or
       * logRecordProcessors undefined causes NodeSDK to fall back to
       * OTEL_*_EXPORTER defaults ("otlp" -> http://localhost:4318),
       * spawning rogue background exporters and timers or a duplicate
       * LoggerProvider over the same processor instances.
       */
      const nodeSdkConfiguration: Partial<opentelemetry.NodeSDKConfiguration> =
        {
          idGenerator: new AWSXRayIdGenerator(),
          ...(sampler ? { sampler: sampler } : {}),
          instrumentations: [],
          /*
           * A process whose spans may go to the project that watches
           * OneUptime sends them nowhere else (its environment names no
           * endpoint), so its tracer's resource carries the mark.
           */
          resource: (this.selfMonitoring
            ? markAsSelfTelemetry(loggerProviderResource)
            : loggerProviderResource) as unknown as opentelemetry.NodeSDKConfiguration["resource"],
          autoDetectResources: hasAnyExporter || Boolean(this.selfMonitoring),
          metricReaders: [],
          spanProcessors: traceExporter
            ? [
                new ContextSpanProcessor(),
                createSpanExportProcessor({
                  exporter: traceExporter,
                  meterProvider: meterProvider,
                }),
              ]
            : this.selfMonitoring
              ? [this.selfMonitoring.spanProcessor]
              : [],
          logRecordProcessors: [],
        };

      const sdk: opentelemetry.NodeSDK = new opentelemetry.NodeSDK(
        nodeSdkConfiguration,
      );

      /*
       * Flush traces / metrics / logs last (Telemetry tier) so spans, metrics
       * and logs emitted by the rest of the shutdown still get exported.
       * Telemetry owns meterProvider and loggerProvider directly (outside
       * NodeSDK), so all three must be shut down here — otherwise the final
       * metric export interval and buffered logs are lost on process exit.
       * GracefulShutdown owns process.exit — this handler must NOT call it.
       */
      this.registerShutdownHandler();

      sdk.start();

      this.sdk = sdk;

      /*
       * Not yet in a process whose metrics nothing reads but the project
       * that watches OneUptime: applySelfMonitoring starts them when a
       * master admin turns that on.
       */
      if (!this.selfMonitoring || this.isMetricsEnabled()) {
        this.initRuntimeMetrics();
      }
    }

    return this.sdk;
  }

  private static initRuntimeMetrics(): void {
    try {
      RuntimeMetrics.init();
    } catch (err) {
      logger.error("Failed to initialize runtime metrics");
      logger.error(err);
    }
  }

  private static registerShutdownHandler(): void {
    if (this.isShutdownHandlerRegistered) {
      return;
    }

    this.isShutdownHandlerRegistered = true;

    GracefulShutdown.registerHandler(
      "Telemetry",
      ShutdownPriority.Telemetry,
      async (): Promise<void> => {
        await this.shutdown();
      },
    );
  }

  private static createSelfMonitoring(
    serviceName: string,
  ): SelfMonitoringExport {
    const exportIntervalMillis: number = this.readBoundedEnvMs(
      "OTEL_METRIC_EXPORT_INTERVAL",
      60_000,
      1_000,
      600_000,
    );

    return new SelfMonitoringExport({
      logResource: this.getResource({ serviceName: serviceName }),
      exportIntervalMillis: exportIntervalMillis,
      exportTimeoutMillis: Math.min(
        exportIntervalMillis,
        this.readBoundedEnvMs(
          "OTEL_METRIC_EXPORT_TIMEOUT",
          30_000,
          1_000,
          300_000,
        ),
      ),
      /*
       * A warning that never becomes an Issue (EXTERNAL_FAULT), and that
       * prints under LOG_LEVEL=ERROR too: the project's key turned off, or
       * OneUptime's own telemetry ingest down.
       */
      reportFailure: (line: string): void => {
        logger.error(line, EXTERNAL_FAULT);
      },
    });
  }

  /*
   * Whether this process may send its own telemetry to the project that
   * watches OneUptime (#12833): the App and the probes, unless their
   * environment names an OTLP endpoint.
   */
  public static isSelfMonitoringAvailable(): boolean {
    return this.selfMonitoring !== null;
  }

  /*
   * Sends this process's own metrics, traces and logs to `target` from now
   * on, or stops (null): Admin Dashboard > Settings > Monitor This
   * OneUptime, as SelfMonitoringWatcher reads it in the App and the /alive
   * answer tells a global probe (#12833). Nothing changes in a process that
   * may not (isSelfMonitoringAvailable). One change at a time, in the order
   * asked; it never throws.
   */
  public static applySelfMonitoring(
    target: SelfMonitoringTarget | null,
  ): Promise<void> {
    const applying: Promise<void> = this.selfMonitoringApplying
      .then(async (): Promise<void> => {
        await this.applySelfMonitoringNow(target);
      })
      .catch((err: unknown): void => {
        logger.error(
          "Could not change whether OneUptime sends its own telemetry to the project that watches it (Admin Dashboard > Settings > Monitor This OneUptime).",
        );
        logger.error(err);
      });

    this.selfMonitoringApplying = applying;

    return applying;
  }

  private static async applySelfMonitoringNow(
    target: SelfMonitoringTarget | null,
  ): Promise<void> {
    const selfMonitoring: SelfMonitoringExport | null = this.selfMonitoring;

    if (
      !selfMonitoring ||
      isSameSelfMonitoringTarget(target, selfMonitoring.getTarget())
    ) {
      return;
    }

    const wasOn: boolean = selfMonitoring.getTarget() !== null;

    if (target && !this.sdk) {
      this.startSelfMonitoringTracing(selfMonitoring);
    }

    await selfMonitoring.sendTo(target, this.getMeterProvider());

    // Logger sends through it while it is on (getLogger).
    this.loggerProvider = selfMonitoring.getLoggerProvider();

    if (!target) {
      logger.info(
        "OneUptime stopped sending its own metrics, traces and logs to the project that watches it (Admin Dashboard > Settings > Monitor This OneUptime).",
      );
      return;
    }

    // Registered once: a second call does nothing.
    this.initRuntimeMetrics();

    logger.info(
      wasOn
        ? `OneUptime now sends its own metrics, traces and logs to ${target.endpoint}, with the project's current ingestion key.`
        : `OneUptime now sends its own metrics, traces and logs (INFO and above) to the project that watches it, at ${target.endpoint} (Admin Dashboard > Settings > Monitor This OneUptime).`,
    );
  }

  /*
   * The tracer provider of a process that started with DISABLE_TELEMETRY,
   * made the first time Monitor This OneUptime is on: its spans go to the
   * project that watches OneUptime, and nowhere else.
   */
  private static startSelfMonitoringTracing(
    selfMonitoring: SelfMonitoringExport,
  ): void {
    const sampler: Sampler | undefined = TraceSampling.createSampler();

    const sdk: opentelemetry.NodeSDK = new opentelemetry.NodeSDK({
      idGenerator: new AWSXRayIdGenerator(),
      ...(sampler ? { sampler: sampler } : {}),
      instrumentations: [],
      resource: markAsSelfTelemetry(
        this.getResource({ serviceName: this.serviceName || "default" }),
      ) as unknown as opentelemetry.NodeSDKConfiguration["resource"],
      autoDetectResources: true,
      metricReaders: [],
      spanProcessors: [selfMonitoring.spanProcessor],
      logRecordProcessors: [],
    });

    sdk.start();

    this.sdk = sdk;
  }

  public static async shutdown(): Promise<void> {
    RuntimeMetrics.shutdown();

    const shutdownTasks: Array<Promise<void>> = [];

    if (this.sdk) {
      shutdownTasks.push(this.sdk.shutdown());
    }

    if (this.meterProvider) {
      shutdownTasks.push(this.meterProvider.shutdown());
    }

    // The one that sends to the project that watches OneUptime closes below.
    if (
      this.loggerProvider &&
      this.loggerProvider !== this.selfMonitoring?.getLoggerProvider()
    ) {
      shutdownTasks.push(this.loggerProvider.shutdown());
    }

    await Promise.allSettled(shutdownTasks);

    /*
     * After the tracer and meter providers, which send their last spans
     * and metrics through it.
     */
    if (this.selfMonitoring) {
      await this.selfMonitoring.shutdown();
    }
  }

  public static getLogger(): Logger | null {
    if (!this.loggerProvider) {
      return null;
    }

    if (!this.logger || this.cachedLoggerProvider !== this.loggerProvider) {
      this.cachedLoggerProvider = this.loggerProvider;
      this.logger = this.loggerProvider.getLogger("default");
    }

    return this.logger;
  }

  public static getMeterProvider(): MeterProvider {
    if (!this.meterProvider) {
      /*
       * Every reader Telemetry.init built: the OTLP one, and the one that
       * serves Prometheus (#12831). Each keeps its own copy of every metric.
       */
      const readers: Array<MetricReader> = [];

      if (this.metricReader) {
        readers.push(this.metricReader);
      }

      if (this.prometheusReader) {
        readers.push(this.prometheusReader);
      }

      // And the one for the project that watches OneUptime (#12833).
      if (this.selfMonitoring) {
        readers.push(this.selfMonitoring.metricReader);
      }

      this.meterProvider = new MeterProvider({
        resource: this.getResource({
          serviceName: this.serviceName || "default",
        }),
        readers: readers,
      });

      OpenTelemetryAPI.metrics.setGlobalMeterProvider(this.meterProvider);
    }

    return this.meterProvider;
  }

  public static getMeter(): Meter {
    if (!this.meter) {
      this.meter = OpenTelemetryAPI.metrics.getMeter("default");
    }

    return this.meter;
  }

  public static getCounter(data: {
    name: string;
    description: string;
    unit?: string;
  }): Counter {
    const { name, description } = data;

    const metricOptions: MetricOptions = {
      description: description,
    };

    if (data.unit) {
      metricOptions.unit = data.unit;
    }

    const counter: Counter<opentelemetry.api.Attributes> =
      this.getMeter().createCounter(name, metricOptions);

    if (!this.selfMonitoring) {
      return counter;
    }

    /*
     * In a process that may send its metrics to the project that watches
     * OneUptime (#12833), its reader is there from the start: a count is
     * made only while something reads it, not kept while nothing is sent.
     */
    return {
      add: (
        value: number,
        attributes?: opentelemetry.api.Attributes,
        context?: opentelemetry.api.Context,
      ): void => {
        if (Telemetry.isMetricsEnabled()) {
          counter.add(value, attributes, context);
        }
      },
    };
  }

  // guage

  public static getGauge(data: {
    name: string;
    description: string;
    unit?: string;
  }): opentelemetry.api.UpDownCounter<opentelemetry.api.Attributes> {
    const { name, description } = data;

    const metricOptions: MetricOptions = {
      description: description,
    };

    if (data.unit) {
      metricOptions.unit = data.unit;
    }

    const guage: opentelemetry.api.UpDownCounter<opentelemetry.api.Attributes> =
      this.getMeter().createUpDownCounter(name, metricOptions);

    return guage;
  }

  // histogram

  public static getHistogram(data: {
    name: string;
    description: string;
    unit?: string;
    /*
     * The bucket boundaries, for a histogram whose values the SDK's default
     * buckets do not fit: those end at 10,000, so every value above lands in
     * one overflow bucket - a latency of seconds to minutes, in ms, has no
     * percentiles at all without boundaries of its own.
     */
    explicitBucketBoundaries?: Array<number> | undefined;
  }): Histogram {
    const { name, description } = data;

    const metricOptions: MetricOptions = {
      description: description,
    };

    if (data.unit) {
      metricOptions.unit = data.unit;
    }

    if (
      data.explicitBucketBoundaries &&
      data.explicitBucketBoundaries.length > 0
    ) {
      metricOptions.advice = {
        explicitBucketBoundaries: [...data.explicitBucketBoundaries],
      };
    }

    const histogram: Histogram<opentelemetry.api.Attributes> =
      this.getMeter().createHistogram(name, metricOptions);

    if (!this.selfMonitoring) {
      return histogram;
    }

    // Recorded only while something reads it, as getCounter's counts are.
    return {
      record: (
        value: number,
        attributes?: opentelemetry.api.Attributes,
        context?: opentelemetry.api.Context,
      ): void => {
        if (Telemetry.isMetricsEnabled()) {
          histogram.record(value, attributes, context);
        }
      },
    };
  }

  public static getObservableGauge(data: {
    name: string;
    description: string;
    unit?: string;
    callback: TelemetryObservableCallback;
  }): TelemetryObservableGauge {
    const metricOptions: MetricOptions = {
      description: data.description,
    };

    if (data.unit) {
      metricOptions.unit = data.unit;
    }

    const gauge: TelemetryObservableGauge =
      this.getMeter().createObservableGauge(data.name, metricOptions);

    gauge.addCallback(data.callback);

    return gauge;
  }

  public static getObservableCounter(data: {
    name: string;
    description: string;
    unit?: string;
    callback: TelemetryObservableCallback;
  }): TelemetryObservableCounter {
    const metricOptions: MetricOptions = {
      description: data.description,
    };

    if (data.unit) {
      metricOptions.unit = data.unit;
    }

    const counter: TelemetryObservableCounter =
      this.getMeter().createObservableCounter(data.name, metricOptions);

    counter.addCallback(data.callback);

    return counter;
  }

  public static getObservableUpDownCounter(data: {
    name: string;
    description: string;
    unit?: string;
    callback: TelemetryObservableCallback;
  }): TelemetryObservableUpDownCounter {
    const metricOptions: MetricOptions = {
      description: data.description,
    };

    if (data.unit) {
      metricOptions.unit = data.unit;
    }

    const counter: TelemetryObservableUpDownCounter =
      this.getMeter().createObservableUpDownCounter(data.name, metricOptions);

    counter.addCallback(data.callback);

    return counter;
  }

  public static isMetricsEnabled(): boolean {
    /*
     * Read by the project that watches OneUptime (#12833), whatever
     * DISABLE_TELEMETRY says: a master admin turned it on.
     */
    if (SelfMonitoringState.isExporting()) {
      return true;
    }

    if (DisableTelemetry) {
      return false;
    }

    // Read by OTLP, by Prometheus (#12831), or by both.
    return Boolean(this.metricReader || this.prometheusReader);
  }

  /*
   * Whether an instrument registered once, at startup - an observable
   * gauge, whose callback runs only when its metrics are read - is to be
   * registered: when isMetricsEnabled, and in a process that may send its
   * metrics to the project that watches OneUptime, which reads them only
   * once a master admin turns that on (#12833).
   */
  public static isMetricsRegistrationEnabled(): boolean {
    return this.isMetricsEnabled() || this.selfMonitoring !== null;
  }

  public static getTracer(): opentelemetry.api.Tracer {
    const tracer: opentelemetry.api.Tracer =
      OpenTelemetryAPI.trace.getTracer("default");
    return tracer;
  }

  public static startActiveSpan<T>(data: {
    name: string;
    options?: SpanOptions | undefined;
    // The context to start the span in: the active one when not given.
    context?: opentelemetry.api.Context | undefined;
    fn: (span: Span) => T;
  }): T {
    const { name } = data;

    if (data.context) {
      return this.getTracer().startActiveSpan(
        name,
        data.options || {},
        data.context,
        data.fn,
      );
    }

    return this.getTracer().startActiveSpan(name, data.options || {}, data.fn);
  }

  /*
   * Starts an active span continuing any W3C trace context carried in
   * `carrier` (e.g. gRPC metadata or custom protocol headers). Packages
   * outside Common can use this without depending directly on
   * @opentelemetry/api.
   */
  public static startActiveSpanWithCarrier<T>(data: {
    name: string;
    carrier?: Record<string, string> | undefined;
    options?: SpanOptions | undefined;
    fn: (span: Span) => T;
  }): T {
    const parentContext: opentelemetry.api.Context = data.carrier
      ? OpenTelemetryAPI.propagation.extract(
          OpenTelemetryAPI.context.active(),
          data.carrier,
        )
      : OpenTelemetryAPI.context.active();

    return this.getTracer().startActiveSpan(
      data.name,
      data.options || {},
      parentContext,
      data.fn,
    );
  }

  /*
   * Span event names. The exception name is load-bearing: the ingest side
   * mints an ExceptionInstance row and a TelemetryException group for every
   * span event literally named "exception" (OtelTracesIngestService
   * getSpanEvents), with no severity, status or handled/unhandled filter. An
   * event under any OTHER name is still pushed to the span's `events` column
   * and still renders in the Traces UI — it simply never becomes an Issue.
   *
   * That is the entire mechanism by which a user error stops paging us, and
   * it needs no ingest change, no schema change and no migration.
   */
  private static readonly SPAN_EVENT_EXCEPTION: string = "exception";
  private static readonly SPAN_EVENT_FAULT: string = "fault";

  private static faultCounter: TelemetryCounter | null = null;

  /**
   * Record a thrown value on a span AND end the span.
   *
   * Kept as the name every @CaptureSpan frame calls, so the decorator's
   * contract is unchanged.
   */
  public static recordExceptionMarkSpanAsErrorAndEndSpan(data: {
    span: Span;
    exception: unknown;
  }): void {
    try {
      this.recordExceptionOnSpan(data);
    } finally {
      this.endSpan(data.span);
    }
  }

  /**
   * Record a thrown value on a span WITHOUT ending it, for callers that own
   * the span's lifetime (QueueWorker's root job span ends it in its own
   * `finally`).
   *
   * What this does, and why each part matters:
   *
   * 1. RESOLVES A FAULT DOMAIN. code-fault and infrastructure are real
   *    failures and behave exactly as before. user-error and expected-denial
   *    are the platform correctly refusing a request, so they get a `fault`
   *    event instead of an `exception` event and the span status is left
   *    alone.
   *
   * 2. REPORTS ONCE PER THROWN VALUE. One error crossing N decorated frames
   *    used to emit N exception events and N logger.error lines. The
   *    fingerprint hashes no spanId and no span name, so all N landed in the
   *    same group and occuranceCount jumped by the depth of the call stack
   *    (measured: 3 for a create with a missing field, 6 for a
   *    permission-denied get-list). Outer frames still set ERROR status and
   *    still carry the queryable exception.* attributes, so the trace shows
   *    the full error path — only the duplicate EVENT, the duplicate LOG and
   *    the duplicate COUNT are suppressed.
   *
   * 3. BUILDS THE EVENT ITSELF rather than calling span.recordException. The
   *    SDK reads `exception.code` BEFORE `exception.name` when deciding
   *    `exception.type` (sdk-trace-base Span.recordException), and every
   *    OneUptime ExceptionCode IS an HTTP status — so exceptions were being
   *    typed "401"/"400"/"500". Constructing the event here removes that trap
   *    structurally instead of relying on every caller to normalize first.
   *
   * 4. COUNTS EVERYTHING. `oneuptime.fault.count` is incremented for every
   *    class, suppressed or not, so suppression is never invisible - once
   *    per thrown value, as 2 reports it. A metric also outlives trace
   *    retention, which a span event does not.
   *
   * 5. LOGS A CLIENT'S REFUSAL INSIDE A REQUEST AT DEBUG (#10797), where the
   *    request's answer logs and counts it already (logRecordedException).
   *    Everything else is logged through logger.error, as before.
   *
   * Never throws: this is the universal catch path, and a throw here would
   * mask the original error.
   */
  public static recordExceptionOnSpan(data: {
    span: Span;
    exception: unknown;
  }): void {
    const { span, exception } = data;

    try {
      const exceptionAttributes: Attributes =
        this.getExceptionAttributes(exception);

      const errorClass: ErrorClass = ErrorClassResolver.resolve(exception);
      const alreadyReported: boolean = markErrorReported(exception);

      const exceptionType: string =
        (exceptionAttributes["exception.type"] as string) || "Error";
      const exceptionMessage: string =
        (exceptionAttributes["exception.message"] as string) || "";

      if (!alreadyReported) {
        this.logRecordedException(exception, errorClass);
      }

      /*
       * Span *events* are not reliably surfaced when the span is read back,
       * and setStatus on its own only records the error CODE, not the message.
       * So the exception details are also attached as queryable span
       * attributes — including DB driver fields like the failing constraint
       * and table — so the actual cause is visible in the trace UI instead of
       * an empty "Error" status. Done for every class, on every frame: it is
       * what makes `attributes.exception.type` usable as a drop-filter
       * predicate at any depth.
       */
      span.setAttributes({
        ...exceptionAttributes,
        [ERROR_CLASS_ATTRIBUTE_KEY]: errorClass,
      });

      if (!isNonActionableErrorClass(errorClass)) {
        if (!alreadyReported) {
          span.addEvent(this.SPAN_EVENT_EXCEPTION, {
            "exception.type": exceptionType,
            "exception.message": exceptionMessage,
            ...(exceptionAttributes["exception.stacktrace"]
              ? {
                  "exception.stacktrace": exceptionAttributes[
                    "exception.stacktrace"
                  ] as string,
                }
              : {}),
          });
        }

        span.setStatus({
          code: SpanStatusCode.ERROR,
          message: exceptionMessage || "Error",
        });
      } else if (!alreadyReported) {
        /*
         * Deliberately NOT named "exception" and deliberately carrying no
         * `exception.*` keys: the first stops the trace ingest path from
         * building an Issue, the second stops LogExceptionExtractor Path A
         * from resurrecting one out of a log record. The event is still
         * stored and still rendered.
         *
         * No setStatus at all. OTel says a 4xx on a SERVER span must stay
         * Unset, and setStatus({code: UNSET}) is a documented no-op — so
         * "leave it unset" is implemented as "do not call it".
         */
        span.addEvent(this.SPAN_EVENT_FAULT, {
          [ERROR_CLASS_ATTRIBUTE_KEY]: errorClass,
          "error.type": exceptionType,
          "error.message": exceptionMessage,
          ...(exceptionAttributes["exception.code"]
            ? {
                "error.code": exceptionAttributes["exception.code"] as string,
              }
            : {}),
        });
      }

      /*
       * Once per thrown value, as the event and the log line are: counted on
       * every frame it crossed, one refused request counted as many faults
       * as its call stack was deep.
       */
      if (!alreadyReported) {
        this.incrementFaultCounter(errorClass, exceptionType);
      }
    } catch {
      // Enrichment failed on some exotic thrown value — still flag the span.
      try {
        span.setStatus({ code: SpanStatusCode.ERROR });
      } catch {
        // span may already be ended; nothing more we can do.
      }
    }
  }

  /*
   * The recorder's one log line for a thrown value.
   *
   * A CLIENT'S REFUSAL INSIDE AN HTTP REQUEST IS LOGGED AT DEBUG (#10797):
   * a 4xx whose Exception declares the fault the client's, in words - at the
   * status the request is answered with (isAnsweredAsClientRefusal). The
   * request's answer logs it already, at debug, and counts it by route with
   * a warn line a minute (Response.sendErrorResponse and the error handler:
   * ClientRefusalLog, #10768); the span keeps its `fault` event and
   * `oneuptime.fault.count` counts it. Through logger.error it printed a
   * WARN-severity line under the ERROR gate for every refused request, from
   * anyone, whenever OneUptime exported its own traces.
   *
   * Everything else goes to logger.error, as before, which applies the same
   * classification and demotes a non-actionable class to WARN severity:
   *
   *   - a code fault or an infrastructure fault, anywhere: an error line;
   *   - a 5xx, or a refusal with no words, even of a client's class: the
   *     request's answer logs those at error too;
   *   - outside a request - a worker job, a cron run, a probe check - a
   *     client's class is a code fault (ErrorClassResolver), unless a site
   *     declared it (asUserError()), whose WARN line is how an operator sees
   *     a tenant's misconfiguration: nothing answers it, nothing else logs
   *     it.
   *
   * Never throws: a logger mocked without `debug` costs the line, never the
   * span's enrichment.
   */
  private static logRecordedException(
    exception: unknown,
    errorClass: ErrorClass,
  ): void {
    try {
      if (
        isNonActionableErrorClass(errorClass) &&
        ErrorClassResolver.isInsideHttpRequest() &&
        isAnsweredAsClientRefusal(exception)
      ) {
        logger.debug(exception);
        return;
      }

      logger.error(exception);
    } catch {
      // A log line is never worth the span.
    }
  }

  /*
   * Built lazily and through Telemetry.getCounter directly rather than through
   * AppMetrics — AppMetrics imports Telemetry, so registering there would
   * close an import cycle on the error path.
   */
  private static incrementFaultCounter(
    errorClass: ErrorClass,
    exceptionType: string,
  ): void {
    try {
      if (!this.faultCounter) {
        this.faultCounter = this.getCounter({
          name: "oneuptime.fault.count",
          description:
            "Faults by fault domain and type, including the ones deliberately kept out of the Issues list.",
          unit: "1",
        });
      }

      this.faultCounter.add(1, {
        [ERROR_CLASS_ATTRIBUTE_KEY]: errorClass,
        "error.type": exceptionType,
      });
    } catch {
      // Metrics must never break the error path.
    }
  }

  /*
   * Pulls every useful field off an unknown thrown value into OpenTelemetry
   * span attributes. Error message/stack are non-enumerable, so they are read
   * explicitly. For database failures (TypeORM QueryFailedError / pg errors),
   * the Postgres fields (SQLSTATE code, detail, constraint, table, column) live
   * either on the error itself or on `driverError`; these are what tell us which
   * constraint failed during e.g. a cascade delete.
   *
   * The thrown value is `unknown`, so anything (a Proxy, an object with a
   * throwing getter or a throwing toString) could be passed — every field read
   * and string coercion is guarded so this can never throw on the error path.
   */
  private static getExceptionAttributes(exception: unknown): Attributes {
    const attributes: Attributes = {};

    try {
      if (exception === null || exception === undefined) {
        attributes["exception.message"] =
          "Unknown error: null or undefined was thrown";
        return attributes;
      }

      if (exception instanceof Error) {
        attributes["exception.type"] = this.getExceptionTypeName(exception);
        attributes["exception.message"] = this.truncate(
          exception.message || "",
          4000,
        );
        if (exception.stack) {
          attributes["exception.stacktrace"] = this.truncate(
            exception.stack,
            8000,
          );
        }
      } else if (typeof exception === "string") {
        attributes["exception.message"] = this.truncate(exception, 4000);
      } else {
        attributes["exception.message"] = this.truncate(
          this.safeStringify(exception),
          4000,
        );
      }

      type PotentialDatabaseError = {
        code?: unknown;
        detail?: unknown;
        constraint?: unknown;
        table?: unknown;
        column?: unknown;
        schema?: unknown;
        query?: unknown;
        driverError?: PotentialDatabaseError;
      };

      const error: PotentialDatabaseError = exception as PotentialDatabaseError;
      const databaseError: PotentialDatabaseError = error.driverError || error;

      const setStringAttribute: (key: string, value: unknown) => void = (
        key: string,
        value: unknown,
      ): void => {
        try {
          if (value !== undefined && value !== null && value !== "") {
            attributes[key] = this.truncate(String(value), 2000);
          }
        } catch {
          // A single unserializable field must not abort the whole enrichment.
        }
      };

      // SQLSTATE (e.g. "23503" = foreign key violation) or a Node error code.
      setStringAttribute("exception.code", error.code ?? databaseError.code);
      setStringAttribute("db.error.detail", databaseError.detail);
      setStringAttribute("db.error.constraint", databaseError.constraint);
      setStringAttribute("db.error.table", databaseError.table);
      setStringAttribute("db.error.column", databaseError.column);
      setStringAttribute("db.error.schema", databaseError.schema);

      if (typeof error.query === "string" && error.query.length > 0) {
        attributes["db.statement"] = this.truncate(error.query, 2000);
      }
    } catch {
      /*
       * Reading exotic thrown values (throwing getters, Proxies) must never
       * crash the error-reporting path. Keep whatever was collected so far.
       */
      if (!attributes["exception.message"]) {
        attributes["exception.message"] =
          "Error (exception details could not be extracted)";
      }
    }

    return attributes;
  }

  /*
   * The most specific type name available for a thrown Error, in the order a
   * human would want to read it in the Issues list.
   *
   * `name` is checked first but "Error" is rejected: an Error subclass that
   * never assigns `this.name` inherits the generic "Error" from
   * Error.prototype, and OneUptime's own Exception base does exactly that —
   * so `name` alone reports "Error" for NotAuthenticatedException,
   * BadDataException and every other one of them.
   *
   * A `code` is only used when it is a NON-NUMERIC string. That keeps the
   * genuinely descriptive Node system codes (ECONNREFUSED, ENOTFOUND) while
   * rejecting numeric ones — HTTP statuses on OneUptime's Exception and
   * Postgres SQLSTATEs ("23505"), for which the constructor name
   * (QueryFailedError) says far more. The numeric code is not lost — it keeps
   * its own `exception.code` attribute.
   *
   * Never throws: it runs on the universal error path and the thrown value
   * can be a Proxy or carry throwing getters.
   */
  private static getExceptionTypeName(exception: Error): string {
    try {
      const name: unknown = exception.name;
      if (typeof name === "string" && name.trim() !== "" && name !== "Error") {
        return name;
      }

      const code: unknown = (exception as { code?: unknown }).code;
      if (
        typeof code === "string" &&
        code.trim() !== "" &&
        !NUMERIC_ONLY_REGEX.test(code.trim())
      ) {
        return code.trim();
      }

      const constructorName: unknown = exception.constructor?.name;
      if (
        typeof constructorName === "string" &&
        constructorName.trim() !== "" &&
        constructorName !== "Object"
      ) {
        return constructorName;
      }
    } catch {
      // Fall through to the generic name below.
    }

    return "Error";
  }

  private static truncate(value: string, maxLength: number): string {
    return value.length > maxLength ? value.substring(0, maxLength) : value;
  }

  private static safeStringify(value: unknown): string {
    try {
      const serialized: string | undefined = JSON.stringify(value);
      if (serialized) {
        return serialized;
      }
    } catch {
      // fall through to String() below
    }

    try {
      return String(value);
    } catch {
      return "[unserializable error value]";
    }
  }

  /*
   * Ending a span twice makes the SDK log
   * "You can only call end() on a span once" via diag. That happened on EVERY
   * error path: the recorder's finally ended the span, and CaptureSpan then
   * ended it again in its own finally / .finally(). Guard here rather than at
   * the call sites so any future caller is safe too.
   */
  public static endSpan(span: Span): void {
    try {
      const endTime: unknown = (span as unknown as { endTime?: Array<number> })
        .endTime;

      /*
       * sdk-trace-base sets endTime to [0, 0] until the span ends. A span
       * implementation that does not expose it (a no-op span, a test double)
       * falls through and is ended normally.
       */
      if (
        Array.isArray(endTime) &&
        endTime.length === 2 &&
        !(endTime[0] === 0 && endTime[1] === 0)
      ) {
        return;
      }
    } catch {
      // Fall through and end it.
    }

    span.end();
  }
}
