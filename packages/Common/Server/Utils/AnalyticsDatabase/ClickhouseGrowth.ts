import {
  CLICKHOUSE_RETENTION_GRACE_DAYS,
  ClickhousePartitionFootprint,
  getClickhousePartitionDayStart,
} from "../../../Types/AnalyticsDatabase/ClickhouseRetention";
import {
  DAY_IN_MS,
  GROWTH_FORECAST_MAXIMUM_DAYS,
  GrowthForecast,
} from "../../../Types/Capacity/GrowthForecast";

/*
 * WHEN EACH OF CLICKHOUSE'S DISKS FILLS, AT WHAT A DAY OF TELEMETRY TAKES
 * AND HOW LONG IT STAYS (#12799, #12783).
 *
 * ClickHouse already knows what each day of telemetry takes. OneUptime's
 * telemetry tables are partitioned by the day of their rows, and
 * system.parts says what each partition holds on each disk, and the latest
 * expiry of its rows (ClickhousePartitionFootprint). So a disk's forecast
 * needs no history kept anywhere else:
 *
 *   - What a day takes: each table's mean over the last seven complete
 *     days (UTC), from the first of them it holds. It takes three days on
 *     the disk to say anything.
 *   - How long a day stays: the share of a day's bytes still there at each
 *     age, read from the older partitions against that mean. Telemetry
 *     kept 15 days for most projects and 90 for one shows as a day that
 *     shrinks to a tenth after 15 days, as the TTL deletes the rest. Where
 *     the disk holds no day that old yet, a day stays as the oldest it
 *     holds until the latest expiry its partitions show. A table holding a
 *     day more than CLICKHOUSE_RETENTION_GRACE_DAYS past its expiry is not
 *     having its retention applied (#12779), so its days are read as
 *     staying for good.
 *   - So the disk's use, day by day for a year, if every day to come takes
 *     what the last week took: full once it reaches the disk's size, and
 *     not growing when it settles below it. A disk already where its
 *     retention keeps it reads as flat, however its retentions are mixed.
 *
 * Tables partitioned by the day their rows expire (RumSessionChunk,
 * ProfileStack), and tables partitioned by month, are read as steady: what
 * leaves of them is what comes in.
 *
 * Pure: ClickhouseDiskForecasts reads the partitions
 * (ClickhousePartitionFootprint), and its tests hand it partitions of
 * their own.
 */

// The days a day's telemetry is the mean of, and the fewest to say anything.
export const CLICKHOUSE_GROWTH_WINDOW_DAYS: number = 7;
export const CLICKHOUSE_GROWTH_MINIMUM_DAYS: number = 3;

/*
 * A table whose rows all expire within this of their partition's day is
 * partitioned by the day they expire, not the day they were written.
 */
const EXPIRY_DAY_PARTITION_MS: number = DAY_IN_MS / 2;

export interface ClickhouseDiskGrowth {
  forecast: GrowthForecast;
  // What a day of telemetry takes on the disk, its tables together; null when too few days tell.
  bytesPerDay: number | null;
  /*
   * What the disk's use settles at, at that rate and as long as its days
   * stay; null when it does not settle - a table keeps its rows for good -
   * or cannot be told.
   */
  settlesAtInBytes: number | null;
}

// One table's daily partitions on one disk.
interface TableDays {
  // Bytes by age in days: 0 for today, 1 for yesterday.
  bytesByAge: Map<number, number>;
  // The latest expiry its partitions show, past the end of their day; null when none carries one.
  longestKeptMs: number | null;
  // Whether it holds a day ClickHouse should have deleted by now: its TTL is not being applied.
  isRetentionLate: boolean;
}

// A table partitioned by its rows' day, read.
interface TableGrowth {
  bytesPerDay: number;
  // The share of a day's bytes still on the disk at an age, from 0.
  shareAt: (age: number) => number;
  // Its days on the disk now: their ages, bytes and shares, index for index.
  ages: Array<number>;
  bytes: Array<number>;
  shares: Array<number>;
  // The age after which no day of it is left; null when its rows stay for good.
  lastAge: number | null;
  // The shares of the ages before each count of days, summed as asked.
  sharesBefore: Array<number>;
}

const NOT_ENOUGH_HISTORY: ClickhouseDiskGrowth = {
  forecast: { state: "not-enough-history" },
  bytesPerDay: null,
  settlesAtInBytes: null,
};

