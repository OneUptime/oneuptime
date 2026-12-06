import { describe, expect, test } from "@jest/globals";
import {
  ClickhouseDiskGrowth,
  getClickhouseDiskGrowth,
  getClickhouseDiskGrowths,
  getClickhouseDiskKey,
} from "../../../../Server/Utils/AnalyticsDatabase/ClickhouseGrowth";
import { ClickhousePartitionFootprint } from "../../../../Types/AnalyticsDatabase/ClickhouseRetention";
import { FastestRun, fastestRun } from "../../../Helpers/FastestRun";

/*
 * WHEN EACH OF CLICKHOUSE'S DISKS FILLS, AT WHAT A DAY OF TELEMETRY TAKES
 * AND HOW LONG IT STAYS (#12799, #12783).
 *
 * The partitions are made here as ClickHouse's system.parts would show
 * them: one a table a day, with the bytes it holds on the disk and the
 * latest expiry of its rows.
 */

const GB: number = 1000 * 1000 * 1000;
const DAY: number = 24 * 60 * 60 * 1000;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const TODAY: number = Date.parse("2026-12-04T00:00:00.000Z");

// The partition id of the day `age` days before today: "20261204" for 0.
function dayId(age: number): string {
  return new Date(TODAY - age * DAY)
    .toISOString()
    .slice(0, 10)
    .replace(/-/g, "");
}

// One day of a table on the disk, whose rows are kept `keptDays` past their day.
function day(data: {
  table?: string | undefined;
  age: number;
  bytes: number;
  keptDays: number | null;
  host?: string | undefined;
  disk?: string | undefined;
}): ClickhousePartitionFootprint {
  const dayEnd: number = TODAY - data.age * DAY + DAY;

  return {
    host: data.host ?? "chi-0-0",
    disk: data.disk ?? "default",
    table: data.table ?? "LogItemV3Local",
    partitionId: dayId(data.age),
    parts: 3,
    bytes: data.bytes,
    bytesWithoutTtl: data.keptDays === null ? data.bytes : 0,
    ttlMax:
      data.keptDays === null
        ? null
        : new Date(dayEnd + data.keptDays * DAY).toISOString(),
  };
}

// A table's days from `fromAge` down to today, each `bytes` (today's half of it).
function days(data: {
  table?: string | undefined;
  oldestAge: number;
  bytes: number | ((age: number) => number);
  keptDays: number | null;
}): Array<ClickhousePartitionFootprint> {
  const partitions: Array<ClickhousePartitionFootprint> = [];

  for (let age: number = data.oldestAge; age >= 0; age--) {
    const bytes: number =
      typeof data.bytes === "number" ? data.bytes : data.bytes(age);

    partitions.push(
      day({
        table: data.table,
        age: age,
        bytes: age === 0 ? bytes / 2 : bytes,
        keptDays: data.keptDays,
      }),
    );
  }

  return partitions;
}

function growthOf(data: {
  used: number;
  total: number;
  partitions: Array<ClickhousePartitionFootprint>;
}): ClickhouseDiskGrowth {
  return getClickhouseDiskGrowth({
    usedInBytes: data.used,
    totalInBytes: data.total,
    partitions: data.partitions,
    now: NOW,
  });
}

function daysOf(growth: ClickhouseDiskGrowth): number | null {
  return growth.forecast.state === "days" ? growth.forecast.days : null;
}

