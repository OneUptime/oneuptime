import Redis, { ClientType } from "../../Infrastructure/Redis";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";
import ProbePendingWorkUtil, {
  ProbePendingWorkFeature,
  ProbePendingWorkFlags,
} from "../../../Types/Probe/ProbePendingWork";

/*
 * Lightweight Redis-backed per-probe pending-work hints returned in
 * POST /alive (#11745).
 *
 * Zero Postgres queries on /alive: reads a single small Redis hash per probe
 * (with a 5-second process-local L1 cache and a strict 250ms timeout). Fails
 * open by returning null whenever Redis is disconnected, times out, or has no
 * recorded hints for the probe — in which case /alive answers empty `{}` and
 * probes continue polling normally.
 */
export const PROBE_PENDING_WORK_KEY_PREFIX: string = "probe-pending-work:";
export const PROBE_PENDING_WORK_TTL_SECONDS: number = 5 * 60;
const LOCAL_CACHE_TTL_MS: number = 5 * 1000;
const MAX_LOCAL_CACHE_ENTRIES: number = 50000;
const REDIS_OP_TIMEOUT_MS: number = 250;

interface LocalHintEntry {
  hints: ProbePendingWorkFlags | null;
  expiresAtMs: number;
}

export default class ProbePendingWorkHints {
  private static localCache: OldestKeyMap<string, LocalHintEntry> =
    new OldestKeyMap();

  public static clearLocalCache(): void {
    ProbePendingWorkHints.localCache.clear();
  }

  private static keyFor(probeId: ObjectID | string): string {
    return `${PROBE_PENDING_WORK_KEY_PREFIX}${probeId.toString()}`;
  }

  private static async withTimeout<T>(operation: Promise<T>): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timeout: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (err: Error) => void) => {
        timer = setTimeout(() => {
          reject(new Error("ProbePendingWorkHints Redis operation timed out"));
        }, REDIS_OP_TIMEOUT_MS);
      },
    );

    try {
      return await Promise.race([operation, timeout]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  private static setLocalCache(
    probeIdStr: string,
    hints: ProbePendingWorkFlags | null,
    nowMs: number,
  ): void {
    if (
      !ProbePendingWorkHints.localCache.has(probeIdStr) &&
      ProbePendingWorkHints.localCache.size >= MAX_LOCAL_CACHE_ENTRIES
    ) {
      for (const [key, entry] of ProbePendingWorkHints.localCache) {
        if (nowMs >= entry.expiresAtMs) {
          ProbePendingWorkHints.localCache.delete(key);
        }
      }

      if (ProbePendingWorkHints.localCache.size >= MAX_LOCAL_CACHE_ENTRIES) {
        const oldestKey: string | undefined =
          ProbePendingWorkHints.localCache.oldestKey();
        if (oldestKey !== undefined) {
          ProbePendingWorkHints.localCache.delete(oldestKey);
        }
      }
    }

    ProbePendingWorkHints.localCache.set(probeIdStr, {
      hints: hints ? { ...hints } : null,
      expiresAtMs: nowMs + LOCAL_CACHE_TTL_MS,
    });
  }

  /*
   * Records whether a probe poll or work creation observed pending work for
   * a given feature. Best-effort and never throws.
   */
  public static async recordPollOutcome(
    probeId: ObjectID | string,
    feature: ProbePendingWorkFeature,
    hasWork: boolean,
  ): Promise<void> {
    const probeIdStr: string = probeId.toString();
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    try {
      const redisKey: string = ProbePendingWorkHints.keyFor(probeIdStr);
      await ProbePendingWorkHints.withTimeout(
        Promise.all([
          client.hset(redisKey, feature, hasWork ? "1" : "0"),
          client.expire(redisKey, PROBE_PENDING_WORK_TTL_SECONDS),
        ]),
      );

      // Update local cache entry if present so same-pod /alive sees it immediately.
      const existing: LocalHintEntry | undefined =
        ProbePendingWorkHints.localCache.get(probeIdStr);
      if (existing) {
        const nextHints: ProbePendingWorkFlags = {
          ...(existing.hints || {}),
          [feature]: hasWork,
        };
        ProbePendingWorkHints.setLocalCache(probeIdStr, nextHints, Date.now());
      }
    } catch (err) {
      logger.debug(
        `ProbePendingWorkHints.recordPollOutcome failed for ${probeIdStr}/${feature}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  public static async markPending(
    probeId: ObjectID | string,
    feature: ProbePendingWorkFeature,
  ): Promise<void> {
    await ProbePendingWorkHints.recordPollOutcome(probeId, feature, true);
  }

  /*
   * Reads optional pending-work hints for a probe during POST /alive.
   * Returns null when Redis is unavailable or no hints are recorded (fail-open).
   */
  public static async getHintsForProbe(
    probeId: ObjectID | string,
  ): Promise<ProbePendingWorkFlags | null> {
    const probeIdStr: string = probeId.toString();
    const nowMs: number = Date.now();
    const cached: LocalHintEntry | undefined =
      ProbePendingWorkHints.localCache.get(probeIdStr);

    if (cached) {
      if (nowMs < cached.expiresAtMs) {
        return cached.hints ? { ...cached.hints } : null;
      }
      ProbePendingWorkHints.localCache.delete(probeIdStr);
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    try {
      const raw: Record<string, string> | null =
        await ProbePendingWorkHints.withTimeout(
          client.hgetall(ProbePendingWorkHints.keyFor(probeIdStr)),
        );

      if (!raw || Object.keys(raw).length === 0) {
        ProbePendingWorkHints.setLocalCache(probeIdStr, null, nowMs);
        return null;
      }

      const hints: ProbePendingWorkFlags = {};
      let count: number = 0;

      for (const [key, value] of Object.entries(raw)) {
        if (ProbePendingWorkUtil.isFeature(key)) {
          hints[key] = value === "1" || value === "true";
          count++;
        }
      }

      const result: ProbePendingWorkFlags | null = count > 0 ? hints : null;
      ProbePendingWorkHints.setLocalCache(probeIdStr, result, nowMs);
      return result ? { ...result } : null;
    } catch (err) {
      logger.debug(
        `ProbePendingWorkHints.getHintsForProbe failed for ${probeIdStr}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return null;
    }
  }
}
