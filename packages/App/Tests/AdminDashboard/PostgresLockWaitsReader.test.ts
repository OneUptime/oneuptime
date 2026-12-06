import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { getPostgresLockWaits } from "../../API/AdminHealthPostgresLockWaits";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import logger from "Common/Server/Utils/Logger";
import {
  POSTGRES_LOCK_WAIT_QUERY_LENGTH,
  POSTGRES_LOCK_WAITS_LISTED,
  PostgresLockWaitsAnswer,
  UNCHECKED_POSTGRES_LOCK_WAITS,
} from "Common/Types/InstallationHealth/PostgresLockWaits";
import { JSONObject } from "Common/Types/JSON";
import { SpyInstance } from "jest-mock";

/*
 * What the PostgreSQL page's "Lock waits" card reads (#12785): each query
 * waiting on a lock, joined to the query that holds it, the longest
 * waiting first, with the first characters of each statement and secrets
 * in them masked. PostgreSQL here is a stand-in that answers with the rows
 * given, and keeps the queries it was sent.
 */

function standIn(answer: Array<JSONObject> | Error): Array<string> {
  const queries: Array<string> = [];

  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
    query: async (sql: string): Promise<Array<JSONObject>> => {
      queries.push(sql);

      if (answer instanceof Error) {
        throw answer;
      }

      return answer;
    },
  } as unknown as ReturnType<typeof PostgresAppInstance.getDataSource>);

  return queries;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the queries waiting on PostgreSQL's locks", () => {
  test("lists each with the query that holds its lock, and masks the secrets in both", async () => {
    standIn([
      {
        waiting_pid: 4211,
        waiting_seconds: "95",
        wait_event_type: "Lock",
        wait_event: "transactionid",
        waiting_query: 'UPDATE "Monitor" SET "currentMonitorStatusId" = $1',
        blocking_pid: "3990",
        blocking_state: "idle in transaction",
        blocking_seconds: 1830,
        blocking_query:
          "ALTER USER oneuptime WITH PASSWORD 'hunter2'; SELECT * FROM \"Monitor\" FOR UPDATE",
      },
      {
        waiting_pid: 4300,
        waiting_seconds: null,
        wait_event_type: null,
        wait_event: null,
        waiting_query: "",
        blocking_pid: 3990,
        blocking_state: null,
        blocking_seconds: null,
        blocking_query: null,
      },
      // Without the process that holds the lock: no row of the card.
      {
        waiting_pid: 4400,
        waiting_seconds: 3,
        wait_event_type: "Lock",
        wait_event: "relation",
        waiting_query: "SELECT 1",
        blocking_pid: null,
        blocking_state: null,
        blocking_seconds: null,
        blocking_query: null,
      },
    ]);

    const answer: PostgresLockWaitsAnswer = await getPostgresLockWaits();

    expect(answer.checked).toBe(true);
    expect(answer.waits).toEqual([
      {
        waitingPid: 4211,
        waitingSeconds: 95,
        waitEvent: "Lock: transactionid",
        waitingQuery: 'UPDATE "Monitor" SET "currentMonitorStatusId" = $1',
        blockingPid: 3990,
        blockingState: "idle in transaction",
        blockingSeconds: 1830,
        blockingQuery: expect.stringContaining("***REDACTED***"),
      },
      {
        waitingPid: 4300,
        waitingSeconds: null,
        waitEvent: null,
        waitingQuery: null,
        blockingPid: 3990,
        blockingState: null,
        blockingSeconds: null,
        blockingQuery: null,
      },
    ]);
    expect(answer.waits[0]?.blockingQuery).not.toContain("hunter2");
  });

  test("asks for each waiting query's blockers, at most the first characters of each statement, and never its own connection", async () => {
    const queries: Array<string> = standIn([]);

    expect(await getPostgresLockWaits()).toEqual({ checked: true, waits: [] });
    expect(queries).toHaveLength(1);

    const sql: string = queries[0] as string;

    expect(sql).toContain("pg_blocking_pids(w.pid)");
    expect(sql).toContain("pg_backend_pid()");
    expect(sql).toContain(`LEFT(w.query, ${POSTGRES_LOCK_WAIT_QUERY_LENGTH})`);
    expect(sql).toContain(`LEFT(b.query, ${POSTGRES_LOCK_WAIT_QUERY_LENGTH})`);
    expect(sql).toContain(`LIMIT ${POSTGRES_LOCK_WAITS_LISTED}`);
    // Only the two statements, cut short: no other column of a row's values.
    expect(sql.match(/\.query\b/g)).toHaveLength(2);
  });

  test("says it could not check when PostgreSQL is not connected, or does not answer", async () => {
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(null);

    expect(await getPostgresLockWaits()).toEqual(UNCHECKED_POSTGRES_LOCK_WAITS);

    jest.restoreAllMocks();
    const logged: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    standIn(new Error("Connection terminated unexpectedly"));

    expect(await getPostgresLockWaits()).toEqual(UNCHECKED_POSTGRES_LOCK_WAITS);
    expect(logged).toHaveBeenCalled();
  });
});
