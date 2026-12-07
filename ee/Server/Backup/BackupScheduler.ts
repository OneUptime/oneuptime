import RunLockUnavailableError from "App/FeatureSet/Workers/Utils/RunLockUnavailableError";
import EnterpriseEdition from "Common/Server/Enterprise/EnterpriseEdition";
import EnterpriseFeature from "Common/Server/Enterprise/EnterpriseFeature";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import BackupRunService from "Common/Server/Services/BackupRunService";
import BackupSettingService from "Common/Server/Services/BackupSettingService";
import BackupSettingsUtil, {
  BackupDestinationSettings,
} from "Common/Server/Utils/Backup/BackupSettings";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import logger from "Common/Server/Utils/Logger";
import BackupRun from "Common/Models/DatabaseModels/BackupRun";
import BackupSetting from "Common/Models/DatabaseModels/BackupSetting";
import {
  BACKUP_RETRY_DELAY_IN_MS,
  BackupFrequency,
  formatBackupTimeOfDay,
  getNextBackupAt,
  getNextRestoreDrillAt,
} from "Common/Types/Backup/BackupSchedule";
import {
  BACKUP_LICENSE_REQUIRED_MESSAGE as LICENSE_REQUIRED_MESSAGE,
  BackupRunKind,
  BackupRunStatus,
  BackupRunTrigger,
  BackupStep,
  BackupStepStatus,
  readBackupSteps,
} from "Common/Types/Backup/BackupRunTypes";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import { getBackupFolderKey } from "./BackupLayout";
import BackupNotifications from "./BackupNotifications";
import BackupRunner from "./BackupRunner";
import RestoreDrill, { getInterruptedDrillState } from "./RestoreDrill";
import RestoreRunner from "./RestoreRunner";
import { errorText } from "./Storage/BackupHttp";
import { deleteBackupPrefix } from "./Storage/BackupStorage";

/*
 * What runs backups: a tick every minute (Jobs/RunBackups) that, while it
 * holds the instance's one backup lock,
 *
 *   1. fails the runs whose worker stopped (no heartbeat for 3 minutes):
 *      a backup's files are deleted, a restore is undone as far as it can be,
 *      and a scheduled backup runs again 10 minutes later, once;
 *   2. queues the scheduled backup once it is due (and moves the next one),
 *      behind a run that is going on, which it then follows;
 *   3. queues the weekly restore drill once it is due and nothing else is
 *      queued or running, so it restores the backup just made (#12907);
 *   4. starts the oldest queued run - a backup, a restore or a drill - and
 *      keeps the lock until it is done.
 *
 * One run at a time, on the whole instance: the lock is in Valkey, held
 * (and refreshed) by the worker running it, and the heartbeat in
 * PostgreSQL says whether that worker is still alive. A run goes on in the
 * worker after the tick's job has returned, so a backup of any length
 * never meets the job's timeout; when the worker shuts down, the run is
 * stopped and failed, and its leftovers are cleaned up by the next tick.
 *
 * New backups need a license that includes backups, and so do restore
 * drills; a restore never does.
 */

export const BACKUP_LOCK_NAMESPACE: string = "backups";
export const BACKUP_LOCK_KEY: string = "runner";

/*
 * The job that runs the tick (Jobs/RunBackups' RUN_BACKUPS_JOB_NAME, which
 * this module cannot import: that module registers the job). A lock Valkey
 * could not be asked for fails its run, named (#13242).
 */
const RUN_BACKUPS_JOB: string = "Backup:RunBackups";
const LOCK_TIMEOUT_IN_MS: number = 60 * 1000;
const LOCK_REFRESH_INTERVAL_IN_MS: number = 20 * 1000;

// A running run whose heartbeat is older than this has lost its worker.
export const STALE_RUN_AFTER_IN_MS: number = 3 * 60 * 1000;

export const BACKUP_SHUTDOWN_HANDLER_NAME: string = "Backups";

// How long shutdown waits for a run to stop.
export const BACKUP_SHUTDOWN_WAIT_IN_MS: number = 8000;

// Common's: the backup an upgrade takes first reads it in a run's error (#12908).
export const BACKUP_LICENSE_REQUIRED_MESSAGE: string = LICENSE_REQUIRED_MESSAGE;

// Marks, in a scheduled backup's runnerState, the retry of one a restart cut short.
export const SCHEDULED_RETRY_STATE_KEY: string = "isScheduledRetry";

