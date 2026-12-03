import SecurityEventService from "../../../../Server/Services/SecurityEventService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { isRequestTimeoutMessage } from "../../../../Server/Utils/SecurityEvent/Connectors/RequestTimeoutMessage";
import SecurityEventDedupe, {
  SECURITY_EVENT_DEDUPE_AHEAD_OF_CLOCK_LOOKBACK_MS,
  SECURITY_EVENT_DEDUPE_CHUNK_SIZE,
  SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES,
  SECURITY_EVENT_DEDUPE_MAX_TIME_RANGES_PER_READ,
  SECURITY_EVENT_DEDUPE_TIME_LIMIT_MS,
  SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
  SecurityEventDedupeLookup,
  SecurityEventDedupeRead,
  SecurityEventDedupeTimeoutError,
  mergeTimeRanges,
} from "../../../../Server/Utils/SecurityEvent/SecurityEventDedupe";
import {
  MAX_SECURITY_EVENT_AGE_IN_DAYS,
  MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES,
} from "../../../../Server/Utils/SecurityEvent/SecurityEventRow";
import {
  getStatementParameterUrlBytes,
  getWatchlistValueUrlBytes,
} from "../../../../Server/Utils/SecurityEvent/Watchlists/SecurityWatchlistMatch";
import QueryTimeoutException from "../../../../Types/Exception/QueryTimeoutException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import StartAndEndTime from "../../../../Types/Time/StartAndEndTime";
import { sourceTimeOrNow } from "../../../../Utils/SecurityEvent/NormalizerHelpers";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE DUPLICATE CHECK READS BY TIME (#12238).
 *
 * Every way that stores a source's records - a connection's poll, alerts a
 * product sends, the telemetry scans, Cloud audit logs, Data Security -
 * asks SecurityEventDedupe which of their ids the project holds before it
 * inserts. The SecurityEvent table is sorted by (projectId, time, ...), and
 * eventUid's bloom filter skips nothing for a thousand ids at once: a read
 * with no time in it read every event the project keeps, for every
 * thousand ids of every poll, until it ran out of time - and a poll that
 * failed so held its window, and failed the same way on every poll after.
 *
 * These tests pin where each id is looked for (around its record's time,
 * or over the stretch its producer says its copy can be in; anywhere only
 * when its copy can have any time), the reads that come of it, the
 * statement each sends, and what a read that runs out of time becomes.
 */

const NOW: Date = new Date("2026-09-10T12:00:00.000Z");
const MINUTE_MS: number = 60 * 1000;
const HOUR_MS: number = 60 * MINUTE_MS;
const DAY_MS: number = 24 * HOUR_MS;
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

function at(ms: number): Date {
  return new Date(NOW.getTime() + ms);
}

function event(
  eventUid: string,
  time: Date,
  extra: Partial<NormalizedSecurityEvent> = {},
): NormalizedSecurityEvent {
  return {
    eventUid,
    time,
    vendorName: "Vendor",
    productName: "Product",
    ...extra,
  } as unknown as NormalizedSecurityEvent;
}

function range(startMs: number, endMs: number): StartAndEndTime {
  return { startTime: at(startMs), endTime: at(endMs) };
}

function around(time: Date): StartAndEndTime {
  return {
    startTime: new Date(time.getTime() - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    endTime: new Date(time.getTime() + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
  };
}

function covers(ranges: Array<StartAndEndTime>, time: Date): boolean {
  return ranges.some((r: StartAndEndTime): boolean => {
    return (
      r.startTime.getTime() <= time.getTime() &&
      time.getTime() <= r.endTime.getTime()
    );
  });
}

// A DateTime64(9) parameter as the statement sends it, read back.
function readDateTime64(value: unknown): Date {
  return new Date(`${String(value).slice(0, 23).replace(" ", "T")}Z`);
}

// The time bounds a statement sends, in the order it names them.
function timeBoundsOf(statement: Statement): Array<StartAndEndTime> {
  const params: Record<string, unknown> = statement.query_params;
  const bounds: Array<StartAndEndTime> = [];
  const pattern: RegExp =
    /time >= \{(p\d+):DateTime64\(9\)\} AND time <= \{(p\d+):DateTime64\(9\)\}/g;

  for (const match of statement.query.matchAll(pattern)) {
    bounds.push({
      startTime: readDateTime64(params[match[1]!]),
      endTime: readDateTime64(params[match[2]!]),
    });
  }

  return bounds;
}

function idsOf(statement: Statement): Array<string> {
  return Object.values(statement.query_params).find(
    Array.isArray,
  ) as Array<string>;
}

describe("SecurityEventDedupe.getStoredTimeRange: where a copy of the record can be", () => {
  test("a record with its own time is looked for around it", () => {
    const time: Date = at(-3 * HOUR_MS);

    expect(
      SecurityEventDedupe.getStoredTimeRange(event("a", time), { now: NOW }),
    ).toEqual(around(time));
  });

  test("a record whose source gave no time (stamped when read) can be anywhere", () => {
    const stamped: NormalizedSecurityEvent = event("a", NOW, {
      ...sourceTimeOrNow(null),
    });

    expect(stamped.storedTimeRange).toBeNull();
    expect(
      SecurityEventDedupe.getStoredTimeRange(stamped, { now: NOW }),
    ).toBeNull();
  });

  test("a time the source moves as the record changes can be anywhere", () => {
    const moved: NormalizedSecurityEvent = event("a", at(-HOUR_MS), {
      ...sourceTimeOrNow(at(-HOUR_MS), { moves: true }),
    });

    expect(
      SecurityEventDedupe.getStoredTimeRange(moved, { now: NOW }),
    ).toBeNull();
  });

  test("a time a row does not keep - too old, too far ahead, or none - can be anywhere: a row stamps it with when it was stored", () => {
    for (const time of [
      at(-(MAX_SECURITY_EVENT_AGE_IN_DAYS + 2) * DAY_MS),
      at((MAX_SECURITY_EVENT_FUTURE_SKEW_IN_MINUTES + 5) * MINUTE_MS),
      new Date("not a date"),
    ]) {
      expect(
        SecurityEventDedupe.getStoredTimeRange(event("a", time), {
          now: NOW,
        }),
      ).toBeNull();
    }
  });

  test("a record a little ahead of the clock is looked for back to when an earlier read may have stamped it", () => {
    const time: Date = at(45 * MINUTE_MS);

    expect(
      SecurityEventDedupe.getStoredTimeRange(event("a", time), { now: NOW }),
    ).toEqual({
      startTime: at(
        -SECURITY_EVENT_DEDUPE_AHEAD_OF_CLOCK_LOOKBACK_MS -
          SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
      ),
      endTime: new Date(time.getTime() + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    });
  });

  test("the producer's stretch, the caller's and up to now are all read", () => {
    const time: Date = at(-10 * MINUTE_MS);

    // Data Security: stamped when stored, from when the change happened.
    expect(
      SecurityEventDedupe.getStoredTimeRange(
        event("a", time, { storedTimeRange: range(-6 * HOUR_MS, 0) }),
        { now: NOW },
      ),
    ).toEqual({
      startTime: at(-6 * HOUR_MS - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
      endTime: at(SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    });

    // A scan's window.
    expect(
      SecurityEventDedupe.getStoredTimeRange(event("a", time), {
        now: NOW,
        alsoStoredBetween: range(-70 * MINUTE_MS, -5 * MINUTE_MS),
      }),
    ).toEqual({
      startTime: at(-70 * MINUTE_MS - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
      endTime: at(-5 * MINUTE_MS + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    });

    // Cloud audit logs may have stored it stamped with when they read it.
    expect(
      SecurityEventDedupe.getStoredTimeRange(event("a", time), {
        now: NOW,
        storedUntilNow: true,
      }),
    ).toEqual({
      startTime: at(-10 * MINUTE_MS - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
      endTime: at(SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    });
  });

  test("a stretch nobody can read says nothing of where the copy is", () => {
    expect(
      SecurityEventDedupe.getStoredTimeRange(
        event("a", at(-HOUR_MS), {
          storedTimeRange: {
            startTime: new Date("nope"),
            endTime: NOW,
          },
        }),
        { now: NOW },
      ),
    ).toBeNull();
  });
});

describe("SecurityEventDedupe.lookupOf", () => {
  test("each id once, in order, aliases too, each with where its copy can be", () => {
    const first: Date = at(-2 * HOUR_MS);
    const second: Date = at(-HOUR_MS);
    const lookup: SecurityEventDedupeLookup = SecurityEventDedupe.lookupOf(
      [
        event("a", first, { eventUidAliases: ["old-a", ""] }),
        event("b", second),
        event("a", first),
      ],
      { now: NOW },
    );

    expect(lookup.ids).toEqual(["a", "old-a", "b"]);
    expect(lookup.storedBetween.get("a")).toEqual(around(first));
    expect(lookup.storedBetween.get("old-a")).toEqual(around(first));
    expect(lookup.storedBetween.get("b")).toEqual(around(second));
  });

  test("an id two records share is looked for where either's copy can be - and anywhere if either can be anywhere", () => {
    const lookup: SecurityEventDedupeLookup = SecurityEventDedupe.lookupOf(
      [
        event("shared", at(-3 * HOUR_MS)),
        event("shared", at(-HOUR_MS)),
        event("loose", at(-HOUR_MS)),
        event("loose", NOW, { storedTimeRange: null }),
        event("loose", at(-2 * HOUR_MS)),
      ],
      { now: NOW },
    );

    expect(lookup.storedBetween.get("shared")).toEqual({
      startTime: at(-3 * HOUR_MS - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
      endTime: at(-HOUR_MS + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    });
    expect(lookup.storedBetween.has("loose")).toBe(false);
    expect(lookup.ids).toEqual(["shared", "loose"]);
  });

  test("the caller's stretch is asked of each record", () => {
    const lookup: SecurityEventDedupeLookup = SecurityEventDedupe.lookupOf(
      [event("a", at(-HOUR_MS)), event("b", at(-HOUR_MS))],
      {
        now: NOW,
        alsoStoredBetween: (
          made: NormalizedSecurityEvent,
        ): StartAndEndTime | undefined => {
          return made.eventUid === "a"
            ? range(-5 * HOUR_MS, -HOUR_MS)
            : undefined;
        },
      },
    );

    expect(lookup.storedBetween.get("a")!.startTime).toEqual(
      at(-5 * HOUR_MS - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS),
    );
    expect(lookup.storedBetween.get("b")).toEqual(around(at(-HOUR_MS)));
  });
});

describe("mergeTimeRanges", () => {
  test("overlapping stretches are read as one, in time order", () => {
    expect(
      mergeTimeRanges([
        range(-10 * MINUTE_MS, -5 * MINUTE_MS),
        range(-60 * MINUTE_MS, -50 * MINUTE_MS),
        range(-6 * MINUTE_MS, -MINUTE_MS),
        range(-55 * MINUTE_MS, -52 * MINUTE_MS),
      ]),
    ).toEqual([
      range(-60 * MINUTE_MS, -50 * MINUTE_MS),
      range(-10 * MINUTE_MS, -MINUTE_MS),
    ]);
  });

  test("past the most a read names, the closest stretches are joined and every one is still read", () => {
    const ranges: Array<StartAndEndTime> = [];

    for (let index: number = 0; index < 100; index++) {
      // Gaps that grow, so which ones are joined is known.
      const start: number = -index * index * MINUTE_MS;
      ranges.push(range(start, start + 1000));
    }

    const merged: Array<StartAndEndTime> = mergeTimeRanges(ranges, 4);

    expect(merged).toHaveLength(4);

    for (const original of ranges) {
      expect(covers(merged, original.startTime)).toBe(true);
      expect(covers(merged, original.endTime)).toBe(true);
    }

    // The three widest gaps - before the three earliest stretches - are kept.
    expect(merged.slice(0, 3)).toEqual([
      range(-99 * 99 * MINUTE_MS, -99 * 99 * MINUTE_MS + 1000),
      range(-98 * 98 * MINUTE_MS, -98 * 98 * MINUTE_MS + 1000),
      range(-97 * 97 * MINUTE_MS, -97 * 97 * MINUTE_MS + 1000),
    ]);
  });
});

describe("SecurityEventDedupe.planReads", () => {
  test("ids with a stretch are read in time order, a thousand at a time; the rest after them, across everything", () => {
    const storedBetween: Map<string, StartAndEndTime> = new Map();
    const ids: Array<string> = [];

    // 2,500 ids given out of time order.
    for (let index: number = 0; index < 2500; index++) {
      const id: string = `id-${index}`;
      const minutesAgo: number = (index * 7919) % 2500;
      ids.push(id);
      storedBetween.set(id, around(at(-minutesAgo * MINUTE_MS)));
    }

    ids.push("loose-1", "loose-2");

    const reads: Array<SecurityEventDedupeRead> = SecurityEventDedupe.planReads(
      ids,
      storedBetween,
    );

    expect(
      reads.map((read: SecurityEventDedupeRead): number => {
        return read.ids.length;
      }),
    ).toEqual([1000, 1000, 500, 2]);
    expect(reads[3]).toEqual({ ids: ["loose-1", "loose-2"], timeRanges: [] });

    let previousLast: number = -Infinity;

    for (const read of reads.slice(0, 3)) {
      expect(read.timeRanges.length).toBeGreaterThan(0);
      expect(read.timeRanges.length).toBeLessThanOrEqual(
        SECURITY_EVENT_DEDUPE_MAX_TIME_RANGES_PER_READ,
      );

      for (const id of read.ids) {
        const own: StartAndEndTime = storedBetween.get(id)!;
        expect(covers(read.timeRanges, own.startTime)).toBe(true);
        expect(covers(read.timeRanges, own.endTime)).toBe(true);
        // Read in time order: no read reaches back before the one before it.
        expect(own.startTime.getTime()).toBeGreaterThanOrEqual(previousLast);
      }

      previousLast = Math.max(
        ...read.ids.map((id: string): number => {
          return storedBetween.get(id)!.startTime.getTime();
        }),
      );
    }

    // Every id read once.
    expect(
      new Set(
        reads.flatMap((read: SecurityEventDedupeRead): Array<string> => {
          return read.ids;
        }),
      ).size,
    ).toBe(2502);
  });

  test("long ids are split before a read's parameter would pass what ClickHouse takes", () => {
    const ids: Array<string> = Array.from(
      { length: 300 },
      (_value: unknown, index: number): string => {
        return `${"x".repeat(1000)}-${index}`;
      },
    );

    const reads: Array<SecurityEventDedupeRead> =
      SecurityEventDedupe.planReads(ids);

    expect(reads.length).toBeGreaterThan(1);

    for (const read of reads) {
      expect(read.ids.length).toBeLessThanOrEqual(
        SECURITY_EVENT_DEDUPE_CHUNK_SIZE,
      );
      expect(
        read.ids.reduce((total: number, id: string): number => {
          return total + getWatchlistValueUrlBytes(id);
        }, 0),
      ).toBeLessThanOrEqual(SECURITY_EVENT_DEDUPE_MAX_CHUNK_ID_BYTES);
    }
  });

  test("an id a stretch cannot be read for is looked for everywhere", () => {
    const reads: Array<SecurityEventDedupeRead> = SecurityEventDedupe.planReads(
      ["a", "b"],
      new Map([
        ["a", { startTime: new Date("nope"), endTime: NOW }],
        ["b", { startTime: at(MINUTE_MS), endTime: NOW }],
      ]),
    );

    expect(reads).toEqual([{ ids: ["a", "b"], timeRanges: [] }]);
  });
});

describe("SecurityEventDedupe.buildReadStatement", () => {
  test("a read with stretches names each, bound, OR'ed inside the source's filter; every replica, fail closed", () => {
    const statement: Statement = SecurityEventDedupe.buildReadStatement({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      read: {
        ids: ["a", "id'); DROP TABLE SecurityEvent; --"],
        timeRanges: [
          range(-3 * HOUR_MS, -2 * HOUR_MS),
          range(-HOUR_MS, -30 * MINUTE_MS),
        ],
      },
    });

    expect(statement.query).toMatch(
      /^SELECT DISTINCT eventUid FROM clusterAllReplicas\(/,
    );
    expect(statement.query).toMatch(
      /AND \(\(time >= \{p\d+:DateTime64\(9\)\} AND time <= \{p\d+:DateTime64\(9\)\}\) OR \(time >= \{p\d+:DateTime64\(9\)\} AND time <= \{p\d+:DateTime64\(9\)\}\)\) AND eventUid IN \{p\d+:Array\(String\)\}/,
    );
    expect(timeBoundsOf(statement)).toEqual([
      range(-3 * HOUR_MS, -2 * HOUR_MS),
      range(-HOUR_MS, -30 * MINUTE_MS),
    ]);
    expect(statement.query).not.toContain("DROP TABLE");
    expect(idsOf(statement)).toEqual([
      "a",
      "id'); DROP TABLE SecurityEvent; --",
    ]);
    expect(statement.query).toMatch(/max_execution_time = 30/);
    expect(statement.query).toMatch(/timeout_overflow_mode = 'throw'/);
    expect(statement.query).toMatch(/skip_unavailable_shards = 0/);

    const values: Array<unknown> = Object.values(statement.query_params);
    expect(values).toContain(PROJECT_ID.toString());
    expect(values).toContain("Vendor");
    expect(values).toContain("Product");
  });

  test("a read asked when each copy was stored selects its time too, to the millisecond; one not asked reads as before", () => {
    const read: { ids: Array<string>; timeRanges: Array<StartAndEndTime> } = {
      ids: ["a"],
      timeRanges: [range(-HOUR_MS, -30 * MINUTE_MS)],
    };
    const asked: Statement = SecurityEventDedupe.buildReadStatement({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      read,
      withStoredAt: true,
    });
    const notAsked: Statement = SecurityEventDedupe.buildReadStatement({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      read,
    });

    expect(asked.query).toMatch(
      /^SELECT DISTINCT eventUid, toUnixTimestamp64Milli\(time\) AS storedAtMs FROM clusterAllReplicas\(/,
    );
    expect(notAsked.query).toMatch(
      /^SELECT DISTINCT eventUid FROM clusterAllReplicas\(/,
    );
    // The rest of the read is the same, bound alike.
    expect(
      asked.query.replace(", toUnixTimestamp64Milli(time) AS storedAtMs", ""),
    ).toBe(notAsked.query);
    expect(asked.query_params).toEqual(notAsked.query_params);
  });

  test("a read across everything names no time", () => {
    const statement: Statement = SecurityEventDedupe.buildReadStatement({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      read: { ids: ["a"], timeRanges: [] },
    });

    expect(statement.query).not.toMatch(/\btime\b/);
    expect(statement.query).toMatch(/eventUid IN \{p\d+:Array\(String\)\}/);
  });
});

describe("SecurityEventDedupe.findExistingEventUids", () => {
  let statements: Array<Statement>;
  let answer: (statement: Statement) => Array<JSONObject> | Error;

  beforeEach(() => {
    statements = [];
    answer = (): Array<JSONObject> => {
      return [];
    };
    jest.spyOn(SecurityEventService, "executeQuery").mockImplementation(((
      statement: Statement,
    ): Promise<unknown> => {
      statements.push(statement);
      const rows: Array<JSONObject> | Error = answer(statement);

      if (rows instanceof Error) {
        return Promise.reject(rows);
      }

      return Promise.resolve({
        json: async (): Promise<{ data: Array<JSONObject> }> => {
          return { data: rows };
        },
      });
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  /*
   * The issue's first acceptance check: a batch of records with their own
   * times is read only over the batch's time span, chunk by chunk.
   */
  test("every read of records with their own times is bounded by the batch's times, never the whole history", async () => {
    const events: Array<NormalizedSecurityEvent> = [];

    // A full Google SecOps run's worth over the last three hours.
    for (let index: number = 0; index < 2501; index++) {
      events.push(event(`d-${index}`, at(-((index * 4099) % (3 * HOUR_MS)))));
    }

    const earliest: number = Math.min(
      ...events.map((made: NormalizedSecurityEvent): number => {
        return made.time.getTime();
      }),
    );
    const latest: number = Math.max(
      ...events.map((made: NormalizedSecurityEvent): number => {
        return made.time.getTime();
      }),
    );

    await SecurityEventDedupe.findExistingEventUids({
      projectId: PROJECT_ID,
      vendorName: "Google",
      productName: "Google SecOps",
      ...SecurityEventDedupe.lookupOf(events, { now: NOW }),
    });

    expect(
      statements.map(idsOf).map((ids: Array<string>): number => {
        return ids.length;
      }),
    ).toEqual([1000, 1000, 501]);

    for (const statement of statements) {
      const bounds: Array<StartAndEndTime> = timeBoundsOf(statement);
      expect(bounds.length).toBeGreaterThan(0);

      for (const bound of bounds) {
        expect(bound.startTime.getTime()).toBeGreaterThanOrEqual(
          earliest - SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
        );
        expect(bound.endTime.getTime()).toBeLessThanOrEqual(
          latest + SECURITY_EVENT_DEDUPE_TIME_SLACK_MS,
        );
      }

      // Each id's own time is inside its read.
      for (const id of idsOf(statement)) {
        const own: NormalizedSecurityEvent = events.find(
          (made: NormalizedSecurityEvent): boolean => {
            return made.eventUid === id;
          },
        )!;
        expect(covers(bounds, own.time)).toBe(true);
      }

      // Inside what one request may carry.
      expect(Object.keys(statement.query_params).length).toBeLessThan(1000);
      expect(getStatementParameterUrlBytes(statement)).toBeLessThan(900 * 1024);
    }
  });

  test("ids found by any read are found, once, whatever else a row holds", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      return idsOf(statement)
        .filter((id: string): boolean => {
          return id.endsWith("7");
        })
        .flatMap((id: string): Array<JSONObject> => {
          // Two replicas answer each.
          return [{ eventUid: id }, { eventUid: id }, { eventUid: 7 }];
        });
    };

    const found: Set<string> = await SecurityEventDedupe.findExistingEventUids({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      ...SecurityEventDedupe.lookupOf(
        [
          ...Array.from(
            { length: 1200 },
            (_value: unknown, index: number): NormalizedSecurityEvent => {
              return event(`t-${index}`, at(-index * 1000));
            },
          ),
          event("u-7", NOW, { storedTimeRange: null }),
        ],
        { now: NOW },
      ),
    });

    expect(statements).toHaveLength(3);
    expect(found.has("u-7")).toBe(true);
    expect(found.has("t-1197")).toBe(true);
    expect(found.has("t-1")).toBe(false);
    expect(found.size).toBe(121);
  });

  /*
   * #12484: an id several records shared - every change of a risky user's
   * risk was stored under the user's id - is held to each record's own
   * time by the caller, which asks when each copy found was stored.
   */
  test("a caller that asks is told each time an id found was stored at; one that does not, only the ids", async () => {
    answer = (statement: Statement): Array<JSONObject> => {
      return [
        { eventUid: "entra:risk:u1", storedAtMs: "1761818400000" },
        // Another copy, stored at another time.
        { eventUid: "entra:risk:u1", storedAtMs: "1761822000000" },
        { eventUid: "entra:risk:u2", storedAtMs: 1761818400000 },
        { eventUid: "entra:risk:u3" },
        { eventUid: "entra:risk:u4", storedAtMs: "" },
      ].filter((row: JSONObject): boolean => {
        return idsOf(statement).includes(row["eventUid"] as string);
      });
    };

    const storedAt: Map<string, Array<Date>> = new Map();
    const found: Set<string> = await SecurityEventDedupe.findExistingEventUids({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      ...SecurityEventDedupe.lookupOf(
        [
          event("entra:risk:u1", NOW),
          event("entra:risk:u2", NOW),
          event("entra:risk:u3", NOW),
          event("entra:risk:u4", NOW),
        ],
        { now: NOW },
      ),
      storedAt,
    });

    expect(found).toEqual(
      new Set([
        "entra:risk:u1",
        "entra:risk:u2",
        "entra:risk:u3",
        "entra:risk:u4",
      ]),
    );
    expect(statements[0]!.query).toContain(
      "toUnixTimestamp64Milli(time) AS storedAtMs",
    );
    expect(storedAt).toEqual(
      new Map([
        ["entra:risk:u1", [new Date(1761818400000), new Date(1761822000000)]],
        ["entra:risk:u2", [new Date(1761818400000)]],
      ]),
    );

    statements = [];

    expect(
      await SecurityEventDedupe.findExistingEventUids({
        projectId: PROJECT_ID,
        vendorName: "Vendor",
        productName: "Product",
        ...SecurityEventDedupe.lookupOf([event("entra:risk:u1", NOW)], {
          now: NOW,
        }),
      }),
    ).toEqual(new Set(["entra:risk:u1"]));
    expect(statements[0]!.query).not.toContain("storedAtMs");
  });

  test("nothing to look up reads nothing", async () => {
    expect(
      await SecurityEventDedupe.findExistingEventUids({
        projectId: PROJECT_ID,
        vendorName: "Vendor",
        productName: "Product",
        ids: [],
      }),
    ).toEqual(new Set());
    expect(statements).toHaveLength(0);
  });

  test("an id with no stretch is still looked for across everything the project keeps", async () => {
    await SecurityEventDedupe.findExistingEventUids({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      ids: ["a"],
    });

    expect(statements).toHaveLength(1);
    expect(timeBoundsOf(statements[0]!)).toEqual([]);
  });

  /*
   * The issue's "never recovers": ClickHouse's own stop at the time limit
   * said nothing the poller knew as a timeout, so the poll kept its window
   * and failed the same way on every poll. It is now a timeout the poller
   * knows, and narrows the window on.
   */
  test("a read ClickHouse stopped at its time limit is a duplicate check that timed out", async () => {
    answer = (): Error => {
      return new QueryTimeoutException(
        "This query took longer than 30 seconds and was stopped before it finished. Try a shorter time range or more specific filters.",
      );
    };

    const lookup: Promise<Set<string>> =
      SecurityEventDedupe.findExistingEventUids({
        projectId: PROJECT_ID,
        vendorName: "Vendor",
        productName: "Product",
        ...SecurityEventDedupe.lookupOf([event("a", at(-HOUR_MS))], {
          now: NOW,
        }),
      });

    await expect(lookup).rejects.toBeInstanceOf(
      SecurityEventDedupeTimeoutError,
    );
    await expect(lookup).rejects.toThrow(/timed out/);
    expect(
      isRequestTimeoutMessage(
        await lookup.then(
          (): string => {
            return "";
          },
          (error: Error): string => {
            return error.message;
          },
        ),
      ),
    ).toBe(true);
  });

  test("ClickHouse's TIMEOUT_EXCEEDED by its code is one too; any other failure is left as it is", async () => {
    answer = (): Error => {
      return Object.assign(
        new Error("Timeout exceeded: elapsed 30.1 seconds"),
        {
          code: "159",
          type: "TIMEOUT_EXCEEDED",
        },
      );
    };

    await expect(
      SecurityEventDedupe.findExistingEventUids({
        projectId: PROJECT_ID,
        vendorName: "Vendor",
        productName: "Product",
        ids: ["a"],
      }),
    ).rejects.toBeInstanceOf(SecurityEventDedupeTimeoutError);

    answer = (): Error => {
      return new Error("Replica unavailable");
    };

    await expect(
      SecurityEventDedupe.findExistingEventUids({
        projectId: PROJECT_ID,
        vendorName: "Vendor",
        productName: "Product",
        ids: ["a"],
      }),
    ).rejects.toThrow("Replica unavailable");
  });

  test("a lookup past its time limit stops before its next read, as a timeout", async () => {
    let clock: number = NOW.getTime();
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return clock;
    });
    answer = (): Array<JSONObject> => {
      clock += SECURITY_EVENT_DEDUPE_TIME_LIMIT_MS / 2 + 1;
      return [];
    };

    await expect(
      SecurityEventDedupe.findExistingEventUids({
        projectId: PROJECT_ID,
        vendorName: "Vendor",
        productName: "Product",
        ids: Array.from(
          { length: 3500 },
          (_value: unknown, index: number): string => {
            return `id-${index}`;
          },
        ),
      }),
    ).rejects.toBeInstanceOf(SecurityEventDedupeTimeoutError);
    expect(statements).toHaveLength(2);
  });

  test("a caller's lock is kept before each read after the first", async () => {
    const order: Array<string> = [];
    answer = (): Array<JSONObject> => {
      order.push("read");
      return [];
    };

    await SecurityEventDedupe.findExistingEventUids({
      projectId: PROJECT_ID,
      vendorName: "Vendor",
      productName: "Product",
      ids: Array.from(
        { length: 2001 },
        (_value: unknown, index: number): string => {
          return `id-${index}`;
        },
      ),
      keepLock: async (): Promise<void> => {
        order.push("keep");
      },
    });

    expect(order).toEqual(["read", "keep", "read", "keep", "read"]);
  });
});

/*
 * Each normalizer that once fell back to the time it read a record at, or
 * to one the source moves, says so: the duplicate check then looks for that
 * record across everything kept, where a copy stamped at another read is.
 */
describe("sourceTimeOrNow", () => {
  test("a source's own time is the event's, its copy looked for around it", () => {
    const time: Date = at(-HOUR_MS);

    expect(sourceTimeOrNow(time)).toEqual({ time });
  });

  test("no time, or none a date can be made of, is when it was read, and its copy can be anywhere", () => {
    jest.useFakeTimers({ now: NOW });

    try {
      for (const time of [null, undefined, new Date("nope")]) {
        expect(sourceTimeOrNow(time)).toEqual({
          time: NOW,
          storedTimeRange: null,
        });
      }
    } finally {
      jest.useRealTimers();
    }
  });

  test("a time the source moves is kept, its copy looked for anywhere", () => {
    const time: Date = at(-HOUR_MS);

    expect(sourceTimeOrNow(time, { moves: true })).toEqual({
      time,
      storedTimeRange: null,
    });
  });
});
