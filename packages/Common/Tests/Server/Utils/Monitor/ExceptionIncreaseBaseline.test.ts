import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ExceptionIncreaseBaseline, {
  BucketRun,
  EXCEPTION_INCREASE_BUCKET_SECONDS,
  EXCEPTION_INCREASE_CACHE_NAMESPACE,
  EXCEPTION_INCREASE_CACHE_SECONDS,
  EXCEPTION_INCREASE_EXPIRY_ALLOWANCE_SECONDS,
  EXCEPTION_INCREASE_SETTLING_SECONDS,
  ExceptionIncreaseDay,
  KeptBucket,
  KeptBuckets,
} from "../../../../Server/Utils/Monitor/ExceptionIncreaseBaseline";
import ExceptionMonitorMeasureReader, {
  ExceptionMonitorMeasures,
} from "../../../../Server/Utils/Monitor/ExceptionMonitorMeasures";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import {
  Results,
  WindowCount,
} from "../../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import GlobalCache, {
  CacheSetOptions,
} from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import AnalyticsQuery from "../../../../Server/Types/AnalyticsDatabase/Query";
import CountBy from "../../../../Server/Types/AnalyticsDatabase/CountBy";
import ExceptionInstance from "../../../../Models/AnalyticsModels/ExceptionInstance";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import Search from "../../../../Types/BaseDatabase/Search";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import { CheckOn, FilterType } from "../../../../Types/Monitor/CriteriaFilter";
import {
  EXCEPTION_BASELINE_LOOKBACK_SECONDS,
  getExceptionIncreasePercent,
} from "../../../../Types/Monitor/ExceptionMonitor/ExceptionMonitorEvaluation";
import MonitorCriteria from "../../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import { MonitorStepExceptionMonitorUtil } from "../../../../Types/Monitor/MonitorStepExceptionMonitor";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import QueryTimeoutException from "../../../../Types/Exception/QueryTimeoutException";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";

/*
 * #12242: Exception Increase's day before the window, counted in ten-minute
 * buckets that are kept for an hour. ClickHouse is played by a world of
 * occurrences, each seen by a read only once it has arrived and until its
 * retentionDate (as getRetentionReadFilter has it), and the cache by a map
 * that keeps what GlobalCache would: the JSON it writes, until it expires.
 * Whatever the checks, a count is the one a read of the whole day makes at
 * the same moment - but for an occurrence that arrived late into a bucket
 * already kept, which counts within the hour.
 */

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = EXCEPTION_BASELINE_LOOKBACK_SECONDS * 1000;
const BUCKET: number = EXCEPTION_INCREASE_BUCKET_SECONDS * 1000;
const SETTLING: number = EXCEPTION_INCREASE_SETTLING_SECONDS * 1000;
const ALLOWANCE: number = EXCEPTION_INCREASE_EXPIRY_ALLOWANCE_SECONDS * 1000;
const CACHE: number = EXCEPTION_INCREASE_CACHE_SECONDS * 1000;

// A bucket's start: noon.
const T0: number = Date.UTC(2026, 10, 30, 12, 0, 0);

const PROJECT_ID: ObjectID = new ObjectID("7800000000000000000000c1");
const SERVICE_ID: ObjectID = new ObjectID("7800000000000000000000c2");

interface Occurrence {
  timeMs: number;
  // When it reached ClickHouse: no read sees it before.
  arrivedAtMs: number;
  // Its retentionDate: no read sees it after.
  retentionMs: number;
}

let occurrences: Array<Occurrence>;
// The clock of this server and of ClickHouse.
let nowMs: number;
let liveReads: Array<BucketRun>;
let bucketReads: Array<BucketRun>;
let cache: Map<string, { value: string; expiresAtMs: number }>;
let cacheWrites: Array<{ key: string; expiresInSeconds: number }>;

function query(
  overrides: Partial<AnalyticsQuery<ExceptionInstance>> = {},
): AnalyticsQuery<ExceptionInstance> {
  return {
    projectId: PROJECT_ID,
    primaryEntityId: new Includes([SERVICE_ID]),
    environment: new Includes(["production"]),
    message: new Search("cart"),
    fingerprint: new IncludesNone(["resolved-1", "resolved-2"]),
    // The window's own time, which the day replaces.
    time: new InBetween<Date>(new Date(T0 - MINUTE), new Date(T0), {
      includesEnd: false,
    }),
    ...overrides,
  };
}

function isVisible(occurrence: Occurrence): boolean {
  return occurrence.arrivedAtMs <= nowMs && occurrence.retentionMs >= nowMs;
}

function countIn(fromMs: number, toMs: number): number {
  return occurrences.filter((occurrence: Occurrence): boolean => {
    return (
      isVisible(occurrence) &&
      occurrence.timeMs >= fromMs &&
      occurrence.timeMs < toMs
    );
  }).length;
}

function rangeOf(time: unknown): BucketRun {
  const range: InBetween<Date> = time as InBetween<Date>;

  // Its start and not its end, as every read of a check's time.
  expect(range.includesEnd).toBe(false);

  return {
    startMs: new Date(range.startValue).getTime(),
    endMs: new Date(range.endValue).getTime(),
  };
}

// What one read of the whole day counts now: what the monitor always read.
function uncached(windowStartMs: number): number {
  return countIn(windowStartMs - DAY, windowStartMs);
}

