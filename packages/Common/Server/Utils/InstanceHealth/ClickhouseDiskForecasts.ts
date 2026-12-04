import {
  ClickhouseAppInstance,
  ClickhouseClient,
  ClickhouseIngestInstance,
  ClickhouseMigrationInstance,
} from "../../Infrastructure/ClickhouseDatabase";
import {
  ClickhouseDiskGrowth,
  getClickhouseDiskGrowths,
  getClickhouseDiskKey,
} from "../AnalyticsDatabase/ClickhouseGrowth";
import { readClickhousePartitionFootprint } from "../AnalyticsDatabase/ClickhousePartitionFootprint";
import logger from "../Logger";
import {
  getInstanceCapacitySeriesKey,
  readInstanceCapacityTrendsOrNone,
} from "./InstanceCapacitySamples";
import { ClickhousePartitionFootprint } from "../../../Types/AnalyticsDatabase/ClickhouseRetention";
import { InstanceCapacityCheck } from "../../../Types/InstanceCapacity/InstanceCapacity";
import {
  InstanceCapacityForecast,
  InstanceCapacityForecastBasis,
  InstanceCapacityTrendPoint,
  getClickhouseDiskScope,
  getInstanceCapacitySampleForecast,
  toInstanceCapacityForecast,
} from "../../../Types/InstanceCapacity/InstanceCapacityForecast";
import { JSONArray, JSONObject } from "../../../Types/JSON";

/*
 * WHEN EACH OF CLICKHOUSE'S DISKS FILLS, AND ITS LAST 30 DAYS (#12799).
 *
 * Each disk is forecast from what a day of telemetry takes on it and how
 * long a day stays (ClickhouseGrowth), read from ClickHouse's own
 * system.parts: it knows the retention, so a disk still filling towards
 * where its retention holds it is not said to fill. Where the partitions
 * tell too little - fewer than three days on the disk, or they could not
 * be read - it is forecast from the disk's hourly samples instead
 * (InstanceCapacitySamples), at the median of its daily changes over the
 * last two weeks. The samples are its trend too.
 *
 * The Workers' capacity job reads this every five minutes, and OneUptime
 * Health's pages on each look, so the partitions read are kept for ten
 * minutes, and for six hours when a read fails: a disk forecast to fill
 * soon stays so through a slow ClickHouse, rather than turn healthy for
 * five minutes and email the master admins again after.
 *
 * Nothing here throws: a disk whose forecast cannot be read has none, and
 * is judged by how full it is alone.
 */

export interface ClickhouseDiskForecastInput {
  host: string;
  diskName: string;
  usedInBytes: number;
  totalInBytes: number;
}

// A disk's forecast and its last 30 days.
export interface ClickhouseDiskOutlook {
  forecast: InstanceCapacityForecast;
  trend: Array<InstanceCapacityTrendPoint>;
}

// What the disks' outlooks are read from.
export interface ClickhouseDiskForecastReads {
  // Null when they could not be read, nor were within PARTITIONS_KEPT_ON_FAILURE_MS.
  partitions: Array<ClickhousePartitionFootprint> | null;
  // The disks' trends, by getInstanceCapacitySeriesKey; empty when unread.
  trends: Map<string, Array<InstanceCapacityTrendPoint>>;
}

const PARTITIONS_FRESH_MS: number = 10 * 60 * 1000;
const PARTITIONS_KEPT_ON_FAILURE_MS: number = 6 * 60 * 60 * 1000;
// The footprint reads every replica, then this node when the cluster cannot be asked: ten seconds each.
const PARTITIONS_READ_TIMEOUT_MS: number = 25 * 1000;

let lastPartitions: {
  readAtMs: number;
  partitions: Array<ClickhousePartitionFootprint>;
} | null = null;

// Forgets the partitions kept, for the tests.
export function forgetClickhouseDiskPartitions(): void {
  lastPartitions = null;
}

function getClickhouseClient(): ClickhouseClient | null {
  return (
    ClickhouseAppInstance.getDataSource() ||
    ClickhouseMigrationInstance.getDataSource() ||
    ClickhouseIngestInstance.getDataSource()
  );
}

async function readWithin<T>(read: Promise<T>, timeoutMs: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | null = null;

  try {
    return await Promise.race([
      read,
      new Promise<T>(
        (_resolve: (value: T) => void, reject: (error: Error) => void) => {
          timer = setTimeout(() => {
            reject(
              new Error(
                `ClickHouse's partitions did not answer within ${timeoutMs}\u00A0ms.`,
              ),
            );
          }, timeoutMs);
          timer.unref?.();
        },
      ),
    ]);
  } finally {
    if (timer) {
      clearTimeout(timer);
    }
  }
}

