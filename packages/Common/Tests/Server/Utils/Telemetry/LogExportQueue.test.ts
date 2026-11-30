import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { ExportResult, ExportResultCode } from "@opentelemetry/core";
import {
  DataPoint,
  MeterProvider,
  MetricReader,
  ResourceMetrics,
  SumMetricData,
} from "@opentelemetry/sdk-metrics";
import {
  LogRecordExporter,
  LogRecordProcessor,
  LoggerProvider,
  ReadableLogRecord,
} from "@opentelemetry/sdk-logs";
import {
  LOG_QUEUE_CAPACITY_METRIC,
  LOG_QUEUE_SIZE_METRIC,
  LogDropReporter,
  LogExportLimits,
  PROCESSED_LOGS_METRIC,
  createLogExportProcessor,
  getLogExportLimits,
} from "../../../../Server/Utils/Telemetry/LogExportQueue";

class SlowLogExporter implements LogRecordExporter {
  public exported: number = 0;
  public shouldFail: boolean = false;
  private pending: Array<(result: ExportResult) => void> = [];
  private released: boolean = false;

  public export(
    logs: Array<ReadableLogRecord>,
    resultCallback: (result: ExportResult) => void,
  ): void {
    this.exported += logs.length;

    if (this.released) {
      resultCallback({
        code: this.shouldFail
          ? ExportResultCode.FAILED
          : ExportResultCode.SUCCESS,
      });
      return;
    }

    this.pending.push(resultCallback);
  }

  public release(): void {
    this.released = true;
    for (const done of this.pending.splice(0)) {
      done({
        code: this.shouldFail
          ? ExportResultCode.FAILED
          : ExportResultCode.SUCCESS,
      });
    }
  }

  public forceFlush(): Promise<void> {
    return Promise.resolve();
  }

  public shutdown(): Promise<void> {
    return Promise.resolve();
  }
}

class CollectingReader extends MetricReader {
  protected override async onForceFlush(): Promise<void> {}
  protected override async onShutdown(): Promise<void> {}
}

describe("LogExportQueue", () => {
  afterEach(() => {
    jest.useRealTimers();
  });

  test("getLogExportLimits applies defaults and clamps bounds", () => {
    const defaults: LogExportLimits = getLogExportLimits({});
    expect(defaults).toEqual({
      maxQueueSize: 16_384,
      maxExportBatchSize: 1_024,
      scheduledDelayMillis: 1_000,
      exportTimeoutMillis: 30_000,
    });

    const clamped: LogExportLimits = getLogExportLimits({
      OTEL_BLRP_MAX_QUEUE_SIZE: "50",
      OTEL_BLRP_MAX_EXPORT_BATCH_SIZE: "99999",
      OTEL_BLRP_SCHEDULE_DELAY: "5",
      OTEL_BLRP_EXPORT_TIMEOUT: "9999999",
    });

    expect(clamped).toEqual({
      maxQueueSize: 2_048,
      maxExportBatchSize: 2_048,
      scheduledDelayMillis: 100,
      exportTimeoutMillis: 300_000,
    });
  });

  test("counts queue-full drops and flushes a summary on shutdown", async () => {
    const exporter: SlowLogExporter = new SlowLogExporter();
    const reader: CollectingReader = new CollectingReader();
    const meterProvider: MeterProvider = new MeterProvider({
      readers: [reader],
    });
    const logged: Array<string> = [];
    const reporter: LogDropReporter = new LogDropReporter({
      maxQueueSize: 2_048,
      intervalInMs: 60_000,
      log: (message: string): void => {
        logged.push(message);
      },
    });

    const processor: LogRecordProcessor = createLogExportProcessor({
      exporter: exporter,
      meterProvider: meterProvider,
      env: {
        OTEL_BLRP_MAX_QUEUE_SIZE: "2048",
        OTEL_BLRP_MAX_EXPORT_BATCH_SIZE: "64",
        OTEL_BLRP_SCHEDULE_DELAY: "60000",
      },
      reporter: reporter,
    });

    const loggerProvider: LoggerProvider = new LoggerProvider({
      processors: [processor],
    });
    const otelLogger: ReturnType<LoggerProvider["getLogger"]> =
      loggerProvider.getLogger("test");

    /*
     * First 64 records trigger one in-flight export (stalled in SlowLogExporter);
     * the next 2,048 fill the buffer; the final 3 drop with error.type=queue_full.
     */
    for (let i: number = 0; i < 64 + 2_048 + 3; i++) {
      otelLogger.emit({ body: `msg-${i}` });
    }

    const collected: { resourceMetrics: ResourceMetrics } =
      await reader.collect();
    const metrics: Array<{
      descriptor: { name: string };
      dataPoints: Array<DataPoint<number>>;
    }> = [];
    for (const scope of collected.resourceMetrics.scopeMetrics) {
      for (const metric of scope.metrics) {
        metrics.push(
          metric as unknown as {
            descriptor: { name: string };
            dataPoints: Array<DataPoint<number>>;
          },
        );
      }
    }

    const processed: SumMetricData | undefined = metrics.find(
      (m: {
        descriptor: { name: string };
        dataPoints: Array<DataPoint<number>>;
      }): boolean => {
        return m.descriptor.name === PROCESSED_LOGS_METRIC;
      },
    ) as unknown as SumMetricData | undefined;
    const queueFullPoint: DataPoint<number> | undefined =
      processed?.dataPoints.find((dp: DataPoint<number>): boolean => {
        return dp.attributes["error.type"] === "queue_full";
      });
    expect(queueFullPoint?.value).toBe(3);

    const sizeMetric: { dataPoints: Array<DataPoint<number>> } | undefined =
      metrics.find(
        (m: {
          descriptor: { name: string };
          dataPoints: Array<DataPoint<number>>;
        }): boolean => {
          return m.descriptor.name === LOG_QUEUE_SIZE_METRIC;
        },
      );
    expect(sizeMetric?.dataPoints[0]?.value).toBe(2_048);

    const capacityMetric: { dataPoints: Array<DataPoint<number>> } | undefined =
      metrics.find(
        (m: {
          descriptor: { name: string };
          dataPoints: Array<DataPoint<number>>;
        }): boolean => {
          return m.descriptor.name === LOG_QUEUE_CAPACITY_METRIC;
        },
      );
    expect(capacityMetric?.dataPoints[0]?.value).toBe(2_048);

    // Release exporter and shut down — reporter flushes drop summary.
    exporter.release();
    await loggerProvider.shutdown();
    await meterProvider.shutdown();

    expect(logged).toHaveLength(1);
    expect(logged[0]).toContain("dropped 3 log record(s)");
  });
});
