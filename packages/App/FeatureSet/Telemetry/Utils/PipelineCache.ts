import InMemoryTTLCache from "Common/Server/Infrastructure/InMemoryTTLCache";
import logger from "Common/Server/Utils/Logger";
import TelemetryConfigVersions, {
  CONFIG_KEPT_WHILE_UNCHANGED_MS,
  TelemetryConfigKind,
  TelemetryConfigVersion,
} from "Common/Server/Utils/Telemetry/TelemetryConfigVersions";
import OldestKeyMap from "Common/Utils/OldestKeyMap";

interface PendingLoad<T> {
  promise: Promise<T>;
  startedAt: number;
  // Where the kind stood when the load began: shared only under the same.
  version: TelemetryConfigVersion | null;
}

// What a project's last load that succeeded read, and when.
interface LastRead<T> {
  value: T;
  readAt: number;
}

/*
 * Where the kind and the project stood when a read began, read before the
 * project's configuration was (TelemetryConfigVersions).
 */
interface ReadUnder {
  version: TelemetryConfigVersion;
  projectVersion: string;
}

interface Entry<T> {
  value: T;
  /*
   * Null: read while where the kind stood could not be read, or what a read
   * that failed fell back on - it runs out on its own TTL, as before.
   */
  readUnder: ReadUnder | null;
  // When it was last known current: the read began, or found nothing changed.
  checkedAt: number;
}

/*
 * A READ THAT FAILS KEEPS WHAT WAS READ LAST (#12532).
 *
 * A read again that failed - a Postgres timeout, a pool used up under load,
 * a failover - used to leave the batch with none: its secrets were stored
 * unscrubbed, its drop filters stopped dropping, its pipelines stopped
 * transforming, until a read succeeded. What a project's last read found
 * is now kept, and a read that fails answers it: for FAILED_READ_RETRY_MS,
 * when the next batch reads again, so a struggling Postgres is asked once
 * in that time for a project, not by every batch. A project whose
 * configuration was never read here has nothing to fall back on: its read
 * that fails rejects, as before, and its caller decides (ingest goes on
 * without it, but for scrub rules the project is known to have: its batch
 * is not stored, and is tried again, #12550; nor is a session replay
 * chunk).
 *
 * Kept: one value a project, at most maxEntries, the oldest read let go
 * first - the value the cache hands out, not a copy. forget() lets a
 * project's go, when it has none of the kind any more.
 *
 * READ AGAIN WHEN IT CHANGED, NOT EVERY MINUTE (#12534).
 *
 * A cache of a kind of configuration (`kind`) keeps a project's with where
 * the kind and the project stood when its read began
 * (TelemetryConfigVersions): every write of the kind moves those, and every
 * server hears of it within moments. While nothing of the kind changed, what
 * was read is used for up to CONFIG_KEPT_WHILE_UNCHANGED_MS, with no query.
 * When something of the kind changed, the project's own version is read
 * from Valkey, and the project is read again only when that moved - so a
 * rule saved applies on every server within seconds, and a project whose
 * configuration did not change is read once in that time. While where the
 * kind stands cannot be read (Valkey not connected, or not answering),
 * what was read holds ttlMs from when it was last known current, as before
 * - and once it can be read again, everything known current only before
 * then is read again: a change made meanwhile may never have been told.
 */
export const FAILED_READ_RETRY_MS: number = 10 * 1000;
// How often, at most, a cache logs that its reads fail.
export const FAILED_READ_LOG_INTERVAL_MS: number = 60 * 1000;

/** Shares overlapping loads without keeping a second copy of a project's config. */
export default class PipelineCache<T> {
  // Every cache, for clearAll(): one a kind of configuration.
  private static readonly all: Set<PipelineCache<unknown>> = new Set<
    PipelineCache<unknown>
  >();

  private readonly cache: InMemoryTTLCache<Entry<T>>;
  private readonly loading: Map<string, PendingLoad<T>> = new Map();
  // Last read last: oldestKey() answers the one to let go of in constant time.
  private readonly lastRead: OldestKeyMap<string, LastRead<T>> =
    new OldestKeyMap<string, LastRead<T>>();
  private failedReadLoggedAt: number = Number.NEGATIVE_INFINITY;
  private failedReadsNotLogged: number = 0;
  // When where the kind stands was last found unreadable.
  private versionUnreadableAt: number = Number.NEGATIVE_INFINITY;

