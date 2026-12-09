import { MigrationRunRecorder } from "../../../../Server/Utils/Database/MigrationRunRecorder";
import logger from "../../../../Server/Utils/Logger";
import {
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunStatus,
} from "../../../../Types/Database/MigrationRun";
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
 * THE ROW OF A RUN OF THE MIGRATIONS (#12883).
 *
 * The migrate Job, or a process that migrates as it starts, keeps a row of
 * MigrationRun up to date, so the old release's pods can say during an
 * upgrade how far the new release's migrations are, and when they failed or
 * stopped. The database is a stand-in that answers the recorder's three
 * statements; the clock and the timers are Jest's.
 */

const HEARTBEAT_MS: number = 15 * 1000;

// One write of a run, by the UPSERT's parameters.
interface RunWrite {
  id: string;
  appVersion: string;
  runner: string;
  hostName: string | null;
  status: string;
  phase: string | null;
  migrationName: string | null;
  migrationIndex: number | null;
  migrationTotal: number | null;
  errorMessage: string | null;
}

interface FakeDatabase {
  dataSource: DataSource;
  statements: Array<string>;
  writes: Array<RunWrite>;
  hasTable: boolean;
  failsWrites: boolean;
}

function fakeDatabase(): FakeDatabase {
  const database: FakeDatabase = {
    statements: [],
    writes: [],
    hasTable: true,
    failsWrites: false,
  } as unknown as FakeDatabase;

  database.dataSource = {
    isInitialized: true,
    query: async (
      sql: string,
      parameters?: Array<unknown>,
    ): Promise<Array<unknown>> => {
      database.statements.push(sql);

      if (sql.includes("to_regclass")) {
        return [{ exists: database.hasTable }];
      }

      if (sql.startsWith('INSERT INTO "MigrationRun"')) {
        if (database.failsWrites) {
          throw new Error('relation "MigrationRun" is read-only');
        }

        const values: Array<unknown> = parameters || [];

        database.writes.push({
          id: values[0] as string,
          appVersion: values[1] as string,
          runner: values[2] as string,
          hostName: values[3] as string | null,
          status: values[4] as string,
          phase: values[5] as string | null,
          migrationName: values[6] as string | null,
          migrationIndex: values[7] as number | null,
          migrationTotal: values[8] as number | null,
          errorMessage: values[9] as string | null,
        });
        return [];
      }

      if (sql.startsWith('DELETE FROM "MigrationRun"')) {
        return [];
      }

      throw new Error(`Unexpected statement: ${sql}`);
    },
  } as unknown as DataSource;

  return database;
}

function lastWrite(database: FakeDatabase): RunWrite {
  const write: RunWrite | undefined =
    database.writes[database.writes.length - 1];

  if (!write) {
    throw new Error("The run was never written.");
  }

  return write;
}

function lookups(database: FakeDatabase): number {
  return database.statements.filter((sql: string): boolean => {
    return sql.includes("to_regclass");
  }).length;
}

function newRecorder(): MigrationRunRecorder {
  return new MigrationRunRecorder({
    hostName: "oneuptime-migrate-7-x2k4p",
    appVersion: "18.4.0",
  });
}

let warn: SpyInstance<typeof logger.warn>;

beforeEach(() => {
  jest.useFakeTimers({ now: Date.parse("2026-12-04T10:00:00.000Z") });
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {});
});

