import TelemetryUsageIngestTracker, {
  TELEMETRY_USAGE_TRACKER_STARTED_AT_KEY,
  TELEMETRY_USAGE_TRACKER_TTL_SECONDS,
  TRACKER_EXCLUDED_METRIC_NAMES,
} from "../../../../Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import {
  TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
  getBilledExceptionsFilter,
} from "../../../../Server/Services/TelemetryUsageBillingService";
import { LogService } from "../../../../Server/Services/LogService";
import { MetricService } from "../../../../Server/Services/MetricService";
import { ExceptionInstanceService } from "../../../../Server/Services/ExceptionInstanceService";
import Redis from "../../../../Server/Infrastructure/Redis";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import ObjectID from "../../../../Types/ObjectID";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
} from "../../../../Types/Telemetry/ExceptionSource";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type TelemetryUsageByServiceRow = Awaited<
  ReturnType<LogService["groupTelemetryUsageByService"]>
>[number];

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const SERVICE_ID: string = "22222222-2222-4222-8222-222222222222";
const HOST_ID: string = "33333333-3333-4333-8333-333333333333";

const START_OF_DAY: Date = new Date("2026-10-22T00:00:00.000Z");
const END_OF_DAY: Date = new Date("2026-10-22T23:59:59.999Z");

interface FakeRedisStore {
  strings: Map<string, string>;
  hashes: Map<string, Map<string, number>>;
  ttls: Map<string, number>;
}

interface FakeRedisPipe {
  set: (key: string, value: string, mode?: string) => FakeRedisPipe;
  hincrby: (key: string, field: string, increment: number) => FakeRedisPipe;
  expire: (key: string, ttlSeconds: number) => FakeRedisPipe;
  exec: () => Promise<Array<unknown>>;
}

function installFakeRedis(store: FakeRedisStore): void {
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(Redis, "getClient").mockReturnValue({
    get: jest.fn(async (key: string) => {
      return store.strings.get(key) ?? null;
    }),
    hgetall: jest.fn(async (key: string) => {
      const hash: Map<string, number> | undefined = store.hashes.get(key);
      if (!hash) {
        return {};
      }
      const out: Record<string, string> = {};
      for (const [k, v] of hash.entries()) {
        out[k] = String(v);
      }
      return out;
    }),
    pipeline: jest.fn(() => {
      const ops: Array<() => void> = [];
      const pipe: FakeRedisPipe = {
        set: (key: string, value: string, mode?: string) => {
          ops.push(() => {
            if (mode === "NX" && store.strings.has(key)) {
              return;
            }
            store.strings.set(key, value);
          });
          return pipe;
        },
        hincrby: (key: string, field: string, increment: number) => {
          ops.push(() => {
            const hash: Map<string, number> =
              store.hashes.get(key) || new Map();
            hash.set(field, (hash.get(field) || 0) + increment);
            store.hashes.set(key, hash);
          });
          return pipe;
        },
        expire: (key: string, ttlSeconds: number) => {
          ops.push(() => {
            store.ttls.set(key, ttlSeconds);
          });
          return pipe;
        },
        exec: async () => {
          for (const op of ops) {
            op();
          }
          return [];
        },
      };
      return pipe;
    }),
  } as never);
}

