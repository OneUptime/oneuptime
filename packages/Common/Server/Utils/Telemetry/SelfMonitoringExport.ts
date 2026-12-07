import type { Attributes, Context, MeterProvider } from "@opentelemetry/api";
import { SeverityNumber } from "@opentelemetry/api-logs";
import { ExportResult, ExportResultCode, internal } from "@opentelemetry/core";
import { OTLPLogExporter } from "@opentelemetry/exporter-logs-otlp-http";
import { OTLPMetricExporter } from "@opentelemetry/exporter-metrics-otlp-proto";
import { OTLPTraceExporter } from "@opentelemetry/exporter-trace-otlp-proto";
import { CompressionAlgorithm } from "@opentelemetry/otlp-exporter-base";
import { Resource, resourceFromAttributes } from "@opentelemetry/resources";
import {
  LoggerProvider,
  type LoggerProviderConfig,
  type LogRecordExporter,
  type LogRecordProcessor,
  type ReadableLogRecord,
  type SdkLogRecord,
} from "@opentelemetry/sdk-logs";
import {
  AggregationTemporality,
  InstrumentType,
  MetricReader,
  type CollectionResult,
  type PushMetricExporter,
  type ResourceMetrics,
} from "@opentelemetry/sdk-metrics";
import type {
  ReadableSpan,
  Span,
  SpanExporter,
  SpanProcessor,
} from "@opentelemetry/sdk-trace-base";
import {
  SELF_TELEMETRY_HEADER,
  SELF_TELEMETRY_RESOURCE_ATTRIBUTE,
} from "../../../Types/SelfMonitoring/SelfMonitoring";
import ContextSpanProcessor from "./ContextSpanProcessor";
import { createLogExportProcessor } from "./LogExportQueue";
import { METRIC_CARDINALITY_LIMIT } from "./PrometheusMetricsEndpoint";
import SelfMonitoringState from "./SelfMonitoringState";
import { createSpanExportProcessor } from "./SpanExportQueue";

/*
 * HOW A ONEUPTIME PROCESS SENDS ITS OWN TELEMETRY TO THE PROJECT THAT
 * WATCHES IT (#12833).
 *
 * A master admin turns it on in Admin Dashboard > Settings > Monitor This
 * OneUptime, and every process takes it up within a minute, without a
 * restart: the App's from the server's settings (SelfMonitoringWatcher),
 * the global probes from their /alive answer. So nothing here is fixed at
 * startup:
 *
 *   - metrics: a reader of the process's one MeterProvider from the start
 *     (a provider takes its readers only when it is made), which sends
 *     nothing until it is given an exporter;
 *   - traces: a span processor of the process's tracer provider, which
 *     passes spans on only while it is on;
 *   - logs: a logger provider of its own, made the first time it is on,
 *     which Telemetry hands Logger only while it is on.
 *
 * The exporters behind them are made for where it sends and with which
 * key, and made again when either changes. Everything it sends is marked
 * (SELF_TELEMETRY_RESOURCE_ATTRIBUTE on the resource, SELF_TELEMETRY_HEADER
 * on each request), and its logs stop at INFO: at DEBUG OneUptime logs as it
 * takes telemetry in, so the logs it sent itself would make more logs.
 *
 * A process whose environment names an OTLP endpoint
 * (OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT) never makes one: it sends where
 * its environment says, as before.
 */

export enum SelfMonitoringSignal {
  Traces = "traces",
  Metrics = "metrics",
  Logs = "logs",
}

// Where a process sends its own telemetry, and with which key.
export interface SelfMonitoringTarget {
  // OneUptime's OTLP endpoint, without /v1/<signal>: http://app:3002/otlp.
  endpoint: string;
  // The Server ingestion key of the project that watches OneUptime.
  ingestionKey: string;
}

export const isSameSelfMonitoringTarget: (
  a: SelfMonitoringTarget | null,
  b: SelfMonitoringTarget | null,
) => boolean = (
  a: SelfMonitoringTarget | null,
  b: SelfMonitoringTarget | null,
): boolean => {
  if (!a || !b) {
    return a === b;
  }

  return a.endpoint === b.endpoint && a.ingestionKey === b.ingestionKey;
};

