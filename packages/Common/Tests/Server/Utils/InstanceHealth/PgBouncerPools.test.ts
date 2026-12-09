import {
  DatabaseName,
  DatabaseUsername,
} from "../../../../Server/EnvironmentConfig";
import PostgresAdminConnection, {
  PostgresAdminClient,
  PostgresAdminConnectionOptions,
  PostgresConnectionTarget,
  PostgresRow,
} from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import {
  PGBOUNCER_CONSOLE_DATABASE,
  PGBOUNCER_READ_APPLICATION_NAME,
  readPgBouncerPools,
  readPgBouncerPoolSize,
  readPgBouncerPoolsReading,
} from "../../../../Server/Utils/InstanceHealth/PgBouncerPools";
import logger from "../../../../Server/Utils/Logger";
import { PGBOUNCER_READ_INTERVAL_MS } from "../../../../Types/InstanceCapacity/PgBouncerPools";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * PgBouncer's pools as PgBouncer itself says (#12913): SHOW POOLS twice, a
 * second apart, and SHOW DATABASES, on its console.
 */

// A row of SHOW POOLS, as PgBouncer 1.26 answers it.
const pool: (data: {
  database?: string;
  user?: string;
  waiting?: number;
  maxwait?: number;
  maxwaitUs?: number;
  active?: number;
  idle?: number;
}) => PostgresRow = (data: {
  database?: string;
  user?: string;
  waiting?: number;
  maxwait?: number;
  maxwaitUs?: number;
  active?: number;
  idle?: number;
}): PostgresRow => {
  return {
    database: data.database ?? DatabaseName,
    user: data.user ?? DatabaseUsername,
    cl_active: 40,
    cl_waiting: data.waiting ?? 0,
    sv_active: data.active ?? 0,
    sv_idle: data.idle ?? 0,
    sv_used: 0,
    sv_tested: 0,
    sv_login: 0,
    maxwait: data.maxwait ?? 0,
    maxwait_us: data.maxwaitUs ?? 0,
    pool_mode: "transaction",
  };
};

// The console's own pool, which PgBouncer lists too.
const CONSOLE: PostgresRow = {
  ...pool({ database: PGBOUNCER_CONSOLE_DATABASE, user: "pgbouncer" }),
  cl_waiting: 9,
  maxwait: 60,
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a read of SHOW POOLS", () => {
  test("the clients waiting in every pool, the longest wait, and the connections OneUptime's pool holds", () => {
    expect(
      readPgBouncerPools([
        CONSOLE,
        pool({
          waiting: 4,
          maxwait: 2,
          maxwaitUs: 500000,
          active: 170,
          idle: 10,
        }),
        // Another database, as a backup's: its clients wait too.
        pool({ database: "postgres", waiting: 1, maxwait: 0, active: 1 }),
      ]),
    ).toEqual({
      clientsWaiting: 5,
      maxWaitMs: 2500,
      serverConnections: 180,
    });
  });

  test("before OneUptime's pool has a connection, it holds none it can say", () => {
    expect(readPgBouncerPools([CONSOLE])).toEqual({
      clientsWaiting: 0,
      maxWaitMs: 0,
      serverConnections: null,
    });
  });

  test("figures as text, or missing, are read as well as they can be", () => {
    expect(
      readPgBouncerPools([
        {
          database: DatabaseName,
          user: DatabaseUsername,
          cl_waiting: "3",
          maxwait: "1",
          sv_active: "12",
        },
      ]),
    ).toEqual({ clientsWaiting: 3, maxWaitMs: 1000, serverConnections: 12 });
  });
});

describe("the size of OneUptime's pool", () => {
  test("its pool size, capped by PgBouncer's max_db_connections", () => {
    expect(
      readPgBouncerPoolSize([
        { name: PGBOUNCER_CONSOLE_DATABASE, pool_size: 2, max_connections: 0 },
        { name: DatabaseName, pool_size: 400, max_connections: 450 },
      ]),
    ).toBe(400);
    expect(
      readPgBouncerPoolSize([
        { name: DatabaseName, pool_size: 400, max_connections: 200 },
      ]),
    ).toBe(200);
    // 0 is no cap.
    expect(
      readPgBouncerPoolSize([
        { name: DatabaseName, pool_size: 180, max_connections: 0 },
      ]),
    ).toBe(180);
  });

  test("a database PgBouncer does not list yet has no size to say", () => {
    expect(readPgBouncerPoolSize([])).toBeNull();
  });
});

