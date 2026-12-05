import {
  ClickhouseAppInstance,
  ClickhouseIngestInstance,
  ClickhouseMigrationInstance,
} from "../../../../Server/Infrastructure/ClickhouseDatabase";
import * as ClickhousePartitionFootprint from "../../../../Server/Utils/AnalyticsDatabase/ClickhousePartitionFootprint";
import {
  CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT_MS,
  ClickhouseDiskOutlook,
  addClickhouseDiskOutlooks,
  forgetClickhouseDiskPartitions,
  getClickhouseDiskForecast,
  readClickhouseDiskOutlooks,
} from "../../../../Server/Utils/InstanceHealth/ClickhouseDiskForecasts";
import * as InstanceCapacitySamples from "../../../../Server/Utils/InstanceHealth/InstanceCapacitySamples";
import logger from "../../../../Server/Utils/Logger";
import { ClickhousePartitionFootprint as Partition } from "../../../../Types/AnalyticsDatabase/ClickhouseRetention";
import { InstanceCapacityCheck } from "../../../../Types/InstanceCapacity/InstanceCapacity";
import {
  InstanceCapacityForecast,
  InstanceCapacityForecastBasis,
  InstanceCapacityTrendPoint,
} from "../../../../Types/InstanceCapacity/InstanceCapacityForecast";
import { JSONArray, JSONObject } from "../../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHEN EACH OF CLICKHOUSE'S DISKS FILLS (#12799): from its partitions where
 * they tell enough, from its hourly samples where they do not, and never
 * an error - a disk whose forecast cannot be read has none.
 */

const GB: number = 1000 * 1000 * 1000;
const HOUR: number = 60 * 60 * 1000;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const TODAY: number = Date.parse("2026-12-04T00:00:00.000Z");

// A table's days on a disk, `bytes` each, kept `keptDays`: today's half of one.
const partitionsOf: (data: {
  host: string;
  oldestAge: number;
  bytes: number;
  keptDays: number;
}) => Array<Partition> = (data: {
  host: string;
  oldestAge: number;
  bytes: number;
  keptDays: number;
}): Array<Partition> => {
  const partitions: Array<Partition> = [];

  for (let age: number = data.oldestAge; age >= 0; age--) {
    const day: number = TODAY - age * DAY;

    partitions.push({
      host: data.host,
      disk: "default",
      table: "LogItemV3Local",
      partitionId: new Date(day).toISOString().slice(0, 10).replace(/-/g, ""),
      parts: 2,
      bytes: age === 0 ? data.bytes / 2 : data.bytes,
      bytesWithoutTtl: 0,
      ttlMax: new Date(day + DAY + data.keptDays * DAY).toISOString(),
    });
  }

  return partitions;
};

// A disk's hourly samples, as its trend reads them, growing `perDay`.
const trendOf: (data: {
  now: number;
  perDay: number;
  total: number;
}) => Array<InstanceCapacityTrendPoint> = (data: {
  now: number;
  perDay: number;
  total: number;
}): Array<InstanceCapacityTrendPoint> => {
  const points: Array<InstanceCapacityTrendPoint> = [];

  for (let ago: number = 10 * DAY; ago >= 0; ago -= 6 * HOUR) {
    points.push({
      time: NOW.getTime() - ago,
      value: data.now - (ago / DAY) * data.perDay,
      limit: data.total,
    });
  }

  return points;
};

const diskKey: (host: string) => string = (host: string): string => {
  return InstanceCapacitySamples.getInstanceCapacitySeriesKey(
    InstanceCapacityCheck.ClickhouseDisk,
    `${host} default`,
  );
};

let readFootprint: SpyInstance<
  typeof ClickhousePartitionFootprint.readClickhousePartitionFootprint
>;
let readTrends: SpyInstance<
  typeof InstanceCapacitySamples.readInstanceCapacityTrendsOrNone
>;

