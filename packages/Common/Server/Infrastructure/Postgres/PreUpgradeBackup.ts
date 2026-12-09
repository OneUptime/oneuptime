import os from "os";
import {
  AppVersion,
  PreUpgradeBackupTimeoutMinutes,
  SkipPreUpgradeBackup,
} from "../../EnvironmentConfig";
import type {
  MigrationRunRecorder,
  MigrationRunStep,
} from "../../Utils/Database/MigrationRunRecorder";
import logger, { OPERATOR_NOTICE } from "../../Utils/Logger";
import {
  BackupRunKind,
  BackupRunStatus,
  BackupRunTrigger,
  BackupStep,
  BackupStepKey,
  BackupStepStatus,
  readBackupSteps,
} from "../../../Types/Backup/BackupRunTypes";
import {
  PRE_UPGRADE_BACKUP_STATE_KEY,
  PRE_UPGRADE_BACKUP_TIMEOUT_SETTING,
  PreUpgradeBackupRun,
  PreUpgradeBackupVerdict,
  SKIP_PRE_UPGRADE_BACKUP_SETTING,
  describePreUpgradeBackupRefusal,
  isCoveringPreUpgradeBackup,
  isPreUpgradeBackupUnderWay,
  judgePreUpgradeBackup,
} from "../../../Types/Backup/PreUpgradeBackup";
import { MigrationRunPhase } from "../../../Types/Database/MigrationRun";
import Sleep from "../../../Types/Sleep";
import { DataSource } from "typeorm";

/*
 * AN UPGRADE TAKES A BACKUP BEFORE ITS MIGRATIONS RUN (#12908).
 *
 * WHY
 *
 * An upgrade's schema migrations change the database in place. One that
 * goes wrong - or a release that has to be rolled back - is undone by
 * restoring a backup taken just before, and the newest scheduled backup
 * can be a day old. So with the Enterprise Edition's backups set up, a
 * backup is taken first, and nothing is migrated until it succeeded.
 *
 * HOW
 *
 * SchemaMigrationRunner calls this in a process's turn at the migrations
 * (SchemaMigrationRunnerLock), once it found some pending and before it
 * applies the first: the migrate Job, or Docker Compose's app as it starts.
 * Nothing of this release's code that needs the database migrated runs here:
 * only plain SQL, through the app's pool, on tables that every release with
 * backups has (BackupSetting, BackupRun), as MigrationRunRecorder writes
 * MigrationRun.
 *
 * 1. Backups not set up (no BackupSetting, or its table not there yet: a new
 *    installation) - nothing to do. Set up with scheduled backups turned off
 *    (nothing runs but Back up now) - nothing either, said in the log.
 * 2. SKIP_PRE_UPGRADE_BACKUP=true - migrate without it, saying so.
 * 3. A backup taken before an upgrade that already covers the database as it
 *    is (isCoveringPreUpgradeBackup: `npm run update` had it taken before it
 *    replaced the app) - migrate.
 * 4. Otherwise queue a run (kind backup, trigger BeforeUpgrade, PostgreSQL:
 *    what the migrations change), or wait for one already queued or running
 *    (a process that tried before, `npm run update`). The release that runs
 *    meanwhile takes it: its worker's scheduler claims it within a minute.
 *    Its progress is said every 30 seconds, and the run's row in
 *    MigrationRun shows the step (MigrationRunPhase.PreUpgradeBackup).
 * 5. Succeeded - migrate. Refused for the license - migrate, saying so.
 *    Taken by nothing for three minutes (no worker: Docker Compose's app
 *    replaced by plain `docker compose up`, a Community Edition image) -
 *    withdraw it, and migrate, saying so. Failed, cancelled, its worker
 *    gone, or still not done after DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES
 *    (60) - throw PreUpgradeBackupError with the backup's own error: nothing
 *    is migrated, connect() does not try again, the migrate Job exits 1.
 *
 * A Job tried again (backoffLimit), or an app restarted, finds the run its
 * last try queued and waits for it, or the backup it took and migrates.
 */

