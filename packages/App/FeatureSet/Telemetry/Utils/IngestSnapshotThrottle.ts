import crypto from "crypto";
import GlobalCache, {
  CacheStringEntry,
} from "Common/Server/Infrastructure/GlobalCache";
import InMemoryTTLCache from "Common/Server/Infrastructure/InMemoryTTLCache";
import Redis from "Common/Server/Infrastructure/Redis";

export const DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS: number = 60 * 1000;
export const INGEST_SNAPSHOT_THROTTLE_ENV: string =
  "INGEST_SNAPSHOT_THROTTLE_MS";
const REDIS_NAMESPACE: string = "ingest-snapshot-throttle";
const MAX_L1_ENTRIES: number = 100_000;

export interface SnapshotThrottleCandidate<T> {
  item: T;
  entityKey: string;
  fingerprint: string;
}

/*
 * A namespace's own window (#12361): how long an unchanged entity of the
 * namespace is left unwritten, in milliseconds, in place of the global
 * window (INGEST_SNAPSHOT_THROTTLE_MS, 60 s by default). Throttling turned
 * off - the variable set to 0, or a test run that leaves it unset - turns
 * it off too.
 */
export interface SnapshotThrottleWindow {
  windowMs?: number | undefined;
}

export interface SnapshotThrottleSelection<T> {
  dueItems: Array<T>;
  commit: () => void;
  release: () => Promise<void>;
}

/*
 * Per-entity throttle and structural-change coalescer for the best-effort
 * Postgres snapshot write-backs executed during metrics ingest
 * (Kubernetes, Docker, Podman, Docker Swarm, Cloud, Proxmox, OpenStack,
 * VMware, Ceph, Storage Array, XCP-ng, IoT, Database engine readings).
 *
 * Without this, every 10s-30s OTel scrape of steady-state infrastructure
 * hammers Postgres with 14 sequential UPDATE / bulkUpsert write-backs per
 * metrics job. This mirrors HostService.updateLastSeen (ResourceHeartbeat):
 *
 *  - L1 bounded in-process TTL cache short-circuits repeated flushes of the
 *    same (namespace, entityKey, structuralFingerprint) with zero network or
 *    Postgres round-trips for INGEST_SNAPSHOT_THROTTLE_MS (default 60s).
 *  - When Redis is connected, an atomic `setStringIfChanged` coordinates
 *    across ingest pods so multiple workers do not write the same unchanged
 *    entity within the window.
 *  - Structural / state changes (e.g., power state, up/down, status, restart
 *    timestamp, container image/labels) produce a new fingerprint and bypass
 *    the throttle immediately so status transitions are never delayed.
 *  - Failed Postgres writes release their claims so the next batch retries.
 *  - A batch's checks are one round trip (#12361): the L1 cache answers
 *    first, and every entity it does not know is claimed in one pipeline
 *    of compare-and-set scripts (GlobalCache.setStringsIfChanged), not one
 *    awaited script each. A batch of 5,000 VMs paid 5,000 sequential round
 *    trips.
 *  - A namespace may take its own window (SnapshotThrottleWindow). An
 *    entity this pod wrote stays in its L1 for the window, and one it found
 *    claimed elsewhere for half of it (claimSeenL1Ms).
 *    getWindowForStaleThresholdMs gives the window for a table whose
 *    cleanup deletes rows by lastSeenAt.
 *
 * Set INGEST_SNAPSHOT_THROTTLE_MS=0 to disable throttling (e.g., in tests
 * that assert every call writes immediately), or call reset() between cases.
 */
export default class IngestSnapshotThrottle {
  private static readonly l1Cache: InMemoryTTLCache<string> =
    new InMemoryTTLCache<string>(MAX_L1_ENTRIES);

