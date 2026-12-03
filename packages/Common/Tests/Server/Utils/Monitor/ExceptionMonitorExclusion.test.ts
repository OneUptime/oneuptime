import ExceptionMonitorExclusion, {
  ExcludedExceptions,
  NO_EXCLUDED_EXCEPTIONS,
  WINDOW_FINGERPRINT_LIST_LIMIT,
} from "../../../../Server/Utils/Monitor/ExceptionMonitorExclusion";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import TelemetryExceptionService from "../../../../Server/Services/TelemetryExceptionService";
import {
  WindowCount,
  WindowValueCount,
} from "../../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../Server/Utils/Logger";
import AnalyticsQuery from "../../../../Server/Types/AnalyticsDatabase/Query";
import ExceptionInstance from "../../../../Models/AnalyticsModels/ExceptionInstance";
import BadDataException from "../../../../Types/Exception/BadDataException";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../../Types/BaseDatabase/IncludesNone";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { SeededRandom, seededRandom } from "../../../Helpers/SeededRandom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import crypto from "crypto";

/*
 * #12264: the resolved and archived exceptions an Exceptions monitor does
 * not count are left out as its counts are added up, never sent with a
 * read. A project with ~1,800 of them made every check's read longer than
 * ClickHouse takes one parameter (128 KiB) - "Field value too long" - so
 * every check failed. Pinned here: the set and its digest, which reads it
 * takes, how counts per fingerprint add up without it, the window query
 * the distinct reads take, and the reads per fingerprint themselves.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12264000-1111-4111-8111-111111111111",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "12264000-2222-4222-8222-222222222222",
);
const START: Date = new Date("2026-12-03T09:00:00.000Z");
const END: Date = new Date("2026-12-03T10:00:00.000Z");

// A fingerprint as ingest makes one: a sha256, in hex.
function sha(index: number): string {
  return crypto.createHash("sha256").update(`exception-${index}`).digest("hex");
}

function query(): AnalyticsQuery<ExceptionInstance> {
  return { projectId: PROJECT_ID, time: new InBetween<Date>(START, END) };
}

function countsOf(
  entries: Array<[string, number]>,
): ReadonlyMap<string, number> {
  return new Map<string, number>(entries);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the exceptions left out", () => {
  test("none is the one empty set, whatever it is made of", () => {
    expect(ExceptionMonitorExclusion.of([])).toBe(NO_EXCLUDED_EXCEPTIONS);
    expect(ExceptionMonitorExclusion.of(new Set<string>())).toBe(
      NO_EXCLUDED_EXCEPTIONS,
    );
    expect(NO_EXCLUDED_EXCEPTIONS.size).toBe(0);
    expect(NO_EXCLUDED_EXCEPTIONS.getDigest()).toBe("");
  });

  test("each fingerprint once, asked about by value", () => {
    const excluded: ExcludedExceptions = ExceptionMonitorExclusion.of([
      "fp-b",
      "fp-a",
      "fp-b",
    ]);

    expect(excluded.size).toBe(2);
    expect(excluded.has("fp-a")).toBe(true);
    expect(excluded.has("fp-c")).toBe(false);
    expect(excluded.has("")).toBe(false);
    expect(excluded.values().sort()).toEqual(["fp-a", "fp-b"]);
  });

  test("the digest: a sha256 of the set, the same in any order, another for another set", () => {
    const digest: string = ExceptionMonitorExclusion.of([
      "fp-a",
      "fp-b",
    ]).getDigest();

    expect(digest).toMatch(/^[0-9a-f]{64}$/);
    expect(ExceptionMonitorExclusion.of(["fp-b", "fp-a"]).getDigest()).toBe(
      digest,
    );
    expect(ExceptionMonitorExclusion.of(["fp-a"]).getDigest()).not.toBe(digest);
    expect(
      ExceptionMonitorExclusion.of(["fp-a", "fp-b", "fp-c"]).getDigest(),
    ).not.toBe(digest);
  });

  test("the digest of twenty thousand is short, and worked out once", () => {
    const fingerprints: Array<string> = Array.from(
      { length: 20000 },
      (_: unknown, index: number): string => {
        return sha(index);
      },
    );
    const excluded: ExcludedExceptions =
      ExceptionMonitorExclusion.of(fingerprints);
    const hash: SpyInstance<typeof crypto.createHash> = jest.spyOn(
      crypto,
      "createHash",
    );

    const digest: string = excluded.getDigest();

    expect(digest).toHaveLength(64);
    expect(excluded.getDigest()).toBe(digest);
    expect(hash).toHaveBeenCalledTimes(1);
  });
});

describe("which the monitor leaves out", () => {
  type Lookup = Parameters<
    typeof TelemetryExceptionService.getResolvedOrArchivedFingerprints
  >[0];

  function spyLookup(answer: Array<string>): Array<Lookup> {
    const lookups: Array<Lookup> = [];

    jest
      .spyOn(TelemetryExceptionService, "getResolvedOrArchivedFingerprints")
      .mockImplementation((async (data: Lookup) => {
        lookups.push(data);
        return answer;
      }) as never);

    return lookups;
  }

  test("by default the resolved and the archived, of its services", async () => {
    const lookups: Array<Lookup> = spyLookup(["fp-resolved", "fp-archived"]);

    const excluded: ExcludedExceptions = await ExceptionMonitorExclusion.read({
      projectId: PROJECT_ID,
      config: {
        includeResolved: false,
        includeArchived: false,
        telemetryServiceIds: [SERVICE_ID],
      },
    });

    expect(lookups).toEqual([
      {
        projectId: PROJECT_ID,
        telemetryServiceIds: [SERVICE_ID],
        resolved: true,
        archived: true,
      },
    ]);
    expect(excluded.values().sort()).toEqual(["fp-archived", "fp-resolved"]);
  });

  test("only the archived when it counts the resolved, and the other way round", async () => {
    const lookups: Array<Lookup> = spyLookup(["fp-1"]);

    await ExceptionMonitorExclusion.read({
      projectId: PROJECT_ID,
      config: {
        includeResolved: true,
        includeArchived: false,
        telemetryServiceIds: [],
      },
    });
    await ExceptionMonitorExclusion.read({
      projectId: PROJECT_ID,
      config: {
        includeResolved: false,
        includeArchived: true,
        telemetryServiceIds: [],
      },
    });

    expect(
      lookups.map((lookup: Lookup) => {
        return [lookup.resolved, lookup.archived];
      }),
    ).toEqual([
      [false, true],
      [true, false],
    ]);
  });

  test("none, and nothing looked up, when it counts both", async () => {
    const lookups: Array<Lookup> = spyLookup(["fp-1"]);

    expect(
      await ExceptionMonitorExclusion.read({
        projectId: PROJECT_ID,
        config: {
          includeResolved: true,
          includeArchived: true,
          telemetryServiceIds: [],
        },
      }),
    ).toBe(NO_EXCLUDED_EXCEPTIONS);
    expect(lookups).toEqual([]);
  });

  test("a project with none resolved or archived leaves none out", async () => {
    spyLookup([]);

    expect(
      await ExceptionMonitorExclusion.read({
        projectId: PROJECT_ID,
        config: {
          includeResolved: false,
          includeArchived: false,
          telemetryServiceIds: [],
        },
      }),
    ).toBe(NO_EXCLUDED_EXCEPTIONS);
  });
});

describe("counts per fingerprint, added up without them", () => {
  const counts: ReadonlyMap<string, number> = countsOf([
    ["fp-c", 4],
    ["fp-a", 10],
    ["", 2],
    ["fp-resolved", 7],
    ["fp-b", 1],
  ]);
  const excluded: ExcludedExceptions = ExceptionMonitorExclusion.of([
    "fp-resolved",
    "fp-not-in-the-window",
  ]);

  test("the count: every occurrence but those left out, those of no fingerprint too", () => {
    expect(ExceptionMonitorExclusion.countKept(counts, excluded)).toBe(17);
    expect(
      ExceptionMonitorExclusion.countKept(counts, NO_EXCLUDED_EXCEPTIONS),
    ).toBe(24);
    expect(
      ExceptionMonitorExclusion.countKept(new Map(), NO_EXCLUDED_EXCEPTIONS),
    ).toBe(0);
  });

  test("the fingerprints kept, in order, none blank", () => {
    expect(
      ExceptionMonitorExclusion.keptFingerprints(counts, excluded),
    ).toEqual(["fp-a", "fp-b", "fp-c"]);
  });

  test("the fingerprints left out that the window holds, in order", () => {
    expect(ExceptionMonitorExclusion.excludedAmong(counts, excluded)).toEqual([
      "fp-resolved",
    ]);
    expect(
      ExceptionMonitorExclusion.excludedAmong(counts, NO_EXCLUDED_EXCEPTIONS),
    ).toEqual([]);
  });
});

describe("the window's query for a read that cannot be added up per fingerprint", () => {
  test("none left out in the window: the query as it is, a copy", () => {
    const base: AnalyticsQuery<ExceptionInstance> = query();
    const windowQuery: AnalyticsQuery<ExceptionInstance> =
      ExceptionMonitorExclusion.withExcludedOf(
        base,
        countsOf([["fp-a", 3]]),
        ExceptionMonitorExclusion.of(["fp-elsewhere"]),
      );

    expect(windowQuery).toEqual(base);
    expect(windowQuery).not.toBe(base);
    expect("fingerprint" in windowQuery).toBe(false);
  });

  test("some: those of them the window holds, and no other", () => {
    const windowQuery: AnalyticsQuery<ExceptionInstance> =
      ExceptionMonitorExclusion.withExcludedOf(
        query(),
        countsOf([
          ["fp-a", 3],
          ["fp-z-resolved", 1],
          ["fp-m-resolved", 2],
        ]),
        ExceptionMonitorExclusion.of([
          "fp-m-resolved",
          "fp-z-resolved",
          "fp-elsewhere",
        ]),
      );

    expect(windowQuery.fingerprint).toEqual(
      new IncludesNone(["fp-m-resolved", "fp-z-resolved"]),
    );
    expect(windowQuery.projectId).toBe(PROJECT_ID);
  });

  test("as many as one read names: all of them", () => {
    const leftOut: Array<string> = Array.from(
      { length: WINDOW_FINGERPRINT_LIST_LIMIT },
      (_: unknown, index: number): string => {
        return sha(index);
      },
    );

    const windowQuery: AnalyticsQuery<ExceptionInstance> =
      ExceptionMonitorExclusion.withExcludedOf(
        query(),
        countsOf([
          ...leftOut.map((fingerprint: string): [string, number] => {
            return [fingerprint, 1];
          }),
          ["fp-kept", 1],
        ]),
        ExceptionMonitorExclusion.of(leftOut),
      );

    expect(windowQuery.fingerprint).toBeInstanceOf(IncludesNone);
    expect((windowQuery.fingerprint as IncludesNone).values).toHaveLength(
      WINDOW_FINGERPRINT_LIST_LIMIT,
    );
  });

  test("more than that: the window's others are kept instead, those of no fingerprint with them", () => {
    const leftOut: Array<string> = Array.from(
      { length: WINDOW_FINGERPRINT_LIST_LIMIT + 1 },
      (_: unknown, index: number): string => {
        return sha(index);
      },
    );

    const windowQuery: AnalyticsQuery<ExceptionInstance> =
      ExceptionMonitorExclusion.withExcludedOf(
        query(),
        countsOf([
          ...leftOut.map((fingerprint: string): [string, number] => {
            return [fingerprint, 1];
          }),
          ["fp-kept", 4],
          ["", 1],
        ]),
        ExceptionMonitorExclusion.of(leftOut),
      );

    expect(windowQuery.fingerprint).toEqual(new Includes(["", "fp-kept"]));
  });

  test("more than that and none kept: a list of nothing, which matches nothing", () => {
    const leftOut: Array<string> = Array.from(
      { length: WINDOW_FINGERPRINT_LIST_LIMIT + 1 },
      (_: unknown, index: number): string => {
        return sha(index);
      },
    );

    const windowQuery: AnalyticsQuery<ExceptionInstance> =
      ExceptionMonitorExclusion.withExcludedOf(
        query(),
        countsOf(
          leftOut.map((fingerprint: string): [string, number] => {
            return [fingerprint, 1];
          }),
        ),
        ExceptionMonitorExclusion.of(leftOut),
      );

    expect(windowQuery.fingerprint).toEqual(new Includes([]));
  });

  test("more of both than one read names: the first left out, and it says so", () => {
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((() => {
        return undefined;
      }) as never);
    const entries: Array<[string, number]> = Array.from(
      { length: 2 * WINDOW_FINGERPRINT_LIST_LIMIT + 2 },
      (_: unknown, index: number): [string, number] => {
        return [sha(index), 1];
      },
    );
    const leftOut: Array<string> = entries
      .filter((_: [string, number], index: number): boolean => {
        return index % 2 === 0;
      })
      .map((entry: [string, number]): string => {
        return entry[0];
      });

    const windowQuery: AnalyticsQuery<ExceptionInstance> =
      ExceptionMonitorExclusion.withExcludedOf(
        query(),
        countsOf(entries),
        ExceptionMonitorExclusion.of(leftOut),
      );

    expect(warn).toHaveBeenCalledTimes(1);
    expect((windowQuery.fingerprint as IncludesNone).values).toEqual(
      [...leftOut].sort().slice(0, WINDOW_FINGERPRINT_LIST_LIMIT),
    );
  });

  /*
   * What the HTTP interface takes of one parameter (http_max_field_value_size,
   * 128 KiB), form-encoded as the client sends it: a list of
   * WINDOW_FINGERPRINT_LIST_LIMIT hashes fits with room to spare. On
   * ClickHouse 26 a list of 1,790 was read and one of 1,800 refused with
   * "Field value too long" - the 5,000 sent before never could be.
   */
  test("the most one read names fits in one ClickHouse parameter, and the old 5,000 did not", () => {
    const encodedLength: (count: number) => number = (
      count: number,
    ): number => {
      const list: string = `[${Array.from(
        { length: count },
        (_: unknown, index: number): string => {
          return `'${sha(index)}'`;
        },
      ).join(",")}]`;

      return new URLSearchParams({ p: list }).toString().length - "p=".length;
    };
    const parameterLimit: number = 128 * 1024;

    expect(encodedLength(WINDOW_FINGERPRINT_LIST_LIMIT)).toBeLessThan(
      parameterLimit * 0.85,
    );
    expect(encodedLength(1790)).toBeLessThan(parameterLimit);
    expect(encodedLength(1800)).toBeGreaterThan(parameterLimit);
    expect(encodedLength(5000)).toBeGreaterThan(parameterLimit);
  });
});