export class PreUpgradeBackupError extends Error {
  public constructor(message: string) {
    super(message);
    this.name = "PreUpgradeBackupError";
  }
}

export enum PreUpgradeBackupOutcome {
  // No backups set up, or their tables not there yet.
  NotSetUp = "not-set-up",
  // Set up, with scheduled backups turned off.
  Off = "off",
  // SKIP_PRE_UPGRADE_BACKUP=true.
  Skipped = "skipped",
  // A backup taken before this upgrade covers the database already.
  AlreadyTaken = "already-taken",
  Taken = "taken",
  NotLicensed = "not-licensed",
  NoWorker = "no-worker",
}

export interface PreUpgradeBackupResult {
  outcome: PreUpgradeBackupOutcome;
  // The run taken, or found, before this upgrade.
  backupRunId: string | null;
}

// Where it reads and writes: the app's pool (a DataSource), or a test's fake.
export interface PreUpgradeBackupDatabase {
  query(sql: string, parameters?: Array<unknown>): Promise<unknown>;
}

export interface PreUpgradeBackupOptions {
  isSkipped?: boolean | undefined;
  timeoutInMs?: number | undefined;
  // How often the run's row is read: 5 seconds.
  pollIntervalInMs?: number | undefined;
  // How often its progress is said: 30 seconds.
  logIntervalInMs?: number | undefined;
  // How long reads may fail in a row before the wait gives up: a minute.
  readFailureToleranceInMs?: number | undefined;
  appVersion?: string | undefined;
  hostName?: string | undefined;
  // The run's row every build reads (#12883): the step says it backs up.
  recorder?: MigrationRunRecorder | null | undefined;
  recorderDataSource?: DataSource | null | undefined;
  sleep?: ((ms: number) => Promise<void>) | undefined;
  now?: (() => number) | undefined;
}

type Row = Record<string, unknown>;

const FIND_TABLES: string = `SELECT
  to_regclass('"BackupSetting"') IS NOT NULL AS "hasSetting",
  to_regclass('"BackupRun"') IS NOT NULL AS "hasRun",
  to_regclass('public.migrations') IS NOT NULL AS "hasMigrations"`;

const READ_SETTING: string = `SELECT "isEnabled" FROM "BackupSetting"
 WHERE "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT 1`;

// As the backup's manifest records it (PostgresBackupEngine.getContents).
const READ_NEWEST_MIGRATION: string = `SELECT name FROM public.migrations ORDER BY timestamp DESC, id DESC LIMIT 1`;

const RUN_COLUMNS: string = `r."_id" AS "id", r."status", r."error", r."steps",
  r."createdAt", r."startedAt", r."heartbeatAt", r."finishedAt",
  r."manifest" -> 'postgres' ->> 'lastMigration' AS "lastMigration",
  now() AS "now"`;

const READ_RECENT_RUNS: string = `SELECT ${RUN_COLUMNS}
  FROM "BackupRun" r
 WHERE r."kind" = '${BackupRunKind.Backup}' AND r."trigger" = '${BackupRunTrigger.BeforeUpgrade}' AND r."deletedAt" IS NULL
 ORDER BY r."createdAt" DESC LIMIT 10`;

const QUEUE_RUN: string = `INSERT INTO "BackupRun"
  ("version", "kind", "trigger", "status", "includesPostgres", "includesClickhouse", "runnerState")
VALUES (1, '${BackupRunKind.Backup}', '${BackupRunTrigger.BeforeUpgrade}', '${BackupRunStatus.Queued}', true, false, $1::jsonb)
RETURNING "_id" AS "id"`;

/*
 * The run, and the last sign of a worker at work on another run: a
 * heartbeat, or a run that ended.
 */
