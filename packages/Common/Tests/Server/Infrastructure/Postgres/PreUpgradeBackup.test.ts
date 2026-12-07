import PreUpgradeBackup, {
  PreUpgradeBackupDatabase,
  PreUpgradeBackupError,
  PreUpgradeBackupOptions,
  PreUpgradeBackupOutcome,
  PreUpgradeBackupResult,
  describeBackupProgress,
} from "../../../../Server/Infrastructure/Postgres/PreUpgradeBackup";
import logger from "../../../../Server/Utils/Logger";
import {
  BACKUP_LICENSE_REQUIRED_MESSAGE,
  BackupRunStatus,
  BackupStepKey,
  BackupStepStatus,
} from "../../../../Types/Backup/BackupRunTypes";
import { MigrationRunPhase } from "../../../../Types/Database/MigrationRun";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * The backup an upgrade takes before its migrations (#12908), against a
 * stand-in for PostgreSQL that answers the gate's own statements, and a
 * worker that takes the queued run as the old release's scheduler does.
 *
 * What it pins - the issue's acceptance:
 *   - with backups set up and migrations pending, a BeforeUpgrade backup is
 *     queued, and the migrations wait until it succeeded;
 *   - a backup that fails stops them with the backup's own error;
 *   - with nothing pending, or backups not set up or off, nothing is taken;
 *   - SKIP_PRE_UPGRADE_BACKUP lets them through without one;
 * and what keeps an upgrade from hanging or doubling up: a backup already
 * taken before this upgrade is used, one under way is waited for rather
 * than queued twice, a run nothing takes is withdrawn after three minutes,
 * a license that does not include backups lets them through, and the wait
 * is bounded.
 */

const MINUTE: number = 60 * 1000;
const NEWEST_MIGRATION: string =
  "AddCustomDomainCertificateNotice1809330010000";

interface FakeRun {
  id: string;
  kind: string;
  trigger: string;
  status: string;
  error: string | null;
  steps: unknown;
  createdAt: number;
  startedAt: number | null;
  heartbeatAt: number | null;
  finishedAt: number | null;
  lastMigration: string | null;
  runnerState: unknown;
  cancelRequestedAt: number | null;
}

class FakeDatabase implements PreUpgradeBackupDatabase {
  public now: number = Date.parse("2026-12-06T02:00:00.000Z");
  public hasTables: boolean = true;
  public setting: { isEnabled: boolean } | null = { isEnabled: true };
  public newestMigration: string | null = NEWEST_MIGRATION;
  public runs: Array<FakeRun> = [];
  public statements: Array<string> = [];
  public failReads: number = 0;
  // Called on every look at a run: the worker, as the scheduler would act.
  public worker: ((run: FakeRun, database: FakeDatabase) => void) | null = null;
  private nextId: number = 1;

  public addRun(data: Partial<FakeRun>): FakeRun {
    const run: FakeRun = {
      id: `run-${this.nextId++}`,
      kind: "backup",
      trigger: "before-upgrade",
      status: BackupRunStatus.Queued,
      error: null,
      steps: null,
      createdAt: this.now,
      startedAt: null,
      heartbeatAt: null,
      finishedAt: null,
      lastMigration: null,
      runnerState: null,
      cancelRequestedAt: null,
      ...data,
    };
    this.runs.push(run);
    return run;
  }

  private rowOf(run: FakeRun): Record<string, unknown> {
    const date: (ms: number | null) => Date | null = (
      ms: number | null,
    ): Date | null => {
      return ms === null ? null : new Date(ms);
    };

    return {
      id: run.id,
      status: run.status,
      error: run.error,
      steps: run.steps,
      createdAt: date(run.createdAt),
      startedAt: date(run.startedAt),
      heartbeatAt: date(run.heartbeatAt),
      finishedAt: date(run.finishedAt),
      lastMigration: run.lastMigration,
      now: new Date(this.now),
    };
  }

  public async query(
    sql: string,
    parameters?: Array<unknown>,
  ): Promise<unknown> {
    this.statements.push(sql);

    if (sql.includes(`to_regclass('"BackupSetting"')`)) {
      return [
        {
          hasSetting: this.hasTables,
          hasRun: this.hasTables,
          hasMigrations: true,
        },
      ];
    }

    if (sql.includes(`SELECT "isEnabled" FROM "BackupSetting"`)) {
      return this.setting ? [this.setting] : [];
    }

    if (sql.includes("FROM public.migrations")) {
      return this.newestMigration ? [{ name: this.newestMigration }] : [];
    }

    if (sql.includes("LIMIT 10")) {
      return this.runs
        .filter((run: FakeRun): boolean => {
          return run.kind === "backup" && run.trigger === "before-upgrade";
        })
        .sort((a: FakeRun, b: FakeRun): number => {
          return b.createdAt - a.createdAt;
        })
        .map((run: FakeRun) => {
          return this.rowOf(run);
        });
    }

    if (sql.includes(`INSERT INTO "BackupRun"`)) {
      expect(sql).toContain("'before-upgrade'");
      expect(sql).toContain("'queued'");
      const run: FakeRun = this.addRun({
        runnerState: JSON.parse(String(parameters![0])),
      });
      return [{ id: run.id }];
    }

    if (sql.includes(`"otherActivityAt"`)) {
      if (this.failReads > 0) {
        this.failReads--;
        throw new Error("Connection terminated unexpectedly");
      }

      const run: FakeRun | undefined = this.runs.find((candidate: FakeRun) => {
        return candidate.id === parameters![0];
      });

      if (!run) {
        return [];
      }

      this.worker?.(run, this);

      const others: Array<number> = this.runs
        .filter((other: FakeRun): boolean => {
          return other.id !== run.id;
        })
        .map((other: FakeRun): number => {
          return Math.max(other.heartbeatAt ?? 0, other.finishedAt ?? 0);
        })
        .filter((ms: number): boolean => {
          return ms > 0;
        });

      return [
        {
          ...this.rowOf(run),
          otherActivityAt: others.length ? new Date(Math.max(...others)) : null,
        },
      ];
    }

    if (sql.includes(`DELETE FROM "BackupRun"`)) {
      const index: number = this.runs.findIndex((run: FakeRun): boolean => {
        return (
          run.id === parameters![0] && run.status === BackupRunStatus.Queued
        );
      });

      if (index === -1) {
        return [{ withdrawn: 0 }];
      }

      this.runs.splice(index, 1);
      return [{ withdrawn: 1 }];
    }

    if (sql.includes(`SET "cancelRequestedAt"`)) {
      const run: FakeRun | undefined = this.runs.find((candidate: FakeRun) => {
        return candidate.id === parameters![0];
      });

      if (run) {
        run.cancelRequestedAt = this.now;
      }

      return [{ asked: run ? 1 : 0 }];
    }

    throw new Error(`Unexpected statement: ${sql}`);
  }
}

// A worker that takes the run on its first look, and finishes it on its `finishAt`-th.
function workerThat(data: {
  finishAt: number;
  outcome: BackupRunStatus.Succeeded | BackupRunStatus.Failed;
  error?: string;
  lastMigration?: string;
}): (run: FakeRun, database: FakeDatabase) => void {
  let looks: number = 0;

  return (run: FakeRun, database: FakeDatabase): void => {
    looks++;

    if (run.status === BackupRunStatus.Queued) {
      run.status = BackupRunStatus.Running;
      run.startedAt = database.now;
    }

    if (run.status === BackupRunStatus.Running) {
      run.heartbeatAt = database.now;
      run.steps = [
        {
          key: BackupStepKey.BackUpPostgres,
          status: BackupStepStatus.Running,
          progress: {
            doneBytes: 512 * 1024 * 1024,
            totalBytes: 2 * 1024 * 1024 * 1024,
          },
        },
      ];
    }

    if (looks >= data.finishAt) {
      run.status = data.outcome;
      run.finishedAt = database.now;
      run.error = data.error ?? null;
      run.lastMigration =
        data.outcome === BackupRunStatus.Succeeded
          ? data.lastMigration ?? NEWEST_MIGRATION
          : null;
    }
  };
}

describe("PreUpgradeBackup.takeBeforeMigrating", () => {
  let database: FakeDatabase;
  let infos: Array<string>;
  let warnings: Array<string>;
  let sleeps: Array<number>;

  const take: (
    pendingMigrations?: Array<string> | null,
    options?: PreUpgradeBackupOptions,
  ) => Promise<PreUpgradeBackupResult> = (
    pendingMigrations: Array<string> | null = ["AddFoo1809273000000"],
    options: PreUpgradeBackupOptions = {},
  ): Promise<PreUpgradeBackupResult> => {
    return PreUpgradeBackup.takeBeforeMigrating({
      database,
      pendingMigrations,
      options: {
        isSkipped: false,
        timeoutInMs: 60 * MINUTE,
        appVersion: "11.2.0",
        hostName: "ou-migrate-7",
        sleep: async (ms: number): Promise<void> => {
          sleeps.push(ms);
          database.now += ms;
        },
        now: (): number => {
          return database.now;
        },
        ...options,
      },
    });
  };

  beforeEach(() => {
    database = new FakeDatabase();
    infos = [];
    warnings = [];
    sleeps = [];
    jest.spyOn(logger, "info").mockImplementation((message: unknown) => {
      infos.push(String(message));
    });
    jest.spyOn(logger, "warn").mockImplementation((message: unknown) => {
      warnings.push(String(message));
    });
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined as never;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("with backups set up and migrations pending, the migrations wait for a BeforeUpgrade backup that succeeds", async () => {
    database.worker = workerThat({
      finishAt: 10,
      outcome: BackupRunStatus.Succeeded,
    });

    const result: PreUpgradeBackupResult = await take([
      "AddFoo1809273000000",
      "AddBar1809273010000",
    ]);

    expect(result.outcome).toBe(PreUpgradeBackupOutcome.Taken);
    expect(database.runs).toHaveLength(1);
    const run: FakeRun = database.runs[0]!;
    expect(result.backupRunId).toBe(run.id);
    expect(run.status).toBe(BackupRunStatus.Succeeded);
    // Labelled with the upgrade it was taken before.
    expect(run.runnerState).toEqual({
      beforeUpgrade: {
        toVersion: "11.2.0",
        pendingMigrationCount: 2,
        firstPendingMigration: "AddFoo1809273000000",
        requestedBy: "ou-migrate-7",
      },
    });
    // Read every 5 seconds until it was done.
    expect(sleeps).toEqual(new Array(9).fill(5000));
    expect(infos[0]).toContain(
      "Backing up PostgreSQL before the 2 pending schema migration(s) run",
    );
    expect(infos[infos.length - 1]).toContain(
      "The backup taken before this upgrade succeeded in 45 s: applying the 2 pending schema migration(s).",
    );
  });

  test("says how far the backup is every 30 seconds", async () => {
    database.worker = workerThat({
      finishAt: 20,
      outcome: BackupRunStatus.Succeeded,
    });

    await take();

    expect(
      infos.filter((line: string): boolean => {
        return line.startsWith("Still backing up before this upgrade");
      }),
    ).toEqual([
      "Still backing up before this upgrade: backing up PostgreSQL, 512 MB of 2.0 GB, 30 s so far.",
      "Still backing up before this upgrade: backing up PostgreSQL, 512 MB of 2.0 GB, 1 min so far.",
      "Still backing up before this upgrade: backing up PostgreSQL, 512 MB of 2.0 GB, 1 min 30 s so far.",
    ]);
  });

  test("and how long a run has waited for a worker to take it", async () => {
    let looks: number = 0;
    database.worker = (run: FakeRun, fake: FakeDatabase): void => {
      looks++;

      // A worker busy for a minute with another backup, then ours.
      if (looks === 15) {
        run.status = BackupRunStatus.Succeeded;
        run.startedAt = fake.now;
        run.finishedAt = fake.now;
        run.lastMigration = NEWEST_MIGRATION;
      }
    };
    database.addRun({
      trigger: "scheduled",
      status: BackupRunStatus.Running,
      heartbeatAt: database.now,
    });

    await take();

    expect(infos).toContain(
      "Still waiting for a worker to take the backup queued before this upgrade, 30 s so far.",
    );
  });

  test("a backup that fails stops the migrations with the backup's own error", async () => {
    database.worker = workerThat({
      finishAt: 3,
      outcome: BackupRunStatus.Failed,
      error: "Could not write to s3://backups/oneuptime/: Access Denied.",
    });

    const outcome: Promise<PreUpgradeBackupResult> = take();

    await expect(outcome).rejects.toBeInstanceOf(PreUpgradeBackupError);
    await expect(outcome).rejects.toThrow(
      "No migration ran: the backup an upgrade takes before its migrations did not succeed, as it failed: Could not write to s3://backups/oneuptime/: Access Denied. The Admin Dashboard's Settings > Backups shows the run. Fix what stopped it and upgrade again, or set SKIP_PRE_UPGRADE_BACKUP=true for this one upgrade to migrate without that backup.",
    );
  });

  test("one cancelled stops them too", async () => {
    database.worker = (run: FakeRun): void => {
      run.status = BackupRunStatus.Cancelled;
      run.error = "Cancelled by a master admin.";
    };

    await expect(take()).rejects.toThrow(
      "did not succeed, as it was cancelled: Cancelled by a master admin.",
    );
  });

  test("with nothing pending, nothing is read or taken", async () => {
    const result: PreUpgradeBackupResult = await take([]);

    expect(result.outcome).toBe(PreUpgradeBackupOutcome.NotSetUp);
    expect(database.statements).toEqual([]);
    expect(database.runs).toEqual([]);
  });

  test("with backups not set up, or their tables not there yet, nothing is taken", async () => {
    database.setting = null;
    expect((await take()).outcome).toBe(PreUpgradeBackupOutcome.NotSetUp);

    database.hasTables = false;
    expect((await take()).outcome).toBe(PreUpgradeBackupOutcome.NotSetUp);

    expect(database.runs).toEqual([]);
    expect(infos).toEqual([]);
    expect(warnings).toEqual([]);
  });

  test("with scheduled backups turned off, nothing is taken, and the log says so", async () => {
    database.setting = { isEnabled: false };

    const result: PreUpgradeBackupResult = await take();

    expect(result.outcome).toBe(PreUpgradeBackupOutcome.Off);
    expect(database.runs).toEqual([]);
    expect(infos[0]).toContain(
      "Scheduled backups are off, so no backup is taken",
    );
  });

  test("SKIP_PRE_UPGRADE_BACKUP lets the migrations through without one, saying so", async () => {
    const result: PreUpgradeBackupResult = await take(undefined, {
      isSkipped: true,
    });

    expect(result.outcome).toBe(PreUpgradeBackupOutcome.Skipped);
    expect(database.runs).toEqual([]);
    expect(warnings[0]).toContain(
      "SKIP_PRE_UPGRADE_BACKUP=true: no backup is taken before the 1 pending schema migration(s) run.",
    );
  });

  test("a backup npm run update had taken before this upgrade covers the database: no second one", async () => {
    const taken: FakeRun = database.addRun({
      status: BackupRunStatus.Succeeded,
      createdAt: database.now - 20 * MINUTE,
      startedAt: database.now - 19 * MINUTE,
      finishedAt: database.now - 12 * MINUTE,
      lastMigration: NEWEST_MIGRATION,
    });

    const result: PreUpgradeBackupResult = await take();

    expect(result).toEqual({
      outcome: PreUpgradeBackupOutcome.AlreadyTaken,
      backupRunId: taken.id,
    });
    expect(database.runs).toHaveLength(1);
    expect(infos[0]).toContain(
      "The backup taken before this upgrade 12 min ago covers the database",
    );
  });

  test("one taken before migrations ran since, or too long ago, covers nothing: another is taken", async () => {
    database.addRun({
      status: BackupRunStatus.Succeeded,
      createdAt: database.now - 30 * MINUTE,
      finishedAt: database.now - 25 * MINUTE,
      lastMigration: "AddBackupSettingRestoreDrill1809283010000",
    });
    database.addRun({
      status: BackupRunStatus.Succeeded,
      createdAt: database.now - 8 * 60 * MINUTE,
      finishedAt: database.now - 7 * 60 * MINUTE,
      lastMigration: NEWEST_MIGRATION,
    });
    database.worker = workerThat({
      finishAt: 2,
      outcome: BackupRunStatus.Succeeded,
    });

    const result: PreUpgradeBackupResult = await take();

    expect(result.outcome).toBe(PreUpgradeBackupOutcome.Taken);
    expect(database.runs).toHaveLength(3);
  });

  test("one already queued (npm run update, or the Job's last try) is waited for, never queued twice", async () => {
    const queued: FakeRun = database.addRun({
      createdAt: database.now - 30 * 1000,
    });
    database.worker = workerThat({
      finishAt: 4,
      outcome: BackupRunStatus.Succeeded,
    });

    const result: PreUpgradeBackupResult = await take();

    expect(result).toEqual({
      outcome: PreUpgradeBackupOutcome.Taken,
      backupRunId: queued.id,
    });
    expect(database.runs).toHaveLength(1);
    expect(infos[0]).toContain(
      `Waiting for the backup queued before this upgrade (${queued.id})`,
    );
  });

  test("one whose worker stopped is not waited for: another is queued", async () => {
    database.addRun({
      status: BackupRunStatus.Running,
      createdAt: database.now - 40 * MINUTE,
      startedAt: database.now - 39 * MINUTE,
      heartbeatAt: database.now - 20 * MINUTE,
    });
    database.worker = workerThat({
      finishAt: 2,
      outcome: BackupRunStatus.Succeeded,
    });

    expect((await take()).outcome).toBe(PreUpgradeBackupOutcome.Taken);
    expect(database.runs).toHaveLength(2);
  });

  test("a license that does not include backups lets the migrations through without one", async () => {
    database.worker = (run: FakeRun): void => {
      run.status = BackupRunStatus.Failed;
      run.error = BACKUP_LICENSE_REQUIRED_MESSAGE;
    };

    const result: PreUpgradeBackupResult = await take();

    expect(result.outcome).toBe(PreUpgradeBackupOutcome.NotLicensed);
    expect(warnings[0]).toContain(
      "the Enterprise license does not include backups",
    );
  });

  test("a run nothing takes for three minutes is withdrawn, and the migrations go on, saying so", async () => {
    const result: PreUpgradeBackupResult = await take();

    expect(result.outcome).toBe(PreUpgradeBackupOutcome.NoWorker);
    // Withdrawn: nothing at the destination, nothing in the list.
    expect(database.runs).toEqual([]);
    expect(
      sleeps.reduce((sum: number, ms: number) => {
        return sum + ms;
      }, 0),
    ).toBe(3 * MINUTE);
    expect(warnings[0]).toContain(
      "no OneUptime worker took the backup queued 3 min ago",
    );
  });

  test("a worker busy with another backup is waited for, however long the queued run waits", async () => {
    const other: FakeRun = database.addRun({
      trigger: "scheduled",
      status: BackupRunStatus.Running,
      createdAt: database.now - MINUTE,
      startedAt: database.now - MINUTE,
      heartbeatAt: database.now,
    });
    let looks: number = 0;
    database.worker = (run: FakeRun, fake: FakeDatabase): void => {
      looks++;

      // The scheduled backup runs for ten minutes, heartbeating; then ours is taken.
      if (looks <= 120) {
        other.heartbeatAt = fake.now;
        return;
      }

      other.status = BackupRunStatus.Succeeded;
      other.finishedAt = other.finishedAt ?? fake.now;
      run.status = BackupRunStatus.Succeeded;
      run.startedAt = fake.now;
      run.finishedAt = fake.now;
      run.lastMigration = NEWEST_MIGRATION;
    };

    expect((await take()).outcome).toBe(PreUpgradeBackupOutcome.Taken);
  });

  test("a backup still running after the timeout is cancelled, and the migrations do not run", async () => {
    let looks: number = 0;
    database.worker = (run: FakeRun, fake: FakeDatabase): void => {
      looks++;
      run.status = BackupRunStatus.Running;
      run.startedAt = run.startedAt ?? fake.now;
      run.heartbeatAt = fake.now;
    };

    const outcome: Promise<PreUpgradeBackupResult> = take(undefined, {
      timeoutInMs: 10 * MINUTE,
    });

    await expect(outcome).rejects.toThrow(
      "as it did not finish within 10\u00A0minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES)",
    );
    expect(looks).toBeGreaterThan(100);
    expect(database.runs[0]!.cancelRequestedAt).not.toBeNull();
  });

  test("a backup whose worker stops answering stops the migrations", async () => {
    database.worker = (run: FakeRun, fake: FakeDatabase): void => {
      if (run.status === BackupRunStatus.Queued) {
        run.status = BackupRunStatus.Running;
        run.startedAt = fake.now;
        run.heartbeatAt = fake.now;
      }
    };

    await expect(take()).rejects.toThrow(
      "as the worker taking it stopped answering",
    );
  });

  test("a read that fails for a moment does not end the wait", async () => {
    database.failReads = 3;
    database.worker = workerThat({
      finishAt: 2,
      outcome: BackupRunStatus.Succeeded,
    });

    expect((await take()).outcome).toBe(PreUpgradeBackupOutcome.Taken);
    expect(warnings).toHaveLength(3);
  });

  test("reads that keep failing do", async () => {
    database.failReads = 1000;

    await expect(take()).rejects.toThrow("Connection terminated unexpectedly");
  });

  test("the run's row says the step backs up, and how it ended", async () => {
    const recorder: {
      beginStep: Mock<(data: unknown) => { ownsRun: boolean }>;
      endStep: Mock<(step: unknown) => Promise<void>>;
      fail: Mock<(error: unknown) => Promise<void>>;
    } = {
      beginStep: jest.fn((_data: unknown) => {
        return { ownsRun: true };
      }),
      endStep: jest.fn(async (_step: unknown) => {
        return undefined;
      }),
      fail: jest.fn(async (_error: unknown) => {
        return undefined;
      }),
    };
    database.worker = workerThat({
      finishAt: 2,
      outcome: BackupRunStatus.Succeeded,
    });

    await take(undefined, { recorder: recorder as never });

    expect(recorder.beginStep).toHaveBeenCalledWith({
      phase: MigrationRunPhase.PreUpgradeBackup,
      dataSource: undefined,
    });
    expect(recorder.endStep).toHaveBeenCalledWith({ ownsRun: true });
    expect(recorder.fail).not.toHaveBeenCalled();

    database.runs = [];
    database.worker = workerThat({
      finishAt: 1,
      outcome: BackupRunStatus.Failed,
      error: "Disk full.",
    });

    await expect(
      take(undefined, { recorder: recorder as never }),
    ).rejects.toBeInstanceOf(PreUpgradeBackupError);
    expect(recorder.fail).toHaveBeenCalledTimes(1);
  });
});

describe("describeBackupProgress", () => {
  test("names the running step, and how much of it is done", () => {
    expect(
      describeBackupProgress([
        {
          key: BackupStepKey.CheckDestination,
          status: BackupStepStatus.Succeeded,
        },
        {
          key: BackupStepKey.BackUpPostgres,
          status: BackupStepStatus.Running,
          progress: {
            doneBytes: 3 * 1024 * 1024 * 1024,
            totalBytes: 12 * 1024 * 1024 * 1024,
          },
        },
      ]),
    ).toBe("backing up PostgreSQL, 3.0 GB of 12.0 GB");
    expect(
      describeBackupProgress([
        { key: BackupStepKey.VerifyBackup, status: BackupStepStatus.Running },
      ]),
    ).toBe("checking the backup");
    expect(describeBackupProgress(null)).toBe("");
  });
});
