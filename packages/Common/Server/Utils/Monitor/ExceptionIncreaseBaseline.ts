import ExceptionInstance from "../../../Models/AnalyticsModels/ExceptionInstance";
import OneUptimeDate from "../../../Types/Date";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import JSONFunctions from "../../../Types/JSONFunctions";
import { EXCEPTION_BASELINE_LOOKBACK_SECONDS } from "../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorEvaluation";
import TelemetryCheckWindow from "../../../Types/Monitor/TelemetryCheckWindow";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import AnalyticsDatabaseService, {
  WindowCount,
} from "../../Services/AnalyticsDatabaseService";
import ExceptionInstanceService from "../../Services/ExceptionInstanceService";
import AnalyticsQuery from "../../Types/AnalyticsDatabase/Query";
import logger from "../Logger";
import ExceptionMonitorExclusion, {
  ExcludedExceptions,
  NO_EXCLUDED_EXCEPTIONS,
} from "./ExceptionMonitorExclusion";
import crypto from "crypto";

/*
 * THE USUAL EXCEPTION COUNT, ITS DAY READ ONCE AN HOUR (#12242).
 *
 * Exception Increase judges the window's count against the usual one: the
 * monitor's own occurrence count over the 24 hours before its window
 * (EXCEPTION_BASELINE_LOOKBACK_SECONDS), spread over windows of its length.
 * Read whole on every check, a monitor with the default one-minute window
 * read a day of occurrences every minute - 1,440 times its own window - for
 * an answer that barely moves from one check to the next.
 *
 * So the day is counted in buckets of ten minutes, each starting on a
 * multiple of ten minutes since the epoch, and the counts of its whole
 * buckets are kept (GlobalCache) per project and monitor query - its filters
 * and the resolved and archived exceptions it leaves out, its time aside -
 * so monitors that ask the same share them, whatever their window. A check
 * adds up:
 *
 *   - the part of a bucket its day starts in, read live;
 *   - the whole buckets after it, from what is kept;
 *   - the newest part of its day, read live: the bucket its day ends in and
 *     the one before. Occurrences keep arriving for a while after they
 *     happened - a sender batches them, the ingest queue holds them - so a
 *     bucket is kept only once it ended EXCEPTION_INCREASE_SETTLING_SECONDS
 *     before the window.
 *
 * Each part is the window's own query over its own stretch of the day, so
 * together they count the rows one read of the day counts. The resolved
 * and archived exceptions it leaves out are never sent with a read: each
 * part is counted per fingerprint and they are left out of the sum
 * (ExceptionMonitorExclusion, #12264). A check whose
 * whole buckets are kept reads its two live parts, under half an hour of
 * the day; a bucket that has just settled, or one that is not kept (a check
 * of an earlier moment, a window that starts further back), is counted once
 * and kept.
 *
 * What a kept count can miss, and for how long:
 *
 *   - An occurrence that arrives later still, into a bucket already kept: a
 *     crash an app reports when it is next opened. What is kept is read
 *     again an hour after it was first read
 *     (EXCEPTION_INCREASE_CACHE_SECONDS), so it counts within the hour;
 *     until then the usual count is lower by it spread over the day - a
 *     hundred such occurrences are 0.35 of a five-minute window's usual
 *     count.
 *   - An occurrence deleted, as the data of a deleted service is: counted
 *     until that read.
 *
 * Occurrences past their retention are not among them. Every read leaves
 * them out (AnalyticsDatabaseService.getRetentionReadFilter), so a bucket
 * is answered from what is kept only while every occurrence it counted is
 * still within its retention (countPerWindow's visibleUntil), with
 * EXCEPTION_INCREASE_EXPIRY_ALLOWANCE_SECONDS to spare for the difference
 * between this server's clock and ClickHouse's. A service that keeps its
 * exceptions for a day has its oldest buckets read live, as they always
 * were.
 *
 * Without Redis the day is read whole, as it always was. A read of buckets
 * that fails keeps nothing, and its part of the day is counted the way the
 * live parts are.
 */

// How long a bucket is: what a check reads live at the start of its day is shorter.
export const EXCEPTION_INCREASE_BUCKET_SECONDS: number = 10 * 60;

/*
 * How long after it ends a bucket is still read live: the occurrences that
 * happened in it are still arriving. From the window's start, which an
 * ingest queue that is behind already moves back (ReceivingCoverage).
 */
