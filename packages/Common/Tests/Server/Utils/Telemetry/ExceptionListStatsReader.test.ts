import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ExceptionListStatsReader, {
  ExceptionListStatsQuery,
} from "../../../../Server/Utils/Telemetry/ExceptionListStatsReader";
import TelemetryExceptionService from "../../../../Server/Services/TelemetryExceptionService";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import TelemetryReadAccess from "../../../../Server/Utils/Telemetry/TelemetryReadAccess";
import { SCRUB_HASH_TOKEN_SQL_PATTERN } from "../../../../Server/Utils/Telemetry/ScrubPlaceholderSql";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../Server/Utils/Logger";
import ExceptionInstance from "../../../../Models/AnalyticsModels/ExceptionInstance";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import DatabaseCommonInteractionProps from "../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import BadDataException from "../../../../Types/Exception/BadDataException";
import QueryTimeoutException from "../../../../Types/Exception/QueryTimeoutException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  EXCEPTION_TREND_BUCKET_COUNT,
  ExceptionListStats,
  MAX_EXCEPTION_LIST_STATS_IDS,
} from "../../../../Types/Telemetry/ExceptionListStats";

/*
 * ExceptionListStatsReader with Postgres and ClickHouse mocked: the
 * exceptions are read as the caller (one they may not read is not answered
 * for), their occurrences only within the caller's telemetry read scope and
 * only for those exceptions' fingerprints, and each exception gets its
 * distinct users and a 24-bar trend over the range - both from one read
 * (#12273), or the trend alone where the table has no userId column yet.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000000001",
);
const OTHER_SERVICE_ID: ObjectID = new ObjectID(
  "20000000-0000-4000-8000-000000000002",
);
const CALLER: DatabaseCommonInteractionProps = {
  tenantId: PROJECT_ID,
  userId: ObjectID.generate(),
};

const E1: string = "30000000-0000-4000-8000-000000000001";
const E2: string = "30000000-0000-4000-8000-000000000002";
const E3: string = "30000000-0000-4000-8000-000000000003";

const START: Date = new Date("2026-10-29T12:00:00.000Z");
const END: Date = new Date("2026-10-30T12:00:00.000Z");

function exception(
  id: string,
  fingerprint: string,
  serviceId: ObjectID = SERVICE_ID,
): TelemetryException {
  const row: TelemetryException = new TelemetryException();
  row._id = id;
  row.fingerprint = fingerprint;
  row.primaryEntityId = serviceId;
  return row;
}

interface FindCall {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  limit: number;
  props: unknown;
}

let findCalls: Array<FindCall>;
let readable: Array<TelemetryException>;
// The exceptions merged into the ones read (TelemetryExceptionMerge).
let members: Array<TelemetryException>;
let statements: Array<Statement>;
/*
 * What ClickHouse holds, as the trend alone reads it (one row per exception
 * and slice) and as the users were counted (one row per exception). The one
 * read answers both from these, in its own shape (statsRowsOf).
 */
let trendRows: Array<JSONObject>;
let userRows: Array<JSONObject>;
// What the one read and the trend read alone fail with, if anything.
let statsError: unknown;
let trendError: unknown;
let serviceFilterCalls: Array<Record<string, unknown>>;

function queryText(statement: Statement): string {
  return statement.query.replace(/\s+/g, " ").trim();
}

function isStatsRead(statement: Statement): boolean {
  return statement.query.includes("sumMap(");
}

/*
 * The one read's rows as ClickHouse answers them: one per exception, its
 * trend sumMap's [slices, occurrences], its users counted beside it - 0 for
 * an exception none of whose occurrences names a user.
 */
