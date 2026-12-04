import {
  getClickhouseTableTitle,
  readClickhouseTableName,
} from "./ClickhouseReplicationHealth";

/*
 * TELEMETRY KEPT PAST ITS RETENTION (#12779).
 *
 * ClickHouse applies OneUptime's retention by TTL: each row's expiry is
 * worked out when it is written (RetentionTtl), and ClickHouse deletes the
 * rows past it in its background merges. Nothing said when that stopped -
 * merges that cannot run on a nearly full disk, a TTL never given to the
 * parts written before it, a mutation that failed - and the disk filled
 * faster than the retention settings allow, with nothing saying why.
 *
 * What says it, from system.parts alone (Server/Utils/AnalyticsDatabase/
 * ClickhousePartitionFootprint): each partition's bytes on each disk of
 * every node, and the latest expiry of the rows in its parts.
 *
 *   - Parts whose every row expired more than two days ago should be gone:
 *     ClickHouse deletes them within hours, and each day's expiry is
 *     rounded to a midnight so that it can.
 *   - A part that carries no expiry, in a table whose other parts do, was
 *     written before the table had its TTL and was never given it, so
 *     ClickHouse never deletes it. In a daily partition it is past its
 *     retention once its day is older than the longest retention the
 *     table's other partitions show, and two days. The longest is what the
 *     parts say, not the settings: a late event that keeps a day longer
 *     makes it longer, which can only say less.
 *
 * A partition counts only when all of it is past, on every node: a table
 * may keep a part until its last row expires, system.parts cannot tell a
 * part's expired rows' bytes from the rest, and another shard's copy of the
 * same day can hold another project's rows. So every partition named can
 * be dropped on the whole cluster without losing a row still within its
 * retention, as far as the parts' expiries tell.
 *
 * Pure, with no Node or browser APIs.
 */

// How long past its expiry a row may stay before the doctor says so.
export const CLICKHOUSE_RETENTION_GRACE_DAYS: number = 2;

// How many tables the finding names.
export const MAX_RETENTION_BACKLOG_TABLES: number = 5;

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

// A partition's id as ClickHouse writes it: digits for a day or a month, a hash otherwise.
const PARTITION_ID: RegExp = /^[A-Za-z0-9_-]{1,64}$/;
const DAILY_PARTITION_ID: RegExp = /^(\d{4})(\d{2})(\d{2})$/;
const MONTHLY_PARTITION_ID: RegExp = /^(\d{4})(\d{2})$/;

// A name a query can hold without quotes.
const PLAIN_IDENTIFIER: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

// One partition of a table on one disk of one ClickHouse node.
export interface ClickhousePartitionFootprint {
  host: string;
  disk: string;
  // The table as system.parts names it: LogItemV3Local.
  table: string;
  partitionId: string;
  parts: number;
  bytes: number;
  // Of those, the bytes of the parts that carry no expiry.
  bytesWithoutTtl: number;
  // The latest expiry of a row in the parts that carry one (ISO); null when none does.
  ttlMax: string | null;
}

// A table's partitions past their retention, on every disk.
export interface ClickhouseRetentionBacklogTable {
  // The table as system.parts names it.
  table: string;
  // Every replica's copy counted: the room they take on ClickHouse's disks.
  bytes: number;
  partitions: number;
  // The first and the last of them, by partition id: the earliest day and the latest.
  oldestPartitionId: string;
  newestPartitionId: string;
}

export interface ClickhouseRetentionBacklog {
  bytes: number;
  // Most bytes first, at most MAX_RETENTION_BACKLOG_TABLES of them.
  tables: Array<ClickhouseRetentionBacklogTable>;
  // How many tables keep telemetry past its retention, named or not.
  tableCount: number;
  // The database and the cluster the fix's commands name.
  database: string;
  cluster: string;
}

export function readClickhousePartitionId(value: unknown): string | null {
  if (typeof value !== "string" && typeof value !== "number") {
    return null;
  }

  const id: string = String(value).trim();

  return PARTITION_ID.test(id) ? id : null;
}

// The day a daily partition holds, at its midnight (UTC); null for any other partition.
export function getClickhousePartitionDayStart(
  partitionId: string,
): number | null {
  const match: RegExpMatchArray | null = partitionId.match(DAILY_PARTITION_ID);

  if (!match) {
    return null;
  }

  const year: number = Number(match[1]);
  const month: number = Number(match[2]);
  const day: number = Number(match[3]);
  const start: number = Date.UTC(year, month - 1, day);
  const date: Date = new Date(start);

  // 20261131 is no day.
  return date.getUTCFullYear() === year &&
    date.getUTCMonth() === month - 1 &&
    date.getUTCDate() === day
    ? start
    : null;
}

