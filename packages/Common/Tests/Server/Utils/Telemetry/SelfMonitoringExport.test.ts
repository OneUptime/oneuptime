import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Context } from "@opentelemetry/api";
import { SeverityNumber } from "@opentelemetry/api-logs";
import { ExportResult, ExportResultCode } from "@opentelemetry/core";
import { resourceFromAttributes } from "@opentelemetry/resources";
import type {
  LogRecordExporter,
  LogRecordProcessor,
  ReadableLogRecord,
  SdkLogRecord,
} from "@opentelemetry/sdk-logs";
import {
  AggregationTemporality,
  InstrumentType,
  MeterProvider,
  type MetricData,
  type PushMetricExporter,
  type ResourceMetrics,
} from "@opentelemetry/sdk-metrics";
import type {
  ReadableSpan,
  Span,
  SpanExporter,
  SpanProcessor,
} from "@opentelemetry/sdk-trace-base";
import SelfMonitoringExport, {
  describeExportFailure,
  isSameSelfMonitoringTarget,
  markAsSelfTelemetry,
  MinimumSeverityLogRecordProcessor,
  SELF_MONITORING_FAILURE_REPORT_INTERVAL_MS,
  SELF_MONITORING_FIRST_EXPORT_DELAY_MS,
  selectSelfMonitoringTemporality,
  SelfMonitoringFailureReporter,
  SelfMonitoringMetricReader,
  SelfMonitoringSignal,
  selfMonitoringHeaders,
  selfMonitoringSignalUrl,
  SelfMonitoringSpanProcessor,
  type SelfMonitoringExporterFactory,
  type SelfMonitoringTarget,
  SwitchableSpanExporter,
} from "../../../../Server/Utils/Telemetry/SelfMonitoringExport";
import SelfMonitoringState from "../../../../Server/Utils/Telemetry/SelfMonitoringState";
import {
  SELF_TELEMETRY_HEADER,
  SELF_TELEMETRY_RESOURCE_ATTRIBUTE,
} from "../../../../Types/SelfMonitoring/SelfMonitoring";
import type { SpyInstance } from "jest-mock";

/*
 * HOW A ONEUPTIME PROCESS SENDS ITS OWN TELEMETRY TO THE PROJECT THAT
 * WATCHES IT (#12833), piece by piece: where it sends and with what, the
 * metric reader that is there from the start and sends nothing until it is
 * turned on, the span processor and log cap, and saying a failure without
 * filling the log. The providers are the real ones; the exporters are
 * stand-ins that keep what they are handed.
 */

const TARGET: SelfMonitoringTarget = {
  endpoint: "http://app:3002/otlp",
  ingestionKey: "the-project-key",
};

const OK: ExportResult = { code: ExportResultCode.SUCCESS };

class KeptMetrics implements PushMetricExporter {
  public readonly exported: Array<ResourceMetrics> = [];

  public result: ExportResult = OK;

  public shutdowns: number = 0;

  public export(
    metrics: ResourceMetrics,
    resultCallback: (result: ExportResult) => void,
  ): void {
    this.exported.push(metrics);
    resultCallback(this.result);
  }

  public async forceFlush(): Promise<void> {
    return undefined;
  }

  public async shutdown(): Promise<void> {
    this.shutdowns++;
  }
}

class KeptLogs implements LogRecordExporter {
  public readonly exported: Array<ReadableLogRecord> = [];

  public shutdowns: number = 0;

  public export(
    logs: Array<ReadableLogRecord>,
    resultCallback: (result: ExportResult) => void,
  ): void {
    this.exported.push(...logs);
    resultCallback(OK);
  }

  public async forceFlush(): Promise<void> {
    return undefined;
  }

  public async shutdown(): Promise<void> {
    this.shutdowns++;
  }
}

class KeptSpans implements SpanExporter {
  public readonly exported: Array<ReadableSpan> = [];

  public result: ExportResult = OK;

  public shutdowns: number = 0;

  public export(
    spans: Array<ReadableSpan>,
    resultCallback: (result: ExportResult) => void,
  ): void {
    this.exported.push(...spans);
    resultCallback(this.result);
  }

  public async shutdown(): Promise<void> {
    this.shutdowns++;
  }
}