function isScheduledRetry(runnerState: unknown): boolean {
  return (
    Boolean(runnerState) &&
    typeof runnerState === "object" &&
    (runnerState as Record<string, unknown>)[SCHEDULED_RETRY_STATE_KEY] === true
  );
}

interface CurrentRun {
  runId: string;
  controller: AbortController;
  done: Promise<void>;
}

export interface BackupSchedulerDependencies {
  backupRunner?: BackupRunner | undefined;
  restoreRunner?: RestoreRunner | undefined;
  restoreDrill?: RestoreDrill | undefined;
  now?: (() => Date) | undefined;
  isBackupsActive?: (() => boolean) | undefined;
  /*
   * Takes the instance's backup lock, or answers null when another worker
   * holds it. Throws when Valkey could not be asked (#13242).
   */
  lock?: (() => Promise<{ release: () => Promise<void> } | null>) | undefined;
  notifyFailure?: typeof BackupNotifications.notifyFailure | undefined;
}

export default class BackupScheduler {
  private current: CurrentRun | null = null;
  private readonly backupRunner: BackupRunner;
  private readonly restoreRunner: RestoreRunner;
  private readonly restoreDrill: RestoreDrill;
  private readonly now: () => Date;
  private readonly isBackupsActive: () => boolean;
  private readonly lock: () => Promise<{ release: () => Promise<void> } | null>;
  private readonly notifyFailure: typeof BackupNotifications.notifyFailure;

  public constructor(dependencies: BackupSchedulerDependencies = {}) {
    this.backupRunner = dependencies.backupRunner || new BackupRunner();
    this.restoreRunner =
      dependencies.restoreRunner ||
      new RestoreRunner({ backupRunner: this.backupRunner });
    this.now =
      dependencies.now ||
      ((): Date => {
        return OneUptimeDate.getCurrentDate();
      });
    this.restoreDrill =
      dependencies.restoreDrill ||
      new RestoreDrill({ backupRunner: this.backupRunner, now: this.now });
    this.isBackupsActive =
      dependencies.isBackupsActive ||
      ((): boolean => {
        return EnterpriseEdition.isFeatureActive(EnterpriseFeature.Backups);
      });
    this.lock = dependencies.lock || BackupScheduler.takeLock;
    this.notifyFailure =
      dependencies.notifyFailure ||
      ((...args: Parameters<typeof BackupNotifications.notifyFailure>) => {
        return BackupNotifications.notifyFailure(...args);
      });
  }

  private static async takeLock(): Promise<{
    release: () => Promise<void>;
  } | null> {
    let mutex: SemaphoreMutex;

    try {
      mutex = await Semaphore.lock({
        key: BACKUP_LOCK_KEY,
        namespace: BACKUP_LOCK_NAMESPACE,
        lockTimeout: LOCK_TIMEOUT_IN_MS,
        acquireAttemptsLimit: 1,
        refreshInterval: LOCK_REFRESH_INTERVAL_IN_MS,
        onLockLost: (error: Error): void => {
          logger.warn(
            `Backups: the backup lock was lost (${error.message}); the run goes on, and the heartbeat keeps others from starting one.`,
          );
        },
      });
    } catch (error) {
      // Another worker holds it, and runs the tick.
      if (error instanceof SemaphoreLockTimeoutError) {
        return null;
      }

      /*
       * Valkey could not be asked (#13242): no stale run was failed, no
       * scheduled backup or drill queued and no queued run started, so the
       * run fails, saying why, rather than end as one that went fine.
       */
      throw new RunLockUnavailableError({
        jobName: RUN_BACKUPS_JOB,
        lock: "the backup lock",
        error: error,
      });
    }

    return {
      release: async (): Promise<void> => {
        await Semaphore.release(mutex).catch(() => {
          // Already expired.
        });
      },
    };
  }

  public getCurrentRunId(): string | null {
    return this.current?.runId || null;
  }

  // Waits for the run this process is running, if any (tests, shutdown).
  public async waitForCurrentRun(): Promise<void> {
    await this.current?.done;
  }

