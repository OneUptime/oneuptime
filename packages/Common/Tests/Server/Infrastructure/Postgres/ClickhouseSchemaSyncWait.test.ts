import ClickhouseSchemaSyncWait, {
  ClickhouseSchemaSyncState,
} from "../../../../Server/Infrastructure/Postgres/ClickhouseSchemaSyncWait";
import { SchemaMigrationWaitPolicy } from "../../../../Server/Infrastructure/Postgres/SchemaMigrationWait";
import MigrationWaitStatus, {
  MigrationWait,
  MigrationWaitPhase,
} from "../../../../Server/Utils/Database/MigrationWaitStatus";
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
import { DataSource } from "typeorm";

/*
 * A NEW POD WAITS FOR ITS RELEASE'S CLICKHOUSE SCHEMA SYNC (#12891).
 *
 * The migrate Job syncs ClickHouse's schema right after the Postgres schema
 * migrations, which the new pods wait for. They now wait for the sync too,
 * on what the Job's run says (MigrationRun): while a run of their release
 * is running and none has passed the ClickHouse step. Nothing saying a Job of
 * their release syncs it, they start as before; and the wait never fails
 * the start. The database is a stand-in that answers the wait's two reads;
 * the clock is Jest's and the sleeps are counted.
 */

const POLICY: SchemaMigrationWaitPolicy = {
  timeoutInMs: 60 * 1000,
  pollIntervalInMs: 5 * 1000,
  logIntervalInMs: 60 * 1000,
};

interface Database {
  dataSource: DataSource;
  // What each read of the release's runs answers, in turn; the last one stays.
  answers: Array<{ running: number; synced: number }>;
  hasTable: boolean;
  fails: boolean;
  parameters: Array<unknown>;
}

function fakeDatabase(
  answers: Array<{ running: number; synced: number }>,
): Database {
  const database: Database = {
    answers: answers,
    hasTable: true,
    fails: false,
    parameters: [],
  } as unknown as Database;

  database.dataSource = {
    query: async (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<Array<unknown>> => {
      if (database.fails) {
        throw new Error("Connection terminated unexpectedly");
      }

      if (sql.includes("to_regclass")) {
        return [{ exists: database.hasTable }];
      }

      if (sql.includes('FROM "MigrationRun"')) {
        database.parameters.push(...(parameters || []));
        const answer: { running: number; synced: number } =
          database.answers.length > 1
            ? database.answers.shift()!
            : database.answers[0]!;

        return [answer];
      }

      throw new Error(`Not expected: ${sql}`);
    },
  } as unknown as DataSource;

  return database;
}

let sleeps: Array<number>;
let now: number;
let info: SpyInstance;
let warn: SpyInstance;

beforeEach(() => {
  sleeps = [];
  now = Date.parse("2026-12-04T12:00:00.000Z");
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });
  jest.spyOn(Sleep, "sleep").mockImplementation(async (ms: number) => {
    sleeps.push(ms);
    now += ms;
  });
  info = jest.spyOn(logger, "info").mockImplementation((): void => {
    return undefined;
  }) as unknown as SpyInstance;
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  }) as unknown as SpyInstance;
});

afterEach(() => {
  MigrationWaitStatus.reset();
  jest.restoreAllMocks();
});

describe("whether the migrate Job of this release has synced ClickHouse's schema", () => {
  test("a run of the release past the ClickHouse step: synced; one running that is not yet: pending; none running - failed, stopped, or none at all: not known", async () => {
    expect(
      await ClickhouseSchemaSyncWait.getSyncState(
        fakeDatabase([{ running: 2, synced: 1 }]).dataSource,
        "18.4.0",
      ),
    ).toBe(ClickhouseSchemaSyncState.Synced);
    expect(
      await ClickhouseSchemaSyncWait.getSyncState(
        fakeDatabase([{ running: 1, synced: 0 }]).dataSource,
        "18.4.0",
      ),
    ).toBe(ClickhouseSchemaSyncState.Pending);
    expect(
      await ClickhouseSchemaSyncWait.getSyncState(
        fakeDatabase([{ running: 0, synced: 0 }]).dataSource,
        "18.4.0",
      ),
    ).toBe(ClickhouseSchemaSyncState.Unknown);

    const noTable: Database = fakeDatabase([{ running: 1, synced: 0 }]);

    noTable.hasTable = false;

    expect(
      await ClickhouseSchemaSyncWait.getSyncState(noTable.dataSource, "18.4.0"),
    ).toBe(ClickhouseSchemaSyncState.Unknown);
  });

  test("asks about this release's runs, by its version", async () => {
    const database: Database = fakeDatabase([{ running: 1, synced: 1 }]);

    await ClickhouseSchemaSyncWait.waitForSync(
      database.dataSource,
      POLICY,
      "18.4.0",
    );

    expect(database.parameters).toEqual(["18.4.0"]);
  });
});

