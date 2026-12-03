import InMemoryTTLCache from "Common/Server/Infrastructure/InMemoryTTLCache";
import logger from "Common/Server/Utils/Logger";
import OldestKeyMap from "Common/Utils/OldestKeyMap";

interface PendingLoad<T> {
  promise: Promise<T>;
  startedAt: number;
}

// What a project's last load that succeeded read, and when.
interface LastRead<T> {
  value: T;
  readAt: number;
}

/*
 * A READ THAT FAILS KEEPS WHAT WAS READ LAST (#12532).
 *
 * A project's configuration is kept a minute, then read again. A read
 * again that failed - a Postgres timeout, a pool used up under load, a
 * failover - used to leave the batch with none: its secrets were stored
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

  private readonly cache: InMemoryTTLCache<T>;
  private readonly loading: Map<string, PendingLoad<T>> = new Map();
  // Last read last: oldestKey() answers the one to let go of in constant time.
  private readonly lastRead: OldestKeyMap<string, LastRead<T>> =
    new OldestKeyMap<string, LastRead<T>>();
  private failedReadLoggedAt: number = Number.NEGATIVE_INFINITY;
  private failedReadsNotLogged: number = 0;

  public constructor(
    private readonly maxEntries: number,
    private readonly ttlMs: number,
    // What it holds, for the log: "log scrub rules".
    private readonly what: string = "configuration",
  ) {
    this.cache = new InMemoryTTLCache<T>(maxEntries);
    PipelineCache.all.add(this as PipelineCache<unknown>);
  }

  public async getOrLoad(key: string, load: () => Promise<T>): Promise<T> {
    const cached: T | undefined = this.cache.get(key);
    if (cached !== undefined) {
      return cached;
    }

    const existing: PendingLoad<T> | undefined = this.loading.get(key);
    const now: number = Date.now();
    if (
      existing &&
      now >= existing.startedAt &&
      now - existing.startedAt <= this.ttlMs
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
    const pending: Promise<T> = Promise.resolve()
      .then(load)
      .then(
        (value: T): T => {
          /*
           * Start freshness at completion: a slow load must still get a full TTL.
           * A superseded slow load must not overwrite newer configuration.
           */
          if (isCurrent()) {
            this.cache.set(key, value, this.ttlMs);
            this.remember(key, value);
          }
          return value;
        },
        (error: unknown): T => {
          const last: LastRead<T> | undefined = this.lastRead.get(key);

          // Never read here: nothing to fall back on.
          if (!last) {
            throw error;
          }

          // Read again in a few seconds; what was read last until then.
          if (isCurrent()) {
            this.cache.set(key, last.value, FAILED_READ_RETRY_MS);
          }

          this.logFailedRead(key, last, error);

          return last.value;
        },
      )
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
      this.loading.set(key, { promise: pending, startedAt: now });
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
