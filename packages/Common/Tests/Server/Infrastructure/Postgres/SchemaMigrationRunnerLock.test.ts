import SchemaMigrationRunnerLock, {
  SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID,
  SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
  SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID,
  SCHEMA_MIGRATION_RUNNER_LOCK_POLICY,
  SchemaMigrationRunnerLockPolicy,
  SchemaMigrationRunnerLockTimeoutError,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrationRunnerLock";
import logger from "../../../../Server/Utils/Logger";
import Sleep from "../../../../Types/Sleep";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { DataSource, DataSourceOptions, QueryRunner } from "typeorm";

/*
 * Processes that apply the schema migrations take turns at them (#12890).
 *
 * Every process that applies them when it starts (docker compose, the Helm
 * chart with migrate.enabled: false) used to run them at once: replicas that
 * started together each read the same migration as pending and ran it, and
 * the one whose CREATE TABLE lost failed and restarted.
 *
 * What these pin, with the database and the clock stubbed:
 *
 *  - nothing pending (every start but the first after an upgrade): no lock,
 *    no connection, no wait;
 *  - a single runner - the migrate Job - finds the lock free and never waits;
 *  - a runner that finds it held waits, says so every 30 s and whose it is,
 *    and reads again what is pending once it has it;
 *  - the lock is given up and its connection closed on every path: applied,
 *    failed, timed out, and a connection that will not close;
 *  - the wait is bounded, and its error names the session holding the lock;
 *  - the lock's session is set never to end for being idle: the app's
 *    sessions end after 5 idle minutes, which would hand the lock on in the
 *    middle of a long migration.
 *
 * The opt-in SchemaMigrationLockRetryPostgres.test.ts runs it on Postgres.
 */

// The defaults: 15 minutes, a try a second, a word every 30 s.
const POLICY: SchemaMigrationRunnerLockPolicy = {
  waitTimeoutInMs: 15 * 60 * 1000,
  pollIntervalInMs: 1000,
  logIntervalInMs: 30 * 1000,
};

class SomeMigration1799000000001 {}

const OPTIONS: DataSourceOptions = {
  type: "postgres",
  host: "db",
  migrations: [SomeMigration1799000000001],
  migrationsRun: true,
  extra: { max: 1, lock_timeout: 2000, statement_timeout: 30000 },
} as DataSourceOptions;

interface RecordedQuery {
  sql: string;
  parameters: Array<unknown>;
}

interface FakeDatabase {
  // What each try of the lock answers, in order; the last one repeats.
  tries: Array<boolean>;
  holder: { pid: number; client: string | null } | null;
  // What pg_advisory_unlock answers.
  unlocked: boolean;
  failPrepare: boolean;
  failDestroy: boolean;
}

describe("SchemaMigrationRunnerLock", () => {
  let events: Array<string>;
  let opened: Array<DataSourceOptions>;
  let queries: Array<RecordedQuery>;
  let database: FakeDatabase;
  let now: number;
  let sleep: SpyInstance<(ms: number) => Promise<void>>;

  function said(level: "info" | "warn"): Array<string> {
    return (
      logger[level] as unknown as { mock: { calls: Array<Array<unknown>> } }
    ).mock.calls.map((call: Array<unknown>): string => {
      return String(call[0]);
    });
  }

  beforeEach(() => {
    events = [];
    opened = [];
    queries = [];
    database = {
      tries: [true],
      holder: null,
      unlocked: true,
      failPrepare: false,
      failDestroy: false,
    };
    now = 1_800_000_000_000;

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }

    // The clock moves only while the lock waits.
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return now;
    });
    sleep = jest
      .spyOn(Sleep, "sleep")
      .mockImplementation(async (ms: number): Promise<void> => {
        now += ms;
      });

    jest
      .spyOn(DataSource.prototype, "initialize")
      .mockImplementation(async function (this: DataSource) {
        opened.push(this.options);
        events.push("open");
        Object.assign(this, { isInitialized: true });
        return this;
      });
    jest
      .spyOn(DataSource.prototype, "destroy")
      .mockImplementation(async function (this: DataSource) {
        events.push("close");
        Object.assign(this, { isInitialized: false });
        if (database.failDestroy) {
          throw new Error("socket hang up");
        }
      });
    jest
      .spyOn(DataSource.prototype, "createQueryRunner")
      .mockImplementation((): QueryRunner => {
        let tried: number = 0;

        return {
          connect: async (): Promise<void> => {
            events.push("connect");
          },
          release: async (): Promise<void> => {
            events.push("release");
          },
          query: async (
            sql: string,
            parameters?: Array<unknown>,
          ): Promise<Array<unknown>> => {
            queries.push({ sql: sql, parameters: parameters || [] });

            if (sql.includes("set_config")) {
              events.push("prepare");
              if (database.failPrepare) {
                throw new Error("permission denied to set parameter");
              }
              return [{}];
            }

            if (sql.includes("pg_try_advisory_lock")) {
              const locked: boolean =
                database.tries[Math.min(tried, database.tries.length - 1)] ===
                true;
              tried++;
              events.push(locked ? "locked" : "busy");
              return [{ locked: locked }];
            }

            if (sql.includes("pg_locks")) {
              return database.holder ? [database.holder] : [];
            }

            if (sql.includes("pg_advisory_unlock")) {
              events.push("unlock");
              return [{ unlocked: database.unlocked }];
            }

            throw new Error(`Unexpected query: ${sql}`);
          },
        } as unknown as QueryRunner;
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function busyFor(tries: number): void {
    database.tries = [...new Array<boolean>(tries).fill(false), true];
  }

  test("nothing pending: it takes no lock, opens no connection and waits for nothing", async () => {
    const apply: () => Promise<Array<string>> = jest.fn(
      async (): Promise<Array<string>> => {
        return ["M1"];
      },
    );

    const applied: Array<string> = await SchemaMigrationRunnerLock.applyInTurn(
      {
        options: OPTIONS,
        readPending: async (): Promise<Array<string>> => {
          return [];
        },
        apply: apply,
      },
      POLICY,
    );

    expect(applied).toEqual([]);
    expect(apply).not.toHaveBeenCalled();
    expect(events).toEqual([]);
    expect(sleep).not.toHaveBeenCalled();
  });

  test("a single runner, the migrate Job, finds the lock free: it applies at once, then gives the lock up and closes its connection", async () => {
    const applied: Array<string> = await SchemaMigrationRunnerLock.applyInTurn(
      {
        options: OPTIONS,
        readPending: async (): Promise<Array<string>> => {
          return ["M1"];
        },
        apply: async (): Promise<Array<string>> => {
          events.push("apply");
          return ["M1"];
        },
      },
      POLICY,
    );

    expect(applied).toEqual(["M1"]);
    expect(events).toEqual([
      "open",
      "connect",
      "prepare",
      "locked",
      "apply",
      "unlock",
      "release",
      "close",
    ]);
    expect(sleep).not.toHaveBeenCalled();
    expect(said("info")).toEqual([]);

    // Its own key, taken and given up.
    const lockQueries: Array<RecordedQuery> = queries.filter(
      (query: RecordedQuery): boolean => {
        return query.sql.includes("advisory");
      },
    );
    expect(lockQueries).toEqual([
      {
        sql: `SELECT pg_try_advisory_lock($1::bigint) AS "locked"`,
        parameters: [SCHEMA_MIGRATION_ADVISORY_LOCK_ID],
      },
      {
        sql: `SELECT pg_advisory_unlock($1::bigint) AS "unlocked"`,
        parameters: [SCHEMA_MIGRATION_ADVISORY_LOCK_ID],
      },
    ]);
  });

  test("its connection is the migration connection's, without the migrations", async () => {
    await SchemaMigrationRunnerLock.whileHeld(
      OPTIONS,
      async (): Promise<void> => {
        return undefined;
      },
      POLICY,
    );

    expect(opened).toEqual([
      {
        ...OPTIONS,
        entities: [],
        migrations: [],
        subscribers: [],
        migrationsRun: false,
        synchronize: false,
      },
    ]);
  });

  test("its key is its own: not the data migrations' nor the startup migrations'", () => {
    // DATA_MIGRATION_ADVISORY_LOCK_ID and STARTUP_MIGRATION_ADVISORY_LOCK_ID (App).
    expect(SCHEMA_MIGRATION_ADVISORY_LOCK_ID).toBe("8029466109966647299");
    expect(["8029466109966647297", "8029466109966647298"]).not.toContain(
      SCHEMA_MIGRATION_ADVISORY_LOCK_ID,
    );
    // 0x6f6e64e2_94998003, as pg_locks shows it.
    expect(SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID).toBe(0x6f6e64e2);
    expect(SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID).toBe(0x94998003);
  });

  test("a runner that finds the lock held waits, says whose it is and that it still waits every 30 s, then reads again what is pending", async () => {
    busyFor(65);
    database.holder = { pid: 4711, client: "10.0.3.7" };

    const applied: Array<string> = await SchemaMigrationRunnerLock.applyInTurn(
      {
        options: OPTIONS,
        readPending: async (): Promise<Array<string>> => {
          return ["M1", "M2"];
        },
        // Under the lock: the other process applied them both.
        apply: async (): Promise<Array<string>> => {
          events.push("apply");
          return [];
        },
      },
      POLICY,
    );

    expect(applied).toEqual([]);
    expect(
      events.filter((event: string): boolean => {
        return event === "busy";
      }).length,
    ).toBe(65);
    expect(events.slice(-5)).toEqual([
      "locked",
      "apply",
      "unlock",
      "release",
      "close",
    ]);
    // A try a second.
    expect(sleep.mock.calls.length).toBe(65);
    expect(
      sleep.mock.calls.every((call: [number]): boolean => {
        return call[0] === 1000;
      }),
    ).toBe(true);

    expect(said("info")).toEqual([
      "Waiting for another OneUptime process to finish the schema migrations: it holds the schema migration lock (Postgres session 4711 from 10.0.3.7). This process applies them once that one is done, if any is still pending, and waits at most 900 s.",
      "Waiting for another OneUptime process to finish the schema migrations: 30 s so far, at most 900 s.",
      "Waiting for another OneUptime process to finish the schema migrations: 60 s so far, at most 900 s.",
      "Another OneUptime process applied the schema migrations while this one waited 65 s for its turn: none is pending now.",
    ]);
  });

  test("once it has the lock it applies what the other process left pending, and says nothing of the other", async () => {
    busyFor(3);

    const applied: Array<string> = await SchemaMigrationRunnerLock.applyInTurn(
      {
        options: OPTIONS,
        readPending: async (): Promise<Array<string>> => {
          return ["M1", "M2"];
        },
        apply: async (): Promise<Array<string>> => {
          return ["M2"];
        },
      },
      POLICY,
    );

    expect(applied).toEqual(["M2"]);
    expect(said("info")).toEqual([
      "Waiting for another OneUptime process to finish the schema migrations: it holds the schema migration lock. This process applies them once that one is done, if any is still pending, and waits at most 900 s.",
    ]);
  });

  test("pending migrations it cannot read: it takes its turn all the same", async () => {
    const applied: Array<string> = await SchemaMigrationRunnerLock.applyInTurn(
      {
        options: OPTIONS,
        readPending: async (): Promise<null> => {
          return null;
        },
        apply: async (): Promise<Array<string>> => {
          events.push("apply");
          return ["M1"];
        },
      },
      POLICY,
    );

    expect(applied).toEqual(["M1"]);
    expect(events).toContain("locked");
    expect(events).toContain("apply");
  });

  test("a run that fails gives the lock up and closes its connection all the same, and its error is the one thrown", async () => {
    const failure: Error = new Error('relation "Monitor" already exists');

    await expect(
      SchemaMigrationRunnerLock.whileHeld(
        OPTIONS,
        async (): Promise<void> => {
          events.push("run");
          throw failure;
        },
        POLICY,
      ),
    ).rejects.toBe(failure);

    expect(events).toEqual([
      "open",
      "connect",
      "prepare",
      "locked",
      "run",
      "unlock",
      "release",
      "close",
    ]);
  });

  test("the wait is bounded: it gives up with an error naming the session that holds the lock, never unlocks a lock it does not have, and closes its connection", async () => {
    database.tries = [false];
    database.holder = { pid: 4711, client: "10.0.3.7" };
    const run: () => Promise<void> = jest.fn(async (): Promise<void> => {
      return undefined;
    });

    let failure: unknown = null;
    try {
      await SchemaMigrationRunnerLock.whileHeld(OPTIONS, run, POLICY);
    } catch (error) {
      failure = error;
    }

    expect(failure).toBeInstanceOf(SchemaMigrationRunnerLockTimeoutError);
    const timeout: SchemaMigrationRunnerLockTimeoutError =
      failure as SchemaMigrationRunnerLockTimeoutError;
    expect(timeout.waitedInMs).toBe(900_000);
    expect(timeout.holder).toBe("Postgres session 4711 from 10.0.3.7");
    expect(timeout.message).toBe(
      `Gave up after 900 s waiting for another OneUptime process to finish the schema migrations: it still holds the schema migration lock (Postgres session 4711 from 10.0.3.7). Processes that apply the schema migrations when they start (RUN_DATABASE_MIGRATIONS_ON_BOOT) take turns at them, so that two never apply the same one; look at that process's log. pg_locks lists the lock as an advisory lock with classid ${SCHEMA_MIGRATION_ADVISORY_LOCK_CLASS_ID} and objid ${SCHEMA_MIGRATION_ADVISORY_LOCK_OBJ_ID}. Started again, this process waits again, for at most DATABASE_MIGRATION_WAIT_TIMEOUT_MS.`,
    );

    expect(run).not.toHaveBeenCalled();
    expect(events).not.toContain("unlock");
    expect(events.slice(-2)).toEqual(["release", "close"]);
    // 900 s, a try a second, and the last try at the deadline.
    expect(
      events.filter((event: string): boolean => {
        return event === "busy";
      }).length,
    ).toBe(901);
  });

  test("by default it waits DATABASE_MIGRATION_WAIT_TIMEOUT_MS (15 minutes), tries the lock each second and says so every 30 s", () => {
    expect(SCHEMA_MIGRATION_RUNNER_LOCK_POLICY).toEqual(POLICY);
  });

  test("its session is set never to end for being idle while the migrations run on their own connection, and to notice a client that vanished", async () => {
    await SchemaMigrationRunnerLock.whileHeld(
      OPTIONS,
      async (): Promise<void> => {
        return undefined;
      },
      POLICY,
    );

    const prepare: RecordedQuery | undefined = queries.find(
      (query: RecordedQuery): boolean => {
        return query.sql.includes("set_config");
      },
    );
    expect(prepare?.sql).toContain(
      "CASE WHEN current_setting('idle_session_timeout', true) IS NULL THEN NULL",
    );
    expect(prepare?.sql).toContain(
      "set_config('idle_session_timeout', '0', false)",
    );
    expect(prepare?.sql).toContain(
      "set_config('tcp_keepalives_idle', '30', false)",
    );
    // Before the lock is tried.
    expect(events.indexOf("prepare")).toBeLessThan(events.indexOf("locked"));
  });

  test("a session it cannot set up still takes its turn: only a warning", async () => {
    database.failPrepare = true;
    const run: () => Promise<string> = jest.fn(async (): Promise<string> => {
      return "applied";
    });

    await expect(
      SchemaMigrationRunnerLock.whileHeld(OPTIONS, run, POLICY),
    ).resolves.toBe("applied");

    expect(run).toHaveBeenCalledTimes(1);
    expect(said("warn")).toEqual([
      "Could not set the schema migration lock's session to stay open while it is idle: permission denied to set parameter",
    ]);
  });

  test("a lock no longer held when it is given up is said: another process may have migrated at the same time", async () => {
    database.unlocked = false;

    await SchemaMigrationRunnerLock.whileHeld(
      OPTIONS,
      async (): Promise<void> => {
        return undefined;
      },
      POLICY,
    );

    expect(said("warn")).toEqual([
      "The schema migration lock was no longer held by this process's session when it gave it up: another process may have applied schema migrations at the same time. Through PgBouncer in transaction mode a session-level lock does not hold: apply the migrations on a direct or session-pooled connection.",
    ]);
  });

  test("a connection that will not close does not replace the outcome", async () => {
    database.failDestroy = true;

    await expect(
      SchemaMigrationRunnerLock.whileHeld(
        OPTIONS,
        async (): Promise<Array<string>> => {
          return ["M1"];
        },
        POLICY,
      ),
    ).resolves.toEqual(["M1"]);

    expect(said("warn")).toEqual([
      "Could not close the schema migration lock's connection: socket hang up",
    ]);
  });
});