  public constructor(
    private readonly maxEntries: number,
    // How long what was read is kept when where the kind stands is not known.
    private readonly ttlMs: number,
    // What it holds, for the log: "log scrub rules".
    private readonly what: string = "configuration",
    /*
     * The kind it holds, whose writes say when to read it again. Its keys
     * are project ids: a project's version is read under its key.
     */
    private readonly kind: TelemetryConfigKind | null = null,
    /*
     * Whether what a read found depends on the kind's own tables alone. One
     * that read something no write of the kind says changed - whether
     * Security Events reads the project's logs - is still read again at
     * once when the kind changes, but kept ttlMs at most, as before.
     */
    private readonly readsOnlyItsKind: (value: T) => boolean = (): boolean => {
      return true;
    },
  ) {
    this.cache = new InMemoryTTLCache<Entry<T>>(maxEntries);
    PipelineCache.all.add(this as PipelineCache<unknown>);
  }

  public async getOrLoad(key: string, load: () => Promise<T>): Promise<T> {
    // A cache of no kind asks nothing, and reads as it always did.
    const version: TelemetryConfigVersion | null = this.kind
      ? await this.getVersion()
      : null;
    const entry: Entry<T> | undefined = this.cache.get(key);

    if (entry) {
      // Answered at once unless the project's version must be read.
      const holds: boolean | Promise<boolean> = this.stillHolds(
        key,
        entry,
        version,
      );

      if (holds === true || (holds !== false && (await holds))) {
        return entry.value;
      }
    }

    const existing: PendingLoad<T> | undefined = this.loading.get(key);
    const now: number = Date.now();
    if (
      existing &&
      now >= existing.startedAt &&
      now - existing.startedAt <= this.ttlMs &&
      // A load begun before a change may have read what came before it.
      TelemetryConfigVersions.isSameVersion(existing.version, version)
    ) {
      return existing.promise;
    }
    /*
     * A stalled database request must not pin all future loads for this project.
     * Its original callers still receive its outcome; later callers may retry.
     */
    this.loading.delete(key);

    let tracked: boolean = false;
    // Whether this load is still the project's: it may store what it read.
    const isCurrent: () => boolean = (): boolean => {
      return tracked && this.loading.get(key)?.promise === pending;
    };
    // Defer the loader until the promise is registered, including sync failures.
    const pending: Promise<T> = (
      version
        ? Promise.resolve().then((): Promise<ReadUnder | null> => {
            // Where the project stood, read before its configuration is.
            return this.readUnder(key, version);
          })
        : Promise.resolve(null)
    )
      .then(async (readUnder: ReadUnder | null): Promise<T> => {
        const value: T = await load();

        /*
         * Start freshness at completion: a slow load must still get a full TTL.
         * A superseded slow load must not overwrite newer configuration.
         */
        if (isCurrent()) {
          this.cache.set(
            key,
            { value: value, readUnder: readUnder, checkedAt: now },
            readUnder && this.readsOnlyItsKind(value)
              ? CONFIG_KEPT_WHILE_UNCHANGED_MS
              : this.ttlMs,
          );
          this.remember(key, value);
        }
        return value;
      })
      .catch((error: unknown): T => {
        const last: LastRead<T> | undefined = this.lastRead.get(key);

        // Never read here: nothing to fall back on.
        if (!last) {
          throw error;
        }

        // Read again in a few seconds; what was read last until then.
        if (isCurrent()) {
          this.cache.set(
            key,
            { value: last.value, readUnder: null, checkedAt: Date.now() },
            FAILED_READ_RETRY_MS,
          );
        }

        this.logFailedRead(key, last, error);

        return last.value;
      })
      .finally((): void => {
        if (this.loading.get(key)?.promise === pending) {
          this.loading.delete(key);
        }
      });

    /*
     * Cap auxiliary state too. Overflow projects still receive their result,
     * but do not populate the cache or share work until a slot becomes free.
     * Without ownership, an old overflow load could overwrite a newer result.
     */
    if (this.loading.size >= this.maxEntries) {
      /*
       * Quiet projects must not occupy every slot forever after a stalled load.
       * In insertion order, checking the oldest slot makes admission O(1).
       */
      const oldest: [string, PendingLoad<T>] | undefined = this.loading
        .entries()
        .next().value;
      if (
        oldest &&
        (now < oldest[1].startedAt || now - oldest[1].startedAt > this.ttlMs)
      ) {
        this.loading.delete(oldest[0]);
      }
    }
    if (this.loading.size < this.maxEntries) {
      tracked = true;
      this.loading.set(key, {
        promise: pending,
        startedAt: now,
        version: version,
      });
    }

    return pending;
  }

  /*
   * A project that has none of this kind now (ConfiguredProjects): what was
   * read for it is let go, so a read that fails after it has some again
   * never answers what it had before. A load in flight stores nothing.
   */
  public forget(key: string): void {
    this.cache.delete(key);
    this.loading.delete(key);
    this.lastRead.delete(key);
  }

