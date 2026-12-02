import { createHash } from "crypto";
import GlobalCache, {
  CacheStringEntry,
} from "../../../../Infrastructure/GlobalCache";
import Redis from "../../../../Infrastructure/Redis";
import { JSONObject, JSONValue } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import logger from "../../../Logger";
import { AddressRequestsSourceReading } from "./AddressRequests";

/*
 * AN ADDRESS'S REQUESTS, COUNTED ONCE: what the checks of an address's
 * steps read (AddressRequests), kept by the quarter hour, so a check asks
 * ClickHouse only for what nobody has counted yet.
 *
 * "Block this address" and "Check nothing else from it got through" read
 * every request from the address since an hour before the case's first
 * detection, up to three days back, each time they are checked: every five
 * minutes while the case is open. An access log line names its client in
 * its body as often as in its attributes, and no index narrows a body, so
 * each read of the logs read every line the project sent over the window -
 * hundreds of gigabytes a read for a project that sends tens of gigabytes
 * of logs a day, close to the 30 seconds a read may run, and a read that
 * ran out of time was made again two minutes later, for as long as the
 * case was open.
 *
 * So a window is read in quarter hours:
 *
 *   counted  a quarter hour that ended at least an hour ago - a line that
 *            reaches OneUptime late has had an hour to arrive - and before
 *            the last half hour, whose requests are always read as they
 *            are: its requests from the address, how far they got, when
 *            the first and last of them came, and up to 20 traces of those
 *            that got through, counted once and kept here;
 *   read     the rest of the window - the last hour or so, the quarter hour
 *            the window's start falls in, and the one a step was done in
 *            when requests came both before and after that moment - read
 *            from ClickHouse each time, as before.
 *
 * A window nothing was kept for yet is counted first, an hour a read - a
 * read the heaviest project's logs finish well inside the 30 seconds one
 * may run - the newest first, for up to 20 seconds a check. What a check
 * could not count in that time its next check counts a minute later, from
 * where it stopped, and until then the step says OneUptime could not read
 * the app's requests just now, never "no requests". A check that counted
 * nothing it could keep - a read that failed, a cache that would not keep
 * it - is a read that failed, and is tried again later each time.
 *
 * What a quarter hour holds is the same for every step and every case about
 * the address, so it is kept by project, source and address - the address
 * hashed, so no key names it - for four days: past the last window that
 * reads it. Never a reason to fail a check: a quarter hour that cannot be
 * read from here, or kept, is read from ClickHouse.
 */

// How long a stretch of a window is counted for at once.
export const ADDRESS_REQUESTS_BUCKET_MINUTES: number = 15;

// How long after a quarter hour ends its count is kept: a line may reach OneUptime late.
export const ADDRESS_REQUESTS_SETTLE_MINUTES: number = 60;

// The most quarter hours one read counts: an hour.
export const ADDRESS_REQUESTS_BUCKETS_PER_READ: number = 4;

// The most quarter hours a window is counted in: a week, past any window a check reads.
export const ADDRESS_REQUESTS_MAX_BUCKETS: number = 7 * 24 * 4;

/*
 * How long a check spends counting what nobody counted yet before it
 * leaves the rest to its next check. Each read is bounded on its own
 * (ADDRESS_REQUESTS_READ_LIMIT).
 */
export const ADDRESS_REQUESTS_CATCH_UP_BUDGET_MS: number = 20 * 1000;

// How long a quarter hour's count is kept: three days of window, and a day more.
export const ADDRESS_REQUESTS_BUCKET_EXPIRES_IN_SECONDS: number =
  4 * 24 * 60 * 60;

// Where the counts are kept; a new version when what a count holds changes.
export const ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE: string =
  "security-case-address-requests-v1";

const MINUTE: number = 60 * 1000;

export const ADDRESS_REQUESTS_BUCKET_MS: number =
  ADDRESS_REQUESTS_BUCKET_MINUTES * MINUTE;

// The two sources of an app's requests, each counted on its own.
export enum AddressRequestsSource {
  Spans = "spans",
  Logs = "logs",
}

// One quarter hour of an address's requests, in one source.
export interface AddressRequestsBucket {
  start: Date;
  total: number;
  firstSeenAt: Date | null;
  lastSeenAt: Date | null;
  rejected: number;
  through: number;
  unknown: number;
  // The first of those that got past the app's checks.
  firstThroughAt: Date | null;
  throughTraceIds: Array<string>;
}

/*
 * A stretch of a window read from ClickHouse: from `start` to just before
 * `end`, or to `end` itself - the window's last moment.
 */
export interface AddressRequestsTimeRange {
  start: Date;
  end: Date;
  isEndIncluded: boolean;
}

