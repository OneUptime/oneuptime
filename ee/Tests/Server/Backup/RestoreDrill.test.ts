import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

jest.mock("Common/Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("Common/Tests/Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "Common/Tests/Server/Enterprise/TestBillingFlag",
    ) as typeof import("Common/Tests/Server/Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

import BackupRunner from "../../../Server/Backup/BackupRunner";
import RestoreDrill, {
  compareRestoredCounts,
  readRestoreDrillState,
} from "../../../Server/Backup/RestoreDrill";
import BackupRun from "Common/Models/DatabaseModels/BackupRun";
import EnterpriseFeature from "Common/Server/Enterprise/EnterpriseFeature";
import {
  BACKUP_DRILL_RESTORE_SECONDS_KEY,
  readBackupDrillCouldNotRun,
} from "Common/Types/Backup/BackupRestoreChecks";
import {
  BackupRunKind,
  BackupRunStatus,
  BackupRunTrigger,
  BackupStepKey,
  BackupStepStatus,
} from "Common/Types/Backup/BackupRunTypes";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  installFakeEnterpriseModuleWithFeatures,
  uninstallEnterpriseModule,
} from "Common/Tests/Server/Enterprise/FakeEnterpriseModule";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";
import { StoredRow } from "Common/Tests/Server/TestingUtils/InMemoryRepository";
import {
  BackupTables,
  runRow,
  silenceLogger,
  stepOf,
  stepStatuses,
  useBackupTables,
} from "./Fakes/BackupTestBed";
import {
  FakeClickhouseEngine,
  FakePostgresEngine,
} from "./Fakes/FakeBackupEngines";
import MemoryBackupStorage from "./Fakes/MemoryBackupStorage";

/*
 * THE WEEKLY RESTORE DRILL (#12907), STEP BY STEP: backups made by the real
 * BackupRunner, then the real RestoreDrill - its run recorder and preview on
 * the real services, the databases modelled behind their engines' methods
 * (Fakes/FakeBackupEngines).
 *
 *   - a drill restores the newest backup into scratch databases beside the
 *     live ones, checks what came back, drops them and keeps how long the
 *     restores took; nothing OneUptime uses is touched;
 *   - a dump cut short after its table of contents passes the backup's own
 *     check (pg_restore --list), and fails the drill with pg_restore's
 *     words;
 *   - ClickHouse is restored only when its disk has room, and says so when
 *     it has not;
 *   - a drill that fails, is cancelled or stops half way leaves no scratch
 *     database behind, and only a failure is emailed.
 */

const NOW: Date = new Date("2026-10-25T02:00:00.000Z");