beforeEach(() => {
  forgetClickhouseDiskPartitions();
  jest.spyOn(logger, "warn").mockImplementation((): void => {});
  jest
    .spyOn(ClickhouseAppInstance, "getDataSource")
    .mockReturnValue({} as never);
  // chi-0-0 has a week of 40 GB days; chi-0-1's parts were not read.
  readFootprint = jest
    .spyOn(ClickhousePartitionFootprint, "readClickhousePartitionFootprint")
    .mockResolvedValue({
      partitions: partitionsOf({
        host: "chi-0-0",
        oldestAge: 7,
        bytes: 40 * GB,
        keptDays: 30,
      }),
      everyReplica: true,
    });
  // chi-0-1 grew 10 GB a day, by its samples.
  readTrends = jest
    .spyOn(InstanceCapacitySamples, "readInstanceCapacityTrendsOrNone")
    .mockResolvedValue(
      new Map([
        [
          diskKey("chi-0-1"),
          trendOf({ now: 40 * GB, perDay: 10 * GB, total: 100 * GB }),
        ],
      ]),
    );
});

afterEach(() => {
  forgetClickhouseDiskPartitions();
  jest.restoreAllMocks();
});

const DISKS: Array<{
  host: string;
  diskName: string;
  usedInBytes: number;
  totalInBytes: number;
}> = [
  {
    host: "chi-0-0",
    diskName: "default",
    usedInBytes: 800 * GB,
    totalInBytes: 1000 * GB,
  },
  {
    host: "chi-0-1",
    diskName: "default",
    usedInBytes: 40 * GB,
    totalInBytes: 100 * GB,
  },
];

const outlooksAt: (now: Date) => Promise<Map<string, ClickhouseDiskOutlook>> = (
  now: Date,
): Promise<Map<string, ClickhouseDiskOutlook>> => {
  return readClickhouseDiskOutlooks({ disks: DISKS, now });
};

describe("a disk's forecast", () => {
  test("from its partitions: 40 GB a day with 200 GB free fills in about 5 days", async () => {
    const outlooks: Map<string, ClickhouseDiskOutlook> = await outlooksAt(NOW);
    const forecast: InstanceCapacityForecast =
      outlooks.get("chi-0-0 default")!.forecast;

    expect(forecast.state).toBe("days");
    expect(forecast.state === "days" && forecast.days).toBeCloseTo(5, 6);
    expect(forecast.basis).toBe(InstanceCapacityForecastBasis.Partitions);
    // The rate it fills at, on average, to full.
    expect(forecast.perDay! / GB).toBeCloseTo(40, 6);
    expect(Date.parse(forecast.fullAt!)).toBeCloseTo(
      NOW.getTime() + 5 * DAY,
      -3,
    );
    // Only the disks' own series are read.
    expect(readTrends).toHaveBeenCalledWith({
      now: NOW,
      checks: [InstanceCapacityCheck.ClickhouseDisk],
    });
  });

  test("from its samples where its partitions were not read: 10 GB a day at 40% of 100 GB is about 6 days", async () => {
    const outlook: ClickhouseDiskOutlook = (await outlooksAt(NOW)).get(
      "chi-0-1 default",
    )!;

    expect(outlook.forecast).toEqual({
      state: "days",
      days: 6,
      perDay: 10 * GB,
      basis: InstanceCapacityForecastBasis.Samples,
      fullAt: new Date(NOW.getTime() + 6 * DAY).toISOString(),
    });
    expect(outlook.trend).toHaveLength(41);
  });

  test("a disk its retention holds says where it settles", () => {
    expect(
      getClickhouseDiskForecast({
        disk: DISKS[0]!,
        growth: {
          forecast: { state: "not-growing" },
          bytesPerDay: 10 * GB,
          settlesAtInBytes: 165 * GB,
        },
        trend: [],
        now: NOW,
      }),
    ).toEqual({
      state: "not-growing",
      perDay: null,
      basis: InstanceCapacityForecastBasis.Partitions,
      settlesAt: 165 * GB,
    });
  });

  test("partitions that tell too little give way to the samples, and no samples to not enough history", () => {
    const tooLittle: {
      forecast: { state: "not-enough-history" };
      bytesPerDay: null;
      settlesAtInBytes: null;
    } = {
      forecast: { state: "not-enough-history" },
      bytesPerDay: null,
      settlesAtInBytes: null,
    };

    expect(
      getClickhouseDiskForecast({
        disk: DISKS[1]!,
        growth: tooLittle,
        trend: trendOf({ now: 40 * GB, perDay: 10 * GB, total: 100 * GB }),
        now: NOW,
      }),
    ).toMatchObject({ state: "days", days: 6, basis: "samples" });

    expect(
      getClickhouseDiskForecast({
        disk: DISKS[1]!,
        growth: null,
        trend: [],
        now: NOW,
      }),
    ).toEqual({ state: "not-enough-history", perDay: null, basis: null });
  });
});