async function countDay(
  windowStartMs: number,
  countQuery: AnalyticsQuery<ExceptionInstance> = query(),
): Promise<number> {
  return await ExceptionIncreaseBaseline.countDayBefore({
    projectId: PROJECT_ID,
    countQuery,
    windowStart: new Date(windowStartMs),
    now: new Date(nowMs),
  });
}

// One occurrence every `stepMs` from `fromMs` up to `toMs`, here long ago and kept long.
function steady(
  fromMs: number,
  toMs: number,
  stepMs: number,
): Array<Occurrence> {
  const made: Array<Occurrence> = [];

  for (let timeMs: number = fromMs; timeMs < toMs; timeMs += stepMs) {
    made.push({
      timeMs,
      arrivedAtMs: timeMs,
      retentionMs: timeMs + 30 * DAY,
    });
  }

  return made;
}

function totalLength(runs: Array<BucketRun>): number {
  return runs.reduce((total: number, run: BucketRun): number => {
    return total + (run.endMs - run.startMs);
  }, 0);
}

beforeEach(() => {
  occurrences = steady(T0 - 3 * DAY, T0 + DAY, 7 * MINUTE + 13 * 1000 + 250);
  nowMs = T0;
  liveReads = [];
  bucketReads = [];
  cache = new Map<string, { value: string; expiresAtMs: number }>();
  cacheWrites = [];

  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  jest.spyOn(ExceptionInstanceService, "countBy").mockImplementation((async (
    countBy: CountBy<ExceptionInstance>,
  ): Promise<PositiveNumber> => {
    const run: BucketRun = rangeOf(countBy.query.time);

    liveReads.push(run);

    return new PositiveNumber(countIn(run.startMs, run.endMs));
  }) as never);

  jest
    .spyOn(ExceptionInstanceService, "countPerWindow")
    .mockImplementation((async (data: {
      query: AnalyticsQuery<ExceptionInstance>;
      timeColumnName: string;
      windowInSeconds: number;
      windowsStartAt?: Date | undefined;
      withVisibleUntil?: boolean | undefined;
    }): Promise<Array<WindowCount>> => {
      const run: BucketRun = rangeOf(data.query.time);

      expect(data.timeColumnName).toBe("time");
      expect(data.windowInSeconds).toBe(EXCEPTION_INCREASE_BUCKET_SECONDS);
      expect(data.windowsStartAt!.getTime()).toBe(run.startMs);
      expect(data.withVisibleUntil).toBe(true);
      // The rest of the window's query is kept.
      expect(data.query.fingerprint).toEqual(
        new IncludesNone(["resolved-1", "resolved-2"]),
      );

      bucketReads.push(run);

      const windows: Map<number, WindowCount> = new Map<number, WindowCount>();

      for (const occurrence of occurrences) {
        if (
          !isVisible(occurrence) ||
          occurrence.timeMs < run.startMs ||
          occurrence.timeMs >= run.endMs
        ) {
          continue;
        }

        const startMs: number =
          run.startMs +
          Math.floor((occurrence.timeMs - run.startMs) / BUCKET) * BUCKET;
        const window: WindowCount = windows.get(startMs) || {
          time: new Date(startMs),
          count: 0,
          visibleUntil: new Date(occurrence.retentionMs),
        };

        window.count++;
        window.visibleUntil = new Date(
          Math.min(window.visibleUntil!.getTime(), occurrence.retentionMs),
        );
        windows.set(startMs, window);
      }

      return Array.from(windows.values()).sort(
        (a: WindowCount, b: WindowCount): number => {
          return a.time.getTime() - b.time.getTime();
        },
      );
    }) as never);

  // What GlobalCache keeps: the JSON it writes, until it expires.
  jest.spyOn(GlobalCache, "getJSONObject").mockImplementation((async (
    namespace: string,
    key: string,
  ): Promise<JSONObject | null> => {
    expect(namespace).toBe(EXCEPTION_INCREASE_CACHE_NAMESPACE);

    const entry: { value: string; expiresAtMs: number } | undefined =
      cache.get(key);

    if (!entry || entry.expiresAtMs <= nowMs) {
      return null;
    }

    return JSONFunctions.deserialize(
      JSONFunctions.parse(entry.value) as JSONObject,
    );
  }) as never);

  jest.spyOn(GlobalCache, "setJSON").mockImplementation((async (
    namespace: string,
    key: string,
    value: JSONObject,
    options: CacheSetOptions,
  ): Promise<void> => {
    expect(namespace).toBe(EXCEPTION_INCREASE_CACHE_NAMESPACE);

    cache.set(key, {
      value: JSON.stringify(JSONFunctions.serialize(value)),
      expiresAtMs: nowMs + options.expiresInSeconds * 1000,
    });
    cacheWrites.push({ key, expiresInSeconds: options.expiresInSeconds });
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the day before a window, in parts", () => {
  test("a window that starts on a bucket: the day does too, and its newest ten minutes are live", () => {
    const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
      new Date(T0),
    );

    expect(day.start.toISOString()).toBe("2026-11-29T12:00:00.000Z");
    expect(day.wholeStart.toISOString()).toBe("2026-11-29T12:00:00.000Z");
    expect(day.wholeEnd.toISOString()).toBe("2026-11-30T11:50:00.000Z");
    expect(day.end.toISOString()).toBe("2026-11-30T12:00:00.000Z");
  });

  test("a window that starts anywhere: the part of a bucket its day starts in, and up to twenty minutes at its end, are live", () => {
    const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
      new Date(T0 + 3 * MINUTE + 27250),
    );

    expect(day.start.toISOString()).toBe("2026-11-29T12:03:27.250Z");
    expect(day.wholeStart.toISOString()).toBe("2026-11-29T12:10:00.000Z");
    expect(day.wholeEnd.toISOString()).toBe("2026-11-30T11:50:00.000Z");
    expect(day.end.toISOString()).toBe("2026-11-30T12:03:27.250Z");
  });

  test("whatever the window, the parts cover the day exactly, in whole buckets that have settled", () => {
    const random: SeededRandom = seededRandom(12242);

    for (let round: number = 0; round < 5000; round++) {
      const windowStartMs: number = T0 + random(14 * DAY);
      const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
        new Date(windowStartMs),
      );
      const wholeStartMs: number = day.wholeStart.getTime();
      const wholeEndMs: number = day.wholeEnd.getTime();

      expect(day.end.getTime()).toBe(windowStartMs);
      expect(day.start.getTime()).toBe(windowStartMs - DAY);
      expect(wholeStartMs % BUCKET).toBe(0);
      expect(wholeEndMs % BUCKET).toBe(0);
      expect(wholeStartMs - day.start.getTime()).toBeGreaterThanOrEqual(0);
      expect(wholeStartMs - day.start.getTime()).toBeLessThan(BUCKET);
      expect(windowStartMs - wholeEndMs).toBeGreaterThanOrEqual(SETTLING);
      expect(windowStartMs - wholeEndMs).toBeLessThan(SETTLING + BUCKET);
      expect(wholeEndMs).toBeGreaterThan(wholeStartMs);
    }
  });
});

