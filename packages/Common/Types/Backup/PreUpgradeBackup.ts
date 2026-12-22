import {
  BACKUP_LICENSE_REQUIRED_MESSAGE,
  BackupRunStatus,
} from "./BackupRunTypes";

/*
 * THE BACKUP AN UPGRADE TAKES BEFORE ITS MIGRATIONS RUN (#12908).
 *
 * With the Enterprise Edition's backups set up, whatever applies a release's
 * schema migrations - the Helm chart's migrate Job, or the app as it starts
 * on Docker Compose - first has a backup taken, with the trigger
 * BeforeUpgrade, and migrates only once it succeeded. A migration that goes
 * wrong is then undone by restoring that backup (docs/installation/upgrading,
 * "Roll back"), whatever the schedule's last backup was.
 *
 * The backup is taken by the release that runs while the new one migrates:
 * its worker's scheduler claims the queued run as it claims any other
 * (ee/Server/Backup/BackupScheduler). On Kubernetes the old pods serve until
 * the new ones are ready, so it is there. On Docker Compose one container
 * runs everything and is replaced by the new one, so `npm run update` and
 * `npm run upgrade` have the backup taken before they replace it; what the
 * app finds as it starts is that backup (isCoveringPreUpgradeBackup), and it
 * takes no second one.
 *
 * Pure: the server's half (Server/Infrastructure/Postgres/PreUpgradeBackup)
 * reads the run's row and hands it here, with the database's clock.
 */

// The setting that lets one upgrade migrate without the backup.
export const SKIP_PRE_UPGRADE_BACKUP_SETTING: string =
  "SKIP_PRE_UPGRADE_BACKUP";

// The setting that bounds the wait for it, in minutes.
export const PRE_UPGRADE_BACKUP_TIMEOUT_SETTING: string =
  "DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES";

export const DEFAULT_PRE_UPGRADE_BACKUP_TIMEOUT_MINUTES: number = 60;

/*
 * A backup taken before an upgrade covers the database for this long after
 * it finished, while no migration ran since: the time `npm run update`
 * takes to pull the new images and start them.
 */
export const PRE_UPGRADE_BACKUP_COVERS_FOR_MS: number = 6 * 60 * 60 * 1000;

/*
 * A queued backup that no worker took in this long, while no other run
 * showed a worker at work, has no worker to take it: Docker Compose's app
 * replaced before the backup was taken, or a Community Edition image. The
 * scheduler looks every minute.
 */
export const PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS: number = 3 * 60 * 1000;

/*
 * A running backup whose heartbeat is older than this lost its worker: the
 * scheduler's three minutes (STALE_RUN_AFTER_IN_MS), and a margin.
 */
export const PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS: number = 5 * 60 * 1000;

// What a run's runnerState holds of the upgrade it was taken before.
export const PRE_UPGRADE_BACKUP_STATE_KEY: string = "beforeUpgrade";

// A run of the backup, as its row has it: times in ms, by the database's clock.
export interface PreUpgradeBackupRun {
  status: BackupRunStatus | string;
  error: string | null;
  createdAtMs: number;
  startedAtMs: number | null;
  heartbeatAtMs: number | null;
  finishedAtMs: number | null;
  // The newest schema migration the backed-up database had (its manifest).
  lastMigration: string | null;
}

export enum PreUpgradeBackupVerdict {
  // Queued or running: look again.
  Wait = "wait",
  Succeeded = "succeeded",
  // The license does not include backups: migrate without one.
  NotLicensed = "not-licensed",
  // Nothing took it: migrate without one, saying so.
  NoWorker = "no-worker",
  Failed = "failed",
  Cancelled = "cancelled",
  // Its worker stopped answering.
  Stopped = "stopped",
  // It ran out of DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES.
  TimedOut = "timed-out",
}

/*
 * Whether a backup taken before an upgrade already covers the database as
 * it is: it succeeded within PRE_UPGRADE_BACKUP_COVERS_FOR_MS, and the
 * database has run no migration since. A database whose migrations cannot
 * be read is covered by none.
 */
export function isCoveringPreUpgradeBackup(data: {
  run: PreUpgradeBackupRun;
  newestMigration: string | null;
  nowMs: number;
}): boolean {
  return (
    data.run.status === BackupRunStatus.Succeeded &&
    Boolean(data.newestMigration) &&
    data.run.lastMigration === data.newestMigration &&
    data.run.finishedAtMs !== null &&
    data.nowMs - data.run.finishedAtMs <= PRE_UPGRADE_BACKUP_COVERS_FOR_MS
  );
}

