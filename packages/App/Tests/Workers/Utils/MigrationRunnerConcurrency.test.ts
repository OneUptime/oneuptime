import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Sleep from "Common/Types/Sleep";
// The typeorm Common loads, whose DataSource the runners open for their locks.
import { DataSource, QueryRunner } from "Common/node_modules/typeorm";

/*
 * ---------------------------------------------------------------------------
 * Both migration runners are serialized across processes with distinct
 * deterministic 64-bit Postgres session advisory locks, each on a connection
 * of its own (#12028, #13032).
 *
 * This suite verifies:
 *   1. DataMigration takes its lock with `pg_try_advisory_lock($1::bigint)`
 *      and DATA_MIGRATION_ADVISORY_LOCK_ID on a connection of its own, opened
 *      with the app's connection options, and always unlocks and closes it
 *      (on success AND on failure).
 *   2. StartupMigration does the same with a distinct
 *      STARTUP_MIGRATION_ADVISORY_LOCK_ID.
 *   3. Concurrent DataMigration runners serialize cleanly so the second waits,
 *      sees the already-executed row, and never runs migrate() twice or
 *      inserts duplicate DataMigrations rows.
 *   4. Concurrent StartupMigration runners serialize cleanly without
 *      interleaving.
 *   5. Halt-on-first-failure, rollback, error propagation (App/Migrate.ts
 *      non-zero exit), and startup-migration non-fatal error isolation all
 *      stay intact.
 * ---------------------------------------------------------------------------
 */

interface FakeMigration {
  name: string;
  migrate: any;
  rollback: any;
  runsInClusterMode: any;
}

const dataMigrations: Array<FakeMigration> = [];
const startupMigrations: Array<FakeMigration> = [];

jest.mock("../../../FeatureSet/Workers/DataMigrations/Index", () => {
  return { __esModule: true, default: dataMigrations };
});

jest.mock("../../../FeatureSet/Workers/StartupMigrations/Index", () => {
  return { __esModule: true, default: startupMigrations };
});

let dataSource: unknown = null;

jest.mock("Common/Server/Infrastructure/PostgresDatabase", () => {
  return {
    __esModule: true,
    default: {
      getDataSource: (): unknown => {
        return dataSource;
      },
    },
  };
});

const findBy: any = jest.fn();
const findOneBy: any = jest.fn();
const create: any = jest.fn();

jest.mock("Common/Server/Services/DataMigrationService", () => {
  return {
    __esModule: true,
    default: {
      findBy: (...args: Array<unknown>): unknown => {
        return findBy(...args);
      },
      findOneBy: (...args: Array<unknown>): unknown => {
        return findOneBy(...args);
      },
      create: (...args: Array<unknown>): unknown => {
        return create(...args);
      },
    },
  };
});

