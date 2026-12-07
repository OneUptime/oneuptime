import type {
  Attributes,
  Context,
  Counter,
  Meter,
  MeterProvider,
  ObservableResult,
} from "@opentelemetry/api";
import { ExportResult, ExportResultCode } from "@opentelemetry/core";
import {
  BatchLogRecordProcessor,
  LogRecordExporter,
  LogRecordProcessor,
  ReadableLogRecord,
  SdkLogRecord,
} from "@opentelemetry/sdk-logs";
import Dictionary from "../../../Types/Dictionary";
import { formatPlainLogLine } from "../LogLine";

/*
 * The queue between OneUptime's own logs and its OTLP log exporter.
 *
 * The SDK's default BatchLogRecordProcessor holds at most 2,048 log records
 * and silently discards every record emitted while its buffer is full
 * (`if (this._finishedLogRecords.length >= this._maxQueueSize) return;`).
 * Under bursts (an upstream outage, a probe storm, a migration error) log
 * records vanish without a metric or a warning.
 *
 * Parallel to SpanExportQueue:
 *   OTEL_BLRP_MAX_QUEUE_SIZE         buffered log records  (16,384)
 *   OTEL_BLRP_MAX_EXPORT_BATCH_SIZE  log records per batch (1,024)
 *   OTEL_BLRP_SCHEDULE_DELAY         ms between exports    (1,000)
 *   OTEL_BLRP_EXPORT_TIMEOUT         ms per export         (30,000)
 *
 * Drops and export failures are counted on `meterProvider` via
 * `otel.sdk.processor.log.processed` (and queue size/capacity gauges), and
 * throttled drop summaries go directly to stderr (`console.warn`) rather than
 * `logger` so reporting a full log queue can never recurse back into it.
 */

export interface LogExportLimits {
  maxQueueSize: number;
  maxExportBatchSize: number;
  scheduledDelayMillis: number;
  exportTimeoutMillis: number;
}

interface Bound {
  envVariable: string;
  defaultValue: number;
  min: number;
  max: number;
}

export const LOG_EXPORT_LIMIT_BOUNDS: Record<keyof LogExportLimits, Bound> = {
  maxQueueSize: {
    envVariable: "OTEL_BLRP_MAX_QUEUE_SIZE",
    defaultValue: 16_384,
    min: 2_048,
    max: 262_144,
  },
  maxExportBatchSize: {
    envVariable: "OTEL_BLRP_MAX_EXPORT_BATCH_SIZE",
    defaultValue: 1_024,
    min: 64,
    max: 16_384,
  },
  scheduledDelayMillis: {
    envVariable: "OTEL_BLRP_SCHEDULE_DELAY",
    defaultValue: 1_000,
    min: 100,
    max: 60_000,
  },
  exportTimeoutMillis: {
    envVariable: "OTEL_BLRP_EXPORT_TIMEOUT",
    defaultValue: 30_000,
    min: 1_000,
    max: 300_000,
  },
};

export const LOG_DROP_REPORT_INTERVAL_MS: number = 10_000;
export const PROCESSED_LOGS_METRIC: string = "otel.sdk.processor.log.processed";
export const LOG_QUEUE_SIZE_METRIC: string =
  "otel.sdk.processor.log.queue.size";
export const LOG_QUEUE_CAPACITY_METRIC: string =
  "otel.sdk.processor.log.queue.capacity";

function readBoundedInteger(
  env: Dictionary<string | undefined>,
  bound: Bound,
): number {
  const raw: string | undefined = env[bound.envVariable]?.trim();

  if (!raw) {
    return bound.defaultValue;
  }

  const value: number = Number(raw);

  if (!Number.isFinite(value) || value <= 0) {
    return bound.defaultValue;
  }

  return Math.min(bound.max, Math.max(bound.min, Math.floor(value)));
}

export function getLogExportLimits(
  env: Dictionary<string | undefined>,
): LogExportLimits {
  const maxQueueSize: number = readBoundedInteger(
    env,
    LOG_EXPORT_LIMIT_BOUNDS.maxQueueSize,
  );

  return {
    maxQueueSize: maxQueueSize,
    maxExportBatchSize: Math.min(
      maxQueueSize,
      readBoundedInteger(env, LOG_EXPORT_LIMIT_BOUNDS.maxExportBatchSize),
    ),
    scheduledDelayMillis: readBoundedInteger(
      env,
      LOG_EXPORT_LIMIT_BOUNDS.scheduledDelayMillis,
    ),
    exportTimeoutMillis: readBoundedInteger(
      env,
      LOG_EXPORT_LIMIT_BOUNDS.exportTimeoutMillis,
    ),
  };
}

export class LogDropReporter {
  private pending: number = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  public constructor(
    private readonly options: {
      maxQueueSize: number;
      intervalInMs?: number | undefined;
      log?: ((message: string) => void) | undefined;
    },
  ) {}

  public record(count: number): void {
    if (!Number.isFinite(count) || count <= 0) {
      return;
    }

    this.pending += count;

    if (this.timer) {
      return;
    }

    this.timer = setTimeout(() => {
      this.flush();
    }, this.options.intervalInMs ?? LOG_DROP_REPORT_INTERVAL_MS);
    (this.timer as { unref?: () => void }).unref?.();
  }

  public flush(): void {
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }

    if (this.pending === 0) {
      return;
    }

    const dropped: number = this.pending;
    this.pending = 0;