// The endpoint without the slashes it ends in.
const trimTrailingSlashes: (value: string) => string = (
  value: string,
): string => {
  let trimmed: string = value.trim();

  while (trimmed.endsWith("/")) {
    trimmed = trimmed.slice(0, -1);
  }

  return trimmed;
};

// Where one signal goes: the endpoint, then /v1/traces, /v1/metrics or /v1/logs.
export const selfMonitoringSignalUrl: (
  endpoint: string,
  signal: SelfMonitoringSignal,
) => string = (endpoint: string, signal: SelfMonitoringSignal): string => {
  return `${trimTrailingSlashes(endpoint)}/v1/${signal}`;
};

// The headers each request carries: the key, and the mark of OneUptime's own.
export const selfMonitoringHeaders: (
  ingestionKey: string,
) => Record<string, string> = (
  ingestionKey: string,
): Record<string, string> => {
  return {
    "x-oneuptime-token": ingestionKey,
    [SELF_TELEMETRY_HEADER]: "true",
  };
};

// The resource attributes everything it sends carries besides the process's own.
export const SELF_MONITORING_RESOURCE_ATTRIBUTES: Attributes = {
  [SELF_TELEMETRY_RESOURCE_ATTRIBUTE]: true,
};

export const markAsSelfTelemetry: (resource: Resource) => Resource = (
  resource: Resource,
): Resource => {
  return resource.merge(
    resourceFromAttributes(SELF_MONITORING_RESOURCE_ATTRIBUTES),
  );
};

/*
 * Delta for what counts and what is measured, as a OneUptime project reads
 * them best (its charts add up each step's points), and running totals for
 * what goes up and down: the same choice as the OTLP exporter's own "delta"
 * temporality preference (OPENTELEMETRY_EXPORTER_OTLP_METRICS_TEMPORALITY).
 */
export const selectSelfMonitoringTemporality: (
  instrumentType: InstrumentType,
) => AggregationTemporality = (
  instrumentType: InstrumentType,
): AggregationTemporality => {
  switch (instrumentType) {
    case InstrumentType.UP_DOWN_COUNTER:
    case InstrumentType.OBSERVABLE_UP_DOWN_COUNTER:
      return AggregationTemporality.CUMULATIVE;
    default:
      return AggregationTemporality.DELTA;
  }
};

// What an export failed with, without the response it came with.
export const describeExportFailure: (error: unknown) => string = (
  error: unknown,
): string => {
  const message: string =
    error instanceof Error ? error.message : String(error || "");
  const trimmed: string = message.trim() || "no reason given";

  return trimmed.length > 200 ? `${trimmed.slice(0, 200)}...` : trimmed;
};

// How often a failing signal is said in the log: once in this long.
export const SELF_MONITORING_FAILURE_REPORT_INTERVAL_MS: number =
  10 * 60 * 1000;

/*
 * Says that a signal could not be sent, at most once every 10 minutes for
 * each: the exporters try every few seconds, and a project's key turned off
 * would otherwise fill the log. `report` writes the line.
 */
export class SelfMonitoringFailureReporter {
  private readonly lastReportedAt: Map<SelfMonitoringSignal, number> =
    new Map();

  private readonly report: (line: string) => void;

  private readonly now: () => number;

  public constructor(data: {
    report: (line: string) => void;
    now?: (() => number) | undefined;
  }) {
    this.report = data.report;
    this.now =
      data.now ||
      ((): number => {
        return Date.now();
      });
  }

  public record(signal: SelfMonitoringSignal, reason: string): void {
    const now: number = this.now();
    const last: number | undefined = this.lastReportedAt.get(signal);

    if (
      last !== undefined &&
      now - last < SELF_MONITORING_FAILURE_REPORT_INTERVAL_MS
    ) {
      return;
    }