const READ_RUN: string = `SELECT ${RUN_COLUMNS},
  (SELECT max(GREATEST(o."heartbeatAt", o."finishedAt")) FROM "BackupRun" o
    WHERE o."_id" <> r."_id" AND o."deletedAt" IS NULL) AS "otherActivityAt"
  FROM "BackupRun" r
 WHERE r."_id" = $1`;

// A queued run that nothing took is withdrawn, unless a worker took it meanwhile.
const WITHDRAW_RUN: string = `WITH withdrawn AS (
  DELETE FROM "BackupRun" WHERE "_id" = $1 AND "status" = '${BackupRunStatus.Queued}' RETURNING "_id"
) SELECT count(*)::int AS "withdrawn" FROM withdrawn`;

const CANCEL_RUN: string = `WITH asked AS (
  UPDATE "BackupRun" SET "cancelRequestedAt" = now(), "updatedAt" = now()
   WHERE "_id" = $1 AND "cancelRequestedAt" IS NULL RETURNING "_id"
) SELECT count(*)::int AS "asked" FROM asked`;

const STEP_WORDS: Partial<Record<BackupStepKey, string>> = {
  [BackupStepKey.CheckDestination]: "checking the destination",
  [BackupStepKey.BackUpPostgres]: "backing up PostgreSQL",
  [BackupStepKey.BackUpClickhouse]: "backing up ClickHouse",
  [BackupStepKey.VerifyBackup]: "checking the backup",
  [BackupStepKey.DeleteOldBackups]:
    "deleting the backups older than the retention",
};

const rowsOf: (result: unknown) => Array<Row> = (
  result: unknown,
): Array<Row> => {
  return Array.isArray(result) ? (result as Array<Row>) : [];
};

const msOf: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const ms: number =
    value instanceof Date
      ? value.getTime()
      : typeof value === "string" || typeof value === "number"
        ? new Date(value).getTime()
        : Number.NaN;

  return Number.isNaN(ms) ? null : ms;
};

const textOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" && value.trim() ? value : null;
};

const runOf: (row: Row) => PreUpgradeBackupRun = (
  row: Row,
): PreUpgradeBackupRun => {
  return {
    status: String(row["status"] || ""),
    error: textOf(row["error"]),
    createdAtMs: msOf(row["createdAt"]) ?? 0,
    startedAtMs: msOf(row["startedAt"]),
    heartbeatAtMs: msOf(row["heartbeatAt"]),
    finishedAtMs: msOf(row["finishedAt"]),
    lastMigration: textOf(row["lastMigration"]),
  };
};

export const formatPreUpgradeBackupDuration: (ms: number) => string = (
  ms: number,
): string => {
  const seconds: number = Math.max(0, Math.round(ms / 1000));

  if (seconds < 60) {
    return `${seconds} s`;
  }

  const minutes: number = Math.floor(seconds / 60);

  if (minutes < 10 && seconds % 60 > 0) {
    return `${minutes} min ${seconds % 60} s`;
  }

  return minutes < 60
    ? `${minutes} min`
    : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
};

const formatBytes: (bytes: number) => string = (bytes: number): string => {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
  }

  return `${Math.round(bytes / (1024 * 1024))} MB`;
};

// Where a running backup is, in a few words: "backing up PostgreSQL, 1.2 GB of 3.4 GB".
export const describeBackupProgress: (steps: unknown) => string = (
  steps: unknown,
): string => {
  const running: BackupStep | undefined = readBackupSteps(steps).find(
    (step: BackupStep): boolean => {
      return step.status === BackupStepStatus.Running;
    },
  );

  if (!running) {
    return "";
  }

  const words: string = STEP_WORDS[running.key] || running.key;
  const done: number | undefined = running.progress?.doneBytes;
  const total: number | undefined = running.progress?.totalBytes;

  if (done !== undefined && total !== undefined && total > 0) {
    return `${words}, ${formatBytes(done)} of ${formatBytes(total)}`;
  }

  return words;
};