describe("a pod of the release, at its start", () => {
  test("waits while the Job's run has not passed the ClickHouse step, reading every five seconds, and says so", async () => {
    const database: Database = fakeDatabase([
      { running: 1, synced: 0 },
      { running: 1, synced: 0 },
      { running: 1, synced: 0 },
      { running: 1, synced: 1 },
    ]);

    await ClickhouseSchemaSyncWait.waitForSync(
      database.dataSource,
      POLICY,
      "18.4.0",
    );

    expect(sleeps).toEqual([5000, 5000, 5000]);
    expect(String(info.mock.calls[0]?.[0])).toContain(
      "Waiting for the migrate Job to sync ClickHouse's schema for 18.4.0",
    );
    expect(String(info.mock.calls[info.mock.calls.length - 1]?.[0])).toContain(
      "after 15 s of waiting; continuing to start",
    );
    expect(warn).not.toHaveBeenCalled();
  });

  /*
   * #13078: the wait runs inside the PostgreSQL connect, and PostgreSQL
   * answers meanwhile. /status/ready (BootStatus) says what it waits for
   * from this record, not that it connects to PostgreSQL.
   */
  test("records that it waits for the Job's sync of its release, and since when, while it waits; nothing once it is over", async () => {
    const waits: Array<MigrationWait | null> = [];

    jest.spyOn(Sleep, "sleep").mockImplementation(async (ms: number) => {
      const wait: MigrationWait | null = MigrationWaitStatus.get();

      waits.push(wait ? { ...wait } : null);
      sleeps.push(ms);
      now += ms;
    });

    await ClickhouseSchemaSyncWait.waitForSync(
      fakeDatabase([
        { running: 1, synced: 0 },
        { running: 1, synced: 0 },
        { running: 1, synced: 1 },
      ]).dataSource,
      POLICY,
      "18.4.0",
    );

    const waiting: MigrationWait = {
      phase: MigrationWaitPhase.ClickhouseSchema,
      appVersion: "18.4.0",
      since: new Date("2026-12-04T12:00:00.000Z"),
    };

    expect(waits).toEqual([waiting, waiting]);
    expect(MigrationWaitStatus.get()).toBeNull();

    // One that gives up is forgotten too.
    await ClickhouseSchemaSyncWait.waitForSync(
      fakeDatabase([{ running: 1, synced: 0 }]).dataSource,
      { ...POLICY, timeoutInMs: 12 * 1000 },
      "18.4.0",
    );

    expect(waits).toHaveLength(5);
    expect(MigrationWaitStatus.get()).toBeNull();
  });

  test("starts at once, saying nothing, when it is synced, or nothing says a Job of its release syncs it", async () => {
    for (const answer of [
      { running: 3, synced: 1 },
      { running: 0, synced: 0 },
    ]) {
      await ClickhouseSchemaSyncWait.waitForSync(
        fakeDatabase([answer]).dataSource,
        POLICY,
        "18.4.0",
      );
    }

    expect(sleeps).toEqual([]);
    expect(info).not.toHaveBeenCalled();
    expect(warn).not.toHaveBeenCalled();
  });

  test("gives up when the time left is spent, and starts anyway, saying why", async () => {
    await ClickhouseSchemaSyncWait.waitForSync(
      fakeDatabase([{ running: 1, synced: 0 }]).dataSource,
      { ...POLICY, timeoutInMs: 12 * 1000 },
      "18.4.0",
    );

    expect(sleeps).toEqual([5000, 5000, 2000]);
    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]?.[0])).toContain(
      "Gave up after 12 s waiting for the migrate Job to sync ClickHouse's schema for 18.4.0: starting anyway",
    );
  });

  test("with no time left - DATABASE_MIGRATION_WAIT_TIMEOUT_MS 0, or spent on the schema - it does not wait", async () => {
    await ClickhouseSchemaSyncWait.waitForSync(
      fakeDatabase([{ running: 1, synced: 0 }]).dataSource,
      { ...POLICY, timeoutInMs: 0 },
      "18.4.0",
    );

    expect(sleeps).toEqual([]);
    expect(String(warn.mock.calls[0]?.[0])).toContain(
      "Not waiting for the migrate Job to sync ClickHouse's schema for 18.4.0",
    );
  });

  test("a read that fails starts it, saying so: never a reason not to start", async () => {
    const database: Database = fakeDatabase([{ running: 1, synced: 0 }]);

    database.fails = true;

    await expect(
      ClickhouseSchemaSyncWait.waitForSync(
        database.dataSource,
        POLICY,
        "18.4.0",
      ),
    ).resolves.toBeUndefined();
    expect(sleeps).toEqual([]);
    expect(String(warn.mock.calls[0]?.[0])).toContain(
      "Connection terminated unexpectedly",
    );
  });
});