/*
 * A partition as a person reads it: the day a daily partition holds
 * (2026-11-12), the month of a monthly one (2026-11), any other by its id.
 */
export function formatClickhousePartition(partitionId: string): string {
  const daily: RegExpMatchArray | null = partitionId.match(DAILY_PARTITION_ID);

  if (daily && getClickhousePartitionDayStart(partitionId) !== null) {
    return `${daily[1]}-${daily[2]}-${daily[3]}`;
  }

  const monthly: RegExpMatchArray | null =
    partitionId.match(MONTHLY_PARTITION_ID);

  if (monthly && Number(monthly[2]) >= 1 && Number(monthly[2]) <= 12) {
    return `${monthly[1]}-${monthly[2]}`;
  }

  return partitionId;
}

function timeOf(value: string | null): number | null {
  if (!value) {
    return null;
  }

  const time: number = new Date(value).getTime();

  return Number.isFinite(time) && time > 0 ? time : null;
}

function bytesOf(value: number): number {
  return Number.isFinite(value) && value > 0 ? value : 0;
}

/*
 * When the last of a partition's bytes on one disk should have gone: the
 * latest expiry its parts carry and, for its parts that carry none, the end
 * of its day and the table's longest retention. Null when that cannot be
 * told.
 */
function expiryOf(
  partition: ClickhousePartitionFootprint,
  longestRetention: number | undefined,
): number | null {
  const bytes: number = bytesOf(partition.bytes);
  const bytesWithoutTtl: number = Math.min(
    bytesOf(partition.bytesWithoutTtl),
    bytes,
  );
  let expiry: number | null = null;

  if (bytes > bytesWithoutTtl) {
    expiry = timeOf(partition.ttlMax);

    if (expiry === null) {
      return null;
    }
  }

  if (bytesWithoutTtl > 0) {
    const dayStart: number | null = getClickhousePartitionDayStart(
      partition.partitionId,
    );

    if (dayStart === null || longestRetention === undefined) {
      return null;
    }

    const due: number = dayStart + DAY_IN_MS + longestRetention;

    expiry = expiry === null ? due : Math.max(expiry, due);
  }

  return expiry;
}

interface PartitionTally {
  table: string;
  partitionId: string;
  bytes: number;
  // All of it, on every disk read, should have gone before the grace.
  past: boolean;
}

