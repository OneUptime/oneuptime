import LogService from "../../../../../Server/Services/LogService";
import SpanService from "../../../../../Server/Services/SpanService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  ADDRESS_REQUESTS_BUCKETS_PER_READ,
  ADDRESS_REQUESTS_BUCKET_MS,
  ADDRESS_REQUESTS_MAX_BUCKETS,
  AddressRequestsBucket,
  AddressRequestsBucketStore,
  AddressRequestsSource,
  getBucketCacheKey,
  getCatchUpReads,
  getCountedBucketStarts,
  getEmptyBucket,
  planAddressRequestsRead,
  readBucket,
  sumBuckets,
  writeBucket,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressRequestBuckets";
import {
  AddressRequestsSourceReading,
  AddressRequestsStillReading,
  EMPTY_SOURCE_READING,
  addSourceReadings,
  buildLogRequestsStatement,
  buildRequestBucketsStatement,
  buildSpanRequestsStatement,
  getRequestsReadError,
  getSourceReader,
  mergeSourceReadings,
  readAnalyticsRows,
  readBucketRows,
  readSourceRequests,
  readSourceRow,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressRequests";
import {
  AnsweredStatement,
  FakeClickhouse,
  StoredRequest,
  bucketReads,
  fakeClickhouse,
  rangeReads,
} from "../../../../Helpers/AddressRequestsClickhouse";
import {
  ADDRESS,
  MINUTE,
  PROJECT_ID,
  at,
  requests,
} from "../../../../Helpers/SecurityCaseStepChecks";
import { readStatementValues } from "../../../../Helpers/StatementEcho";
import { getJestSpyOn } from "../../../../Spy";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * AN ADDRESS'S REQUESTS, COUNTED ONCE (AddressRequestBuckets): the quarter
 * hours of a window that ended an hour ago are counted the first time a
 * check reads them, an hour a read, and kept, so the next check asks
 * ClickHouse only for the last hour or so - never the whole window again,
 * which on a project with a lot of logs read every line it sent over three
 * days, every five minutes.
 *
 * The pure pieces are read on their own: which quarter hours are counted,
 * how a window is read given them, and how counts add up. The reads are
 * the real statements answered by ClickHouse as it counts
 * (AddressRequestsClickhouse), held to the reading the old statement over
 * the whole window gave: whatever was counted before, a reading is that one.
 */

const QUARTER: number = ADDRESS_REQUESTS_BUCKET_MS;
const START: Date = at(-60);

// A moment `seconds` after the minute `minute` after the first detection.
function atSecond(minute: number, seconds: number): Date {
  return new Date(at(minute).getTime() + seconds * 1000);
}

afterEach(() => {
  jest.restoreAllMocks();
});

// The counts kept between checks, as the cache keeps them: written, and read back.
interface MemoryStore extends AddressRequestsBucketStore {
  kept: Map<number, string>;
  isKeeping: boolean;
}

function memoryStore(): MemoryStore {
  const store: MemoryStore = {
    kept: new Map(),
    isKeeping: true,
    read: async (
      starts: Array<Date>,
    ): Promise<Map<number, AddressRequestsBucket>> => {
      const read: Map<number, AddressRequestsBucket> = new Map();

      for (const start of starts) {
        const bucket: AddressRequestsBucket | null = readBucket(
          store.kept.get(start.getTime()) || null,
          start,
        );

        if (bucket) {
          read.set(start.getTime(), bucket);
        }
      }

      return read;
    },
    keep: async (buckets: Array<AddressRequestsBucket>): Promise<boolean> => {
      if (!store.isKeeping) {
        return false;
      }

      for (const bucket of buckets) {
        store.kept.set(bucket.start.getTime(), writeBucket(bucket));
      }

      return true;
    },
  };

  return store;
}

// A source's statements, answered by ClickHouse as the fake counts.
function serve(clickhouse: FakeClickhouse): void {
  getJestSpyOn(
    clickhouse.source === AddressRequestsSource.Logs ? LogService : SpanService,
    "executeQuery",
  ).mockImplementation(clickhouse.executeQuery);
}

// What the old read of the whole window says, in one statement over all of it.
async function readWholeWindow(data: {
  requests: Array<StoredRequest>;
  minute: number;
  since: Date | null;
  source?: AddressRequestsSource;
}): Promise<AddressRequestsSourceReading> {
  const source: AddressRequestsSource =
    data.source || AddressRequestsSource.Logs;
  const clickhouse: FakeClickhouse = fakeClickhouse({
    source,
    requests: data.requests,
    nowMinute: data.minute,
  });
  const now: Date = at(data.minute);
  const input: Parameters<typeof buildLogRequestsStatement>[0] = {
    projectId: PROJECT_ID,
    address: ADDRESS,
    start: START,
    end: now,
    since: data.since,
    recentSince: new Date(now.getTime() - 30 * MINUTE),
  };
  const statement: Statement =
    source === AddressRequestsSource.Logs
      ? buildLogRequestsStatement(input)
      : buildSpanRequestsStatement(input);

  return readSourceRow(
    (
      await readAnalyticsRows(
        { executeQuery: clickhouse.executeQuery },
        statement,
      )
    )[0],
  );
}

function sortedTraces(
  reading: AddressRequestsSourceReading,
): AddressRequestsSourceReading {
  return { ...reading, throughTraceIds: [...reading.throughTraceIds].sort() };
}

// One check's read of the window, with the statements it sent.
async function readAt(data: {
  clickhouse: FakeClickhouse;
  store: MemoryStore;
  minute: number;
  since: Date | null;
  // How many reads by the quarter hour the check has time for: as many as it needs by default.
  readsInTime?: number | undefined;
}): Promise<{
  reading: AddressRequestsSourceReading;
  answered: Array<AnsweredStatement>;
}> {
  const now: Date = at(data.minute);
  const recentSince: Date = new Date(now.getTime() - 30 * MINUTE);
  const before: number = data.clickhouse.answered.length;
  let asked: number = 0;

  data.clickhouse.nowMinute = data.minute;
  serve(data.clickhouse);

  const reading: AddressRequestsSourceReading = await readSourceRequests({
    start: START,
    end: now,
    since: data.since,
    recentSince,
    now,
    reader: getSourceReader({
      source: data.clickhouse.source,
      projectId: PROJECT_ID,
      address: ADDRESS,
      since: data.since,
      recentSince,
    }),
    store: data.store,
    isOutOfTime: (): boolean => {
      asked++;
      return data.readsInTime !== undefined && asked > data.readsInTime;
    },
  });

  return { reading, answered: data.clickhouse.answered.slice(before) };
}

// What a read threw, or null when it read.
async function failureOf(read: Promise<unknown>): Promise<unknown> {
  return await read.then(
    (): null => {
      return null;
    },
    (error: unknown): unknown => {
      return error;
    },
  );
}

// The hour reads of a window counted from nothing, the newest first: [from, to).
function hourReads(from: number, to: number): Array<[number, number]> {
  const reads: Array<[number, number]> = [];

  for (let end: number = to; end > from; end -= 60) {
    reads.push([Math.max(from, end - 60), end]);
  }

  return reads;
}

// Ten hours of an address's requests: turned away, some through with traces, some unread, recent ones.
const APP_REQUESTS: Array<StoredRequest> = [
  ...requests(40, { minute: -30, status: 404, everyMinutes: 3 }),
  ...requests(5, { minute: 100, status: 200, traceId: "t", everyMinutes: 7 }),
  ...requests(6, { minute: 200, status: 0 }),
  ...requests(3, { minute: 300, status: 500, traceId: "e" }),
  ...requests(10, { minute: 560, status: 403, everyMinutes: 4 }),
  // Another address of the project's: never this one's.
  ...requests(7, {
    minute: 120,
    status: 200,
    address: "198.51.100.9",
    traceId: "other",
  }),
];

describe("which quarter hours of a window are counted once", () => {
  test("each wholly inside the window, ended an hour before now and before the recent half hour", () => {
    const starts: Array<Date> = getCountedBucketStarts({
      start: at(-52),
      end: at(600),
      now: at(600),
      recentSince: at(570),
    });

    // The window's first quarter hour is cut by its start: it is read.
    expect(starts[0]).toEqual(at(-45));
    // The last ended an hour before now.
    expect(starts[starts.length - 1]).toEqual(at(525));
    expect(starts).toHaveLength((540 + 45) / 15);
  });

  test("a window that starts on a quarter hour's edge counts that quarter hour; a millisecond later it is read", () => {
    const counted: (start: Date) => Array<Date> = (
      start: Date,
    ): Array<Date> => {
      return getCountedBucketStarts({
        start,
        end: at(120),
        now: at(120),
        recentSince: at(90),
      });
    };

    expect(counted(at(15))).toEqual([at(15), at(30), at(45)]);
    expect(counted(new Date(at(15).getTime() + 1))).toEqual([at(30), at(45)]);
  });

  test("a window that ends in the past, as the hour before an address went quiet: what ended by its end", () => {
    expect(
      getCountedBucketStarts({
        start: at(100),
        end: at(160),
        now: at(600),
        recentSince: at(160),
      }),
    ).toEqual([at(105), at(120), at(135)]);
  });

  test("nothing yet in a window younger than an hour and a quarter", () => {
    expect(
      getCountedBucketStarts({
        start: at(-60),
        end: at(10),
        now: at(10),
        recentSince: at(-20),
      }),
    ).toEqual([]);
  });

  test("a window longer than any a check reads is counted over its last week", () => {
    const starts: Array<Date> = getCountedBucketStarts({
      start: at(-20 * 24 * 60),
      end: at(600),
      now: at(600),
      recentSince: at(570),
    });

    expect(starts).toHaveLength(ADDRESS_REQUESTS_MAX_BUCKETS);
    expect(starts[starts.length - 1]).toEqual(at(525));
  });

  test("counted an hour a read, the newest first, a gap starting a new read", () => {
    const starts: Array<Date> = [
      ...Array.from({ length: 14 }, (_: unknown, index: number): Date => {
        return at(index * 15);
      }),
      at(300),
    ];

    expect(ADDRESS_REQUESTS_BUCKETS_PER_READ).toBe(4);
    expect(
      getCatchUpReads(starts).map(
        (read: {
          start: Date;
          end: Date;
          starts: Array<Date>;
        }): Array<number | Date> => {
          return [read.start, read.end, read.starts.length];
        },
      ),
    ).toEqual([
      [at(300), at(315), 1],
      [at(150), at(210), 4],
      [at(90), at(150), 4],
      [at(30), at(90), 4],
      [at(0), at(30), 2],
    ]);
  });
});

describe("how a window is read, given what was counted", () => {
  const counted: Array<AddressRequestsBucket> = [at(0), at(15), at(45)].map(
    (start: Date): AddressRequestsBucket => {
      return getEmptyBucket(start);
    },
  );

  test("the rest of the window is read, each stretch up to just before a counted quarter hour, the window's last moment included", () => {
    expect(
      planAddressRequestsRead({
        start: atSecond(-1, 30),
        end: at(100),
        since: null,
        buckets: counted,
      }).ranges,
    ).toEqual([
      { start: atSecond(-1, 30), end: at(0), isEndIncluded: false },
      { start: at(30), end: at(45), isEndIncluded: false },
      { start: at(60), end: at(100), isEndIncluded: true },
    ]);
  });

  test("the quarter hour a step was done in is read again when requests came both before and after that moment", () => {
    const split: AddressRequestsBucket = {
      ...getEmptyBucket(at(15)),
      total: 2,
      firstSeenAt: at(16),
      lastSeenAt: at(20),
      rejected: 2,
    };
    const before: AddressRequestsBucket = {
      ...split,
      firstSeenAt: at(16),
      lastSeenAt: at(17),
    };

    expect(
      planAddressRequestsRead({
        start: at(0),
        end: at(60),
        since: at(18),
        buckets: [getEmptyBucket(at(0)), split, getEmptyBucket(at(30))],
      }).ranges,
    ).toEqual([
      { start: at(15), end: at(30), isEndIncluded: false },
      { start: at(45), end: at(60), isEndIncluded: true },
    ]);
    // All before it: counted as none after it.
    expect(
      planAddressRequestsRead({
        start: at(0),
        end: at(60),
        since: at(18),
        buckets: [getEmptyBucket(at(0)), before],
      }).counted,
    ).toHaveLength(2);
  });

  test("a request in the moment's own millisecond may be either side of it: its quarter hour is read again", () => {
    const onTheMoment: AddressRequestsBucket = {
      ...getEmptyBucket(at(15)),
      total: 1,
      firstSeenAt: at(18),
      lastSeenAt: at(18),
      rejected: 1,
    };

    expect(
      planAddressRequestsRead({
        start: at(15),
        end: at(60),
        since: at(18),
        buckets: [onTheMoment],
      }).counted,
    ).toEqual([]);
  });
});

describe("counts added up", () => {
  function bucket(
    minute: number,
    total: number,
    traceIds: Array<string> = [`t${minute}`],
  ): AddressRequestsBucket {
    return {
      ...getEmptyBucket(at(minute)),
      total,
      firstSeenAt: at(minute + 1),
      lastSeenAt: at(minute + 5),
      rejected: total - 1,
      through: 1,
      firstThroughAt: at(minute + 2),
      throughTraceIds: traceIds,
    };
  }

  test("quarter hours: a count each added, a quarter hour after the moment asked about counted after it, one before not", () => {
    expect(
      sumBuckets({
        buckets: [bucket(0, 3), bucket(30, 4), getEmptyBucket(at(45))],
        since: at(20),
        maxTraces: 20,
      }),
    ).toEqual({
      total: 7,
      firstSeenAt: at(1),
      lastSeenAt: at(35),
      afterSince: 4,
      firstAfterSince: at(31),
      rejected: 5,
      through: 2,
      unknown: 0,
      throughAfterSince: 1,
      firstThroughAfterSince: at(32),
      recent: 0,
      throughTraceIds: ["t30", "t0"],
    });
  });

  test("traces: twenty at most, each once, from the newest quarter hours first", () => {
    const buckets: Array<AddressRequestsBucket> = Array.from(
      { length: 30 },
      (_: unknown, index: number): AddressRequestsBucket => {
        return bucket(index * 15, 2, [`t${index}`, "seen-twice"]);
      },
    );
    const traceIds: Array<string> = sumBuckets({
      buckets,
      since: null,
      maxTraces: 20,
    }).throughTraceIds;

    expect(traceIds).toHaveLength(20);
    expect(new Set(traceIds).size).toBe(20);
    expect(traceIds[0]).toBe("t29");
    expect(traceIds).toContain("seen-twice");
    expect(traceIds).not.toContain("t0");
  });

  test("two parts of a window: each count added, the moments the earliest and latest, twenty traces at most, the first part's first", () => {
    const part: (
      minute: number,
      prefix: string,
    ) => AddressRequestsSourceReading = (
      minute: number,
      prefix: string,
    ): AddressRequestsSourceReading => {
      return {
        total: 15,
        firstSeenAt: at(minute),
        lastSeenAt: at(minute + 10),
        afterSince: 5,
        firstAfterSince: at(minute + 5),
        rejected: 10,
        through: 15,
        unknown: 1,
        throughAfterSince: 2,
        firstThroughAfterSince: at(minute + 6),
        recent: 3,
        throughTraceIds: Array.from(
          { length: 15 },
          (_: unknown, index: number): string => {
            return `${prefix}${index}`;
          },
        ),
      };
    };
    const added: AddressRequestsSourceReading = addSourceReadings(
      part(500, "recent-"),
      part(100, "counted-"),
    );

    expect(added).toMatchObject({
      total: 30,
      firstSeenAt: at(100),
      lastSeenAt: at(510),
      afterSince: 10,
      firstAfterSince: at(105),
      rejected: 20,
      through: 30,
      unknown: 2,
      throughAfterSince: 4,
      firstThroughAfterSince: at(106),
      recent: 6,
    });
    expect(added.throughTraceIds).toHaveLength(20);
    expect(added.throughTraceIds.slice(0, 15)).toEqual(
      part(500, "recent-").throughTraceIds,
    );
    // Traces and logs of the same requests: the larger of each count, not their sum, and twenty traces.
    expect(mergeSourceReadings(added, added).total).toBe(30);
    expect(mergeSourceReadings(added, added).throughTraceIds).toHaveLength(20);
    expect(addSourceReadings(EMPTY_SOURCE_READING, added)).toEqual(added);
  });
});

describe("a quarter hour as it is kept", () => {
  test("read back as it was written; anything else is not kept and is read again", () => {
    const kept: AddressRequestsBucket = {
      start: at(15),
      total: 3,
      firstSeenAt: atSecond(16, 1),
      lastSeenAt: atSecond(20, 2),
      rejected: 1,
      through: 1,
      unknown: 1,
      firstThroughAt: atSecond(17, 3),
      throughTraceIds: ["abc"],
    };

    expect(readBucket(writeBucket(kept), at(15))).toEqual(kept);
    expect(readBucket(writeBucket(getEmptyBucket(at(30))), at(30))).toEqual(
      getEmptyBucket(at(30)),
    );
    expect(readBucket(null, at(15))).toBeNull();
    expect(readBucket("{not json", at(15))).toBeNull();
    expect(readBucket('{"t":-1}', at(15))).toBeNull();
    expect(readBucket('{"t":3}', at(15))).toBeNull();
    expect(readBucket('{"t":1.5}', at(15))).toBeNull();
    expect(readBucket("[1,2]", at(15))).toBeNull();
    expect(readBucket("null", at(15))).toBeNull();
  });

  test("kept by project, source and address, the address hashed: no key names it, and no two addresses share one", () => {
    const key: (address: string, source?: AddressRequestsSource) => string = (
      address: string,
      source: AddressRequestsSource = AddressRequestsSource.Logs,
    ): string => {
      return getBucketCacheKey({
        projectId: PROJECT_ID,
        source,
        address,
        start: at(15),
      });
    };

    expect(key(ADDRESS)).toContain(PROJECT_ID.toString());
    expect(key(ADDRESS)).toContain("logs");
    expect(key(ADDRESS)).toContain(String(at(15).getTime()));
    expect(key(ADDRESS)).not.toContain(ADDRESS);
    expect(key(ADDRESS, AddressRequestsSource.Spans)).not.toEqual(key(ADDRESS));
    expect(key("198.51.100.9")).not.toEqual(key(ADDRESS));
  });

  test("ClickHouse's rows by the quarter hour, one for each quarter hour, one no request came in counted as none", () => {
    expect(
      readBucketRows({
        rows: [
          {
            requestBucket: String(at(15).getTime() / QUARTER),
            total: "3",
            firstSeen: "2026-11-17 19:16:00.000000000",
            lastSeen: "2026-11-17 19:20:00.000000000",
            afterSince: "3",
            firstAfterSince: "2026-11-17 19:16:00.000000000",
            rejected: "1",
            through: "2",
            unknown: "0",
            throughAfterSince: "2",
            firstThroughAfterSince: "2026-11-17 19:17:00.000000000",
            recent: "0",
            throughTraceIds: ["a", "b"],
          },
          // Outside the read: never one of its quarter hours.
          { requestBucket: "12", total: "9" },
        ],
        start: at(0),
        end: at(30),
      }),
    ).toEqual([
      getEmptyBucket(at(0)),
      {
        start: at(15),
        total: 3,
        firstSeenAt: at(16),
        lastSeenAt: at(20),
        rejected: 1,
        through: 2,
        unknown: 0,
        firstThroughAt: at(17),
        throughTraceIds: ["a", "b"],
      },
    ]);
  });
});

describe("a window read with what was counted before", () => {
  test("the first read counts every quarter hour that ended an hour ago, an hour a read, the newest first, then reads the rest: what the whole window says", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: APP_REQUESTS,
    });
    const store: MemoryStore = memoryStore();
    const { reading, answered } = await readAt({
      clickhouse,
      store,
      minute: 600,
      since: null,
    });

    expect(sortedTraces(reading)).toEqual(
      sortedTraces(
        await readWholeWindow({
          requests: APP_REQUESTS,
          minute: 600,
          since: null,
        }),
      ),
    );
    expect(reading.total).toBe(64);
    expect(store.kept.size).toBe((540 + 60) / 15);
    expect(bucketReads(answered)).toEqual(hourReads(-60, 540));
    expect(rangeReads(answered)).toEqual([[[540, 600, true]]]);
  });

  test("a check after it reads only what ended since: a quarter hour, and the last hour or so", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: APP_REQUESTS,
    });
    const store: MemoryStore = memoryStore();

    await readAt({ clickhouse, store, minute: 600, since: null });

    const later: {
      reading: AddressRequestsSourceReading;
      answered: Array<AnsweredStatement>;
    } = await readAt({ clickhouse, store, minute: 615, since: null });

    expect(sortedTraces(later.reading)).toEqual(
      sortedTraces(
        await readWholeWindow({
          requests: APP_REQUESTS,
          minute: 615,
          since: null,
        }),
      ),
    );
    expect(bucketReads(later.answered)).toEqual([[540, 555]]);
    expect(rangeReads(later.answered)).toEqual([[[555, 615, true]]]);

    const soon: {
      reading: AddressRequestsSourceReading;
      answered: Array<AnsweredStatement>;
    } = await readAt({ clickhouse, store, minute: 620, since: null });

    expect(bucketReads(soon.answered)).toEqual([]);
    expect(rangeReads(soon.answered)).toEqual([[[555, 620, true]]]);
    expect(sortedTraces(soon.reading)).toEqual(
      sortedTraces(
        await readWholeWindow({
          requests: APP_REQUESTS,
          minute: 620,
          since: null,
        }),
      ),
    );
  });

  test.each([
    ["before every request", at(-90)],
    ["between them", at(250)],
    ["in a quarter hour with requests both sides of it", atSecond(201, 30)],
    ["on a request's own moment", at(300)],
    ["on a quarter hour's edge", at(195)],
    ["after the last", at(650)],
  ])(
    "a moment asked about %s counts what the whole window says of it",
    async (_name: string, since: Date) => {
      const clickhouse: FakeClickhouse = fakeClickhouse({
        source: AddressRequestsSource.Logs,
        requests: APP_REQUESTS,
      });
      const store: MemoryStore = memoryStore();

      // Counted before, with no moment asked about.
      await readAt({ clickhouse, store, minute: 600, since: null });

      const { reading } = await readAt({
        clickhouse,
        store,
        minute: 610,
        since,
      });

      expect(sortedTraces(reading)).toEqual(
        sortedTraces(
          await readWholeWindow({ requests: APP_REQUESTS, minute: 610, since }),
        ),
      );
    },
  );

  test("the quarter hour a step was done in is read again, the rest from what was counted", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: APP_REQUESTS,
    });
    const store: MemoryStore = memoryStore();

    await readAt({ clickhouse, store, minute: 600, since: null });

    const { answered } = await readAt({
      clickhouse,
      store,
      minute: 600,
      since: atSecond(201, 30),
    });

    expect(bucketReads(answered)).toEqual([]);
    expect(rangeReads(answered)).toEqual([
      [
        [195, 210, false],
        [540, 600, true],
      ],
    ]);
  });

  /*
   * A request on a quarter hour's edge belongs to the quarter hour it
   * starts, ClickHouse and the reads alike: [start, end). So each is
   * counted once - on the edge between two counted quarter hours, between a
   * counted one and the stretch read after it, at the window's first and
   * last moments, and as the half hour called recent begins.
   */
  test("a request exactly on an edge is counted once", async () => {
    const edges: Array<StoredRequest> = [
      // The window's first moment.
      { minute: -60, status: 404 },
      // A quarter hour's last millisecond, and the next one's first.
      { minute: 15 - 1 / 60000, status: 404 },
      { minute: 15, status: 200, traceId: "edge-15" },
      { minute: 30, status: 404 },
      // The first moment not counted yet: an hour before now.
      { minute: 540, status: 404 },
      // The half hour before now begins: recent.
      { minute: 570, status: 404 },
      // Now: the window's last moment.
      { minute: 600, status: 404 },
    ];
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: edges,
    });
    const store: MemoryStore = memoryStore();
    const { reading } = await readAt({
      clickhouse,
      store,
      minute: 600,
      since: null,
    });
    const keptAt: (minute: number) => number | undefined = (
      minute: number,
    ): number | undefined => {
      return readBucket(
        store.kept.get(at(minute).getTime()) || null,
        at(minute),
      )?.total;
    };

    expect(reading).toEqual(
      await readWholeWindow({ requests: edges, minute: 600, since: null }),
    );
    expect(reading.total).toBe(edges.length);
    expect(reading.recent).toBe(2);
    expect([keptAt(-60), keptAt(0), keptAt(15), keptAt(30)]).toEqual([
      1, 1, 1, 1,
    ]);
    // Not counted yet: read as it is, each time.
    expect(keptAt(540)).toBeUndefined();

    // Once its quarter hour is counted, the request an hour before is in it, once.
    const later: {
      reading: AddressRequestsSourceReading;
      answered: Array<AnsweredStatement>;
    } = await readAt({ clickhouse, store, minute: 615, since: null });

    expect(bucketReads(later.answered)).toEqual([[540, 555]]);
    expect(later.reading).toEqual(
      await readWholeWindow({ requests: edges, minute: 615, since: null }),
    );
    expect(later.reading.total).toBe(edges.length);
  });

  /*
   * A line reaches OneUptime late - a collector's retries, a batch - and a
   * quarter hour is counted only once it is an hour old, so a line up to an
   * hour late is read with the rest. One later than that is not counted:
   * its quarter hour was counted without it, the price of not reading the
   * whole window again each time.
   */
  test("a line that arrives late within the hour is counted; one more than an hour late is not", async () => {
    const lines: Array<StoredRequest> = [
      ...requests(10, { minute: 0, status: 404, everyMinutes: 30 }),
      // 55 minutes late.
      { minute: 550, status: 200, traceId: "late", arrivesAt: 605 },
      // Two hours and ten minutes late.
      { minute: 500, status: 200, traceId: "too-late", arrivesAt: 630 },
    ];
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: lines,
    });
    const store: MemoryStore = memoryStore();

    expect(
      (await readAt({ clickhouse, store, minute: 600, since: null })).reading
        .total,
    ).toBe(10);

    // Arrived: read with the last hour.
    const arrived: {
      reading: AddressRequestsSourceReading;
      answered: Array<AnsweredStatement>;
    } = await readAt({ clickhouse, store, minute: 610, since: null });

    expect(arrived.reading.total).toBe(11);
    expect(arrived.reading.throughTraceIds).toEqual(["late"]);
    expect(bucketReads(arrived.answered)).toEqual([]);

    // Its quarter hour counted an hour on, with it in.
    const counted: {
      reading: AddressRequestsSourceReading;
      answered: Array<AnsweredStatement>;
    } = await readAt({ clickhouse, store, minute: 620, since: null });

    expect(bucketReads(counted.answered)).toEqual([[540, 555]]);
    expect(counted.reading.total).toBe(11);
    expect(
      readBucket(store.kept.get(at(540).getTime()) || null, at(540))
        ?.throughTraceIds,
    ).toEqual(["late"]);

    // The line two hours late: the whole window has it, the counted quarter hour does not.
    const afterIt: AddressRequestsSourceReading = (
      await readAt({ clickhouse, store, minute: 640, since: null })
    ).reading;

    expect(afterIt.total).toBe(11);
    expect(
      (await readWholeWindow({ requests: lines, minute: 640, since: null }))
        .total,
    ).toBe(12);
  });

  test("totals stay the address's own, and its traces twenty at most, from the newest quarter hours", async () => {
    const many: Array<StoredRequest> = [
      ...requests(30, {
        minute: 0,
        status: 200,
        traceId: "trace",
        everyMinutes: 10,
      }),
      ...requests(50, { minute: 1, status: 404, everyMinutes: 9 }),
      ...requests(25, {
        minute: 3,
        status: 200,
        address: "198.51.100.9",
        traceId: "other",
        everyMinutes: 11,
      }),
    ];
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: many,
    });
    const { reading } = await readAt({
      clickhouse,
      store: memoryStore(),
      minute: 600,
      since: null,
    });
    const whole: AddressRequestsSourceReading = await readWholeWindow({
      requests: many,
      minute: 600,
      since: null,
    });

    expect({ ...reading, throughTraceIds: [] }).toEqual({
      ...whole,
      throughTraceIds: [],
    });
    expect(reading).toMatchObject({ total: 80, through: 30, rejected: 50 });
    expect(reading.throughTraceIds).toHaveLength(20);
    expect(new Set(reading.throughTraceIds).size).toBe(20);

    for (const traceId of reading.throughTraceIds) {
      expect(traceId).toMatch(/^trace-\d+$/);
      // From the newest quarter hours: none from the first hour and a half.
      expect(Number(traceId.slice("trace-".length))).toBeGreaterThanOrEqual(9);
    }
  });

  test("a check out of time keeps what it counted and says it is still reading, with how much it kept; the next goes on from there", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: APP_REQUESTS,
    });
    const store: MemoryStore = memoryStore();
    const stillReading: unknown = await failureOf(
      readAt({ clickhouse, store, minute: 600, since: null, readsInTime: 1 }),
    );

    expect(stillReading).toBeInstanceOf(AddressRequestsStillReading);
    expect(stillReading).toMatchObject({ uncounted: 36, kept: 4 });
    expect((stillReading as AddressRequestsStillReading).isProgressing()).toBe(
      true,
    );
    expect(store.kept.size).toBe(ADDRESS_REQUESTS_BUCKETS_PER_READ);
    // Nothing read of the rest of the window until every quarter hour is counted.
    expect(rangeReads(clickhouse.answered)).toEqual([]);

    const next: {
      reading: AddressRequestsSourceReading;
      answered: Array<AnsweredStatement>;
    } = await readAt({ clickhouse, store, minute: 601, since: null });

    expect(bucketReads(next.answered)).toEqual(hourReads(-60, 480));
    expect(sortedTraces(next.reading)).toEqual(
      sortedTraces(
        await readWholeWindow({
          requests: APP_REQUESTS,
          minute: 601,
          since: null,
        }),
      ),
    );
    // Every quarter hour counted once.
    expect(bucketReads(clickhouse.answered)).toEqual(hourReads(-60, 540));
  });

  test("a read that fails partway fails the check as before, keeping what was counted before it whole; the next run goes on from there", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: APP_REQUESTS,
    });
    const store: MemoryStore = memoryStore();

    clickhouse.failingBucketReads.add(1);

    const failed: unknown = await failureOf(
      readAt({ clickhouse, store, minute: 600, since: null }),
    );

    expect(failed).toBeInstanceOf(Error);
    expect(failed).not.toBeInstanceOf(AddressRequestsStillReading);
    expect(String(failed)).toContain("Timeout exceeded");
    // The hour read before it, whole; nothing of the one that failed.
    expect(Array.from(store.kept.keys()).sort()).toEqual(
      [480, 495, 510, 525].map((minute: number): number => {
        return at(minute).getTime();
      }),
    );

    const next: {
      reading: AddressRequestsSourceReading;
      answered: Array<AnsweredStatement>;
    } = await readAt({ clickhouse, store, minute: 602, since: null });

    expect(bucketReads(next.answered)).toEqual(hourReads(-60, 480));
    expect(sortedTraces(next.reading)).toEqual(
      sortedTraces(
        await readWholeWindow({
          requests: APP_REQUESTS,
          minute: 602,
          since: null,
        }),
      ),
    );
    expect(store.kept.size).toBe(40);
  });

  test("a cache that keeps nothing is no progress: the next read starts where this one did", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: APP_REQUESTS,
    });
    const store: MemoryStore = memoryStore();

    store.isKeeping = false;

    const stuck: unknown = await failureOf(
      readAt({ clickhouse, store, minute: 600, since: null, readsInTime: 2 }),
    );

    // Read, not kept: counted for this read alone.
    expect(stuck).toMatchObject({ uncounted: 32, kept: 0 });
    expect((stuck as AddressRequestsStillReading).isProgressing()).toBe(false);
    expect(store.kept.size).toBe(0);

    store.isKeeping = true;
    await failureOf(
      readAt({ clickhouse, store, minute: 601, since: null, readsInTime: 2 }),
    );

    expect(bucketReads(clickhouse.answered)).toEqual([
      ...hourReads(420, 540),
      ...hourReads(420, 540),
    ]);
    expect(store.kept.size).toBe(8);
  });

  test("a count kept in any other shape is counted again", async () => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Logs,
      requests: APP_REQUESTS,
    });
    const store: MemoryStore = memoryStore();

    await readAt({ clickhouse, store, minute: 600, since: null });
    store.kept.set(at(300).getTime(), "garbage");

    const { reading, answered } = await readAt({
      clickhouse,
      store,
      minute: 600,
      since: null,
    });

    expect(bucketReads(answered)).toEqual([[300, 315]]);
    expect(sortedTraces(reading)).toEqual(
      sortedTraces(
        await readWholeWindow({
          requests: APP_REQUESTS,
          minute: 600,
          since: null,
        }),
      ),
    );
  });

  test("traces, counted as spans count them: a failed span that says no status got through", async () => {
    const spans: Array<StoredRequest> = [
      ...requests(4, { minute: 10, status: 0, isFailed: true, traceId: "f" }),
      ...requests(3, { minute: 20, status: 0 }),
      ...requests(5, { minute: 580, status: 404 }),
    ];
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source: AddressRequestsSource.Spans,
      requests: spans,
    });
    const { reading } = await readAt({
      clickhouse,
      store: memoryStore(),
      minute: 600,
      since: null,
    });

    expect(sortedTraces(reading)).toEqual(
      sortedTraces(
        await readWholeWindow({
          requests: spans,
          minute: 600,
          since: null,
          source: AddressRequestsSource.Spans,
        }),
      ),
    );
    expect(reading).toMatchObject({ total: 12, through: 4, unknown: 3 });
  });
});