/*
 * Whether a run another process queued is one to wait for rather than
 * queue a second: queued, or running with a worker that still answers.
 */
export function isPreUpgradeBackupUnderWay(data: {
  run: PreUpgradeBackupRun;
  nowMs: number;
}): boolean {
  if (data.run.status === BackupRunStatus.Queued) {
    return true;
  }

  return (
    data.run.status === BackupRunStatus.Running &&
    !isPreUpgradeBackupStopped(data)
  );
}

function isPreUpgradeBackupStopped(data: {
  run: PreUpgradeBackupRun;
  nowMs: number;
}): boolean {
  const lastSign: number =
    data.run.heartbeatAtMs ?? data.run.startedAtMs ?? data.run.createdAtMs;

  return data.nowMs - lastSign > PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS;
}

/*
 * What to do about the backup after one more look at its row. `waitedMs` is
 * how long this process has waited; `lastWorkerSignMs` when a worker was
 * last seen at work on another run (heartbeat or end), or null.
 */
export function judgePreUpgradeBackup(data: {
  run: PreUpgradeBackupRun;
  nowMs: number;
  waitedMs: number;
  timeoutMs: number;
  lastWorkerSignMs: number | null;
}): PreUpgradeBackupVerdict {
  const run: PreUpgradeBackupRun = data.run;

  switch (run.status) {
    case BackupRunStatus.Succeeded:
      return PreUpgradeBackupVerdict.Succeeded;
    case BackupRunStatus.Failed:
      return isLicenseRefusal(run.error)
        ? PreUpgradeBackupVerdict.NotLicensed
        : PreUpgradeBackupVerdict.Failed;
    case BackupRunStatus.Cancelled:
      return PreUpgradeBackupVerdict.Cancelled;
    default:
      break;
  }

  if (data.waitedMs >= data.timeoutMs) {
    return PreUpgradeBackupVerdict.TimedOut;
  }

  if (run.status === BackupRunStatus.Queued) {
    const unclaimedSince: number = Math.max(
      run.createdAtMs,
      data.lastWorkerSignMs ?? run.createdAtMs,
    );

    return data.nowMs - unclaimedSince >= PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS
      ? PreUpgradeBackupVerdict.NoWorker
      : PreUpgradeBackupVerdict.Wait;
  }

  if (run.status === BackupRunStatus.Running) {
    return isPreUpgradeBackupStopped({ run, nowMs: data.nowMs })
      ? PreUpgradeBackupVerdict.Stopped
      : PreUpgradeBackupVerdict.Wait;
  }

  // A status this release does not know: a newer release's. Wait for it.
  return PreUpgradeBackupVerdict.Wait;
}

function isLicenseRefusal(error: string | null): boolean {
  return Boolean(error) && error!.trim() === BACKUP_LICENSE_REQUIRED_MESSAGE;
}

/*
 * Why the migrations do not run, for a verdict that stops them: the error
 * the migrate Job or the app exits with, which names the backup's own
 * error and the way to upgrade without it.
 */
export function describePreUpgradeBackupRefusal(data: {
  verdict: PreUpgradeBackupVerdict;
  error: string | null;
  timeoutMinutes: number;
}): string {
  const reason: string =
    data.verdict === PreUpgradeBackupVerdict.Cancelled
      ? "it was cancelled"
      : data.verdict === PreUpgradeBackupVerdict.Stopped
        ? "the worker taking it stopped answering"
        : data.verdict === PreUpgradeBackupVerdict.TimedOut
          ? `it did not finish within ${data.timeoutMinutes}\u00A0minutes (${PRE_UPGRADE_BACKUP_TIMEOUT_SETTING})`
          : "it failed";
  const said: string = data.error?.trim()
    ? `: ${data.error.trim().replace(/\.$/, "")}`
    : "";

  return `No migration ran: the backup an upgrade takes before its migrations did not succeed, as ${reason}${said}. The Admin Dashboard's Settings > Backups shows the run. Fix what stopped it and upgrade again, or set ${SKIP_PRE_UPGRADE_BACKUP_SETTING}=true for this one upgrade to migrate without that backup.`;
}
