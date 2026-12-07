import {
  SERVER_SETUP_BACKUP_STALE_AFTER_DAYS,
  ServerSetupBackupMadeBy,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupStatus,
} from "../ServerSetup/ServerSetupChecklist";
import { forHowLong } from "./ServerChannelAlerts";

/*
 * TELLING MASTER ADMINS WHEN THE SERVER'S BACKUPS FAIL OR STOP (#12788,
 * BACKUP-04).
 *
 * When the nightly `npm run backup` starts failing - a full disk, a changed
 * password - or stops running - a cron entry gone, a server rebuilt - the
 * server knows within a day: the server setup checklist's Backups step
 * turns Failing, and a week without a run turns it Stale. But it told no
 * one, and people found out on the day they needed the restore.
 *
 * So backups are an outage notification's subject (ServerAlertSubject.
 * Backups), read from that same step (ServerSetupChecklistUtil.
 * getBackupsCheck), so the step, OneUptime Health's finding and the
 * notification never disagree: failing when the step is Failing or Stale,
 * working again once it is Done or a master admin confirmed the server is
 * backed up. Nothing to say while backups were never set up: the step's
 * Warn says that, to whoever opens it.
 *
 * A scheduled backup of the Enterprise Edition that fails is emailed to
 * master admins by its own BackupNotifications, so it is not said again
 * here: on that path this subject says only that backups stopped.
 *
 * Pure. Kept apart from ServerAlerts, which reads it.
 */

// Where backups stand, for outage notifications (ServerAlertClusterSignals.backups).
export interface ServerAlertBackupsSignal {
  isFailing: boolean;
  // Out of date: no backup for longer than SERVER_SETUP_BACKUP_STALE_AFTER_DAYS.
  isStale: boolean;
  // Why the last backup failed, in OneUptime's own words; null otherwise.
  reason: string | null;
  // When the last backup the step read finished; null when it read none.
  lastBackupAt: string | null;
  // Working on a master admin's word that the server is backed up.
  isConfirmed: boolean;
}

const SEE_WHY: string = "See Server Setup in the Admin Dashboard.";

export default class BackupAlerts {
  /*
   * What the Backups step says, as outage notifications tell it; null:
   * nothing to say (never set up, or a failed scheduled backup, which
   * BackupNotifications emails).
   */
  public static evaluate(
    check: ServerSetupCheckResult | null | undefined,
  ): ServerAlertBackupsSignal | null {
    if (!check || check.id !== ServerSetupCheckId.Backups) {
      return null;
    }

    if (check.status === ServerSetupStatus.Failing) {
      if (check.backupMadeBy === ServerSetupBackupMadeBy.Schedule) {
        return null;
      }

      return {
        isFailing: true,
        isStale: false,
        reason: check.reason || null,
        lastBackupAt: check.time || null,
        isConfirmed: false,
      };
    }

    if (check.status === ServerSetupStatus.Stale) {
      return {
        isFailing: true,
        isStale: true,
        reason: null,
        lastBackupAt: check.time || null,
        isConfirmed: false,
      };
    }

    if (check.status === ServerSetupStatus.Done) {
      return {
        isFailing: false,
        isStale: false,
        reason: null,
        lastBackupAt: check.time || null,
        isConfirmed: false,
      };
    }

    if (check.status === ServerSetupStatus.Confirmed) {
      return {
        isFailing: false,
        isStale: false,
        reason: null,
        lastBackupAt: null,
        isConfirmed: true,
      };
    }

    return null;
  }

  /*
   * The message's words: why the last backup failed, in the step's own
   * sentence, or for how long nothing backed the server up - how long,
   * never since what time (see ServerChannelAlerts' forHowLong).
   */
  public static getText(data: {
    isFailing: boolean;
    server: string;
    signal: ServerAlertBackupsSignal | null;
    now: Date;
  }): { title: string; body: string } {
    const server: string = data.server;
    const signal: ServerAlertBackupsSignal | null = data.signal;
    const lastBackupAt: number = signal?.lastBackupAt
      ? Date.parse(signal.lastBackupAt)
      : NaN;
    const ago: string | null = Number.isNaN(lastBackupAt)
      ? null
      : forHowLong(data.now.getTime() - lastBackupAt);

    if (!data.isFailing) {
      return {
        title: `Backups of ${server} work again`,
        body: signal?.isConfirmed
          ? `A master admin confirmed ${server} is backed up.`
          : ago
            ? `A backup of ${server} finished ${ago} ago.`
            : `${server} is backed up again.`,
      };
    }

    if (signal?.isStale) {
      return {
        title: `Backups of ${server} stopped`,
        body: ago
          ? `Nothing has backed up ${server} for ${ago}: its last backup is more than ${SERVER_SETUP_BACKUP_STALE_AFTER_DAYS} days old. ${SEE_WHY}`
          : `Nothing has backed up ${server} for more than ${SERVER_SETUP_BACKUP_STALE_AFTER_DAYS} days. ${SEE_WHY}`,
      };
    }

    return {
      title: `Backups of ${server} are failing`,
      body: signal?.reason
        ? `On ${server}: ${signal.reason} ${SEE_WHY}`
        : `On ${server}, the last backup did not finish. ${SEE_WHY}`,
    };
  }
}
