import { describe, expect, test } from "@jest/globals";
import {
  CLICKHOUSE_RETENTION_GRACE_DAYS,
  ClickhousePartitionFootprint,
  ClickhouseRetentionBacklog,
  MAX_RETENTION_BACKLOG_TABLES,
  formatClickhousePartition,
  formatClickhouseRetentionTables,
  getClickhouseRetentionBacklog,
  getClickhouseRetentionCommands,
  readClickhousePartitionId,
} from "../../../Types/AnalyticsDatabase/ClickhouseRetention";
import { FastestRun, fastestRun } from "../../Helpers/FastestRun";

/*
 * TELEMETRY KEPT PAST ITS RETENTION (#12779).
 *
 * The pure half: from each partition's bytes on each disk of every node and
 * the latest expiry of its rows (system.parts), the partitions ClickHouse
 * should have deleted at least two days ago, by table, and the commands
 * that free the oldest.
 */

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");
const DAY_IN_MS: number = 24 * 60 * 60 * 1000;
const GB: number = 1000 * 1000 * 1000;

// The midnight (UTC) a partition id names: "20261109" is 2026-11-09.
function dayOf(partitionId: string): number {
  return Date.UTC(
    Number(partitionId.slice(0, 4)),
    Number(partitionId.slice(4, 6)) - 1,
    Number(partitionId.slice(6, 8)),
  );
}

// A partition's id, so many days before NOW's day.
function daysAgo(days: number): string {
  const date: Date = new Date(
    Date.UTC(NOW.getUTCFullYear(), NOW.getUTCMonth(), NOW.getUTCDate()) -
      days * DAY_IN_MS,
  );

  return `${date.getUTCFullYear()}${String(date.getUTCMonth() + 1).padStart(2, "0")}${String(date.getUTCDate()).padStart(2, "0")}`;
}

/*
 * A daily partition of rows kept `retentionDays`, as RetentionTtl stamps
 * them: each row's expiry rounded up to the midnight after the day it
 * holds, plus its retention.
 */
function day(data: {
  partitionId: string;
  retentionDays: number;
  bytes?: number;
  table?: string;
  host?: string;
  disk?: string;
}): ClickhousePartitionFootprint {
  return {
    host: data.host || "chi-oneuptime-0-0",
    disk: data.disk || "default",
    table: data.table || "LogItemV3Local",
    partitionId: data.partitionId,
    parts: 6,
    bytes: data.bytes ?? 40 * GB,
    bytesWithoutTtl: 0,
    ttlMax: new Date(
      dayOf(data.partitionId) + (1 + data.retentionDays) * DAY_IN_MS,
    ).toISOString(),
  };
}

// Fifteen days of logs, kept fifteen days, as ClickHouse keeps them on time.
function onTime(
  table: string = "LogItemV3Local",
): Array<ClickhousePartitionFootprint> {
  const partitions: Array<ClickhousePartitionFootprint> = [];

  for (let days: number = 0; days <= 15; days++) {
    partitions.push(
      day({ partitionId: daysAgo(days), retentionDays: 15, table: table }),
    );
  }

  return partitions;
}

function backlogOf(
  partitions: Array<ClickhousePartitionFootprint>,
): ClickhouseRetentionBacklog {
  return getClickhouseRetentionBacklog({
    partitions: partitions,
    now: NOW,
    database: "oneuptime",
    cluster: "oneuptime",
  });
}

const NOTHING_PAST: ClickhouseRetentionBacklog = {
  bytes: 0,
  tables: [],
  tableCount: 0,
  database: "oneuptime",
  cluster: "oneuptime",
};