describe("what a read of both sources throws", () => {
  test("a read that failed over one still counting; of two still counting, the one that kept the least", () => {
    const counting: AddressRequestsStillReading =
      new AddressRequestsStillReading({ uncounted: 8, kept: 4 });
    const stuck: AddressRequestsStillReading = new AddressRequestsStillReading({
      uncounted: 8,
      kept: 0,
    });
    const timeout: Error = new Error("Timeout exceeded");

    expect(getRequestsReadError([counting, timeout])).toBe(timeout);
    expect(getRequestsReadError([timeout, counting])).toBe(timeout);
    expect(getRequestsReadError([counting, stuck])).toBe(stuck);
    expect(getRequestsReadError([counting])).toBe(counting);
  });
});

describe("the statements that read them", () => {
  test("by the quarter hour: grouped by it, from the start up to just before the end, the address a value, a read that runs out of time failing", () => {
    for (const source of [
      AddressRequestsSource.Logs,
      AddressRequestsSource.Spans,
    ]) {
      const statement: Statement = buildRequestBucketsStatement({
        source,
        projectId: PROJECT_ID,
        address: ADDRESS,
        start: at(0),
        end: at(60),
      });
      const time: string =
        source === AddressRequestsSource.Logs ? "time" : "startTime";

      expect(statement.query).toContain(
        `intDiv(toUnixTimestamp64Milli(${time}), ${QUARTER}) AS requestBucket`,
      );
      expect(statement.query).toContain("GROUP BY requestBucket");
      expect(statement.query).toMatch(
        new RegExp(
          `${time} >= \\{p\\d+:DateTime64\\(9\\)\\} AND ${time} < \\{`,
        ),
      );
      expect(statement.query).not.toContain(ADDRESS);
      expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
    }

    expect(
      readStatementValues(
        buildRequestBucketsStatement({
          source: AddressRequestsSource.Logs,
          projectId: PROJECT_ID,
          address: ADDRESS,
          start: at(0),
          end: at(60),
        }),
      ),
    ).toContain(`${ADDRESS} `);
  });

  test("the stretches of a window: each its own range, the window's bounds around them", () => {
    const statement: Statement = buildLogRequestsStatement({
      projectId: PROJECT_ID,
      address: ADDRESS,
      start: at(-60),
      end: at(600),
      since: null,
      recentSince: at(570),
      ranges: [
        { start: at(195), end: at(210), isEndIncluded: false },
        { start: at(540), end: at(600), isEndIncluded: true },
      ],
    });
    const range: string = "\\{p\\d+:DateTime64\\(9\\)\\}";

    expect(statement.query).toMatch(
      new RegExp(
        `AND time >= ${range} AND time <= ${range} AND \\(\\(time >= ${range} AND time < ${range}\\) OR \\(time >= ${range} AND time <= ${range}\\)\\)`,
      ),
    );
    expect(statement.query).not.toContain(ADDRESS);

    // A whole window reads as it always did: one range, no stretches.
    expect(
      buildLogRequestsStatement({
        projectId: PROJECT_ID,
        address: ADDRESS,
        start: at(-60),
        end: at(600),
        since: null,
        recentSince: at(570),
      }).query,
    ).not.toContain(" OR (time >= ");
  });
});