jest.mock("Common/Server/Utils/Database/MigrationFailureLog", () => {
  return {
    __esModule: true,
    MigrationFailureType: { DataMigration: "DataMigration" },
    recordMigrationFailure: jest.fn(async (): Promise<void> => {}),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/* eslint-disable @typescript-eslint/no-var-requires */
/* eslint-disable @typescript-eslint/no-require-imports */
const DataMigrationModule: {
  default: () => Promise<void>;
  DATA_MIGRATION_ADVISORY_LOCK_ID: string;
} = require("../../../FeatureSet/Workers/Utils/DataMigration");
const StartupMigrationModule: {
  default: () => Promise<void>;
  STARTUP_MIGRATION_ADVISORY_LOCK_ID: string;
} = require("../../../FeatureSet/Workers/Utils/StartupMigration");
/* eslint-enable @typescript-eslint/no-require-imports */
/* eslint-enable @typescript-eslint/no-var-requires */

const RunDatabaseMigrations: () => Promise<void> = DataMigrationModule.default;
const RunStartupMigrations: () => Promise<void> =
  StartupMigrationModule.default;

function buildMigration(data: {
  name: string;
  fails?: boolean | undefined;
  runsInClusterMode?: boolean | undefined;
}): FakeMigration {
  return {
    name: data.name,
    migrate: jest.fn(async (): Promise<void> => {
      if (data.fails) {
        throw new Error(`${data.name} exploded`);
      }
    }),
    rollback: jest.fn(async (): Promise<void> => {}),
    runsInClusterMode: jest.fn((): boolean => {
      return data.runsInClusterMode !== false;
    }),
  };
}

interface SimulatedAdvisoryLocks {
  // The app's connection, as PostgresDatabase.getDataSource() has it.
  dataSource: { options: Record<string, unknown> };
  // Every try of a lock, and the ones that took it.
  tryCalls: Array<string>;
  lockCalls: Array<string>;
  unlockCalls: Array<string>;
  // The lock's own connections: opened, connected, released and closed.
  openCalls: number;
  connectCalls: number;
  releaseCalls: number;
  closeCalls: number;
  // Queries of the blocking pg_advisory_lock, which no runner may send.
  blockingLockCalls: number;
}

/*
 * Simulates Postgres session-level `pg_try_advisory_lock($1::bigint)` /
 * `pg_advisory_unlock($1::bigint)` across the connections the runners open
 * for their locks, so tests can prove mutual exclusion end to end.
 */
function simulateAdvisoryLocks(): SimulatedAdvisoryLocks {
  // Which session holds each lock.
  const heldBy: Map<string, number> = new Map();
  let sessions: number = 0;

  const state: SimulatedAdvisoryLocks = {
    dataSource: {
      options: { type: "postgres", host: "db", entities: [] },
    },
    tryCalls: [],
    lockCalls: [],
    unlockCalls: [],
    openCalls: 0,
    connectCalls: 0,
    releaseCalls: 0,
    closeCalls: 0,
    blockingLockCalls: 0,
  };

  jest
    .spyOn(DataSource.prototype, "initialize")
    .mockImplementation(async function (this: DataSource) {
      state.openCalls += 1;
      Object.assign(this, { isInitialized: true });
      return this;
    });
  jest
    .spyOn(DataSource.prototype, "destroy")
    .mockImplementation(async function (this: DataSource) {
      state.closeCalls += 1;
      Object.assign(this, { isInitialized: false });
    });
  jest
    .spyOn(DataSource.prototype, "createQueryRunner")
    .mockImplementation((): QueryRunner => {
      const session: number = ++sessions;

      return {
        connect: async (): Promise<void> => {
          state.connectCalls += 1;
        },
        release: async (): Promise<void> => {
          state.releaseCalls += 1;
        },
        query: async (
          sql: string,
          params?: Array<unknown>,
        ): Promise<unknown> => {
          const lockId: string = String(params?.[0] ?? "");

          if (sql.includes("pg_advisory_lock(")) {
            state.blockingLockCalls += 1;
            throw new Error("a runner must not wait in pg_advisory_lock");
          }

          if (sql.includes("pg_try_advisory_lock")) {
            state.tryCalls.push(lockId);

            if (heldBy.has(lockId)) {
              return [{ locked: false }];
            }

            heldBy.set(lockId, session);
            state.lockCalls.push(lockId);
            return [{ locked: true }];
          }

          if (sql.includes("pg_advisory_unlock")) {
            state.unlockCalls.push(lockId);
            const wasHeld: boolean = heldBy.get(lockId) === session;
            if (wasHeld) {
              heldBy.delete(lockId);
            }
            return [{ unlocked: wasHeld }];
          }

          // The session's settings, and who holds a lock (pg_locks).
          return [];
        },
      } as unknown as QueryRunner;
    });

  return state;
}

describe("migration runners are serialized with Postgres advisory locks", () => {
  let pool: SimulatedAdvisoryLocks;

  beforeEach(() => {
    dataMigrations.length = 0;
    startupMigrations.length = 0;
    findBy.mockReset();
    findOneBy.mockReset();
    create.mockReset();

    // Nothing has run: every migration is pending.
    findBy.mockResolvedValue([]);
    findOneBy.mockResolvedValue(null);
    create.mockResolvedValue(undefined);

    pool = simulateAdvisoryLocks();
    dataSource = pool.dataSource;

    // A runner that waits tries again on the next turn of the event loop.
    jest.spyOn(Sleep, "sleep").mockImplementation((): Promise<void> => {
      return new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 1);
      });
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("DataMigration and StartupMigration use distinct deterministic 64-bit lock IDs", () => {
    expect(DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID).toMatch(
      /^\d+$/,
    );
    expect(StartupMigrationModule.STARTUP_MIGRATION_ADVISORY_LOCK_ID).toMatch(
      /^\d+$/,
    );
    expect(DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID).not.toBe(
      StartupMigrationModule.STARTUP_MIGRATION_ADVISORY_LOCK_ID,
    );
    // Verify values exceed 32-bit range (true 64-bit deterministic IDs).
    expect(
      BigInt(DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID),
    ).toBeGreaterThan(BigInt(0xffffffff));
    expect(
      BigInt(StartupMigrationModule.STARTUP_MIGRATION_ADVISORY_LOCK_ID),
    ).toBeGreaterThan(BigInt(0xffffffff));
  });

  describe("data migrations", () => {
    test("acquires and releases a dedicated advisory lock around the migration loop", async () => {
      const migration: FakeMigration = buildMigration({ name: "one" });
      dataMigrations.push(migration);

      await RunDatabaseMigrations();

      expect(pool.openCalls).toBe(1);
      expect(pool.connectCalls).toBe(1);
      expect(pool.lockCalls).toEqual([
        DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.unlockCalls).toEqual([
        DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.releaseCalls).toBe(1);
      expect(pool.closeCalls).toBe(1);
      expect(migration.migrate).toHaveBeenCalledTimes(1);
      expect(create).toHaveBeenCalledTimes(1);
    });

    test("a boot with nothing pending reads which migrations ran once, and takes no lock (#12164)", async () => {
      const one: FakeMigration = buildMigration({ name: "one" });
      const two: FakeMigration = buildMigration({ name: "two" });
      dataMigrations.push(one, two);
      findBy.mockResolvedValue([
        { name: "one", executed: true },
        { name: "two", executed: true },
      ]);

      await RunDatabaseMigrations();

      // One query: the executed names, not one per migration.
      expect(findBy).toHaveBeenCalledTimes(1);
      expect(findBy.mock.calls[0]![0]).toMatchObject({
        query: { executed: true },
        select: { name: true },
        skip: 0,
        props: { isRoot: true },
      });
      expect(findOneBy).not.toHaveBeenCalled();
      // No lock, and no connection opened for one.
      expect(pool.openCalls).toBe(0);
      expect(pool.connectCalls).toBe(0);
      expect(pool.tryCalls).toEqual([]);
      expect(one.migrate).not.toHaveBeenCalled();
      expect(two.migrate).not.toHaveBeenCalled();
      expect(create).not.toHaveBeenCalled();
    });

    test("runs only the pending migrations, in order, under the lock, asking about each again there (#12164)", async () => {
      const ran: FakeMigration = buildMigration({ name: "ran" });
      const first: FakeMigration = buildMigration({ name: "first" });
      const second: FakeMigration = buildMigration({ name: "second" });
      dataMigrations.push(first, ran, second);
      findBy.mockResolvedValue([{ name: "ran", executed: true }]);

      await RunDatabaseMigrations();

      expect(ran.migrate).not.toHaveBeenCalled();
      expect(first.migrate).toHaveBeenCalledTimes(1);
      expect(second.migrate).toHaveBeenCalledTimes(1);
      expect(
        findOneBy.mock.calls.map((call: Array<unknown>): unknown => {
          return (call[0] as { query: { name: string } }).query.name;
        }),
      ).toEqual(["first", "second"]);
      expect(pool.lockCalls).toEqual([
        DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.releaseCalls).toBe(1);
    });

    test("a failed read of which migrations ran asks about each in turn, as before (#12164)", async () => {
      const migration: FakeMigration = buildMigration({ name: "one" });
      dataMigrations.push(migration);
      findBy.mockRejectedValue(new Error("connection reset"));

      await RunDatabaseMigrations();

      expect(findOneBy).toHaveBeenCalledTimes(1);
      expect(migration.migrate).toHaveBeenCalledTimes(1);
      expect(pool.lockCalls).toEqual([
        DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID,
      ]);
    });

    test("skips a migration already recorded as executed", async () => {
      const migration: FakeMigration = buildMigration({ name: "one" });
      dataMigrations.push(migration);
      findOneBy.mockResolvedValue({ name: "one", executed: true });

      await RunDatabaseMigrations();

      expect(migration.migrate).not.toHaveBeenCalled();
      expect(pool.unlockCalls).toEqual([
        DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.releaseCalls).toBe(1);
    });

    test("halts the chain at the first failure, rolls back, unlocks, releases, and re-throws", async () => {
      const first: FakeMigration = buildMigration({
        name: "one",
        fails: true,
      });
      const second: FakeMigration = buildMigration({ name: "two" });
      dataMigrations.push(first, second);

      await expect(RunDatabaseMigrations()).rejects.toThrow(
        /halting the migration chain/,
      );

      expect(first.rollback).toHaveBeenCalledTimes(1);
      expect(second.migrate).not.toHaveBeenCalled();
      expect(pool.unlockCalls).toEqual([
        DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.releaseCalls).toBe(1);
    });

    test("never records a migration whose migrate() rejected as executed, so it runs again next time", async () => {
      const passed: FakeMigration = buildMigration({ name: "one" });
      const failed: FakeMigration = buildMigration({
        name: "two",
        fails: true,
      });
      dataMigrations.push(passed, failed);

      await expect(RunDatabaseMigrations()).rejects.toThrow(/two/);

      expect(failed.migrate).toHaveBeenCalledTimes(1);
      expect(
        create.mock.calls.map((call: Array<unknown>): unknown => {
          return (call[0] as { data: { name: string } }).data.name;
        }),
      ).toEqual(["one"]);
      expect(pool.unlockCalls).toEqual([
        DataMigrationModule.DATA_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.releaseCalls).toBe(1);
    });

    test("skips cleanly without opening a QueryRunner when Postgres is not connected", async () => {
      dataSource = null;
      dataMigrations.push(buildMigration({ name: "one" }));

      await expect(RunDatabaseMigrations()).resolves.toBeUndefined();
      expect(dataMigrations[0]!.migrate).not.toHaveBeenCalled();
      expect(pool.openCalls).toBe(0);
    });

    test("serializes two concurrent runners so migrate() runs once and no duplicate DataMigrations row is inserted", async () => {
      const executedRows: Set<string> = new Set();

      findOneBy.mockImplementation(
        async (args: { query: { name: string } }) => {
          return executedRows.has(args.query.name)
            ? { name: args.query.name, executed: true }
            : null;
        },
      );
      create.mockImplementation(async (args: { data: { name: string } }) => {
        executedRows.add(args.data.name);
      });

      const migration: FakeMigration = buildMigration({ name: "once-only" });
      migration.migrate.mockImplementation(async (): Promise<void> => {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 15);
        });
      });
      dataMigrations.push(migration);

      await Promise.all([RunDatabaseMigrations(), RunDatabaseMigrations()]);

      expect(migration.migrate).toHaveBeenCalledTimes(1);
      expect(create).toHaveBeenCalledTimes(1);
      expect(pool.lockCalls).toHaveLength(2);
      expect(pool.unlockCalls).toHaveLength(2);
      expect(pool.releaseCalls).toBe(2);
      expect(pool.closeCalls).toBe(2);
      // The second tried the lock until the first gave it up (#13032).
      expect(pool.tryCalls.length).toBeGreaterThan(2);
      expect(pool.blockingLockCalls).toBe(0);
    });
  });

  describe("startup migrations", () => {
    test("acquires and releases its own distinct advisory lock around startup migrations", async () => {
      const order: Array<string> = [];
      const first: FakeMigration = buildMigration({ name: "one" });
      const second: FakeMigration = buildMigration({ name: "two" });

      first.migrate.mockImplementation(async (): Promise<void> => {
        order.push("one");
      });
      second.migrate.mockImplementation(async (): Promise<void> => {
        order.push("two");
      });

      startupMigrations.push(first, second);

      await RunStartupMigrations();

      expect(order).toEqual(["one", "two"]);
      expect(pool.lockCalls).toEqual([
        StartupMigrationModule.STARTUP_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.unlockCalls).toEqual([
        StartupMigrationModule.STARTUP_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.releaseCalls).toBe(1);
    });

    test("a failing migration never blocks the ones after it and still releases the lock", async () => {
      const failing: FakeMigration = buildMigration({
        name: "one",
        fails: true,
      });
      const healthy: FakeMigration = buildMigration({ name: "two" });
      startupMigrations.push(failing, healthy);

      await expect(RunStartupMigrations()).resolves.toBeUndefined();

      expect(healthy.migrate).toHaveBeenCalledTimes(1);
      expect(pool.unlockCalls).toEqual([
        StartupMigrationModule.STARTUP_MIGRATION_ADVISORY_LOCK_ID,
      ]);
      expect(pool.releaseCalls).toBe(1);
    });

    test("serializes concurrent startup migration runners without interleaving", async () => {
      const events: Array<string> = [];
      let runCounter: number = 0;

      const migration: FakeMigration = buildMigration({ name: "sync-state" });
      migration.migrate.mockImplementation(async (): Promise<void> => {
        const id: number = ++runCounter;
        events.push(`start:${id}`);
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 15);
        });
        events.push(`end:${id}`);
      });
      startupMigrations.push(migration);

      await Promise.all([RunStartupMigrations(), RunStartupMigrations()]);

      expect(events).toEqual(["start:1", "end:1", "start:2", "end:2"]);
      expect(pool.unlockCalls).toHaveLength(2);
      expect(pool.releaseCalls).toBe(2);
      expect(pool.blockingLockCalls).toBe(0);
    });

    test("does not crash pod boot when advisory lock acquisition fails", async () => {
      jest
        .spyOn(DataSource.prototype, "initialize")
        .mockRejectedValue(new Error("connection lost"));
      const migration: FakeMigration = buildMigration({ name: "one" });
      startupMigrations.push(migration);

      await expect(RunStartupMigrations()).resolves.toBeUndefined();
      expect(migration.migrate).not.toHaveBeenCalled();
    });

    test("skips cleanly when Postgres is not connected", async () => {
      dataSource = null;
      startupMigrations.push(buildMigration({ name: "one" }));

      await expect(RunStartupMigrations()).resolves.toBeUndefined();
      expect(startupMigrations[0]!.migrate).not.toHaveBeenCalled();
      expect(pool.openCalls).toBe(0);
    });
  });
});