function statsRowsOf(
  trend: Array<JSONObject>,
  users: Array<JSONObject>,
): Array<JSONObject> {
  const groups: Array<string> = [];

  for (const row of [...trend, ...users]) {
    if (!groups.includes(String(row["grp"]))) {
      groups.push(String(row["grp"]));
    }
  }

  return groups.map((group: string): JSONObject => {
    const slices: Array<JSONObject> = trend.filter((row: JSONObject) => {
      return String(row["grp"]) === group;
    });
    const counted: JSONObject | undefined = users.find((row: JSONObject) => {
      return String(row["grp"]) === group;
    });

    // Arrays of arrays, which JSONObject does not type.
    return {
      ...(counted || { users: 0, hiddenUsers: 0, hiddenUserOccurrences: 0 }),
      grp: group,
      trend: [
        slices.map((row: JSONObject) => {
          return row["bucket"];
        }),
        slices.map((row: JSONObject) => {
          return row["cnt"];
        }),
      ],
    } as unknown as JSONObject;
  });
}

// How the ClickHouse client refuses a read naming a column the table lacks.
function missingColumnError(message: string): Error {
  const error: Error & { code?: string; type?: string } = new Error(message);
  error.code = "47";
  error.type = "UNKNOWN_IDENTIFIER";
  return error;
}

// As each analyzer words a missing userId column (ClickHouse 26.7).
const USER_ID_MISSING: Array<[string, string]> = [
  [
    "the analyzer",
    "Unknown expression or function identifier `userId` in scope SELECT transform(fingerprint, ['fp-1'], ['e1'], '') AS grp, sumMap([intDiv(toInt64(toUnixTimestamp(time)) - 1, 3600)], [toUInt64(1)]) AS trend, uniqIf(userId, userId != '') AS users FROM ExceptionItemV3 GROUP BY grp. Maybe you meant: ['users']. ",
  ],
  [
    "the older analyzer",
    "Missing columns: 'userId' while processing: 'SELECT transform(fingerprint, ['fp-1'], ['e1'], '') AS grp, uniqIf(userId, userId != '') AS users FROM ExceptionItemV3 GROUP BY grp', required columns: 'fingerprint' 'userId', maybe you meant: 'fingerprint'. ",
  ],
];