const valueOf: (
  resourceMetrics: ResourceMetrics,
  name: string,
) => MetricData | undefined = (
  resourceMetrics: ResourceMetrics,
  name: string,
): MetricData | undefined => {
  for (const scope of resourceMetrics.scopeMetrics) {
    for (const metric of scope.metrics) {
      if (metric.descriptor.name === name) {
        return metric;
      }
    }
  }

  return undefined;
};

// Waits, in real time, until `condition` holds, for a second at most.
const waitUntil: (condition: () => boolean) => Promise<void> = async (
  condition: () => boolean,
): Promise<void> => {
  for (let waited: number = 0; waited < 1000 && !condition(); waited += 10) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
  }
};

const providers: Array<MeterProvider> = [];

const readerWithProvider: (
  onExportFailure?: (reason: string) => void,
  firstExportDelayMillis?: number,
) => {
  reader: SelfMonitoringMetricReader;
  provider: MeterProvider;
} = (
  onExportFailure?: (reason: string) => void,
  firstExportDelayMillis?: number,
): { reader: SelfMonitoringMetricReader; provider: MeterProvider } => {
  const reader: SelfMonitoringMetricReader = new SelfMonitoringMetricReader({
    exportIntervalMillis: 600_000,
    exportTimeoutMillis: 5_000,
    onExportFailure:
      onExportFailure ||
      ((): void => {
        return undefined;
      }),
    firstExportDelayMillis: firstExportDelayMillis,
  });

  const provider: MeterProvider = new MeterProvider({
    resource: resourceFromAttributes({ "service.name": "app" }),
    readers: [reader],
  });

  providers.push(provider);

  return { reader, provider };
};

afterEach(async () => {
  SelfMonitoringState.setExporting(false);

  for (const provider of providers.splice(0)) {
    await provider.shutdown();
  }

  jest.restoreAllMocks();
});

describe("where it sends, and with what", () => {
  test("each signal to its own path under the endpoint, however many slashes it ends in", () => {
    expect(
      selfMonitoringSignalUrl(
        "http://app:3002/otlp//",
        SelfMonitoringSignal.Metrics,
      ),
    ).toBe("http://app:3002/otlp/v1/metrics");
    expect(
      selfMonitoringSignalUrl(TARGET.endpoint, SelfMonitoringSignal.Traces),
    ).toBe("http://app:3002/otlp/v1/traces");
    expect(
      selfMonitoringSignalUrl(TARGET.endpoint, SelfMonitoringSignal.Logs),
    ).toBe("http://app:3002/otlp/v1/logs");
  });

  test("the project's key, and the mark of OneUptime's own", () => {
    expect(selfMonitoringHeaders("the-project-key")).toEqual({
      "x-oneuptime-token": "the-project-key",
      [SELF_TELEMETRY_HEADER]: "true",
    });
  });

  test("a target is the same only with the same endpoint and key", () => {
    expect(isSameSelfMonitoringTarget(null, null)).toBe(true);
    expect(isSameSelfMonitoringTarget(TARGET, null)).toBe(false);
    expect(isSameSelfMonitoringTarget(TARGET, { ...TARGET })).toBe(true);
    expect(
      isSameSelfMonitoringTarget(TARGET, { ...TARGET, ingestionKey: "new" }),
    ).toBe(false);
    expect(
      isSameSelfMonitoringTarget(TARGET, {
        ...TARGET,
        endpoint: "http://other/otlp",
      }),
    ).toBe(false);
  });

  test("the mark is added to the process's own resource, which keeps its attributes", () => {
    const marked: ReturnType<typeof markAsSelfTelemetry> = markAsSelfTelemetry(
      resourceFromAttributes({ "service.name": "probe" }),
    );

    expect(marked.attributes).toEqual({
      "service.name": "probe",
      [SELF_TELEMETRY_RESOURCE_ATTRIBUTE]: true,
    });
  });

  test("deltas for what counts and measures, running totals for what goes up and down", () => {
    expect(selectSelfMonitoringTemporality(InstrumentType.COUNTER)).toBe(
      AggregationTemporality.DELTA,
    );
    expect(selectSelfMonitoringTemporality(InstrumentType.HISTOGRAM)).toBe(
      AggregationTemporality.DELTA,
    );
    expect(
      selectSelfMonitoringTemporality(InstrumentType.OBSERVABLE_COUNTER),
    ).toBe(AggregationTemporality.DELTA);
    expect(
      selectSelfMonitoringTemporality(InstrumentType.UP_DOWN_COUNTER),
    ).toBe(AggregationTemporality.CUMULATIVE);
    expect(
      selectSelfMonitoringTemporality(
        InstrumentType.OBSERVABLE_UP_DOWN_COUNTER,
      ),
    ).toBe(AggregationTemporality.CUMULATIVE);
  });
});

