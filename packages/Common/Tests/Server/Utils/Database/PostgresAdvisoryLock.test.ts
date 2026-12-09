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
import {
  getAdvisoryLockParts,
  PostgresAdvisoryLockOptions,
  PostgresAdvisoryLockTimeoutError,
  withPostgresAdvisoryLock,
} from "../../../../Server/Utils/Database/PostgresAdvisoryLock";
import logger from "../../../../Server/Utils/Logger";
import Sleep from "../../../../Types/Sleep";

/*
 * The lock the data and startup migrations take their turns under (#12028),
 * as the schema migrations' does (#12890, #13032).
 *
 * It was taken with pg_advisory_lock on a connection of the app's pool, and
 * held there while the migrations ran on others. Two things followed:
 *
 *  - that connection sat idle, and the app's connections end after 5 idle
 *    minutes (DATABASE_IDLE_SESSION_TIMEOUT_MS): a run of migrations longer
 *    than that lost the lock to the next process, which ran the same
 *    migration again beside it;
 *  - a process that found it held waited inside pg_advisory_lock, which
 *    the pool's 3 s lock_timeout cancelled every 3 s, each time with an
 *    error in Postgres's log.
 *
 * What these pin, with the database and the clock stubbed: the lock lives on
 * a connection of its own, set never to end for being idle; it is tried
 * once a second, never waited for in Postgres; the wait is said, bounded,
 * and its error names the session that holds the lock; and the lock is
 * given up and its connection closed on every path.
 */

const DATA_MIGRATION_LOCK: PostgresAdvisoryLockOptions = {
  lockId: "8029466109966647297",
  lock: "the data migration lock",
  work: "the data migrations",
};

class SomeModel {}

// The app's connection, as PostgresDatabase.getDataSource() has it.
const APP_OPTIONS: DataSourceOptions = {
  type: "postgres",
  host: "db",
  entities: [SomeModel],
  migrationsRun: false,
  extra: {
    max: 50,
    options: "-c idle_session_timeout=300000 -c lock_timeout=3000",
  },
} as DataSourceOptions;

const APP_DATA_SOURCE: DataSource = {
  options: APP_OPTIONS,
} as unknown as DataSource;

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
  failOpen: boolean;
  failPrepare: boolean;
  failDestroy: boolean;
}

