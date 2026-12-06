import {
  afterAll,
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * MONITOR THIS ONEUPTIME, AS EACH PROCESS TAKES IT UP (#12833).
 *
 * Telemetry.init makes the App and the probes ready to send their own
 * telemetry to the project that watches OneUptime, unless their
 * environment names an OTLP endpoint; applySelfMonitoring turns it on,
 * re-points it and off, without a restart - with DISABLE_TELEMETRY set too,
 * Docker Compose's default, which it overrides while it is on.
 *
 * The OTLP exporters and the Node SDK are stand-ins, so the test sees what
 * each exporter is built with without sending anything; the readers,
 * processors and providers are the real ones.
 */

interface ExporterConfig {
  url: string;
  headers: Record<string, string>;
  compression?: string;
}

const mockExporterConfigs: {
  traces: Array<ExporterConfig>;
  metrics: Array<ExporterConfig>;
  logs: Array<ExporterConfig>;
} = { traces: [], metrics: [], logs: [] };

const mockSdkConfigs: Array<Record<string, unknown>> = [];
const mockSdkStarts: { count: number } = { count: 0 };
const mockRuntimeInits: { count: number } = { count: 0 };

interface ExportedLogRecord {
  body: unknown;
  severityNumber?: number;
  resource?: { attributes: Record<string, unknown> };
}

const mockExportedLogs: Array<ExportedLogRecord> = [];

const mockExporterClass: (
  configs: Array<ExporterConfig>,
  kept?: Array<ExportedLogRecord>,
) => unknown = (
  configs: Array<ExporterConfig>,
  kept?: Array<ExportedLogRecord>,
): unknown => {
  return class {
    public constructor(config: ExporterConfig) {
      configs.push(config);
    }

    public export(
      items: Array<ExportedLogRecord>,
      done: (result: { code: number }) => void,
    ): void {
      if (kept) {
        kept.push(...items);
      }
      done({ code: 0 });
    }

    public shutdown(): Promise<void> {
      return Promise.resolve();
    }

    public forceFlush(): Promise<void> {
      return Promise.resolve();
    }
  };
};

jest.mock("@opentelemetry/exporter-trace-otlp-proto", () => {
  return { OTLPTraceExporter: mockExporterClass(mockExporterConfigs.traces) };
});

jest.mock("@opentelemetry/exporter-metrics-otlp-proto", () => {
  return {
    OTLPMetricExporter: mockExporterClass(mockExporterConfigs.metrics),
  };
});

jest.mock("@opentelemetry/exporter-logs-otlp-http", () => {
  return {
    OTLPLogExporter: mockExporterClass(
      mockExporterConfigs.logs,
      mockExportedLogs,
    ),
  };
});

jest.mock("@opentelemetry/sdk-node", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "@opentelemetry/sdk-node",
  ) as Record<string, unknown>;

  return {
    ...actual,
    NodeSDK: class {
      public constructor(config?: Record<string, unknown>) {
        mockSdkConfigs.push(config || {});
      }

      public start(): void {
        mockSdkStarts.count++;
      }

      public shutdown(): Promise<void> {
        return Promise.resolve();
      }
    },
  };
});

jest.mock("../../../Server/Utils/GracefulShutdown", () => {
  const actual: { ShutdownPriority: unknown } = jest.requireActual(
    "../../../Server/Utils/GracefulShutdown",
  ) as { ShutdownPriority: unknown };

  return {
    __esModule: true,
    ShutdownPriority: actual.ShutdownPriority,
    default: {
      registerHandler: (): void => {
        return undefined;
      },
    },
  };
});

jest.mock("../../../Server/Utils/Telemetry/RuntimeMetrics", () => {
  return {
    __esModule: true,
    default: {
      init: (): void => {
        mockRuntimeInits.count++;
      },
      shutdown: (): void => {
        return undefined;
      },
    },
  };
});

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    DisableTelemetry: false,
  };
});

import OpenTelemetryAPI, { type Meter } from "@opentelemetry/api";
import { logs, SeverityNumber } from "@opentelemetry/api-logs";
import Telemetry from "../../../Server/Utils/Telemetry";
import logger from "../../../Server/Utils/Logger";
import * as EnvironmentConfig from "../../../Server/EnvironmentConfig";
import SelfMonitoringExport, {
  SelfMonitoringSpanProcessor,
  type SelfMonitoringTarget,
} from "../../../Server/Utils/Telemetry/SelfMonitoringExport";
import SelfMonitoringState from "../../../Server/Utils/Telemetry/SelfMonitoringState";
import { OneUptimeTraceSampler } from "../../../Server/Utils/Telemetry/TraceSampling";
import {
  SELF_TELEMETRY_HEADER,
  SELF_TELEMETRY_RESOURCE_ATTRIBUTE,
} from "../../../Types/SelfMonitoring/SelfMonitoring";

