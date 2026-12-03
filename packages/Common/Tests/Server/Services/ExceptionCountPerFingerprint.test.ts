import ExceptionInstanceService, {
  ExceptionFingerprintCount,
  FINGERPRINT_COUNT_TIME_LIMIT_IN_SECONDS,
} from "../../../Server/Services/ExceptionInstanceService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import Includes from "../../../Types/BaseDatabase/Includes";
import IncludesNone from "../../../Types/BaseDatabase/IncludesNone";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { echoStatement } from "../../Helpers/StatementEcho";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * ExceptionInstanceService.countPerFingerprint: the exceptions an Exceptions
 * monitor's incident or alert names (#12517) are the fingerprints the
 * occurrences it counted carry, the most first. Pinned here without a
 * database: the statement - one project's rows the monitor's own query
 * matches, grouped, ordered, limited, in good time - and how its answer is
 * read back. ExceptionRepeatsCountedOnce pins that it counts originals only;
 * App's MonitorExceptionTemplateExceptionsClickhouse runs it on a real
 * ClickHouse.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12517000-1111-4111-8111-111111111111",
);
const START: Date = new Date("2026-12-03T09:55:00.000Z");
const END: Date = new Date("2026-12-03T10:00:00.000Z");

function echo(statement: Statement): string {
  return echoStatement(statement).replace(/\s+/g, " ").trim();
}

function statementFor(
  query: Record<string, unknown>,
  limit: number = 25,
): string {
  return echo(
    ExceptionInstanceService.toCountPerFingerprintStatement({
      query: {
        projectId: PROJECT_ID,
        time: new InBetween(START, END),
        ...query,
      },
      limit,
    }),
  );
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the statement countPerFingerprint runs", () => {
  test("each fingerprint of one project's window, how often, its newest environment and time: the most first, at most the limit, in good time", () => {
    const statement: string = statementFor({});

    expect(statement).toMatch(
      /^SELECT fingerprint, count\(\) AS occurrenceCount, argMax\(environment, time\) AS latestEnvironment, toString\(max\(time\)\) AS latestTime FROM \S+\.ExceptionItemV3 WHERE TRUE /,
    );
    expect(statement).toContain(PROJECT_ID.toString());
    expect(statement).toContain("2026-12-03 09:55:00");
    expect(statement).toContain("2026-12-03 10:00:00");
    expect(statement).toContain(
      " GROUP BY fingerprint ORDER BY occurrenceCount DESC, fingerprint ASC LIMIT ",
    );
    expect(statement).toMatch(/ LIMIT _CAST\(25, 'Int32'\)| LIMIT 25\b/);
    expect(statement).toContain(
      `max_execution_time = ${FINGERPRINT_COUNT_TIME_LIMIT_IN_SECONDS}`,
    );
    expect(statement).toContain("timeout_overflow_mode = 'throw'");
    expect(FINGERPRINT_COUNT_TIME_LIMIT_IN_SECONDS).toBe(15);
  });

  test("the conditions come before the grouping, and every value is a parameter", () => {
    const statement: Statement =
      ExceptionInstanceService.toCountPerFingerprintStatement({
        query: {
          projectId: PROJECT_ID,
          time: new InBetween(START, END),
          fingerprint: new Includes(["fp-1", "it's-2"]),
        },
        limit: 25,
      });
    const echoed: string = echo(statement);

    expect(echoed.indexOf(PROJECT_ID.toString())).toBeLessThan(
      echoed.indexOf(" GROUP BY "),
    );
    expect(echoed.indexOf("fp-1")).toBeLessThan(echoed.indexOf(" GROUP BY "));
    // Written as parameters, never into the query's text.
    expect(statement.query).not.toContain(PROJECT_ID.toString());
    expect(statement.query).not.toContain("fp-1");
    expect(statement.query).not.toContain("it's-2");
  });

  test("the fingerprints a query keeps, or leaves out, are the query's", () => {
    const kept: string = statementFor({
      fingerprint: new Includes(["fp-1", "fp-2"]),
    });
    const leftOut: string = statementFor({
      fingerprint: new IncludesNone(["fp-resolved"]),
    });

    expect(kept).toMatch(/fingerprint"? IN /);
    expect(kept).toContain("fp-1");
    expect(kept).toContain("fp-2");
    expect(leftOut).toMatch(/fingerprint"? NOT IN /);
    expect(leftOut).toContain("fp-resolved");
  });

  test("an environment filter reads the column: no aggregate is named after one", () => {
    const statement: string = statementFor({ environment: "production" });
    const where: string = statement.slice(
      statement.indexOf(" WHERE "),
      statement.indexOf(" GROUP BY "),
    );

    expect(where).toMatch(/environment/);
    expect(where).toContain("production");
    expect(statement).not.toMatch(
      / AS (fingerprint|environment|time|count|projectId)\b/,
    );
  });

  test("the limit is a whole number, at least one", () => {
    expect(statementFor({}, 0)).toMatch(/ LIMIT (_CAST\()?1\b/);
    expect(statementFor({}, 2.9)).toMatch(/ LIMIT (_CAST\()?2\b/);
    expect(statementFor({}, -4)).toMatch(/ LIMIT (_CAST\()?1\b/);
  });
});

describe("how countPerFingerprint reads the answer", () => {
  function answering(rows: Array<JSONObject>): Array<Statement> {
    const captured: Array<Statement> = [];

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

  test("each row as a count, a UInt64 sent as text a number; a row without a fingerprint or a count is skipped", async () => {
    const captured: Array<Statement> = answering([
      {
        fingerprint: "fp-1",
        occurrenceCount: "17",
        latestEnvironment: "production",
        latestTime: "2026-12-03 09:59:00.000000000",
      },
      {
        fingerprint: "fp-2",
        occurrenceCount: 3,
        latestEnvironment: null,
        latestTime: null,
      },
      { fingerprint: "", occurrenceCount: "2" },
      { occurrenceCount: "2" },
      { fingerprint: "fp-3", occurrenceCount: "many" },
    ]);

    const counts: Array<ExceptionFingerprintCount> =
      await ExceptionInstanceService.countPerFingerprint({
        query: { projectId: PROJECT_ID, time: new InBetween(START, END) },
        limit: 25,
        props: { isRoot: true },
      });

    expect(counts).toEqual([
      {
        fingerprint: "fp-1",
        count: 17,
        latestEnvironment: "production",
        latestTime: "2026-12-03 09:59:00.000000000",
      },
      {
        fingerprint: "fp-2",
        count: 3,
        latestEnvironment: "",
        latestTime: "",
      },
    ]);
    expect(captured).toHaveLength(1);
  });

  test("an answer of no rows is no counts", async () => {
    answering([]);

    expect(
      await ExceptionInstanceService.countPerFingerprint({
        query: { projectId: PROJECT_ID, time: new InBetween(START, END) },
        limit: 25,
        props: { isRoot: true },
      }),
    ).toEqual([]);
  });

  test("the caller's query is left as it was", async () => {
    answering([]);

    const query: Record<string, unknown> = {
      projectId: PROJECT_ID,
      time: new InBetween(START, END),
    };

    await ExceptionInstanceService.countPerFingerprint({
      query,
      limit: 25,
      props: { isRoot: true },
    });

    expect(Object.keys(query)).toEqual(["projectId", "time"]);
  });
});