describe("TelemetryUsageIngestTracker and AnalyticsDatabaseService fast path (#11741)", () => {
  let prevSkipByteSize: string | undefined;

  beforeEach(() => {
    prevSkipByteSize = process.env["TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN"];
    delete process.env["TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN"];
    TelemetryUsageIngestTracker.reset();
  });

  afterEach(() => {
    if (prevSkipByteSize === undefined) {
      delete process.env["TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN"];
    } else {
      process.env["TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN"] = prevSkipByteSize;
    }
    TelemetryUsageIngestTracker.reset();
    jest.restoreAllMocks();
  });

  test("TRACKER_EXCLUDED_METRIC_NAMES stays in lockstep with TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES", () => {
    expect(Array.from(TRACKER_EXCLUDED_METRIC_NAMES).sort()).toEqual(
      [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES].sort(),
    );
  });

  test("records daily row counts and estimated bytes in Redis and serves groupTelemetryUsageByService with 0 ClickHouse scans", async () => {
    const store: FakeRedisStore = {
      strings: new Map([
        [
          TELEMETRY_USAGE_TRACKER_STARTED_AT_KEY,
          String(new Date("2026-10-20T00:00:00.000Z").getTime()),
        ],
      ]),
      hashes: new Map(),
      ttls: new Map(),
    };
    installFakeRedis(store);

    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.Log,
      timestampColumn: "time",
      rows: [
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 10:15:00",
          body: "hello world log body",
          attributes: { env: "prod" },
        },
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 11:00:00",
          body: "second log line",
        },
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: HOST_ID,
          primaryEntityType: ServiceType.Host,
          time: "2026-10-22 12:00:00",
          body: "host syslog line",
        },
      ],
    });

    await TelemetryUsageIngestTracker.flush();

    const hashKey: string = TelemetryUsageIngestTracker.buildHashKey({
      bucket: AnalyticsTableName.Log,
      projectId: PROJECT_ID.toString(),
      utcDay: "2026-10-22",
    });
    expect(store.ttls.get(hashKey)).toBe(TELEMETRY_USAGE_TRACKER_TTL_SECONDS);

    // groupTelemetryUsageByService must answer from Redis without touching ClickHouse!
    const logService: LogService = new LogService();
    const executeQuery: ReturnType<typeof jest.fn> = jest.fn(async () => {
      throw new Error("ClickHouse must not be queried when Redis tracker hits");
    });
    logService.executeQuery = executeQuery as never;

    const usage: Array<TelemetryUsageByServiceRow> =
      await logService.groupTelemetryUsageByService({
        projectId: PROJECT_ID,
        timestampColumnName: "time",
        startDate: START_OF_DAY,
        endDate: END_OF_DAY,
      });

    expect(executeQuery).not.toHaveBeenCalled();
    expect(usage).toHaveLength(2);
    const serviceRow: TelemetryUsageByServiceRow = usage.find(
      (r: TelemetryUsageByServiceRow) => {
        return r.primaryEntityId === SERVICE_ID;
      },
    )!;
    const hostRow: TelemetryUsageByServiceRow = usage.find(
      (r: TelemetryUsageByServiceRow) => {
        return r.primaryEntityId === HOST_ID;
      },
    )!;
    expect(serviceRow.rowCount).toBe(2);
    expect(serviceRow.primaryEntityType).toBe(ServiceType.OpenTelemetry);
    expect(serviceRow.estimatedBytes).toBeGreaterThanOrEqual(128);
    expect(hostRow.rowCount).toBe(1);
    expect(hostRow.primaryEntityType).toBe(ServiceType.Host);
  });

  test("excludes reserved billing metric names and partitions exceptions by exception.source", async () => {
    const store: FakeRedisStore = {
      strings: new Map([
        [
          TELEMETRY_USAGE_TRACKER_STARTED_AT_KEY,
          String(new Date("2026-10-20T00:00:00.000Z").getTime()),
        ],
      ]),
      hashes: new Map(),
      ttls: new Map(),
    };
    installFakeRedis(store);

    const excludedMetricName: string =
      TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES[0]!;

    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.Metric,
      timestampColumn: "time",
      rows: [
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 10:00:00",
          name: "http.server.requests",
          value: 42,
        },
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 10:00:00",
          name: excludedMetricName,
          value: 1,
        },
      ],
    });

    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.ExceptionInstance,
      timestampColumn: "time",
      rows: [
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 10:00:00",
          attributes: { [EXCEPTION_SOURCE_ATTRIBUTE]: ExceptionSource.Log },
        },
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 10:00:00",
          attributes: {},
        },
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 10:00:00",
          attributes: { [EXCEPTION_SOURCE_ATTRIBUTE]: ExceptionSource.Span },
        },
      ],
    });

    await TelemetryUsageIngestTracker.flush();

    const metricService: MetricService = new MetricService();
    metricService.executeQuery = jest.fn(async () => {
      throw new Error("should not query ClickHouse");
    }) as never;

    const metricUsage: Array<TelemetryUsageByServiceRow> =
      await metricService.groupTelemetryUsageByService({
        projectId: PROJECT_ID,
        timestampColumnName: "time",
        startDate: START_OF_DAY,
        endDate: END_OF_DAY,
        excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES],
      });
    expect(metricUsage).toHaveLength(1);
    expect(metricUsage[0]!.rowCount).toBe(1);

    const exceptionService: ExceptionInstanceService =
      new ExceptionInstanceService();
    exceptionService.executeQuery = jest.fn(async () => {
      throw new Error("should not query ClickHouse");
    }) as never;

    const logExceptions: Array<TelemetryUsageByServiceRow> =
      await exceptionService.groupTelemetryUsageByService({
        projectId: PROJECT_ID,
        timestampColumnName: "time",
        startDate: START_OF_DAY,
        endDate: END_OF_DAY,
        attributeFilter: getBilledExceptionsFilter(ProductType.Logs),
      });
    expect(logExceptions[0]!.rowCount).toBe(1);

    const spanExceptions: Array<TelemetryUsageByServiceRow> =
      await exceptionService.groupTelemetryUsageByService({
        projectId: PROJECT_ID,
        timestampColumnName: "time",
        startDate: START_OF_DAY,
        endDate: END_OF_DAY,
        attributeFilter: getBilledExceptionsFilter(ProductType.Traces),
      });
    expect(spanExceptions[0]!.rowCount).toBe(2);
  });

  test("falls back transparently to ClickHouse when tracker started mid-day (preventing undercount)", async () => {
    const store: FakeRedisStore = {
      strings: new Map([
        [
          TELEMETRY_USAGE_TRACKER_STARTED_AT_KEY,
          // Started at 14:00 UTC on the queried day -> day is incomplete!
          String(new Date("2026-10-22T14:00:00.000Z").getTime()),
        ],
      ]),
      hashes: new Map(),
      ttls: new Map(),
    };
    installFakeRedis(store);

    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.Log,
      timestampColumn: "time",
      rows: [
        {
          projectId: PROJECT_ID.toString(),
          primaryEntityId: SERVICE_ID,
          primaryEntityType: ServiceType.OpenTelemetry,
          time: "2026-10-22 15:00:00",
          body: "after deploy",
        },
      ],
    });
    await TelemetryUsageIngestTracker.flush();

    const logService: LogService = new LogService();
    let capturedSql: string | null = null;
    logService.executeQuery = (async (statement: Statement) => {
      capturedSql = statement.query;
      return {
        json: async () => {
          return {
            data: [
              {
                primaryEntityId: SERVICE_ID,
                primaryEntityType: ServiceType.OpenTelemetry,
                rowCount: "10",
                estimatedBytes: "10240",
              },
            ],
          };
        },
      };
    }) as never;

    const usage: Array<TelemetryUsageByServiceRow> =
      await logService.groupTelemetryUsageByService({
        projectId: PROJECT_ID,
        timestampColumnName: "time",
        startDate: START_OF_DAY,
        endDate: END_OF_DAY,
      });

    expect(capturedSql).toContain("sum(byteSize(*))");
    expect(usage[0]!.rowCount).toBe(10);
  });

  test("TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN=true omits sum(byteSize(*)) on ClickHouse fallback", async () => {
    process.env["TELEMETRY_USAGE_SKIP_BYTESIZE_SCAN"] = "true";
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    const logService: LogService = new LogService();
    let capturedSql: string | null = null;
    logService.executeQuery = (async (statement: Statement) => {
      capturedSql = statement.query;
      return {
        json: async () => {
          return { data: [] };
        },
      };
    }) as never;

    await logService.groupTelemetryUsageByService({
      projectId: PROJECT_ID,
      timestampColumnName: "time",
      startDate: START_OF_DAY,
      endDate: END_OF_DAY,
    });

    expect(capturedSql).toContain("0 AS estimatedBytes");
    expect(capturedSql).not.toContain("byteSize(*)");
  });
});