  // Clear every cache: for tests.
  public static clearAll(): void {
    for (const cache of PipelineCache.all) {
      cache.clear();
    }
  }

  // Forget every project, and let a load in flight store nothing: for tests.
  public clear(): void {
    this.cache.clear();
    this.loading.clear();
    this.lastRead.clear();
    this.failedReadLoggedAt = Number.NEGATIVE_INFINITY;
    this.failedReadsNotLogged = 0;
    this.versionUnreadableAt = Number.NEGATIVE_INFINITY;
  }

  // Where the kind stands, or null when not known (or this cache has no kind).
  private async getVersion(): Promise<TelemetryConfigVersion | null> {
    if (!this.kind) {
      return null;
    }

    const version: TelemetryConfigVersion | null =
      await TelemetryConfigVersions.getVersion(this.kind);

    if (!version) {
      this.versionUnreadableAt = Date.now();
    }

    return version;
  }

  // Where the project stood under `version`: null when it cannot be read.
  private async readUnder(
    key: string,
    version: TelemetryConfigVersion | null,
  ): Promise<ReadUnder | null> {
    if (!version || !this.kind) {
      return null;
    }

    const projectVersion: string | null =
      await TelemetryConfigVersions.getProjectVersion(this.kind, key);

    if (projectVersion === null) {
      return null;
    }

    return { version: version, projectVersion: projectVersion };
  }

  /*
   * Whether what was kept of a project still holds: nothing of its kind
   * changed since it was last known current, or nothing of the project's.
   * Answered at once, but when the kind changed: then the project's version
   * is read.
   */
  private stillHolds(
    key: string,
    entry: Entry<T>,
    version: TelemetryConfigVersion | null,
  ): boolean | Promise<boolean> {
    // Read without where the kind stood: it runs out on its own TTL.
    if (!entry.readUnder || !this.kind) {
      return true;
    }

    const now: number = Date.now();

    if (!version) {
      // As before: ttlMs from when it was last known current.
      return now >= entry.checkedAt && now - entry.checkedAt <= this.ttlMs;
    }

    // Known current only before where the kind stood was last unreadable.
    if (entry.checkedAt <= this.versionUnreadableAt) {
      return false;
    }

    const readUnder: ReadUnder = entry.readUnder;

    if (
      readUnder.version.everyProjectGeneration !==
      version.everyProjectGeneration
    ) {
      return false;
    }

    if (readUnder.version.kindGeneration === version.kindGeneration) {
      entry.checkedAt = Math.max(entry.checkedAt, now);
      return true;
    }

    // Something of the kind changed: was it this project's?
    return TelemetryConfigVersions.getProjectVersion(this.kind, key).then(
      (projectVersion: string | null): boolean => {
        if (
          projectVersion === null ||
          projectVersion !== readUnder.projectVersion
        ) {
          return false;
        }

        entry.readUnder = { version: version, projectVersion: projectVersion };
        entry.checkedAt = Math.max(entry.checkedAt, now);

        return true;
      },
    );
  }

  // Keeps what a project's read found, last read last: the oldest goes first.
  private remember(key: string, value: T): void {
    this.lastRead.delete(key);
    this.lastRead.set(key, { value: value, readAt: Date.now() });

    if (this.lastRead.size > this.maxEntries) {
      const oldest: string | undefined = this.lastRead.oldestKey();

      if (oldest !== undefined) {
        this.lastRead.delete(oldest);
      }
    }
  }

  /*
   * Once a FAILED_READ_LOG_INTERVAL_MS at most, with how many more failed
   * since: in an outage, every project's read fails every few seconds.
   */
  private logFailedRead(key: string, last: LastRead<T>, error: unknown): void {
    const now: number = Date.now();

    if (
      now >= this.failedReadLoggedAt &&
      now - this.failedReadLoggedAt < FAILED_READ_LOG_INTERVAL_MS
    ) {
      this.failedReadsNotLogged++;
      return;
    }

    const notLogged: number = this.failedReadsNotLogged;

    this.failedReadLoggedAt = now;
    this.failedReadsNotLogged = 0;

    // A log that fails must not fail the batch.
    try {
      logger.warn(
        `Telemetry ingest: could not read the ${this.what} of project ${key}; the ${this.what} it read ${Math.max(0, Math.round((now - last.readAt) / 1000))} s ago are used until they can be read, tried again every ${FAILED_READ_RETRY_MS / 1000} s${
          notLogged > 0
            ? ` (${notLogged} more failed since the last report)`
            : ""
        }`,
      );
      logger.warn(error);
    } catch {
      // Nothing more to do: the batch has what was read last.
    }
  }
}
