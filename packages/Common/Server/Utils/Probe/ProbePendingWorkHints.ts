import Redis, { ClientType } from "../../Infrastructure/Redis";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";
import {
  ProbePendingWorkFeature,
  ProbePendingWorkFlags,
} from "../../../Types/Probe/ProbePendingWork";
import ProbePendingWorkState, {
  ProbePendingWork,
} from "./ProbePendingWorkState";

/*
 * Lightweight Redis-backed per-probe pending-work hints returned in
 * POST /alive (#11745).
 *
 * Zero Postgres queries on /alive: reads a single small Redis hash per probe
 * (with a 5-second process-local L1 cache and a strict 250ms timeout). Fails
 * open by returning null whenever Redis is disconnected, times out, or has no
 * recorded hints for the probe — in which case /alive answers empty `{}` and
 * probes continue polling normally.
 *
 * What the hash's fields mean, and how they are read, is ProbePendingWorkState.
 */
export const PROBE_PENDING_WORK_KEY_PREFIX: string = "probe-pending-work:";
export const PROBE_PENDING_WORK_TTL_SECONDS: number = 5 * 60;
const LOCAL_CACHE_TTL_MS: number = 5 * 1000;
const MAX_LOCAL_CACHE_ENTRIES: number = 50000;
const REDIS_OP_TIMEOUT_MS: number = 250;

interface LocalHintEntry {
  pendingWork: ProbePendingWork | null;
  expiresAtMs: number;
}