    this.lastReportedAt.set(signal, now);

    try {
      this.report(
        `OneUptime could not send its own ${signal} to the project that watches it (Admin Dashboard > Settings > Monitor This OneUptime): ${reason}. It keeps trying; this is said at most once every 10 minutes.`,
      );
    } catch {
      // Saying it must never break the export.
    }
  }
}

/*
 * The span exporter the processors send to: the one made for where it
 * sends now, or none. While it is off, or before it is first on, a batch
 * is let go as sent.
 */
export class SwitchableSpanExporter implements SpanExporter {
  private current: SpanExporter | null = null;

  private readonly onFailure: (reason: string) => void;

  public constructor(onFailure: (reason: string) => void) {
    this.onFailure = onFailure;
  }

  // Sends with `exporter` from now on: the one it replaces is returned.
  public use(exporter: SpanExporter | null): SpanExporter | null {
    const previous: SpanExporter | null = this.current;
    this.current = exporter;
    return previous;
  }

  public export(
    spans: Array<ReadableSpan>,
    resultCallback: (result: ExportResult) => void,
  ): void {
    const exporter: SpanExporter | null = this.current;

    if (!exporter || !SelfMonitoringState.isExporting()) {
      resultCallback({ code: ExportResultCode.SUCCESS });
      return;
    }

    exporter.export(spans, (result: ExportResult): void => {
      if (result.code !== ExportResultCode.SUCCESS) {
        this.onFailure(describeExportFailure(result.error));
      }

      resultCallback(result);
    });
  }

  public async forceFlush(): Promise<void> {
    await this.current?.forceFlush?.();
  }

  public async shutdown(): Promise<void> {
    const exporter: SpanExporter | null = this.current;
    this.current = null;
    await exporter?.shutdown();
  }
}

// The same, for log records.
export class SwitchableLogExporter implements LogRecordExporter {
  private current: LogRecordExporter | null = null;

  private readonly onFailure: (reason: string) => void;

  public constructor(onFailure: (reason: string) => void) {
    this.onFailure = onFailure;
  }

  public use(exporter: LogRecordExporter | null): LogRecordExporter | null {
    const previous: LogRecordExporter | null = this.current;
    this.current = exporter;
    return previous;
  }

  public export(
    logs: Array<ReadableLogRecord>,
    resultCallback: (result: ExportResult) => void,
  ): void {
    const exporter: LogRecordExporter | null = this.current;

    if (!exporter || !SelfMonitoringState.isExporting()) {
      resultCallback({ code: ExportResultCode.SUCCESS });
      return;
    }

    exporter.export(logs, (result: ExportResult): void => {
      if (result.code !== ExportResultCode.SUCCESS) {
        this.onFailure(describeExportFailure(result.error));
      }

      resultCallback(result);
    });
  }

  public async forceFlush(): Promise<void> {
    await this.current?.forceFlush();
  }

  public async shutdown(): Promise<void> {
    const exporter: LogRecordExporter | null = this.current;
    this.current = null;
    await exporter?.shutdown();
  }
}

/*
 * The tracer provider's processor for OneUptime's own spans: it passes
 * each span on to the processors that send it while it is on, and drops it
 * while it is off. Given to the tracer provider when the process starts,
 * as a provider takes its processors only then; the processors behind it
 * are made the first time it is on.
 */
export class SelfMonitoringSpanProcessor implements SpanProcessor {
  private processors: Array<SpanProcessor> = [];

  public setProcessors(processors: Array<SpanProcessor>): void {
    this.processors = [...processors];
  }

  public hasProcessors(): boolean {
    return this.processors.length > 0;
  }

  public onStart(span: Span, parentContext: Context): void {
    if (!SelfMonitoringState.isExporting()) {
      return;
    }

    for (const processor of this.processors) {
      processor.onStart(span, parentContext);
    }
  }

  public onEnd(span: ReadableSpan): void {
    if (!SelfMonitoringState.isExporting()) {
      return;
    }

    for (const processor of this.processors) {
      processor.onEnd(span);
    }
  }