function paramValues(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

// The value of the parameter a clause of the statement names.
function paramOf(statement: Statement, clause: RegExp): unknown {
  const match: RegExpMatchArray | null = statement.query.match(clause);
  expect(match).not.toBeNull();
  return (statement.query_params as Record<string, unknown>)[match![1]!];
}

// The fingerprints a read is narrowed to.
function fingerprintParam(statement: Statement): Array<unknown> {
  return paramOf(
    statement,
    /fingerprint IN \(\{(p\d+):Array\(String\)\}\)/,
  ) as Array<unknown>;
}

// The fingerprints, and the exception each counts for, as transform() reads them.
function groupParams(statement: Statement): {
  fingerprints: Array<unknown>;
  groups: Array<unknown>;
} {
  const match: RegExpMatchArray | null = statement.query.match(
    /transform\(fingerprint, \{(p\d+):Array\(String\)\}, \{(p\d+):Array\(String\)\}, ''\) AS grp/,
  );
  expect(match).not.toBeNull();
  const params: Record<string, unknown> = statement.query_params as Record<
    string,
    unknown
  >;
  return {
    fingerprints: params[match![1]!] as Array<unknown>,
    groups: params[match![2]!] as Array<unknown>,
  };
}

function member(
  id: string,
  fingerprint: string,
  survivorId: string,
): TelemetryException {
  const row: TelemetryException = exception(id, fingerprint);
  row.mergedIntoTelemetryExceptionId = new ObjectID(survivorId);
  return row;
}

beforeEach(() => {
  findCalls = [];
  statements = [];
  serviceFilterCalls = [];
  readable = [exception(E1, "fp-1"), exception(E2, "fp-2", OTHER_SERVICE_ID)];
  members = [];
  trendRows = [];
  userRows = [];
  statsError = undefined;
  trendError = undefined;

  jest.spyOn(TelemetryExceptionService, "findBy").mockImplementation((async (
    args: FindCall,
  ) => {
    findCalls.push(args);
    return "mergedIntoTelemetryExceptionId" in args.query ? members : readable;
  }) as never);

  jest
    .spyOn(TelemetryReadAccess, "getServiceFilter")
    .mockImplementation((async (args: Record<string, unknown>) => {
      serviceFilterCalls.push(args);
      return { serviceIds: [SERVICE_ID, OTHER_SERVICE_ID] };
    }) as never);

  jest
    .spyOn(ExceptionInstanceService, "executeQuery")
    .mockImplementation((async (statement: Statement) => {
      statements.push(statement);
      const isStats: boolean = isStatsRead(statement);
      const error: unknown = isStats ? statsError : trendError;

      if (error) {
        throw error;
      }

      return {
        json: async () => {
          return {
            data: isStats ? statsRowsOf(trendRows, userRows) : trendRows,
          };
        },
      };
    }) as never);

  jest.spyOn(logger, "warn").mockImplementation((() => {
    return undefined;
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function read(
  ids: Array<string> = [E1, E2],
  props: DatabaseCommonInteractionProps = CALLER,
): Promise<ExceptionListStats> {
  return ExceptionListStatsReader.read({
    telemetryExceptionIds: ids.map((id: string): ObjectID => {
      return new ObjectID(id);
    }),
    startTime: START,
    endTime: END,
    props,
  });
}

describe("what is read, and as whom", () => {
  test("the exceptions are read as the caller, in the caller's project, only their fingerprints and services", async () => {
    await read();

    // The exceptions, then the ones merged into them: both as the caller.
    expect(findCalls).toHaveLength(2);
    expect(findCalls[0]!.props).toBe(CALLER);
    expect(findCalls[1]!.props).toBe(CALLER);
    expect(findCalls[1]!.query["projectId"]).toBe(PROJECT_ID);
    expect(findCalls[0]!.query["projectId"]).toBe(PROJECT_ID);
    expect(findCalls[0]!.select).toEqual({
      _id: true,
      fingerprint: true,
      primaryEntityId: true,
    });
    expect(findCalls[0]!.limit).toBe(2);
  });

  test("the occurrences are read within the caller's telemetry scope, narrowed to these exceptions' services", async () => {
    await read();

    expect(serviceFilterCalls).toHaveLength(1);
    expect(serviceFilterCalls[0]!["modelType"]).toBe(ExceptionInstance);
    expect(serviceFilterCalls[0]!["props"]).toBe(CALLER);
    expect(serviceFilterCalls[0]!["requested"]).toEqual([
      SERVICE_ID.toString(),
      OTHER_SERVICE_ID.toString(),
    ]);

    for (const statement of statements) {
      expect(queryText(statement)).toContain("AND primaryEntityId IN (");
    }
  });

  test("an exception the caller may not read is not answered for, and its fingerprint is never queried", async () => {
    readable = [exception(E1, "fp-1")];

    const stats: ExceptionListStats = await read([E1, E3]);

    expect(
      stats.items.map((item: { telemetryExceptionId: string }) => {
        return item.telemetryExceptionId;
      }),
    ).toEqual([E1]);

    for (const statement of statements) {
      expect(fingerprintParam(statement)).toEqual(["fp-1"]);
    }
  });

  test("none readable: nothing is asked of ClickHouse", async () => {
    readable = [];

    const stats: ExceptionListStats = await read();

    expect(stats.items).toEqual([]);
    expect(statements).toHaveLength(0);
    expect(serviceFilterCalls).toHaveLength(0);
  });

  test("no ids: nothing is read at all", async () => {
    const stats: ExceptionListStats = await read([]);

    expect(stats.items).toEqual([]);
    expect(findCalls).toHaveLength(0);
    expect(statements).toHaveLength(0);
  });

  test("no project: refused before anything is read", async () => {
    await expect(read([E1], { userId: ObjectID.generate() })).rejects.toThrow(
      BadDataException,
    );
    expect(findCalls).toHaveLength(0);
  });

  test("a range that ends before it starts is refused before anything is read", async () => {
    await expect(
      ExceptionListStatsReader.read({
        telemetryExceptionIds: [new ObjectID(E1)],
        startTime: END,
        endTime: START,
        props: CALLER,
      }),
    ).rejects.toThrow("The end time must be after the start time");
    expect(findCalls).toHaveLength(0);
  });
});

describe("the ClickHouse read", () => {
  const query: ExceptionListStatsQuery = {
    projectId: PROJECT_ID,
    fingerprints: ["fp-1", "fp-2"],
    groupIds: [E1, E2],
    startTime: START,
    endTime: END,
    bucketSizeInSeconds: 3600,
    serviceFilter: { serviceIds: [SERVICE_ID] },
  };

  test("one read answers both: per exception, its occurrences in each slice and its distinct users, slices counted from the range's start", () => {
    const statement: Statement =
      ExceptionListStatsReader.buildStatsStatement(query);
    const text: string = queryText(statement);

    expect(text).toContain(
      "SELECT transform(fingerprint, {p0:Array(String)}, {p1:Array(String)}, '') AS grp, sumMap([intDiv(toInt64(toUnixTimestamp(time)) - {p2:Int64}, {p3:Int32})], [toUInt64(1)]) AS trend, uniqIf(userId, userId != '' AND NOT (",
    );
    // One row per exception, not per exception and slice.
    expect(text).toContain(" GROUP BY grp SETTINGS ");
    expect(text).not.toContain("GROUP BY grp, bucket");
    expect(paramValues(statement).slice(2, 4)).toEqual([
      Math.floor(START.getTime() / 1000),
      3600,
    ]);
    // Each fingerprint counts for its exception.
    expect(groupParams(statement)).toEqual({
      fingerprints: ["fp-1", "fp-2"],
      groups: [E1, E2],
    });
  });

  test("every occurrence counts in the trend; only those that name a user count users", () => {
    const text: string = queryText(
      ExceptionListStatsReader.buildStatsStatement(query),
    );

    // The read keeps every occurrence of the range...
    expect(text.slice(text.indexOf(" WHERE "))).not.toContain("userId");
    // ...the trend counts each once, and each users count asks for a user.
    expect(text).toContain("], [toUInt64(1)]) AS trend,");
    expect(text.match(/uniqIf\(userId, userId != '' AND /g)).toHaveLength(2);
    expect(text).toContain("countIf(userId != '' AND (");
  });

  /*
   * A user id a scrub rule hid is never a user (#10435): the ids no rule
   * touched are the users, a Hash rule's tokens are hidden users - one
   * each - and the occurrences whose id Redact or Mask left are counted as
   * occurrences, never as the one "[REDACTED]" user they all shared.
   */
  test("a user id a scrub rule hid is never counted as a user", () => {
    const statement: Statement =
      ExceptionListStatsReader.buildStatsStatement(query);

    expect(queryText(statement)).toContain(
      "uniqIf(userId, userId != '' AND NOT ((position(userId, {p4:String}) > 0 OR position(userId, {p5:String}) > 0) OR match(userId, {p6:String}))) AS users, uniqIf(userId, userId != '' AND (match(userId, {p7:String}) AND NOT (position(userId, {p8:String}) > 0 OR position(userId, {p9:String}) > 0))) AS hiddenUsers, countIf(userId != '' AND (position(userId, {p10:String}) > 0 OR position(userId, {p11:String}) > 0)) AS hiddenUserOccurrences FROM {p12:Identifier}",
    );
    expect(paramValues(statement).slice(4, 13)).toEqual([
      "[REDACTED]",
      "***",
      SCRUB_HASH_TOKEN_SQL_PATTERN,
      SCRUB_HASH_TOKEN_SQL_PATTERN,
      "[REDACTED]",
      "***",
      "[REDACTED]",
      "***",
      AnalyticsTableName.ExceptionInstance,
    ]);
  });

  test("the trend read alone counts occurrences per fingerprint and slice, and reads no user", () => {
    const statement: Statement =
      ExceptionListStatsReader.buildTrendStatement(query);
    const text: string = queryText(statement);

    expect(text).toContain(
      "SELECT transform(fingerprint, {p0:Array(String)}, {p1:Array(String)}, '') AS grp, intDiv(toInt64(toUnixTimestamp(time)) - {p2:Int64}, {p3:Int32}) AS bucket, count() AS cnt FROM {p4:Identifier}",
    );
    expect(text).toContain("GROUP BY grp, bucket");
    expect(text).not.toContain("userId");
    expect(paramValues(statement).slice(2, 5)).toEqual([
      Math.floor(START.getTime() / 1000),
      3600,
      AnalyticsTableName.ExceptionInstance,
    ]);
    expect(groupParams(statement)).toEqual({
      fingerprints: ["fp-1", "fp-2"],
      groups: [E1, E2],
    });
  });

  test.each([
    ["one", ExceptionListStatsReader.buildStatsStatement],
    ["trend", ExceptionListStatsReader.buildTrendStatement],
  ])(
    "the %s read keeps to the project, the range, the fingerprints, the retention and the scope, with a time limit",
    (_name: string, build: (query: ExceptionListStatsQuery) => Statement) => {
      const statement: Statement = build(query);
      const text: string = queryText(statement);

      expect(text).toMatch(/WHERE projectId = \{p\d+:String\}/);
      expect(text).toMatch(/AND time >= \{p\d+:DateTime\}/);
      expect(text).toMatch(/AND time <= \{p\d+:DateTime\}/);
      expect(text).toMatch(/AND fingerprint IN \(\{p\d+:Array\(String\)\}\)/);
      expect(text).toContain("AND retentionDate >= now()");
      expect(text).toContain("AND primaryEntityId IN (");
      expect(text).toContain("max_execution_time = 45");

      expect(paramValues(statement)).toContain(PROJECT_ID.toString());
      expect(fingerprintParam(statement)).toEqual(["fp-1", "fp-2"]);
    },
  );
});

describe("the answer", () => {
  test("each exception gets its distinct users and its occurrences in each of 24 bars", async () => {
    trendRows = [
      { grp: E1, bucket: 0, cnt: "3" },
      { grp: E1, bucket: 23, cnt: "5" },
      { grp: E2, bucket: 7, cnt: 2 },
    ];
    userRows = [
      { grp: E1, users: "4" },
      { grp: E2, users: 1 },
    ];

    const stats: ExceptionListStats = await read();

    expect(stats.bucketSizeInSeconds).toBe(3600);
    expect(stats.startTime).toBe(START.toISOString());
    expect(stats.endTime).toBe(END.toISOString());
    expect(stats.items).toHaveLength(2);

    const [first, second] = stats.items;
    expect(first!.telemetryExceptionId).toBe(E1);
    expect(first!.affectedUsers).toBe(4);
    expect(first!.trend).toHaveLength(EXCEPTION_TREND_BUCKET_COUNT);
    expect(first!.trend[0]).toBe(3);
    expect(first!.trend[23]).toBe(5);
    expect(second!.affectedUsers).toBe(1);
    expect(second!.trend[7]).toBe(2);
  });

  test("the range's last instant lands in the last bar, and a row before the range is dropped", async () => {
    trendRows = [
      { grp: E1, bucket: 24, cnt: 2 },
      { grp: E1, bucket: -1, cnt: 9 },
    ];

    const stats: ExceptionListStats = await read([E1]);

    expect(stats.items[0]!.trend[23]).toBe(2);
    expect(
      stats.items[0]!.trend.reduce((a: number, b: number) => {
        return a + b;
      }),
    ).toBe(2);
  });

  test("an exception with no occurrence in the range gets a flat trend and no users", async () => {
    const stats: ExceptionListStats = await read([E1]);

    expect(stats.items[0]!.trend).toEqual(new Array(24).fill(0));
    expect(stats.items[0]!.affectedUsers).toBe(0);
    expect(stats.items[0]!.hiddenUsers).toBe(0);
    expect(stats.items[0]!.hiddenUserOccurrences).toBe(0);
  });

  test("users a scrub rule hid are said apart: three redacted users are three events with a hidden user, not one user (#10435)", async () => {
    trendRows = [{ grp: E1, bucket: 0, cnt: 9 }];
    userRows = [
      {
        grp: E1,
        users: "2",
        hiddenUsers: "4",
        hiddenUserOccurrences: "3",
      },
      { grp: E2, users: 0, hiddenUsers: 0, hiddenUserOccurrences: 7 },
    ];

    const stats: ExceptionListStats = await read();

    expect(stats.items[0]).toEqual(
      expect.objectContaining({
        affectedUsers: 2,
        hiddenUsers: 4,
        hiddenUserOccurrences: 3,
      }),
    );
    expect(stats.items[1]).toEqual(
      expect.objectContaining({
        affectedUsers: 0,
        hiddenUsers: 0,
        hiddenUserOccurrences: 7,
      }),
    );
  });

  test("a row from before the hidden counts, or with nonsense in them, says nothing was hidden", async () => {
    userRows = [
      { grp: E1, users: 3 },
      { grp: E2, users: 1, hiddenUsers: "lots", hiddenUserOccurrences: -2 },
    ];

    const stats: ExceptionListStats = await read();

    expect(stats.items[0]!.hiddenUsers).toBe(0);
    expect(stats.items[0]!.hiddenUserOccurrences).toBe(0);
    expect(stats.items[1]!.hiddenUsers).toBe(0);
    expect(stats.items[1]!.hiddenUserOccurrences).toBe(0);
  });

  test("the trend and the users are one read (#12273)", async () => {
    trendRows = [
      { grp: E1, bucket: 0, cnt: 3 },
      { grp: E2, bucket: 4, cnt: 1 },
    ];
    userRows = [{ grp: E1, users: 2 }];

    const stats: ExceptionListStats = await read();

    expect(statements).toHaveLength(1);
    expect(isStatsRead(statements[0]!)).toBe(true);
    expect(stats.items[0]!.affectedUsers).toBe(2);
    expect(stats.items[0]!.trend[0]).toBe(3);
    // Occurrences, none naming a user: nobody, not unknown.
    expect(stats.items[1]!.affectedUsers).toBe(0);
    expect(stats.items[1]!.trend[4]).toBe(1);
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test.each(USER_ID_MISSING)(
    "a table that has no userId column yet (%s): the trend is read alone, and the users read as unknown",
    async (_analyzer: string, message: string) => {
      trendRows = [
        { grp: E1, bucket: 2, cnt: 1 },
        { grp: E1, bucket: 24, cnt: "2" },
      ];
      statsError = missingColumnError(message);

      const stats: ExceptionListStats = await read([E1]);

      // The one read, refused; then the trend alone, which names no user.
      expect(statements).toHaveLength(2);
      expect(isStatsRead(statements[0]!)).toBe(true);
      expect(isStatsRead(statements[1]!)).toBe(false);
      expect(queryText(statements[1]!)).toContain("GROUP BY grp, bucket");
      expect(queryText(statements[1]!)).not.toContain("userId");

      expect(stats.items[0]!.trend[2]).toBe(1);
      expect(stats.items[0]!.trend[23]).toBe(2);
      expect(stats.items[0]!.affectedUsers).toBeNull();
      expect(stats.items[0]!.hiddenUsers).toBe(0);
      expect(stats.items[0]!.hiddenUserOccurrences).toBe(0);
      expect(logger.warn).toHaveBeenCalledTimes(1);
    },
  );

  test("a table without the userId column whose trend read fails as well: that failure is the answer's", async () => {
    statsError = missingColumnError(USER_ID_MISSING[0]![1]);
    trendError = new Error("ClickHouse is down");

    await expect(read([E1])).rejects.toThrow("ClickHouse is down");
    expect(statements).toHaveLength(2);
  });

  test("a read stopped at its time limit fails the answer, and is not sent again", async () => {
    statsError = new QueryTimeoutException(
      "This query took longer than 45 seconds and was stopped before it finished.",
    );

    await expect(read([E1])).rejects.toBeInstanceOf(QueryTimeoutException);
    expect(statements).toHaveLength(1);
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("a refusal of another column fails the answer, and is not sent again", async () => {
    statsError = missingColumnError(
      "Missing columns: 'duplicateOf' while processing query",
    );

    await expect(read([E1])).rejects.toThrow("duplicateOf");
    expect(statements).toHaveLength(1);
  });

  test("a failing read fails the answer", async () => {
    (
      ExceptionInstanceService.executeQuery as unknown as jest.Mock
    ).mockImplementation(async () => {
      throw new Error("ClickHouse is down");
    });

    await expect(read([E1])).rejects.toThrow("ClickHouse is down");
  });

  test("in the order asked, each once", async () => {
    readable = [exception(E2, "fp-2"), exception(E1, "fp-1")];

    const stats: ExceptionListStats = await read([E1, E2, E1]);

    expect(
      stats.items.map((item: { telemetryExceptionId: string }) => {
        return item.telemetryExceptionId;
      }),
    ).toEqual([E1, E2]);
  });
});

describe("an exception others were merged into", () => {
  test("their fingerprints are read too, and count for it: users once across all of them", async () => {
    members = [member(E3, "fp-3", E1)];
    trendRows = [{ grp: E1, bucket: 1, cnt: 6 }];
    userRows = [{ grp: E1, users: 5 }];

    const stats: ExceptionListStats = await read([E1, E2]);

    // The members of exactly the exceptions read.
    expect(findCalls[1]!.query["mergedIntoTelemetryExceptionId"]).toBeDefined();
    expect(findCalls[1]!.select).toEqual({
      fingerprint: true,
      mergedIntoTelemetryExceptionId: true,
    });

    for (const statement of statements) {
      expect(fingerprintParam(statement)).toEqual(["fp-1", "fp-2", "fp-3"]);
      expect(groupParams(statement)).toEqual({
        fingerprints: ["fp-1", "fp-2", "fp-3"],
        groups: [E1, E2, E1],
      });
    }

    expect(stats.items[0]!.affectedUsers).toBe(5);
    expect(stats.items[0]!.trend[1]).toBe(6);
    // A merged exception gets no row of its own: it is part of E1.
    expect(
      stats.items.map((item: { telemetryExceptionId: string }) => {
        return item.telemetryExceptionId;
      }),
    ).toEqual([E1, E2]);
  });

  test("a member of an exception that was not read is ignored", async () => {
    members = [member(E3, "fp-3", "30000000-0000-4000-8000-0000000000ff")];

    await read([E1]);

    for (const statement of statements) {
      expect(fingerprintParam(statement)).toEqual(["fp-1", "fp-2"]);
    }
  });
});

describe("the trend the one read's rows hold", () => {
  // sumMap's answer as JSON: arrays of arrays, which JSONObject does not type.
  function rows(...values: Array<Record<string, unknown>>): Array<JSONObject> {
    return values as unknown as Array<JSONObject>;
  }

  test("each row's slices and their occurrences, in order, as numbers or quoted", () => {
    expect(
      ExceptionListStatsReader.toStatsTrendRows(
        rows(
          {
            grp: E1.toUpperCase(),
            trend: [
              [0, "5", 24],
              ["3", 1, 2],
            ],
          },
          { grp: E2, trend: [[-1], [9]] },
        ),
      ),
    ).toEqual([
      { groupId: E1, bucket: 0, count: 3 },
      { groupId: E1, bucket: 5, count: 1 },
      // Clamped into the last bar, or dropped before the first, by read().
      { groupId: E1, bucket: 24, count: 2 },
      { groupId: E2, bucket: -1, count: 9 },
    ]);
  });

  test("a row holding anything else holds no trend", () => {
    expect(
      ExceptionListStatsReader.toStatsTrendRows(
        rows(
          { grp: E1 },
          { grp: E1, trend: null },
          { grp: E1, trend: "[[0],[1]]" },
          { grp: E1, trend: { "0": 1 } },
          { grp: E1, trend: [[0, 1]] },
          { grp: E1, trend: [[0], "1"] },
        ),
      ),
    ).toEqual([]);
  });

  test("a slice without a count, no occurrences and nonsense are left out", () => {
    expect(
      ExceptionListStatsReader.toStatsTrendRows(
        rows({
          grp: E1,
          trend: [
            [0, 1, 2, "x"],
            [4, 0, "lots", 1, 7],
          ],
        }),
      ),
    ).toEqual([{ groupId: E1, bucket: 0, count: 4 }]);
  });
});

describe("a table that has no userId column yet", () => {
  test.each(USER_ID_MISSING)(
    "is told by ClickHouse's refusal (%s)",
    (_analyzer: string, message: string) => {
      expect(
        ExceptionListStatsReader.isUserIdColumnMissing(
          missingColumnError(message),
        ),
      ).toBe(true);
    },
  );

  test("is told by the refusal's code or kind, or the kind its message ends with", () => {
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing({
        code: "16",
        message: "There is no column 'userId' in table",
      }),
    ).toBe(true);
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing({
        code: "10",
        message: "Not found column userId in block",
      }),
    ).toBe(true);
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing({
        type: "NOT_FOUND_COLUMN_IN_BLOCK",
        message: "Not found column userId in block",
      }),
    ).toBe(true);
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing(
        new Error(
          "Code: 47. DB::Exception: Missing columns: 'userId' while processing query (UNKNOWN_IDENTIFIER) (version 26.7.13.12 (official build))",
        ),
      ),
    ).toBe(true);
  });

  test("is not told by anything else", () => {
    // A stop at the time limit, ClickHouse's or the API's.
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing({
        code: "159",
        type: "TIMEOUT_EXCEEDED",
        message: "Timeout exceeded: elapsed 45.2 seconds reading userId",
      }),
    ).toBe(false);
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing(
        new QueryTimeoutException("took longer than 45 seconds"),
      ),
    ).toBe(false);
    // A refusal of another column; a failure that only mentions userId.
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing(
        missingColumnError("Missing columns: 'duplicateOf'"),
      ),
    ).toBe(false);
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing(
        new Error("socket hang up while counting userId"),
      ),
    ).toBe(false);
    // Nothing an error is.
    expect(ExceptionListStatsReader.isUserIdColumnMissing(undefined)).toBe(
      false,
    );
    expect(ExceptionListStatsReader.isUserIdColumnMissing(null)).toBe(false);
    expect(
      ExceptionListStatsReader.isUserIdColumnMissing(
        "Missing columns: 'userId' (UNKNOWN_IDENTIFIER)",
      ),
    ).toBe(false);
  });
});

describe("the ids a request may carry", () => {
  test("ids are read once each", () => {
    expect(
      ExceptionListStatsReader.readIds([E1, E1.toUpperCase(), E2]).map(
        (id: ObjectID): string => {
          return id.toString();
        },
      ),
    ).toEqual([E1, E2]);
  });

  test("a malformed id, a list that is not one, or too many are refused", () => {
    expect(() => {
      return ExceptionListStatsReader.readIds(["not-an-id"]);
    }).toThrow(BadDataException);
    expect(() => {
      return ExceptionListStatsReader.readIds([7]);
    }).toThrow(BadDataException);
    expect(() => {
      return ExceptionListStatsReader.readIds(E1);
    }).toThrow(BadDataException);
    expect(() => {
      return ExceptionListStatsReader.readIds(
        new Array(MAX_EXCEPTION_LIST_STATS_IDS + 1).fill(E1),
      );
    }).toThrow(BadDataException);
  });
});
