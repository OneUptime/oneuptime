import { jest } from "@jest/globals";
// The typeorm Common loads, whose DataSource the runners open for their locks.
import { DataSource, QueryRunner } from "Common/node_modules/typeorm";

/*
 * THE CONNECTION A MIGRATION RUNNER OPENS FOR ITS TURN, STOOD IN FOR.
 *
 * The data and startup migrations take their turn under a Postgres advisory
 * lock held on a connection of their own, opened with the options of the
 * app's connection (withPostgresAdvisoryLock, #13032). A suite that pins
 * what the runners do in their turn gives its stand-in for the app's
 * connection APP_CONNECTION_OPTIONS, and calls standInForLockConnection
 * before each test (jest.restoreAllMocks undoes it). The lock's connection
 * then opens and closes with no database behind it, and `query` answers
 * each of its queries: by default as Postgres answers while the lock is
 * free. MigrationRunnerConcurrency.test.ts pins the lock itself.
 */

// The options of the app's connection, which the lock's connection is opened with.
export const APP_CONNECTION_OPTIONS: Record<string, unknown> = {
  type: "postgres",
  host: "db",
  entities: [],
};

// What Postgres answers on the lock's connection while no one holds the lock.
export const answerAsFreeLock: (
  sql: string,
) => Promise<Array<unknown>> = async (sql: string): Promise<Array<unknown>> => {
  if (sql.includes("pg_try_advisory_lock")) {
    return [{ locked: true }];
  }

  if (sql.includes("pg_advisory_unlock")) {
    return [{ unlocked: true }];
  }

  // The session's settings.
  return [];
};

export function standInForLockConnection(
  query: (
    sql: string,
    params?: Array<unknown>,
  ) => Promise<unknown> = answerAsFreeLock,
): void {
  jest
    .spyOn(DataSource.prototype, "initialize")
    .mockImplementation(async function (this: DataSource) {
      Object.assign(this, { isInitialized: true });
      return this;
    });
  jest
    .spyOn(DataSource.prototype, "destroy")
    .mockImplementation(async function (this: DataSource) {
      Object.assign(this, { isInitialized: false });
    });
  jest
    .spyOn(DataSource.prototype, "createQueryRunner")
    .mockImplementation((): QueryRunner => {
      return {
        connect: async (): Promise<void> => {},
        release: async (): Promise<void> => {},
        query: query,
      } as unknown as QueryRunner;
    });
}