  public static getThrottleMs(): number {
    const raw: string | undefined = process.env[INGEST_SNAPSHOT_THROTTLE_ENV];

    if (raw === undefined || raw.trim() === "") {
      /*
       * Under Jest, existing snapshot test suites reuse a single module-level
       * resource ID across multiple cases without resetting this cache. Default
       * to 0 in Jest unless INGEST_SNAPSHOT_THROTTLE_MS is explicitly set; in
       * production (and whenever the env var is set), enforce the 60s window.
       */
      if (process.env["JEST_WORKER_ID"]) {
        return 0;
      }

      return DEFAULT_INGEST_SNAPSHOT_THROTTLE_MS;
    }

    const parsed: number = Number(raw);
    if (!Number.isFinite(parsed) || parsed <= 0) {
      return 0;
    }

    return Math.floor(parsed);
  }

  /*
   * The window a check runs under: the namespace's own when it has one,
   * the global one otherwise, and none at all while throttling is off.
   */
  public static getWindowMs(windowMs?: number | undefined): number {
    const throttleMs: number = IngestSnapshotThrottle.getThrottleMs();

    if (throttleMs <= 0) {
      return 0;
    }

    if (windowMs !== undefined && Number.isFinite(windowMs) && windowMs > 0) {
      return Math.floor(windowMs);
    }

    return throttleMs;
  }

  /*
   * The window for the rows of a table whose cleanup deletes a row once
   * its lastSeenAt is `staleMinutes` (T) old: a third of T.
   *
   * A Valkey claim lives up to a quarter longer than its window
   * (GlobalCache.withJitter), so with a collection every C an unchanged
   * live row is written again at most 1.25 * T/3 + C after its last write.
   * When C is shorter than 1.25 * T/3 that is under 2.5 * T/3, less than T.
   * When C is longer, the claim has always expired by the next collection,
   * and every collection writes the row, as without the window. Either way
   * no live row reaches the cleanup's cutoff, at any collection interval.
   */
  public static getWindowForStaleThresholdMs(staleMinutes: number): number {
    if (!Number.isFinite(staleMinutes) || staleMinutes <= 0) {
      return 0;
    }

    return Math.floor((staleMinutes * 60 * 1000) / 3);
  }

  public static computeFingerprint(parts: ReadonlyArray<unknown>): string {
    const serialized: string = IngestSnapshotThrottle.canonicalize(parts);
    return crypto
      .createHash("sha256")
      .update(serialized)
      .digest("hex")
      .slice(0, 24);
  }

  private static canonicalize(value: unknown): string {
    if (value === null || value === undefined) {
      return "null";
    }

    if (value instanceof Date) {
      return `D:${value.getTime()}`;
    }

    if (
      typeof value === "string" ||
      typeof value === "number" ||
      typeof value === "boolean"
    ) {
      return JSON.stringify(value);
    }

    if (Array.isArray(value)) {
      return `[${value
        .map((entry: unknown): string => {
          return IngestSnapshotThrottle.canonicalize(entry);
        })
        .join(",")}]`;
    }

    if (typeof value === "object") {
      const record: Record<string, unknown> = value as Record<string, unknown>;
      const keys: Array<string> = Object.keys(record).sort();
      return `{${keys
        .map((key: string): string => {
          return `${JSON.stringify(key)}:${IngestSnapshotThrottle.canonicalize(record[key])}`;
        })
        .join(",")}}`;
    }

    return JSON.stringify(String(value));
  }

  private static makeCacheKey(namespace: string, entityKey: string): string {
    return `${namespace}:${entityKey}`;
  }

  /*
   * How long a Valkey claim lives: the window in whole seconds (at least
   * one), plus up to a quarter (GlobalCache.withJitter) so the entities one
   * batch claimed do not all fall due in the same later batch.
   */
  private static claimSeconds(windowMs: number): number {
    return GlobalCache.withJitter(Math.max(1, Math.ceil(windowMs / 1000)));
  }

