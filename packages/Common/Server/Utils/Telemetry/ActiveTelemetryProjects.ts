import InMemoryTTLCache from "../../Infrastructure/InMemoryTTLCache";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";

export const ACTIVE_TELEMETRY_PROJECTS_KEY_PREFIX: string =
  "telemetry:active-projects:b:";
export const ACTIVE_TELEMETRY_PROJECTS_BUCKET_MS: number = 15 * 60 * 1000;
export const ACTIVE_TELEMETRY_PROJECTS_BUCKET_TTL_SECONDS: number = 60 * 60;
export const ACTIVE_TELEMETRY_PROJECTS_MEMO_TTL_MS: number = 5 * 60 * 1000;
const MAX_MEMO_ENTRIES: number = 50_000;
const MAX_BUCKETS_PER_READ: number = 8;

const UUID_REGEX: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/*
 * Lightweight Redis-backed tracker of projects that recently ingested
 * telemetry (traces / metrics).
 *
 * Replaces full-cluster `SELECT DISTINCT projectId FROM SpanItemV3 /
 * MetricItemV3` scans without a `projectId` filter in
 * ComputeServiceDependencies.findProjectsWithRecentTelemetry (#11741).
 *
 * Write path (ingest):
 *  - An in-process 5-minute memo keyed on (15-min bucket, projectId) bounds
 *    Redis writes to at most one SADD + EXPIRE per project per 5 minutes per
 *    ingest pod.
 *  - Best-effort and non-blocking: never throws or delays telemetry ingest.
 *
 * Read path (workers):
 *  - Reads the union of 15-minute Redis sets covering [startTime, endTime]
 *    in a single round-trip.
 *  - Returns `null` when Redis is disconnected, errors, or has no tracked
 *    entries yet (e.g., cold start / Redis restart / unit tests), letting
 *    the caller fall back cleanly to ClickHouse.
 */
export default class ActiveTelemetryProjects {
  private static readonly memo: InMemoryTTLCache<boolean> =
    new InMemoryTTLCache<boolean>(MAX_MEMO_ENTRIES);

  public static getBucketId(timestampMs: number): number {
    return Math.floor(timestampMs / ACTIVE_TELEMETRY_PROJECTS_BUCKET_MS);
  }

  public static getBucketKey(bucketId: number): string {
    return `${ACTIVE_TELEMETRY_PROJECTS_KEY_PREFIX}${bucketId}`;
  }

  public static markActive(
    projectId: ObjectID | string | null | undefined,
    nowMs: number = Date.now(),
  ): void {
    if (!projectId) {
      return;
    }

    const projectIdStr: string = projectId.toString().trim();
    if (!projectIdStr) {
      return;
    }

    const bucketId: number = ActiveTelemetryProjects.getBucketId(nowMs);
    const memoKey: string = `${bucketId}:${projectIdStr}`;

    if (ActiveTelemetryProjects.memo.get(memoKey)) {
      return;
    }

    const client: ClientType | null = Redis.getClient();
    if (!client || !Redis.isConnected()) {
      return;
    }

    ActiveTelemetryProjects.memo.set(
      memoKey,
      true,
      ACTIVE_TELEMETRY_PROJECTS_MEMO_TTL_MS,
    );

    const redisKey: string = ActiveTelemetryProjects.getBucketKey(bucketId);

    void ActiveTelemetryProjects.writeToRedis(
      client,
      redisKey,
      projectIdStr,
    ).catch((err: unknown) => {
      ActiveTelemetryProjects.memo.delete(memoKey);
      logger.debug(
        `ActiveTelemetryProjects: failed to mark project ${projectIdStr} active: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    });
  }

  private static async writeToRedis(
    client: ClientType,
    redisKey: string,
    projectIdStr: string,
  ): Promise<void> {
    if (typeof client.pipeline === "function") {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();
      pipeline.sadd(redisKey, projectIdStr);
      pipeline.expire(redisKey, ACTIVE_TELEMETRY_PROJECTS_BUCKET_TTL_SECONDS);
      await pipeline.exec();
      return;
    }

    await client.sadd(redisKey, projectIdStr);
    await client.expire(redisKey, ACTIVE_TELEMETRY_PROJECTS_BUCKET_TTL_SECONDS);
  }

  public static async getActiveProjectIds(options: {
    startTime: Date;
    endTime: Date;
    maxProjects: number;
  }): Promise<Array<string> | null> {
    const client: ClientType | null = Redis.getClient();
    if (!client || !Redis.isConnected()) {
      return null;
    }

    const startBucket: number = ActiveTelemetryProjects.getBucketId(
      options.startTime.getTime(),
    );
    const endBucket: number = ActiveTelemetryProjects.getBucketId(
      options.endTime.getTime(),
    );

    if (
      endBucket < startBucket ||
      endBucket - startBucket + 1 > MAX_BUCKETS_PER_READ
    ) {
      return null;
    }

    const keys: Array<string> = [];
    for (let bucket: number = startBucket; bucket <= endBucket; bucket++) {
      keys.push(ActiveTelemetryProjects.getBucketKey(bucket));
    }

    try {
      const rawMembers: Array<string> =
        keys.length === 1
          ? await client.smembers(keys[0]!)
          : await client.sunion(...keys);

      if (!Array.isArray(rawMembers) || rawMembers.length === 0) {
        return null;
      }

      const uniqueValid: Array<string> = [];
      const seen: Set<string> = new Set();

      for (const member of rawMembers) {
        if (
          typeof member === "string" &&
          UUID_REGEX.test(member) &&
          !seen.has(member)
        ) {
          seen.add(member);
          uniqueValid.push(member);
          if (uniqueValid.length >= options.maxProjects) {
            break;
          }
        }
      }

      return uniqueValid.length > 0 ? uniqueValid : null;
    } catch (err) {
      logger.debug(
        `ActiveTelemetryProjects: failed to read active projects from Redis; falling back to ClickHouse: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return null;
    }
  }

  public static clearMemo(): void {
    ActiveTelemetryProjects.memo.clear();
  }
}
