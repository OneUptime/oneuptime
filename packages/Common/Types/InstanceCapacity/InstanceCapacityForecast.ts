import {
  DAY_IN_MS,
  GrowthForecast,
  GrowthSample,
  getGrowthForecastAtRate,
  getGrowthForecastDate,
  getMedianDailyChange,
} from "../Capacity/GrowthForecast";
import { JSONObject } from "../JSON";

/*
 * WHERE EACH OF THIS SERVER'S LIMITS IS HEADING (#12799).
 *
 * The Workers' capacity job keeps how close the server was to each of its
 * limits once an hour (InstanceCapacitySample), for 400 days. From them,
 * OneUptime Health > Capacity draws each limit's last 30 days, and says
 * when it runs out at its growth: the median of its changes from one day
 * to the next over the last two weeks (Capacity/GrowthForecast), which one
 * burst or one cleanup cannot swing. ClickHouse's disks are also forecast
 * from what a day of telemetry takes on them and how long it stays
 * (ClickhouseGrowth), which needs no history kept: that is said once it has
 * three days of partitions to read, and the samples' until then. A disk forecast to fill within two weeks is near its limit
 * however full it is now, and within three days critical.
 *
 * Pure, with no Node or browser APIs.
 */

// How far back a limit's trend goes, and the stretch each of its points is the last sample of.
export const INSTANCE_CAPACITY_TREND_DAYS: number = 30;
export const INSTANCE_CAPACITY_TREND_POINT_MS: number = 6 * 60 * 60 * 1000;

/*
 * The job runs every five minutes and keeps a sample of a limit once the
 * last is this old: one an hour.
 */
export const INSTANCE_CAPACITY_SAMPLE_EVERY_MS: number = 55 * 60 * 1000;

// How long samples are kept.
export const INSTANCE_CAPACITY_SAMPLES_KEPT_DAYS: number = 400;

/*
 * The daily changes a forecast is the median of: the last two weeks, and
 * at least three of them, so a server a day or two old says it has not
 * enough history rather than a number.
 */
export const INSTANCE_CAPACITY_FORECAST_DAYS: number = 14;
export const INSTANCE_CAPACITY_FORECAST_MINIMUM_CHANGES: number = 3;

/*
 * ClickHouse's disk: near its limit once forecast to fill within two
 * weeks, healthy again (by its forecast) from three, and critical within
 * three days.
 */
export const CLICKHOUSE_DISK_FORECAST_NEAR_LIMIT_DAYS: number = 14;
export const CLICKHOUSE_DISK_FORECAST_HEALTHY_FROM_DAYS: number = 21;
export const CLICKHOUSE_DISK_FORECAST_CRITICAL_DAYS: number = 3;

/*
 * What of a check a sample is of (its scope): a ClickHouse disk by its
 * node and its name, as the doctor names it; a Valkey by which it is; a
 * queue by its name; a global probe by its id; PostgreSQL's connections,
 * of which there is one.
 */
export function getClickhouseDiskScope(host: string, diskName: string): string {
  return [host, diskName].filter(Boolean).join(" ");
}

export const POSTGRES_CONNECTIONS_SCOPE: string = "postgres";

// PostgreSQL's volume (#12766): one a server.
export const POSTGRES_DISK_SCOPE: string = "postgres-volume";

// One point of a limit's trend: the last sample of its stretch.
export interface InstanceCapacityTrendPoint {
  // Milliseconds since 1970.
  time: number;
  value: number;
  // Where its limit was, in the same unit; null when it had none.
  limit: number | null;
}

// What a forecast was read from.
export enum InstanceCapacityForecastBasis {
  // What a day of telemetry takes on a ClickHouse disk, and how long it stays.
  Partitions = "partitions",
  // The hourly samples' daily changes.
  Samples = "samples",
}

// When a limit runs out, and at what rate.
export type InstanceCapacityForecast = GrowthForecast & {
  // How much it grows a day, in its own unit; null when not known.
  perDay: number | null;
  basis: InstanceCapacityForecastBasis | null;
  // When it reaches its limit (ISO), for "days".
  fullAt?: string | undefined;
  /*
   * ClickHouse's disks: what the disk's use settles at, at its rate and
   * its retention; null when it does not settle, or cannot be told.
   */
  settlesAt?: number | null | undefined;
};

/*
 * The days until a forecast's limit: 0 when there already, null when it
 * does not run out or cannot be told.
 */
export function getInstanceCapacityForecastDays(
  forecast: InstanceCapacityForecast | null | undefined,
): number | null {
  if (!forecast) {
    return null;
  }

  if (forecast.state === "full") {
    return 0;
  }

  return forecast.state === "days" ? forecast.days : null;
}

// A growth forecast with what it was read from, and when it runs out.
export function toInstanceCapacityForecast(data: {
  growth: GrowthForecast;
  perDay: number | null;
  basis: InstanceCapacityForecastBasis | null;
  now: Date;
  settlesAt?: number | null | undefined;
}): InstanceCapacityForecast {
  const fullAt: Date | null =
    data.growth.state === "days"
      ? getGrowthForecastDate(data.growth, data.now)
      : null;

  return {
    ...data.growth,
    perDay: data.perDay,
    basis: data.basis,
    ...(fullAt ? { fullAt: fullAt.toISOString() } : {}),
    ...(data.settlesAt !== undefined ? { settlesAt: data.settlesAt } : {}),
  };
}