afterEach(() => {
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("the migrate Job's run", () => {
  test("is one row through every step, on the migration it is on, done once they are all through", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    recorder.beginJob();

    const schema: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    recorder.migrationStarted({
      name: "AddFooIndex1809270000000",
      index: 12,
      total: 31,
    });
    await recorder.flush();

    expect(schema.ownsRun).toBe(false);
    expect(lastWrite(database)).toEqual({
      id: expect.any(String),
      appVersion: "18.4.0",
      runner: MigrationRunRunner.MigrateJob,
      hostName: "oneuptime-migrate-7-x2k4p",
      status: MigrationRunStatus.Running,
      phase: MigrationRunPhase.PostgresSchema,
      migrationName: "AddFooIndex1809270000000",
      migrationIndex: 12,
      migrationTotal: 31,
      errorMessage: null,
    });

    await recorder.endStep(schema);
    recorder.enterPhase(MigrationRunPhase.ClickhouseSchema);
    await recorder.flush();

    // Between two steps the Job is on no migration, and not done.
    expect(lastWrite(database)).toMatchObject({
      status: MigrationRunStatus.Running,
      phase: MigrationRunPhase.ClickhouseSchema,
      migrationName: null,
      migrationIndex: null,
      migrationTotal: null,
    });

    recorder.enterPhase(MigrationRunPhase.DataMigration);

    const data: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.DataMigration,
      dataSource: database.dataSource,
    });

    recorder.migrationStarted({
      name: "MigrateMonitorThing",
      index: 1,
      total: 2,
    });
    await recorder.flush();

    expect(lastWrite(database)).toMatchObject({
      status: MigrationRunStatus.Running,
      phase: MigrationRunPhase.DataMigration,
      migrationName: "MigrateMonitorThing",
      migrationIndex: 1,
      migrationTotal: 2,
    });

    await recorder.endStep(data);
    recorder.enterPhase(MigrationRunPhase.StartupMigration);
    await recorder.finishJob();

    expect(lastWrite(database)).toMatchObject({
      status: MigrationRunStatus.Done,
      phase: MigrationRunPhase.StartupMigration,
      migrationName: null,
    });
    expect(
      new Set(
        database.writes.map((write: RunWrite): string => {
          return write.id;
        }),
      ).size,
    ).toBe(1);
  });

  test("a failure is written at once, with the migration it was on and its error without credentials", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    recorder.beginJob();
    recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });
    recorder.migrationStarted({
      name: "AddFoo1809270000000",
      index: 3,
      total: 4,
    });

    await recorder.fail(
      new Error(
        'column "foo" of relation "Monitor" already exists (postgres://oneuptime:hunter2@postgres:5432/oneuptimedb)',
      ),
    );

    const failed: RunWrite = lastWrite(database);

    expect(failed).toMatchObject({
      status: MigrationRunStatus.Failed,
      phase: MigrationRunPhase.PostgresSchema,
      migrationName: "AddFoo1809270000000",
      migrationIndex: 3,
      migrationTotal: 4,
    });
    expect(failed.errorMessage).toContain(
      'column "foo" of relation "Monitor" already exists',
    );
    expect(failed.errorMessage).not.toContain("hunter2");

    // The Job's own catch says it again: the first error is kept.
    const writes: number = database.writes.length;

    await recorder.fail(new Error("Migrate failed"));
    await recorder.finishJob();
    await recorder.flush();

    expect(database.writes).toHaveLength(writes);
  });

  test("a step tried again carries on with the run it failed in, running again", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    recorder.beginJob();
    recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });
    await recorder.fail(new Error("canceling statement due to lock timeout"));

    const failed: RunWrite = lastWrite(database);

    recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });
    await recorder.flush();

    expect(lastWrite(database)).toMatchObject({
      id: failed.id,
      status: MigrationRunStatus.Running,
      errorMessage: null,
    });
  });

  /*
   * #13116: the Job's check refuses an upgrade that skips a major version
   * before any pool is connected, so nothing was written: OneUptime Health
   * never said the upgrade stopped. The refusal is the run's failure now,
   * in MajorVersionCheck, through the connection the check hands over.
   */
  test("a refusal to skip a major version is written at once, through the connection the check hands over, as a run that failed before any step", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    recorder.beginJob();
    // Nothing is written before a step hands over a connection.
    jest.advanceTimersByTime(HEARTBEAT_MS * 2);
    await recorder.flush();
    expect(database.statements).toEqual([]);

    await recorder.refuseUpgrade({
      error: new Error(
        "Refusing to skip multiple major versions in one upgrade: this installation's database is migrated to OneUptime 16.2.0, and this is 18.4.0. (postgres://oneuptime:hunter2@postgres:5432/oneuptimedb)",
      ),
      dataSource: database.dataSource,
    });

    expect(database.writes).toHaveLength(1);
    expect(lastWrite(database)).toEqual({
      id: expect.any(String),
      appVersion: "18.4.0",
      runner: MigrationRunRunner.MigrateJob,
      hostName: "oneuptime-migrate-7-x2k4p",
      status: MigrationRunStatus.Failed,
      phase: MigrationRunPhase.MajorVersionCheck,
      migrationName: null,
      migrationIndex: null,
      migrationTotal: null,
      errorMessage: expect.stringContaining(
        "Refusing to skip multiple major versions in one upgrade",
      ),
    });
    expect(lastWrite(database).errorMessage).not.toContain("hunter2");

    // The Job's own catch says it again: the refusal is kept, and no heartbeat follows.
    await recorder.fail(new Error("Migrate failed"));
    jest.advanceTimersByTime(HEARTBEAT_MS * 2);
    await recorder.flush();

    expect(database.writes).toHaveLength(1);
  });

  test("a refusal writes nothing outside the migrate Job's run, nor once it ended", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    // No run begun.
    await recorder.refuseUpgrade({
      error: new Error("Refusing to skip multiple major versions"),
      dataSource: database.dataSource,
    });
    expect(database.statements).toEqual([]);

    // A process that migrates as it starts never makes the check.
    const step: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    await recorder.refuseUpgrade({
      error: new Error("Refusing to skip multiple major versions"),
      dataSource: database.dataSource,
    });
    await recorder.endStep(step);

    // A Job whose run is done.
    recorder.beginJob();
    await recorder.finishJob();
    await recorder.refuseUpgrade({
      error: new Error("Refusing to skip multiple major versions"),
      dataSource: database.dataSource,
    });
    await recorder.flush();

    expect(
      database.writes.filter((write: RunWrite): boolean => {
        return write.phase === MigrationRunPhase.MajorVersionCheck;
      }),
    ).toEqual([]);
  });
});