describe("counts per window, added up without them", () => {
  function windowAt(minutes: number): Date {
    return new Date(START.getTime() + minutes * 60000);
  }

  function spyRows(rows: Array<WindowValueCount>): {
    asked: Array<Record<string, unknown>>;
  } {
    const asked: Array<Record<string, unknown>> = [];

    jest
      .spyOn(ExceptionInstanceService, "countPerWindowAndValue")
      .mockImplementation((async (data: {
        onRow: (row: WindowValueCount) => void;
      }) => {
        asked.push(data as unknown as Record<string, unknown>);

        for (const row of rows) {
          data.onRow(row);
        }
      }) as never);

    return { asked };
  }

  test("nothing left out: the count per window itself, and no read per fingerprint", async () => {
    const perWindow: SpyInstance<
      typeof ExceptionInstanceService.countPerWindow
    > = jest
      .spyOn(ExceptionInstanceService, "countPerWindow")
      .mockResolvedValue([{ time: windowAt(0), count: 5 }]);
    const { asked } = spyRows([]);

    const windows: Array<WindowCount> =
      await ExceptionMonitorExclusion.countKeptPerWindow({
        countQuery: query(),
        excluded: NO_EXCLUDED_EXCEPTIONS,
        windowInSeconds: 600,
        windowsStartAt: START,
        withVisibleUntil: true,
      });

    expect(windows).toEqual([{ time: windowAt(0), count: 5 }]);
    expect(asked).toEqual([]);
    expect(perWindow).toHaveBeenCalledWith({
      query: query(),
      timeColumnName: "time",
      windowInSeconds: 600,
      windowsStartAt: START,
      withVisibleUntil: true,
      props: { isRoot: true },
    });
  });

  test("per window and fingerprint, those left out taken out of each window's sum", async () => {
    const perWindow: SpyInstance<
      typeof ExceptionInstanceService.countPerWindow
    > = jest.spyOn(ExceptionInstanceService, "countPerWindow");
    const { asked } = spyRows([
      { time: windowAt(10), value: "fp-a", count: 3 },
      { time: windowAt(0), value: "fp-resolved", count: 9 },
      { time: windowAt(0), value: "fp-a", count: 2 },
      { time: windowAt(10), value: "fp-resolved", count: 1 },
      { time: windowAt(0), value: "", count: 1 },
      { time: windowAt(10), value: "fp-b", count: 4 },
      // Only left out in this window: it counts none, as a count would read no row.
      { time: windowAt(20), value: "fp-resolved", count: 6 },
    ]);

    const windows: Array<WindowCount> =
      await ExceptionMonitorExclusion.countKeptPerWindow({
        countQuery: query(),
        excluded: ExceptionMonitorExclusion.of(["fp-resolved"]),
        windowInSeconds: 600,
        windowsStartAt: START,
      });

    expect(windows).toEqual([
      { time: windowAt(0), count: 3 },
      { time: windowAt(10), count: 7 },
    ]);
    expect(perWindow).not.toHaveBeenCalled();
    expect(asked).toHaveLength(1);
    expect(asked[0]).toMatchObject({
      query: query(),
      timeColumnName: "time",
      valueColumnName: "fingerprint",
      windowInSeconds: 600,
      windowsStartAt: START,
      props: { isRoot: true },
    });
    // Nothing left out is sent.
    expect(JSON.stringify(asked[0]!["query"])).not.toContain("fp-resolved");
  });

  test("a window is visible until the earliest of what it kept, never of what it left out", async () => {
    const soon: Date = new Date("2026-12-10T00:00:00.000Z");
    const later: Date = new Date("2026-12-20T00:00:00.000Z");
    const soonest: Date = new Date("2026-12-04T00:00:00.000Z");

    spyRows([
      { time: windowAt(0), value: "fp-a", count: 1, visibleUntil: later },
      { time: windowAt(0), value: "fp-b", count: 1, visibleUntil: soon },
      {
        time: windowAt(0),
        value: "fp-resolved",
        count: 1,
        visibleUntil: soonest,
      },
      { time: windowAt(10), value: "fp-a", count: 2 },
      { time: windowAt(10), value: "fp-b", count: 1, visibleUntil: later },
    ]);

    const windows: Array<WindowCount> =
      await ExceptionMonitorExclusion.countKeptPerWindow({
        countQuery: query(),
        excluded: ExceptionMonitorExclusion.of(["fp-resolved"]),
        windowInSeconds: 600,
        windowsStartAt: START,
        withVisibleUntil: true,
      });

    expect(windows).toEqual([
      { time: windowAt(0), count: 2, visibleUntil: soon },
      { time: windowAt(10), count: 3, visibleUntil: later },
    ]);
  });

  test("a row of no occurrence counts nothing", async () => {
    spyRows([
      { time: windowAt(0), value: "fp-a", count: 0 },
      { time: windowAt(10), value: "fp-a", count: 2 },
    ]);

    expect(
      await ExceptionMonitorExclusion.countKeptPerWindow({
        countQuery: query(),
        excluded: ExceptionMonitorExclusion.of(["fp-resolved"]),
        windowInSeconds: 600,
      }),
    ).toEqual([{ time: windowAt(10), count: 2 }]);
  });

  /*
   * A seeded sweep: random occurrences over random windows, some of
   * exceptions left out. Added up per fingerprint without them, each
   * window counts what a count of the window leaving them out counts.
   */
  test("whatever the occurrences, each window counts what leaving them out of the read would count", async () => {
    const random: SeededRandom = seededRandom(12264);

    for (let round: number = 0; round < 200; round++) {
      const fingerprints: Array<string> = Array.from(
        { length: 1 + random(12) },
        (_: unknown, index: number): string => {
          return index === 0 && random(4) === 0 ? "" : `fp-${round}-${index}`;
        },
      );
      const excluded: Array<string> = fingerprints.filter(
        (fingerprint: string): boolean => {
          return Boolean(fingerprint) && random(3) === 0;
        },
      );
      const occurrences: Array<{ minute: number; fingerprint: string }> =
        Array.from({ length: random(60) }, () => {
          return {
            minute: random(60),
            fingerprint: fingerprints[random(fingerprints.length)]!,
          };
        });

      // What ClickHouse answers: a row per window and fingerprint.
      const rows: Map<string, WindowValueCount> = new Map();

      for (const occurrence of occurrences) {
        const windowMinute: number =
          occurrence.minute - (occurrence.minute % 10);
        const key: string = `${windowMinute}|${occurrence.fingerprint}`;
        const row: WindowValueCount = rows.get(key) || {
          time: windowAt(windowMinute),
          value: occurrence.fingerprint,
          count: 0,
        };
        row.count++;
        rows.set(key, row);
      }

      jest.restoreAllMocks();
      spyRows(Array.from(rows.values()));

      // The model: a count per window of the occurrences not left out.
      const expected: Map<number, number> = new Map();

      for (const occurrence of occurrences) {
        if (excluded.includes(occurrence.fingerprint)) {
          continue;
        }

        const windowMinute: number =
          occurrence.minute - (occurrence.minute % 10);
        expected.set(windowMinute, (expected.get(windowMinute) || 0) + 1);
      }

      const windows: Array<WindowCount> =
        await ExceptionMonitorExclusion.countKeptPerWindow({
          countQuery: query(),
          excluded: ExceptionMonitorExclusion.of(
            excluded.length ? excluded : ["fp-none"],
          ),
          windowInSeconds: 600,
          windowsStartAt: START,
        });

      expect(
        windows.map((window: WindowCount): [number, number] => {
          return [
            (window.time.getTime() - START.getTime()) / 60000,
            window.count,
          ];
        }),
      ).toEqual(
        Array.from(expected.entries()).sort(
          (a: [number, number], b: [number, number]): number => {
            return a[0] - b[0];
          },
        ),
      );
    }
  });
});