    const seconds: number = Math.round(
      (this.options.intervalInMs ?? LOG_DROP_REPORT_INTERVAL_MS) / 1000,
    );
    const message: string = `OpenTelemetry dropped ${dropped} log record(s) in the last ${seconds}\u00a0s: the log export queue (${this.options.maxQueueSize} records) was full. Raise OTEL_BLRP_MAX_QUEUE_SIZE, or check why the log exporter is falling behind.`;

    try {
      (
        this.options.log ??
        ((text: string): void => {
          // In the shape of every other line: LOG_FORMAT's (#12829).
          // eslint-disable-next-line no-console
          console.warn(formatPlainLogLine("WARN", text));
        })
      )(message);
    } catch {
      // Reporting a loss must never break log processing.
    }
  }
}

interface InternalBatchBuffer {
  _finishedLogRecords?: Array<unknown>;
  _shutdownOnce?: { isCalled?: boolean };
}

class ObservableLogExportProcessor implements LogRecordProcessor {
  private readonly inner: BatchLogRecordProcessor;
  private readonly maxQueueSize: number;
  private readonly processedCounter: Counter<Attributes>;
  private readonly reporter: LogDropReporter;

  public constructor(data: {
    exporter: LogRecordExporter;
    limits: LogExportLimits;
    meterProvider: MeterProvider;
    reporter: LogDropReporter;
  }) {
    this.maxQueueSize = data.limits.maxQueueSize;
    this.reporter = data.reporter;

    const meter: Meter = data.meterProvider.getMeter("oneuptime-log-export");
    this.processedCounter = meter.createCounter(PROCESSED_LOGS_METRIC, {
      description:
        "Number of log records processed by the OTLP log export queue, including queue-full drops and export failures.",
      unit: "1",
    });

    const wrappedExporter: LogRecordExporter = {
      export: (
        logs: Array<ReadableLogRecord>,
        resultCallback: (result: ExportResult) => void,
      ): void => {
        data.exporter.export(logs, (result: ExportResult): void => {
          try {
            if (result.code === ExportResultCode.SUCCESS) {
              this.processedCounter.add(logs.length);
            } else {
              this.processedCounter.add(logs.length, {
                "error.type": "export_failed",
              });
            }
          } catch {
            // Self-observability must never interfere with log export callbacks.
          }

          resultCallback(result);
        });
      },
      shutdown: (): Promise<void> => {
        return data.exporter.shutdown();
      },
      ...(typeof (data.exporter as { forceFlush?: () => Promise<void> })
        .forceFlush === "function"
        ? {
            forceFlush: (): Promise<void> => {
              return (
                data.exporter as { forceFlush: () => Promise<void> }
              ).forceFlush();
            },
          }
        : {
            forceFlush: (): Promise<void> => {
              return Promise.resolve();
            },
          }),
    };

    this.inner = new BatchLogRecordProcessor({
      exporter: wrappedExporter,
      maxQueueSize: data.limits.maxQueueSize,
      maxExportBatchSize: data.limits.maxExportBatchSize,
      scheduledDelayMillis: data.limits.scheduledDelayMillis,
      exportTimeoutMillis: data.limits.exportTimeoutMillis,
    });

    const queueSizeGauge: ReturnType<Meter["createObservableGauge"]> =
      meter.createObservableGauge(LOG_QUEUE_SIZE_METRIC, {
        description:
          "Number of log records currently buffered in the OTLP log export queue.",
        unit: "1",
      });

    queueSizeGauge.addCallback((result: ObservableResult<Attributes>): void => {
      result.observe(this.getBufferLength());
    });

    const queueCapacityGauge: ReturnType<Meter["createObservableGauge"]> =
      meter.createObservableGauge(LOG_QUEUE_CAPACITY_METRIC, {
        description:
          "Maximum number of log records the OTLP log export queue can buffer before dropping.",
        unit: "1",
      });

    queueCapacityGauge.addCallback(
      (result: ObservableResult<Attributes>): void => {
        result.observe(this.maxQueueSize);
      },
    );
  }

  private getBufferLength(): number {
    const internal: InternalBatchBuffer = this
      .inner as unknown as InternalBatchBuffer;
    return Array.isArray(internal._finishedLogRecords)
      ? internal._finishedLogRecords.length
      : 0;
  }

  public onEmit(logRecord: SdkLogRecord, _context?: Context): void {
    const internal: InternalBatchBuffer = this
      .inner as unknown as InternalBatchBuffer;

    if (internal._shutdownOnce?.isCalled) {
      return;
    }

    if (this.getBufferLength() >= this.maxQueueSize) {
      try {
        this.processedCounter.add(1, { "error.type": "queue_full" });
        this.reporter.record(1);
      } catch {
        // Never break emit path.
      }
      return;
    }

    this.inner.onEmit(logRecord);
  }

  public forceFlush(): Promise<void> {
    return this.inner.forceFlush();
  }

  public async shutdown(): Promise<void> {
    this.reporter.flush();
    await this.inner.shutdown();
  }
}

export function createLogExportProcessor(data: {
  exporter: LogRecordExporter;
  meterProvider: MeterProvider;
  env?: Dictionary<string | undefined> | undefined;
  reporter?: LogDropReporter | undefined;
}): LogRecordProcessor {
  const limits: LogExportLimits = getLogExportLimits(data.env ?? process.env);
  const reporter: LogDropReporter =
    data.reporter ?? new LogDropReporter({ maxQueueSize: limits.maxQueueSize });

  return new ObservableLogExportProcessor({
    exporter: data.exporter,
    limits: limits,
    meterProvider: data.meterProvider,
    reporter: reporter,
  });
}