  public async tick(): Promise<void> {
    if (this.current) {
      return;
    }

    const lock: { release: () => Promise<void> } | null = await this.lock();

    if (!lock) {
      return;
    }

    let handedOff: boolean = false;

    try {
      await this.recoverStaleRuns();
      await this.queueScheduledBackup();
      await this.queueScheduledDrill();

      const next: BackupRun | null = await this.claimNextRun();

      if (next) {
        this.start(next, lock);
        handedOff = true;
      }
    } catch (error) {
      logger.error(`Backups: the tick failed: ${errorText(error)}`);
      // The lock is given back first (finally), then the run fails (#13242).
      throw error;
    } finally {
      if (!handedOff) {
        await lock.release();
      }
    }
  }

  /*
   * Runs that say they are running, and whose worker stopped saying it is
   * alive: failed, with their leftovers removed (a backup's files) or
   * undone (a restore's databases).
   */
  public async recoverStaleRuns(): Promise<number> {
    const running: Array<BackupRun> = await BackupRunService.findAllBy({
      query: { status: BackupRunStatus.Running },
      select: {
        _id: true,
        kind: true,
        trigger: true,
        name: true,
        startedAt: true,
        heartbeatAt: true,
        destinationFingerprint: true,
        location: true,
        runnerState: true,
        steps: true,
      },
      props: { isRoot: true },
    });

    const now: Date = this.now();
    let recovered: number = 0;

    for (const run of running) {
      if (this.current && run.id?.toString() === this.current.runId) {
        continue;
      }

      const lastSign: Date | undefined = run.heartbeatAt || run.startedAt;

      if (
        lastSign &&
        now.getTime() - new Date(lastSign).getTime() < STALE_RUN_AFTER_IN_MS
      ) {
        continue;
      }

      let message: string;
      let isCleanedUp: boolean = true;

      try {
        message =
          run.kind === BackupRunKind.Restore
            ? await this.restoreRunner.recoverInterrupted(run)
            : run.kind === BackupRunKind.Drill
              ? await this.restoreDrill.recoverInterrupted(run)
              : await this.cleanUpInterruptedBackup(run);
      } catch (error) {
        isCleanedUp = false;
        message = `OneUptime stopped while this ran, and cleaning up after it failed: ${errorText(error)}.`;
      }

      if (run.kind === BackupRunKind.Backup) {
        message = `${message} ${await this.retryInterruptedBackup(run)}`;
      }

      // The step it was on failed; the ones after it never ran.
      const steps: Array<BackupStep> = readBackupSteps(run.steps).map(
        (step: BackupStep): BackupStep => {
          if (step.status === BackupStepStatus.Running) {
            return { ...step, status: BackupStepStatus.Failed };
          }

          if (step.status === BackupStepStatus.Pending) {
            return { ...step, status: BackupStepStatus.Skipped };
          }

          return step;
        },
      );

      await BackupRunService.updateOneById({
        id: run.id!,
        data: {
          status: BackupRunStatus.Failed,
          finishedAt: now,
          error: message,
          steps: JSON.parse(JSON.stringify(steps)),
          // A drill cut short proves nothing of the backup: it could not run (#12907).
          ...(run.kind === BackupRunKind.Drill
            ? {
                runnerState: getInterruptedDrillState({
                  runnerState: run.runnerState,
                  isCleanedUp,
                }),
              }
            : {}),
        } as never,
        props: { isRoot: true },
      });

      await this.notifyFailure({
        kind: run.kind || BackupRunKind.Backup,
        trigger: run.trigger || BackupRunTrigger.Manual,
        error: message,
        location: run.location,
        startedAt: run.startedAt,
      }).catch((error: unknown) => {
        logger.warn(
          `Backups: could not tell the master admins: ${errorText(error)}`,
        );
      });

      recovered++;
    }

    return recovered;
  }

  private async cleanUpInterruptedBackup(run: BackupRun): Promise<string> {
    const setting: BackupSetting | null =
      await BackupSettingService.getSetting();

    if (setting?.id && run.name) {
      const settings: BackupDestinationSettings =
        await BackupSettingService.getDestinationSettings(setting.id);

      if (
        BackupSettingsUtil.getDestinationFingerprint(settings) ===
        run.destinationFingerprint
      ) {
        await deleteBackupPrefix({
          storage: this.backupRunner.createStorageFor(settings),
          prefix: getBackupFolderKey(
            BackupSettingsUtil.getFolder(settings),
            run.name,
          ),
        });
      }
    }

    return "OneUptime stopped while this backup ran (it may have been restarted). What it had written was deleted.";
  }