// The partitions of every disk: kept a while, and a while longer when a read fails.
async function readPartitions(
  nowMs: number,
): Promise<Array<ClickhousePartitionFootprint> | null> {
  const kept: {
    readAtMs: number;
    partitions: Array<ClickhousePartitionFootprint>;
  } | null = lastPartitions;
  const keptForMs: number | null = kept ? nowMs - kept.readAtMs : null;

  if (
    kept &&
    keptForMs !== null &&
    keptForMs >= 0 &&
    keptForMs < PARTITIONS_FRESH_MS
  ) {
    return kept.partitions;
  }

  try {
    const client: ClickhouseClient | null = getClickhouseClient();

    if (!client) {
      throw new Error("ClickHouse is not connected.");
    }

    const partitions: Array<ClickhousePartitionFootprint> = (
      await readWithin(
        readClickhousePartitionFootprint(client),
        PARTITIONS_READ_TIMEOUT_MS,
      )
    ).partitions;

    lastPartitions = { readAtMs: nowMs, partitions: partitions };

    return partitions;
  } catch (err) {
    logger.warn(
      "ClickhouseDiskForecasts: could not read ClickHouse's partitions; each disk is forecast from its samples alone.",
    );
    logger.warn(err);

    return kept &&
      keptForMs !== null &&
      keptForMs >= 0 &&
      keptForMs < PARTITIONS_KEPT_ON_FAILURE_MS
      ? kept.partitions
      : null;
  }
}

// What the outlooks are read from: the partitions, and the disks' samples.
export async function readClickhouseDiskForecastReads(
  now: Date,
): Promise<ClickhouseDiskForecastReads> {
  const [partitions, trends]: [
    Array<ClickhousePartitionFootprint> | null,
    Map<string, Array<InstanceCapacityTrendPoint>>,
  ] = await Promise.all([
    readPartitions(now.getTime()),
    readInstanceCapacityTrendsOrNone({
      now: now,
      checks: [InstanceCapacityCheck.ClickhouseDisk],
    }),
  ]);

  return { partitions: partitions, trends: trends };
}

/*
 * One disk's forecast: from its partitions where they tell enough, at the
 * rate it fills to full, with what its retention holds it at; otherwise
 * from its samples.
 */
export function getClickhouseDiskForecast(data: {
  disk: ClickhouseDiskForecastInput;
  // Null when its partitions were not read.
  growth: ClickhouseDiskGrowth | null;
  trend: Array<InstanceCapacityTrendPoint>;
  now: Date;
}): InstanceCapacityForecast {
  const growth: ClickhouseDiskGrowth | null = data.growth;

  if (growth && growth.forecast.state !== "not-enough-history") {
    const free: number = Math.max(
      data.disk.totalInBytes - data.disk.usedInBytes,
      0,
    );

    return toInstanceCapacityForecast({
      growth: growth.forecast,
      perDay:
        growth.forecast.state === "days" && growth.forecast.days > 0
          ? free / growth.forecast.days
          : null,
      basis: InstanceCapacityForecastBasis.Partitions,
      now: data.now,
      settlesAt: growth.settlesAtInBytes,
    });
  }

  return getInstanceCapacitySampleForecast({
    trend: data.trend,
    current: data.disk.usedInBytes,
    limit: data.disk.totalInBytes > 0 ? data.disk.totalInBytes : null,
    now: data.now,
  });
}

// Each disk's outlook, keyed by getClickhouseDiskScope.
export function getClickhouseDiskOutlooks(data: {
  disks: Array<ClickhouseDiskForecastInput>;
  reads: ClickhouseDiskForecastReads;
  now: Date;
}): Map<string, ClickhouseDiskOutlook> {
  const growths: Map<string, ClickhouseDiskGrowth> | null = data.reads
    .partitions
    ? getClickhouseDiskGrowths({
        disks: data.disks,
        partitions: data.reads.partitions,
        now: data.now,
      })
    : null;
  const outlooks: Map<string, ClickhouseDiskOutlook> = new Map();

  for (const disk of data.disks) {
    const scope: string = getClickhouseDiskScope(disk.host, disk.diskName);
    const trend: Array<InstanceCapacityTrendPoint> =
      data.reads.trends.get(
        getInstanceCapacitySeriesKey(
          InstanceCapacityCheck.ClickhouseDisk,
          scope,
        ),
      ) || [];

    outlooks.set(scope, {
      forecast: getClickhouseDiskForecast({
        disk: disk,
        growth:
          growths?.get(getClickhouseDiskKey(disk.host, disk.diskName)) ?? null,
        trend: trend,
        now: data.now,
      }),
      trend: trend,
    });
  }

  return outlooks;
}

