import InstanceCapacitySample from "../../../Models/DatabaseModels/InstanceCapacitySample";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import InstanceCapacitySampleService from "../../Services/InstanceCapacitySampleService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import { DAY_IN_MS } from "../../../Types/Capacity/GrowthForecast";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import InstanceCapacityUtil, {
  InstanceCapacityCheck,
  InstanceCapacityFacts,
  InstanceCapacityResult,
  QUEUE_BACKLOG_NEAR_LIMIT_MS,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import {
  INSTANCE_CAPACITY_SAMPLE_EVERY_MS,
  INSTANCE_CAPACITY_SAMPLES_KEPT_DAYS,
  INSTANCE_CAPACITY_TREND_DAYS,
  INSTANCE_CAPACITY_TREND_POINT_MS,
  InstanceCapacityForecast,
  InstanceCapacityTrendPoint,
  POSTGRES_CONNECTIONS_SCOPE,
  POSTGRES_DISK_SCOPE,
  getClickhouseDiskScope,
  getInstanceCapacitySampleForecast,
} from "../../../Types/InstanceCapacity/InstanceCapacityForecast";

/*
 * HOW CLOSE THIS SERVER WAS TO EACH OF ITS LIMITS, AN HOUR AT A TIME
 * (#12799).
 *
 * The Workers' capacity job reads every limit every five minutes
 * (InstanceCapacity) and keeps what it read here once an hour: one row a
 * ClickHouse disk, a Valkey, a queue, PostgreSQL's connections and a
 * connected global probe (InstanceCapacitySample). Rows older than 400
 * days are deleted as it goes. A few thousand rows a month, so OneUptime
 * Health > Capacity reads a limit's last 30 days in one small query, the
 * last sample of each six hours.
 *
 * Every write and read here is the job's or a master admin's page's own:
 * one that fails is logged and costs a sample or a trend, never an email
 * or a check.
 */

// A limit as one sample keeps it.
export interface InstanceCapacitySampleReading {
  check: InstanceCapacityCheck;
  scope: string;
  value: number;
  // Null: it had none, as a Valkey with no maxmemory.
  limit: number | null;
}

// How many old samples one delete takes, and how many deletes one run makes.
const DELETE_BATCH_SIZE: number = 1000;
const DELETE_BATCHES_A_RUN: number = 10;

const isCount: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
};

// One series: a check's samples of one scope.
export function getInstanceCapacitySeriesKey(
  check: string,
  scope: string,
): string {
  return `${check}\n${scope}`;
}

/*
 * What the facts say of each limit, one reading a scope: what was read,
 * against where its limit is. A part that could not be read keeps no
 * sample, so its trend has a gap rather than a zero.
 */
export function getInstanceCapacitySampleReadings(
  facts: InstanceCapacityFacts,
): Array<InstanceCapacitySampleReading> {
  const readings: Array<InstanceCapacitySampleReading> = [];

  for (const valkey of facts.valkey) {
    if (isCount(valkey.usedBytes) && isCount(valkey.maxBytes)) {
      readings.push({
        check: InstanceCapacityCheck.ValkeyMemory,
        scope: valkey.instance,
        value: valkey.usedBytes,
        limit: valkey.maxBytes > 0 ? valkey.maxBytes : null,
      });
    }
  }

  for (const queue of facts.queues) {
    if (isCount(queue.oldestWaitingMs)) {
      readings.push({
        check: InstanceCapacityCheck.QueueBacklog,
        scope: queue.queue,
        value: queue.oldestWaitingMs,
        limit: QUEUE_BACKLOG_NEAR_LIMIT_MS,
      });
    }
  }

  if (
    facts.postgres &&
    isCount(facts.postgres.inUse) &&
    isCount(facts.postgres.max) &&
    facts.postgres.max > 0
  ) {
    readings.push({
      check: InstanceCapacityCheck.PostgresConnections,
      scope: POSTGRES_CONNECTIONS_SCOPE,
      value: facts.postgres.inUse,
      limit: facts.postgres.max,
    });
  }

  // PostgreSQL's disk, where the install tells its size (#12766).
  if (
    facts.postgresDisk &&
    isCount(facts.postgresDisk.usedBytes) &&
    isCount(facts.postgresDisk.totalBytes) &&
    facts.postgresDisk.totalBytes > 0
  ) {
    readings.push({
      check: InstanceCapacityCheck.PostgresDisk,
      scope: POSTGRES_DISK_SCOPE,
      value: Math.min(
        facts.postgresDisk.usedBytes,
        facts.postgresDisk.totalBytes,
      ),
      limit: facts.postgresDisk.totalBytes,
    });
  }

  for (const disk of facts.clickhouseDisks || []) {
    if (isCount(disk.usedBytes) && isCount(disk.totalBytes)) {
      readings.push({
        check: InstanceCapacityCheck.ClickhouseDisk,
        scope: getClickhouseDiskScope(disk.host, disk.diskName),
        value: Math.min(disk.usedBytes, disk.totalBytes),
        limit: disk.totalBytes > 0 ? disk.totalBytes : null,
      });
    }
  }

  for (const probe of facts.probes || []) {
    if (isCount(probe.late) && isCount(probe.monitors) && probe.monitors > 0) {
      readings.push({
        check: InstanceCapacityCheck.ProbeBacklog,
        scope: probe.probeId,
        value: Math.min(probe.late, probe.monitors),
        limit: InstanceCapacityUtil.getProbeNearLimitLateMonitors(
          probe.monitors,
        ),
      });
    }
  }

  // A scope's text as the column holds it.
  return readings.filter((reading: InstanceCapacitySampleReading): boolean => {
    return reading.scope.length > 0 && reading.scope.length <= 500;
  });
}