  public async forceFlush(): Promise<void> {
    await Promise.all(
      this.processors.map((processor: SpanProcessor): Promise<void> => {
        return processor.forceFlush();
      }),
    );
  }

  public async shutdown(): Promise<void> {
    await Promise.all(
      this.processors.map((processor: SpanProcessor): Promise<void> => {
        return processor.shutdown();
      }),
    );
  }
}

/*
 * Passes on only the log records at `minimum` or above: OneUptime sends
 * its own logs to itself at INFO at most, whatever LOG_LEVEL says, so a
 * DEBUG line it writes as it takes in its own logs is never sent again.
 */
export class MinimumSeverityLogRecordProcessor implements LogRecordProcessor {
  private readonly processor: LogRecordProcessor;

  private readonly minimum: SeverityNumber;

  public constructor(data: {
    processor: LogRecordProcessor;
    minimum: SeverityNumber;
  }) {
    this.processor = data.processor;
    this.minimum = data.minimum;
  }

  public onEmit(logRecord: SdkLogRecord, context?: Context): void {
    if (
      (logRecord.severityNumber ?? SeverityNumber.UNSPECIFIED) < this.minimum
    ) {
      return;
    }

    this.processor.onEmit(logRecord, context);
  }

  public forceFlush(): Promise<void> {
    return this.processor.forceFlush();
  }

  public shutdown(): Promise<void> {
    return this.processor.shutdown();
  }
}

/*
 * How soon after it is turned on the metric reader sends for the first
 * time, rather than a whole interval (a minute) later: with the minute a
 * process may take to read the switch, the project would otherwise get its
 * first metrics up to two minutes after the switch, or later.
 */
export const SELF_MONITORING_FIRST_EXPORT_DELAY_MS: number = 10 * 1000;

export interface SelfMonitoringMetricReaderOptions {
  exportIntervalMillis: number;
  exportTimeoutMillis: number;
  onExportFailure: (reason: string) => void;
  // SELF_MONITORING_FIRST_EXPORT_DELAY_MS unless given (tests give less).
  firstExportDelayMillis?: number | undefined;
}

/*
 * The MeterProvider's reader for OneUptime's own metrics. A provider takes
 * its readers only when it is made, so this one is there from the start,
 * and sends nothing until it is given an exporter: every interval it then
 * collects (deltas, as selectSelfMonitoringTemporality says) and sends with
 * the resource marked as OneUptime's own. The mark is added as it sends, so
 * the Prometheus endpoint's target_info, read from the same provider, does
 * not carry it.
 *
 * Each reader of a provider keeps a copy of its own of every metric, so
 * what it holds while it sends nothing is bounded by the metrics' series.
 * Turned on, it first collects once and lets that go: what was counted
 * before is not the project's to read. It then sends a first time a few
 * seconds later (SELF_MONITORING_FIRST_EXPORT_DELAY_MS), and every interval
 * from then on.
 */
export class SelfMonitoringMetricReader extends MetricReader {
  private exporter: PushMetricExporter | null = null;

  private exportTimer: ReturnType<typeof setInterval> | null = null;

  private firstExportTimer: ReturnType<typeof setTimeout> | null = null;

  private ongoingExport: Promise<void> | null = null;

  private readonly exportIntervalMillis: number;

  private readonly exportTimeoutMillis: number;

  private readonly firstExportDelayMillis: number;

  private readonly onExportFailure: (reason: string) => void;

  public constructor(options: SelfMonitoringMetricReaderOptions) {
    super({
      aggregationTemporalitySelector: selectSelfMonitoringTemporality,
      cardinalitySelector: (): number => {
        return METRIC_CARDINALITY_LIMIT;
      },
    });

    this.exportIntervalMillis = options.exportIntervalMillis;
    this.exportTimeoutMillis = Math.min(
      options.exportTimeoutMillis,
      options.exportIntervalMillis,
    );
    this.firstExportDelayMillis =
      options.firstExportDelayMillis ?? SELF_MONITORING_FIRST_EXPORT_DELAY_MS;
    this.onExportFailure = options.onExportFailure;
  }

