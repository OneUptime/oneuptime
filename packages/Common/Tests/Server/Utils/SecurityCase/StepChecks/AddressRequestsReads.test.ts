import LogService from "../../../../../Server/Services/LogService";
import SpanService from "../../../../../Server/Services/SpanService";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import { AddressRequestsSource } from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressRequestBuckets";
import AddressRequests, {
  AddressRequestsReading,
  AddressRequestsSourceReading,
  AddressRequestsStillReading,
  buildLogRequestsStatement,
  buildSpanRequestsStatement,
  getAddressRequestSpellings,
  getLogJsonClientNeedles,
  mergeSourceReadings,
  readAnalyticsRows,
  readSourceRow,
} from "../../../../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressRequests";
import {
  AnsweredStatement,
  FakeCache,
  FakeClickhouse,
  StoredRequest,
  bucketReads,
  fakeClickhouse,
  rangeReads,
  stubAddressRequestsCache,
  stubReadClock,
} from "../../../../Helpers/AddressRequestsClickhouse";
import {
  ADDRESS,
  PROJECT_ID,
  at,
  requests,
} from "../../../../Helpers/SecurityCaseStepChecks";
import {
  echoStatement,
  echoStatementToShards,
  readStatementValues,
  statementUrlQuery,
} from "../../../../Helpers/StatementEcho";
import { getJestSpyOn } from "../../../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../../Server/Utils/Logger");

/*
 * THE APP'S REQUESTS FROM AN ADDRESS, READ THROUGH CLICKHOUSE AND THE CACHE
 * (AddressRequests.read, AddressRequestBuckets): what nobody counted yet is
 * counted by the quarter hour, an hour a read, the rest of the window read
 * as before, traces and logs as one - and what was counted is kept in the
 * cache every worker shares, by address, read back by the next check
 * instead of ClickHouse. ClickHouse answers the real statements as it
 * counts (AddressRequestsClickhouse), and each reading is held to the one
 * the old statements over the whole window gave.
 */

const OTHER_ADDRESS: string = "198.51.100.9";
const IPV6_ADDRESS: string = "2001:db8::7";

const LOGS: Array<StoredRequest> = [
  ...requests(20, { minute: -30, status: 404, everyMinutes: 10 }),
  ...requests(3, { minute: 70, status: 200, traceId: "log" }),
  ...requests(2, { minute: 100, status: 0 }),
  ...requests(6, {
    minute: 20,
    status: 200,
    address: OTHER_ADDRESS,
    traceId: "other",
    everyMinutes: 9,
  }),
  // Written out in full, as some servers write an IPv6 client.
  ...requests(4, {
    minute: 0,
    status: 404,
    address: "2001:db8:0:0:0:0:0:7",
    everyMinutes: 10,
  }),
];

const SPANS: Array<StoredRequest> = [
  ...requests(12, { minute: -20, status: 404, everyMinutes: 15 }),
  ...requests(2, { minute: 75, status: 0, isFailed: true, traceId: "span" }),
];

let spans: FakeClickhouse;
let logs: FakeClickhouse;
let cache: FakeCache;

