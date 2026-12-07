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
import {
  getBackupManifestKey,
  getBackupPostgresKey,
} from "../../../Server/Backup/BackupLayout";
import { CACHES_NOT_CLEARED_MESSAGE } from "../../../Server/Backup/BackupCaches";
import RestoreRunner, {
  readRestoreRunnerState,
  RestoreRunnerState,
} from "../../../Server/Backup/RestoreRunner";
import BackupRun from "Common/Models/DatabaseModels/BackupRun";
import EnterpriseFeature from "Common/Server/Enterprise/EnterpriseFeature";
import BackupSettingService from "Common/Server/Services/BackupSettingService";
import { BackupDestinationSettings } from "Common/Server/Utils/Backup/BackupSettings";
import { BackupFrequency } from "Common/Types/Backup/BackupSchedule";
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
  ADMIN_USER_ID,
  BACKUP_SECRET,
  BackupTables,
  FOLDER,
  MINIO_CONFIG,
  MINIO_FINGERPRINT,
  runRow,
  settingRow,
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
 * ONE RESTORE, STEP BY STEP: a backup made by the real BackupRunner, the
 * live data changed afterwards, then the real RestoreRunner - its run
 * recorder, preview and catalog sync on the real services, the databases
 * models behind their engines' methods (Fakes/FakeBackupEngines).
 *
 *   - a restore that succeeds puts the backup's data in place of the live
 *     data, PostgreSQL by a switch of two databases and ClickHouse under
 *     its own name, after a backup of the current data, and drops what it
 *     set aside only because that backup exists;
 *   - one that fails, is cancelled or stops half way leaves the live data
 *     as it was, or puts it back, and says so;
 *   - the live data is never touched before the backup was checked and
 *     the current data backed up.
 */

const NOW: Date = new Date("2026-10-24T02:00:00.000Z");

// Where this installation's backup settings (Fakes/BackupTestBed) back up to, as a run's message names it.
const OWN_LOCATION: string = "10.0.0.5:9000/oneuptime-backups/prod/";

/*
 * What a restore of a backup made at this installation's destination says
 * of its backup settings (#13068), whose credentials stay this
 * installation's (#13277).
 */
const KEPT_AS_RESTORED: string = `Kept the backup settings restored with the backup, with this installation's credentials, which just read the backup: it was made at this installation's destination, ${OWN_LOCATION}.`;

/*
 * The backup settings of another installation, production, that backs up to
 * storage of its own: what a restore of its backup brings back (#13068).
 */
const PRODUCTION_SETTING_ID: string = "4ba7b811-9dad-41d1-80b4-00c04fd43199";
const PRODUCTION_SECRET: string = "production-secret-key-9876543210";
const PRODUCTION_LOCATION: string =
  "s3.production.example.com/production-backups/prod/";

function productionSettingRow(overrides: StoredRow = {}): StoredRow {
  return settingRow({
    _id: PRODUCTION_SETTING_ID,
    config: {
      ...MINIO_CONFIG,
      endpoint: "https://s3.production.example.com",
      bucket: "production-backups",
      accessKeyId: "production-key",
    },
    secrets: JSON.stringify({ secretAccessKey: PRODUCTION_SECRET }),
    frequency: BackupFrequency.EveryHour,
    timeOfDay: "00:15",
    retentionInDays: 90,
    isDrillEnabled: true,
    nextBackupAt: new Date("2026-10-20T01:15:00.000Z"),
    nextDrillAt: new Date("2026-10-25T00:15:00.000Z"),
    ...overrides,
  });
}