  public isSending(): boolean {
    return this.exporter !== null;
  }

  /*
   * Sends with `exporter` from now on, every interval, or stops sending
   * (null). The exporter it replaces is shut down once its export is done.
   */
  public async exportTo(exporter: PushMetricExporter | null): Promise<void> {
    const previous: PushMetricExporter | null = this.exporter;

    if (exporter === previous) {
      return;
    }

    if (exporter && !previous) {
      await this.discard();
    }

    this.exporter = exporter;

    if (exporter && !this.exportTimer) {
      this.exportTimer = setInterval(() => {
        void this.exportOnce();
      }, this.exportIntervalMillis);
      this.exportTimer.unref?.();
      this.startFirstExport();
    }

    if (!exporter && this.exportTimer) {
      clearInterval(this.exportTimer);
      this.exportTimer = null;
      this.stopFirstExport();
    }

    if (previous) {
      await this.awaitOngoingExport();
      await this.shutdownExporter(previous);
    }
  }

  // Collects once and sends it: what the timer does each interval.
  public async exportOnce(): Promise<void> {
    if (this.ongoingExport) {
      return;
    }

    const exporter: PushMetricExporter | null = this.exporter;

    if (!exporter) {
      return;
    }

    this.ongoingExport = this.collectAndSend(exporter);

    try {
      await this.ongoingExport;
    } catch (err) {
      this.onExportFailure(describeExportFailure(err));
    } finally {
      this.ongoingExport = null;
    }
  }

  private async collectAndSend(exporter: PushMetricExporter): Promise<void> {
    const collected: CollectionResult = await this.collect({
      timeoutMillis: this.exportTimeoutMillis,
    });

    if (collected.resourceMetrics.scopeMetrics.length === 0) {
      return;
    }

    const marked: ResourceMetrics = {
      ...collected.resourceMetrics,
      resource: markAsSelfTelemetry(collected.resourceMetrics.resource),
    };

    const result: ExportResult = await this.withTimeout(
      internal._export(exporter, marked),
    );

    if (result.code !== ExportResultCode.SUCCESS) {
      this.onExportFailure(describeExportFailure(result.error));
    }
  }

  private withTimeout(promise: Promise<ExportResult>): Promise<ExportResult> {
    let timer: ReturnType<typeof setTimeout> | null = null;

    const timeout: Promise<ExportResult> = new Promise<ExportResult>(
      (resolve: (result: ExportResult) => void) => {
        timer = setTimeout(() => {
          resolve({
            code: ExportResultCode.FAILED,
            error: new Error(`no answer within ${this.exportTimeoutMillis} ms`),
          });
        }, this.exportTimeoutMillis);
        (timer as { unref?: () => void }).unref?.();
      },
    );

    return Promise.race([promise, timeout]).finally(() => {
      if (timer) {
        clearTimeout(timer);
      }
    });
  }

  // Once, a few seconds after it is turned on; the interval sends after it.
  private startFirstExport(): void {
    if (this.firstExportDelayMillis >= this.exportIntervalMillis) {
      return;
    }

    this.firstExportTimer = setTimeout(() => {
      this.firstExportTimer = null;
      void this.exportOnce();
    }, this.firstExportDelayMillis);
    this.firstExportTimer.unref?.();
  }

  private stopFirstExport(): void {
    if (this.firstExportTimer) {
      clearTimeout(this.firstExportTimer);
      this.firstExportTimer = null;
    }
  }

  // Collects and lets it go: the next export starts from now.
  private async discard(): Promise<void> {
    try {
      await this.collect({ timeoutMillis: this.exportTimeoutMillis });
    } catch {
      // Nothing was collected: the next export holds a little more.
    }
  }

  private async awaitOngoingExport(): Promise<void> {
    if (!this.ongoingExport) {
      return;
    }

    try {
      await this.ongoingExport;
    } catch {
      // Said by exportOnce.
    }
  }