/*
 * Keeps a sample of each limit whose last one is older than
 * INSTANCE_CAPACITY_SAMPLE_EVERY_MS, and deletes those older than
 * INSTANCE_CAPACITY_SAMPLES_KEPT_DAYS. How many it kept.
 */
export async function recordInstanceCapacitySamples(data: {
  facts: InstanceCapacityFacts;
  now: Date;
}): Promise<number> {
  const readings: Array<InstanceCapacitySampleReading> =
    getInstanceCapacitySampleReadings(data.facts);

  const recent: Array<InstanceCapacitySample> =
    await InstanceCapacitySampleService.findBy({
      query: {
        sampledAt: QueryHelper.greaterThan(
          new Date(data.now.getTime() - INSTANCE_CAPACITY_SAMPLE_EVERY_MS),
        ),
      },
      select: {
        check: true,
        scope: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

  const sampled: Set<string> = new Set(
    recent.map((sample: InstanceCapacitySample): string => {
      return getInstanceCapacitySeriesKey(
        sample.check || "",
        sample.scope || "",
      );
    }),
  );

  const items: Array<InstanceCapacitySample> = readings
    .filter((reading: InstanceCapacitySampleReading): boolean => {
      return !sampled.has(
        getInstanceCapacitySeriesKey(reading.check, reading.scope),
      );
    })
    .map((reading: InstanceCapacitySampleReading): InstanceCapacitySample => {
      const sample: InstanceCapacitySample = new InstanceCapacitySample();

      sample.check = reading.check;
      sample.scope = reading.scope;
      sample.value = reading.value;

      if (reading.limit !== null) {
        sample.limit = reading.limit;
      }

      sample.sampledAt = data.now;

      return sample;
    });

  if (items.length > 0) {
    await InstanceCapacitySampleService.createMany({
      items: items,
      props: {
        isRoot: true,
      },
    });

    await deleteOldInstanceCapacitySamples(data.now);
  }

  return items.length;
}

// Deletes the samples older than INSTANCE_CAPACITY_SAMPLES_KEPT_DAYS, a batch at a time.
export async function deleteOldInstanceCapacitySamples(
  now: Date,
): Promise<number> {
  const before: Date = new Date(
    now.getTime() - INSTANCE_CAPACITY_SAMPLES_KEPT_DAYS * DAY_IN_MS,
  );
  let deleted: number = 0;

  for (let batch: number = 0; batch < DELETE_BATCHES_A_RUN; batch++) {
    const count: number = await InstanceCapacitySampleService.deleteBy({
      query: {
        sampledAt: QueryHelper.lessThan(before),
      },
      limit: DELETE_BATCH_SIZE,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    deleted += count;

    if (count < DELETE_BATCH_SIZE) {
      break;
    }
  }

  return deleted;
}

/*
 * Each series' trend over the last INSTANCE_CAPACITY_TREND_DAYS: the last
 * sample of each INSTANCE_CAPACITY_TREND_POINT_MS, oldest first, keyed by
 * getInstanceCapacitySeriesKey. Only `checks`' series when given. Empty
 * while PostgreSQL is not connected.
 */
export async function readInstanceCapacityTrends(data: {
  now: Date;
  checks?: Array<InstanceCapacityCheck> | undefined;
}): Promise<Map<string, Array<InstanceCapacityTrendPoint>>> {
  const trends: Map<string, Array<InstanceCapacityTrendPoint>> = new Map();
  const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
    PostgresAppInstance.getDataSource();

  if (!dataSource || !dataSource.isInitialized) {
    return trends;
  }

  const from: Date = new Date(
    data.now.getTime() - INSTANCE_CAPACITY_TREND_DAYS * DAY_IN_MS,
  );
  const checks: Array<string> | null =
    data.checks && data.checks.length > 0 ? [...data.checks] : null;

  // The last sample of each stretch of each series (DISTINCT ON keeps the first of each, by its ORDER BY).
  const rows: unknown = await dataSource.query(
    `SELECT DISTINCT ON ("check", "scope", floor(extract(epoch FROM "sampledAt") * 1000 / $3))
      "check", "scope", "value", "limit", "sampledAt"
    FROM "InstanceCapacitySample"
    WHERE "sampledAt" >= $1 AND "sampledAt" <= $2 AND "deletedAt" IS NULL
      AND ($4::text[] IS NULL OR "check" = ANY($4::text[]))
    ORDER BY "check", "scope", floor(extract(epoch FROM "sampledAt") * 1000 / $3), "sampledAt" DESC`,
    [from, data.now, INSTANCE_CAPACITY_TREND_POINT_MS, checks],
  );

  for (const row of Array.isArray(rows) ? rows : []) {
    const record: Record<string, unknown> = row as Record<string, unknown>;
    const time: number = new Date(record["sampledAt"] as string).getTime();
    const value: number = Number(record["value"]);
    const limit: number | null =
      record["limit"] === null || record["limit"] === undefined
        ? null
        : Number(record["limit"]);

    if (!Number.isFinite(time) || !Number.isFinite(value)) {
      continue;
    }

    const key: string = getInstanceCapacitySeriesKey(
      String(record["check"] || ""),
      String(record["scope"] || ""),
    );
    const points: Array<InstanceCapacityTrendPoint> = trends.get(key) || [];

    points.push({
      time: time,
      value: value,
      limit: limit !== null && Number.isFinite(limit) ? limit : null,
    });
    trends.set(key, points);
  }

  for (const points of trends.values()) {
    points.sort(
      (
        first: InstanceCapacityTrendPoint,
        second: InstanceCapacityTrendPoint,
      ): number => {
        return first.time - second.time;
      },
    );
  }

  return trends;
}

/*
 * A result with the last 30 days of what it describes, and when that
 * reaches its limit at the growth they show. ClickHouse's disk keeps the
 * forecast it was judged by (ClickhouseDiskForecasts); a limit there is
 * none of, as a Valkey with no maxmemory, has a trend and no forecast. A
 * result that describes nothing, as an Unknown one, is as it was.
 */
export function withInstanceCapacityOutlook(data: {
  result: InstanceCapacityResult;
  trends: Map<string, Array<InstanceCapacityTrendPoint>>;
  now: Date;
}): InstanceCapacityResult {
  const scope: string | null = InstanceCapacityUtil.getScope(data.result);
  const current: { value: number; limit: number | null } | null =
    InstanceCapacityUtil.getCurrentValue(data.result);

  if (scope === null || current === null) {
    return data.result;
  }

  const trend: Array<InstanceCapacityTrendPoint> =
    data.trends.get(getInstanceCapacitySeriesKey(data.result.check, scope)) ||
    [];
  const forecast: InstanceCapacityForecast | undefined =
    data.result.forecast ??
    (current.limit !== null
      ? getInstanceCapacitySampleForecast({
          trend: trend,
          current: current.value,
          limit: current.limit,
          now: data.now,
        })
      : undefined);

  return {
    ...data.result,
    ...(forecast ? { forecast: forecast } : {}),
    trend: trend,
  };
}

/*
 * The trends, or none when they cannot be read: a page still says how
 * close each limit is now.
 */
export async function readInstanceCapacityTrendsOrNone(data: {
  now: Date;
  checks?: Array<InstanceCapacityCheck> | undefined;
}): Promise<Map<string, Array<InstanceCapacityTrendPoint>>> {
  try {
    return await readInstanceCapacityTrends(data);
  } catch (err) {
    logger.warn(
      "InstanceCapacity: could not read the capacity samples; the trends and forecasts are left out.",
    );
    logger.warn(err);
    return new Map();
  }
}