// How a window is read: the quarter hours counted before, and the rest.
export interface AddressRequestsReadPlan {
  counted: Array<AddressRequestsBucket>;
  ranges: Array<AddressRequestsTimeRange>;
}

export function getEmptyBucket(start: Date): AddressRequestsBucket {
  return {
    start,
    total: 0,
    firstSeenAt: null,
    lastSeenAt: null,
    rejected: 0,
    through: 0,
    unknown: 0,
    firstThroughAt: null,
    throughTraceIds: [],
  };
}

/*
 * The quarter hours of a window whose count is kept, the oldest first: each
 * wholly inside the window, ended at least ADDRESS_REQUESTS_SETTLE_MINUTES
 * before `now`, and ended before `recentSince` - the requests a check calls
 * recent are always read as they are.
 */
export function getCountedBucketStarts(data: {
  start: Date;
  end: Date;
  now: Date;
  recentSince: Date;
}): Array<Date> {
  const settledBy: number = Math.min(
    data.end.getTime(),
    data.now.getTime() - ADDRESS_REQUESTS_SETTLE_MINUTES * MINUTE,
    data.recentSince.getTime(),
  );
  const firstStart: number = Math.max(
    Math.ceil(data.start.getTime() / ADDRESS_REQUESTS_BUCKET_MS) *
      ADDRESS_REQUESTS_BUCKET_MS,
    // A window longer than any a check reads is counted over its last week.
    (Math.floor(settledBy / ADDRESS_REQUESTS_BUCKET_MS) -
      ADDRESS_REQUESTS_MAX_BUCKETS) *
      ADDRESS_REQUESTS_BUCKET_MS,
  );
  const starts: Array<Date> = [];

  for (
    let start: number = firstStart;
    start + ADDRESS_REQUESTS_BUCKET_MS <= settledBy;
    start += ADDRESS_REQUESTS_BUCKET_MS
  ) {
    starts.push(new Date(start));
  }

  return starts;
}

/*
 * The reads that count the quarter hours nobody counted yet: each a run of
 * them one after another, at most ADDRESS_REQUESTS_BUCKETS_PER_READ, the
 * newest first.
 */
export function getCatchUpReads(
  starts: Array<Date>,
): Array<{ start: Date; end: Date; starts: Array<Date> }> {
  const newestFirst: Array<Date> = [...starts].sort(
    (left: Date, right: Date): number => {
      return right.getTime() - left.getTime();
    },
  );
  const reads: Array<{ start: Date; end: Date; starts: Array<Date> }> = [];
  let run: Array<Date> = [];

  const close: () => void = (): void => {
    if (run.length === 0) {
      return;
    }

    const oldestFirst: Array<Date> = [...run].reverse();

    reads.push({
      start: oldestFirst[0]!,
      end: new Date(
        oldestFirst[oldestFirst.length - 1]!.getTime() +
          ADDRESS_REQUESTS_BUCKET_MS,
      ),
      starts: oldestFirst,
    });
    run = [];
  };

  for (const start of newestFirst) {
    const previous: Date | undefined = run[run.length - 1];

    if (
      previous &&
      (previous.getTime() - start.getTime() !== ADDRESS_REQUESTS_BUCKET_MS ||
        run.length >= ADDRESS_REQUESTS_BUCKETS_PER_READ)
    ) {
      close();
    }

    run.push(start);
  }

  close();

  return reads;
}

// How a quarter hour's requests stand to the moment a step was done: all after it, none, or some each side.
enum SinceShare {
  All = "All",
  None = "None",
  Split = "Split",
}

function getSinceShare(
  bucket: AddressRequestsBucket,
  since: Date | null,
): SinceShare {
  if (!since) {
    return SinceShare.All;
  }

  const moment: number = since.getTime();
  const start: number = bucket.start.getTime();

  // A request counts after the moment when it came strictly after it.
  if (start > moment) {
    return SinceShare.All;
  }

  if (start + ADDRESS_REQUESTS_BUCKET_MS <= moment || bucket.total === 0) {
    return SinceShare.None;
  }

  /*
   * A count keeps its moments to the millisecond, ClickHouse to the
   * nanosecond: a request in the moment's own millisecond may be either
   * side of it, so that quarter hour is read again.
   */
  if (bucket.lastSeenAt && bucket.lastSeenAt.getTime() < moment) {
    return SinceShare.None;
  }

  if (bucket.firstSeenAt && bucket.firstSeenAt.getTime() > moment) {
    return SinceShare.All;
  }

  return SinceShare.Split;
}

/*
 * How a window is read, given the quarter hours counted before: each of
 * them counted, but the one a step was done in when its requests came both
 * before and after that moment - and the rest of the window read, as
 * stretches between them.
 */