describe("saying it could not send", () => {
  test("names the signal and the reason, and where it is turned off", () => {
    const lines: Array<string> = [];
    const reporter: SelfMonitoringFailureReporter =
      new SelfMonitoringFailureReporter({
        report: (line: string): void => {
          lines.push(line);
        },
      });

    reporter.record(SelfMonitoringSignal.Metrics, "401 Unauthorized");

    expect(lines).toEqual([
      "OneUptime could not send its own metrics to the project that watches it (Admin Dashboard > Settings > Monitor This OneUptime): 401 Unauthorized. It keeps trying; this is said at most once every 10 minutes.",
    ]);
  });

  test("once every 10 minutes for each signal, however often it fails", () => {
    let now: number = 1_000_000;
    const lines: Array<string> = [];
    const reporter: SelfMonitoringFailureReporter =
      new SelfMonitoringFailureReporter({
        report: (line: string): void => {
          lines.push(line);
        },
        now: (): number => {
          return now;
        },
      });

    reporter.record(SelfMonitoringSignal.Logs, "down");
    reporter.record(SelfMonitoringSignal.Logs, "down");
    reporter.record(SelfMonitoringSignal.Traces, "down");
    expect(lines).toHaveLength(2);

    now += SELF_MONITORING_FAILURE_REPORT_INTERVAL_MS - 1;
    reporter.record(SelfMonitoringSignal.Logs, "down");
    expect(lines).toHaveLength(2);

    now += 1;
    reporter.record(SelfMonitoringSignal.Logs, "down");
    expect(lines).toHaveLength(3);
  });

  test("a line that cannot be written never breaks the export", () => {
    const reporter: SelfMonitoringFailureReporter =
      new SelfMonitoringFailureReporter({
        report: (): void => {
          throw new Error("no log");
        },
      });

    expect(() => {
      reporter.record(SelfMonitoringSignal.Metrics, "down");
    }).not.toThrow();
  });

  test("the reason, short, whatever it was thrown as", () => {
    expect(describeExportFailure(new Error("  refused  "))).toBe("refused");
    expect(describeExportFailure(undefined)).toBe("no reason given");
    expect(describeExportFailure("x".repeat(300))).toBe(
      `${"x".repeat(200)}...`,
    );
  });
});