function copyPendingWork(
  pendingWork: ProbePendingWork | null,
): ProbePendingWork | null {
  return pendingWork
    ? { flags: { ...pendingWork.flags }, dueAtMs: { ...pendingWork.dueAtMs } }
    : null;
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
    pendingWork: ProbePendingWork | null,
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
      pendingWork: copyPendingWork(pendingWork),
      expiresAtMs: nowMs + LOCAL_CACHE_TTL_MS,
    });
  }

  /*
   * Records whether a probe poll or work creation observed pending work for
   * a given feature. Best-effort and never throws.
   *
   * `pollStartedAt` is when the poll started, before its claim read
   * anything (now, when not given); for a poll that found nothing,
   * `nextDueAt` is when the probe's next work of the feature comes due, if
   * it looked (see ProbePendingWorkState).
   */
  public static async recordPollOutcome(
    probeId: ObjectID | string,
    feature: ProbePendingWorkFeature,
    hasWork: boolean,
    options?:
      | {
          pollStartedAt?: Date | undefined;
          nextDueAt?: Date | null | undefined;
        }
      | undefined,
  ): Promise<void> {
    await ProbePendingWorkHints.writeFields({
      probeId: probeId,
      feature: feature,
      fields: ProbePendingWorkState.getPollOutcomeFields({
        feature: feature,
        hasWork: hasWork,
        pollStartedAtMs: (options?.pollStartedAt || new Date()).getTime(),
        nextDueAtMs: options?.nextDueAt ? options.nextDueAt.getTime() : null,
      }),
      what: "recordPollOutcome",
    });
  }

  // Writes a feature's fields to the probe's hash. Never throws.
  private static async writeFields(data: {
    probeId: ObjectID | string;
    feature: ProbePendingWorkFeature;
    fields: Array<string>;
    what: string;
  }): Promise<void> {
    const probeIdStr: string = data.probeId.toString();
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    try {
      const redisKey: string = ProbePendingWorkHints.keyFor(probeIdStr);

      await ProbePendingWorkHints.withTimeout(
        Promise.all([
          client.hset(redisKey, ...data.fields),
          client.expire(redisKey, PROBE_PENDING_WORK_TTL_SECONDS),
        ]),
      );

      // Read again from Redis next time, so same-pod /alive sees it at once.
      ProbePendingWorkHints.localCache.delete(probeIdStr);
    } catch (err) {
      logger.debug(
        `ProbePendingWorkHints.${data.what} failed for ${probeIdStr}/${data.feature}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  /*
   * Records that a poll of a periodic feature found nothing, with when the
   * probe's next work of it comes due: `readNextDueAt` reads that from the
   * claim's own table, by the claim's own rule. Meant to be called without
   * waiting for it, once the answer is on its way. A read that fails
   * records no due time, and the probe keeps its fallback poll. Never throws.
   */
  public static async recordEmptyPoll(data: {
    probeId: ObjectID | string;
    feature: ProbePendingWorkFeature;
    pollStartedAt: Date;
    readNextDueAt: () => Promise<Date | null>;
  }): Promise<void> {
    let nextDueAt: Date | null = null;

    try {
      nextDueAt = await data.readNextDueAt();
    } catch (err) {
      logger.debug(
        `ProbePendingWorkHints could not read the next due time of ${data.probeId.toString()}/${data.feature}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }

    await ProbePendingWorkHints.recordPollOutcome(
      data.probeId,
      data.feature,
      false,
      {
        pollStartedAt: data.pollStartedAt,
        nextDueAt: nextDueAt,
      },
    );
  }

  /*
   * Says work was just created for the probe - a Test Monitor, a ping, a
   * connection test, a device added - so a probe that was told it had none
   * polls for it at once (#12300). Call it once the work is saved: a poll
   * that started before then cannot clear it, however late its "nothing"
   * lands (ProbePendingWorkState.getMarkPendingFields). Never throws.
   */
  public static async markPending(
    probeId: ObjectID | string,
    feature: ProbePendingWorkFeature,
  ): Promise<void> {
    await ProbePendingWorkHints.writeFields({
      probeId: probeId,
      feature: feature,
      fields: ProbePendingWorkState.getMarkPendingFields({
        feature: feature,
        markedAtMs: Date.now(),
      }),
      what: "markPending",
    });
  }

  /*
   * markPending for work just saved, when it names a probe, without waiting
   * for Redis: the create's answer is not held up by it, and nothing it
   * does can fail the create.
   */
  public static markPendingWithoutWaiting(
    probeId: ObjectID | string | null | undefined,
    feature: ProbePendingWorkFeature,
  ): void {
    if (!probeId) {
      return;
    }

    ProbePendingWorkHints.markPending(probeId, feature).catch(() => {});
  }

  /*
   * markPendingWithoutWaiting for work an edit made due, not a create
   * (#12511): a connection or device moved to another probe, or made due at
   * once by a changed setting, and a data store whose scan was turned on.
   * The probe it was moved to may hold no hint of it, or a due time from
   * before the edit. `readProbeIds` reads, once the edit is saved, the
   * probe each such row is on now; each probe is marked once, for each of
   * the features. Never throws: the edit is saved already, and a probe not
   * marked finds the work at its fallback poll.
   */
  public static async markProbesPending(data: {
    features: Array<ProbePendingWorkFeature>;
    readProbeIds: () => Promise<Array<ObjectID | string | null | undefined>>;
  }): Promise<void> {
    if (data.features.length === 0) {
      return;
    }

    let probeIds: Array<ObjectID | string | null | undefined> = [];

    try {
      probeIds = await data.readProbeIds();
    } catch (err) {
      logger.debug(
        `ProbePendingWorkHints could not read the probes to mark pending for ${data.features.join(", ")}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return;
    }

    const marked: Set<string> = new Set();

    for (const probeId of probeIds) {
      const probeIdStr: string = probeId ? probeId.toString() : "";

      if (!probeIdStr || marked.has(probeIdStr)) {
        continue;
      }

      marked.add(probeIdStr);

      for (const feature of data.features) {
        ProbePendingWorkHints.markPendingWithoutWaiting(probeIdStr, feature);
      }
    }
  }

  /*
   * Reads optional pending-work hints for a probe during POST /alive.
   * Returns null when Redis is unavailable or no hints are recorded (fail-open).
   */
  public static async getHintsForProbe(
    probeId: ObjectID | string,
  ): Promise<ProbePendingWorkFlags | null> {
    const pendingWork: ProbePendingWork | null =
      await ProbePendingWorkHints.getPendingWorkForProbe(probeId);

    return pendingWork ? pendingWork.flags : null;
  }

  /*
   * What a probe's hints say: per feature, whether work is waiting and, for
   * one with none, when its next work comes due. Null when Redis is
   * unavailable or holds nothing for the probe (fail-open).
   *
   * `fresh` reads Redis, not this pod's few-second copy: the probe's own
   * refresh between heartbeats, which is there to see work marked moments
   * ago on any pod (POST /probe/pending-work).
   */
  public static async getPendingWorkForProbe(
    probeId: ObjectID | string,
    options?: { fresh?: boolean | undefined } | undefined,
  ): Promise<ProbePendingWork | null> {
    const probeIdStr: string = probeId.toString();
    const nowMs: number = Date.now();
    const cached: LocalHintEntry | undefined =
      ProbePendingWorkHints.localCache.get(probeIdStr);

    if (cached) {
      if (nowMs < cached.expiresAtMs && !options?.fresh) {
        return copyPendingWork(cached.pendingWork);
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

      const pendingWork: ProbePendingWork | null =
        ProbePendingWorkState.read(raw);
      ProbePendingWorkHints.setLocalCache(probeIdStr, pendingWork, nowMs);
      return copyPendingWork(pendingWork);
    } catch (err) {
      logger.debug(
        `ProbePendingWorkHints.getPendingWorkForProbe failed for ${probeIdStr}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return null;
    }
  }
}