describe("reading PgBouncer's pools", () => {
  const TARGET: PostgresConnectionTarget = {
    host: "pgbouncer",
    port: 6432,
    user: DatabaseUsername,
    password: "secret",
    database: PGBOUNCER_CONSOLE_DATABASE,
  };

  // The console, answering each statement in turn.
  const useConsole: (answers: Array<Array<PostgresRow>>) => {
    statements: Array<{ sql: string; params: Array<unknown> | undefined }>;
    opened: Array<{
      target: PostgresConnectionTarget;
      options: PostgresAdminConnectionOptions | undefined;
    }>;
  } = (
    answers: Array<Array<PostgresRow>>,
  ): {
    statements: Array<{ sql: string; params: Array<unknown> | undefined }>;
    opened: Array<{
      target: PostgresConnectionTarget;
      options: PostgresAdminConnectionOptions | undefined;
    }>;
  } => {
    const statements: Array<{
      sql: string;
      params: Array<unknown> | undefined;
    }> = [];
    const opened: Array<{
      target: PostgresConnectionTarget;
      options: PostgresAdminConnectionOptions | undefined;
    }> = [];

    jest
      .spyOn(PostgresAdminConnection, "getAppTarget")
      .mockImplementation((database?: string): PostgresConnectionTarget => {
        return { ...TARGET, database: database || DatabaseName };
      });
    jest
      .spyOn(PostgresAdminConnection, "withClient")
      .mockImplementation((async (
        target: PostgresConnectionTarget,
        run: (client: PostgresAdminClient) => Promise<unknown>,
        options?: PostgresAdminConnectionOptions,
      ): Promise<unknown> => {
        opened.push({ target, options });

        return await run({
          query: async (
            sql: string,
            params?: Array<unknown>,
          ): Promise<Array<PostgresRow>> => {
            statements.push({ sql, params });
            return answers.shift() || [];
          },
        });
      }) as typeof PostgresAdminConnection.withClient);

    return { statements, opened };
  };

  test("twice a second apart, then the pool's size, on PgBouncer's console, as simple statements", async () => {
    const pauses: Array<number> = [];
    const consoleReads: ReturnType<typeof useConsole> = useConsole([
      [pool({ waiting: 0, active: 180 })],
      [pool({ waiting: 6, maxwait: 1, maxwaitUs: 200000, active: 180 })],
      [{ name: DatabaseName, pool_size: 180, max_connections: 200 }],
    ]);

    expect(
      await readPgBouncerPoolsReading({
        env: { DATABASE_POOLER: "pgbouncer" },
        pause: async (ms: number): Promise<void> => {
          pauses.push(ms);
        },
      }),
    ).toEqual({
      clientsWaiting: [0, 6],
      maxWaitMs: 1200,
      serverConnections: 180,
      poolSize: 180,
    });
    expect(pauses).toEqual([PGBOUNCER_READ_INTERVAL_MS]);
    expect(consoleReads.statements).toEqual([
      { sql: "SHOW POOLS", params: undefined },
      { sql: "SHOW POOLS", params: undefined },
      { sql: "SHOW DATABASES", params: undefined },
    ]);
    expect(consoleReads.opened).toHaveLength(1);
    expect(consoleReads.opened[0]!.target.database).toBe(
      PGBOUNCER_CONSOLE_DATABASE,
    );
    expect(consoleReads.opened[0]!.options?.applicationName).toBe(
      PGBOUNCER_READ_APPLICATION_NAME,
    );
  });

  test("not asked where OneUptime reaches PostgreSQL directly", async () => {
    const consoleReads: ReturnType<typeof useConsole> = useConsole([]);

    expect(
      await readPgBouncerPoolsReading({ env: { DATABASE_HOST: "postgres" } }),
    ).toBeUndefined();
    expect(consoleReads.opened).toHaveLength(0);
  });

  test("a PgBouncer that cannot be read is null, never healthy", async () => {
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
    jest
      .spyOn(PostgresAdminConnection, "withClient")
      .mockRejectedValue(new Error("not allowed") as never);

    expect(
      await readPgBouncerPoolsReading({
        env: { DATABASE_HOST: "pgbouncer" },
        pause: async (): Promise<void> => {},
      }),
    ).toBeNull();
  });
});