describe("which whole buckets are read", () => {
  const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
    new Date(T0),
  );
  const first: number = day.wholeStart.getTime();

  function keptWith(entries: Array<[number, KeptBucket]>): KeptBuckets {
    return { readAtMs: T0, buckets: new Map<number, KeptBucket>(entries) };
  }

  test("nothing kept: the day's whole buckets, in one run", () => {
    expect(
      ExceptionIncreaseBaseline.getRunsToRead({
        day,
        kept: keptWith([]),
        nowMs: T0,
      }),
    ).toEqual([{ startMs: first, endMs: day.wholeEnd.getTime() }]);
  });

  test("everything kept: none", () => {
    const entries: Array<[number, KeptBucket]> = [];

    for (
      let startMs: number = first;
      startMs < day.wholeEnd.getTime();
      startMs += BUCKET
    ) {
      entries.push([startMs, { count: 1, visibleUntilMs: null }]);
    }

    expect(
      ExceptionIncreaseBaseline.getRunsToRead({
        day,
        kept: keptWith(entries),
        nowMs: T0,
      }),
    ).toEqual([]);
  });

  test("what is missing, side by side in runs, and a bucket whose first occurrence leaves its retention within the allowance", () => {
    const entries: Array<[number, KeptBucket]> = [];

    for (
      let startMs: number = first;
      startMs < day.wholeEnd.getTime();
      startMs += BUCKET
    ) {
      entries.push([startMs, { count: 1, visibleUntilMs: T0 + DAY }]);
    }

    const kept: KeptBuckets = keptWith(entries);

    // Two missing side by side, one on its own, and the newest.
    kept.buckets.delete(first + 3 * BUCKET);
    kept.buckets.delete(first + 4 * BUCKET);
    kept.buckets.delete(first + 9 * BUCKET);
    kept.buckets.delete(day.wholeEnd.getTime() - BUCKET);
    // Gone within the allowance: read again. At its end: kept.
    kept.buckets.set(first, { count: 1, visibleUntilMs: T0 + ALLOWANCE - 1 });
    kept.buckets.set(first + BUCKET, {
      count: 1,
      visibleUntilMs: T0 + ALLOWANCE,
    });

    expect(
      ExceptionIncreaseBaseline.getRunsToRead({ day, kept, nowMs: T0 }),
    ).toEqual([
      { startMs: first, endMs: first + BUCKET },
      { startMs: first + 3 * BUCKET, endMs: first + 5 * BUCKET },
      { startMs: first + 9 * BUCKET, endMs: first + 10 * BUCKET },
      {
        startMs: day.wholeEnd.getTime() - BUCKET,
        endMs: day.wholeEnd.getTime(),
      },
    ]);
  });
});

describe("what decides the counts kept", () => {
  function keyOf(countQuery: AnalyticsQuery<ExceptionInstance>): string {
    return ExceptionIncreaseBaseline.getCacheKey({
      projectId: PROJECT_ID,
      countQuery,
    });
  }

  test("the window's time does not: every window of a monitor shares its days", () => {
    expect(
      keyOf(
        query({
          time: new InBetween<Date>(new Date(T0), new Date(T0 + HOUR), {
            includesEnd: false,
          }),
        }),
      ),
    ).toBe(keyOf(query()));
  });

  test("every filter does, and the exceptions left out", () => {
    const variants: Array<Partial<AnalyticsQuery<ExceptionInstance>>> = [
      { primaryEntityId: new Includes([ObjectID.generate()]) },
      { primaryEntityId: new Includes([SERVICE_ID, ObjectID.generate()]) },
      { environment: new Includes(["staging"]) },
      { message: new Search("checkout") },
      { exceptionType: new Includes(["TypeError"]) },
      { exceptionType: new IncludesNone(["TypeError"]) },
      { entityKeys: new Includes(["host:checkout"]) },
      { escaped: true },
      // One more left out, and one fewer.
      { fingerprint: new IncludesNone(["resolved-1", "resolved-2", "r-3"]) },
      { fingerprint: new IncludesNone(["resolved-1"]) },
      { fingerprint: undefined },
    ];
    const keys: Set<string> = new Set<string>([keyOf(query())]);

    for (const variant of variants) {
      keys.add(keyOf(query(variant)));
    }

    expect(keys.size).toBe(variants.length + 1);

    // And the project.
    expect(
      ExceptionIncreaseBaseline.getCacheKey({
        projectId: ObjectID.generate(),
        countQuery: query(),
      }),
    ).not.toBe(keyOf(query()));
    expect(keyOf(query())).toMatch(
      new RegExp(`^${PROJECT_ID.toString()}:[0-9a-f]{64}$`),
    );
  });

  test("the order of a set's values does not, nor the order the query was put together in", () => {
    const shuffled: AnalyticsQuery<ExceptionInstance> = {
      fingerprint: new IncludesNone(["resolved-2", "resolved-1"]),
      time: query().time!,
      message: new Search("cart"),
      environment: new Includes(["production"]),
      primaryEntityId: new Includes([SERVICE_ID]),
      projectId: PROJECT_ID,
    };

    expect(keyOf(shuffled)).toBe(keyOf(query()));

    // A list, though, is not a set: the order of a search's words is kept.
    expect(keyOf(query({ message: new Search("cart checkout") }))).not.toBe(
      keyOf(query({ message: new Search("checkout cart") })),
    );
  });
});

