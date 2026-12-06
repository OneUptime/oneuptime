import InstanceCapacitySample from "../../../../Models/DatabaseModels/InstanceCapacitySample";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import InstanceCapacitySampleService from "../../../../Server/Services/InstanceCapacitySampleService";
import {
  deleteOldInstanceCapacitySamples,
  getInstanceCapacitySampleReadings,
  getInstanceCapacitySeriesKey,
  readInstanceCapacityTrends,
  readInstanceCapacityTrendsOrNone,
  recordInstanceCapacitySamples,
  withInstanceCapacityOutlook,
} from "../../../../Server/Utils/InstanceHealth/InstanceCapacitySamples";
import logger from "../../../../Server/Utils/Logger";
import { PostgresVolumeSource } from "../../../../Types/InstallationHealth/PostgresDisk";
import InstanceCapacityUtil, {
  InstanceCapacityCheck,
  InstanceCapacityFacts,
  InstanceCapacityResult,
  InstanceCapacitySetting,
  InstanceCapacityState,
  InstanceCapacityValkey,
  QUEUE_BACKLOG_NEAR_LIMIT_MS,
} from "../../../../Types/InstanceCapacity/InstanceCapacity";
import {
  INSTANCE_CAPACITY_TREND_POINT_MS,
  InstanceCapacityForecast,
  InstanceCapacityForecastBasis,
  InstanceCapacityTrendPoint,
} from "../../../../Types/InstanceCapacity/InstanceCapacityForecast";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";
import { FindOperator } from "typeorm";

/*
 * HOW CLOSE THIS SERVER WAS TO EACH OF ITS LIMITS, AN HOUR AT A TIME
 * (#12799): a sample of each limit an hour, deleted after 400 days, and
 * read back as each limit's last 30 days.
 */

const GB: number = 1000 * 1000 * 1000;
const HOUR: number = 60 * 60 * 1000;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const FACTS: InstanceCapacityFacts = {
  valkey: [
    { instance: InstanceCapacityValkey.Valkey, usedBytes: 300, maxBytes: 1000 },
    // No maxmemory: a trend, against no limit.
    {
      instance: InstanceCapacityValkey.QueueValkey,
      usedBytes: 50,
      maxBytes: 0,
    },
  ],
  queues: [
    { queue: "Telemetry", oldestWaitingMs: 2000 },
    // Not read: no sample, so its trend has a gap rather than a zero.
    { queue: "Workflow", oldestWaitingMs: null },
  ],
  postgres: { inUse: 41, max: 100 },
  // PostgreSQL's volume, where the install tells its size (#12766).
  postgresDisk: {
    totalBytes: 50 * GB,
    usedBytes: 20 * GB,
    source: PostgresVolumeSource.Chart,
  },
  clickhouseDisks: [
    {
      host: "chi-0-0",
      diskName: "default",
      usedBytes: 120 * GB,
      totalBytes: 100 * GB,
    },
  ],
  probes: [
    { probeId: "p1", probeName: "EU", monitors: 500, late: 3 },
    { probeId: "p2", probeName: "US", monitors: 0, late: 0 },
  ],
  hasGlobalProbes: true,
  isTelemetryWriterShedding: false,
  valkeyRefusePercent: 85,
};

// What a compiled filter binds: the dates its Raw compares with.
function boundValues(operator: unknown): Array<unknown> {
  expect(operator).toBeInstanceOf(FindOperator);

  return Object.values(
    (
      operator as unknown as {
        _objectLiteralParameters: Record<string, unknown>;
      }
    )._objectLiteralParameters,
  );
}