export const EXCEPTION_INCREASE_SETTLING_SECONDS: number = 10 * 60;

/*
 * How long what is kept answers: an hour after the first of it was read, it
 * is all read again, so an occurrence that arrived late is counted.
 */
export const EXCEPTION_INCREASE_CACHE_SECONDS: number = 60 * 60;

/*
 * How close to the retentionDate of the first occurrence it counted a
 * bucket is read live rather than answered from what is kept: the most this
 * server's clock and ClickHouse's are taken to differ by, with the time a
 * check's reads take.
 */
export const EXCEPTION_INCREASE_EXPIRY_ALLOWANCE_SECONDS: number = 5 * 60;

export const EXCEPTION_INCREASE_CACHE_NAMESPACE: string =
  "exception-increase-baseline";

// Query operators whose values are a set: in any order, the same query.
const SET_OPERATOR_TYPES: Array<string> = [
  ObjectType.Includes,
  ObjectType.IncludesAll,
  ObjectType.IncludesNone,
  ObjectType.IncludesNoneOrNull,
];

// The day before a window, and the part of it what is kept may answer.
export interface ExceptionIncreaseDay {
  // From its start, included, up to its end - the window's start - not included.
  start: Date;
  end: Date;
  // Its whole buckets that have settled: from wholeStart up to wholeEnd.
  wholeStart: Date;
  wholeEnd: Date;
}

// One bucket's count, as kept.
export interface KeptBucket {
  count: number;
  // The earliest retentionDate of the occurrences it counted (ms), null for none.
  visibleUntilMs: number | null;
}

// What is kept for one project and monitor query.
export interface KeptBuckets {
  // When the first of them was read (ms): all are read again an hour after.
  readAtMs: number;
  // By the time each starts at (ms).
  buckets: Map<number, KeptBucket>;
}

// Whole buckets to count, side by side: from startMs up to endMs.
export interface BucketRun {
  startMs: number;
  endMs: number;
}

export default class ExceptionIncreaseBaseline {
  // The day before a window that starts at windowStart, and its parts.
  public static getDay(windowStart: Date): ExceptionIncreaseDay {
    const bucketMs: number = EXCEPTION_INCREASE_BUCKET_SECONDS * 1000;
    const endMs: number = windowStart.getTime();
    const startMs: number = endMs - EXCEPTION_BASELINE_LOOKBACK_SECONDS * 1000;
    const wholeStartMs: number = Math.ceil(startMs / bucketMs) * bucketMs;
    const wholeEndMs: number = Math.max(
      wholeStartMs,
      Math.floor(
        (endMs - EXCEPTION_INCREASE_SETTLING_SECONDS * 1000) / bucketMs,
      ) * bucketMs,
    );

    return {
      start: new Date(startMs),
      end: new Date(endMs),
      wholeStart: new Date(wholeStartMs),
      wholeEnd: new Date(wholeEndMs),
    };
  }

  /*
   * How many occurrences the window's own query matches over the day before
   * the window: what the usual count is spread from.
   */
  public static async countDayBefore(data: {
    projectId: ObjectID;
    countQuery: AnalyticsQuery<ExceptionInstance>;
    // The resolved and archived exceptions the monitor leaves out: none, when not given.
    excluded?: ExcludedExceptions | undefined;
    windowStart: Date;
    // This server's time: now, when not given.
    now?: Date | undefined;
  }): Promise<number> {
    const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
      data.windowStart,
    );
    const excluded: ExcludedExceptions =
      data.excluded || NO_EXCLUDED_EXCEPTIONS;

    if (
      day.wholeStart.getTime() >= day.wholeEnd.getTime() ||
      !Redis.isConnected()
    ) {
      return await ExceptionIncreaseBaseline.countLive({
        countQuery: data.countQuery,
        excluded,
        from: day.start,
        to: day.end,
      });
    }

    const nowMs: number = (
      data.now || OneUptimeDate.getCurrentDate()
    ).getTime();
    const cacheKey: string = ExceptionIncreaseBaseline.getCacheKey(data);
    const kept: KeptBuckets = ExceptionIncreaseBaseline.fromCache(
      await ExceptionIncreaseBaseline.getCached(cacheKey),
      nowMs,
    ) || { readAtMs: nowMs, buckets: new Map<number, KeptBucket>() };

    const runs: Array<BucketRun> = ExceptionIncreaseBaseline.getRunsToRead({
      day,
      kept,
      nowMs,
    });