export default class PreUpgradeBackup {
  /*
   * Has the backup taken before the pending migrations apply, or says why
   * none is: see above. Throws PreUpgradeBackupError when the migrations
   * must not run.
   */
  public static async takeBeforeMigrating(data: {
    database: PreUpgradeBackupDatabase;
    pendingMigrations: Array<string> | null;
    options?: PreUpgradeBackupOptions | undefined;
  }): Promise<PreUpgradeBackupResult> {
    const options: PreUpgradeBackupOptions = data.options || {};
    const database: PreUpgradeBackupDatabase = data.database;
    const pending: Array<string> | null = data.pendingMigrations;

    if (pending && pending.length === 0) {
      return { outcome: PreUpgradeBackupOutcome.NotSetUp, backupRunId: null };
    }

    const tables: Row | undefined = rowsOf(
      await database.query(FIND_TABLES),
    )[0];

    if (tables?.["hasSetting"] !== true || tables?.["hasRun"] !== true) {
      return { outcome: PreUpgradeBackupOutcome.NotSetUp, backupRunId: null };
    }

    const setting: Row | undefined = rowsOf(
      await database.query(READ_SETTING),
    )[0];

    if (!setting) {
      return { outcome: PreUpgradeBackupOutcome.NotSetUp, backupRunId: null };
    }

    const what: string = pending
      ? `the ${pending.length} pending schema migration(s)`
      : "the pending schema migrations";

    if (setting["isEnabled"] === false) {
      logger.info(
        `Scheduled backups are off, so no backup is taken before ${what} run. Take one with Back up now (Admin Dashboard > Settings > Backups) before an upgrade.`,
        OPERATOR_NOTICE,
      );
      return { outcome: PreUpgradeBackupOutcome.Off, backupRunId: null };
    }

    if (options.isSkipped ?? SkipPreUpgradeBackup) {
      logger.warn(
        `${SKIP_PRE_UPGRADE_BACKUP_SETTING}=true: no backup is taken before ${what} run. Set it back to false once this upgrade is done.`,
        OPERATOR_NOTICE,
      );
      return { outcome: PreUpgradeBackupOutcome.Skipped, backupRunId: null };
    }

    const newestMigration: string | null =
      tables["hasMigrations"] === true
        ? textOf(
            rowsOf(await database.query(READ_NEWEST_MIGRATION))[0]?.["name"],
          )
        : null;
    const recent: Array<Row> = rowsOf(await database.query(READ_RECENT_RUNS));
    const nowMs: number = msOf(recent[0]?.["now"]) ?? Date.now();

    const covering: Row | undefined = recent.find((row: Row): boolean => {
      return isCoveringPreUpgradeBackup({
        run: runOf(row),
        newestMigration,
        nowMs,
      });
    });

    if (covering) {
      logger.info(
        `The backup taken before this upgrade ${formatPreUpgradeBackupDuration(
          nowMs - (msOf(covering["finishedAt"]) ?? nowMs),
        )} ago covers the database: applying ${what}.`,
        OPERATOR_NOTICE,
      );
      return {
        outcome: PreUpgradeBackupOutcome.AlreadyTaken,
        backupRunId: String(covering["id"]),
      };
    }

    const underWay: Row | undefined = recent.find((row: Row): boolean => {
      return isPreUpgradeBackupUnderWay({ run: runOf(row), nowMs });
    });

    let backupRunId: string;

    if (underWay) {
      backupRunId = String(underWay["id"]);
      logger.info(
        `Waiting for the backup queued before this upgrade (${backupRunId}) to finish before ${what} run.`,
        OPERATOR_NOTICE,
      );
    } else {
      const queued: Row | undefined = rowsOf(
        await database.query(QUEUE_RUN, [
          JSON.stringify({
            [PRE_UPGRADE_BACKUP_STATE_KEY]: {
              toVersion: options.appVersion || AppVersion,
              pendingMigrationCount: pending ? pending.length : null,
              firstPendingMigration: pending ? pending[0] || null : null,
              requestedBy: options.hostName || os.hostname(),
            },
          }),
        ]),
      )[0];

      if (!queued?.["id"]) {
        throw new PreUpgradeBackupError(
          "No migration ran: the backup an upgrade takes before its migrations could not be queued.",
        );
      }

      backupRunId = String(queued["id"]);
      logger.info(
        `Backing up PostgreSQL before ${what} run: queued backup ${backupRunId}, which the running release's worker takes. The migrations wait for it, at most ${Math.round(
          this.timeoutInMs(options) / 60000,
        )} minutes (${PRE_UPGRADE_BACKUP_TIMEOUT_SETTING}).`,
        OPERATOR_NOTICE,
      );
    }

    return await this.waitFor({ database, backupRunId, what, options });
  }