describe("what is kept, as the cache holds it", () => {
  const kept: KeptBuckets = {
    readAtMs: T0 - 20 * MINUTE,
    buckets: new Map<number, KeptBucket>([
      [T0 - DAY + BUCKET, { count: 0, visibleUntilMs: null }],
      [T0 - DAY, { count: 12, visibleUntilMs: T0 + 5 * DAY }],
    ]),
  };

  test("survives the JSON GlobalCache writes and reads", () => {
    const json: JSONObject = JSONFunctions.deserialize(
      JSONFunctions.parse(
        JSON.stringify(
          JSONFunctions.serialize(ExceptionIncreaseBaseline.toCache(kept)),
        ),
      ) as JSONObject,
    );

    expect(json).toEqual({
      readAtMs: T0 - 20 * MINUTE,
      starts: [T0 - DAY, T0 - DAY + BUCKET],
      counts: [12, 0],
      visibleUntilMs: [T0 + 5 * DAY, null],
    });
    expect(ExceptionIncreaseBaseline.fromCache(json, T0)).toEqual(kept);
  });

  test("an hour after it was first read, or read in a future no clock is off by, it answers nothing", () => {
    const json: JSONObject = ExceptionIncreaseBaseline.toCache(kept);

    expect(
      ExceptionIncreaseBaseline.fromCache(json, T0 + 40 * MINUTE - 1),
    ).not.toBeNull();
    expect(ExceptionIncreaseBaseline.fromCache(json, T0 + 40 * MINUTE)).toBe(
      null,
    );
    expect(
      ExceptionIncreaseBaseline.fromCache(
        { ...json, readAtMs: T0 + CACHE + 1 },
        T0,
      ),
    ).toBeNull();
  });

  test("anything else in its place answers nothing", () => {
    const json: JSONObject = ExceptionIncreaseBaseline.toCache(kept);
    const broken: Array<JSONObject> = [
      { ...json, readAtMs: String(T0) },
      { ...json, starts: [T0 - DAY] },
      { ...json, counts: ["12", 0] },
      { ...json, visibleUntilMs: [T0, "never"] },
      { ...json, starts: undefined } as unknown as JSONObject,
      {},
    ];

    for (const value of broken) {
      expect(ExceptionIncreaseBaseline.fromCache(value, T0)).toBeNull();
    }

    expect(ExceptionIncreaseBaseline.fromCache(null, T0)).toBeNull();
  });
});