  private async shutdownExporter(exporter: PushMetricExporter): Promise<void> {
    try {
      await exporter.shutdown();
    } catch {
      // An exporter that is let go may fail to close: nothing waits on it.
    }
  }

  protected override async onForceFlush(): Promise<void> {
    await this.exportOnce();
    await this.exporter?.forceFlush();
  }

  protected override async onShutdown(): Promise<void> {
    if (this.exportTimer) {
      clearInterval(this.exportTimer);
      this.exportTimer = null;
    }

    this.stopFirstExport();

    const exporter: PushMetricExporter | null = this.exporter;

    if (!exporter) {
      return;
    }

    // The last metrics of a process that stops while it is on.
    await this.exportOnce();
    this.exporter = null;
    await this.shutdownExporter(exporter);
  }
}

// Builds the three OTLP exporters for a target. Replaced in tests.
export interface SelfMonitoringExporterFactory {
  createSpanExporter(target: SelfMonitoringTarget): SpanExporter;
  createMetricExporter(target: SelfMonitoringTarget): PushMetricExporter;
  createLogExporter(target: SelfMonitoringTarget): LogRecordExporter;
}

export const OTLP_SELF_MONITORING_EXPORTERS: SelfMonitoringExporterFactory = {
  createSpanExporter: (target: SelfMonitoringTarget): SpanExporter => {
    return new OTLPTraceExporter({
      url: selfMonitoringSignalUrl(
        target.endpoint,
        SelfMonitoringSignal.Traces,
      ),
      headers: selfMonitoringHeaders(target.ingestionKey),
      compression: CompressionAlgorithm.GZIP,
    }) as unknown as SpanExporter;
  },
  createMetricExporter: (target: SelfMonitoringTarget): PushMetricExporter => {
    return new OTLPMetricExporter({
      url: selfMonitoringSignalUrl(
        target.endpoint,
        SelfMonitoringSignal.Metrics,
      ),
      headers: selfMonitoringHeaders(target.ingestionKey),
      compression: CompressionAlgorithm.GZIP,
    }) as unknown as PushMetricExporter;
  },
  createLogExporter: (target: SelfMonitoringTarget): LogRecordExporter => {
    return new OTLPLogExporter({
      url: selfMonitoringSignalUrl(target.endpoint, SelfMonitoringSignal.Logs),
      headers: selfMonitoringHeaders(target.ingestionKey),
      compression: CompressionAlgorithm.GZIP,
    }) as unknown as LogRecordExporter;
  },
};

/*
 * One process's way of sending its own telemetry to the project that
 * watches OneUptime: made by Telemetry.init when the process may (it is the
 * App or a probe, and its environment names no OTLP endpoint), and switched
 * on, re-pointed and off by Telemetry.applySelfMonitoring.
 */
export default class SelfMonitoringExport {
  public readonly metricReader: SelfMonitoringMetricReader;

  public readonly spanProcessor: SelfMonitoringSpanProcessor;

  private readonly spanExporter: SwitchableSpanExporter;

  private readonly logExporter: SwitchableLogExporter;

  private readonly failures: SelfMonitoringFailureReporter;

  private readonly exporters: SelfMonitoringExporterFactory;

  // The resource its logs are sent with: the process's own, marked.
  private readonly logResource: Resource;

  private loggerProvider: LoggerProvider | null = null;

  private target: SelfMonitoringTarget | null = null;