  /*
   * How long an entity this pod found claimed by another pod (or by an
   * earlier batch) stays in this pod's L1: half the window (#12361).
   *
   * The claim was taken at a point this pod cannot see, so it may run out
   * soon after. An L1 entry that lived a whole window from then outlived
   * the claim by up to a window, and an entity whose collections all
   * landed on this pod then went up to three windows unwritten. For a
   * window of a third of a stale threshold, that is the whole threshold,
   * and the cleanup would delete a live row. With half a window, the
   * longest gap is the one a single pod has: under 2.5 windows.
   */
  private static claimSeenL1Ms(windowMs: number): number {
    return Math.max(1, Math.floor(windowMs / 2));
  }

  public static async shouldWrite(
    options: {
      namespace: string;
      entityKey: string;
      fingerprint: string;
    } & SnapshotThrottleWindow,
  ): Promise<boolean> {
    const windowMs: number = IngestSnapshotThrottle.getWindowMs(
      options.windowMs,
    );
    if (windowMs <= 0) {
      return true;
    }

    const cacheKey: string = IngestSnapshotThrottle.makeCacheKey(
      options.namespace,
      options.entityKey,
    );

    const cachedFingerprint: string | undefined =
      IngestSnapshotThrottle.l1Cache.get(cacheKey);
    if (
      cachedFingerprint !== undefined &&
      cachedFingerprint === options.fingerprint
    ) {
      return false;
    }

    if (Redis.isConnected()) {
      try {
        const claimed: boolean = await GlobalCache.setStringIfChanged(
          REDIS_NAMESPACE,
          cacheKey,
          options.fingerprint,
          {
            expiresInSeconds: IngestSnapshotThrottle.claimSeconds(windowMs),
          },
        );

        if (!claimed) {
          IngestSnapshotThrottle.l1Cache.set(
            cacheKey,
            options.fingerprint,
            IngestSnapshotThrottle.claimSeenL1Ms(windowMs),
          );
          return false;
        }
      } catch {
        // Redis unavailable: fall through and rely on L1 once written.
      }
    }

    return true;
  }

  public static markWritten(
    options: {
      namespace: string;
      entityKey: string;
      fingerprint: string;
    } & SnapshotThrottleWindow,
  ): void {
    const windowMs: number = IngestSnapshotThrottle.getWindowMs(
      options.windowMs,
    );
    if (windowMs <= 0) {
      return;
    }

    const cacheKey: string = IngestSnapshotThrottle.makeCacheKey(
      options.namespace,
      options.entityKey,
    );

    IngestSnapshotThrottle.l1Cache.set(cacheKey, options.fingerprint, windowMs);
  }

  public static async release(options: {
    namespace: string;
    entityKey: string;
  }): Promise<void> {
    const cacheKey: string = IngestSnapshotThrottle.makeCacheKey(
      options.namespace,
      options.entityKey,
    );

    IngestSnapshotThrottle.l1Cache.delete(cacheKey);

    if (Redis.isConnected()) {
      try {
        await GlobalCache.deleteKey(REDIS_NAMESPACE, cacheKey);
      } catch {
        // Best effort — next batch retries either way.
      }
    }
  }