describe("the telemetry ClickHouse keeps past its retention", () => {
  test("a Log partition ten days older than the longest retention: its table, its size and its day", () => {
    // Fifteen days of retention: 2026-11-09's rows expired on 2026-11-25.
    const stuck: string = daysAgo(25);

    expect(stuck).toBe("20261109");
    expect(
      backlogOf([
        ...onTime(),
        day({ partitionId: stuck, retentionDays: 15, bytes: 38 * GB }),
      ]),
    ).toEqual({
      bytes: 38 * GB,
      tables: [
        {
          table: "LogItemV3Local",
          bytes: 38 * GB,
          partitions: 1,
          oldestPartitionId: "20261109",
          newestPartitionId: "20261109",
        },
      ],
      tableCount: 1,
      database: "oneuptime",
      cluster: "oneuptime",
    });
  });

  test("retention applied on time: nothing", () => {
    expect(backlogOf(onTime())).toEqual(NOTHING_PAST);
    expect(backlogOf([])).toEqual(NOTHING_PAST);
  });

  test("two days' grace: rows that expired less than two days ago are not yet late", () => {
    expect(CLICKHOUSE_RETENTION_GRACE_DAYS).toBe(2);

    const partition: ClickhousePartitionFootprint = day({
      partitionId: "20261110",
      retentionDays: 15,
    });
    // Its rows expired at 2026-11-26T00:00Z.
    const expiry: number = new Date(partition.ttlMax!).getTime();

    expect(
      getClickhouseRetentionBacklog({
        partitions: [partition],
        now: new Date(expiry + 2 * DAY_IN_MS - 60 * 1000),
        database: "oneuptime",
        cluster: "oneuptime",
      }).bytes,
    ).toBe(0);
    expect(
      getClickhouseRetentionBacklog({
        partitions: [partition],
        now: new Date(expiry + 2 * DAY_IN_MS + 60 * 1000),
        database: "oneuptime",
        cluster: "oneuptime",
      }).bytes,
    ).toBe(40 * GB);
    expect(
      getClickhouseRetentionBacklog({
        partitions: [partition],
        now: new Date(expiry + 60 * 1000),
        database: "oneuptime",
        cluster: "oneuptime",
        graceDays: 0,
      }).bytes,
    ).toBe(40 * GB);
  });

  test("a partition that still holds a row within its retention is left alone, however old", () => {
    // A day of logs whose Fatal lines are kept 60 days.
    expect(
      backlogOf([
        ...onTime(),
        day({ partitionId: daysAgo(40), retentionDays: 60 }),
      ]),
    ).toEqual(NOTHING_PAST);
  });

  test("every replica's copy is counted, and the partition named once", () => {
    const stuck: string = daysAgo(25);

    const backlog: ClickhouseRetentionBacklog = backlogOf([
      day({ partitionId: stuck, retentionDays: 15, host: "chi-0-0" }),
      day({ partitionId: stuck, retentionDays: 15, host: "chi-0-1" }),
      day({
        partitionId: stuck,
        retentionDays: 15,
        host: "chi-0-1",
        disk: "cold",
        bytes: 2 * GB,
      }),
    ]);

    expect(backlog.bytes).toBe(82 * GB);
    expect(backlog.tables).toEqual([
      {
        table: "LogItemV3Local",
        bytes: 82 * GB,
        partitions: 1,
        oldestPartitionId: stuck,
        newestPartitionId: stuck,
      },
    ]);
  });

  test("a day past its retention on one shard but holding rows within theirs on another is not named: dropping it would lose them", () => {
    const day25: string = daysAgo(25);

    expect(
      backlogOf([
        day({ partitionId: day25, retentionDays: 15, host: "chi-0-0" }),
        // Another project, kept 60 days, on the second shard.
        day({ partitionId: day25, retentionDays: 60, host: "chi-1-0" }),
      ]),
    ).toEqual(NOTHING_PAST);
  });

  test("parts written before the table had its TTL: past it once older than the longest retention the table's other partitions show", () => {
    const beforeTtl: (days: number) => ClickhousePartitionFootprint = (
      days: number,
    ): ClickhousePartitionFootprint => {
      return {
        ...day({ partitionId: daysAgo(days), retentionDays: 15 }),
        bytesWithoutTtl: 40 * GB,
        ttlMax: null,
      };
    };

    // 15 days and the grace: a day 18 days old is past, one 17 days old not yet.
    const backlog: ClickhouseRetentionBacklog = backlogOf([
      ...onTime(),
      beforeTtl(17),
      beforeTtl(18),
      beforeTtl(30),
    ]);

    expect(backlog.tables).toEqual([
      {
        table: "LogItemV3Local",
        bytes: 80 * GB,
        partitions: 2,
        oldestPartitionId: daysAgo(30),
        newestPartitionId: daysAgo(18),
      },
    ]);

    // A part with no expiry beside one with an expiry in a partition past both.
    expect(
      backlogOf([
        ...onTime(),
        {
          ...day({ partitionId: daysAgo(30), retentionDays: 15 }),
          bytesWithoutTtl: 5 * GB,
        },
      ]).bytes,
    ).toBe(40 * GB);
  });

  test("a table with no TTL, or no daily partition to tell its retention by, is never named", () => {
    const noTtl: (partitionId: string) => ClickhousePartitionFootprint = (
      partitionId: string,
    ): ClickhousePartitionFootprint => {
      return {
        ...day({
          partitionId: partitionId,
          retentionDays: 0,
          table: "SloHistoryLocal",
        }),
        bytesWithoutTtl: 40 * GB,
        ttlMax: null,
      };
    };

    expect(backlogOf([noTtl(daysAgo(400)), noTtl("202301")])).toEqual(
      NOTHING_PAST,
    );

    // A monthly partition without an expiry, beside monthly ones with.
    expect(
      backlogOf([
        {
          ...noTtl("202301"),
          table: "AuditLogV2Local",
        },
        {
          ...day({ partitionId: "20230201", retentionDays: 30 }),
          partitionId: "202302",
          table: "AuditLogV2Local",
          bytes: 0,
        },
      ]),
    ).toEqual(NOTHING_PAST);
  });

  test("a monthly partition past its retention is named by its month", () => {
    const backlog: ClickhouseRetentionBacklog = backlogOf([
      {
        ...day({ partitionId: "20260901", retentionDays: 30 }),
        partitionId: "202609",
        table: "AuditLogV2Local",
        bytes: 3 * GB,
        ttlMax: "2026-11-01T00:00:00.000Z",
      },
      {
        ...day({ partitionId: "20261101", retentionDays: 30 }),
        partitionId: "202611",
        table: "AuditLogV2Local",
        bytes: 3 * GB,
        ttlMax: "2027-01-01T00:00:00.000Z",
      },
    ]);

    expect(backlog.tables).toEqual([
      {
        table: "AuditLogV2Local",
        bytes: 3 * GB,
        partitions: 1,
        oldestPartitionId: "202609",
        newestPartitionId: "202609",
      },
    ]);
    expect(
      formatClickhouseRetentionTables({
        backlog: backlog,
        formatBytes: (bytes: number): string => {
          return `${bytes / GB} GB`;
        },
      }),
    ).toBe("Audit Log 3 GB, 2026-09");
  });

  test("names that cannot be a ClickHouse table, partition, database or cluster are left out", () => {
    const stuck: ClickhousePartitionFootprint = day({
      partitionId: daysAgo(25),
      retentionDays: 15,
    });

    expect(
      backlogOf([
        { ...stuck, table: "LogItemV3Local; DROP TABLE x" },
        { ...stuck, partitionId: "2026'1109" },
        { ...stuck, bytes: Number.NaN },
        { ...stuck, ttlMax: "not a time" },
      ]),
    ).toEqual(NOTHING_PAST);

    const backlog: ClickhouseRetentionBacklog = getClickhouseRetentionBacklog({
      partitions: [stuck],
      now: NOW,
      database: "db'; DROP",
      cluster: "",
    });

    expect(backlog.database).toBe("oneuptime");
    expect(backlog.cluster).toBe("oneuptime");
  });

  test("at most five tables are named, the most bytes first, and the others counted", () => {
    const tables: Array<string> = [
      "LogItemV3Local",
      "SpanItemV3Local",
      "MetricItemV3Local",
      "ExceptionItemV3Local",
      "ProfileItemV3Local",
      "ProfileSampleItemV3Local",
      "ChangeEventV1Local",
    ];

    const backlog: ClickhouseRetentionBacklog = backlogOf(
      tables.map(
        (table: string, index: number): ClickhousePartitionFootprint => {
          return day({
            partitionId: daysAgo(25),
            retentionDays: 15,
            table: table,
            bytes: (index + 1) * GB,
          });
        },
      ),
    );

    expect(MAX_RETENTION_BACKLOG_TABLES).toBe(5);
    expect(backlog.bytes).toBe(28 * GB);
    expect(backlog.tableCount).toBe(7);
    expect(
      backlog.tables.map(
        (table: { table: string; bytes: number }): [string, number] => {
          return [table.table, table.bytes / GB];
        },
      ),
    ).toEqual([
      ["ChangeEventV1Local", 7],
      ["ProfileSampleItemV3Local", 6],
      ["ProfileItemV3Local", 5],
      ["ExceptionItemV3Local", 4],
      ["MetricItemV3Local", 3],
    ]);
  });

  test("ten thousand partitions are judged in well under a second", () => {
    const partitions: Array<ClickhousePartitionFootprint> = [];

    for (let table: number = 0; table < 40; table++) {
      for (let days: number = 0; days < 250; days++) {
        partitions.push(
          day({
            partitionId: daysAgo(days),
            retentionDays: 30,
            table: `Table${table}Local`,
            host: `chi-${table % 3}`,
            bytes: GB,
          }),
        );
      }
    }

    expect(partitions).toHaveLength(10000);

    const timed: FastestRun<ClickhouseRetentionBacklog> = fastestRun({
      run: (): ClickhouseRetentionBacklog => {
        return backlogOf(partitions);
      },
      limitInMs: 1000,
    });
    const backlog: ClickhouseRetentionBacklog = timed.result;

    expect(timed.inMs).toBeLessThan(1000);
    // 30 days and the grace: the 217 days from 33 to 249 days old, in each of 40 tables.
    expect(backlog.tableCount).toBe(40);
    expect(backlog.bytes).toBe(40 * 217 * GB);
  });
});