describe("the day's count", () => {
  test("the first check counts the whole buckets in one read and its two ends live, and keeps them for an hour", async () => {
    const windowStartMs: number = T0 + 3 * MINUTE + 27250;

    expect(await countDay(windowStartMs)).toBe(uncached(windowStartMs));

    const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
      new Date(windowStartMs),
    );

    expect(bucketReads).toEqual([
      { startMs: day.wholeStart.getTime(), endMs: day.wholeEnd.getTime() },
    ]);
    expect(liveReads).toEqual([
      { startMs: windowStartMs - DAY, endMs: day.wholeStart.getTime() },
      { startMs: day.wholeEnd.getTime(), endMs: windowStartMs },
    ]);
    expect(cacheWrites).toEqual([
      { key: expect.any(String), expiresInSeconds: 3600 },
    ]);
  });

  test("the checks after it read their two ends, and a bucket once it has settled", async () => {
    await countDay(T0);
    bucketReads = [];
    liveReads = [];

    for (let minute: number = 1; minute <= 30; minute++) {
      nowMs = T0 + minute * MINUTE;

      expect(await countDay(nowMs)).toBe(uncached(nowMs));
    }

    // Each of the three buckets that settled, once, as it did.
    expect(bucketReads).toEqual([
      { startMs: T0 - 10 * MINUTE, endMs: T0 },
      { startMs: T0, endMs: T0 + 10 * MINUTE },
      { startMs: T0 + 10 * MINUTE, endMs: T0 + 20 * MINUTE },
    ]);
    // Two live reads a check (the day starting on a bucket reads one), each under twenty minutes.
    expect(liveReads.length).toBeLessThanOrEqual(60);

    for (const read of liveReads) {
      expect(read.endMs - read.startMs).toBeLessThan(SETTLING + BUCKET);
    }
  });

  test("minute after minute for six hours: the count of a whole-day read, and the day read once an hour", async () => {
    let checks: number = 0;

    for (let minute: number = 0; minute < 6 * 60; minute++) {
      nowMs = T0 + minute * MINUTE + 1500;

      const windowStartMs: number = nowMs - 1500 - MINUTE;

      expect(await countDay(windowStartMs)).toBe(uncached(windowStartMs));
      checks++;
    }

    const wholeDays: Array<BucketRun> = bucketReads.filter(
      (run: BucketRun): boolean => {
        return run.endMs - run.startMs > HOUR;
      },
    );
    const settled: Array<BucketRun> = bucketReads.filter(
      (run: BucketRun): boolean => {
        return run.endMs - run.startMs <= HOUR;
      },
    );

    // The first check, and one an hour after each.
    expect(wholeDays).toHaveLength(6);
    // Every other read is one bucket, as it settles.
    for (const run of settled) {
      expect(run.endMs - run.startMs).toBe(BUCKET);
    }

    // What all of it read, against a day a check.
    const read: number = totalLength(bucketReads) + totalLength(liveReads);

    expect(read / (checks * DAY)).toBeLessThan(0.05);
  });

  test("a burst in the ten minutes before the window counts at once", async () => {
    await countDay(T0 - MINUTE);

    const withoutBurst: number = uncached(T0);

    nowMs = T0 + 30 * 1000;

    for (let index: number = 0; index < 500; index++) {
      occurrences.push({
        timeMs: T0 - 9 * MINUTE + index * 1000,
        arrivedAtMs: nowMs,
        retentionMs: T0 + 30 * DAY,
      });
    }

    nowMs = T0 + MINUTE;

    expect(uncached(T0)).toBe(withoutBurst + 500);
    expect(await countDay(T0)).toBe(withoutBurst + 500);
  });

  test("an occurrence that arrives late, into a bucket still settling, counts at once", async () => {
    nowMs = T0 + 5 * MINUTE;
    await countDay(nowMs);

    // Stamped fourteen minutes before the window, and arriving as late.
    nowMs = T0 + 6 * MINUTE;
    occurrences.push({
      timeMs: T0 - 8 * MINUTE,
      arrivedAtMs: nowMs,
      retentionMs: T0 + 30 * DAY,
    });

    expect(await countDay(nowMs)).toBe(uncached(nowMs));
  });

  test("an occurrence that arrives later still, into a bucket already kept, counts within the hour", async () => {
    await countDay(T0);

    nowMs = T0 + 5 * MINUTE;
    occurrences.push({
      timeMs: T0 - 3 * HOUR,
      arrivedAtMs: nowMs,
      retentionMs: T0 + 30 * DAY,
    });

    // Missed until the day is read again: by one, at most an hour.
    expect(await countDay(nowMs)).toBe(uncached(nowMs) - 1);

    nowMs = T0 + 59 * MINUTE;
    expect(await countDay(nowMs)).toBe(uncached(nowMs) - 1);

    nowMs = T0 + HOUR;
    expect(await countDay(nowMs)).toBe(uncached(nowMs));
  });

  test("a bucket holding an occurrence whose retention is about to end is read live until it has", async () => {
    // Kept for a day from when it arrived, in the day's middle.
    occurrences.push({
      timeMs: T0 - 12 * HOUR + 30 * 1000,
      arrivedAtMs: T0 - 12 * HOUR + 30 * 1000,
      retentionMs: T0 + 2 * MINUTE,
    });

    await countDay(T0);

    const middle: number = T0 - 12 * HOUR;

    for (let second: number = 0; second <= 300; second += 15) {
      nowMs = T0 + second * 1000;
      bucketReads = [];

      expect(await countDay(T0)).toBe(uncached(T0));

      const readsMiddle: boolean = bucketReads.some(
        (run: BucketRun): boolean => {
          return run.startMs <= middle && run.endMs > middle;
        },
      );

      // Read while the occurrence is within its retention, then kept again.
      expect(readsMiddle).toBe(nowMs <= T0 + 2 * MINUTE + 15 * 1000);
    }
  });

  test("a day's oldest occurrences, kept for a day, leave it as their retention ends, however late the check", async () => {
    // A service that keeps exceptions a day: each arrives a few seconds after it happened.
    occurrences = steady(T0 - 2 * DAY, T0 + DAY, 41 * 1000).map(
      (occurrence: Occurrence): Occurrence => {
        return {
          ...occurrence,
          arrivedAtMs: occurrence.timeMs + 7000,
          retentionMs: occurrence.timeMs + 7000 + DAY,
        };
      },
    );

    const random: SeededRandom = seededRandom(91);

    for (let minute: number = 0; minute < 180; minute++) {
      const windowStartMs: number = T0 + minute * MINUTE;

      // Its job ran up to eight minutes late; the clock only goes forward.
      nowMs = Math.max(nowMs, windowStartMs + random(8 * MINUTE));

      expect(await countDay(windowStartMs)).toBe(uncached(windowStartMs));
    }
  });

  test("monitors with the same query and other windows share the buckets", async () => {
    await countDay(T0 - MINUTE);
    bucketReads = [];

    // A fifteen-minute window: its day starts a little earlier.
    expect(await countDay(T0 - 15 * MINUTE)).toBe(uncached(T0 - 15 * MINUTE));
    expect(bucketReads).toEqual([
      { startMs: T0 - DAY - 10 * MINUTE, endMs: T0 - DAY },
    ]);

    bucketReads = [];
    expect(await countDay(T0 - MINUTE)).toBe(uncached(T0 - MINUTE));
    expect(bucketReads).toEqual([]);
  });

  test("a check of an earlier moment reads only the buckets nothing kept", async () => {
    await countDay(T0);
    bucketReads = [];

    nowMs = T0 + 2 * MINUTE;
    expect(await countDay(T0 - 40 * MINUTE)).toBe(uncached(T0 - 40 * MINUTE));
    expect(bucketReads).toEqual([
      { startMs: T0 - DAY - 40 * MINUTE, endMs: T0 - DAY },
    ]);
  });

  test("other filters keep their own counts", async () => {
    await countDay(T0);
    await countDay(T0, query({ environment: new Includes(["staging"]) }));

    expect(bucketReads).toHaveLength(2);
    expect(
      new Set(
        cacheWrites.map((write: { key: string }) => {
          return write.key;
        }),
      ).size,
    ).toBe(2);
  });

  test("without Redis, the day is read whole, as it always was", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    expect(await countDay(T0 + 27250)).toBe(uncached(T0 + 27250));
    expect(liveReads).toEqual([
      { startMs: T0 + 27250 - DAY, endMs: T0 + 27250 },
    ]);
    expect(bucketReads).toEqual([]);
    expect(GlobalCache.getJSONObject).not.toHaveBeenCalled();
    expect(GlobalCache.setJSON).not.toHaveBeenCalled();
  });

  test("a cache that cannot answer, or keep: the count all the same", async () => {
    jest
      .spyOn(GlobalCache, "getJSONObject")
      .mockRejectedValue(new Error("Valkey is away") as never);
    jest
      .spyOn(GlobalCache, "setJSON")
      .mockRejectedValue(new Error("Valkey is away") as never);

    expect(await countDay(T0)).toBe(uncached(T0));

    nowMs = T0 + MINUTE;
    expect(await countDay(T0 + MINUTE)).toBe(uncached(T0 + MINUTE));
  });

  test("a read of buckets that fails: its run is counted live, and nothing is kept", async () => {
    const warn: ReturnType<typeof jest.spyOn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    jest
      .spyOn(ExceptionInstanceService, "countPerWindow")
      .mockRejectedValue(new Error("Too many simultaneous queries") as never);

    const windowStartMs: number = T0 + 27250;

    expect(await countDay(windowStartMs)).toBe(uncached(windowStartMs));

    const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
      new Date(windowStartMs),
    );

    expect(liveReads).toContainEqual({
      startMs: day.wholeStart.getTime(),
      endMs: day.wholeEnd.getTime(),
    });
    expect(cacheWrites).toEqual([]);
    expect(warn).toHaveBeenCalled();
  });

  /*
   * #12513: the usual count is a denominator, and 0 is taken as 1. A count
   * that the time limit stopped must fail, not read as 0 as the default
   * count does: ClickHouse answers a count it broke off with an empty body.
   * countBy below does what AnalyticsDatabaseService.countBy does when the
   * time limit stops it: an exact count throws a QueryTimeoutException, any
   * other reads as 0.
   */
  function stopLiveReads(when: (run: BucketRun) => boolean): void {
    jest.spyOn(ExceptionInstanceService, "countBy").mockImplementation((async (
      countBy: CountBy<ExceptionInstance>,
    ): Promise<PositiveNumber> => {
      const run: BucketRun = rangeOf(countBy.query.time);

      liveReads.push(run);

      if (!when(run)) {
        return new PositiveNumber(countIn(run.startMs, run.endMs));
      }

      if (countBy.exact) {
        throw new QueryTimeoutException(
          "Counting every matching exception took longer than 45 seconds.",
        );
      }

      return new PositiveNumber(0);
    }) as never);
  }

  test("every live read of the day is exact", async () => {
    const exact: Array<boolean | undefined> = [];

    jest.spyOn(ExceptionInstanceService, "countBy").mockImplementation((async (
      countBy: CountBy<ExceptionInstance>,
    ): Promise<PositiveNumber> => {
      exact.push(countBy.exact);

      const run: BucketRun = rangeOf(countBy.query.time);

      return new PositiveNumber(countIn(run.startMs, run.endMs));
    }) as never);

    // Its two ends, beside the buckets.
    expect(await countDay(T0 + 27250)).toBe(uncached(T0 + 27250));

    // Without Redis, the whole day.
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    expect(await countDay(T0 + 27250)).toBe(uncached(T0 + 27250));

    expect(exact).toEqual([true, true, true]);
  });

  test("a live read that the time limit stops: the day's count fails, never 0", async () => {
    const windowStartMs: number = T0 + 27250;
    const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
      new Date(windowStartMs),
    );

    // The newest end of the day.
    stopLiveReads((run: BucketRun): boolean => {
      return run.endMs === day.end.getTime();
    });

    await expect(countDay(windowStartMs)).rejects.toBeInstanceOf(
      QueryTimeoutException,
    );

    // Without Redis, the whole day is that read.
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(countDay(windowStartMs)).rejects.toBeInstanceOf(
      QueryTimeoutException,
    );
  });

  test("a read of buckets that the time limit stops is not counted again live: the day's count fails", async () => {
    const warn: ReturnType<typeof jest.spyOn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((() => {
        return undefined;
      }) as never);

    jest
      .spyOn(ExceptionInstanceService, "countPerWindow")
      .mockRejectedValue(
        new QueryTimeoutException(
          "The query took longer than 30 seconds.",
        ) as never,
      );

    const windowStartMs: number = T0 + 27250;
    const day: ExceptionIncreaseDay = ExceptionIncreaseBaseline.getDay(
      new Date(windowStartMs),
    );

    await expect(countDay(windowStartMs)).rejects.toBeInstanceOf(
      QueryTimeoutException,
    );

    // Only the two ends were read live; the buckets' run was not.
    expect(liveReads).not.toContainEqual({
      startMs: day.wholeStart.getTime(),
      endMs: day.wholeEnd.getTime(),
    });
    expect(liveReads).toHaveLength(2);
    expect(cacheWrites).toEqual([]);
    expect(warn).not.toHaveBeenCalled();
  });

  test("a read that answers for a bucket it was not asked for keeps nothing", async () => {
    jest.spyOn(logger, "warn").mockImplementation((() => {
      return undefined;
    }) as never);

    jest
      .spyOn(ExceptionInstanceService, "countPerWindow")
      .mockResolvedValue([
        { time: new Date(T0 + 7 * MINUTE), count: 3 },
      ] as never);

    expect(await countDay(T0)).toBe(uncached(T0));
    expect(cacheWrites).toEqual([]);
  });

  test("a day read again keeps its hour from when the first of it was read", async () => {
    await countDay(T0);

    nowMs = T0 + 25 * MINUTE;
    await countDay(nowMs);

    expect(
      cacheWrites.map((write: { expiresInSeconds: number }) => {
        return write.expiresInSeconds;
      }),
    ).toEqual([3600, 35 * 60]);
  });
});