describe("a disk that fills", () => {
  test("seven days of partitions growing 40 GB a day, with 200 GB free, fill in about 5 days", () => {
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 800 * GB,
      total: 1000 * GB,
      partitions: days({ oldestAge: 7, bytes: 40 * GB, keptDays: 30 }),
    });

    expect(growth.bytesPerDay).toBe(40 * GB);
    expect(daysOf(growth)).toBeCloseTo(5, 6);
  });

  test("10 GB a day on a 100 GB disk at 40% fills in about 6 days", () => {
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 40 * GB,
      total: 100 * GB,
      partitions: days({ oldestAge: 3, bytes: 10 * GB, keptDays: 15 }),
    });

    expect(daysOf(growth)).toBeCloseTo(6, 6);
  });

  test("a disk already full says so", () => {
    expect(
      growthOf({
        used: 100 * GB,
        total: 100 * GB,
        partitions: days({ oldestAge: 7, bytes: 10 * GB, keptDays: 15 }),
      }).forecast,
    ).toEqual({ state: "full" });
  });

  test("a table that keeps its rows for good keeps growing the disk", () => {
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 300 * GB,
      total: 500 * GB,
      partitions: days({ oldestAge: 20, bytes: 10 * GB, keptDays: null }),
    });

    expect(daysOf(growth)).toBeCloseTo(20, 6);
    expect(growth.settlesAtInBytes).toBeNull();
  });

  test("a table whose retention is not applied is read as keeping everything (#12779)", () => {
    // Kept 15 days, but its days up to 25 days old are all still there.
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 255 * GB,
      total: 300 * GB,
      partitions: days({ oldestAge: 25, bytes: 10 * GB, keptDays: 15 }),
    });

    expect(daysOf(growth)).toBeCloseTo(4.5, 6);
  });
});

describe("a disk that does not fill", () => {
  test("a disk where its retention holds it reads as not growing, and settles where it is", () => {
    // Kept 15 days: the days of the last 16 are on the disk, 10 GB each.
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 160 * GB,
      total: 500 * GB,
      partitions: days({ oldestAge: 15, bytes: 10 * GB, keptDays: 15 }),
    });

    expect(growth.forecast).toEqual({ state: "not-growing" });
    // Today's half day takes a whole one by tomorrow.
    expect(growth.settlesAtInBytes! / GB).toBeCloseTo(165, 6);
  });

  test("mixed retentions read as flat once their days are all there", () => {
    /*
     * Most projects keep telemetry 15 days and one keeps it 90: a day
     * shrinks to a tenth after 15 days, as the TTL deletes the rest.
     */
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 400 * GB,
      total: 500 * GB,
      partitions: days({
        oldestAge: 90,
        bytes: (age: number): number => {
          return age <= 15 ? 10 * GB : GB;
        },
        keptDays: 90,
      }),
    });

    expect(growth.forecast).toEqual({ state: "not-growing" });
  });

  test("a new disk filling up to what its retention keeps is not said to fill", () => {
    /*
     * Eight days in, at 10 GB a day, kept 15 days: it settles at about
     * 160 GB of its 210 GB. A straight line through its use would say it
     * fills in 12 days.
     */
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 85 * GB,
      total: 210 * GB,
      partitions: days({ oldestAge: 8, bytes: 10 * GB, keptDays: 15 }),
    });

    expect(growth.forecast).toEqual({ state: "not-growing" });
    expect(growth.settlesAtInBytes! / GB).toBeGreaterThan(150);
    expect(growth.settlesAtInBytes! / GB).toBeLessThan(170);
  });

  test("tables partitioned by the day their rows expire, or by month, are steady", () => {
    const expiryDays: Array<ClickhousePartitionFootprint> = [];

    // RumSessionChunk: a partition a day its rows expire, today and ahead.
    for (let age: number = -15; age <= 7; age++) {
      expiryDays.push({
        ...day({
          table: "RumSessionChunkLocal",
          age,
          bytes: 50 * GB,
          keptDays: 0,
        }),
        ttlMax: new Date(TODAY - age * DAY + DAY - 60 * 1000).toISOString(),
      });
    }

    const monthly: ClickhousePartitionFootprint = {
      ...day({
        table: "SpanMetricRollupLocal",
        age: 0,
        bytes: 90 * GB,
        keptDays: 400,
      }),
      partitionId: "202612",
    };

    expect(
      growthOf({
        used: 400 * GB,
        total: 500 * GB,
        partitions: [...expiryDays, monthly],
      }).forecast,
    ).toEqual({ state: "not-enough-history" });

    // Beside a table partitioned by its rows' day, only that table counts.
    const growth: ClickhouseDiskGrowth = growthOf({
      used: 400 * GB,
      total: 500 * GB,
      partitions: [
        ...expiryDays,
        monthly,
        ...days({ oldestAge: 7, bytes: 10 * GB, keptDays: 30 }),
      ],
    });

    expect(growth.bytesPerDay).toBe(10 * GB);
    expect(daysOf(growth)).toBeCloseTo(10, 6);
  });
});