  /*
   * A scheduled backup that a restart cut short runs again, once, about 10
   * minutes later (#12911): a restart at the backup's time, such as an
   * upgrade or a node drained at night, used to leave a day without a
   * backup, or a week. A retry that is cut short again waits for the
   * schedule, so a server that keeps restarting does not retry for ever,
   * and so does a backup whose schedule comes first anyway. Says when the
   * next backup runs, for the run's error.
   */
  private async retryInterruptedBackup(run: BackupRun): Promise<string> {
    const onSchedule: string = "The next backup runs on the schedule.";

    if (
      run.trigger !== BackupRunTrigger.Scheduled ||
      isScheduledRetry(run.runnerState)
    ) {
      return onSchedule;
    }

    try {
      const setting: BackupSetting | null =
        await BackupSettingService.getSetting();

      if (
        !setting?.id ||
        setting.isEnabled === false ||
        !this.isBackupsActive()
      ) {
        return onSchedule;
      }

      const retryAt: Date = new Date(
        this.now().getTime() + BACKUP_RETRY_DELAY_IN_MS,
      );

      if (
        setting.nextBackupAt &&
        new Date(setting.nextBackupAt).getTime() <= retryAt.getTime()
      ) {
        return onSchedule;
      }

      await BackupSettingService.updateOneById({
        id: setting.id,
        data: { retryBackupAt: retryAt },
        props: { isRoot: true },
      });

      return `It runs again at ${formatBackupTimeOfDay({
        hours: retryAt.getUTCHours(),
        minutes: retryAt.getUTCMinutes(),
      })} UTC.`;
    } catch (error) {
      logger.warn(
        `Backups: could not set the scheduled backup that was cut short to run again: ${errorText(error)}`,
      );
      return onSchedule;
    }
  }

  /*
   * The scheduled backup, once it is due: queued, and the next one moved
   * on. It is due at the schedule's time, or at the retry of one a restart
   * cut short. A run that is going on does not skip it: it waits behind
   * that run and starts once it is done (#12911). A backup already waiting
   * to start covers it, so it is not queued twice. Nothing happens while
   * backups are off, or while the license does not include them; a retry
   * waiting while backups are off is dropped, since turning them on starts
   * the schedule from then.
   */
  public async queueScheduledBackup(): Promise<BackupRun | null> {
    const setting: BackupSetting | null =
      await BackupSettingService.getSetting();

    if (!setting?.id) {
      return null;
    }

    if (setting.isEnabled === false) {
      if (setting.retryBackupAt) {
        await BackupSettingService.updateOneById({
          id: setting.id,
          data: { retryBackupAt: null } as never,
          props: { isRoot: true },
        });
      }

      return null;
    }

    if (!this.isBackupsActive()) {
      return null;
    }

    const now: Date = this.now();
    const schedule: {
      frequency: BackupFrequency;
      timeOfDay: string;
      dayOfWeek: number;
    } = {
      frequency: setting.frequency || BackupFrequency.Daily,
      timeOfDay: setting.timeOfDay || "02:00",
      dayOfWeek: setting.dayOfWeek ?? 0,
    };

    if (!setting.nextBackupAt) {
      await BackupSettingService.updateOneById({
        id: setting.id,
        data: { nextBackupAt: getNextBackupAt(schedule, now) },
        props: { isRoot: true },
      });
      return null;
    }

    const isScheduleDue: boolean =
      new Date(setting.nextBackupAt).getTime() <= now.getTime();
    const isRetryDue: boolean =
      Boolean(setting.retryBackupAt) &&
      new Date(setting.retryBackupAt!).getTime() <= now.getTime();

    if (!isScheduleDue && !isRetryDue) {
      return null;
    }

    const waiting: number = (
      await BackupRunService.countBy({
        query: { kind: BackupRunKind.Backup, status: BackupRunStatus.Queued },
        props: { isRoot: true },
      })
    ).toNumber();

    // The schedule moves on, and a retry waiting is done with: this backup is it.
    await BackupSettingService.updateOneById({
      id: setting.id,
      data: {
        ...(isScheduleDue
          ? { nextBackupAt: getNextBackupAt(schedule, now) }
          : {}),
        ...(setting.retryBackupAt ? { retryBackupAt: null } : {}),
      } as never,
      props: { isRoot: true },
    });

    if (waiting > 0) {
      logger.info(
        "Backups: the scheduled backup is due while another backup waits to start; that backup stands for it.",
      );
      return null;
    }

    const run: BackupRun = new BackupRun();
    run.kind = BackupRunKind.Backup;
    run.trigger = BackupRunTrigger.Scheduled;
    run.status = BackupRunStatus.Queued;
    run.includesPostgres = true;
    run.includesClickhouse = setting.includesClickhouse !== false;

    if (!isScheduleDue) {
      // A retry runs once: cut short again, it waits for the schedule.
      run.runnerState = { [SCHEDULED_RETRY_STATE_KEY]: true };
    }

    return await BackupRunService.create({
      data: run,
      props: { isRoot: true },
    });
  }