beforeEach(() => {
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest.spyOn(logger, "error").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what a sample keeps of each limit", () => {
  test("each limit it read, against where its limit is", () => {
    expect(getInstanceCapacitySampleReadings(FACTS)).toEqual([
      {
        check: InstanceCapacityCheck.ValkeyMemory,
        scope: "valkey",
        value: 300,
        limit: 1000,
      },
      {
        check: InstanceCapacityCheck.ValkeyMemory,
        scope: "queue-valkey",
        value: 50,
        limit: null,
      },
      {
        check: InstanceCapacityCheck.QueueBacklog,
        scope: "Telemetry",
        value: 2000,
        limit: QUEUE_BACKLOG_NEAR_LIMIT_MS,
      },
      {
        check: InstanceCapacityCheck.PostgresConnections,
        scope: "postgres",
        value: 41,
        limit: 100,
      },
      {
        check: InstanceCapacityCheck.PostgresDisk,
        scope: "postgres-volume",
        value: 20 * GB,
        limit: 50 * GB,
      },
      // Never more than the disk holds.
      {
        check: InstanceCapacityCheck.ClickhouseDisk,
        scope: "chi-0-0 default",
        value: 100 * GB,
        limit: 100 * GB,
      },
      {
        check: InstanceCapacityCheck.ProbeBacklog,
        scope: "p1",
        value: 3,
        limit: 50,
      },
    ]);
  });

  test("nothing read, nothing kept", () => {
    expect(
      getInstanceCapacitySampleReadings({
        ...FACTS,
        valkey: [
          {
            instance: InstanceCapacityValkey.Valkey,
            usedBytes: null,
            maxBytes: null,
          },
        ],
        queues: [],
        postgres: null,
        // A size the install does not tell: nothing to keep (#12766).
        postgresDisk: { totalBytes: null, usedBytes: null },
        clickhouseDisks: null,
        probes: null,
      }),
    ).toEqual([]);
  });
});

describe("keeping a sample an hour", () => {
  let findBy: SpyInstance<typeof InstanceCapacitySampleService.findBy>;
  let createMany: SpyInstance<typeof InstanceCapacitySampleService.createMany>;
  let deleteBy: SpyInstance<typeof InstanceCapacitySampleService.deleteBy>;

  beforeEach(() => {
    findBy = jest
      .spyOn(InstanceCapacitySampleService, "findBy")
      .mockResolvedValue([]);
    createMany = jest
      .spyOn(InstanceCapacitySampleService, "createMany")
      .mockResolvedValue([]);
    deleteBy = jest
      .spyOn(InstanceCapacitySampleService, "deleteBy")
      .mockResolvedValue(0);
  });

  test("a series sampled within the hour is not sampled again", async () => {
    const recent: InstanceCapacitySample = new InstanceCapacitySample();

    recent.check = InstanceCapacityCheck.ValkeyMemory;
    recent.scope = "valkey";
    findBy.mockResolvedValue([recent]);

    expect(
      await recordInstanceCapacitySamples({ facts: FACTS, now: NOW }),
    ).toBe(6);

    // The samples of the last 55 minutes.
    const findQuery: Record<string, unknown> = findBy.mock.calls[0]![0]
      .query as Record<string, unknown>;

    expect(boundValues(findQuery["sampledAt"])).toEqual([
      new Date(NOW.getTime() - 55 * 60 * 1000),
    ]);

    const items: Array<InstanceCapacitySample> =
      createMany.mock.calls[0]![0].items;

    expect(
      items.map((item: InstanceCapacitySample) => {
        return [item.check, item.scope, item.value, item.limit, item.sampledAt];
      }),
    ).toEqual([
      [InstanceCapacityCheck.ValkeyMemory, "queue-valkey", 50, undefined, NOW],
      [
        InstanceCapacityCheck.QueueBacklog,
        "Telemetry",
        2000,
        QUEUE_BACKLOG_NEAR_LIMIT_MS,
        NOW,
      ],
      [InstanceCapacityCheck.PostgresConnections, "postgres", 41, 100, NOW],
      [
        InstanceCapacityCheck.PostgresDisk,
        "postgres-volume",
        20 * GB,
        50 * GB,
        NOW,
      ],
      [
        InstanceCapacityCheck.ClickhouseDisk,
        "chi-0-0 default",
        100 * GB,
        100 * GB,
        NOW,
      ],
      [InstanceCapacityCheck.ProbeBacklog, "p1", 3, 50, NOW],
    ]);
    expect(createMany.mock.calls[0]![0].props).toEqual({ isRoot: true });
    // And the samples past 400 days are deleted as it goes.
    expect(deleteBy).toHaveBeenCalledTimes(1);
  });

  test("every series sampled within the hour: nothing written, nothing deleted", async () => {
    findBy.mockResolvedValue(
      getInstanceCapacitySampleReadings(FACTS).map(
        (reading: { check: string; scope: string }) => {
          const sample: InstanceCapacitySample = new InstanceCapacitySample();

          sample.check = reading.check;
          sample.scope = reading.scope;
          return sample;
        },
      ),
    );

    expect(
      await recordInstanceCapacitySamples({ facts: FACTS, now: NOW }),
    ).toBe(0);
    expect(createMany).not.toHaveBeenCalled();
    expect(deleteBy).not.toHaveBeenCalled();
  });

  test("samples older than 400 days are deleted, a thousand at a time", async () => {
    deleteBy
      .mockResolvedValueOnce(1000)
      .mockResolvedValueOnce(1000)
      .mockResolvedValueOnce(20);

    expect(await deleteOldInstanceCapacitySamples(NOW)).toBe(2020);
    expect(deleteBy).toHaveBeenCalledTimes(3);

    const call: { query: Record<string, unknown>; limit?: unknown } = deleteBy
      .mock.calls[0]![0] as unknown as {
      query: Record<string, unknown>;
      limit?: unknown;
    };

    expect(boundValues(call.query["sampledAt"])).toEqual([
      new Date(NOW.getTime() - 400 * DAY),
    ]);
    expect(call.limit).toBe(1000);
  });

  test("ten batches a run at most", async () => {
    deleteBy.mockResolvedValue(1000);

    expect(await deleteOldInstanceCapacitySamples(NOW)).toBe(10000);
    expect(deleteBy).toHaveBeenCalledTimes(10);
  });
});