export function getClickhouseRetentionBacklog(data: {
  // Every node's: a node left out could hold a day's rows still within their retention.
  partitions: Array<ClickhousePartitionFootprint>;
  now: Date;
  database: string;
  cluster: string;
  graceDays?: number | undefined;
}): ClickhouseRetentionBacklog {
  const graceDays: number =
    data.graceDays !== undefined && Number.isFinite(data.graceDays)
      ? Math.max(data.graceDays, 0)
      : CLICKHOUSE_RETENTION_GRACE_DAYS;
  const cutoff: number = data.now.getTime() - graceDays * DAY_IN_MS;

  const partitions: Array<ClickhousePartitionFootprint> =
    data.partitions.filter((partition: ClickhousePartitionFootprint) => {
      return (
        readClickhouseTableName(partition.table) === partition.table &&
        readClickhousePartitionId(partition.partitionId) ===
          partition.partitionId
      );
    });

  /*
   * The longest retention each table's daily partitions show: from the end
   * of a partition's day to the latest expiry of its rows.
   */
  const longestRetention: Map<string, number> = new Map();

  for (const partition of partitions) {
    const dayStart: number | null = getClickhousePartitionDayStart(
      partition.partitionId,
    );
    const ttlMax: number | null = timeOf(partition.ttlMax);

    if (dayStart === null || ttlMax === null) {
      continue;
    }

    const retention: number = Math.max(ttlMax - (dayStart + DAY_IN_MS), 0);

    longestRetention.set(
      partition.table,
      Math.max(longestRetention.get(partition.table) ?? 0, retention),
    );
  }

  // Each partition of each table, on every node and disk together.
  const partitionTallies: Map<string, PartitionTally> = new Map();

  for (const partition of partitions) {
    const bytes: number = bytesOf(partition.bytes);

    if (bytes === 0) {
      continue;
    }

    const key: string = `${partition.table}\n${partition.partitionId}`;
    const tally: PartitionTally = partitionTallies.get(key) || {
      table: partition.table,
      partitionId: partition.partitionId,
      bytes: 0,
      past: true,
    };
    const expiry: number | null = expiryOf(
      partition,
      longestRetention.get(partition.table),
    );

    tally.bytes += bytes;
    tally.past = tally.past && expiry !== null && expiry < cutoff;
    partitionTallies.set(key, tally);
  }

  const tableTallies: Map<string, ClickhouseRetentionBacklogTable> = new Map();

  for (const partition of partitionTallies.values()) {
    if (!partition.past) {
      continue;
    }

    const tally: ClickhouseRetentionBacklogTable | undefined = tableTallies.get(
      partition.table,
    );

    if (!tally) {
      tableTallies.set(partition.table, {
        table: partition.table,
        bytes: partition.bytes,
        partitions: 1,
        oldestPartitionId: partition.partitionId,
        newestPartitionId: partition.partitionId,
      });
      continue;
    }

    tally.bytes += partition.bytes;
    tally.partitions += 1;

    // A table's partition ids are all of one form: digits of a day or a month sort as the days do.
    if (partition.partitionId < tally.oldestPartitionId) {
      tally.oldestPartitionId = partition.partitionId;
    }

    if (partition.partitionId > tally.newestPartitionId) {
      tally.newestPartitionId = partition.partitionId;
    }
  }

  const tables: Array<ClickhouseRetentionBacklogTable> = Array.from(
    tableTallies.values(),
  ).sort(
    (
      left: ClickhouseRetentionBacklogTable,
      right: ClickhouseRetentionBacklogTable,
    ): number => {
      return (
        right.bytes - left.bytes ||
        (left.table < right.table ? -1 : left.table > right.table ? 1 : 0)
      );
    },
  );

  return {
    bytes: tables.reduce(
      (sum: number, table: ClickhouseRetentionBacklogTable): number => {
        return sum + table.bytes;
      },
      0,
    ),
    tables: tables.slice(0, MAX_RETENTION_BACKLOG_TABLES),
    tableCount: tables.length,
    database: readClickhouseTableName(data.database) || "oneuptime",
    cluster: readClickhouseTableName(data.cluster) || "oneuptime",
  };
}

/*
 * The tables a finding names, by what they hold, each with its bytes and
 * the partitions it keeps past retention, the first to the last: "Log
 * 202 GB, 2026-11-12 – 2026-11-17; Span 10 GB, 2026-11-20", and an ellipsis
 * when there are more than are named. Figures, dates and names only, for a
 * translated sentence to hold as they are.
 */
export function formatClickhouseRetentionTables(data: {
  backlog: ClickhouseRetentionBacklog;
  formatBytes: (bytes: number) => string;
}): string {
  const named: Array<string> = data.backlog.tables.map(
    (table: ClickhouseRetentionBacklogTable): string => {
      const oldest: string = formatClickhousePartition(table.oldestPartitionId);
      const newest: string = formatClickhousePartition(table.newestPartitionId);

      return `${getClickhouseTableTitle(table.table)} ${data.formatBytes(table.bytes)}, ${
        oldest === newest ? oldest : `${oldest} – ${newest}`
      }`;
    },
  );

  if (data.backlog.tableCount > named.length) {
    named.push("…");
  }

  return named.join("; ");
}

// A database or table name as a query holds it.
function quoteIdentifier(name: string): string {
  return PLAIN_IDENTIFIER.test(name) ? name : `\`${name}\``;
}

/*
 * What frees the oldest partition past retention of the table that keeps
 * the most, in clickhouse-client, on every node of the cluster: having
 * ClickHouse apply the table's TTL to it, or dropping it at once (the size
 * guard lifted for this statement, as automatic pruning does). Null when
 * nothing is past.
 */
export function getClickhouseRetentionCommands(
  backlog: ClickhouseRetentionBacklog,
): { materialize: string; drop: string } | null {
  const table: ClickhouseRetentionBacklogTable | undefined = backlog.tables[0];

  if (!table) {
    return null;
  }

  const target: string = `ALTER TABLE ${quoteIdentifier(backlog.database)}.${quoteIdentifier(table.table)} ON CLUSTER '${backlog.cluster}'`;

  return {
    materialize: `${target} MATERIALIZE TTL IN PARTITION ID '${table.oldestPartitionId}'`,
    drop: `${target} DROP PARTITION ID '${table.oldestPartitionId}' SETTINGS max_partition_size_to_drop = 0`,
  };
}