describe("too little to say", () => {
  test("a new install, two days in, has not enough history, not a number", () => {
    expect(
      growthOf({
        used: 20 * GB,
        total: 100 * GB,
        partitions: days({ oldestAge: 2, bytes: 10 * GB, keptDays: 15 }),
      }),
    ).toEqual({
      forecast: { state: "not-enough-history" },
      bytesPerDay: null,
      settlesAtInBytes: null,
    });
  });

  test("a disk with no partitions read, or no size, has not enough history", () => {
    for (const total of [0, Number.NaN]) {
      expect(
        growthOf({
          used: 20 * GB,
          total,
          partitions: days({ oldestAge: 7, bytes: GB, keptDays: 15 }),
        }).forecast,
      ).toEqual({ state: "not-enough-history" });
    }

    expect(
      growthOf({ used: 20 * GB, total: 100 * GB, partitions: [] }).forecast,
    ).toEqual({ state: "not-enough-history" });
  });
});

describe("each disk on its own", () => {
  test("a disk's own partitions, by its node and its name", () => {
    const onDisk: (
      host: string,
      disk: string,
      bytes: number,
    ) => Array<ClickhousePartitionFootprint> = (
      host: string,
      disk: string,
      bytes: number,
    ): Array<ClickhousePartitionFootprint> => {
      return days({ oldestAge: 7, bytes, keptDays: 30 }).map(
        (partition: ClickhousePartitionFootprint) => {
          return { ...partition, host, disk };
        },
      );
    };

    const growths: Map<string, ClickhouseDiskGrowth> = getClickhouseDiskGrowths(
      {
        disks: [
          {
            host: "chi-0-0",
            diskName: "default",
            usedInBytes: 50 * GB,
            totalInBytes: 100 * GB,
          },
          {
            host: "chi-0-1",
            diskName: "default",
            usedInBytes: 50 * GB,
            totalInBytes: 100 * GB,
          },
          {
            host: "chi-1-0",
            diskName: "default",
            usedInBytes: 50 * GB,
            totalInBytes: 100 * GB,
          },
        ],
        partitions: [
          ...onDisk("chi-0-0", "default", 10 * GB),
          ...onDisk("chi-0-1", "default", 25 * GB),
        ],
        now: NOW,
      },
    );

    expect(
      daysOf(growths.get(getClickhouseDiskKey("chi-0-0", "default"))!),
    ).toBeCloseTo(5, 6);
    expect(
      daysOf(growths.get(getClickhouseDiskKey("chi-0-1", "default"))!),
    ).toBeCloseTo(2, 6);
    // A node whose parts were not read.
    expect(
      growths.get(getClickhouseDiskKey("chi-1-0", "default"))!.forecast,
    ).toEqual({
      state: "not-enough-history",
    });
  });

  test("ten thousand partitions are forecast well within a second", () => {
    const partitions: Array<ClickhousePartitionFootprint> = [];

    for (let table: number = 0; table < 100; table++) {
      partitions.push(
        ...days({
          table: `Table${table}Local`,
          oldestAge: 99,
          bytes: (age: number): number => {
            return age <= 30 ? GB : GB / 10;
          },
          keptDays: table % 2 === 0 ? 30 : 90,
        }),
      );
    }

    expect(partitions).toHaveLength(10000);

    const forecast: () => ClickhouseDiskGrowth = (): ClickhouseDiskGrowth => {
      return growthOf({ used: 4000 * GB, total: 10000 * GB, partitions });
    };

    // Once to load it, as the server has: then timed, as each check reads it.
    forecast();

    const timed: FastestRun<ClickhouseDiskGrowth> = fastestRun({
      run: forecast,
      limitInMs: 1000,
    });
    const growth: ClickhouseDiskGrowth = timed.result;

    expect(timed.inMs).toBeLessThan(1000);
    expect(growth.bytesPerDay).toBe(100 * GB);
    // A day kept 30 or 90 days, a tenth of it past 30: its days are all there.
    expect(growth.forecast).toEqual({ state: "not-growing" });
  });
});