describe("each limit's last 30 days", () => {
  type Query = (sql: string, parameters: Array<unknown>) => Promise<unknown>;

  const useRows: (rows: unknown) => Mock<Query> = (
    rows: unknown,
  ): Mock<Query> => {
    const query: Mock<Query> = jest.fn<Query>(async () => {
      return rows;
    });

    jest
      .spyOn(PostgresAppInstance, "getDataSource")
      .mockReturnValue({ isInitialized: true, query } as never);

    return query;
  };

  test("the last sample of each six hours of each series, oldest first", async () => {
    const query: Mock<Query> = useRows([
      {
        check: "clickhouse-disk",
        scope: "chi-0-0 default",
        value: "45000000000",
        limit: "100000000000",
        sampledAt: "2026-12-04T11:00:00.000Z",
      },
      {
        check: "clickhouse-disk",
        scope: "chi-0-0 default",
        value: "40000000000",
        limit: "100000000000",
        sampledAt: "2026-12-04T05:00:00.000Z",
      },
      {
        check: "valkey-memory",
        scope: "queue-valkey",
        value: 50,
        limit: null,
        sampledAt: new Date("2026-12-04T11:00:00.000Z"),
      },
      // A row it cannot read is left out.
      { check: "valkey-memory", scope: "valkey", value: "x", sampledAt: "?" },
    ]);

    const trends: Map<
      string,
      Array<InstanceCapacityTrendPoint>
    > = await readInstanceCapacityTrends({
      now: NOW,
      checks: [
        InstanceCapacityCheck.ClickhouseDisk,
        InstanceCapacityCheck.ValkeyMemory,
      ],
    });

    expect(
      trends.get(
        getInstanceCapacitySeriesKey("clickhouse-disk", "chi-0-0 default"),
      ),
    ).toEqual([
      {
        time: Date.parse("2026-12-04T05:00:00.000Z"),
        value: 40 * GB,
        limit: 100 * GB,
      },
      {
        time: Date.parse("2026-12-04T11:00:00.000Z"),
        value: 45 * GB,
        limit: 100 * GB,
      },
    ]);
    expect(
      trends.get(getInstanceCapacitySeriesKey("valkey-memory", "queue-valkey")),
    ).toEqual([
      { time: Date.parse("2026-12-04T11:00:00.000Z"), value: 50, limit: null },
    ]);
    expect(
      trends.has(getInstanceCapacitySeriesKey("valkey-memory", "valkey")),
    ).toBe(false);

    const [sql, parameters] = query.mock.calls[0]!;

    expect(sql).toContain('SELECT DISTINCT ON ("check", "scope"');
    expect(sql).toContain('"deletedAt" IS NULL');
    expect(parameters).toEqual([
      new Date(NOW.getTime() - 30 * DAY),
      NOW,
      INSTANCE_CAPACITY_TREND_POINT_MS,
      ["clickhouse-disk", "valkey-memory"],
    ]);
  });

  test("every check's series when none is named", async () => {
    const query: Mock<Query> = useRows([]);

    await readInstanceCapacityTrends({ now: NOW });

    expect(query.mock.calls[0]![1][3]).toBeNull();
  });

  test("no trends while PostgreSQL is not connected, or when the read fails", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);
    expect(await readInstanceCapacityTrends({ now: NOW })).toEqual(new Map());

    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      isInitialized: true,
      query: jest.fn(async () => {
        throw new Error('relation "InstanceCapacitySample" does not exist');
      }),
    } as never);
    expect(await readInstanceCapacityTrendsOrNone({ now: NOW })).toEqual(
      new Map(),
    );
    expect(logger.warn).toHaveBeenCalled();
  });
});