export function planAddressRequestsRead(data: {
  start: Date;
  end: Date;
  since: Date | null;
  buckets: Array<AddressRequestsBucket>;
}): AddressRequestsReadPlan {
  const counted: Array<AddressRequestsBucket> = data.buckets
    .filter((bucket: AddressRequestsBucket): boolean => {
      return (
        bucket.start.getTime() >= data.start.getTime() &&
        bucket.start.getTime() + ADDRESS_REQUESTS_BUCKET_MS <=
          data.end.getTime() &&
        getSinceShare(bucket, data.since) !== SinceShare.Split
      );
    })
    .sort(
      (left: AddressRequestsBucket, right: AddressRequestsBucket): number => {
        return left.start.getTime() - right.start.getTime();
      },
    );
  const ranges: Array<AddressRequestsTimeRange> = [];
  let readFrom: number = data.start.getTime();

  for (const bucket of counted) {
    const start: number = bucket.start.getTime();

    if (start > readFrom) {
      ranges.push({
        start: new Date(readFrom),
        end: new Date(start),
        isEndIncluded: false,
      });
    }

    readFrom = Math.max(readFrom, start + ADDRESS_REQUESTS_BUCKET_MS);
  }

  // The window's last moment is in it: a request then is read.
  if (readFrom <= data.end.getTime()) {
    ranges.push({
      start: new Date(readFrom),
      end: data.end,
      isEndIncluded: true,
    });
  }

  return { counted, ranges };
}

function earliest(left: Date | null, right: Date | null): Date | null {
  if (!left || !right) {
    return left || right;
  }

  return left.getTime() <= right.getTime() ? left : right;
}

function latest(left: Date | null, right: Date | null): Date | null {
  if (!left || !right) {
    return left || right;
  }

  return left.getTime() >= right.getTime() ? left : right;
}

/*
 * The quarter hours counted before, as one reading over them: their counts
 * added, their first and last moments, and those after `since` - every
 * request of a quarter hour after it, or none (planAddressRequestsRead
 * reads one split by it again). None of them is recent: those are read.
 */
export function sumBuckets(data: {
  buckets: Array<AddressRequestsBucket>;
  since: Date | null;
  maxTraces: number;
}): AddressRequestsSourceReading {
  const reading: AddressRequestsSourceReading = {
    total: 0,
    firstSeenAt: null,
    lastSeenAt: null,
    afterSince: 0,
    firstAfterSince: null,
    rejected: 0,
    through: 0,
    unknown: 0,
    throughAfterSince: 0,
    firstThroughAfterSince: null,
    recent: 0,
    throughTraceIds: [],
  };
  const traceIds: Set<string> = new Set();
  const newestFirst: Array<AddressRequestsBucket> = [...data.buckets].sort(
    (left: AddressRequestsBucket, right: AddressRequestsBucket): number => {
      return right.start.getTime() - left.start.getTime();
    },
  );

  for (const bucket of newestFirst) {
    if (bucket.total === 0) {
      continue;
    }

    reading.total += bucket.total;
    reading.firstSeenAt = earliest(reading.firstSeenAt, bucket.firstSeenAt);
    reading.lastSeenAt = latest(reading.lastSeenAt, bucket.lastSeenAt);
    reading.rejected += bucket.rejected;
    reading.through += bucket.through;
    reading.unknown += bucket.unknown;

    if (getSinceShare(bucket, data.since) === SinceShare.All) {
      reading.afterSince += bucket.total;
      reading.firstAfterSince = earliest(
        reading.firstAfterSince,
        bucket.firstSeenAt,
      );
      reading.throughAfterSince += bucket.through;
      reading.firstThroughAfterSince = earliest(
        reading.firstThroughAfterSince,
        bucket.firstThroughAt,
      );
    }

    for (const traceId of bucket.throughTraceIds) {
      if (traceIds.size < data.maxTraces) {
        traceIds.add(traceId);
      }
    }
  }

  reading.throughTraceIds = Array.from(traceIds);

  return reading;
}

// ---------- Kept ----------

// Where a quarter hour of an address's requests is kept: by project, source and the address hashed.
export function getBucketCacheKey(data: {
  projectId: ObjectID;
  source: AddressRequestsSource;
  address: string;
  start: Date;
}): string {
  const address: string = createHash("sha256")
    .update(data.address)
    .digest("hex")
    .slice(0, 32);

  return `${data.projectId.toString()}-${data.source}-${address}-${data.start.getTime()}`;
}

// A quarter hour as it is kept: short names, its moments as epoch milliseconds.
export function writeBucket(bucket: AddressRequestsBucket): string {
  if (bucket.total === 0) {
    return JSON.stringify({ t: 0 });
  }

  return JSON.stringify({
    t: bucket.total,
    f: bucket.firstSeenAt ? bucket.firstSeenAt.getTime() : null,
    l: bucket.lastSeenAt ? bucket.lastSeenAt.getTime() : null,
    r: bucket.rejected,
    h: bucket.through,
    u: bucket.unknown,
    ft: bucket.firstThroughAt ? bucket.firstThroughAt.getTime() : null,
    ids: bucket.throughTraceIds,
  });
}