  private static timeoutInMs(options: PreUpgradeBackupOptions): number {
    return (
      options.timeoutInMs ?? Math.max(1, PreUpgradeBackupTimeoutMinutes) * 60000
    );
  }

  private static async waitFor(data: {
    database: PreUpgradeBackupDatabase;
    backupRunId: string;
    what: string;
    options: PreUpgradeBackupOptions;
  }): Promise<PreUpgradeBackupResult> {
    const options: PreUpgradeBackupOptions = data.options;
    const now: () => number =
      options.now ||
      ((): number => {
        return Date.now();
      });
    const sleep: (ms: number) => Promise<void> =
      options.sleep ||
      ((ms: number): Promise<void> => {
        return Sleep.sleep(ms);
      });
    const timeoutInMs: number = this.timeoutInMs(options);
    const pollIntervalInMs: number = options.pollIntervalInMs ?? 5000;
    const logIntervalInMs: number = options.logIntervalInMs ?? 30000;
    const readFailureToleranceInMs: number =
      options.readFailureToleranceInMs ?? 60000;
    const recorder: MigrationRunRecorder | null = options.recorder || null;
    const step: MigrationRunStep | null = recorder
      ? recorder.beginStep({
          phase: MigrationRunPhase.PreUpgradeBackup,
          dataSource: options.recorderDataSource,
        })
      : null;

    const startedAt: number = now();
    let lastSaidAt: number = startedAt;
    let lastWorkerSignMs: number | null = null;
    let failingSince: number | null = null;

    const done: (
      outcome: PreUpgradeBackupOutcome,
    ) => Promise<PreUpgradeBackupResult> = async (
      outcome: PreUpgradeBackupOutcome,
    ): Promise<PreUpgradeBackupResult> => {
      if (recorder && step) {
        await recorder.endStep(step);
      }

      return { outcome, backupRunId: data.backupRunId };
    };

    try {
      for (;;) {
        let row: Row | undefined;

        try {
          row = rowsOf(
            await data.database.query(READ_RUN, [data.backupRunId]),
          )[0];
          failingSince = null;
        } catch (error) {
          failingSince = failingSince ?? now();

          if (now() - failingSince >= readFailureToleranceInMs) {
            throw error;
          }

          logger.warn(
            `Could not read the backup taken before this upgrade (${data.backupRunId}); reading it again.`,
          );
          logger.debug(error);
          await sleep(pollIntervalInMs);
          continue;
        }

        if (!row) {
          throw new PreUpgradeBackupError(
            `No migration ran: the backup an upgrade takes before its migrations (${data.backupRunId}) is no longer listed. Upgrade again to take another, or set ${SKIP_PRE_UPGRADE_BACKUP_SETTING}=true for this one upgrade to migrate without it.`,
          );
        }

        const run: PreUpgradeBackupRun = runOf(row);
        const nowMs: number = msOf(row["now"]) ?? now();
        const otherActivityMs: number | null = msOf(row["otherActivityAt"]);

        if (
          otherActivityMs !== null &&
          (lastWorkerSignMs === null || otherActivityMs > lastWorkerSignMs)
        ) {
          lastWorkerSignMs = otherActivityMs;
        }

        const verdict: PreUpgradeBackupVerdict = judgePreUpgradeBackup({
          run,
          nowMs,
          waitedMs: now() - startedAt,
          timeoutMs: timeoutInMs,
          lastWorkerSignMs,
        });

        switch (verdict) {
          case PreUpgradeBackupVerdict.Wait: {
            if (now() - lastSaidAt >= logIntervalInMs) {
              lastSaidAt = now();
              logger.info(
                this.describeWait(run, row["steps"], nowMs),
                OPERATOR_NOTICE,
              );
            }

            await sleep(pollIntervalInMs);
            continue;
          }
          case PreUpgradeBackupVerdict.Succeeded:
            logger.info(
              `The backup taken before this upgrade succeeded in ${formatPreUpgradeBackupDuration(
                (run.finishedAtMs ?? nowMs) -
                  (run.startedAtMs ?? run.createdAtMs),
              )}: applying ${data.what}.`,
              OPERATOR_NOTICE,
            );
            return await done(PreUpgradeBackupOutcome.Taken);
          case PreUpgradeBackupVerdict.NotLicensed:
            logger.warn(
              `No backup was taken before ${data.what} run: the Enterprise license does not include backups. Applying them without one.`,
              OPERATOR_NOTICE,
            );
            return await done(PreUpgradeBackupOutcome.NotLicensed);
          case PreUpgradeBackupVerdict.NoWorker: {
            const withdrawn: Row | undefined = rowsOf(
              await data.database.query(WITHDRAW_RUN, [data.backupRunId]),
            )[0];

            if (Number(withdrawn?.["withdrawn"] || 0) === 0) {
              // A worker took it meanwhile.
              continue;
            }

            logger.warn(
              `No backup was taken before ${data.what} run: no OneUptime worker took the backup queued ${formatPreUpgradeBackupDuration(
                nowMs - run.createdAtMs,
              )} ago, so the release that ran before this one is not running. On Docker Compose, npm run update and npm run upgrade take it before they replace the app. Applying the migrations without it.`,
              OPERATOR_NOTICE,
            );
            return await done(PreUpgradeBackupOutcome.NoWorker);
          }
          case PreUpgradeBackupVerdict.TimedOut:
            await data.database
              .query(CANCEL_RUN, [data.backupRunId])
              .catch((error: unknown) => {
                logger.warn(
                  `Could not ask for the backup taken before this upgrade (${data.backupRunId}) to be cancelled.`,
                );
                logger.debug(error);
              });
            throw new PreUpgradeBackupError(
              describePreUpgradeBackupRefusal({
                verdict,
                error: null,
                timeoutMinutes: Math.round(timeoutInMs / 60000),
              }),
            );
          default:
            throw new PreUpgradeBackupError(
              describePreUpgradeBackupRefusal({
                verdict,
                error: run.error,
                timeoutMinutes: Math.round(timeoutInMs / 60000),
              }),
            );
        }
      }
    } catch (error) {
      // The run's row says why, as for a migration that failed.
      await recorder?.fail(error);
      throw error;
    }
  }

  private static describeWait(
    run: PreUpgradeBackupRun,
    steps: unknown,
    nowMs: number,
  ): string {
    if (run.status === BackupRunStatus.Queued) {
      return `Still waiting for a worker to take the backup queued before this upgrade, ${formatPreUpgradeBackupDuration(
        nowMs - run.createdAtMs,
      )} so far.`;
    }

    const progress: string = describeBackupProgress(steps);

    return `Still backing up before this upgrade${
      progress ? `: ${progress}` : ""
    }, ${formatPreUpgradeBackupDuration(
      nowMs - (run.startedAtMs ?? run.createdAtMs),
    )} so far.`;
  }
}
