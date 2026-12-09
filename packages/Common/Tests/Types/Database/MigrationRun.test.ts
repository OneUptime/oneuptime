import MigrationRunUtil, {
  MIGRATION_RUN_STOPPED_AFTER_MS,
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunSnapshot,
  MigrationRunStatus,
} from "../../../Types/Database/MigrationRun";
import { describe, expect, test } from "@jest/globals";

/*
 * A RUN OF THE MIGRATIONS, AS EVERY BUILD READS IT (#12883).
 *
 * The old release's pods read the new release's run during an upgrade, so
 * a row, or an answer, is read strictly, and how long it has run and been
 * silent is measured by the database's clock (`readAt`), never the reader's.
 */

const READ_AT: string = "2026-12-04T12:00:00.000Z";
const MINUTE_MS: number = 60 * 1000;

function ago(ms: number): string {
  return new Date(Date.parse(READ_AT) - ms).toISOString();
}

function snapshot(
  overrides: Partial<MigrationRunSnapshot> = {},
): MigrationRunSnapshot {
  return {
    appVersion: "18.4.0",
    runner: MigrationRunRunner.MigrateJob,
    hostName: "oneuptime-migrate-7-x2k4p",
    status: MigrationRunStatus.Running,
    phase: MigrationRunPhase.PostgresSchema,
    migrationName: "AddFooIndex1809270000000",
    migrationIndex: 12,
    migrationTotal: 31,
    errorMessage: null,
    startedAt: ago(15 * MINUTE_MS),
    heartbeatAt: ago(10 * 1000),
    migrationStartedAt: ago(9 * MINUTE_MS),
    finishedAt: null,
    readAt: READ_AT,
    ...overrides,
  };
}

describe("a run, read strictly", () => {
  test("a row as Postgres hands it - its times Dates, its counts numbers - reads as the answer has it", () => {
    expect(
      MigrationRunUtil.read({
        appVersion: " 18.4.0 ",
        runner: "MigrateJob",
        hostName: "oneuptime-migrate-7-x2k4p",
        status: "Running",
        phase: "PostgresSchema",
        migrationName: "AddFooIndex1809270000000",
        migrationIndex: 12,
        migrationTotal: 31,
        errorMessage: null,
        startedAt: new Date(ago(15 * MINUTE_MS)),
        heartbeatAt: new Date(ago(10 * 1000)),
        migrationStartedAt: new Date(ago(9 * MINUTE_MS)),
        finishedAt: null,
        readAt: new Date(READ_AT),
      }),
    ).toEqual(snapshot());
  });

  test("an answer reads back as it was", () => {
    expect(
      MigrationRunUtil.read(JSON.parse(JSON.stringify(snapshot()))),
    ).toEqual(snapshot());
  });

  test("a row without its release, a runner or status it knows, or its times, is none", () => {
    for (const overrides of [
      { appVersion: " " },
      { runner: "Cron" },
      { status: "Paused" },
      { startedAt: "never" },
      { heartbeatAt: null },
      { readAt: undefined },
    ]) {
      expect({
        overrides,
        run: MigrationRunUtil.read({ ...snapshot(), ...overrides }),
      }).toEqual({ overrides, run: null });
    }

    expect(MigrationRunUtil.read(null)).toBe(null);
    expect(MigrationRunUtil.read([snapshot()])).toBe(null);
  });

  test("what it may leave out, or a later build may add, reads as unknown", () => {
    expect(
      MigrationRunUtil.read({
        ...snapshot(),
        phase: "SomeLaterStep",
        migrationIndex: -1,
        migrationTotal: 2.5,
        hostName: "",
        finishedAt: "not a date",
      }),
    ).toMatchObject({
      phase: null,
      migrationIndex: null,
      migrationTotal: null,
      hostName: null,
      finishedAt: null,
    });
  });

  test("a list keeps the runs that read, in their order", () => {
    expect(
      MigrationRunUtil.readAll([
        snapshot({ appVersion: "18.4.0" }),
        { appVersion: "18.3.0" },
        snapshot({ appVersion: "18.3.0" }),
      ]).map((run: MigrationRunSnapshot): string => {
        return run.appVersion;
      }),
    ).toEqual(["18.4.0", "18.3.0"]);
    expect(MigrationRunUtil.readAll("18.4.0")).toEqual([]);
  });
});

describe("how a run goes, by the database's clock", () => {
  test("one still marked running is stopped once it has been silent for more than 2 minutes", () => {
    expect(
      MigrationRunUtil.isStopped(
        snapshot({ heartbeatAt: ago(MIGRATION_RUN_STOPPED_AFTER_MS) }),
      ),
    ).toBe(false);
    expect(
      MigrationRunUtil.isStopped(
        snapshot({ heartbeatAt: ago(MIGRATION_RUN_STOPPED_AFTER_MS + 1) }),
      ),
    ).toBe(true);
    // One that said how it ended is never stopped.
    expect(
      MigrationRunUtil.isStopped(
        snapshot({
          status: MigrationRunStatus.Failed,
          heartbeatAt: ago(60 * MINUTE_MS),
        }),
      ),
    ).toBe(false);
  });

  test("how long the migration it is on has run, or the run between two, until it was read, went silent or ended", () => {
    expect(MigrationRunUtil.getRunningForMs(snapshot())).toBe(9 * MINUTE_MS);
    expect(
      MigrationRunUtil.getRunningForMs(
        snapshot({ migrationName: null, migrationStartedAt: null }),
      ),
    ).toBe(15 * MINUTE_MS);
    expect(
      MigrationRunUtil.getRunningForMs(
        snapshot({ heartbeatAt: ago(4 * MINUTE_MS) }),
      ),
    ).toBe(5 * MINUTE_MS);
    expect(
      MigrationRunUtil.getRunningForMs(
        snapshot({
          status: MigrationRunStatus.Failed,
          finishedAt: ago(7 * MINUTE_MS),
        }),
      ),
    ).toBe(2 * MINUTE_MS);
  });

  test("how long the whole run has run, and been silent", () => {
    expect(MigrationRunUtil.getRunForMs(snapshot())).toBe(15 * MINUTE_MS);
    expect(
      MigrationRunUtil.getRunForMs(
        snapshot({
          status: MigrationRunStatus.Done,
          finishedAt: ago(5 * MINUTE_MS),
        }),
      ),
    ).toBe(10 * MINUTE_MS);
    expect(MigrationRunUtil.getSilentForMs(snapshot())).toBe(10 * 1000);
    // A heartbeat written after the read, by a clock a little ahead, is no silence.
    expect(
      MigrationRunUtil.getSilentForMs(snapshot({ heartbeatAt: ago(-500) })),
    ).toBe(0);
  });
});