beforeEach(() => {
  spans = fakeClickhouse({
    source: AddressRequestsSource.Spans,
    requests: SPANS,
  });
  logs = fakeClickhouse({ source: AddressRequestsSource.Logs, requests: LOGS });
  getJestSpyOn(SpanService, "executeQuery").mockImplementation(
    spans.executeQuery,
  );
  getJestSpyOn(LogService, "executeQuery").mockImplementation(
    logs.executeQuery,
  );
  cache = stubAddressRequestsCache();
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function read(data: {
  minute: number;
  address?: string;
  since?: Date | null;
}): Promise<AddressRequestsReading> {
  spans.nowMinute = data.minute;
  logs.nowMinute = data.minute;

  return await AddressRequests.read({
    projectId: PROJECT_ID,
    address: data.address || ADDRESS,
    start: at(-60),
    end: at(data.minute),
    since: data.since || null,
    recentSince: at(data.minute - 30),
    now: at(data.minute),
  });
}

// What the old statements over the whole window say, traces and logs as one.
async function readWholeWindow(data: {
  minute: number;
  address?: string;
  since?: Date | null;
}): Promise<AddressRequestsSourceReading> {
  const input: Parameters<typeof buildLogRequestsStatement>[0] = {
    projectId: PROJECT_ID,
    address: data.address || ADDRESS,
    start: at(-60),
    end: at(data.minute),
    since: data.since || null,
    recentSince: at(data.minute - 30),
  };
  const readOne: (
    source: AddressRequestsSource,
    list: Array<StoredRequest>,
    statement: Statement,
  ) => Promise<AddressRequestsSourceReading> = async (
    source: AddressRequestsSource,
    list: Array<StoredRequest>,
    statement: Statement,
  ): Promise<AddressRequestsSourceReading> => {
    const clickhouse: FakeClickhouse = fakeClickhouse({
      source,
      requests: list,
      nowMinute: data.minute,
    });

    return readSourceRow(
      (
        await readAnalyticsRows(
          { executeQuery: clickhouse.executeQuery },
          statement,
        )
      )[0],
    );
  };

  return mergeSourceReadings(
    await readOne(
      AddressRequestsSource.Spans,
      SPANS,
      buildSpanRequestsStatement(input),
    ),
    await readOne(
      AddressRequestsSource.Logs,
      LOGS,
      buildLogRequestsStatement(input),
    ),
  );
}

function sourceReadingOf(
  reading: AddressRequestsReading,
): AddressRequestsSourceReading {
  return {
    total: reading.total,
    firstSeenAt: reading.firstSeenAt,
    lastSeenAt: reading.lastSeenAt,
    afterSince: reading.afterSince,
    firstAfterSince: reading.firstAfterSince,
    rejected: reading.rejected,
    through: reading.through,
    unknown: reading.unknown,
    throughAfterSince: reading.throughAfterSince,
    firstThroughAfterSince: reading.firstThroughAfterSince,
    recent: reading.recent,
    throughTraceIds: [...reading.throughTraceIds].sort(),
  };
}

function sortedTraces(
  reading: AddressRequestsSourceReading,
): AddressRequestsSourceReading {
  return { ...reading, throughTraceIds: [...reading.throughTraceIds].sort() };
}

async function failureOf(reading: Promise<unknown>): Promise<unknown> {
  return await reading.then(
    (): null => {
      return null;
    },
    (error: unknown): unknown => {
      return error;
    },
  );
}

// How many quarter hour reads were made after the first `from` statements.
function bucketReadsSince(
  answered: Array<AnsweredStatement>,
  from: number,
): number {
  return bucketReads(answered.slice(from)).length;
}

describe("an address's requests, read through ClickHouse and the cache", () => {
  test("counts what nobody counted by the quarter hour, an hour a read, then reads the rest of the window: traces and logs as one, what the whole window says", async () => {
    const reading: AddressRequestsReading = await read({ minute: 120 });

    expect(reading).toMatchObject({
      address: ADDRESS,
      windowStart: at(-60),
      windowEnd: at(120),
      since: null,
    });
    expect(sourceReadingOf(reading)).toEqual(
      sortedTraces(await readWholeWindow({ minute: 120 })),
    );
    // The larger of the two sources' counts: 21 log lines, 12 spans.
    expect(reading.total).toBe(21);
    expect(reading.through).toBe(3);

    for (const source of [spans, logs]) {
      expect(bucketReads(source.answered)).toEqual([
        [0, 60],
        [-60, 0],
      ]);
      expect(rangeReads(source.answered)).toEqual([[[60, 120, true]]]);
    }
  });

  test("keeps what it counted in the shared cache, the address in no key, and the next check reads it back instead of ClickHouse", async () => {
    const counted: AddressRequestsReading = await read({ minute: 120 });

    // Every quarter hour counted, of each source.
    expect(cache.kept.size).toBe(8 * 2);

    for (const key of cache.kept.keys()) {
      expect(key).not.toContain(ADDRESS);
    }

    const spansBefore: number = spans.answered.length;
    const logsBefore: number = logs.answered.length;

    expect(await read({ minute: 120 })).toEqual(counted);
    expect(bucketReadsSince(spans.answered, spansBefore)).toBe(0);
    expect(bucketReadsSince(logs.answered, logsBefore)).toBe(0);
    expect(spans.answered.length - spansBefore).toBe(1);
    expect(logs.answered.length - logsBefore).toBe(1);
  });

  test("an address's counts are its own; an IPv6 address's are its own whichever way it is written", async () => {
    await read({ minute: 120 });

    const other: AddressRequestsReading = await read({
      minute: 120,
      address: OTHER_ADDRESS,
    });

    // Counted for it, not read from the first address's counts.
    expect(cache.kept.size).toBe(8 * 2 * 2);
    expect(other).toMatchObject({ total: 6, through: 6 });
    expect([...other.throughTraceIds].sort()).toEqual(
      ["other-0", "other-1", "other-2", "other-3", "other-4", "other-5"].sort(),
    );

    const compressed: AddressRequestsReading = await read({
      minute: 120,
      address: IPV6_ADDRESS,
    });
    const logsBefore: number = logs.answered.length;
    const inFull: AddressRequestsReading = await read({
      minute: 120,
      address: "2001:DB8:0:0:0:0:0:7",
    });

    expect(compressed.total).toBe(4);
    expect({ ...inFull }).toEqual({ ...compressed });
    // The same address: its counts read back, none counted again.
    expect(bucketReadsSince(logs.answered, logsBefore)).toBe(0);
  });

  test("a cache that cannot be read, nor keep anything, is no failure while ClickHouse answers in time: each check counts the window itself", async () => {
    cache.isReadable = false;
    cache.isKeeping = false;

    const reading: AddressRequestsReading = await read({ minute: 120 });

    expect(sourceReadingOf(reading)).toEqual(
      sortedTraces(await readWholeWindow({ minute: 120 })),
    );
    expect(cache.kept.size).toBe(0);

    const logsBefore: number = logs.answered.length;

    await read({ minute: 120 });
    expect(bucketReadsSince(logs.answered, logsBefore)).toBe(2);
  });

  test("both sources are read to their end before either's failure is thrown: the failure is what the check is told, and the other's counts are kept", async () => {
    spans.failingBucketReads.add(0);

    const failed: unknown = await failureOf(read({ minute: 120 }));

    expect(failed).toBeInstanceOf(Error);
    expect(failed).not.toBeInstanceOf(AddressRequestsStillReading);
    expect(String(failed)).toContain("Timeout exceeded");
    expect(bucketReads(logs.answered)).toEqual([
      [0, 60],
      [-60, 0],
    ]);
    expect(
      Array.from(cache.kept.keys()).filter((key: string): boolean => {
        return key.includes("-logs-");
      }),
    ).toHaveLength(8);
    expect(
      Array.from(cache.kept.keys()).filter((key: string): boolean => {
        return key.includes("-spans-");
      }),
    ).toHaveLength(0);

    // The next check counts the spans alone, and reads.
    const logsBefore: number = logs.answered.length;
    const reading: AddressRequestsReading = await read({ minute: 122 });

    expect(bucketReadsSince(logs.answered, logsBefore)).toBe(0);
    expect(sourceReadingOf(reading)).toEqual(
      sortedTraces(await readWholeWindow({ minute: 122 })),
    );
  });

  test("out of time: still reading, each check keeping what it counted and going on from there, until the window is counted - each quarter hour once", async () => {
    stubReadClock();
    spans.bucketReadMs = 8000;
    logs.bucketReadMs = 8000;

    let minute: number = 600;
    let reads: number = 0;
    let reading: AddressRequestsReading | null = null;

    while (!reading && reads < 20) {
      reads++;

      const answer: AddressRequestsReading | unknown = await read({
        minute,
      }).catch((error: unknown): unknown => {
        return error;
      });

      if (answer instanceof AddressRequestsStillReading) {
        expect(answer.isProgressing()).toBe(true);
        minute++;
        continue;
      }

      reading = answer as AddressRequestsReading;
    }

    expect(reads).toBeGreaterThan(1);
    expect(sourceReadingOf(reading!)).toEqual(
      sortedTraces(await readWholeWindow({ minute })),
    );

    for (const source of [spans, logs]) {
      const counted: Array<string> = bucketReads(source.answered).map(
        (range: [number, number]): string => {
          return range.join("..");
        },
      );

      // Ten hours, an hour a read, each read once.
      expect(counted).toHaveLength(10);
      expect(new Set(counted).size).toBe(10);
    }
  });

  test("out of time before it counted anything: still reading, but no progress", async () => {
    let calls: number = 0;

    getJestSpyOn(Date, "now").mockImplementation((): number => {
      calls++;
      // The read starts; every later look at the clock is a minute on.
      return calls === 1 ? 0 : 60 * 1000;
    });

    const failed: unknown = await failureOf(read({ minute: 120 }));

    expect(failed).toBeInstanceOf(AddressRequestsStillReading);
    expect((failed as AddressRequestsStillReading).isProgressing()).toBe(false);
    expect(spans.answered).toEqual([]);
    expect(logs.answered).toEqual([]);
  });
});

/*
 * #11623: a person's address is never written down in what ClickHouse
 * keeps of a statement - system.query_log, the Error line of a read that
 * fails, the query a Distributed table sends each shard and the plan
 * lines, the URL the client sends it in. Every statement the counts and
 * the reads send compares the address in every spelling, each kept out of
 * the plan, and none of those records holds any of them.
 */
describe("what ClickHouse keeps of the statements sent", () => {
  test.each([
    ["an IPv4 address", ADDRESS],
    ["an IPv6 address", IPV6_ADDRESS],
  ])(
    "%s: compared in every spelling, written down in none",
    async (_name: string, address: string) => {
      // Counted, then read with a step done in a counted quarter hour: by the quarter hour, the rest, the stretches.
      await read({ minute: 600, address });
      await read({ minute: 601, address, since: at(5) });

      const sent: Array<Statement> = [...spans.answered, ...logs.answered].map(
        (answered: AnsweredStatement): Statement => {
          return answered.statement;
        },
      );
      const spellings: Array<string> = getAddressRequestSpellings(address);
      const written: Array<string> = [
        ...spellings,
        ...spellings.flatMap(getLogJsonClientNeedles),
      ];

      expect(
        sent.filter((statement: Statement): boolean => {
          return statement.query.includes("GROUP BY requestBucket");
        }).length,
      ).toBeGreaterThan(0);
      expect(
        rangeReads(logs.answered).some(
          (stretches: Array<[number, number, boolean]>): boolean => {
            return stretches.length > 1;
          },
        ),
      ).toBe(true);

      for (const statement of sent) {
        const compared: Array<string> = readStatementValues(statement).flatMap(
          (value: unknown): Array<string> => {
            return Array.isArray(value) ? value.map(String) : [String(value)];
          },
        );

        // Compared: the read looks for the address.
        for (const spelling of spellings) {
          expect(compared).toContain(spelling);
        }

        for (const [record, text] of Object.entries({
          "system.query_log": echoStatement(statement),
          "a shard's query, the plan lines": echoStatementToShards(statement),
          "the request URL": decodeURIComponent(statementUrlQuery(statement)),
        })) {
          expect({
            record,
            holds: written.filter((value: string): boolean => {
              return text.includes(value);
            }),
          }).toEqual({ record, holds: [] });
        }
      }
    },
  );
});