describe("the metric reader, there from the start", () => {
  test("sends nothing until it is given an exporter", async () => {
    const { reader, provider } = readerWithProvider();

    provider.getMeter("test").createCounter("requests").add(1);
    await reader.exportOnce();

    expect(reader.isSending()).toBe(false);
  });

  test("lets go of what was counted before it was turned on, then sends deltas, marked as OneUptime's own", async () => {
    const { reader, provider } = readerWithProvider();
    const counter: ReturnType<
      ReturnType<MeterProvider["getMeter"]>["createCounter"]
    > = provider.getMeter("test").createCounter("requests");
    const exporter: KeptMetrics = new KeptMetrics();

    counter.add(5);
    await reader.exportTo(exporter);
    counter.add(2);
    await reader.exportOnce();

    expect(exporter.exported).toHaveLength(1);

    const first: ResourceMetrics = exporter.exported[0]!;
    const requests: MetricData | undefined = valueOf(first, "requests");

    expect(requests?.aggregationTemporality).toBe(AggregationTemporality.DELTA);
    expect(requests?.dataPoints[0]?.value).toBe(2);
    expect(first.resource.attributes[SELF_TELEMETRY_RESOURCE_ATTRIBUTE]).toBe(
      true,
    );
    expect(first.resource.attributes["service.name"]).toBe("app");

    counter.add(3);
    await reader.exportOnce();

    expect(
      valueOf(exporter.exported[1]!, "requests")?.dataPoints[0]?.value,
    ).toBe(3);
  });

  /*
   * A process reads the switch within a minute, and the interval is a
   * minute: without a first export soon after, the project would get its
   * first metrics up to two minutes after the switch.
   */
  test("turned on, sends a first time within seconds, not a whole interval later", async () => {
    const { reader, provider } = readerWithProvider(undefined, 20);
    const exporter: KeptMetrics = new KeptMetrics();

    await reader.exportTo(exporter);
    provider.getMeter("test").createCounter("requests").add(1);

    await waitUntil((): boolean => {
      return exporter.exported.length > 0;
    });

    expect(exporter.exported).toHaveLength(1);
    expect(
      valueOf(exporter.exported[0]!, "requests")?.dataPoints[0]?.value,
    ).toBe(1);
  });

  test("the first export is SELF_MONITORING_FIRST_EXPORT_DELAY_MS after it is turned on, unless told otherwise", async () => {
    const timeouts: SpyInstance<
      (...args: Parameters<typeof setTimeout>) => ReturnType<typeof setTimeout>
    > = jest.spyOn(global, "setTimeout");
    const { reader } = readerWithProvider();

    await reader.exportTo(new KeptMetrics());

    expect(SELF_MONITORING_FIRST_EXPORT_DELAY_MS).toBeLessThan(60_000);
    expect(timeouts).toHaveBeenCalledWith(
      expect.any(Function),
      SELF_MONITORING_FIRST_EXPORT_DELAY_MS,
    );
  });

  test("turned off before its first export, sends nothing", async () => {
    const { reader, provider } = readerWithProvider(undefined, 20);
    const exporter: KeptMetrics = new KeptMetrics();

    await reader.exportTo(exporter);
    provider.getMeter("test").createCounter("requests").add(1);
    await reader.exportTo(null);
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 100);
    });

    expect(exporter.exported).toHaveLength(0);
  });

  test("turned off, it stops and closes the exporter it used", async () => {
    const { reader, provider } = readerWithProvider();
    const exporter: KeptMetrics = new KeptMetrics();

    provider.getMeter("test").createCounter("requests").add(1);
    await reader.exportTo(exporter);
    await reader.exportTo(null);
    await reader.exportOnce();

    expect(reader.isSending()).toBe(false);
    expect(exporter.exported).toHaveLength(0);
    expect(exporter.shutdowns).toBe(1);
  });

  test("a new key, a new exporter: the one it replaces is closed", async () => {
    const { reader, provider } = readerWithProvider();
    const first: KeptMetrics = new KeptMetrics();
    const second: KeptMetrics = new KeptMetrics();
    const counter: ReturnType<
      ReturnType<MeterProvider["getMeter"]>["createCounter"]
    > = provider.getMeter("test").createCounter("requests");

    await reader.exportTo(first);
    await reader.exportTo(second);
    counter.add(4);
    await reader.exportOnce();

    expect(first.shutdowns).toBe(1);
    expect(first.exported).toHaveLength(0);
    expect(valueOf(second.exported[0]!, "requests")?.dataPoints[0]?.value).toBe(
      4,
    );
  });

  test("an export that fails is said, with its reason", async () => {
    const reasons: Array<string> = [];
    const { reader, provider } = readerWithProvider((reason: string): void => {
      reasons.push(reason);
    });
    const exporter: KeptMetrics = new KeptMetrics();
    exporter.result = {
      code: ExportResultCode.FAILED,
      error: new Error("401 Unauthorized"),
    };

    await reader.exportTo(exporter);
    provider.getMeter("test").createCounter("requests").add(1);
    await reader.exportOnce();

    expect(reasons).toEqual(["401 Unauthorized"]);
  });
});