/*
 * A seeded sweep: occurrences at random times, some sent from a clock
 * ahead, some kept a day or half of one, each arriving up to nine minutes
 * after it happened; and the checks of three monitors that share a query,
 * with windows of a minute, five and fifteen, run late by up to eight
 * minutes and now and then for a moment half an hour back (an ingest queue
 * that is behind). Every count is the one a read of the whole day makes.
 */
describe("a seeded sweep of checks", () => {
  function world(random: SeededRandom, lateBeyondSettling: boolean): void {
    occurrences = [];

    for (let index: number = 0; index < 4000; index++) {
      const timeMs: number = T0 - 2 * DAY + random(3 * DAY);
      const kind: number = random(100);
      let arrivedAtMs: number = timeMs + random(9 * MINUTE);

      if (kind < 5) {
        // From a clock half an hour ahead at most: it arrives before its time.
        arrivedAtMs = timeMs - random(30 * MINUTE);
      } else if (lateBeyondSettling && kind < 20) {
        // A crash reported when the app is next opened.
        arrivedAtMs = timeMs + SETTLING + random(5 * HOUR);
      }

      const retentionDays: number =
        kind % 10 === 0 ? 1 : kind % 10 === 1 ? 0.5 : 15;

      occurrences.push({
        timeMs,
        arrivedAtMs,
        retentionMs: arrivedAtMs + retentionDays * DAY,
      });
    }
  }

  async function sweep(
    seed: number,
    lateBeyondSettling: boolean,
    judge: (cached: number, windowStartMs: number) => void,
  ): Promise<void> {
    const random: SeededRandom = seededRandom(seed);
    const windows: Array<number> = [MINUTE, 5 * MINUTE, 15 * MINUTE];

    world(random, lateBeyondSettling);
    nowMs = T0;

    for (let step: number = 0; step < 500; step++) {
      nowMs += MINUTE + random(2 * MINUTE);

      const lateMs: number =
        random(20) === 0 ? 30 * MINUTE : random(8 * MINUTE);
      const windowStartMs: number =
        nowMs - lateMs - windows[random(windows.length)]!;

      judge(await countDay(windowStartMs), windowStartMs);
    }
  }

  test("every count is the whole day's", async () => {
    for (const seed of [1, 2, 3]) {
      await sweep(seed, false, (cached: number, windowStartMs: number) => {
        expect(cached).toBe(uncached(windowStartMs));
      });
    }
  });

  test("an occurrence that arrived late into a kept bucket is missing for an hour at most, and nothing else is", async () => {
    let missed: number = 0;

    const judge: (cached: number, windowStartMs: number) => void = (
      cached: number,
      windowStartMs: number,
    ): void => {
      const lateWithinTheHour: number = occurrences.filter(
        (occurrence: Occurrence): boolean => {
          return (
            occurrence.arrivedAtMs - occurrence.timeMs > SETTLING &&
            occurrence.arrivedAtMs > nowMs - CACHE &&
            occurrence.timeMs >= windowStartMs - DAY &&
            occurrence.timeMs < windowStartMs &&
            isVisible(occurrence)
          );
        },
      ).length;
      const difference: number = uncached(windowStartMs) - cached;

      expect(difference).toBeGreaterThanOrEqual(0);
      expect(difference).toBeLessThanOrEqual(lateWithinTheHour);
      missed += difference;
    };

    for (const seed of [4, 5, 6]) {
      await sweep(seed, true, judge);
    }

    // The sweep met the case it is for.
    expect(missed).toBeGreaterThan(0);
  });
});

