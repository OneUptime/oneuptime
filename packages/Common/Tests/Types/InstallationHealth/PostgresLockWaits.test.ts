import { describe, expect, test } from "@jest/globals";
import {
  getCancelBackendStatement,
  getTerminateBackendStatement,
  parsePostgresLockWaitsAnswer,
  PostgresLockWaitsAnswer,
  UNCHECKED_POSTGRES_LOCK_WAITS,
} from "../../../Types/InstallationHealth/PostgresLockWaits";

/*
 * The PostgreSQL page's "Lock waits" card (#12785): the statements that
 * end the query holding a lock, and the answer the browser reads.
 */

describe("the statements that end the query holding a lock", () => {
  test("cancel its query first, and end its connection, with its transaction, second", () => {
    expect(getCancelBackendStatement(3990)).toBe(
      "SELECT pg_cancel_backend(3990);",
    );
    expect(getTerminateBackendStatement(3990)).toBe(
      "SELECT pg_terminate_backend(3990);",
    );
  });

  test("name a process by its whole number only, so the statement stays one statement", () => {
    expect(getCancelBackendStatement(3990.7)).toBe(
      "SELECT pg_cancel_backend(3990);",
    );
  });
});

describe("the answer the browser reads", () => {
  test("keeps each wait with the query that holds its lock", () => {
    const answer: PostgresLockWaitsAnswer | null = parsePostgresLockWaitsAnswer(
      {
        checked: true,
        waits: [
          {
            waitingPid: 4211,
            waitingSeconds: 95,
            waitEvent: "Lock: transactionid",
            waitingQuery: 'UPDATE "Monitor" SET "name" = $1',
            blockingPid: 3990,
            blockingState: "idle in transaction",
            blockingSeconds: "1830",
            blockingQuery: 'SELECT * FROM "Monitor" FOR UPDATE',
          },
          {
            waitingPid: 4300,
            waitingSeconds: null,
            waitEvent: "",
            waitingQuery: null,
            blockingPid: 3990,
            blockingState: null,
            blockingSeconds: -1,
            blockingQuery: null,
          },
        ],
      },
    );

    expect(answer).toEqual({
      checked: true,
      waits: [
        {
          waitingPid: 4211,
          waitingSeconds: 95,
          waitEvent: "Lock: transactionid",
          waitingQuery: 'UPDATE "Monitor" SET "name" = $1',
          blockingPid: 3990,
          blockingState: "idle in transaction",
          blockingSeconds: 1830,
          blockingQuery: 'SELECT * FROM "Monitor" FOR UPDATE',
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
      ],
    });
  });

  test("leaves out a wait without both processes, and reads a missing list as none", () => {
    expect(
      parsePostgresLockWaitsAnswer({
        checked: true,
        waits: [
          { waitingPid: 4211 },
          { blockingPid: 3990 },
          { waitingPid: 0, blockingPid: 3990 },
          "not a wait",
        ],
      }),
    ).toEqual({ checked: true, waits: [] });
    expect(parsePostgresLockWaitsAnswer({ checked: false })).toEqual(
      UNCHECKED_POSTGRES_LOCK_WAITS,
    );
  });

  test("is no answer without its checked flag: a proxy's page, say", () => {
    expect(parsePostgresLockWaitsAnswer("<html>Bad gateway</html>")).toBe(null);
    expect(parsePostgresLockWaitsAnswer({ waits: [] })).toBe(null);
    expect(parsePostgresLockWaitsAnswer(null)).toBe(null);
  });
});