  /*
   * The weekly restore drill (#12907), once it is due: queued, and the next
   * one moved a week on. It is due at the schedule's time on its day of the
   * week (getNextRestoreDrillAt), when a backup runs too, and waits while
   * any run is queued or running - that backup first - so it restores the
   * backup just made and never runs beside another run. Nothing happens
   * while drills or backups are off, or while the license does not include
   * backups; the next drill's time is forgotten then, so turning them on
   * starts from then. A week with no backup at the destination to restore
   * is skipped.
   */
  public async queueScheduledDrill(): Promise<BackupRun | null> {
    const setting: BackupSetting | null =
      await BackupSettingService.getSetting();

    if (!setting?.id) {
      return null;
    }

    if (
      setting.isDrillEnabled !== true ||
      setting.isEnabled === false ||
      !this.isBackupsActive()
    ) {
      if (setting.nextDrillAt) {
        await BackupSettingService.updateOneById({
          id: setting.id,
          data: { nextDrillAt: null } as never,
          props: { isRoot: true },
        });
      }

      return null;
    }

    const now: Date = this.now();
    const schedule: {
      frequency: BackupFrequency;
      timeOfDay: string;
      dayOfWeek: number;
    } = {
      frequency: setting.frequency || BackupFrequency.Daily,
      timeOfDay: setting.timeOfDay || "02:00",
      dayOfWeek: setting.dayOfWeek ?? 0,
    };

    if (!setting.nextDrillAt) {
      await BackupSettingService.updateOneById({
        id: setting.id,
        data: { nextDrillAt: getNextRestoreDrillAt(schedule, now) },
        props: { isRoot: true },
      });
      return null;
    }

    if (new Date(setting.nextDrillAt).getTime() > now.getTime()) {
      return null;
    }

    const busy: number = (
      await BackupRunService.countBy({
        query: {
          status: QueryHelper.any([
            BackupRunStatus.Queued,
            BackupRunStatus.Running,
          ]),
        },
        props: { isRoot: true },
      })
    ).toNumber();

    if (busy > 0) {
      return null;
    }

    await BackupSettingService.updateOneById({
      id: setting.id,
      data: { nextDrillAt: getNextRestoreDrillAt(schedule, now) },
      props: { isRoot: true },
    });

    const settings: BackupDestinationSettings =
      await BackupSettingService.getDestinationSettings(setting.id);
    const backup: BackupRun | null = await RestoreDrill.findBackupToDrill(
      BackupSettingsUtil.getDestinationFingerprint(settings),
    );

    if (!backup) {
      logger.info(
        "Backups: the weekly restore drill is due, and there is no backup at the destination to restore yet; the next drill is in a week.",
      );
      return null;
    }

    const run: BackupRun = new BackupRun();
    run.kind = BackupRunKind.Drill;
    run.trigger = BackupRunTrigger.Scheduled;
    run.status = BackupRunStatus.Queued;
    run.includesPostgres = true;
    run.includesClickhouse = backup.includesClickhouse === true;

    return await BackupRunService.create({
      data: run,
      props: { isRoot: true },
    });
  }