    const [runCounts, before, after] = await Promise.all([
      Promise.all(
        runs.map(
          async (run: BucketRun): Promise<Map<number, KeptBucket> | number> => {
            return await ExceptionIncreaseBaseline.countRun({
              countQuery: data.countQuery,
              excluded,
              run,
            });
          },
        ),
      ),
      ExceptionIncreaseBaseline.countLive({
        countQuery: data.countQuery,
        excluded,
        from: day.start,
        to: day.wholeStart,
      }),
      ExceptionIncreaseBaseline.countLive({
        countQuery: data.countQuery,
        excluded,
        from: day.wholeEnd,
        to: day.end,
      }),
    ]);

    let total: number = before + after;
    let isChanged: boolean = false;
    // The buckets of a run counted live: none of them is answered from what is kept.
    const countedLive: Set<number> = new Set<number>();

    for (let index: number = 0; index < runs.length; index++) {
      const counted: Map<number, KeptBucket> | number = runCounts[index]!;

      if (typeof counted === "number") {
        total += counted;

        for (const startMs of ExceptionIncreaseBaseline.bucketsOf(
          runs[index]!,
        )) {
          countedLive.add(startMs);
        }

        continue;
      }

      for (const [startMs, bucket] of counted) {
        kept.buckets.set(startMs, bucket);
      }

      isChanged = true;
    }

    for (const startMs of ExceptionIncreaseBaseline.bucketsOf({
      startMs: day.wholeStart.getTime(),
      endMs: day.wholeEnd.getTime(),
    })) {
      if (!countedLive.has(startMs)) {
        total += kept.buckets.get(startMs)?.count || 0;
      }
    }

    if (isChanged) {
      await ExceptionIncreaseBaseline.setCached({
        key: cacheKey,
        kept,
        nowMs,
      });
    }