describe("spans and logs", () => {
  test("the span processor passes spans on only while it is on", () => {
    const started: Array<unknown> = [];
    const ended: Array<unknown> = [];
    const inner: SpanProcessor = {
      onStart: (span: Span): void => {
        started.push(span);
      },
      onEnd: (span: ReadableSpan): void => {
        ended.push(span);
      },
      forceFlush: async (): Promise<void> => {
        return undefined;
      },
      shutdown: async (): Promise<void> => {
        return undefined;
      },
    };
    const processor: SelfMonitoringSpanProcessor =
      new SelfMonitoringSpanProcessor();
    processor.setProcessors([inner]);

    const span: Span = {} as unknown as Span;

    processor.onStart(span, {} as Context);
    processor.onEnd(span as unknown as ReadableSpan);
    expect(started).toHaveLength(0);
    expect(ended).toHaveLength(0);

    SelfMonitoringState.setExporting(true);
    processor.onStart(span, {} as Context);
    processor.onEnd(span as unknown as ReadableSpan);
    expect(started).toHaveLength(1);
    expect(ended).toHaveLength(1);
  });

  test("the span exporter lets a batch go as sent while it is off, and says a failure while it is on", () => {
    const reasons: Array<string> = [];
    const switchable: SwitchableSpanExporter = new SwitchableSpanExporter(
      (reason: string): void => {
        reasons.push(reason);
      },
    );
    const kept: KeptSpans = new KeptSpans();
    const results: Array<ExportResult> = [];
    const span: ReadableSpan = {} as unknown as ReadableSpan;

    expect(switchable.use(kept)).toBeNull();

    switchable.export([span], (result: ExportResult): void => {
      results.push(result);
    });
    expect(kept.exported).toHaveLength(0);
    expect(results[0]?.code).toBe(ExportResultCode.SUCCESS);

    SelfMonitoringState.setExporting(true);
    kept.result = { code: ExportResultCode.FAILED, error: new Error("down") };
    switchable.export([span], (result: ExportResult): void => {
      results.push(result);
    });
    expect(kept.exported).toHaveLength(1);
    expect(results[1]?.code).toBe(ExportResultCode.FAILED);
    expect(reasons).toEqual(["down"]);
  });

  test("its logs stop at INFO: a DEBUG line is never sent", () => {
    const passed: Array<SeverityNumber | undefined> = [];
    const inner: LogRecordProcessor = {
      onEmit: (record: SdkLogRecord): void => {
        passed.push(record.severityNumber);
      },
      forceFlush: async (): Promise<void> => {
        return undefined;
      },
      shutdown: async (): Promise<void> => {
        return undefined;
      },
    };
    const capped: MinimumSeverityLogRecordProcessor =
      new MinimumSeverityLogRecordProcessor({
        processor: inner,
        minimum: SeverityNumber.INFO,
      });

    for (const severityNumber of [
      undefined,
      SeverityNumber.TRACE,
      SeverityNumber.DEBUG,
      SeverityNumber.INFO,
      SeverityNumber.WARN,
      SeverityNumber.ERROR,
    ]) {
      capped.onEmit({ severityNumber } as unknown as SdkLogRecord);
    }

    expect(passed).toEqual([
      SeverityNumber.INFO,
      SeverityNumber.WARN,
      SeverityNumber.ERROR,
    ]);
  });
});