/*
 * A limit's forecast from its trend: the median of the changes from one
 * day to the next, each day read as its last point, over the last
 * INSTANCE_CAPACITY_FORECAST_DAYS, from what is used now to its limit.
 */
export function getInstanceCapacitySampleForecast(data: {
  trend: Array<InstanceCapacityTrendPoint>;
  current: number;
  limit: number | null;
  now: Date;
}): InstanceCapacityForecast {
  const perDay: number | null = getMedianDailyChange({
    samples: data.trend.map(
      (point: InstanceCapacityTrendPoint): GrowthSample => {
        return { time: point.time, value: point.value };
      },
    ),
    now: data.now.getTime(),
    days: INSTANCE_CAPACITY_FORECAST_DAYS,
    minimumChanges: INSTANCE_CAPACITY_FORECAST_MINIMUM_CHANGES,
  });

  return toInstanceCapacityForecast({
    growth: getGrowthForecastAtRate({
      current: data.current,
      capacity: data.limit,
      perDay: perDay,
    }),
    perDay: perDay,
    basis: perDay === null ? null : InstanceCapacityForecastBasis.Samples,
    now: data.now,
  });
}

/*
 * The points of a trend no older than INSTANCE_CAPACITY_TREND_DAYS before
 * `now`, a point a stretch: the last sample of each, oldest first.
 */
export function getInstanceCapacityTrend(data: {
  samples: Array<InstanceCapacityTrendPoint>;
  now: Date;
}): Array<InstanceCapacityTrendPoint> {
  const from: number =
    data.now.getTime() - INSTANCE_CAPACITY_TREND_DAYS * DAY_IN_MS;
  const byStretch: Map<number, InstanceCapacityTrendPoint> = new Map();

  for (const sample of data.samples) {
    if (
      !Number.isFinite(sample.time) ||
      !Number.isFinite(sample.value) ||
      sample.time < from ||
      sample.time > data.now.getTime()
    ) {
      continue;
    }

    const stretch: number = Math.floor(
      sample.time / INSTANCE_CAPACITY_TREND_POINT_MS,
    );
    const last: InstanceCapacityTrendPoint | undefined = byStretch.get(stretch);

    if (!last || sample.time >= last.time) {
      byStretch.set(stretch, sample);
    }
  }

  return Array.from(byStretch.values()).sort(
    (
      first: InstanceCapacityTrendPoint,
      second: InstanceCapacityTrendPoint,
    ): number => {
      return first.time - second.time;
    },
  );
}

// A point's share of its limit, in percent; null when it has none.
export function getInstanceCapacityTrendPercent(
  point: InstanceCapacityTrendPoint,
): number | null {
  return point.limit !== null && point.limit > 0
    ? (point.value / point.limit) * 100
    : null;
}

const isFiniteNumber: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value);
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

// A forecast as the API wrote it, read strictly: null when it is not one.
export function parseInstanceCapacityForecast(
  value: unknown,
): InstanceCapacityForecast | null {
  if (!isObject(value)) {
    return null;
  }

  let growth: GrowthForecast;

  switch (value["state"]) {
    case "full":
      growth = { state: "full" };
      break;
    case "days":
      if (!isFiniteNumber(value["days"]) || value["days"] < 0) {
        return null;
      }
      growth = { state: "days", days: value["days"] };
      break;
    case "not-growing":
      growth = { state: "not-growing" };
      break;
    case "not-enough-history":
      growth = { state: "not-enough-history" };
      break;
    default:
      return null;
  }

  const basis: unknown = value["basis"];
  const fullAt: unknown = value["fullAt"];
  const settlesAt: unknown = value["settlesAt"];
  const forecast: InstanceCapacityForecast = {
    ...growth,
    perDay: isFiniteNumber(value["perDay"]) ? value["perDay"] : null,
    basis: (
      Object.values(InstanceCapacityForecastBasis) as Array<unknown>
    ).includes(basis)
      ? (basis as InstanceCapacityForecastBasis)
      : null,
  };

  if (
    growth.state === "days" &&
    typeof fullAt === "string" &&
    !Number.isNaN(Date.parse(fullAt))
  ) {
    forecast.fullAt = fullAt;
  }

  if (isFiniteNumber(settlesAt) && settlesAt >= 0) {
    forecast.settlesAt = settlesAt;
  }

  return forecast;
}

// A trend as the API wrote it: the points it can read, oldest first.
export function parseInstanceCapacityTrend(
  value: unknown,
): Array<InstanceCapacityTrendPoint> | null {
  if (!Array.isArray(value)) {
    return null;
  }

  const points: Array<InstanceCapacityTrendPoint> = [];

  for (const item of value as Array<unknown>) {
    if (
      !isObject(item) ||
      !isFiniteNumber(item["time"]) ||
      !isFiniteNumber(item["value"])
    ) {
      continue;
    }

    points.push({
      time: item["time"],
      value: item["value"],
      limit: isFiniteNumber(item["limit"]) ? item["limit"] : null,
    });
  }

  return points.sort(
    (
      first: InstanceCapacityTrendPoint,
      second: InstanceCapacityTrendPoint,
    ): number => {
      return first.time - second.time;
    },
  );
}