/*
 * How long the doctor waits for the disks' forecasts. `npm run doctor`
 * gives its whole answer ten seconds, and a cold partitions read on a slow
 * ClickHouse can take longer: the disks are then said without when they
 * fill, and the read carries on, so the next look has its partitions.
 */
export const CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT_MS: number = 3 * 1000;

async function readClickhouseDiskOutlooksNow(data: {
  disks: Array<ClickhouseDiskForecastInput>;
  now: Date;
}): Promise<Map<string, ClickhouseDiskOutlook>> {
  try {
    return getClickhouseDiskOutlooks({
      disks: data.disks,
      reads: await readClickhouseDiskForecastReads(data.now),
      now: data.now,
    });
  } catch (err) {
    logger.warn(
      "ClickhouseDiskForecasts: could not forecast ClickHouse's disks.",
    );
    logger.warn(err);
    return new Map();
  }
}

/*
 * Each disk's outlook, read: none for a disk whose forecast could not be
 * read, nor for any when `waitMs` is given and the reads take longer.
 */
export async function readClickhouseDiskOutlooks(data: {
  disks: Array<ClickhouseDiskForecastInput>;
  now: Date;
  waitMs?: number | undefined;
}): Promise<Map<string, ClickhouseDiskOutlook>> {
  if (data.disks.length === 0) {
    return new Map();
  }

  const read: Promise<Map<string, ClickhouseDiskOutlook>> =
    readClickhouseDiskOutlooksNow({ disks: data.disks, now: data.now });

  if (data.waitMs === undefined) {
    return read;
  }

  const waitMs: number = data.waitMs;
  let timer: ReturnType<typeof setTimeout> | null = null;

  try {
    return await Promise.race([
      read,
      new Promise<Map<string, ClickhouseDiskOutlook>>(
        (resolve: (outlooks: Map<string, ClickhouseDiskOutlook>) => void) => {
          timer = setTimeout(() => {
            logger.warn(
              `ClickhouseDiskForecasts: ClickHouse's disks were not forecast within ${waitMs}\u00A0ms; they are said without when they fill.`,
            );
            resolve(new Map());
          }, waitMs);
          timer.unref?.();
        },
      ),
    ]);
  } finally {
    if (timer) {
      clearTimeout(timer);
    }
  }
}

/*
 * The ClickHouse page's disks (GET /admin/health/clickhouse-capacity),
 * each given its forecast and its trend in place: a node of `diskByNode`,
 * with its host, its disk's name, and its free and total bytes.
 */
export async function addClickhouseDiskOutlooks(
  nodes: JSONArray,
  now: Date = new Date(),
): Promise<void> {
  const disks: Array<{ node: JSONObject; input: ClickhouseDiskForecastInput }> =
    [];

  for (const value of nodes) {
    const node: JSONObject = (value || {}) as JSONObject;
    const total: number = Number(node["totalInBytes"]);
    const free: number = Number(node["freeInBytes"]);

    if (!Number.isFinite(total) || !Number.isFinite(free) || total <= 0) {
      continue;
    }

    disks.push({
      node: node,
      input: {
        host: String(node["host"] || ""),
        diskName: String(node["diskName"] || ""),
        usedInBytes: Math.min(Math.max(total - free, 0), total),
        totalInBytes: total,
      },
    });
  }

  const outlooks: Map<string, ClickhouseDiskOutlook> =
    await readClickhouseDiskOutlooks({
      disks: disks.map(
        (disk: {
          node: JSONObject;
          input: ClickhouseDiskForecastInput;
        }): ClickhouseDiskForecastInput => {
          return disk.input;
        },
      ),
      now: now,
    });

  for (const disk of disks) {
    const outlook: ClickhouseDiskOutlook | undefined = outlooks.get(
      getClickhouseDiskScope(disk.input.host, disk.input.diskName),
    );

    if (outlook) {
      disk.node["forecast"] = outlook.forecast as unknown as JSONObject;
      disk.node["trend"] = outlook.trend as unknown as JSONArray;
    }
  }
}
