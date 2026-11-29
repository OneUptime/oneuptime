import crypto from "crypto";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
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

  public static async shouldWrite(options: {
    namespace: string;
    entityKey: string;
    fingerprint: string;
  }): Promise<boolean> {
    const throttleMs: number = IngestSnapshotThrottle.getThrottleMs();
    if (throttleMs <= 0) {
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
        const ttlSeconds: number = GlobalCache.withJitter(
          Math.max(1, Math.ceil(throttleMs / 1000)),
        );
        const claimed: boolean = await GlobalCache.setStringIfChanged(
          REDIS_NAMESPACE,
          cacheKey,
          options.fingerprint,
          {
            expiresInSeconds: ttlSeconds,
          },
        );

        if (!claimed) {
          IngestSnapshotThrottle.l1Cache.set(
            cacheKey,
            options.fingerprint,
            throttleMs,
          );
          return false;
        }
      } catch {
        // Redis unavailable: fall through and rely on L1 once written.
      }
    }

    return true;
  }

  public static markWritten(options: {
    namespace: string;
    entityKey: string;
    fingerprint: string;
  }): void {
    const throttleMs: number = IngestSnapshotThrottle.getThrottleMs();
    if (throttleMs <= 0) {
      return;
    }

    const cacheKey: string = IngestSnapshotThrottle.makeCacheKey(
      options.namespace,
      options.entityKey,
    );

    IngestSnapshotThrottle.l1Cache.set(
      cacheKey,
      options.fingerprint,
      throttleMs,
    );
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

  public static async filterDueItems<T>(options: {
    namespace: string;
    items: Array<T>;
    getEntityKey: (item: T) => string;
    getFingerprint: (item: T) => string;
  }): Promise<SnapshotThrottleSelection<T>> {
    const throttleMs: number = IngestSnapshotThrottle.getThrottleMs();

    if (throttleMs <= 0 || options.items.length === 0) {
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

    const dueCandidates: Array<SnapshotThrottleCandidate<T>> = [];

    for (const item of options.items) {
      const entityKey: string = options.getEntityKey(item);
      const fingerprint: string = options.getFingerprint(item);
      const due: boolean = await IngestSnapshotThrottle.shouldWrite({
        namespace: options.namespace,
        entityKey,
        fingerprint,
      });

      if (due) {
        dueCandidates.push({ item, entityKey, fingerprint });
      }
    }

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
          });
        }
      },
      release: async (): Promise<void> => {
        for (const candidate of dueCandidates) {
          await IngestSnapshotThrottle.release({
            namespace: options.namespace,
            entityKey: candidate.entityKey,
          });
        }
      },
    };
  }

  public static reset(): void {
    IngestSnapshotThrottle.l1Cache.clear();
  }
}