describe("how long a count per window holds", () => {
  function captureWith(rows: Array<JSONObject>): Array<Statement> {
    const captured: Array<Statement> = [];

    (
      ExceptionInstanceService.countPerWindow as unknown as {
        mockRestore: () => void;
      }
    ).mockRestore();
    jest.spyOn(ExceptionInstanceService, "executeQuery").mockImplementation(((
      statement: Statement,
    ): Promise<Results> => {
      captured.push(statement);

      return Promise.resolve({
        json: (): Promise<unknown> => {
          return Promise.resolve({ data: rows });
        },
      } as unknown as Results);
    }) as never);

    return captured;
  }

  function read(withVisibleUntil: boolean): Promise<Array<WindowCount>> {
    return ExceptionInstanceService.countPerWindow({
      query: {
        projectId: PROJECT_ID,
        time: new InBetween<Date>(new Date(T0 - HOUR), new Date(T0), {
          includesEnd: false,
        }),
      },
      timeColumnName: "time",
      windowInSeconds: EXCEPTION_INCREASE_BUCKET_SECONDS,
      windowsStartAt: new Date(T0 - HOUR),
      ...(withVisibleUntil ? { withVisibleUntil: true } : {}),
      props: { isRoot: true },
    });
  }

  test("asked, each window says the earliest retentionDate of its rows, in seconds since the epoch", async () => {
    const captured: Array<Statement> = captureWith([
      {
        windowStart: (T0 - HOUR) / 1000,
        windowCount: "7",
        windowVisibleUntil: (T0 + 9 * DAY) / 1000,
      },
    ]);

    expect(await read(true)).toEqual([
      {
        time: new Date(T0 - HOUR),
        count: 7,
        visibleUntil: new Date(T0 + 9 * DAY),
      },
    ]);

    const sql: string = captured[0]!.query.replace(/\s+/g, " ");

    expect(sql).toContain(
      "count() AS windowCount, toUnixTimestamp(min(retentionDate)) AS windowVisibleUntil FROM ",
    );
    // Its rows are the ones the count reads: the retention filter after the query.
    expect(sql).toContain("AND retentionDate >= now() GROUP BY windowStart");
  });

  test("not asked, the statement and the windows are what they always were", async () => {
    const captured: Array<Statement> = captureWith([
      { windowStart: (T0 - HOUR) / 1000, windowCount: 7 },
    ]);

    expect(await read(false)).toEqual([
      { time: new Date(T0 - HOUR), count: 7 },
    ]);
    expect(captured[0]!.query).not.toContain("retentionDate)");
    expect(captured[0]!.query.replace(/\s+/g, " ")).toContain(
      "count() AS windowCount FROM ",
    );
  });
});