describe("a process that migrates as it starts", () => {
  test("writes a run of its own for each step with migrations to apply, done when the step is", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    const schema: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    recorder.migrationStarted({
      name: "AddFooIndex1809270000000",
      index: 1,
      total: 1,
    });
    await recorder.endStep(schema);

    const schemaRun: RunWrite = lastWrite(database);

    const data: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.DataMigration,
      dataSource: database.dataSource,
    });

    await recorder.endStep(data);

    const dataRun: RunWrite = lastWrite(database);

    expect(schema.ownsRun).toBe(true);
    expect(data.ownsRun).toBe(true);
    expect(schemaRun).toMatchObject({
      runner: MigrationRunRunner.AppBoot,
      status: MigrationRunStatus.Done,
      phase: MigrationRunPhase.PostgresSchema,
      migrationName: null,
    });
    expect(dataRun).toMatchObject({
      runner: MigrationRunRunner.AppBoot,
      status: MigrationRunStatus.Done,
      phase: MigrationRunPhase.DataMigration,
    });
    expect(dataRun.id).not.toBe(schemaRun.id);
  });

  test("writes nothing for the Job's steps: restarting the old release never hides a newer release's run", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    recorder.useDataSource(database.dataSource);
    recorder.enterPhase(MigrationRunPhase.ClickhouseSchema);
    recorder.enterPhase(MigrationRunPhase.StartupMigration);
    await recorder.finishJob();
    await recorder.flush();
    jest.advanceTimersByTime(4 * HEARTBEAT_MS);
    await recorder.flush();

    expect(database.statements).toEqual([]);
  });
});