describe("withPostgresAdvisoryLock", () => {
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

  function busyFor(tries: number): void {
    database.tries = [...new Array<boolean>(tries).fill(false), true];
  }

  beforeEach(() => {
    events = [];
    opened = [];
    queries = [];
    database = {
      tries: [true],
      holder: null,
      unlocked: true,
      failOpen: false,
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
        if (database.failOpen) {
          throw new Error("connect ECONNREFUSED 10.0.0.5:5432");
        }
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

  test("a process that finds the lock free runs at once on a connection of its own, then gives the lock up and closes the connection", async () => {
    const result: string = await withPostgresAdvisoryLock(
      APP_DATA_SOURCE,
      DATA_MIGRATION_LOCK,
      async (): Promise<string> => {
        events.push("work");
        return "done";
      },
    );

    expect(result).toBe("done");
    expect(events).toEqual([
      "open",
      "connect",
      "prepare",
      "locked",
      "work",
      "unlock",
      "release",
      "close",
    ]);
    expect(sleep).not.toHaveBeenCalled();
    expect(said("info")).toEqual([]);

    const lockQueries: Array<RecordedQuery> = queries.filter(
      (query: RecordedQuery): boolean => {
        return query.sql.includes("advisory");
      },
    );
    expect(lockQueries).toEqual([
      {
        sql: `SELECT pg_try_advisory_lock($1::bigint) AS "locked"`,
        parameters: ["8029466109966647297"],
      },
      {
        sql: `SELECT pg_advisory_unlock($1::bigint) AS "unlocked"`,
        parameters: ["8029466109966647297"],
      },
    ]);
  });

  test("its connection is the app's, without the entities: not one of the app's pool, whose sessions end after 5 idle minutes (#13032)", async () => {
    await withPostgresAdvisoryLock(
      APP_DATA_SOURCE,
      DATA_MIGRATION_LOCK,
      async (): Promise<void> => {
        return undefined;
      },
    );

    expect(opened).toEqual([
      {
        ...APP_OPTIONS,
        entities: [],
        migrations: [],
        subscribers: [],
        migrationsRun: false,
        synchronize: false,
      },
    ]);
  });

  test("its session is set never to end for being idle while the migrations run on other connections, and to notice a client that vanished (#13032)", async () => {
    await withPostgresAdvisoryLock(
      APP_DATA_SOURCE,
      DATA_MIGRATION_LOCK,
      async (): Promise<void> => {
        return undefined;
      },
    );

    const prepare: RecordedQuery | undefined = queries.find(
      (query: RecordedQuery): boolean => {
        return query.sql.includes("set_config");
      },
    );
    expect(prepare?.sql).toContain(
      "set_config('idle_session_timeout', '0', false)",
    );
    expect(prepare?.sql).toContain(
      "CASE WHEN current_setting('idle_session_timeout', true) IS NULL THEN NULL",
    );
    expect(prepare?.sql).toContain(
      "set_config('tcp_keepalives_idle', '30', false)",
    );
    // Before the lock is tried.
    expect(events.indexOf("prepare")).toBeLessThan(events.indexOf("locked"));
  });

  test("a process that finds the lock held tries it once a second - never waiting in Postgres, whose lock_timeout logged an error every 3 s (#13032) - and says whose it is and every 30 s that it still waits", async () => {
    busyFor(65);
    database.holder = { pid: 4711, client: "10.0.3.7" };

    await withPostgresAdvisoryLock(
      APP_DATA_SOURCE,
      DATA_MIGRATION_LOCK,
      async (): Promise<void> => {
        events.push("work");
      },
    );

    expect(
      events.filter((event: string): boolean => {
        return event === "busy";
      }).length,
    ).toBe(65);
    expect(events.slice(-5)).toEqual([
      "locked",
      "work",
      "unlock",
      "release",
      "close",
    ]);
    expect(
      queries.some((query: RecordedQuery): boolean => {
        return query.sql.includes("pg_advisory_lock(");
      }),
    ).toBe(false);
    expect(sleep.mock.calls.length).toBe(65);
    expect(
      sleep.mock.calls.every((call: [number]): boolean => {
        return call[0] === 1000;
      }),
    ).toBe(true);

    expect(said("info")).toEqual([
      "Waiting for another OneUptime process to finish the data migrations: it holds the data migration lock (Postgres session 4711 from 10.0.3.7). This process takes its turn once that one is done, and waits at most 300 s.",
      "Waiting for another OneUptime process to finish the data migrations: 30 s so far, at most 300 s.",
      "Waiting for another OneUptime process to finish the data migrations: 60 s so far, at most 300 s.",
    ]);

    // pg_locks is asked for the holder as it lists the key.
    const holderQuery: RecordedQuery | undefined = queries.find(
      (query: RecordedQuery): boolean => {
        return query.sql.includes("pg_locks");
      },
    );
    expect(holderQuery?.parameters).toEqual([1869505762, 2493087745]);
  });

  test("the wait is bounded: it gives up with an error naming the session that holds the lock and how pg_locks lists it, never unlocks a lock it does not have, and closes its connection", async () => {
    database.tries = [false];
    database.holder = { pid: 4711, client: "10.0.3.7" };
    const work: () => Promise<void> = jest.fn(async (): Promise<void> => {
      return undefined;
    });

    let failure: unknown = null;
    try {
      await withPostgresAdvisoryLock(
        APP_DATA_SOURCE,
        { ...DATA_MIGRATION_LOCK, acquireTimeoutMs: 120_000 },
        work,
      );
    } catch (error) {
      failure = error;
    }

    expect(failure).toBeInstanceOf(PostgresAdvisoryLockTimeoutError);
    const timeout: PostgresAdvisoryLockTimeoutError =
      failure as PostgresAdvisoryLockTimeoutError;
    expect(timeout.lockId).toBe("8029466109966647297");
    expect(timeout.waitedInMs).toBe(120_000);
    expect(timeout.holder).toBe("Postgres session 4711 from 10.0.3.7");
    expect(timeout.message).toBe(
      "Gave up after 120 s waiting for another OneUptime process to finish the data migrations: it still holds the data migration lock (Postgres session 4711 from 10.0.3.7). Processes that run the data migrations take turns at them, so that two never run the same one at once; look at that process's log. pg_locks lists the lock as an advisory lock with classid 1869505762 and objid 2493087745.",
    );

    expect(work).not.toHaveBeenCalled();
    expect(events).not.toContain("unlock");
    expect(events.slice(-2)).toEqual(["release", "close"]);
    // 120 s, a try a second, and the last try at the deadline.
    expect(
      events.filter((event: string): boolean => {
        return event === "busy";
      }).length,
    ).toBe(121);
  });

  test("by default it waits 5 minutes", async () => {
    database.tries = [false];

    await expect(
      withPostgresAdvisoryLock(
        APP_DATA_SOURCE,
        DATA_MIGRATION_LOCK,
        async (): Promise<void> => {
          return undefined;
        },
      ),
    ).rejects.toThrow(
      "Gave up after 300 s waiting for another OneUptime process to finish the data migrations: it still holds the data migration lock. Processes",
    );
  });

  test("work that fails gives the lock up and closes its connection all the same, and its error is the one thrown", async () => {
    const failure: Error = new Error("migration exploded");

    await expect(
      withPostgresAdvisoryLock(
        APP_DATA_SOURCE,
        DATA_MIGRATION_LOCK,
        async (): Promise<void> => {
          events.push("work");
          throw failure;
        },
      ),
    ).rejects.toBe(failure);

    expect(events).toEqual([
      "open",
      "connect",
      "prepare",
      "locked",
      "work",
      "unlock",
      "release",
      "close",
    ]);
  });

  test("a connection that cannot be opened fails the turn, and nothing runs", async () => {
    database.failOpen = true;
    const work: () => Promise<void> = jest.fn(async (): Promise<void> => {
      return undefined;
    });

    await expect(
      withPostgresAdvisoryLock(APP_DATA_SOURCE, DATA_MIGRATION_LOCK, work),
    ).rejects.toThrow("connect ECONNREFUSED 10.0.0.5:5432");

    expect(work).not.toHaveBeenCalled();
    expect(events).toEqual(["open"]);
  });

  test("a session it cannot set up still takes its turn: only a warning", async () => {
    database.failPrepare = true;

    await expect(
      withPostgresAdvisoryLock(
        APP_DATA_SOURCE,
        DATA_MIGRATION_LOCK,
        async (): Promise<string> => {
          return "migrated";
        },
      ),
    ).resolves.toBe("migrated");

    expect(said("warn")).toEqual([
      "Could not set the data migration lock's session to stay open while it is idle: permission denied to set parameter",
    ]);
  });

  test("a lock no longer held when it is given up is said: another process may have migrated at the same time", async () => {
    database.unlocked = false;

    await withPostgresAdvisoryLock(
      APP_DATA_SOURCE,
      DATA_MIGRATION_LOCK,
      async (): Promise<void> => {
        return undefined;
      },
    );

    expect(said("warn")).toEqual([
      "The data migration lock was no longer held by this process's session when it gave it up: another process may have run the data migrations at the same time. Through PgBouncer in transaction mode a session-level lock does not hold: run the data migrations on a direct or session-pooled connection.",
    ]);
  });

  test("a connection that will not close does not replace the outcome", async () => {
    database.failDestroy = true;

    await expect(
      withPostgresAdvisoryLock(
        APP_DATA_SOURCE,
        DATA_MIGRATION_LOCK,
        async (): Promise<number> => {
          return 42;
        },
      ),
    ).resolves.toBe(42);

    expect(said("warn")).toEqual([
      "Could not close the data migration lock's connection: socket hang up",
    ]);
  });

  test("rejects a lock ID that is not a 64-bit integer before it opens a connection", async () => {
    await expect(
      withPostgresAdvisoryLock(
        APP_DATA_SOURCE,
        { ...DATA_MIGRATION_LOCK, lockId: "not-a-64bit-int" },
        async (): Promise<void> => {
          return undefined;
        },
      ),
    ).rejects.toThrow("Invalid Postgres advisory lock ID");

    expect(events).toEqual([]);
  });
});

describe("getAdvisoryLockParts", () => {
  test("splits a key as pg_locks lists it: classid its high 32 bits, objid its low, both unsigned", () => {
    // 0x6f6e64e2_94998001, the data migrations' key.
    expect(getAdvisoryLockParts("8029466109966647297")).toEqual({
      classId: 0x6f6e64e2,
      objId: 0x94998001,
    });
    expect(getAdvisoryLockParts("-1")).toEqual({
      classId: 0xffffffff,
      objId: 0xffffffff,
    });
  });
});
