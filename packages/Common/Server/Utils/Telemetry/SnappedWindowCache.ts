import crypto from "crypto";
import GlobalCache from "../../Infrastructure/GlobalCache";
import { JSONObject } from "../../../Types/JSON";
import { writeOwnValue } from "../../../Utils/LookupTable";
import logger from "../Logger";
import SingleFlight from "../SingleFlight";

export interface SnappedWindowBucket {
  bucketMs: number;
  ttlSeconds: number;
}

const ONE_HOUR_MS: number = 60 * 60 * 1000;
const TWENTY_FOUR_HOURS_MS: number = 24 * ONE_HOUR_MS;
const SEVEN_DAYS_MS: number = 7 * TWENTY_FOUR_HOURS_MS;

export default class SnappedWindowCache {
  /*
   * Quantize rolling-window timestamps into coarse buckets scaled to window
   * duration so concurrent viewers and auto-refresh bursts share cache slots
   * instead of missing on millisecond-exact `Date.now()` boundaries:
   *   <= 1h  -> 15s bucket, 15s TTL
   *   <= 24h -> 60s bucket, 30s TTL
   *   < 7d   -> 2m bucket,  45s TTL
   *   >= 7d  -> 5m bucket,  60s TTL
   */
  public static getBucketForWindow(
    startDate?: Date | number | undefined,
    endDate?: Date | number | undefined,
  ): SnappedWindowBucket {
    const startMs: number | null = SnappedWindowCache.toValidMs(startDate);
    const endMs: number | null = SnappedWindowCache.toValidMs(endDate);

    if (startMs === null || endMs === null) {
      return { bucketMs: 15_000, ttlSeconds: 15 };
    }

    const durationMs: number = Math.abs(endMs - startMs);

    if (durationMs <= ONE_HOUR_MS) {
      return { bucketMs: 15_000, ttlSeconds: 15 };
    }

    if (durationMs <= TWENTY_FOUR_HOURS_MS) {
      return { bucketMs: 60_000, ttlSeconds: 30 };
    }

    if (durationMs < SEVEN_DAYS_MS) {
      return { bucketMs: 120_000, ttlSeconds: 45 };
    }

    return { bucketMs: 300_000, ttlSeconds: 60 };
  }

  public static snapTimestampMs(timeMs: number, bucketMs: number): number {
    if (
      !Number.isFinite(timeMs) ||
      !Number.isFinite(bucketMs) ||
      bucketMs <= 0
    ) {
      return timeMs;
    }

    return Math.floor(timeMs / bucketMs) * bucketMs;
  }

  public static snapDateToIso(date: Date, bucketMs: number): string {
    const timeMs: number = date.getTime();
    if (!Number.isFinite(timeMs)) {
      return "Invalid Date";
    }

    return new Date(
      SnappedWindowCache.snapTimestampMs(timeMs, bucketMs),
    ).toISOString();
  }

  /*
   * Deterministic serialization for cache keys. Walks objects recursively
   * BEFORE `JSON.stringify` runs so `Date` instances are snapped to `bucketMs`
   * (avoiding `Date.prototype.toJSON` firing before a `JSON.stringify`
   * replacer sees the Date) and plain/class object keys are sorted.
   */
  public static stableSerialize(
    value: unknown,
    bucketMs?: number | undefined,
  ): string {
    return JSON.stringify(SnappedWindowCache.canonicalize(value, bucketMs));
  }

  public static hashKey(rawKey: string): string {
    return crypto.createHash("sha256").update(rawKey).digest("hex");
  }

  public static async getOrCompute<T extends JSONObject>(data: {
    namespace: string;
    key: string;
    ttlSeconds: number;
    work: () => Promise<T>;
    shouldCache?: ((result: T) => boolean) | undefined;
  }): Promise<T> {
    try {
      const cached: JSONObject | null = await GlobalCache.getJSONObject(
        data.namespace,
        data.key,
      );
      if (cached) {
        return cached as T;
      }
    } catch (err) {
      logger.debug(`${data.namespace} cache read failed`);
      logger.debug(err);
    }

    return await SingleFlight.run<T>(
      `${data.namespace}:${data.key}`,
      async (): Promise<T> => {
        const result: T = await data.work();

        if (!data.shouldCache || data.shouldCache(result)) {
          try {
            await GlobalCache.setJSON(data.namespace, data.key, result, {
              expiresInSeconds: data.ttlSeconds,
            });
          } catch (err) {
            logger.debug(`${data.namespace} cache write failed`);
            logger.debug(err);
          }
        }

        return result;
      },
    );
  }

  private static toValidMs(value: Date | number | undefined): number | null {
    if (value instanceof Date) {
      const ms: number = value.getTime();
      return Number.isFinite(ms) ? ms : null;
    }

    if (typeof value === "number" && Number.isFinite(value)) {
      return value;
    }

    return null;
  }

  private static canonicalize(
    value: unknown,
    bucketMs: number | undefined,
  ): unknown {
    if (value === null || value === undefined) {
      return value;
    }

    if (value instanceof Date) {
      return bucketMs && bucketMs > 0
        ? SnappedWindowCache.snapDateToIso(value, bucketMs)
        : value.toISOString();
    }

    if (Array.isArray(value)) {
      return value.map((item: unknown): unknown => {
        return SnappedWindowCache.canonicalize(item, bucketMs);
      });
    }

    if (value instanceof Set) {
      return Array.from(value.values()).map((item: unknown): unknown => {
        return SnappedWindowCache.canonicalize(item, bucketMs);
      });
    }

    if (value instanceof Map) {
      const sortedEntries: Array<[string, unknown]> = Array.from(
        value.entries(),
      )
        .map(([k, v]: [unknown, unknown]): [string, unknown] => {
          return [String(k), SnappedWindowCache.canonicalize(v, bucketMs)];
        })
        .sort(([a]: [string, unknown], [b]: [string, unknown]): number => {
          return a.localeCompare(b);
        });
      return Object.fromEntries(sortedEntries);
    }

    if (typeof value === "object") {
      const maybeToJson: unknown = (value as { toJSON?: unknown }).toJSON;
      if (typeof maybeToJson === "function") {
        const jsonValue: unknown = (
          value as { toJSON: () => unknown }
        ).toJSON();
        if (jsonValue !== value) {
          return SnappedWindowCache.canonicalize(jsonValue, bucketMs);
        }
      }

      const record: Record<string, unknown> = value as Record<string, unknown>;
      const sorted: Record<string, unknown> = {};
      for (const key of Object.keys(record).sort()) {
        const fieldValue: unknown = record[key];
        if (fieldValue === undefined) {
          continue;
        }
        writeOwnValue(
          sorted,
          key,
          SnappedWindowCache.canonicalize(fieldValue, bucketMs),
        );
      }
      return sorted;
    }

    return value;
  }
}