describe("how the run is written", () => {
  test("a heartbeat every 15 seconds while it runs, and none once it ends", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();
    const step: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    await recorder.flush();

    const begun: number = database.writes.length;

    jest.advanceTimersByTime(3 * HEARTBEAT_MS);
    await recorder.flush();

    expect(database.writes).toHaveLength(begun + 3);

    await recorder.endStep(step);

    const ended: number = database.writes.length;

    jest.advanceTimersByTime(4 * HEARTBEAT_MS);
    await recorder.flush();

    expect(database.writes).toHaveLength(ended);
  });

  test("migrations that start within a second are one write, with the last of them", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });
    await recorder.flush();

    const begun: number = database.writes.length;

    for (const [index, name] of [
      "AddFirst1809270000000",
      "AddSecond1809270010000",
      "AddThird1809270020000",
    ].entries()) {
      recorder.migrationStarted({ name: name, index: index + 1, total: 3 });
    }

    jest.advanceTimersByTime(1000);
    await recorder.flush();

    expect(database.writes).toHaveLength(begun + 1);
    expect(lastWrite(database)).toMatchObject({
      migrationName: "AddThird1809270020000",
      migrationIndex: 3,
      migrationTotal: 3,
    });
  });

  test("nothing until MigrationRun exists, looked for at most once a heartbeat meanwhile", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    database.hasTable = false;

    recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    for (let index: number = 1; index <= 5; index++) {
      recorder.migrationStarted({
        name: `AddThing${index}`,
        index: index,
        total: 400,
      });
      await recorder.flush();
    }

    expect(database.writes).toEqual([]);
    expect(lookups(database)).toBe(1);

    // Its own migration has run meanwhile.
    database.hasTable = true;
    jest.advanceTimersByTime(HEARTBEAT_MS);
    await recorder.flush();

    expect(lookups(database)).toBe(2);
    expect(lastWrite(database)).toMatchObject({
      migrationName: "AddThing5",
      migrationIndex: 5,
      migrationTotal: 400,
    });
  });

  test("runs older than 30 days are deleted once, after the first write", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();
    const step: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    recorder.migrationStarted({ name: "AddThing", index: 1, total: 1 });
    await recorder.flush();
    await recorder.endStep(step);

    expect(
      database.statements.filter((sql: string): boolean => {
        return sql.startsWith('DELETE FROM "MigrationRun"');
      }),
    ).toEqual([
      `DELETE FROM "MigrationRun" WHERE "startedAt" < now() - interval '30 days'`,
    ]);
  });

  test("a write that fails never fails the migration, and is said once", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    database.failsWrites = true;

    const step: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    recorder.migrationStarted({ name: "AddThing", index: 1, total: 2 });
    await expect(recorder.flush()).resolves.toBeUndefined();
    recorder.migrationStarted({ name: "AddOtherThing", index: 2, total: 2 });
    jest.advanceTimersByTime(2 * HEARTBEAT_MS);
    await expect(recorder.endStep(step)).resolves.toBeUndefined();

    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain(
      'Could not write how the migrations go to MigrationRun, so OneUptime Health cannot say it: relation "MigrationRun" is read-only',
    );
  });

  test("a pool that is not connected is not written through", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = newRecorder();

    (
      database.dataSource as unknown as { isInitialized: boolean }
    ).isInitialized = false;

    const step: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database.dataSource,
    });

    await recorder.fail(new Error("connect ECONNREFUSED 10.0.0.12:5432"));
    await recorder.endStep(step);

    expect(database.statements).toEqual([]);
  });

  test("each value fits its column", async () => {
    const database: FakeDatabase = fakeDatabase();
    const recorder: MigrationRunRecorder = new MigrationRunRecorder({
      hostName: "h".repeat(140),
      appVersion: "18.4.0",
    });

    recorder.beginStep({
      phase: MigrationRunPhase.DataMigration,
      dataSource: database.dataSource,
    });
    recorder.migrationStarted({
      name: "M".repeat(700),
      index: -1,
      total: 2.5,
    });
    await recorder.fail(new Error("x".repeat(20000)));

    const failed: RunWrite = lastWrite(database);

    expect(failed.hostName).toHaveLength(100);
    expect(failed.migrationName).toHaveLength(500);
    expect(failed.migrationIndex).toBeNull();
    expect(failed.migrationTotal).toBeNull();
    expect(failed.errorMessage).toHaveLength(10000);
  });
});