function bytesOf(value: number): number {
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function timeOf(value: string | null): number | null {
  if (!value) {
    return null;
  }

  const time: number = new Date(value).getTime();

  return Number.isFinite(time) && time > 0 ? time : null;
}

// One disk of one node, as the footprint and system.disks name it.
export function getClickhouseDiskKey(host: string, disk: string): string {
  return `${host}\n${disk}`;
}

function readTableDays(data: {
  partitions: Array<ClickhousePartitionFootprint>;
  todayStart: number;
  nowMs: number;
}): Map<string, TableDays> {
  const tables: Map<string, TableDays> = new Map();

  for (const partition of data.partitions) {
    const bytes: number = bytesOf(partition.bytes);
    const dayStart: number | null = getClickhousePartitionDayStart(
      partition.partitionId,
    );

    // A month's partition, or another kind: steady.
    if (bytes === 0 || dayStart === null) {
      continue;
    }

    const table: TableDays = tables.get(partition.table) || {
      bytesByAge: new Map(),
      longestKeptMs: null,
      isRetentionLate: false,
    };
    const ttlMax: number | null = timeOf(partition.ttlMax);

    if (ttlMax !== null) {
      const keptMs: number = ttlMax - (dayStart + DAY_IN_MS);

      if (ttlMax < data.nowMs - CLICKHOUSE_RETENTION_GRACE_DAYS * DAY_IN_MS) {
        table.isRetentionLate = true;
      }

      table.longestKeptMs =
        table.longestKeptMs === null
          ? keptMs
          : Math.max(table.longestKeptMs, keptMs);
    }

    /*
     * Tomorrow's partition is today's on a ClickHouse whose clock is ahead
     * of UTC. A day further out is a row from the future, which says how
     * long the table keeps its rows but not what a day takes.
     */
    if (dayStart <= data.todayStart + DAY_IN_MS) {
      const age: number = Math.max(
        Math.round((data.todayStart - dayStart) / DAY_IN_MS),
        0,
      );

      table.bytesByAge.set(age, (table.bytesByAge.get(age) || 0) + bytes);
    }

    tables.set(partition.table, table);
  }

  return tables;
}

/*
 * A table partitioned by its rows' day, read: its bytes a day over the
 * complete days of the window it holds, and the share of a day still there
 * at each age. Null for a table partitioned by the day its rows expire.
 */
function readTableGrowth(table: TableDays): {
  growth: TableGrowth;
  windowDays: number;
} | null {
  if (
    table.longestKeptMs !== null &&
    table.longestKeptMs < EXPIRY_DAY_PARTITION_MS
  ) {
    return null;
  }

  const window: number = CLICKHOUSE_GROWTH_WINDOW_DAYS;
  let windowBytes: number = 0;
  let windowDays: number = 0;
  let oldestAge: number = 0;

  for (const [age, bytes] of table.bytesByAge) {
    oldestAge = Math.max(oldestAge, age);

    if (age >= 1 && age <= window) {
      windowBytes += bytes;
      windowDays = Math.max(windowDays, age);
    }
  }

  const bytesPerDay: number = windowDays > 0 ? windowBytes / windowDays : 0;
  /*
   * Whole days a day's rows stay past its own: the latest expiry shown.
   * For good when the table shows none, or its retention is not applied.
   */
  const keptDays: number | null =
    table.longestKeptMs === null || table.isRetentionLate
      ? null
      : Math.ceil(table.longestKeptMs / DAY_IN_MS);

  /*
   * The share at each age the disk holds: 1 within the window, the mean is
   * read from it, and past it a day's bytes against the mean. A day with no
   * partition, when nothing came in, reads as the day before it.
   */
  // Filled from its oldest day down, so made whole first: a list filled from its far end is slow to read.
  const observed: Array<number> = new Array<number>(oldestAge + 1).fill(1);

  for (let age: number = oldestAge; age >= 0; age--) {
    const bytes: number | undefined = table.bytesByAge.get(age);

    observed[age] =
      age <= window || bytesPerDay <= 0
        ? 1
        : bytes === undefined
          ? observed[age + 1] ?? 1
          : Math.min(1, bytes / bytesPerDay);
  }

  const oldestShare: number = observed[oldestAge] ?? 1;
  // Older than any day the disk holds: as the oldest, while its rows last.
  const lastAge: number | null =
    keptDays === null ? null : Math.max(oldestAge, keptDays);

  return {
    growth: {
      bytesPerDay: bytesPerDay,
      shareAt: (age: number): number => {
        if (age <= oldestAge) {
          return observed[age] ?? 1;
        }

        return lastAge === null || age <= lastAge ? oldestShare : 0;
      },
      ages: Array.from(table.bytesByAge.keys()),
      bytes: Array.from(table.bytesByAge.values()),
      shares: Array.from(table.bytesByAge.keys()).map((age: number): number => {
        return age <= oldestAge ? observed[age] ?? 1 : oldestShare;
      }),
      lastAge: lastAge,
      sharesBefore: [0],
    },
    windowDays: windowDays,
  };
}

// What the days to come keep of a table `days` from now.
function getBytesToCome(growth: TableGrowth, days: number): number {
  while (growth.sharesBefore.length <= days) {
    const count: number = growth.sharesBefore.length;

    growth.sharesBefore.push(
      growth.sharesBefore[count - 1]! + growth.shareAt(count - 1),
    );
  }

  return growth.bytesPerDay * growth.sharesBefore[days]!;
}

// A table's bytes on the disk `days` from now: its days now, and days to come.
function getTableBytesAt(growth: TableGrowth, days: number): number {
  let bytes: number = 0;

  // Indexed, since a forecast reads every day of every table for each day ahead.
  for (let index: number = 0; index < growth.ages.length; index++) {
    const share: number = growth.shares[index]!;
    const dayBytes: number = growth.bytes[index]!;

    bytes +=
      share > 0
        ? dayBytes *
          Math.min(1, growth.shareAt(growth.ages[index]! + days) / share)
        : dayBytes;
  }

  return bytes + getBytesToCome(growth, days);
}

/*
 * When one disk fills: `partitions` are the disk's own, every table's, as
 * the footprint read them.
 */
export function getClickhouseDiskGrowth(data: {
  usedInBytes: number;
  totalInBytes: number;
  partitions: Array<ClickhousePartitionFootprint>;
  now: Date;
  maximumDays?: number | undefined;
}): ClickhouseDiskGrowth {
  const total: number = data.totalInBytes;
  const used: number = data.usedInBytes;

  if (!Number.isFinite(total) || total <= 0 || !Number.isFinite(used)) {
    return NOT_ENOUGH_HISTORY;
  }

  const todayStart: number =
    Math.floor(data.now.getTime() / DAY_IN_MS) * DAY_IN_MS;
  const growths: Array<TableGrowth> = [];
  let windowDays: number = 0;

  for (const table of readTableDays({
    partitions: data.partitions,
    todayStart: todayStart,
    nowMs: data.now.getTime(),
  }).values()) {
    const read: { growth: TableGrowth; windowDays: number } | null =
      readTableGrowth(table);

    if (read) {
      growths.push(read.growth);
      windowDays = Math.max(windowDays, read.windowDays);
    }
  }

  if (windowDays < CLICKHOUSE_GROWTH_MINIMUM_DAYS) {
    return NOT_ENOUGH_HISTORY;
  }

  const bytesPerDay: number = growths.reduce(
    (sum: number, growth: TableGrowth): number => {
      return sum + growth.bytesPerDay;
    },
    0,
  );
  const bytesNow: Array<number> = growths.map((growth: TableGrowth): number => {
    return getTableBytesAt(growth, 0);
  });
  const usedAt: (days: number) => number = (days: number): number => {
    let change: number = 0;

    growths.forEach((growth: TableGrowth, index: number): void => {
      change += getTableBytesAt(growth, days) - bytesNow[index]!;
    });

    return used + change;
  };

  // Once every day now on the disk has gone, what days to come keep is all there is.
  let settlesAtInBytes: number | null = null;
  let settledAfter: number = 0;

  for (const growth of growths) {
    if (growth.lastAge === null) {
      settledAfter = Number.POSITIVE_INFINITY;
      break;
    }

    settledAfter = Math.max(settledAfter, growth.lastAge + 1);
  }

  if (Number.isFinite(settledAfter)) {
    settlesAtInBytes = Math.max(usedAt(settledAfter), 0);
  }

  const result: Omit<ClickhouseDiskGrowth, "forecast"> = {
    bytesPerDay: bytesPerDay,
    settlesAtInBytes: settlesAtInBytes,
  };

  if (used >= total) {
    return { ...result, forecast: { state: "full" } };
  }

  const maximumDays: number = data.maximumDays ?? GROWTH_FORECAST_MAXIMUM_DAYS;
  let before: number = used;

  for (let day: number = 1; day <= Math.ceil(maximumDays); day++) {
    const after: number = usedAt(day);

    if (after >= total) {
      // Within the day, as the day's bytes come in.
      const days: number =
        day - 1 + (after > before ? (total - before) / (after - before) : 1);

      return days > maximumDays
        ? { ...result, forecast: { state: "not-growing" } }
        : { ...result, forecast: { state: "days", days: days } };
    }

    before = after;
  }

  return { ...result, forecast: { state: "not-growing" } };
}

/*
 * Each disk's growth, from one read of the footprint (the partitions of
 * every disk), keyed by getClickhouseDiskKey. A disk none of whose
 * partitions were read - its node did not answer, or the cluster could
 * not be asked and it is not this node's - has not enough history.
 */
export function getClickhouseDiskGrowths(data: {
  disks: Array<{
    host: string;
    diskName: string;
    usedInBytes: number;
    totalInBytes: number;
  }>;
  partitions: Array<ClickhousePartitionFootprint>;
  now: Date;
}): Map<string, ClickhouseDiskGrowth> {
  const byDisk: Map<string, Array<ClickhousePartitionFootprint>> = new Map();

  for (const partition of data.partitions) {
    const key: string = getClickhouseDiskKey(partition.host, partition.disk);
    const partitions: Array<ClickhousePartitionFootprint> =
      byDisk.get(key) || [];

    partitions.push(partition);
    byDisk.set(key, partitions);
  }

  const growth: Map<string, ClickhouseDiskGrowth> = new Map();

  for (const disk of data.disks) {
    const key: string = getClickhouseDiskKey(disk.host, disk.diskName);

    growth.set(
      key,
      getClickhouseDiskGrowth({
        usedInBytes: disk.usedInBytes,
        totalInBytes: disk.totalInBytes,
        partitions: byDisk.get(key) || [],
        now: data.now,
      }),
    );
  }

  return growth;
}