describe("the partitions read", () => {
  test("once in ten minutes, however often the disks are forecast", async () => {
    await outlooksAt(NOW);
    await outlooksAt(new Date(NOW.getTime() + 9 * 60 * 1000));
    expect(readFootprint).toHaveBeenCalledTimes(1);

    await outlooksAt(new Date(NOW.getTime() + 11 * 60 * 1000));
    expect(readFootprint).toHaveBeenCalledTimes(2);
  });

  test("a failed read keeps the last for six hours, so a disk filling soon does not flap healthy", async () => {
    await outlooksAt(NOW);
    readFootprint.mockRejectedValue(new Error("Timeout error."));

    const later: Map<string, ClickhouseDiskOutlook> = await outlooksAt(
      new Date(NOW.getTime() + 5 * HOUR),
    );

    expect(later.get("chi-0-0 default")!.forecast.basis).toBe(
      InstanceCapacityForecastBasis.Partitions,
    );
    expect(logger.warn).toHaveBeenCalled();

    // Past six hours, the samples alone: chi-0-0 has none.
    const muchLater: Map<string, ClickhouseDiskOutlook> = await outlooksAt(
      new Date(NOW.getTime() + 7 * HOUR),
    );

    expect(muchLater.get("chi-0-0 default")!.forecast).toEqual({
      state: "not-enough-history",
      perDay: null,
      basis: null,
    });
  });

  test("a ClickHouse not connected forecasts from the samples, never throws", async () => {
    for (const instance of [
      ClickhouseAppInstance,
      ClickhouseMigrationInstance,
      ClickhouseIngestInstance,
    ]) {
      jest.spyOn(instance, "getDataSource").mockReturnValue(null);
    }

    const outlooks: Map<string, ClickhouseDiskOutlook> = await outlooksAt(NOW);

    expect(readFootprint).not.toHaveBeenCalled();
    expect(outlooks.get("chi-0-1 default")!.forecast.basis).toBe(
      InstanceCapacityForecastBasis.Samples,
    );
  });

  test("no disks, nothing read", async () => {
    expect(await readClickhouseDiskOutlooks({ disks: [], now: NOW })).toEqual(
      new Map(),
    );
    expect(readFootprint).not.toHaveBeenCalled();
    expect(readTrends).not.toHaveBeenCalled();
  });

  test("two looks at once share one read", async () => {
    await Promise.all([outlooksAt(NOW), outlooksAt(NOW)]);

    expect(readFootprint).toHaveBeenCalledTimes(1);
  });

  test("the doctor waits a few seconds at most: with no partitions read yet, the disks are said without when they fill, and the read carries on for the next look", async () => {
    // Inside the ten seconds `npm run doctor` gives its whole answer.
    expect(CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT_MS).toBeLessThan(10 * 1000);

    let answer: (
      read: ClickhousePartitionFootprint.ClickhousePartitionFootprintRead,
    ) => void = (): void => {};

    readFootprint.mockReturnValue(
      new Promise(
        (
          resolve: (
            read: ClickhousePartitionFootprint.ClickhousePartitionFootprintRead,
          ) => void,
        ) => {
          answer = resolve;
        },
      ),
    );

    // Not from the samples alone either: the partitions may tell otherwise.
    expect(
      await readClickhouseDiskOutlooks({ disks: DISKS, now: NOW, waitMs: 20 }),
    ).toEqual(new Map());
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "were not read within 20\u00A0ms; its disks are said without when they fill",
      ),
    );

    answer({
      partitions: partitionsOf({
        host: "chi-0-0",
        oldestAge: 7,
        bytes: 40 * GB,
        keptDays: 30,
      }),
      everyReplica: true,
    });
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 0);
    });

    const next: Map<string, ClickhouseDiskOutlook> =
      await readClickhouseDiskOutlooks({
        disks: DISKS,
        now: new Date(NOW.getTime() + 60 * 1000),
        waitMs: 20,
      });

    expect(readFootprint).toHaveBeenCalledTimes(1);
    expect(next.get("chi-0-0 default")!.forecast.basis).toBe(
      InstanceCapacityForecastBasis.Partitions,
    );
  });

  /*
   * OneUptime Health's record keeps the doctor's answer every five minutes
   * (#12786): a disk forecast to fill soon that lost its forecast for one
   * slow read would have its finding closed and opened again.
   */
  test("past the doctor's wait, the disks are forecast from the last partitions read, as through a failed read", async () => {
    await outlooksAt(NOW);

    let answer: (
      read: ClickhousePartitionFootprint.ClickhousePartitionFootprintRead,
    ) => void = (): void => {};

    readFootprint.mockReturnValue(
      new Promise(
        (
          resolve: (
            read: ClickhousePartitionFootprint.ClickhousePartitionFootprintRead,
          ) => void,
        ) => {
          answer = resolve;
        },
      ),
    );

    const slow: Map<string, ClickhouseDiskOutlook> =
      await readClickhouseDiskOutlooks({
        disks: DISKS,
        now: new Date(NOW.getTime() + 11 * 60 * 1000),
        waitMs: 20,
      });

    expect(slow.get("chi-0-0 default")!.forecast).toMatchObject({
      state: "days",
      basis: InstanceCapacityForecastBasis.Partitions,
    });
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining(
        "were not read within 20\u00A0ms; its disks are forecast from the last ones read",
      ),
    );

    // A look while that read is under way waits for it, rather than start another.
    const meanwhile: Map<string, ClickhouseDiskOutlook> =
      await readClickhouseDiskOutlooks({
        disks: DISKS,
        now: new Date(NOW.getTime() + 12 * 60 * 1000),
        waitMs: 20,
      });

    expect(meanwhile.get("chi-0-0 default")!.forecast.basis).toBe(
      InstanceCapacityForecastBasis.Partitions,
    );
    expect(readFootprint).toHaveBeenCalledTimes(2);

    answer({
      partitions: partitionsOf({
        host: "chi-0-0",
        oldestAge: 7,
        bytes: 40 * GB,
        keptDays: 30,
      }),
      everyReplica: true,
    });
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 0);
    });

    // Its answer is kept, so the next look reads nothing.
    await outlooksAt(new Date(NOW.getTime() + 13 * 60 * 1000));

    expect(readFootprint).toHaveBeenCalledTimes(2);
  });
});

describe("the ClickHouse page's disks", () => {
  test("each disk it can read is given its forecast and its trend in place", async () => {
    const nodes: JSONArray = [
      {
        host: "chi-0-0",
        diskName: "default",
        totalInBytes: 1000 * GB,
        freeInBytes: 200 * GB,
      },
      {
        host: "chi-0-1",
        diskName: "default",
        totalInBytes: 100 * GB,
        freeInBytes: 60 * GB,
      },
      // A disk with no size is left as it is.
      { host: "chi-1-0", diskName: "default", totalInBytes: 0, freeInBytes: 0 },
    ];

    await addClickhouseDiskOutlooks(nodes, NOW);

    const [first, second, third]: Array<JSONObject> =
      nodes as Array<JSONObject>;

    expect((first!["forecast"] as JSONObject)["basis"]).toBe("partitions");
    expect(first!["trend"]).toEqual([]);
    expect((second!["forecast"] as JSONObject)["days"]).toBe(6);
    expect(second!["trend"] as JSONArray).toHaveLength(41);
    expect(third!["forecast"]).toBeUndefined();
    expect(third!["trend"]).toBeUndefined();
  });
});