describe("turning it on, re-pointing it and off", () => {
  const made: {
    spans: Array<KeptSpans>;
    metrics: Array<KeptMetrics>;
    logs: Array<KeptLogs>;
    targets: Array<SelfMonitoringTarget>;
  } = { spans: [], metrics: [], logs: [], targets: [] };

  const factory: SelfMonitoringExporterFactory = {
    createSpanExporter: (target: SelfMonitoringTarget): SpanExporter => {
      made.targets.push(target);
      const exporter: KeptSpans = new KeptSpans();
      made.spans.push(exporter);
      return exporter;
    },
    createMetricExporter: (): PushMetricExporter => {
      const exporter: KeptMetrics = new KeptMetrics();
      made.metrics.push(exporter);
      return exporter;
    },
    createLogExporter: (): LogRecordExporter => {
      const exporter: KeptLogs = new KeptLogs();
      made.logs.push(exporter);
      return exporter;
    },
  };

  const exportWithProvider: () => {
    selfMonitoring: SelfMonitoringExport;
    provider: MeterProvider;
  } = (): { selfMonitoring: SelfMonitoringExport; provider: MeterProvider } => {
    made.spans.length = 0;
    made.metrics.length = 0;
    made.logs.length = 0;
    made.targets.length = 0;

    const selfMonitoring: SelfMonitoringExport = new SelfMonitoringExport({
      logResource: resourceFromAttributes({ "service.name": "app" }),
      exportIntervalMillis: 600_000,
      exportTimeoutMillis: 5_000,
      reportFailure: (): void => {
        return undefined;
      },
      exporters: factory,
    });

    const provider: MeterProvider = new MeterProvider({
      readers: [selfMonitoring.metricReader],
    });

    providers.push(provider);

    return { selfMonitoring, provider };
  };

  test("off from the start: nothing is made, and nothing is exported", () => {
    const { selfMonitoring } = exportWithProvider();

    expect(selfMonitoring.getTarget()).toBeNull();
    expect(selfMonitoring.getLoggerProvider()).toBeNull();
    expect(SelfMonitoringState.isExporting()).toBe(false);
    expect(made.metrics).toHaveLength(0);
  });

  test("on: it sends to the target, and its logs, at INFO and above, carry the mark", async () => {
    const { selfMonitoring, provider } = exportWithProvider();

    await selfMonitoring.sendTo(TARGET, provider);

    expect(SelfMonitoringState.isExporting()).toBe(true);
    expect(selfMonitoring.getTarget()).toEqual(TARGET);
    expect(made.targets).toEqual([TARGET]);
    expect(selfMonitoring.metricReader.isSending()).toBe(true);

    const loggerProvider: ReturnType<
      SelfMonitoringExport["getLoggerProvider"]
    > = selfMonitoring.getLoggerProvider();

    expect(loggerProvider).not.toBeNull();

    loggerProvider!.getLogger("test").emit({
      severityNumber: SeverityNumber.DEBUG,
      body: "a line written while taking telemetry in",
    });
    loggerProvider!.getLogger("test").emit({
      severityNumber: SeverityNumber.INFO,
      body: "a job ran",
    });
    await loggerProvider!.forceFlush();

    const sent: Array<ReadableLogRecord> = made.logs[0]!.exported;

    expect(
      sent.map((record: ReadableLogRecord): unknown => {
        return record.body;
      }),
    ).toEqual(["a job ran"]);
    expect(
      sent[0]!.resource.attributes[SELF_TELEMETRY_RESOURCE_ATTRIBUTE],
    ).toBe(true);

    await selfMonitoring.sendTo(null, provider);
    await selfMonitoring.shutdown();
  });

  test("a new key: new exporters, and the old ones are closed", async () => {
    const { selfMonitoring, provider } = exportWithProvider();

    await selfMonitoring.sendTo(TARGET, provider);
    await selfMonitoring.sendTo(
      { ...TARGET, ingestionKey: "rotated" },
      provider,
    );

    expect(made.spans).toHaveLength(2);
    expect(made.spans[0]!.shutdowns).toBe(1);
    expect(made.logs[0]!.shutdowns).toBe(1);
    expect(made.metrics[0]!.shutdowns).toBe(1);
    expect(made.targets[1]!.ingestionKey).toBe("rotated");

    await selfMonitoring.sendTo(null, provider);
    await selfMonitoring.shutdown();
  });

  test("the same target again changes nothing", async () => {
    const { selfMonitoring, provider } = exportWithProvider();

    await selfMonitoring.sendTo(TARGET, provider);
    await selfMonitoring.sendTo({ ...TARGET }, provider);

    expect(made.spans).toHaveLength(1);

    await selfMonitoring.sendTo(null, provider);
    await selfMonitoring.shutdown();
  });

  test("off: nothing more is sent, its logger provider is let go, and the exporters are closed", async () => {
    const { selfMonitoring, provider } = exportWithProvider();

    await selfMonitoring.sendTo(TARGET, provider);
    await selfMonitoring.sendTo(null, provider);

    expect(SelfMonitoringState.isExporting()).toBe(false);
    expect(selfMonitoring.getTarget()).toBeNull();
    expect(selfMonitoring.getLoggerProvider()).toBeNull();
    expect(selfMonitoring.metricReader.isSending()).toBe(false);
    expect(made.spans[0]!.shutdowns).toBe(1);
    expect(made.logs[0]!.shutdowns).toBe(1);
    expect(made.metrics[0]!.shutdowns).toBe(1);

    await selfMonitoring.shutdown();
  });
});