describe("the tables and partitions a finding names", () => {
  const formatBytes: (bytes: number) => string = (bytes: number): string => {
    return `${Math.round(bytes / GB)} GB`;
  };

  test("by what each table holds, its bytes and its days, the first to the last", () => {
    const backlog: ClickhouseRetentionBacklog = {
      bytes: 212 * GB,
      tables: [
        {
          table: "LogItemV3Local",
          bytes: 202 * GB,
          partitions: 6,
          oldestPartitionId: "20261112",
          newestPartitionId: "20261117",
        },
        {
          table: "SpanItemV3Local",
          bytes: 10 * GB,
          partitions: 1,
          oldestPartitionId: "20261120",
          newestPartitionId: "20261120",
        },
      ],
      tableCount: 2,
      database: "oneuptime",
      cluster: "oneuptime",
    };

    expect(
      formatClickhouseRetentionTables({
        backlog: backlog,
        formatBytes: formatBytes,
      }),
    ).toBe("Log 202 GB, 2026-11-12 – 2026-11-17; Span 10 GB, 2026-11-20");
    expect(
      formatClickhouseRetentionTables({
        backlog: { ...backlog, tableCount: 9 },
        formatBytes: formatBytes,
      }),
    ).toBe("Log 202 GB, 2026-11-12 – 2026-11-17; Span 10 GB, 2026-11-20; …");
  });

  test("a partition as a person reads it", () => {
    expect(formatClickhousePartition("20261112")).toBe("2026-11-12");
    expect(formatClickhousePartition("202611")).toBe("2026-11");
    // No such day, or month.
    expect(formatClickhousePartition("20261131")).toBe("20261131");
    expect(formatClickhousePartition("202613")).toBe("202613");
    expect(formatClickhousePartition("all")).toBe("all");
  });

  test("a partition id as ClickHouse writes it, and nothing else", () => {
    expect(readClickhousePartitionId("20261112")).toBe("20261112");
    expect(readClickhousePartitionId(202611)).toBe("202611");
    expect(readClickhousePartitionId(" all ")).toBe("all");
    expect(readClickhousePartitionId("7c3f9a0e1b2d4c5e")).toBe(
      "7c3f9a0e1b2d4c5e",
    );
    expect(readClickhousePartitionId("2026'1112")).toBeNull();
    expect(readClickhousePartitionId("")).toBeNull();
    expect(readClickhousePartitionId("a".repeat(65))).toBeNull();
    expect(readClickhousePartitionId(null)).toBeNull();
    expect(readClickhousePartitionId({})).toBeNull();
  });
});

