import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import LogService, {
  LogService as LogServiceClass,
  SECURITY_LOG_SCAN_MAX_BODY_LENGTH,
} from "../../../Server/Services/LogService";
import SecurityEventService, {
  SecurityEventArrivalKey,
  compareSecurityEventArrivalKeys,
  readSecurityEventArrivalKey,
} from "../../../Server/Services/SecurityEventService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  findAliasShadows,
  findAliasesSpellingColumns,
} from "../../Helpers/ClickhouseAliasScan";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  SECURITY_LOG_PREFILTER,
  SecurityLogPrefilterGroup,
} from "../../../Utils/SecurityEvent/LogParsers/SecurityLogParser";
import { SECURITY_EVENT_RECORD_COLUMNS } from "../../../Utils/SecurityEvent/Destinations/SecurityEventRecord";
import { getJestSpyOn } from "../../Spy";
import { readStatementValues } from "../../Helpers/StatementEcho";

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const AFTER: Date = new Date("2026-10-19T10:00:00.000Z");
const UNTIL: Date = new Date("2026-10-19T10:05:00.000Z");
const HAPPENED_AFTER: Date = new Date("2026-10-18T10:00:00.000Z");

function stubExecuteQuery(
  service: typeof SecurityEventService | typeof LogService,
  rows: Array<JSONObject>,
): Spy {
  getJestSpyOn(service.database, "getDatasourceOptions").mockReturnValue({
    database: "oneuptime",
  } as never);

  const result: Results = {
    json: (): Promise<unknown> => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;

  return getJestSpyOn(service, "executeQuery").mockResolvedValue(
    result as never,
  );
}

// What each parameter asks for, hex encoded text decoded (Statement).
function boundValues(statement: Statement): Array<unknown> {
  return readStatementValues(statement);
}

afterEach(() => {
  jest.restoreAllMocks();
});

// No alias of the statement spells a name its SELECT reads (issue #5157).
function expectNoAliasSpellingAColumn(query: string): void {
  expect(findAliasesSpellingColumns(query)).toEqual([]);
  expect(findAliasShadows(query)).toEqual([]);
}

// An event's place: the second it arrived, and its id.
const LAST_SENT: SecurityEventArrivalKey = {
  createdAt: new Date("2026-10-19T10:02:07.000Z"),
  id: "0192f1a0-0000-7000-8000-0000000000a7",
};
const PAGE_END: SecurityEventArrivalKey = {
  createdAt: new Date("2026-10-19T10:02:41.000Z"),
  id: "0192f1a0-0000-7000-8000-0000000000f1",
};

/*
 * What a SIEM destination reads: one project's events by when they
 * arrived, in a fixed order, a page at a time - and every value bound as a
 * parameter, never written into the SQL.
 */
describe("SecurityEventService.findArrivedEvents", () => {
  test("reads one project's events that arrived in the window, oldest first", async () => {
    const spy: Spy = stubExecuteQuery(SecurityEventService, [
      { _id: "a", eventUid: "x" },
    ]);

    const rows: Array<JSONObject> =
      await SecurityEventService.findArrivedEvents({
        projectId: PROJECT_ID,
        arrivedAfter: AFTER,
        arrivedUntil: UNTIL,
        happenedAfter: HAPPENED_AFTER,
        findingsOnly: false,
        excludeProductNames: [],
        limit: 1000,
      });

    expect(rows).toEqual([{ _id: "a", eventUid: "x" }]);

    const statement: Statement = spy.mock.calls[0]![0] as Statement;
    const query: string = statement.query;

    expect(query).toContain(
      `SELECT ${SECURITY_EVENT_RECORD_COLUMNS.join(", ")} FROM oneuptime.${SecurityEventService.model.tableName} WHERE projectId = {p0:String}`,
    );
    expect(query).toContain("AND time >= {p1:DateTime64(9)}");
    expect(query).toContain("AND createdAt > {p2:DateTime}");
    expect(query).toContain("AND createdAt <= {p3:DateTime}");
    expect(query).toContain("ORDER BY createdAt ASC, _id ASC LIMIT {p4:Int32}");
    expect(query).not.toContain("categoryUid =");
    expect(query).not.toContain("NOT has(");
    expect(query).not.toContain("_id >");
    expect(query).not.toContain("_id <=");
    expect(boundValues(statement).slice(0, 5)).toEqual([
      PROJECT_ID.toString(),
      "2026-10-18 10:00:00.000000000",
      "2026-10-19 10:00:00",
      "2026-10-19 10:05:00",
      1000,
    ]);
    expectNoAliasSpellingAColumn(query);
  });

  test("a page starts after the event the last one ended at: a later second, or a later id in its second - never an offset (#12243)", async () => {
    const spy: Spy = stubExecuteQuery(SecurityEventService, []);

    await SecurityEventService.findArrivedEvents({
      projectId: PROJECT_ID,
      arrivedAfter: AFTER,
      arrivedUntil: UNTIL,
      happenedAfter: HAPPENED_AFTER,
      findingsOnly: false,
      excludeProductNames: [],
      after: LAST_SENT,
      limit: 1000,
    });

    const statement: Statement = spy.mock.calls[0]![0] as Statement;

    // The bound on the second alone is one the index on createdAt reads.
    expect(statement.query).toContain(
      "AND createdAt <= {p3:DateTime} AND createdAt >= {p4:DateTime} AND (createdAt > {p5:DateTime} OR _id > {p6:String}) ORDER BY createdAt ASC, _id ASC LIMIT {p7:Int32}",
    );
    expect(statement.query).not.toContain("OFFSET");
    expect(boundValues(statement).slice(4, 8)).toEqual([
      "2026-10-19 10:02:07",
      "2026-10-19 10:02:07",
      LAST_SENT.id,
      1000,
    ]);
    expectNoAliasSpellingAColumn(statement.query);
  });

  test("a page whose end is known stops at that event: an earlier second, or its id or an earlier one in its second", async () => {
    const spy: Spy = stubExecuteQuery(SecurityEventService, []);

    await SecurityEventService.findArrivedEvents({
      projectId: PROJECT_ID,
      arrivedAfter: AFTER,
      arrivedUntil: UNTIL,
      happenedAfter: HAPPENED_AFTER,
      findingsOnly: true,
      excludeProductNames: ["Google SecOps"],
      after: LAST_SENT,
      until: PAGE_END,
      limit: 1000,
    });

    const statement: Statement = spy.mock.calls[0]![0] as Statement;

    expect(statement.query).toContain(
      "AND createdAt >= {p6:DateTime} AND (createdAt > {p7:DateTime} OR _id > {p8:String}) AND createdAt <= {p9:DateTime} AND (createdAt < {p10:DateTime} OR _id <= {p11:String}) ORDER BY createdAt ASC, _id ASC LIMIT {p12:Int32}",
    );
    expect(statement.query).not.toContain("OFFSET");
    expect(boundValues(statement).slice(9, 13)).toEqual([
      "2026-10-19 10:02:41",
      "2026-10-19 10:02:41",
      PAGE_END.id,
      1000,
    ]);
    // The scope still applies to every page.
    expect(statement.query).toContain("AND categoryUid = {p4:Int32}");
    expect(statement.query).toContain(
      "AND NOT has({p5:Array(String)}, productName)",
    );
    expectNoAliasSpellingAColumn(statement.query);
  });

  test("detections only, and without the products named", async () => {
    const spy: Spy = stubExecuteQuery(SecurityEventService, []);

    await SecurityEventService.findArrivedEvents({
      projectId: PROJECT_ID,
      arrivedAfter: AFTER,
      arrivedUntil: UNTIL,
      happenedAfter: HAPPENED_AFTER,
      findingsOnly: true,
      excludeProductNames: ["Google SecOps", "OneUptime setup test"],
      limit: 10,
    });

    const statement: Statement = spy.mock.calls[0]![0] as Statement;

    expect(statement.query).toContain("AND categoryUid = {p4:Int32}");
    expect(statement.query).toContain(
      "AND NOT has({p5:Array(String)}, productName)",
    );
    expect(boundValues(statement)).toContainEqual([
      "Google SecOps",
      "OneUptime setup test",
    ]);
    expect(boundValues(statement)).toContain(2);
    expect(statement.query).not.toContain("Google SecOps");
  });

  test("a limit out of range is made whole and safe", async () => {
    const spy: Spy = stubExecuteQuery(SecurityEventService, []);

    await SecurityEventService.findArrivedEvents({
      projectId: PROJECT_ID,
      arrivedAfter: AFTER,
      arrivedUntil: UNTIL,
      happenedAfter: HAPPENED_AFTER,
      findingsOnly: false,
      excludeProductNames: [],
      limit: 0.5,
    });

    const values: Array<unknown> = boundValues(
      spy.mock.calls[0]![0] as Statement,
    );

    expect(values.slice(4)).toEqual([1]);
  });
});

/*
 * Where each page of a long window ends (#12243): read once, from the
 * narrow columns alone, so each page then reads its own seconds.
 */
describe("SecurityEventService.findArrivedPageEnds", () => {
  test("numbers the window's events from the place given, in the order the pages read them, and returns every pageSize-th", async () => {
    const spy: Spy = stubExecuteQuery(SecurityEventService, [
      { createdAt: "2026-10-19 10:02:41", _id: PAGE_END.id },
      { createdAt: "2026-10-19 10:03:15", _id: "0192f1a0-0000-7000-8000-b" },
    ]);

    const ends: Array<SecurityEventArrivalKey> =
      await SecurityEventService.findArrivedPageEnds({
        projectId: PROJECT_ID,
        arrivedAfter: AFTER,
        arrivedUntil: UNTIL,
        happenedAfter: HAPPENED_AFTER,
        findingsOnly: true,
        excludeProductNames: ["Google SecOps"],
        after: LAST_SENT,
        pageSize: 1000,
        limit: 49000,
      });

    expect(ends).toEqual([
      PAGE_END,
      {
        createdAt: new Date("2026-10-19T10:03:15.000Z"),
        id: "0192f1a0-0000-7000-8000-b",
      },
    ]);

    const statement: Statement = spy.mock.calls[0]![0] as Statement;
    const query: string = statement.query;

    expect(query).toContain(
      `SELECT createdAt, _id FROM (SELECT createdAt, _id, row_number() OVER (ORDER BY createdAt ASC, _id ASC) AS arrivalPosition FROM (SELECT createdAt, _id FROM oneuptime.${SecurityEventService.model.tableName} WHERE projectId = {p0:String} AND time >= {p1:DateTime64(9)} AND createdAt > {p2:DateTime} AND createdAt <= {p3:DateTime} AND categoryUid = {p4:Int32} AND NOT has({p5:Array(String)}, productName) AND createdAt >= {p6:DateTime} AND (createdAt > {p7:DateTime} OR _id > {p8:String}) ORDER BY createdAt ASC, _id ASC LIMIT {p9:Int32})) WHERE arrivalPosition % {p10:Int32} = 0 ORDER BY createdAt ASC, _id ASC`,
    );
    // Only the place of each event: none of what a page sends.
    expect(query).not.toContain("message");
    expect(query).not.toContain("attributes");
    expect(query).not.toContain("OFFSET");
    expect(boundValues(statement).slice(9, 11)).toEqual([49000, 1000]);
    expectNoAliasSpellingAColumn(query);
  });

  test("from the window's start when no place is given, and a row with no place is left out", async () => {
    const spy: Spy = stubExecuteQuery(SecurityEventService, [
      { createdAt: "2026-10-19 10:02:41", _id: "" },
      { createdAt: "", _id: "b" },
      { createdAt: "2026-10-19 10:04:00", _id: "c" },
    ]);

    const ends: Array<SecurityEventArrivalKey> =
      await SecurityEventService.findArrivedPageEnds({
        projectId: PROJECT_ID,
        arrivedAfter: AFTER,
        arrivedUntil: UNTIL,
        happenedAfter: HAPPENED_AFTER,
        findingsOnly: false,
        excludeProductNames: [],
        pageSize: 0,
        limit: -1,
      });

    expect(ends).toEqual([
      { createdAt: new Date("2026-10-19T10:04:00.000Z"), id: "c" },
    ]);

    const statement: Statement = spy.mock.calls[0]![0] as Statement;

    expect(statement.query).not.toContain("_id >");
    expect(statement.query).toContain(
      "AND createdAt <= {p3:DateTime} ORDER BY createdAt ASC, _id ASC LIMIT {p4:Int32}",
    );
    // Made whole and safe: never a modulo of 0.
    expect(boundValues(statement).slice(4, 6)).toEqual([1, 1]);
  });
});

describe("the place of an event in arrival order (#12243)", () => {
  test("is its second, then its id in that second, as ClickHouse orders strings", () => {
    const at: Date = new Date("2026-10-19T10:02:07.000Z");
    const later: Date = new Date("2026-10-19T10:02:08.000Z");

    expect(
      compareSecurityEventArrivalKeys(
        { createdAt: at, id: "z" },
        { createdAt: later, id: "a" },
      ),
    ).toBeLessThan(0);
    expect(
      compareSecurityEventArrivalKeys(
        { createdAt: at, id: "evt-10" },
        { createdAt: at, id: "evt-9" },
      ),
    ).toBeLessThan(0);
    expect(
      compareSecurityEventArrivalKeys(
        { createdAt: at, id: "B" },
        { createdAt: at, id: "a" },
      ),
    ).toBeLessThan(0);
    expect(
      compareSecurityEventArrivalKeys(
        { createdAt: at, id: "a" },
        { createdAt: new Date(at.getTime()), id: "a" },
      ),
    ).toBe(0);
    // Bytes, not UTF-16 code units: ClickHouse compares a String's bytes.
    expect(
      compareSecurityEventArrivalKeys(
        { createdAt: at, id: "～" },
        { createdAt: at, id: "😀" },
      ),
    ).toBeLessThan(0);
  });

  test("is read from a row as ClickHouse returns it, and is null without both halves", () => {
    expect(
      readSecurityEventArrivalKey({
        createdAt: "2026-10-19 10:02:07",
        _id: "a",
      }),
    ).toEqual({ createdAt: new Date("2026-10-19T10:02:07.000Z"), id: "a" });
    expect(
      readSecurityEventArrivalKey({ createdAt: "2026-10-19 10:02:07" }),
    ).toBeNull();
    expect(readSecurityEventArrivalKey({ _id: "a" })).toBeNull();
    expect(
      readSecurityEventArrivalKey({ createdAt: "not a date", _id: "a" }),
    ).toBeNull();
  });
});

/*
 * What the scan of "Your logs" reads: one project's logs by when they
 * arrived, only the lines holding a security record's words, and only the
 * start of each body.
 */
describe("LogService.findSecurityLogCandidates", () => {
  test("reads one project's candidate lines that arrived in the window", async () => {
    const spy: Spy = stubExecuteQuery(LogService, [
      { _id: "l1", body: "Failed password for root from 203.0.113.7" },
    ]);

    const rows: Array<JSONObject> = await LogService.findSecurityLogCandidates({
      projectId: PROJECT_ID,
      arrivedAfter: AFTER,
      arrivedUntil: UNTIL,
      happenedAfter: HAPPENED_AFTER,
      limit: 1000,
      offset: 0,
    });

    expect(rows).toHaveLength(1);

    const statement: Statement = spy.mock.calls[0]![0] as Statement;
    const query: string = statement.query;

    expect(query).toContain(
      `SELECT _id, time, createdAt, primaryEntityId, primaryEntityType, traceId, spanId, sessionId, attributes, substring(body, 1, {p0:Int32}) AS body FROM oneuptime.${LogService.model.tableName} WHERE projectId = {p1:String}`,
    );
    expect(query).toContain("AND createdAt > {p3:DateTime}");
    expect(query).toContain("AND createdAt <= {p4:DateTime}");
    expect(query).toContain("multiSearchAnyCaseInsensitive(body,");
    expect(query).toContain("ORDER BY createdAt ASC, _id ASC LIMIT {");
    // A window's first page: from its start, nothing passed over.
    expect(query).not.toContain("OFFSET");
    expect(query).not.toContain("createdAt >=");
    expect(boundValues(statement)[0]).toBe(SECURITY_LOG_SCAN_MAX_BODY_LENGTH);
    expect(boundValues(statement)[1]).toBe(PROJECT_ID.toString());
    // Not one of the words is written into the SQL.
    expect(query).not.toContain("failed password");
    expect(query).not.toContain("audit.k8s.io");
  });

  /*
   * #12358: the next page of a window goes on from the line the page
   * before ended at - the second it arrived in and its id - never from an
   * offset into the window, which made ClickHouse read and sort the
   * window up to it again. The bound from below is what the table's index
   * of arrival seconds reads.
   */
  test("a page after the first goes on from the line after the page before's last, by its arrival second and id", async () => {
    const spy: Spy = stubExecuteQuery(LogService, []);
    const lastArrived: Date = new Date("2026-10-19T10:02:17.000Z");

    await LogService.findSecurityLogCandidates({
      projectId: PROJECT_ID,
      arrivedAfter: AFTER,
      arrivedUntil: UNTIL,
      happenedAfter: HAPPENED_AFTER,
      limit: 1000,
      after: {
        createdAt: lastArrived,
        keys: ["0192f1a0-0000-7000-8000-000000000999"],
      },
    });

    const statement: Statement = spy.mock.calls[0]![0] as Statement;
    const query: string = statement.query;

    expect(query).toMatch(
      /AND createdAt <= \{p4:DateTime\} AND createdAt >= \{p5:DateTime\} AND \(createdAt > \{p6:DateTime\} OR \(_id > \{p7:String\}\)\) AND /,
    );
    expect(boundValues(statement).slice(4, 8)).toEqual([
      "2026-10-19 10:05:00",
      "2026-10-19 10:02:17",
      "2026-10-19 10:02:17",
      "0192f1a0-0000-7000-8000-000000000999",
    ]);
    expect(query).toContain("ORDER BY createdAt ASC, _id ASC LIMIT {");
    expect(query).not.toContain("OFFSET");
    // Balanced, so the prefilter after it still ANDs as one condition.
    expect(query.split("(").length).toBe(query.split(")").length);
  });

  test("a window a scan from before #12358 stopped in, by a count of lines, passes over them once", async () => {
    const spy: Spy = stubExecuteQuery(LogService, []);

    await LogService.findSecurityLogCandidates({
      projectId: PROJECT_ID,
      arrivedAfter: AFTER,
      arrivedUntil: UNTIL,
      happenedAfter: HAPPENED_AFTER,
      limit: 1000,
      offset: 4000,
    });

    const statement: Statement = spy.mock.calls[0]![0] as Statement;

    expect(statement.query).toMatch(
      /ORDER BY createdAt ASC, _id ASC LIMIT \{p\d+:Int32\} OFFSET \{p\d+:Int32\}/,
    );
    expect(boundValues(statement)).toContain(4000);
    expect(statement.query).not.toContain("createdAt >=");
  });

  test("the prefilter binds every word of the shared prefilter, group by group", () => {
    const statement: Statement = LogServiceClass.buildSecurityLogPrefilter();
    const values: Array<unknown> = boundValues(statement);

    expect(values[0]).toEqual([...SECURITY_LOG_PREFILTER.anyOf]);

    for (const group of SECURITY_LOG_PREFILTER.groups) {
      expect(values).toContain(group.requires);
      expect(values).toContainEqual([...group.anyOf]);

      // A sensitive path's words (#10745), besides the required one.
      if (group.requiresAnyOf) {
        expect(values).toContainEqual([...group.requiresAnyOf]);
      }

      if (group.noneOf) {
        expect(values).toContainEqual([...group.noneOf]);
      }

      if (group.unlessAnyOf) {
        expect(values).toContainEqual([...group.unlessAnyOf]);
      }
    }

    const groupsWithExceptions: number = SECURITY_LOG_PREFILTER.groups.filter(
      (group: SecurityLogPrefilterGroup): boolean => {
        return Boolean(group.noneOf);
      },
    ).length;

    expect(
      statement.query.split("NOT multiSearchAnyCaseInsensitive").length - 1,
    ).toBe(groupsWithExceptions);
    expect(
      statement.query.split("positionCaseInsensitive(body,").length - 1,
    ).toBe(SECURITY_LOG_PREFILTER.groups.length);
    // Balanced, so it ANDs into the query as one condition.
    expect(statement.query.split("(").length).toBe(
      statement.query.split(")").length,
    );
  });
});