  public static async filterDueItems<T>(
    options: {
      namespace: string;
      items: Array<T>;
      getEntityKey: (item: T) => string;
      getFingerprint: (item: T) => string;
    } & SnapshotThrottleWindow,
  ): Promise<SnapshotThrottleSelection<T>> {
    const windowMs: number = IngestSnapshotThrottle.getWindowMs(
      options.windowMs,
    );

    if (windowMs <= 0 || options.items.length === 0) {
      return {
        dueItems: options.items,
        commit: (): void => {
          // Throttling disabled or nothing to commit.
        },
        release: async (): Promise<void> => {
          // Nothing claimed.
        },
      };
    }

    // The L1 first: an entity this pod wrote, or saw claimed, costs nothing.
    const unknown: Array<SnapshotThrottleCandidate<T>> = [];

    for (const item of options.items) {
      const entityKey: string = options.getEntityKey(item);
      const fingerprint: string = options.getFingerprint(item);
      const cachedFingerprint: string | undefined =
        IngestSnapshotThrottle.l1Cache.get(
          IngestSnapshotThrottle.makeCacheKey(options.namespace, entityKey),
        );

      if (
        cachedFingerprint !== undefined &&
        cachedFingerprint === fingerprint
      ) {
        continue;
      }

      unknown.push({ item, entityKey, fingerprint });
    }

    const dueCandidates: Array<SnapshotThrottleCandidate<T>> =
      await IngestSnapshotThrottle.claimAll({
        namespace: options.namespace,
        windowMs,
        candidates: unknown,
      });

    return {
      dueItems: dueCandidates.map((c: SnapshotThrottleCandidate<T>): T => {
        return c.item;
      }),
      commit: (): void => {
        for (const candidate of dueCandidates) {
          IngestSnapshotThrottle.markWritten({
            namespace: options.namespace,
            entityKey: candidate.entityKey,
            fingerprint: candidate.fingerprint,
            windowMs,
          });
        }
      },
      release: async (): Promise<void> => {
        await IngestSnapshotThrottle.releaseAll({
          namespace: options.namespace,
          entityKeys: dueCandidates.map(
            (c: SnapshotThrottleCandidate<T>): string => {
              return c.entityKey;
            },
          ),
        });
      },
    };
  }

  /*
   * Claims, in one round trip, the entities the L1 did not answer for. One
   * whose claim this call took is due. One already claimed with the same
   * fingerprint, by another pod or an earlier batch, is not, and goes into
   * the L1. Without Valkey every one is due, as each was before.
   */
  private static async claimAll<T>(data: {
    namespace: string;
    windowMs: number;
    candidates: Array<SnapshotThrottleCandidate<T>>;
  }): Promise<Array<SnapshotThrottleCandidate<T>>> {
    if (data.candidates.length === 0 || !Redis.isConnected()) {
      return data.candidates;
    }

    let claimed: Array<boolean>;

    try {
      claimed = await GlobalCache.setStringsIfChanged(
        REDIS_NAMESPACE,
        data.candidates.map(
          (c: SnapshotThrottleCandidate<T>): CacheStringEntry => {
            return {
              key: IngestSnapshotThrottle.makeCacheKey(
                data.namespace,
                c.entityKey,
              ),
              value: c.fingerprint,
              expiresInSeconds: IngestSnapshotThrottle.claimSeconds(
                data.windowMs,
              ),
            };
          },
        ),
        {
          expiresInSeconds: IngestSnapshotThrottle.claimSeconds(data.windowMs),
        },
      );
    } catch {
      // Redis unavailable: every one is due, and the L1 holds it once written.
      return data.candidates;
    }

    const due: Array<SnapshotThrottleCandidate<T>> = [];

    data.candidates.forEach(
      (candidate: SnapshotThrottleCandidate<T>, index: number): void => {
        if (claimed[index]) {
          due.push(candidate);
          return;
        }

        IngestSnapshotThrottle.l1Cache.set(
          IngestSnapshotThrottle.makeCacheKey(
            data.namespace,
            candidate.entityKey,
          ),
          candidate.fingerprint,
          IngestSnapshotThrottle.claimSeenL1Ms(data.windowMs),
        );
      },
    );

    return due;
  }

  // Lets go of a failed write's claims, in one round trip.
  private static async releaseAll(data: {
    namespace: string;
    entityKeys: Array<string>;
  }): Promise<void> {
    if (data.entityKeys.length === 0) {
      return;
    }

    const cacheKeys: Array<string> = data.entityKeys.map(
      (entityKey: string): string => {
        return IngestSnapshotThrottle.makeCacheKey(data.namespace, entityKey);
      },
    );

    for (const cacheKey of cacheKeys) {
      IngestSnapshotThrottle.l1Cache.delete(cacheKey);
    }

    if (Redis.isConnected()) {
      try {
        await GlobalCache.deleteKeys(REDIS_NAMESPACE, cacheKeys);
      } catch {
        // Best effort — next batch retries either way.
      }
    }
  }

  public static reset(): void {
    IngestSnapshotThrottle.l1Cache.clear();
  }
}