describe("the reads per fingerprint", () => {
  function spyStream(rows: Array<JSONObject>): Array<Statement> {
    const statements: Array<Statement> = [];

    jest
      .spyOn(ExceptionInstanceService, "readRowsAsTheyArrive")
      .mockImplementation((async (data: {
        statement: Statement;
        onRow: (row: JSONObject) => void;
      }) => {
        statements.push(data.statement);

        for (const row of rows) {
          data.onRow(row);
        }

        return { columns: [], rowCount: rows.length };
      }) as never);

    return statements;
  }

  test("the window's occurrences per fingerprint: every one, read as a count reads, stopped with an error at the time limit", async () => {
    const statements: Array<Statement> = spyStream([
      { fingerprint: "fp-a", occurrenceCount: "12" },
      { fingerprint: "fp-b", occurrenceCount: 3 },
      { fingerprint: "", occurrenceCount: "2" },
      { fingerprint: null, occurrenceCount: "1" },
      { fingerprint: "fp-a", occurrenceCount: "1" },
      { fingerprint: "fp-c", occurrenceCount: "not a number" },
    ]);

    const counts: Map<string, number> =
      await ExceptionInstanceService.countByFingerprint({
        query: query(),
        props: { isRoot: true },
      });

    expect(Array.from(counts.entries())).toEqual([
      ["fp-a", 13],
      ["fp-b", 3],
      ["", 3],
    ]);

    expect(statements).toHaveLength(1);
    const text: string = statements[0]!.query.replace(/\s+/g, " ");
    expect(text).toContain("SELECT fingerprint, count() AS occurrenceCount");
    expect(text).toContain("GROUP BY fingerprint");
    expect(text).not.toContain("LIMIT");
    expect(text).not.toContain("NOT IN");
    expect(text).toContain("timeout_overflow_mode = 'throw'");
  });

  test("a count per window and fingerprint: the windows of a count per window, a row each", async () => {
    const visible: number = Date.parse("2026-12-20T00:00:00.000Z") / 1000;
    const statements: Array<Statement> = spyStream([
      {
        windowStart: String(START.getTime() / 1000),
        countedValue: "fp-a",
        windowCount: "4",
        windowVisibleUntil: String(visible),
      },
      {
        windowStart: String(START.getTime() / 1000 + 600),
        countedValue: null,
        windowCount: 2,
      },
    ]);
    const rows: Array<WindowValueCount> = [];

    await ExceptionInstanceService.countPerWindowAndValue({
      query: query(),
      timeColumnName: "time",
      valueColumnName: "fingerprint",
      windowInSeconds: 600,
      windowsStartAt: START,
      withVisibleUntil: true,
      props: { isRoot: true },
      onRow: (row: WindowValueCount): void => {
        rows.push(row);
      },
    });

    expect(rows).toEqual([
      {
        time: START,
        value: "fp-a",
        count: 4,
        visibleUntil: new Date(visible * 1000),
      },
      {
        time: new Date(START.getTime() + 600000),
        value: "",
        count: 2,
      },
    ]);

    const text: string = statements[0]!.query.replace(/\s+/g, " ");
    expect(text).toContain("AS countedValue");
    expect(text).toContain("AS windowVisibleUntil");
    expect(text).toContain("GROUP BY windowStart, countedValue");
    expect(text).not.toContain("ORDER BY");
    expect(text).toContain("timeout_overflow_mode = 'throw'");
  });

  test("a value column the table does not have is refused before any read", async () => {
    const statements: Array<Statement> = spyStream([]);

    await expect(
      ExceptionInstanceService.countPerWindowAndValue({
        query: query(),
        timeColumnName: "time",
        valueColumnName: "notAColumn",
        windowInSeconds: 600,
        props: { isRoot: true },
        onRow: (): void => {
          return undefined;
        },
      }),
    ).rejects.toBeInstanceOf(BadDataException);
    expect(statements).toEqual([]);
  });
});