const ENDPOINT: string = "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT";
const HEADERS: string = "OPENTELEMETRY_EXPORTER_OTLP_HEADERS";

const TARGET: SelfMonitoringTarget = {
  endpoint: "http://app:3002/otlp",
  ingestionKey: "the-project-key",
};

interface MutableEnvironment {
  DisableTelemetry: boolean;
}

interface TelemetryInternals {
  sdk: unknown;
  meter: unknown;
  meterProvider: { shutdown: () => Promise<void> } | null;
  loggerProvider: { shutdown: () => Promise<void> } | null;
  metricReader: unknown;
  prometheusReader: unknown;
  spanExportEnabled: boolean;
  hasWarnedAboutUnreadableHeaders: boolean;
  selfMonitoring: SelfMonitoringExport | null;
  selfMonitoringApplying: Promise<void>;
  isShutdownHandlerRegistered: boolean;
}

const environment: MutableEnvironment =
  EnvironmentConfig as unknown as MutableEnvironment;

const internals: TelemetryInternals =
  Telemetry as unknown as TelemetryInternals;

const savedEnv: NodeJS.ProcessEnv = { ...process.env };

const resetTelemetry: () => void = (): void => {
  internals.sdk = null;
  internals.meter = null;
  internals.meterProvider = null;
  internals.loggerProvider = null;
  internals.metricReader = undefined;
  internals.prometheusReader = undefined;
  internals.spanExportEnabled = false;
  internals.hasWarnedAboutUnreadableHeaders = false;
  internals.selfMonitoring = null;
  internals.selfMonitoringApplying = Promise.resolve();
  internals.isShutdownHandlerRegistered = false;
  SelfMonitoringState.setExporting(false);
};