describe("RestoreRunner", () => {
  let tables: BackupTables;
  let storage: MemoryBackupStorage;
  let postgres: FakePostgresEngine;
  let clickhouse: FakeClickhouseEngine;
  let backupRunner: BackupRunner;
  let restoreRunner: RestoreRunner;
  let migrations: Array<string>;
  let reconciled: number;
  let clearedCaches: number;
  // What clearing the cached permissions answers: how many went, or null with Valkey not connected.
  let cacheClearResult: number | null;
  let backup: BackupRun;

  beforeEach(async () => {
    silenceLogger();
    setTestBillingEnabled(false);
    installFakeEnterpriseModuleWithFeatures([EnterpriseFeature.Backups]);

    tables = useBackupTables();
    storage = new MemoryBackupStorage();
    postgres = new FakePostgresEngine();
    clickhouse = new FakeClickhouseEngine(storage);
    migrations = [];
    reconciled = 0;
    clearedCaches = 0;
    cacheClearResult = 4;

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
    restoreRunner = new RestoreRunner({
      backupRunner,
      migratePostgres: async (): Promise<Array<string>> => {
        return migrations;
      },
      reconcileClickhouse: async (): Promise<void> => {
        reconciled++;
        const live: { views: number } | undefined = clickhouse.databases.get(
          clickhouse.database,
        );

        if (live) {
          live.views = 3;
        }
      },
      clearCaches: async (): Promise<number | null> => {
        clearedCaches++;
        return cacheClearResult;
      },
      now: (): Date => {
        return NOW;
      },
    });

    // The backup the restores go back to.
    backup = toRun(runRow({ trigger: BackupRunTrigger.Scheduled }));
    tables.runs.rows.push(
      runRow({
        _id: backup.id!.toString(),
        trigger: BackupRunTrigger.Scheduled,
      }),
    );
    expect(await backupRunner.run({ run: backup })).not.toBeNull();

    // The live data moves on after the backup.
    postgres.live()["Project"]!.push({ name: "Made after the backup" });
    clickhouse.databases.get("oneuptime")!.rows = 150000;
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

    if (row["restoredBackupRunId"]) {
      run.restoredBackupRunId = new ObjectID(
        String(row["restoredBackupRunId"]),
      );
    }

    if (row["createdByUserId"]) {
      run.createdByUserId = new ObjectID(String(row["createdByUserId"]));
    }

    run.runnerState = (row["runnerState"] as JSONObject) || {};

    return run;
  }

  function queueRestore(overrides: StoredRow = {}): BackupRun {
    const row: StoredRow = runRow({
      kind: BackupRunKind.Restore,
      restoredBackupRunId: backup.id!.toString(),
      createdByUserId: ADMIN_USER_ID,
      runnerState: { takeBackupFirst: true },
      ...overrides,
    });
    tables.runs.rows.push(row);

    return toRun(row);
  }

  function projectNames(database: string = "oneuptimedb"): Array<string> {
    return (postgres.databases.get(database)?.["Project"] || []).map(
      (row: Record<string, unknown>): string => {
        return String(row["name"]);
      },
    );
  }

  function databaseNames(): Array<string> {
    return Array.from(postgres.databases.keys()).sort();
  }

  describe("a restore that succeeds", () => {
    test("goes through every step, and the live data is the backup's", async () => {
      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(true);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(row["status"]).toBe(BackupRunStatus.Succeeded);
      expect(stepStatuses(row)).toEqual([
        "check-backup: succeeded",
        "back-up-current-data: succeeded",
        "restore-postgres: succeeded",
        "restore-clickhouse: succeeded",
        "switch-over: succeeded",
        "upgrade-restored-data: succeeded",
        "clean-up: succeeded",
      ]);
      expect(projectNames()).toEqual(["Acme", "Globex"]);
      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(100000);
    });

    test("backs the current data up first - a backup of its own, at the destination, before anything changes", async () => {
      const restore: BackupRun = queueRestore();
      await restoreRunner.run({ run: restore });

      const safety: StoredRow | undefined = tables.runs.rows.find(
        (row: StoredRow): boolean => {
          return row["trigger"] === BackupRunTrigger.BeforeRestore;
        },
      );

      expect(safety?.["status"]).toBe(BackupRunStatus.Succeeded);
      expect(String(safety?.["_id"])).toBe(
        String(tables.runs.get(restore.id!)!["safetyBackupRunId"]),
      );

      // Its dump is the data from just before the restore.
      const dump: Buffer = storage.objects.get(
        getBackupPostgresKey(FOLDER, String(safety!["name"])),
      )!.body;

      expect(dump.toString("utf8")).toContain("Made after the backup");
      expect(
        storage.objects.has(
          getBackupManifestKey(FOLDER, String(safety!["name"])),
        ),
      ).toBe(true);
    });

    test("drops the data it set aside, because the backup of it exists", async () => {
      await restoreRunner.run({ run: queueRestore() });

      expect(databaseNames()).toEqual(["oneuptimedb"]);
      expect(Array.from(clickhouse.databases.keys())).toEqual(["oneuptime"]);
    });

    test("brings the restored data up to this release: migrations, caches, ClickHouse's tables and views", async () => {
      migrations = ["AddSomething1808000000000"];
      const restore: BackupRun = queueRestore();

      await restoreRunner.run({ run: restore });

      expect(
        stepOf(tables.runs.get(restore.id!), BackupStepKey.UpgradeRestoredData)
          ?.message,
      ).toBe(
        `Applied 1 schema migration to PostgreSQL. Cleared 4 cached permissions. ${KEPT_AS_RESTORED} ClickHouse's tables and views are up to date.`,
      );
      expect(clearedCaches).toBe(1);
      expect(reconciled).toBe(1);
      expect(clickhouse.databases.get("oneuptime")!.views).toBe(3);
    });

    test("with Valkey not connected, the step says the cached permissions were not cleared, and what clears them, not that it cleared none", async () => {
      cacheClearResult = null;
      const restore: BackupRun = queueRestore();

      await restoreRunner.run({ run: restore });

      expect(
        stepOf(tables.runs.get(restore.id!), BackupStepKey.UpgradeRestoredData)
          ?.message,
      ).toBe(
        `PostgreSQL was up to date. ${CACHES_NOT_CLEARED_MESSAGE} ${KEPT_AS_RESTORED} ClickHouse's tables and views are up to date.`,
      );
      expect(tables.runs.get(restore.id!)?.["status"]).toBe(
        BackupRunStatus.Succeeded,
      );
    });

    test("drops the materialized views of what it sets aside at once, so they never write twice", async () => {
      const dropViews: jest.SpiedFunction<
        typeof clickhouse.dropMaterializedViews
      > = jest.spyOn(clickhouse, "dropMaterializedViews");

      await restoreRunner.run({ run: queueRestore() });

      expect(dropViews).toHaveBeenCalledTimes(1);
      expect(dropViews.mock.calls[0]![0]).toMatch(
        /^oneuptime_before_restore_[0-9a-f]{8}$/,
      );
      // Before the backup's telemetry is restored under the live name.
      expect(clickhouse.calls.indexOf("dropMaterializedViews")).toBeLessThan(
        clickhouse.calls.lastIndexOf("startRestore"),
      );
    });

    test("says what the restored PostgreSQL holds", async () => {
      const restore: BackupRun = queueRestore();
      await restoreRunner.run({ run: restore });

      expect(
        stepOf(tables.runs.get(restore.id!), BackupStepKey.RestorePostgres)
          ?.message,
      ).toBe("2 projects, 1 user, 3 monitors, 1 status page");
    });

    test("writes its own row again when the restored data does not have it, keeping who started it", async () => {
      const restore: BackupRun = queueRestore();
      const switchOver: typeof postgres.switchOver =
        postgres.switchOver.bind(postgres);

      // The restored database is the backup's: this restore's row is not in it.
      jest
        .spyOn(postgres, "switchOver")
        .mockImplementation(async (data: Parameters<typeof switchOver>[0]) => {
          await switchOver(data);
          tables.runs.rows.splice(
            tables.runs.rows.findIndex((row: StoredRow): boolean => {
              return String(row["_id"]) === restore.id!.toString();
            }),
            1,
          );
        });

      expect(await restoreRunner.run({ run: restore })).toBe(true);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(row["kind"]).toBe(BackupRunKind.Restore);
      expect(row["status"]).toBe(BackupRunStatus.Succeeded);
      expect(String(row["createdByUserId"])).toBe(ADMIN_USER_ID);
      expect(String(row["restoredBackupRunId"])).toBe(backup.id!.toString());
      expect(stepStatuses(row)).toHaveLength(7);
    });

    test("without a backup of the current data, keeps what it set aside and says where", async () => {
      const restore: BackupRun = queueRestore({
        runnerState: { takeBackupFirst: false },
      });

      expect(await restoreRunner.run({ run: restore })).toBe(true);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(stepOf(row, BackupStepKey.BackUpCurrentData)).toEqual(
        expect.objectContaining({
          status: BackupStepStatus.Skipped,
          message: "Skipped by the master admin who started the restore.",
        }),
      );
      expect(stepOf(row, BackupStepKey.CleanUp)?.message).toMatch(
        /^Kept the data from before the restore, as no backup of it was taken: oneuptimedb_before_restore_[0-9a-f]{8}, oneuptime_before_restore_[0-9a-f]{8}\. Drop it once you no longer need it\.$/,
      );
      expect(databaseNames()).toHaveLength(2);
      expect(projectNames(databaseNames()[1])).toContain(
        "Made after the backup",
      );
    });

    test("PostgreSQL alone: ClickHouse is not touched", async () => {
      const restore: BackupRun = queueRestore({ includesClickhouse: false });

      expect(await restoreRunner.run({ run: restore })).toBe(true);

      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(150000);
      expect(
        stepOf(tables.runs.get(restore.id!), BackupStepKey.RestoreClickhouse)
          ?.status,
      ).toBe(BackupStepStatus.Skipped);
      expect(projectNames()).toEqual(["Acme", "Globex"]);
    });

    test("ClickHouse alone: PostgreSQL is not touched, and there is nothing to switch", async () => {
      const restore: BackupRun = queueRestore({ includesPostgres: false });

      expect(await restoreRunner.run({ run: restore })).toBe(true);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(projectNames()).toContain("Made after the backup");
      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(100000);
      expect(stepOf(row, BackupStepKey.SwitchOver)).toEqual(
        expect.objectContaining({
          status: BackupStepStatus.Skipped,
          message: "Only ClickHouse was restored: nothing to switch.",
        }),
      );
      expect(clearedCaches).toBe(0);
    });
  });

  describe("a restore that does not finish", () => {
    test("when pg_restore fails: the live data is untouched, what it made is dropped, and it says why", async () => {
      postgres.failures.set(
        "restoreInto",
        new Error(
          "pg_restore failed: pg_restore: error: could not execute query: ERROR: out of memory.",
        ),
      );
      const failures: Array<string> = [];
      const restore: BackupRun = queueRestore();

      expect(
        await restoreRunner.run({
          run: restore,
          onFailure: async (error: string) => {
            failures.push(error);
          },
        }),
      ).toBe(false);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(row["status"]).toBe(BackupRunStatus.Failed);
      expect(row["error"]).toContain("out of memory");
      expect(projectNames()).toContain("Made after the backup");
      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(150000);
      expect(databaseNames()).toEqual(["oneuptimedb"]);
      expect(failures).toEqual([row["error"]]);
    });

    test("when the dump does not match its checksum: nothing is restored", async () => {
      const name: string = String(tables.runs.get(backup.id!)!["name"]);
      const key: string = getBackupPostgresKey(FOLDER, name);
      const stored: Buffer = storage.objects.get(key)!.body;

      // Changed at the destination after the backup, at the same size.
      storage.write(
        key,
        Buffer.from(stored.toString("utf8").split("Acme").join("Acmf")),
      );

      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(false);
      expect(tables.runs.get(restore.id!)!["error"]).toContain(
        "The PostgreSQL dump at the destination does not match the checksum it was written with",
      );
      expect(projectNames()).toContain("Made after the backup");
      expect(databaseNames()).toEqual(["oneuptimedb"]);
    });

    test("when ClickHouse's restore fails: the telemetry set aside is put back, views and all", async () => {
      const startRestore: typeof clickhouse.startRestore =
        clickhouse.startRestore.bind(clickhouse);

      jest
        .spyOn(clickhouse, "startRestore")
        .mockImplementation(
          async (data: Parameters<typeof startRestore>[0]) => {
            if (!data.structureOnly) {
              clickhouse.nextOperationError =
                "Code: 243. DB::Exception: Cannot reserve 1.00 MiB, not enough space (NOT_ENOUGH_SPACE)";
            }

            await startRestore(data);
          },
        );

      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(false);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(row["error"]).toContain("not enough space");
      expect(row["error"]).toContain(
        "ClickHouse's data from before the restore was put back.",
      );
      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(150000);
      expect(clickhouse.databases.get("oneuptime")!.views).toBe(3);
      expect(Array.from(clickhouse.databases.keys())).toEqual(["oneuptime"]);
      expect(projectNames()).toContain("Made after the backup");
      expect(databaseNames()).toEqual(["oneuptimedb"]);
    });

    test("when the switch fails: ClickHouse is put back, and PostgreSQL stays as it was", async () => {
      postgres.failures.set(
        "switchOver",
        new Error(
          "Could not switch to the restored database: Connections to oneuptimedb did not close within 15 seconds. The current database was kept.",
        ),
      );

      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(false);

      expect(tables.runs.get(restore.id!)!["error"]).toContain(
        "did not close within 15 seconds",
      );
      expect(projectNames()).toContain("Made after the backup");
      expect(databaseNames()).toEqual(["oneuptimedb"]);
      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(150000);
    });

    test("when the backup of the current data fails: nothing is restored", async () => {
      postgres.failures.set(
        "dump",
        new Error(
          "pg_dump failed: pg_dump: error: connection to server failed.",
        ),
      );

      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(false);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(row["error"]).toContain(
        "The backup of the current data failed, so nothing was restored:",
      );
      expect(stepOf(row, BackupStepKey.RestorePostgres)?.status).toBe(
        BackupStepStatus.Skipped,
      );
      expect(projectNames()).toContain("Made after the backup");
      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(150000);
    });

    test("when a master admin cancels before the live data is touched: cancelled, nothing changed, nobody told", async () => {
      const failures: Array<string> = [];
      const restore: BackupRun = queueRestore({ cancelRequestedAt: NOW });

      expect(
        await restoreRunner.run({
          run: restore,
          onFailure: async (error: string) => {
            failures.push(error);
          },
        }),
      ).toBe(false);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(row["status"]).toBe(BackupRunStatus.Cancelled);
      expect(row["error"]).toBe(
        "The restore was cancelled. Nothing was changed.",
      );
      expect(projectNames()).toContain("Made after the backup");
      expect(failures).toEqual([]);
    });

    test("when the backup's manifest is gone: the check says so, and nothing is touched", async () => {
      const name: string = String(tables.runs.get(backup.id!)!["name"]);
      storage.objects.delete(getBackupManifestKey(FOLDER, name));

      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(false);

      const row: StoredRow = tables.runs.get(restore.id!)!;

      expect(stepOf(row, BackupStepKey.CheckBackup)?.status).toBe(
        BackupStepStatus.Failed,
      );
      expect(row["error"]).toContain("The backup's manifest is not at");
      expect(postgres.calls).not.toContain("createDatabase");
      expect(clickhouse.calls).not.toContain("renameDatabase");
    });

    describe("a backup made with another ENCRYPTION_SECRET (#12874)", () => {
      beforeEach(() => {
        const name: string = String(tables.runs.get(backup.id!)!["name"]);
        const key: string = getBackupManifestKey(FOLDER, name);
        const manifest: JSONObject = JSON.parse(
          storage.objects.get(key)!.body.toString("utf8"),
        ) as JSONObject;

        // Encrypted with a key this installation does not have.
        manifest["encryptionCheck"] = "U2FsdGVkX19vdGhlcnNlY3JldA==";
        storage.write(key, JSON.stringify(manifest));
      });

      test("is not restored when the run was not queued acknowledging it, and nothing is touched", async () => {
        const restore: BackupRun = queueRestore();

        expect(await restoreRunner.run({ run: restore })).toBe(false);

        const row: StoredRow = tables.runs.get(restore.id!)!;

        expect(stepOf(row, BackupStepKey.CheckBackup)?.status).toBe(
          BackupStepStatus.Failed,
        );
        expect(row["error"]).toContain(
          "This backup was made with another ENCRYPTION_SECRET.",
        );
        expect(row["error"]).toContain("The restore was not acknowledged");
        expect(postgres.calls).not.toContain("createDatabase");
        expect(projectNames()).toContain("Made after the backup");
      });

      test("is restored when it was acknowledged", async () => {
        const restore: BackupRun = queueRestore({
          runnerState: {
            takeBackupFirst: true,
            acknowledgedWarnings: ["encryption-secret-differs"],
          },
        });

        expect(await restoreRunner.run({ run: restore })).toBe(true);
        expect(projectNames()).toEqual(["Acme", "Globex"]);
      });
    });

    test("when the backup row is gone: says so", async () => {
      const restore: BackupRun = queueRestore({
        restoredBackupRunId: ObjectID.generate().toString(),
      });

      expect(await restoreRunner.run({ run: restore })).toBe(false);
      expect(tables.runs.get(restore.id!)!["error"]).toBe(
        "The backup to restore no longer exists.",
      );
    });
  });

  describe("the backup settings a restore keeps (#13068)", () => {
    // The restored database is the backup's: so are the backup settings in it.
    function restoreBrings(setting: StoredRow | null): void {
      const switchOver: typeof postgres.switchOver =
        postgres.switchOver.bind(postgres);

      jest
        .spyOn(postgres, "switchOver")
        .mockImplementation(async (data: Parameters<typeof switchOver>[0]) => {
          await switchOver(data);
          tables.settings.rows.splice(
            0,
            tables.settings.rows.length,
            ...(setting ? [setting] : []),
          );
        });
    }

    async function destinationOf(
      id: string,
    ): Promise<BackupDestinationSettings> {
      return await BackupSettingService.getDestinationSettings(
        new ObjectID(id),
      );
    }

    function upgradeMessage(restore: BackupRun): string | undefined {
      return stepOf(
        tables.runs.get(restore.id!),
        BackupStepKey.UpgradeRestoredData,
      )?.message;
    }

    test("a backup made at another destination: this installation keeps its own, credentials, schedule and retention included, and says so", async () => {
      restoreBrings(productionSettingRow());
      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(true);

      // The one row of backup settings, the restored one, holds this installation's.
      expect(tables.settings.rows).toHaveLength(1);

      const kept: StoredRow = tables.settings.rows[0]!;

      expect(String(kept["_id"])).toBe(PRODUCTION_SETTING_ID);
      expect(kept["config"]).toEqual(MINIO_CONFIG);
      expect(kept["isEnabled"]).toBe(true);
      expect(kept["frequency"]).toBe(BackupFrequency.Daily);
      expect(kept["timeOfDay"]).toBe("02:00");
      expect(kept["retentionInDays"]).toBe(30);
      expect(kept["isDrillEnabled"]).toBe(false);
      expect(kept["nextDrillAt"]).toBeNull();
      expect(new Date(String(kept["nextBackupAt"])).toISOString()).toBe(
        "2026-10-25T02:00:00.000Z",
      );
      expect((await destinationOf(PRODUCTION_SETTING_ID)).secrets).toEqual({
        secretAccessKey: BACKUP_SECRET,
      });
      expect(JSON.stringify(kept)).not.toContain(PRODUCTION_SECRET);

      expect(upgradeMessage(restore)).toBe(
        `PostgreSQL was up to date. Cleared 4 cached permissions. Kept this installation's own backup settings: its backups go on to ${OWN_LOCATION}, on its own schedule and retention. The backup's settings, which back up to ${PRODUCTION_LOCATION}, were not kept. ClickHouse's tables and views are up to date.`,
      );
      expect(
        readRestoreRunnerState(
          tables.runs.get(restore.id!)!["runnerState"] as JSONObject,
        ).backupSettingsSettled,
      ).toBe(true);
    });

    /*
     * #13277: the backup was made with a key the admin rotated since, and
     * maybe revoked. The restore read it with this installation's key, so
     * that one stays; the rest comes back as the backup had it.
     */
    function sameDestinationRowWithRotatedKey(): StoredRow {
      return productionSettingRow({
        config: {
          ...MINIO_CONFIG,
          accessKeyId: "the-backups-rotated-key-id",
          region: "eu-west-1",
        },
        secrets: JSON.stringify({ secretAccessKey: "the-backups-rotated-key" }),
      });
    }

    test("a backup made at this destination keeps the settings restored with it, schedule included, with this installation's credentials", async () => {
      restoreBrings(sameDestinationRowWithRotatedKey());
      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(true);
      expect(tables.settings.rows).toHaveLength(1);

      const kept: StoredRow = tables.settings.rows[0]!;

      // The backup's schedule, retention, drill and the rest of its config.
      expect(String(kept["_id"])).toBe(PRODUCTION_SETTING_ID);
      expect(kept["frequency"]).toBe(BackupFrequency.EveryHour);
      expect(kept["retentionInDays"]).toBe(90);
      expect(kept["isDrillEnabled"]).toBe(true);
      expect(kept["config"]).toEqual({ ...MINIO_CONFIG, region: "eu-west-1" });

      // This installation's credentials: the ones that just read the backup.
      expect((kept["config"] as JSONObject)["accessKeyId"]).toBe(
        MINIO_CONFIG["accessKeyId"],
      );
      expect((await destinationOf(PRODUCTION_SETTING_ID)).secrets).toEqual({
        secretAccessKey: BACKUP_SECRET,
      });
      expect(JSON.stringify(kept)).not.toContain("the-backups-rotated-key");
      expect(upgradeMessage(restore)).toBe(
        `PostgreSQL was up to date. Cleared 4 cached permissions. ${KEPT_AS_RESTORED} ClickHouse's tables and views are up to date.`,
      );
    });

    test("a backup made at this destination: when this installation's credentials cannot be put back, the step says so and what to do", async () => {
      restoreBrings(sameDestinationRowWithRotatedKey());
      const update: typeof BackupSettingService.updateOneById =
        BackupSettingService.updateOneById.bind(BackupSettingService);

      jest
        .spyOn(BackupSettingService, "updateOneById")
        .mockImplementation(
          async (data: Parameters<typeof update>[0]): Promise<number> => {
            if ((data.data as unknown as JSONObject)["secrets"] !== undefined) {
              throw new Error("Connection terminated unexpectedly.");
            }

            return await update(data);
          },
        );

      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(true);
      expect(
        (tables.settings.rows[0]!["config"] as JSONObject)["accessKeyId"],
      ).toBe("the-backups-rotated-key-id");
      expect(upgradeMessage(restore)).toBe(
        `PostgreSQL was up to date. Cleared 4 cached permissions. Kept the backup settings restored with the backup, but could not put this installation's credentials back in them (Connection terminated unexpectedly): they hold the credentials the backup was made with. Enter the destination's credentials again in Settings > Backups before the next backup. ClickHouse's tables and views are up to date.`,
      );
    });

    test("a backup that holds no backup settings: this installation's own are written back", async () => {
      restoreBrings(null);
      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(true);
      expect(tables.settings.rows).toHaveLength(1);

      const kept: StoredRow = tables.settings.rows[0]!;

      expect(kept["config"]).toEqual(MINIO_CONFIG);
      expect(kept["frequency"]).toBe(BackupFrequency.Daily);
      expect((await destinationOf(String(kept["_id"]))).secrets).toEqual({
        secretAccessKey: BACKUP_SECRET,
      });
      expect(upgradeMessage(restore)).toContain(
        `Kept this installation's own backup settings, as the backup holds none: its backups go on to ${OWN_LOCATION}, on its own schedule and retention.`,
      );
    });

    test("when its own cannot be written back: scheduled backups are turned off, and the step says why and what to do", async () => {
      restoreBrings(productionSettingRow());
      const update: typeof BackupSettingService.updateOneById =
        BackupSettingService.updateOneById.bind(BackupSettingService);

      jest
        .spyOn(BackupSettingService, "updateOneById")
        .mockImplementation(
          async (data: Parameters<typeof update>[0]): Promise<number> => {
            if (
              (data.data as unknown as JSONObject)["destinationType"] !==
              undefined
            ) {
              throw new Error("Connection terminated unexpectedly.");
            }

            return await update(data);
          },
        );

      const restore: BackupRun = queueRestore();

      expect(await restoreRunner.run({ run: restore })).toBe(true);

      const restored: StoredRow = tables.settings.rows[0]!;

      expect(restored["isEnabled"]).toBe(false);
      expect(upgradeMessage(restore)).toBe(
        `PostgreSQL was up to date. Cleared 4 cached permissions. Could not keep this installation's own backup settings: Connection terminated unexpectedly. Scheduled backups are off: the restored backup settings back up to ${PRODUCTION_LOCATION}, the destination of the installation that made the backup. Set this installation's destination in Settings > Backups, then turn them on. ClickHouse's tables and views are up to date.`,
      );
    });

    test("a restore that fails after the switch-over turns scheduled backups off when the restored settings back up elsewhere", async () => {
      restoreBrings(productionSettingRow());
      const failing: RestoreRunner = new RestoreRunner({
        backupRunner,
        migratePostgres: async (): Promise<Array<string>> => {
          throw new Error("Migration AddSomething1808000000000 failed.");
        },
        reconcileClickhouse: async (): Promise<void> => {
          return undefined;
        },
        clearCaches: async (): Promise<number | null> => {
          return 0;
        },
        now: (): Date => {
          return NOW;
        },
      });
      const restore: BackupRun = queueRestore();

      expect(await failing.run({ run: restore })).toBe(false);
      expect(tables.settings.rows[0]!["isEnabled"]).toBe(false);
      expect(tables.runs.get(restore.id!)!["error"]).toBe(
        `Migration AddSomething1808000000000 failed. Scheduled backups are off: the restored backup settings back up to ${PRODUCTION_LOCATION}, the destination of the installation that made the backup. Set this installation's destination in Settings > Backups, then turn them on.`,
      );
    });

    test("a restore that fails after the switch-over leaves settings that back up where the backup was read from as they are", async () => {
      const failing: RestoreRunner = new RestoreRunner({
        backupRunner,
        migratePostgres: async (): Promise<Array<string>> => {
          throw new Error("Migration AddSomething1808000000000 failed.");
        },
        now: (): Date => {
          return NOW;
        },
      });
      const restore: BackupRun = queueRestore();

      expect(await failing.run({ run: restore })).toBe(false);
      expect(tables.settings.rows[0]!["isEnabled"]).toBe(true);
      expect(tables.runs.get(restore.id!)!["error"]).toBe(
        "Migration AddSomething1808000000000 failed.",
      );
    });

    test("a restore whose worker stopped after the switch-over, before it settled them: scheduled backups are turned off when they back up elsewhere", async () => {
      tables.settings.rows.splice(0, 1, productionSettingRow());

      const run: BackupRun = new BackupRun(ObjectID.generate());
      run.destinationFingerprint = MINIO_FINGERPRINT;
      run.runnerState = {
        postgresSetAsideDatabase: "oneuptimedb_before_restore_abcdef12",
        postgresSwitched: true,
      };

      expect(await restoreRunner.recoverInterrupted(run)).toBe(
        `OneUptime stopped after the restored PostgreSQL was switched in; the rest of the restore did not run. Restart OneUptime so it brings the restored data up to this version. Scheduled backups are off: the restored backup settings back up to ${PRODUCTION_LOCATION}, the destination of the installation that made the backup. Set this installation's destination in Settings > Backups, then turn them on.`,
      );
      expect(tables.settings.rows[0]!["isEnabled"]).toBe(false);
    });

    test("a restore whose worker stopped after it settled them leaves them as they are", async () => {
      tables.settings.rows.splice(0, 1, productionSettingRow());

      const run: BackupRun = new BackupRun(ObjectID.generate());
      run.destinationFingerprint = MINIO_FINGERPRINT;
      run.runnerState = {
        postgresSetAsideDatabase: "oneuptimedb_before_restore_abcdef12",
        postgresSwitched: true,
        backupSettingsSettled: true,
      };

      expect(await restoreRunner.recoverInterrupted(run)).toBe(
        "OneUptime stopped after the restored PostgreSQL was switched in; the rest of the restore did not run. Restart OneUptime so it brings the restored data up to this version.",
      );
      expect(tables.settings.rows[0]!["isEnabled"]).toBe(true);
      expect(tables.settings.updates).toEqual([]);
    });
  });

  describe("a restore whose worker stopped", () => {
    test("is undone as far as it went: the restore database dropped, ClickHouse put back", async () => {
      postgres.databases.set("oneuptimedb_restore_abcdef12", {});
      clickhouse.databases.set("oneuptime_before_restore_abcdef12", {
        rows: 150000,
        views: 0,
        tables: 20,
      });
      clickhouse.databases.set("oneuptime", { rows: 5, views: 0, tables: 20 });

      const run: BackupRun = new BackupRun(ObjectID.generate());
      run.runnerState = {
        postgresRestoreDatabase: "oneuptimedb_restore_abcdef12",
        clickhouseSetAsideDatabase: "oneuptime_before_restore_abcdef12",
        clickhouseRestored: false,
      };

      expect(await restoreRunner.recoverInterrupted(run)).toBe(
        "OneUptime stopped while the restore ran (it may have been restarted). Nothing was changed. ClickHouse's data from before the restore was put back.",
      );
      expect(databaseNames()).toEqual(["oneuptimedb"]);
      expect(clickhouse.databases.get("oneuptime")!.rows).toBe(150000);
      expect(reconciled).toBe(1);
    });

    test("after PostgreSQL was switched in, leaves the restored data where it is, and says to restart", async () => {
      const run: BackupRun = new BackupRun(ObjectID.generate());
      run.runnerState = {
        postgresSetAsideDatabase: "oneuptimedb_before_restore_abcdef12",
        postgresSwitched: true,
      };

      expect(await restoreRunner.recoverInterrupted(run)).toBe(
        "OneUptime stopped after the restored PostgreSQL was switched in; the rest of the restore did not run. Restart OneUptime so it brings the restored data up to this version.",
      );
      expect(postgres.calls).not.toContain("dropDatabase");
    });
  });

  test("the state a run records reads back as it was written, and nothing else", () => {
    const state: RestoreRunnerState = readRestoreRunnerState({
      takeBackupFirst: true,
      // Only the warnings that need acknowledging, each once.
      acknowledgedWarnings: [
        "encryption-secret-differs",
        "older-version",
        "encryption-secret-differs",
        3,
      ],
      postgresRestoreDatabase: "db_restore_1",
      postgresSetAsideDatabase: "db_before_restore_1",
      postgresSwitched: true,
      clickhouseSetAsideDatabase: "ch_before_restore_1",
      clickhouseRestored: true,
      backupSettingsSettled: true,
      keptDatabases: ["db_before_restore_1", 7, null],
      unknown: "ignored",
    } as unknown as JSONObject);

    expect(state).toEqual({
      takeBackupFirst: true,
      acknowledgedWarnings: ["encryption-secret-differs"],
      postgresRestoreDatabase: "db_restore_1",
      postgresSetAsideDatabase: "db_before_restore_1",
      postgresSwitched: true,
      clickhouseSetAsideDatabase: "ch_before_restore_1",
      clickhouseRestored: true,
      backupSettingsSettled: true,
      keptDatabases: ["db_before_restore_1"],
    });
    expect(readRestoreRunnerState(null)).toEqual({});
    expect(readRestoreRunnerState({ takeBackupFirst: "yes" } as never)).toEqual(
      {
        takeBackupFirst: false,
        postgresSwitched: false,
        clickhouseRestored: false,
      },
    );
  });
});