  /*
   * The oldest queued run, unless one is running. A queued backup that the
   * license no longer allows is cancelled with that reason.
   */
  public async claimNextRun(): Promise<BackupRun | null> {
    const running: number = (
      await BackupRunService.countBy({
        query: { status: BackupRunStatus.Running },
        props: { isRoot: true },
      })
    ).toNumber();

    if (running > 0) {
      return null;
    }

    for (;;) {
      const next: BackupRun | null = await BackupRunService.findOneBy({
        query: { status: BackupRunStatus.Queued },
        select: {
          _id: true,
          kind: true,
          trigger: true,
          status: true,
          includesPostgres: true,
          includesClickhouse: true,
          createdByUserId: true,
          restoredBackupRunId: true,
          runnerState: true,
          cancelRequestedAt: true,
          createdAt: true,
        },
        sort: { createdAt: SortOrder.Ascending },
        props: { isRoot: true },
      });

      if (!next) {
        return null;
      }

      // A restore drill needs the license as a backup does (#12907).
      const refusal: string | null = next.cancelRequestedAt
        ? "Cancelled by a master admin before it started."
        : (next.kind === BackupRunKind.Backup ||
              next.kind === BackupRunKind.Drill) &&
            !this.isBackupsActive()
          ? BACKUP_LICENSE_REQUIRED_MESSAGE
          : null;

      if (!refusal) {
        return next;
      }

      await BackupRunService.updateOneById({
        id: next.id!,
        data: {
          status: next.cancelRequestedAt
            ? BackupRunStatus.Cancelled
            : BackupRunStatus.Failed,
          finishedAt: this.now(),
          error: refusal,
        },
        props: { isRoot: true },
      });
    }
  }

  private start(run: BackupRun, lock: { release: () => Promise<void> }): void {
    const controller: AbortController = new AbortController();
    const runId: string = run.id!.toString();

    /*
     * One handler for the process (a name registers once): it stops the run
     * going on at shutdown, whichever it is, and gives it a few seconds to
     * stop the tools and abandon its uploads; the next tick cleans up the rest.
     */
    GracefulShutdown.registerHandler(
      BACKUP_SHUTDOWN_HANDLER_NAME,
      ShutdownPriority.Workers,
      async (): Promise<void> => {
        const current: CurrentRun | null = this.current;

        if (!current) {
          return;
        }

        current.controller.abort();

        await Promise.race([
          current.done,
          new Promise<void>((resolve: () => void) => {
            setTimeout(resolve, BACKUP_SHUTDOWN_WAIT_IN_MS).unref();
          }),
        ]);
      },
    );

    const execute: () => Promise<void> = async (): Promise<void> => {
      if (run.kind === BackupRunKind.Restore) {
        await this.restoreRunner.run({
          run,
          signal: controller.signal,
          onFailure: async (error: string): Promise<void> => {
            await this.notifyFailure({
              kind: BackupRunKind.Restore,
              trigger: run.trigger || BackupRunTrigger.Manual,
              error,
            });
          },
        });
        return;
      }

      if (run.kind === BackupRunKind.Drill) {
        await this.restoreDrill.run({
          run,
          signal: controller.signal,
          onFailure: async (error: string): Promise<void> => {
            await this.notifyFailure({
              kind: BackupRunKind.Drill,
              trigger: run.trigger || BackupRunTrigger.Scheduled,
              error,
            });
          },
        });
        return;
      }

      const outcome: Awaited<ReturnType<BackupRunner["run"]>> =
        await this.backupRunner.run({
          run,
          signal: controller.signal,
          onFailure: async (error: string): Promise<void> => {
            await this.notifyFailure({
              kind: BackupRunKind.Backup,
              trigger: run.trigger || BackupRunTrigger.Manual,
              error,
            });
          },
        });

      if (outcome) {
        await BackupNotifications.clearFailureNotification().catch(() => {
          // Told at the next failure anyway.
        });
      }
    };

    const done: Promise<void> = execute()
      .catch((error: unknown) => {
        logger.error(`Backups: run ${runId} stopped: ${errorText(error)}`);
      })
      .finally(async () => {
        this.current = null;
        await lock.release();
      });

    this.current = { runId, controller, done };
  }

  // Queues a backup now (Back up now), unless a run is already waiting or running.
  public static async queueManualBackup(data: {
    createdByUserId?: ObjectID | undefined;
    includesClickhouse: boolean;
  }): Promise<BackupRun> {
    const run: BackupRun = new BackupRun();
    run.kind = BackupRunKind.Backup;
    run.trigger = BackupRunTrigger.Manual;
    run.status = BackupRunStatus.Queued;
    run.includesPostgres = true;
    run.includesClickhouse = data.includesClickhouse;

    if (data.createdByUserId) {
      run.createdByUserId = data.createdByUserId;
    }

    return await BackupRunService.create({
      data: run,
      props: { isRoot: true },
    });
  }
}

// The scheduler of this process: the job's tick and the API's routes share it.
export const backupScheduler: BackupScheduler = new BackupScheduler();