describe("the usual count of a check", () => {
  function step(): MonitorStep {
    const monitorStep: MonitorStep = MonitorStep.getDefaultMonitorStep({
      monitorType: MonitorType.Exceptions,
      monitorName: "Checkout",
      onlineMonitorStatusId: ObjectID.generate(),
      offlineMonitorStatusId: ObjectID.generate(),
      defaultIncidentSeverityId: ObjectID.generate(),
      defaultAlertSeverityId: ObjectID.generate(),
    });
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data = {
      ...instance.data!,
      filters: [
        {
          checkOn: CheckOn.ExceptionCountIncreasePercent,
          filterType: FilterType.GreaterThan,
          value: 100,
        },
      ],
    };
    const criteria: MonitorCriteria = new MonitorCriteria();
    criteria.data = { monitorCriteriaInstanceArray: [instance] };
    monitorStep.setMonitorCriteria(criteria);
    return monitorStep;
  }

  async function read(): Promise<ExceptionMonitorMeasures> {
    return await ExceptionMonitorMeasureReader.read({
      projectId: PROJECT_ID,
      monitorStep: step(),
      config: {
        ...MonitorStepExceptionMonitorUtil.getDefault(),
        telemetryServiceIds: [SERVICE_ID],
        lastXSecondsOfExceptions: 300,
      },
      countQuery: query(),
      exceptionCount: 40,
      evaluateUntil: new Date(nowMs),
    });
  }

  /*
   * #12513. A usual count read as 0 is taken as 1, so 40 exceptions read as
   * a 3900% increase: the criterion above (> 100%) would have opened an
   * incident because ClickHouse was slow.
   */
  test("that the time limit stopped reports no increase: the check fails without judging", async () => {
    nowMs = T0 + 4 * MINUTE + 17250;

    expect(
      getExceptionIncreasePercent({ currentCount: 40, usualCount: 0 }),
    ).toBe(3900);

    jest.spyOn(ExceptionInstanceService, "countBy").mockImplementation((async (
      countBy: CountBy<ExceptionInstance>,
    ): Promise<PositiveNumber> => {
      // What countBy does when the time limit stops it (see stopLiveReads).
      if (countBy.exact) {
        throw new QueryTimeoutException(
          "Counting every matching exception took longer than 45 seconds.",
        );
      }

      return new PositiveNumber(0);
    }) as never);

    // Through the kept buckets: its two ends are read live.
    await expect(read()).rejects.toBeInstanceOf(QueryTimeoutException);

    // And through one read of the day.
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    await expect(read()).rejects.toBeInstanceOf(QueryTimeoutException);
  });

  test("is the same through the kept buckets as through one read of the day", async () => {
    nowMs = T0 + 4 * MINUTE + 17250;

    const throughBuckets: ExceptionMonitorMeasures = await read();

    expect(bucketReads).toHaveLength(1);

    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    liveReads = [];

    const throughOneRead: ExceptionMonitorMeasures = await read();

    expect(liveReads).toEqual([
      { startMs: nowMs - 5 * MINUTE - DAY, endMs: nowMs - 5 * MINUTE },
    ]);
    expect(throughBuckets).toEqual(throughOneRead);
    expect(throughOneRead.exceptionCountBaseline).toBeGreaterThan(0);
  });
});
