import { JSONObject } from "../JSON";

/*
 * POSTGRESQL'S LOCK WAITS, ON EVERY EDITION (#12785).
 *
 * OneUptime Health counts the queries waiting on a lock another query holds
 * (PostgresBlockedQueries), and its fix sent the admin to the PostgreSQL
 * page, which on the Community Edition was only an upsell. The PostgreSQL
 * page shows, on every edition, each query that waits with the query that
 * blocks it: their process IDs, how long each has waited or held its
 * transaction, what it waits on, and the first characters of each, with the
 * statements that end the blocking one (GET /admin/health/postgres-lock-waits).
 *
 * A statement can hold the values of rows, so it is read only for a master
 * admin signed in to the Admin Dashboard, never with the master API key, and
 * never put in the support bundle. Secrets in it are masked.
 */

export interface PostgresLockWait {
  waitingPid: number;
  // Since the waiting query started.
  waitingSeconds: number | null;
  // What it waits on, as PostgreSQL says it: "Lock: transactionid".
  waitEvent: string | null;
  waitingQuery: string | null;
  blockingPid: number;
  // "active", "idle in transaction": one idle in its transaction holds the lock.
  blockingState: string | null;
  // Since the blocking query's transaction began.
  blockingSeconds: number | null;
  blockingQuery: string | null;
}

export interface PostgresLockWaitsAnswer {
  // False while PostgreSQL does not answer: nothing below was read.
  checked: boolean;
  // Longest waiting first: at most POSTGRES_LOCK_WAITS_LISTED.
  waits: Array<PostgresLockWait>;
}

export const POSTGRES_LOCK_WAITS_LISTED: number = 20;

// As much of each statement as the page shows.
export const POSTGRES_LOCK_WAIT_QUERY_LENGTH: number = 300;

export const UNCHECKED_POSTGRES_LOCK_WAITS: PostgresLockWaitsAnswer = {
  checked: false,
  waits: [],
};

/*
 * The statements that end a blocking query, for the admin to run with psql:
 * pg_cancel_backend cancels the query it runs, pg_terminate_backend ends its
 * connection, and with it a transaction left open.
 */
export const getCancelBackendStatement: (pid: number) => string = (
  pid: number,
): string => {
  return `SELECT pg_cancel_backend(${Math.floor(pid)});`;
};

export const getTerminateBackendStatement: (pid: number) => string = (
  pid: number,
): string => {
  return `SELECT pg_terminate_backend(${Math.floor(pid)});`;
};

const readString: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value : null;
};

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const count: number =
    typeof value === "number" ? value : Number(readString(value) ?? NaN);

  return Number.isFinite(count) && count >= 0 ? Math.floor(count) : null;
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

/*
 * The answer of GET /admin/health/postgres-lock-waits, read in a browser, or
 * null when it is not one. A row without both process IDs is left out.
 */
export const parsePostgresLockWaitsAnswer: (
  value: unknown,
) => PostgresLockWaitsAnswer | null = (
  value: unknown,
): PostgresLockWaitsAnswer | null => {
  if (!isObject(value) || typeof value["checked"] !== "boolean") {
    return null;
  }

  const waits: Array<PostgresLockWait> = [];
  const rows: Array<unknown> = Array.isArray(value["waits"])
    ? value["waits"]
    : [];

  for (const row of rows) {
    if (!isObject(row)) {
      continue;
    }

    const waitingPid: number | null = readCount(row["waitingPid"]);
    const blockingPid: number | null = readCount(row["blockingPid"]);

    if (!waitingPid || !blockingPid) {
      continue;
    }

    waits.push({
      waitingPid,
      waitingSeconds: readCount(row["waitingSeconds"]),
      waitEvent: readString(row["waitEvent"]),
      waitingQuery: readString(row["waitingQuery"]),
      blockingPid,
      blockingState: readString(row["blockingState"]),
      blockingSeconds: readCount(row["blockingSeconds"]),
      blockingQuery: readString(row["blockingQuery"]),
    });
  }

  return { checked: value["checked"], waits };
};