describe("a result with its trend and when it runs out", () => {
  // PostgreSQL's connections, 2 more a day over ten days, to 41 of 100.
  const trend: Array<InstanceCapacityTrendPoint> = [];

  for (let ago: number = 10 * DAY; ago >= 0; ago -= 6 * HOUR) {
    trend.push({
      time: NOW.getTime() - ago,
      value: 41 - (ago / DAY) * 2,
      limit: 100,
    });
  }

  const trends: Map<string, Array<InstanceCapacityTrendPoint>> = new Map([
    [getInstanceCapacitySeriesKey("postgres-connections", "postgres"), trend],
  ]);

  test("forecast from its samples: 59 connections left at 2 a day is about 29 days", () => {
    const result: InstanceCapacityResult = withInstanceCapacityOutlook({
      result: InstanceCapacityUtil.evaluatePostgres({
        reading: { inUse: 41, max: 100 },
        wasNearLimit: false,
      }),
      trends,
      now: NOW,
    });

    expect(result.trend).toBe(trend);
    expect(result.forecast).toMatchObject({
      state: "days",
      days: 29.5,
      perDay: 2,
      basis: InstanceCapacityForecastBasis.Samples,
    });
  });

  test("a disk keeps the forecast it was judged by", () => {
    const forecast: InstanceCapacityForecast = {
      state: "days",
      days: 5,
      perDay: 40 * GB,
      basis: InstanceCapacityForecastBasis.Partitions,
    };
    const disk: InstanceCapacityResult =
      InstanceCapacityUtil.evaluateClickhouseDisk({
        readings: [
          {
            host: "chi-0-0",
            diskName: "default",
            usedBytes: 800 * GB,
            totalBytes: 1000 * GB,
            forecast,
          },
        ],
        wasNearLimit: false,
      });

    expect(
      withInstanceCapacityOutlook({ result: disk, trends, now: NOW }),
    ).toEqual({
      ...disk,
      forecast,
      trend: [],
    });
  });

  test("a limit there is none of has a trend and no forecast; a result naming nothing is as it was", () => {
    const valkey: InstanceCapacityResult = withInstanceCapacityOutlook({
      result: InstanceCapacityUtil.evaluateValkey({
        readings: [
          {
            instance: InstanceCapacityValkey.QueueValkey,
            usedBytes: 50,
            maxBytes: 0,
          },
        ],
        refusePercent: 85,
        wasNearLimit: false,
      }),
      trends,
      now: NOW,
    });

    expect(valkey.trend).toEqual([]);
    expect(valkey.forecast).toBeUndefined();

    const unknown: InstanceCapacityResult = {
      check: InstanceCapacityCheck.PostgresConnections,
      state: InstanceCapacityState.Unknown,
      setting: InstanceCapacitySetting.PgBouncer,
    };

    expect(
      withInstanceCapacityOutlook({ result: unknown, trends, now: NOW }),
    ).toBe(unknown);
  });
});