describe("RestoreDrill", () => {
  let tables: BackupTables;
  let storage: MemoryBackupStorage;
  let postgres: FakePostgresEngine;
  let clickhouse: FakeClickhouseEngine;
  let backupRunner: BackupRunner;
  let drill: RestoreDrill;
  let failures: Array<string>;

  beforeEach(() => {
    silenceLogger();
    setTestBillingEnabled(false);
    installFakeEnterpriseModuleWithFeatures([EnterpriseFeature.Backups]);

    tables = useBackupTables();
    storage = new MemoryBackupStorage();
    postgres = new FakePostgresEngine();
    clickhouse = new FakeClickhouseEngine(storage);
    failures = [];

    backupRunner = new BackupRunner({
      postgres: postgres.asEngine(),
      clickhouse: clickhouse.asEngine(),
      createStorage: () => {
        return storage;
      },
      now: (): Date => {
        return NOW;
      },
    });
    drill = new RestoreDrill({
      backupRunner,
      now: (): Date => {
        return NOW;
      },
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
    uninstallEnterpriseModule();
  });

  function toRun(row: StoredRow): BackupRun {
    const run: BackupRun = new BackupRun(new ObjectID(String(row["_id"])));
    run.kind = row["kind"] as BackupRunKind;
    run.trigger = row["trigger"] as BackupRunTrigger;
    run.status = row["status"] as BackupRunStatus;
    run.includesPostgres = row["includesPostgres"] as boolean;
    run.includesClickhouse = row["includesClickhouse"] as boolean;
    run.runnerState = (row["runnerState"] as JSONObject) || {};

    if (row["cancelRequestedAt"]) {
      run.cancelRequestedAt = row["cancelRequestedAt"] as Date;
    }

    return run;
  }

  // A backup made by the real runner, started at `startedAt`.
  async function backUp(startedAt: Date = NOW): Promise<StoredRow> {
    const row: StoredRow = runRow({
      trigger: BackupRunTrigger.Scheduled,
      createdAt: startedAt,
    });
    tables.runs.rows.push(row);

    const runner: BackupRunner = new BackupRunner({
      postgres: postgres.asEngine(),
      clickhouse: clickhouse.asEngine(),
      createStorage: () => {
        return storage;
      },
      now: (): Date => {
        return startedAt;
      },
    });

    expect(await runner.run({ run: toRun(row) })).not.toBeNull();

    // What the drill calls, alone.
    postgres.calls.length = 0;
    clickhouse.calls.length = 0;

    return tables.runs.get(new ObjectID(String(row["_id"])))!;
  }

  function queueDrill(overrides: StoredRow = {}): BackupRun {
    const row: StoredRow = runRow({
      kind: BackupRunKind.Drill,
      trigger: BackupRunTrigger.Scheduled,
      ...overrides,
    });
    tables.runs.rows.push(row);

    return toRun(row);
  }

  async function runDrill(
    run: BackupRun,
    signal?: AbortSignal | undefined,
  ): Promise<StoredRow> {
    await drill.run({
      run,
      signal,
      onFailure: async (error: string): Promise<void> => {
        failures.push(error);
      },
    });

    return tables.runs.get(run.id!)!;
  }

  function postgresNames(): Array<string> {
    return Array.from(postgres.databases.keys()).sort();
  }

  function clickhouseNames(): Array<string> {
    return Array.from(clickhouse.databases.keys()).sort();
  }

  describe("a drill that passes", () => {
    test("restores the newest backup into scratch databases, checks them, drops them, and keeps how long the restores took", async () => {
      const backup: StoredRow = await backUp();
      const row: StoredRow = await runDrill(queueDrill());

      expect(row["status"]).toBe(BackupRunStatus.Succeeded);
      expect(stepStatuses(row)).toEqual([
        "check-backup: succeeded",
        "restore-postgres: succeeded",
        "restore-clickhouse: succeeded",
        "clean-up: succeeded",
      ]);
      expect(String(row["restoredBackupRunId"])).toBe(String(backup["_id"]));
      expect(row["name"]).toBe(backup["name"]);
      expect(stepOf(row, BackupStepKey.RestorePostgres)?.message).toBe(
        "The restored copy holds 2 projects, 1 user, 3 monitors, 1 status page.",
      );
      expect(stepOf(row, BackupStepKey.RestoreClickhouse)?.message).toBe(
        "The restored copy holds 20 tables and 100000 rows.",
      );
      expect(
        (row["runnerState"] as JSONObject)[BACKUP_DRILL_RESTORE_SECONDS_KEY],
      ).toBe(0);
      expect(failures).toEqual([]);
    });

    test("restores beside the live data, never over it, and leaves no scratch database", async () => {
      await backUp();
      postgres.live()["Project"]!.push({ name: "Made after the backup" });

      await runDrill(queueDrill());

      // Each scratch database was made beside the live one.
      expect(postgres.calls).toContain("createDatabase");
      expect(clickhouse.calls).toContain("startRestore");
      expect(postgres.calls).not.toContain("switchOver");
      expect(clickhouse.calls).not.toContain("renameDatabase");

      expect(postgresNames()).toEqual(["oneuptimedb"]);
      expect(clickhouseNames()).toEqual(["oneuptime"]);
      expect(
        (postgres.live()["Project"] || []).map(
          (project: Record<string, unknown>): unknown => {
            return project["name"];
          },
        ),
      ).toEqual(["Acme", "Globex", "Made after the backup"]);
      expect(clickhouse.databases.get("oneuptime")).toEqual({
        rows: 100000,
        views: 3,
        tables: 20,
      });
    });

    test("restores the newest backup that succeeded", async () => {
      await backUp(new Date("2026-10-23T02:00:00.000Z"));
      const newest: StoredRow = await backUp(
        new Date("2026-10-24T02:00:00.000Z"),
      );

      const row: StoredRow = await runDrill(queueDrill());

      expect(String(row["restoredBackupRunId"])).toBe(String(newest["_id"]));
    });

    test("a backup without ClickHouse restores PostgreSQL alone, and says ClickHouse was not in it", async () => {
      tables.settings.rows[0]!["includesClickhouse"] = false;
      const backup: StoredRow = runRow({
        trigger: BackupRunTrigger.Scheduled,
        includesClickhouse: false,
      });
      tables.runs.rows.push(backup);
      await backupRunner.run({ run: toRun(backup) });

      const row: StoredRow = await runDrill(
        queueDrill({ includesClickhouse: false }),
      );

      expect(row["status"]).toBe(BackupRunStatus.Succeeded);
      expect(stepOf(row, BackupStepKey.RestoreClickhouse)).toMatchObject({
        status: BackupStepStatus.Skipped,
        message: "The backup holds no ClickHouse telemetry.",
      });
    });
  });

  describe("a dump that does not restore", () => {
    test("one cut short after its table of contents passes the backup's check, and fails the drill with pg_restore's words; nothing is left behind", async () => {
      // pg_dump stopped early, and nothing noticed: the archive ends half way through its data.
      postgres.dumpCutAfterBytes = 120;
      const backup: StoredRow = await backUp();

      // The backup's own check, pg_restore --list, reads the table of contents alone.
      expect(backup["status"]).toBe(BackupRunStatus.Succeeded);
      expect(stepOf(backup, BackupStepKey.VerifyBackup)?.status).toBe(
        BackupStepStatus.Succeeded,
      );

      const row: StoredRow = await runDrill(queueDrill());

      expect(row["status"]).toBe(BackupRunStatus.Failed);
      expect(stepOf(row, BackupStepKey.RestorePostgres)?.status).toBe(
        BackupStepStatus.Failed,
      );
      expect(row["error"]).toBe(
        "The newest backup did not restore: pg_restore failed: pg_restore: error: could not read from input file: end of file. Its scratch databases were dropped; nothing OneUptime uses was changed.",
      );
      expect(postgresNames()).toEqual(["oneuptimedb"]);
      expect(clickhouseNames()).toEqual(["oneuptime"]);
      // It tried the backup: Server Setup says the backup did not restore.
      expect(readBackupDrillCouldNotRun(row["runnerState"])).toBe(false);
      // Emailed, as a restore that fails is.
      expect(failures).toEqual([row["error"]]);
    });

    test("one that restores without its data fails, and says what the backup held", async () => {
      await backUp();
      const restoreInto: typeof postgres.restoreInto =
        postgres.restoreInto.bind(postgres);
      jest
        .spyOn(postgres, "restoreInto")
        .mockImplementation(
          async (
            data: Parameters<typeof postgres.restoreInto>[0],
          ): ReturnType<typeof postgres.restoreInto> => {
            const restored: Awaited<ReturnType<typeof postgres.restoreInto>> =
              await restoreInto(data);
            postgres.databases.get(data.database)!["Project"] = [];
            return restored;
          },
        );

      const row: StoredRow = await runDrill(queueDrill());

      expect(row["status"]).toBe(BackupRunStatus.Failed);
      expect(row["error"]).toContain(
        "The PostgreSQL backup restored, but not its data: the backup held 2 projects.",
      );
      expect(postgresNames()).toEqual(["oneuptimedb"]);
    });

    test("ClickHouse's backup that RESTORE rejects fails the drill, and its scratch database is dropped", async () => {
      await backUp();
      clickhouse.failures.set(
        "startRestore",
        new Error(
          "Code: 27. DB::Exception: Cannot parse input (CANNOT_PARSE_INPUT)",
        ),
      );

      const row: StoredRow = await runDrill(queueDrill());

      expect(row["status"]).toBe(BackupRunStatus.Failed);
      expect(row["error"]).toContain(
        "The newest backup's ClickHouse telemetry did not restore: Code: 27. DB::Exception: Cannot parse input (CANNOT_PARSE_INPUT)",
      );
      expect(clickhouseNames()).toEqual(["oneuptime"]);
      expect(postgresNames()).toEqual(["oneuptimedb"]);
    });

    test("no backup at the destination yet: fails, says why, and could not run - it says nothing of a backup", async () => {
      const row: StoredRow = await runDrill(queueDrill());

      expect(row["status"]).toBe(BackupRunStatus.Failed);
      expect(stepOf(row, BackupStepKey.CheckBackup)?.status).toBe(
        BackupStepStatus.Failed,
      );
      expect(row["error"]).toBe(
        "There is no backup at the destination to restore yet. The next drill runs on the schedule. Nothing OneUptime uses was changed.",
      );
      expect(postgres.calls).not.toContain("createDatabase");
      expect(readBackupDrillCouldNotRun(row["runnerState"])).toBe(true);
    });

    test("a scratch database PostgreSQL will not make: could not run, says the user needs CREATEDB, and restores nothing", async () => {
      await backUp();
      postgres.failures.set(
        "createDatabase",
        new Error("permission denied to create database."),
      );

      const row: StoredRow = await runDrill(queueDrill());

      expect(row["status"]).toBe(BackupRunStatus.Failed);
      expect(row["error"]).toBe(
        "PostgreSQL did not make the scratch database oneuptimedb_drill_" +
          String(row["_id"]).split("-").join("").slice(0, 8) +
          " to restore into: permission denied to create database. The user OneUptime connects as needs CREATEDB. Its scratch databases were dropped; nothing OneUptime uses was changed.",
      );
      expect(postgres.calls).not.toContain("restoreInto");
      expect(readBackupDrillCouldNotRun(row["runnerState"])).toBe(true);
      expect(postgresNames()).toEqual(["oneuptimedb"]);
      // Emailed: someone has to give it CREATEDB.
      expect(failures).toEqual([row["error"]]);
    });
  });

  describe("ClickHouse's disk", () => {
    test("without room for a second copy, ClickHouse is not restored, the step says why, and PostgreSQL still proves the backup", async () => {
      // The fake's ClickHouse backup is a few hundred bytes.
      await backUp();
      clickhouse.freeSpaceInBytes = 100;

      const row: StoredRow = await runDrill(queueDrill());

      expect(row["status"]).toBe(BackupRunStatus.Succeeded);
      expect(stepOf(row, BackupStepKey.RestoreClickhouse)).toMatchObject({
        status: BackupStepStatus.Skipped,
      });
      expect(stepOf(row, BackupStepKey.RestoreClickhouse)?.message).toMatch(
        /^Not restored: ClickHouse has 100 bytes free, and restoring this backup beside the live data needs about \d+ bytes\. PostgreSQL was restored and checked\.$/,
      );
      expect(clickhouse.calls).not.toContain("startRestore");
      expect(
        readRestoreDrillState(row["runnerState"] as JSONObject)
          .clickhouseNotRestored,
      ).toBe(stepOf(row, BackupStepKey.RestoreClickhouse)?.message);
    });

    test("a free space that cannot be read is said, never taken for room", async () => {
      await backUp();
      clickhouse.failures.set(
        "getFreeSpaceInBytes",
        new Error("Code: 516. DB::Exception: default: Authentication failed"),
      );

      const row: StoredRow = await runDrill(queueDrill());

      expect(stepOf(row, BackupStepKey.RestoreClickhouse)?.message).toBe(
        "Not restored: ClickHouse's free disk space could not be read (Code: 516. DB::Exception: default: Authentication failed). PostgreSQL was restored and checked.",
      );
      expect(clickhouse.calls).not.toContain("startRestore");
    });
  });

  describe("a drill that stops", () => {
    test("cancelled by a master admin: cancelled, nothing left behind, nobody emailed", async () => {
      await backUp();

      const row: StoredRow = await runDrill(
        queueDrill({ cancelRequestedAt: NOW }),
      );

      expect(row["status"]).toBe(BackupRunStatus.Cancelled);
      // Cancelled before it made a scratch database.
      expect(row["error"]).toBe(
        "The restore drill was cancelled. Nothing OneUptime uses was changed.",
      );
      expect(postgresNames()).toEqual(["oneuptimedb"]);
      expect(failures).toEqual([]);
    });

    test("OneUptime stopping while it restores: failed as stopped, its scratch database dropped, nobody emailed", async () => {
      await backUp();
      const controller: AbortController = new AbortController();
      jest
        .spyOn(postgres, "restoreInto")
        .mockImplementation(async (): Promise<never> => {
          controller.abort();
          throw new Error("pg_restore was stopped.");
        });

      const row: StoredRow = await runDrill(queueDrill(), controller.signal);

      expect(row["status"]).toBe(BackupRunStatus.Failed);
      expect(row["error"]).toBe(
        "OneUptime stopped while the restore drill ran (it may have been restarted). Its scratch databases were dropped; nothing OneUptime uses was changed.",
      );
      expect(postgresNames()).toEqual(["oneuptimedb"]);
      // Cut short, it proves nothing of the backup.
      expect(readBackupDrillCouldNotRun(row["runnerState"])).toBe(true);
      expect(failures).toEqual([]);
    });

    test("a worker that stopped half way: the next tick drops the scratch databases its row names", async () => {
      postgres.databases.set("oneuptimedb_drill_abcdef12", {});
      clickhouse.databases.set("oneuptime_drill_abcdef12", {
        rows: 1,
        views: 0,
        tables: 1,
      });

      const message: string = await drill.recoverInterrupted(
        toRun(
          runRow({
            kind: BackupRunKind.Drill,
            status: BackupRunStatus.Running,
            runnerState: {
              postgresDatabase: "oneuptimedb_drill_abcdef12",
              clickhouseDatabase: "oneuptime_drill_abcdef12",
            },
          }),
        ),
      );

      expect(message).toBe(
        "OneUptime stopped while the restore drill ran (it may have been restarted). Its scratch databases were dropped (oneuptimedb_drill_abcdef12, oneuptime_drill_abcdef12); nothing OneUptime uses was changed. The next drill runs on the schedule.",
      );
      expect(postgresNames()).toEqual(["oneuptimedb"]);
      expect(clickhouseNames()).toEqual(["oneuptime"]);
    });
  });
});

describe("compareRestoredCounts", () => {
  test("the same counts: what the copy holds", () => {
    expect(
      compareRestoredCounts({
        restored: { projects: 2, users: 1, monitors: 3, statusPages: 1 },
        backup: { projects: 2, users: 1, monitors: 3, statusPages: 1 },
      }),
    ).toEqual({
      problem: null,
      message:
        "The restored copy holds 2 projects, 1 user, 3 monitors, 1 status page.",
    });
  });

  test("counts read just before pg_dump started may differ a little: said, never failed", () => {
    expect(
      compareRestoredCounts({
        restored: { projects: 2, users: 1, monitors: 4 },
        backup: { projects: 2, users: 1, monitors: 3 },
      }),
    ).toEqual({
      problem: null,
      message:
        "The restored copy holds 2 projects, 1 user, 4 monitors. The backup counted 3 monitors just before pg_dump started: what changed in between.",
    });
  });

  test("a kind the backup held that the copy lacks, or holds none of, did not restore", () => {
    expect(
      compareRestoredCounts({
        restored: { projects: 0, users: 1 },
        backup: { projects: 2, users: 1, monitors: 3 },
      }).problem,
    ).toBe(
      "The PostgreSQL backup restored, but not its data: the backup held 2 projects, 3 monitors. The restored copy holds 0 projects, 1 user.",
    );

    // An empty installation's backup restores as empty.
    expect(
      compareRestoredCounts({
        restored: { projects: 0 },
        backup: { projects: 0 },
      }).problem,
    ).toBeNull();
  });
});