function readWhole(value: JSONValue | undefined): number | null {
  return typeof value === "number" && Number.isInteger(value) && value >= 0
    ? value
    : null;
}

function readMoment(value: JSONValue | undefined): Date | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0
    ? new Date(value)
    : null;
}

/*
 * A quarter hour as it was kept, read back; null for one that was not, or
 * that holds anything else - it is read from ClickHouse again.
 */
export function readBucket(
  value: string | null,
  start: Date,
): AddressRequestsBucket | null {
  if (!value) {
    return null;
  }

  let kept: JSONValue;

  try {
    kept = JSON.parse(value) as JSONValue;
  } catch {
    return null;
  }

  if (!kept || typeof kept !== "object" || Array.isArray(kept)) {
    return null;
  }

  const count: JSONObject = kept as JSONObject;
  const total: number | null = readWhole(count["t"]);

  if (total === null) {
    return null;
  }

  if (total === 0) {
    return getEmptyBucket(start);
  }

  const firstSeenAt: Date | null = readMoment(count["f"]);
  const lastSeenAt: Date | null = readMoment(count["l"]);
  const rejected: number | null = readWhole(count["r"]);
  const through: number | null = readWhole(count["h"]);
  const unknown: number | null = readWhole(count["u"]);

  if (
    !firstSeenAt ||
    !lastSeenAt ||
    rejected === null ||
    through === null ||
    unknown === null
  ) {
    return null;
  }

  const traceIds: JSONValue | undefined = count["ids"];

  return {
    start,
    total,
    firstSeenAt,
    lastSeenAt,
    rejected,
    through,
    unknown,
    firstThroughAt: readMoment(count["ft"]),
    throughTraceIds: Array.isArray(traceIds)
      ? (traceIds as Array<JSONValue>).filter(
          (traceId: JSONValue): traceId is string => {
            return typeof traceId === "string" && traceId.length > 0;
          },
        )
      : [],
  };
}

// Where the counts of one source of one address's requests are read from and kept.
export interface AddressRequestsBucketStore {
  // The counts kept of these quarter hours, by their start; one missing was not kept.
  read(starts: Array<Date>): Promise<Map<number, AddressRequestsBucket>>;
  // Whether they were kept: a count that was not is counted again by the next check.
  keep(buckets: Array<AddressRequestsBucket>): Promise<boolean>;
}

// The counts kept in the cache every worker shares, for one source of one address's requests.
export function getCachedBucketStore(data: {
  projectId: ObjectID;
  source: AddressRequestsSource;
  address: string;
}): AddressRequestsBucketStore {
  const keyOf: (start: Date) => string = (start: Date): string => {
    return getBucketCacheKey({ ...data, start });
  };

  return {
    read: async (
      starts: Array<Date>,
    ): Promise<Map<number, AddressRequestsBucket>> => {
      const kept: Map<number, AddressRequestsBucket> = new Map();

      if (starts.length === 0 || !Redis.isConnected()) {
        return kept;
      }

      try {
        const values: Array<string | null> = await GlobalCache.getStrings(
          ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE,
          starts.map(keyOf),
        );

        starts.forEach((start: Date, index: number): void => {
          const bucket: AddressRequestsBucket | null = readBucket(
            values[index] || null,
            start,
          );

          if (bucket) {
            kept.set(start.getTime(), bucket);
          }
        });
      } catch (error) {
        logger.warn(
          `AddressRequestBuckets: could not read the counts kept of an address's ${data.source} in project ${data.projectId.toString()}; they are read from ClickHouse. ${String(error)}`,
        );
      }

      return kept;
    },
    keep: async (buckets: Array<AddressRequestsBucket>): Promise<boolean> => {
      if (buckets.length === 0) {
        return true;
      }

      if (!Redis.isConnected()) {
        return false;
      }

      try {
        await GlobalCache.setStrings(
          ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE,
          buckets.map((bucket: AddressRequestsBucket): CacheStringEntry => {
            return { key: keyOf(bucket.start), value: writeBucket(bucket) };
          }),
          { expiresInSeconds: ADDRESS_REQUESTS_BUCKET_EXPIRES_IN_SECONDS },
        );

        return true;
      } catch (error) {
        logger.warn(
          `AddressRequestBuckets: could not keep the counts of an address's ${data.source} in project ${data.projectId.toString()}; the next check reads them from ClickHouse again. ${String(error)}`,
        );

        return false;
      }
    },
  };
}