beforeEach(() => {
  resetTelemetry();
  environment.DisableTelemetry = false;
  mockExporterConfigs.traces.length = 0;
  mockExporterConfigs.metrics.length = 0;
  mockExporterConfigs.logs.length = 0;
  mockExportedLogs.length = 0;
  mockSdkConfigs.length = 0;
  mockSdkStarts.count = 0;
  mockRuntimeInits.count = 0;

  delete process.env[ENDPOINT];
  delete process.env[HEADERS];
  delete process.env["OPENTELEMETRY_PROMETHEUS_PORT"];

  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "info").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(async () => {
  jest.restoreAllMocks();

  await internals.selfMonitoring?.sendTo(null, Telemetry.getMeterProvider());
  await internals.meterProvider?.shutdown();
  await internals.selfMonitoring?.shutdown();

  OpenTelemetryAPI.metrics.disable();
  logs.disable();

  resetTelemetry();
});

afterAll(() => {
  process.env = savedEnv;
});

describe("which processes may send their own telemetry", () => {
  test("not one that does not ask: the Workers, the Runner, a test", () => {
    environment.DisableTelemetry = true;

    Telemetry.init({ serviceName: "runner" });

    expect(Telemetry.isSelfMonitoringAvailable()).toBe(false);
    expect(Telemetry.isMetricsRegistrationEnabled()).toBe(false);
  });

  test("the App and the probes, with DISABLE_TELEMETRY set: ready, and sending nothing", () => {
    environment.DisableTelemetry = true;

    expect(
      Telemetry.init({ serviceName: "app", selfMonitoring: true }),
    ).toBeNull();

    expect(Telemetry.isSelfMonitoringAvailable()).toBe(true);
    expect(mockSdkStarts.count).toBe(0);
    expect(mockRuntimeInits.count).toBe(0);
    expect(Telemetry.isMetricsEnabled()).toBe(false);
    expect(Telemetry.isMetricsRegistrationEnabled()).toBe(true);
    expect(Telemetry.isSpanExportEnabled()).toBe(false);
    expect(Telemetry.isLogExportEnabled()).toBe(false);
    expect(Telemetry.getLogger()).toBeNull();
    expect(mockExporterConfigs.metrics).toHaveLength(0);
  });

  test("not one whose environment names an OTLP endpoint: that wins", async () => {
    process.env[ENDPOINT] = "https://collector.example.com/otlp";
    process.env[HEADERS] = "x-oneuptime-token=theirs";

    Telemetry.init({ serviceName: "app", selfMonitoring: true });

    expect(Telemetry.isSelfMonitoringAvailable()).toBe(false);

    await Telemetry.applySelfMonitoring(TARGET);

    const urls: Array<string> = mockExporterConfigs.traces.map(
      (config: ExporterConfig): string => {
        return config.url;
      },
    );

    expect(urls).toEqual(["https://collector.example.com/otlp/v1/traces"]);
    expect(SelfMonitoringState.isExporting()).toBe(false);
  });

  test("an endpoint that is not a URL, with DISABLE_TELEMETRY set, never stops the process starting", () => {
    environment.DisableTelemetry = true;
    process.env[ENDPOINT] = "not a url at all";

    expect(() => {
      Telemetry.init({ serviceName: "app", selfMonitoring: true });
    }).not.toThrow();
    expect(Telemetry.isSelfMonitoringAvailable()).toBe(false);
  });

  test("with telemetry on and no endpoint, its tracer is ready to pass spans on, sampled as OneUptime samples them", () => {
    Telemetry.init({ serviceName: "app", selfMonitoring: true });

    expect(mockSdkStarts.count).toBe(1);

    const config: Record<string, unknown> = mockSdkConfigs[0]!;
    const processors: Array<unknown> = config[
      "spanProcessors"
    ] as Array<unknown>;

    expect(processors).toHaveLength(1);
    expect(processors[0]).toBeInstanceOf(SelfMonitoringSpanProcessor);
    expect(config["sampler"]).toBeInstanceOf(OneUptimeTraceSampler);
    expect(
      (config["resource"] as { attributes: Record<string, unknown> })
        .attributes[SELF_TELEMETRY_RESOURCE_ATTRIBUTE],
    ).toBe(true);

    // Nothing reads its metrics yet: the runtime metrics wait for it.
    expect(Telemetry.isMetricsEnabled()).toBe(false);
    expect(mockRuntimeInits.count).toBe(0);
  });
});

describe("turned on, re-pointed and off, without a restart", () => {
  test("on, with DISABLE_TELEMETRY set: every signal goes to the project, with its key and the mark", async () => {
    environment.DisableTelemetry = true;
    Telemetry.init({ serviceName: "app", selfMonitoring: true });

    await Telemetry.applySelfMonitoring(TARGET);

    expect(SelfMonitoringState.isExporting()).toBe(true);
    expect(SelfMonitoringState.isTelemetryDisabled()).toBe(false);
    expect(Telemetry.isMetricsEnabled()).toBe(true);
    expect(Telemetry.isSpanExportEnabled()).toBe(true);
    expect(Telemetry.isLogExportEnabled()).toBe(true);

    // The tracer provider is made now, once.
    expect(mockSdkStarts.count).toBe(1);
    expect(mockRuntimeInits.count).toBe(1);

    for (const [configs, path] of [
      [mockExporterConfigs.traces, "/v1/traces"],
      [mockExporterConfigs.metrics, "/v1/metrics"],
      [mockExporterConfigs.logs, "/v1/logs"],
    ] as Array<[Array<ExporterConfig>, string]>) {
      expect(configs).toHaveLength(1);
      expect(configs[0]!.url).toBe(`http://app:3002/otlp${path}`);
      expect(configs[0]!.headers).toEqual({
        "x-oneuptime-token": "the-project-key",
        [SELF_TELEMETRY_HEADER]: "true",
      });
      expect(configs[0]!.compression).toBe("gzip");
    }
  });

  test("its logs go at INFO and above, marked as OneUptime's own", async () => {
    environment.DisableTelemetry = true;
    Telemetry.init({ serviceName: "app", selfMonitoring: true });
    await Telemetry.applySelfMonitoring(TARGET);

    Telemetry.getLogger()!.emit({
      severityNumber: SeverityNumber.DEBUG,
      body: "Product Type: Logs",
    });
    Telemetry.getLogger()!.emit({
      severityNumber: SeverityNumber.WARN,
      body: "a job ran late",
    });
    await internals.selfMonitoring!.getLoggerProvider()!.forceFlush();

    expect(
      mockExportedLogs.map((record: ExportedLogRecord): unknown => {
        return record.body;
      }),
    ).toEqual(["a job ran late"]);
    expect(
      mockExportedLogs[0]!.resource!.attributes[
        SELF_TELEMETRY_RESOURCE_ATTRIBUTE
      ],
    ).toBe(true);
  });

  test("off: DISABLE_TELEMETRY holds again, and nothing more is sent", async () => {
    environment.DisableTelemetry = true;
    Telemetry.init({ serviceName: "app", selfMonitoring: true });
    await Telemetry.applySelfMonitoring(TARGET);

    await Telemetry.applySelfMonitoring(null);

    expect(SelfMonitoringState.isExporting()).toBe(false);
    expect(SelfMonitoringState.isTelemetryDisabled()).toBe(true);
    expect(Telemetry.isMetricsEnabled()).toBe(false);
    expect(Telemetry.isSpanExportEnabled()).toBe(false);
    expect(Telemetry.isLogExportEnabled()).toBe(false);
    expect(Telemetry.getLogger()).toBeNull();
  });

  test("on again, or with a new key: no second tracer provider, and the new key is sent", async () => {
    environment.DisableTelemetry = true;
    Telemetry.init({ serviceName: "app", selfMonitoring: true });

    await Telemetry.applySelfMonitoring(TARGET);
    await Telemetry.applySelfMonitoring(null);
    await Telemetry.applySelfMonitoring({ ...TARGET, ingestionKey: "rotated" });

    expect(mockSdkStarts.count).toBe(1);
    expect(mockExporterConfigs.metrics).toHaveLength(2);
    expect(mockExporterConfigs.metrics[1]!.headers["x-oneuptime-token"]).toBe(
      "rotated",
    );
    expect(SelfMonitoringState.isExporting()).toBe(true);
  });

  test("changes asked at once are applied one at a time, in order: the last one holds", async () => {
    environment.DisableTelemetry = true;
    Telemetry.init({ serviceName: "app", selfMonitoring: true });

    void Telemetry.applySelfMonitoring(TARGET);
    void Telemetry.applySelfMonitoring(null);
    await Telemetry.applySelfMonitoring({ ...TARGET, ingestionKey: "last" });

    expect(SelfMonitoringState.isExporting()).toBe(true);
    expect(internals.selfMonitoring!.getTarget()!.ingestionKey).toBe("last");
  });

  test("a process that may not send changes nothing, and is not told off for it", async () => {
    Telemetry.init({ serviceName: "worker" });

    await expect(Telemetry.applySelfMonitoring(TARGET)).resolves.toBe(
      undefined,
    );
    expect(SelfMonitoringState.isExporting()).toBe(false);
    expect(mockExporterConfigs.metrics).toHaveLength(0);
  });
});

describe("what is counted while nothing reads it", () => {
  const fakeMeter: (added: Array<number>, recorded: Array<number>) => Meter = (
    added: Array<number>,
    recorded: Array<number>,
  ): Meter => {
    return {
      createCounter: () => {
        return {
          add: (value: number): void => {
            added.push(value);
          },
        };
      },
      createHistogram: () => {
        return {
          record: (value: number): void => {
            recorded.push(value);
          },
        };
      },
    } as unknown as Meter;
  };

  test("in a process that may send, a count or a measure is kept only while it is on", () => {
    environment.DisableTelemetry = true;
    Telemetry.init({ serviceName: "app", selfMonitoring: true });

    const added: Array<number> = [];
    const recorded: Array<number> = [];
    jest
      .spyOn(Telemetry, "getMeter")
      .mockReturnValue(fakeMeter(added, recorded));

    const counter: ReturnType<typeof Telemetry.getCounter> =
      Telemetry.getCounter({ name: "c", description: "c" });
    const histogram: ReturnType<typeof Telemetry.getHistogram> =
      Telemetry.getHistogram({ name: "h", description: "h" });

    counter.add(1);
    histogram.record(10);
    expect(added).toEqual([]);
    expect(recorded).toEqual([]);

    SelfMonitoringState.setExporting(true);
    counter.add(2);
    histogram.record(20);
    expect(added).toEqual([2]);
    expect(recorded).toEqual([20]);
  });

  test("in any other process, the instrument is the meter's own, as before", () => {
    const added: Array<number> = [];
    const recorded: Array<number> = [];
    jest
      .spyOn(Telemetry, "getMeter")
      .mockReturnValue(fakeMeter(added, recorded));

    Telemetry.getCounter({ name: "c", description: "c" }).add(1);

    expect(added).toEqual([1]);
  });
});
