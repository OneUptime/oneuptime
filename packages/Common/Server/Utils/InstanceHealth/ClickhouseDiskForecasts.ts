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
 * The Workers' capacity job and OneUptime Health's record (#12786) read
 * this every five minutes, and OneUptime Health's pages on each look, so
 * the partitions are read one read at a time and kept for ten minutes,
 * and for six hours when a read fails or is slower than its reader waits:
 * a disk forecast to fill soon stays so through a slow ClickHouse, rather
 * than turn healthy for five minutes and email the master admins again
 * after.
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
  /*
   * True when the doctor did not wait for the first read of the
   * partitions, none being kept: no disk is forecast until it answers.
   */
  isStillReading?: boolean | undefined;
}

const PARTITIONS_FRESH_MS: number = 10 * 60 * 1000;
const PARTITIONS_KEPT_ON_FAILURE_MS: number = 6 * 60 * 60 * 1000;
// The footprint reads every replica, then this node when the cluster cannot be asked: ten seconds each.
const PARTITIONS_READ_TIMEOUT_MS: number = 25 * 1000;

let lastPartitions: {
  readAtMs: number;
  partitions: Array<ClickhousePartitionFootprint>;
} | null = null;

// The read under way: a look while it lasts waits for it, rather than start another.
let partitionsReading: Promise<Array<ClickhousePartitionFootprint> | null> | null =
  null;

// Forgets the partitions kept, and the read under way, for the tests.
export function forgetClickhouseDiskPartitions(): void {
  lastPartitions = null;
  partitionsReading = null;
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

// The partitions, read now and kept: null when they cannot be read.
async function readPartitionsFromClickhouse(
  nowMs: number,
): Promise<Array<ClickhousePartitionFootprint> | null> {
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
      "ClickhouseDiskForecasts: could not read ClickHouse's partitions; each disk is forecast from the last ones read, up to six hours old, or else from its samples.",
    );
    logger.warn(err);

    return null;
  }
}

// One read at a time: every look while it is under way waits for that one.
function readPartitionsOnce(
  nowMs: number,
): Promise<Array<ClickhousePartitionFootprint> | null> {
  if (!partitionsReading) {
    const reading: Promise<Array<ClickhousePartitionFootprint> | null> =
      readPartitionsFromClickhouse(nowMs);
    const forget: () => void = (): void => {
      if (partitionsReading === reading) {
        partitionsReading = null;
      }
    };

    partitionsReading = reading;
    reading.then(forget, forget);
  }

  return partitionsReading;
}

// The partitions a look has: none, while a first read is still under way.
interface ClickhousePartitionsRead {
  // Null when they could not be read, nor were within PARTITIONS_KEPT_ON_FAILURE_MS.
  partitions: Array<ClickhousePartitionFootprint> | null;
  isStillReading: boolean;
}

/*
 * The partitions of every disk: kept a while, and a while longer when a
 * read fails. Given `waitMs`, a read that takes longer is not waited for:
 * the ones kept are used, as when a read fails, and the read carries on
 * for the next look. With none kept, as on the first look after a start,
 * the disks are not forecast this time.
 */
async function readPartitions(
  nowMs: number,
  waitMs?: number,
): Promise<ClickhousePartitionsRead> {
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
    return { partitions: kept.partitions, isStillReading: false };
  }

  const keptOnFailure: Array<ClickhousePartitionFootprint> | null =
    kept &&
    keptForMs !== null &&
    keptForMs >= 0 &&
    keptForMs < PARTITIONS_KEPT_ON_FAILURE_MS
      ? kept.partitions
      : null;
  const read: Promise<ClickhousePartitionsRead> = readPartitionsOnce(
    nowMs,
  ).then(
    (
      partitions: Array<ClickhousePartitionFootprint> | null,
    ): ClickhousePartitionsRead => {
      return { partitions: partitions ?? keptOnFailure, isStillReading: false };
    },
  );

  if (waitMs === undefined) {
    return read;
  }

  let timer: ReturnType<typeof setTimeout> | null = null;

  try {
    return await Promise.race([
      read,
      new Promise<ClickhousePartitionsRead>(
        (resolve: (partitionsRead: ClickhousePartitionsRead) => void) => {
          timer = setTimeout(() => {
            logger.warn(
              keptOnFailure
                ? `ClickhouseDiskForecasts: ClickHouse's partitions were not read within ${waitMs}\u00A0ms; its disks are forecast from the last ones read.`
                : `ClickhouseDiskForecasts: ClickHouse's partitions were not read within ${waitMs}\u00A0ms; its disks are said without when they fill.`,
            );
            resolve({
              partitions: keptOnFailure,
              isStillReading: keptOnFailure === null,
            });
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
 * What the outlooks are read from: the partitions, and the disks' samples.
 * `waitMs`: how long to wait for the partitions at most (readPartitions).
 */
export async function readClickhouseDiskForecastReads(
  now: Date,
  waitMs?: number,
): Promise<ClickhouseDiskForecastReads> {
  const [partitionsRead, trends]: [
    ClickhousePartitionsRead,
    Map<string, Array<InstanceCapacityTrendPoint>>,
  ] = await Promise.all([
    readPartitions(now.getTime(), waitMs),
    readInstanceCapacityTrendsOrNone({
      now: now,
      checks: [InstanceCapacityCheck.ClickhouseDisk],
    }),
  ]);

  return {
    partitions: partitionsRead.partitions,
    trends: trends,
    ...(partitionsRead.isStillReading ? { isStillReading: true } : {}),
  };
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

/*
 * Each disk's outlook, keyed by getClickhouseDiskScope: none while a first
 * read of the partitions is still under way, rather than one from too
 * little.
 */
export function getClickhouseDiskOutlooks(data: {
  disks: Array<ClickhouseDiskForecastInput>;
  reads: ClickhouseDiskForecastReads;
  now: Date;
}): Map<string, ClickhouseDiskOutlook> {
  if (data.reads.isStillReading) {
    return new Map();
  }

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
 * How long the doctor waits for ClickHouse's partitions. `npm run doctor`
 * gives its whole answer ten seconds, and a read on a slow ClickHouse can
 * take longer. The disks are then forecast from the last partitions read,
 * as when a read fails, so a disk forecast to fill soon is not said to
 * have room for one look: OneUptime Health's record, which keeps the
 * doctor's answer every five minutes (#12786), would close its finding and
 * open it again. The read carries on, for the next look.
 */
export const CLICKHOUSE_DISK_OUTLOOKS_DOCTOR_WAIT_MS: number = 3 * 1000;

/*
 * Each disk's outlook, read: none for a disk whose forecast could not be
 * read. `waitMs`: how long to wait for ClickHouse's partitions at most
 * (readPartitions).
 */
export async function readClickhouseDiskOutlooks(data: {
  disks: Array<ClickhouseDiskForecastInput>;
  now: Date;
  waitMs?: number | undefined;
}): Promise<Map<string, ClickhouseDiskOutlook>> {
  if (data.disks.length === 0) {
    return new Map();
  }

  try {
    return getClickhouseDiskOutlooks({
      disks: data.disks,
      reads: await readClickhouseDiskForecastReads(data.now, data.waitMs),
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