  public constructor(data: {
    logResource: Resource;
    exportIntervalMillis: number;
    exportTimeoutMillis: number;
    reportFailure: (line: string) => void;
    exporters?: SelfMonitoringExporterFactory | undefined;
  }) {
    this.failures = new SelfMonitoringFailureReporter({
      report: data.reportFailure,
    });
    this.exporters = data.exporters || OTLP_SELF_MONITORING_EXPORTERS;
    this.logResource = markAsSelfTelemetry(data.logResource);

    this.metricReader = new SelfMonitoringMetricReader({
      exportIntervalMillis: data.exportIntervalMillis,
      exportTimeoutMillis: data.exportTimeoutMillis,
      onExportFailure: (reason: string): void => {
        this.failures.record(SelfMonitoringSignal.Metrics, reason);
      },
    });
    this.spanProcessor = new SelfMonitoringSpanProcessor();
    this.spanExporter = new SwitchableSpanExporter((reason: string): void => {
      this.failures.record(SelfMonitoringSignal.Traces, reason);
    });
    this.logExporter = new SwitchableLogExporter((reason: string): void => {
      this.failures.record(SelfMonitoringSignal.Logs, reason);
    });
  }

  public getTarget(): SelfMonitoringTarget | null {
    return this.target;
  }

  // The logger provider Logger sends through while it is on: null while off.
  public getLoggerProvider(): LoggerProvider | null {
    return this.target ? this.loggerProvider : null;
  }

  /*
   * Sends to `target` from now on, or stops (null). `meterProvider` is the
   * process's own: the processors made the first time it is on count what
   * they drop on it, as the ones for an OTLP endpoint do.
   */
  public async sendTo(
    target: SelfMonitoringTarget | null,
    meterProvider: MeterProvider,
  ): Promise<void> {
    if (isSameSelfMonitoringTarget(target, this.target)) {
      return;
    }

    if (!target) {
      // Off first, so nothing more is recorded or passed on.
      SelfMonitoringState.setExporting(false);
      this.target = null;
      await this.metricReader.exportTo(null);
      await this.shutdownQuietly(this.spanExporter.use(null));
      await this.shutdownQuietly(this.logExporter.use(null));
      return;
    }

    this.prepare(meterProvider);

    const previousSpanExporter: SpanExporter | null = this.spanExporter.use(
      this.exporters.createSpanExporter(target),
    );
    const previousLogExporter: LogRecordExporter | null = this.logExporter.use(
      this.exporters.createLogExporter(target),
    );

    await this.metricReader.exportTo(
      this.exporters.createMetricExporter(target),
    );

    this.target = target;
    SelfMonitoringState.setExporting(true);

    await this.shutdownQuietly(previousSpanExporter);
    await this.shutdownQuietly(previousLogExporter);
  }

  // The span and log processors behind it, made once.
  private prepare(meterProvider: MeterProvider): void {
    if (!this.spanProcessor.hasProcessors()) {
      this.spanProcessor.setProcessors([
        new ContextSpanProcessor(),
        createSpanExportProcessor({
          exporter: this.spanExporter,
          meterProvider: meterProvider,
        }),
      ]);
    }

    if (!this.loggerProvider) {
      const config: LoggerProviderConfig & {
        processors?: Array<LogRecordProcessor>;
        meterProvider?: MeterProvider;
      } = {
        resource: this.logResource,
        processors: [
          new MinimumSeverityLogRecordProcessor({
            processor: createLogExportProcessor({
              exporter: this.logExporter,
              meterProvider: meterProvider,
            }),
            minimum: SeverityNumber.INFO,
          }),
        ],
        meterProvider: meterProvider,
      };

      this.loggerProvider = new LoggerProvider(config);
    }
  }

  /*
   * When the process stops: its logger provider sends what it holds, then
   * the exporters close. Called after the tracer and meter providers are
   * shut down, which send their last spans and metrics through it.
   */
  public async shutdown(): Promise<void> {
    if (this.loggerProvider) {
      try {
        await this.loggerProvider.shutdown();
      } catch {
        // The process stops whether or not its last logs went out.
      }
    }

    await Promise.allSettled([
      this.spanExporter.shutdown(),
      this.logExporter.shutdown(),
    ]);
  }

  private async shutdownQuietly(
    exporter: SpanExporter | LogRecordExporter | null,
  ): Promise<void> {
    if (!exporter) {
      return;
    }

    try {
      await exporter.shutdown();
    } catch {
      // An exporter that is let go may fail to close: nothing waits on it.
    }
  }
}