    return total;
  }

  /*
   * The whole buckets of a day that what is kept cannot answer, side by side
   * in runs: those it does not hold, and those holding an occurrence whose
   * retention ends before the allowance does.
   */
  public static getRunsToRead(data: {
    day: ExceptionIncreaseDay;
    kept: KeptBuckets;
    nowMs: number;
  }): Array<BucketRun> {
    const bucketMs: number = EXCEPTION_INCREASE_BUCKET_SECONDS * 1000;
    const visibleFromMs: number =
      data.nowMs + EXCEPTION_INCREASE_EXPIRY_ALLOWANCE_SECONDS * 1000;
    const runs: Array<BucketRun> = [];
    let run: BucketRun | null = null;

    for (const startMs of ExceptionIncreaseBaseline.bucketsOf({
      startMs: data.day.wholeStart.getTime(),
      endMs: data.day.wholeEnd.getTime(),
    })) {
      const bucket: KeptBucket | undefined = data.kept.buckets.get(startMs);

      if (
        bucket &&
        (bucket.visibleUntilMs === null ||
          bucket.visibleUntilMs >= visibleFromMs)
      ) {
        run = null;
        continue;
      }

      if (run) {
        run.endMs = startMs + bucketMs;
      } else {
        run = { startMs, endMs: startMs + bucketMs };
        runs.push(run);
      }
    }

    return runs;
  }

  /*
   * What decides a day's counts: the project, and the monitor's query but
   * its time - filters, left-out exceptions - written the same way however
   * it was put together. Monitors that ask the same share them.
   */
  public static getCacheKey(data: {
    projectId: ObjectID;
    countQuery: AnalyticsQuery<ExceptionInstance>;
    excluded?: ExcludedExceptions | undefined;
  }): string {
    const digest: string = data.excluded ? data.excluded.getDigest() : "";
    const scope: string = JSON.stringify(
      ExceptionIncreaseBaseline.canonical(
        JSONFunctions.anyObjectToJSONObject({
          query: { ...data.countQuery, time: undefined },
          bucketSeconds: EXCEPTION_INCREASE_BUCKET_SECONDS,
          // The exceptions left out as the counts are added up (#12264).
          ...(digest ? { excludedFingerprints: digest } : {}),
        }),
      ),
    );

    return `${data.projectId.toString()}:${crypto
      .createHash("sha256")
      .update(scope)
      .digest("hex")}`;
  }

  // What is kept, while it answers: null for nothing, or what is an hour old.
  public static fromCache(
    json: JSONObject | null,
    nowMs: number,
  ): KeptBuckets | null {
    if (!json) {
      return null;
    }

    const cacheMs: number = EXCEPTION_INCREASE_CACHE_SECONDS * 1000;
    const readAtMs: unknown = json["readAtMs"];
    const starts: unknown = json["starts"];
    const counts: unknown = json["counts"];
    const visibleUntilMs: unknown = json["visibleUntilMs"];

    if (
      typeof readAtMs !== "number" ||
      readAtMs <= nowMs - cacheMs ||
      // Read in the future by more than a clock is off by: not to be trusted.
      readAtMs > nowMs + cacheMs ||
      !Array.isArray(starts) ||
      !Array.isArray(counts) ||
      !Array.isArray(visibleUntilMs) ||
      counts.length !== starts.length ||
      visibleUntilMs.length !== starts.length
    ) {
      return null;
    }

    const buckets: Map<number, KeptBucket> = new Map<number, KeptBucket>();

    for (let index: number = 0; index < starts.length; index++) {
      const startMs: unknown = starts[index];
      const count: unknown = counts[index];
      const until: unknown = visibleUntilMs[index];

      if (
        typeof startMs !== "number" ||
        typeof count !== "number" ||
        (until !== null && typeof until !== "number")
      ) {
        return null;
      }

      buckets.set(startMs, { count, visibleUntilMs: until as number | null });
    }

    return { readAtMs, buckets };
  }

  // What is kept, as the cache holds it.
  public static toCache(kept: KeptBuckets): JSONObject {
    const starts: Array<number> = Array.from(kept.buckets.keys()).sort(
      (a: number, b: number): number => {
        return a - b;
      },
    );

    return {
      readAtMs: kept.readAtMs,
      starts,
      counts: starts.map((startMs: number): number => {
        return kept.buckets.get(startMs)!.count;
      }),
      visibleUntilMs: starts.map((startMs: number): number | null => {
        return kept.buckets.get(startMs)!.visibleUntilMs;
      }),
    } as JSONObject;
  }

  /*
   * The window's own query over [from, to), as the day was always read, but
   * exact. The usual count is a denominator, and a usual count of 0 is taken
   * as 1 (getExceptionIncreasePercent). A count that the time limit stopped
   * must therefore fail rather than read as 0, which the default count does
   * for a threshold. Otherwise a slow ClickHouse would make any window look
   * like a steep increase (#12513). The check then fails without judging, as
   * the crash-rate reads do.
   *
   * With exceptions to leave out, the stretch is counted per fingerprint
   * and those are left out of the sum (ExceptionMonitorExclusion, #12264): a
   * grouped read the time limit stops fails too.
   */
  private static async countLive(data: {
    countQuery: AnalyticsQuery<ExceptionInstance>;
    excluded: ExcludedExceptions;
    from: Date;
    to: Date;
  }): Promise<number> {
    if (data.from.getTime() >= data.to.getTime()) {
      return 0;
    }

    const query: AnalyticsQuery<ExceptionInstance> = {
      ...data.countQuery,
      time: TelemetryCheckWindow.from(data.from, data.to),
    };

    if (data.excluded.size > 0) {
      return ExceptionMonitorExclusion.countKept(
        await ExceptionInstanceService.countByFingerprint({
          query,
          props: { isRoot: true },
        }),
        data.excluded,
      );
    }

    const count: PositiveNumber = await ExceptionInstanceService.countBy({
      query,
      // As the window's own count is read (MonitorTelemetryMonitor).
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      exact: true,
      props: { isRoot: true },
    });

    return count.toNumber();
  }

  /*
   * A run's buckets, each counted, to keep. A read that fails keeps nothing:
   * the run is counted live, as one stretch of the day, and its number is
   * what comes back.
   *
   * A read that the time limit stopped is not counted again: a count of the
   * same stretch would take as long, and the check fails without judging
   * either way (#12513).
   */
  private static async countRun(data: {
    countQuery: AnalyticsQuery<ExceptionInstance>;
    excluded: ExcludedExceptions;
    run: BucketRun;
  }): Promise<Map<number, KeptBucket> | number> {
    try {
      return await ExceptionIncreaseBaseline.readRun(data);
    } catch (err) {
      if (AnalyticsDatabaseService.isQueryTimeoutError(err)) {
        throw err;
      }

      logger.warn(
        "Could not count the day before an Exceptions monitor's window in buckets; counting it as one stretch instead.",
      );
      logger.warn(err);

      return await ExceptionIncreaseBaseline.countLive({
        countQuery: data.countQuery,
        excluded: data.excluded,
        from: new Date(data.run.startMs),
        to: new Date(data.run.endMs),
      });
    }
  }

  private static async readRun(data: {
    countQuery: AnalyticsQuery<ExceptionInstance>;
    excluded: ExcludedExceptions;
    run: BucketRun;
  }): Promise<Map<number, KeptBucket>> {
    const windows: Array<WindowCount> =
      await ExceptionMonitorExclusion.countKeptPerWindow({
        countQuery: {
          ...data.countQuery,
          time: TelemetryCheckWindow.from(
            new Date(data.run.startMs),
            new Date(data.run.endMs),
          ),
        },
        excluded: data.excluded,
        windowInSeconds: EXCEPTION_INCREASE_BUCKET_SECONDS,
        windowsStartAt: new Date(data.run.startMs),
        withVisibleUntil: true,
      });

    // The buckets nothing happened in are kept too: as 0.
    const buckets: Map<number, KeptBucket> = new Map<number, KeptBucket>();

    for (const startMs of ExceptionIncreaseBaseline.bucketsOf(data.run)) {
      buckets.set(startMs, { count: 0, visibleUntilMs: null });
    }

    for (const window of windows) {
      const startMs: number = window.time.getTime();

      if (!buckets.has(startMs)) {
        throw new Error(
          `A count per bucket came back with a bucket it did not ask for, at ${window.time.toISOString()}.`,
        );
      }

      buckets.set(startMs, {
        count: window.count,
        visibleUntilMs: window.visibleUntil
          ? window.visibleUntil.getTime()
          : null,
      });
    }

    return buckets;
  }

  // The start of each bucket of a run (ms).
  private static bucketsOf(run: BucketRun): Array<number> {
    const bucketMs: number = EXCEPTION_INCREASE_BUCKET_SECONDS * 1000;
    const starts: Array<number> = [];

    for (
      let startMs: number = run.startMs;
      startMs < run.endMs;
      startMs += bucketMs
    ) {
      starts.push(startMs);
    }

    return starts;
  }

  /*
   * The same query written the same way: keys in order, and the values of
   * a set - IN, NOT IN, has all - in order, so the left-out exceptions
   * listed in another order (they come most recently seen first) are the
   * same query.
   */
  private static canonical(value: unknown): unknown {
    if (Array.isArray(value)) {
      return value.map((item: unknown): unknown => {
        return ExceptionIncreaseBaseline.canonical(item);
      });
    }

    if (!value || typeof value !== "object") {
      return value;
    }

    const object: Record<string, unknown> = value as Record<string, unknown>;
    const copy: Record<string, unknown> = {};

    for (const key of Object.keys(object).sort()) {
      copy[key] = ExceptionIncreaseBaseline.canonical(object[key]);
    }

    if (
      typeof copy["_type"] === "string" &&
      SET_OPERATOR_TYPES.includes(copy["_type"]) &&
      Array.isArray(copy["value"])
    ) {
      copy["value"] = (copy["value"] as Array<unknown>)
        .map((item: unknown): string => {
          return JSON.stringify(item);
        })
        .sort()
        .map((item: string): unknown => {
          return JSON.parse(item);
        });
    }

    return copy;
  }

  // The cache only saves reads: without it, a check still counts its day.
  private static async getCached(key: string): Promise<JSONObject | null> {
    try {
      return await GlobalCache.getJSONObject(
        EXCEPTION_INCREASE_CACHE_NAMESPACE,
        key,
      );
    } catch (err) {
      logger.debug("Could not read the kept exception counts from cache");
      logger.debug(err);
      return null;
    }
  }

  // Kept until it is an hour old, as fromCache reads it.
  private static async setCached(data: {
    key: string;
    kept: KeptBuckets;
    nowMs: number;
  }): Promise<void> {
    const expiresInSeconds: number = Math.ceil(
      (data.kept.readAtMs +
        EXCEPTION_INCREASE_CACHE_SECONDS * 1000 -
        data.nowMs) /
        1000,
    );

    if (expiresInSeconds <= 0) {
      return;
    }

    try {
      await GlobalCache.setJSON(
        EXCEPTION_INCREASE_CACHE_NAMESPACE,
        data.key,
        ExceptionIncreaseBaseline.toCache(data.kept),
        { expiresInSeconds },
      );
    } catch (err) {
      logger.debug("Could not keep the exception counts in cache");
      logger.debug(err);
    }
  }
}