describe("the commands that free the room", () => {
  const backlog: ClickhouseRetentionBacklog = {
    bytes: 212 * GB,
    tables: [
      {
        table: "LogItemV3Local",
        bytes: 202 * GB,
        partitions: 6,
        oldestPartitionId: "20261112",
        newestPartitionId: "20261117",
      },
      {
        table: "SpanItemV3Local",
        bytes: 10 * GB,
        partitions: 1,
        oldestPartitionId: "20261101",
        newestPartitionId: "20261101",
      },
    ],
    tableCount: 2,
    database: "oneuptime",
    cluster: "oneuptime",
  };

  test("the oldest partition of the table that keeps the most, on every node of the cluster", () => {
    expect(getClickhouseRetentionCommands(backlog)).toEqual({
      materialize:
        "ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112'",
      drop: "ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0",
    });
  });

  test("with the database and the cluster the server uses, quoted when they need it", () => {
    expect(
      getClickhouseRetentionCommands({
        ...backlog,
        database: "telemetry-prod",
        cluster: "prod_cluster",
      })?.drop,
    ).toBe(
      "ALTER TABLE `telemetry-prod`.LogItemV3Local ON CLUSTER 'prod_cluster' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0",
    );
  });

  test("none when nothing is past its retention", () => {
    expect(getClickhouseRetentionCommands(NOTHING_PAST)).toBeNull();
  });
});
