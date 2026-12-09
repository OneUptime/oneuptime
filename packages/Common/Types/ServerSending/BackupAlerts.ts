import {
  SERVER_SETUP_BACKUP_STALE_AFTER_DAYS,
  ServerSetupBackupMadeBy,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupStatus,
} from "../ServerSetup/ServerSetupChecklist";
import { ServerSetupBackupScheduleStop } from "../ServerSetup/ServerSetupBackupSchedule";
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
 * here: on that path this subject says only that backups stopped. The step
 * is read with the schedule that made them (#13089), as the whole
 * checklist reads it, so it says why they stopped: the license no longer
 * includes backups, a master admin turned them off, or none ran for longer
 * than the schedule allows. Turned off is told once, not every day
 * (isRemindedDaily): a master admin chose it.
 *
 * Pure. Kept apart from ServerAlerts, which reads it.
 */

// Where backups stand, for outage notifications (ServerAlertClusterSignals.backups).
export interface ServerAlertBackupsSignal {
  isFailing: boolean;
  /*
   * Out of date: no backup for longer than SERVER_SETUP_BACKUP_STALE_AFTER_DAYS,
   * or scheduled backups that stopped (scheduleStop).
   */
  isStale: boolean;
  // Why the last backup failed, in OneUptime's own words; null otherwise.
  reason: string | null;
  // When the last backup the step read finished; null when it read none.
  lastBackupAt: string | null;
  // Working on a master admin's word that the server is backed up.
  isConfirmed: boolean;
  /*
   * Why the Enterprise Edition's scheduled backups made no backup lately,
   * when that is why it is out of date (#13089); left out otherwise.
   */
  scheduleStop?: ServerSetupBackupScheduleStop | undefined;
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
        ...(check.backupScheduleStop
          ? { scheduleStop: check.backupScheduleStop }
          : {}),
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

    if (signal?.isStale && signal.scheduleStop) {
      return {
        title: `Backups of ${server} stopped`,
        body: `${BackupAlerts.getScheduleStopText({
          stop: signal.scheduleStop,
          server: server,
          ago: ago,
        })} ${SEE_WHY}`,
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

  /*
   * Whether backups that stay stopped are told again a day after they were
   * last told, as anything that stays stopped is (#12788). Not scheduled
   * backups a master admin turned off (#13089): one of them chose it, so it
   * is told once, and left till they are on again or a master admin
   * confirms, on the Backups step, that the server is backed up another way.
   */
  public static isRemindedDaily(
    signal: ServerAlertBackupsSignal | null | undefined,
  ): boolean {
    return signal?.scheduleStop !== ServerSetupBackupScheduleStop.TurnedOff;
  }

  /*
   * Why scheduled backups stopped (#13089), as the Backups step says it
   * (getBackupScheduleStopWords), and for how long since the last one
   * finished, when that is known.
   */
  private static getScheduleStopText(data: {
    stop: ServerSetupBackupScheduleStop;
    server: string;
    ago: string | null;
  }): string {
    const lastOne: string = data.ago
      ? ` The last one finished ${data.ago} ago.`
      : "";

    switch (data.stop) {
      case ServerSetupBackupScheduleStop.Unlicensed:
        return `Scheduled backups of ${data.server} stopped: the license no longer includes backups.${lastOne}`;
      case ServerSetupBackupScheduleStop.TurnedOff:
        return `Scheduled backups of ${data.server} were turned off.${lastOne}`;
      default:
        return data.ago
          ? `The last scheduled backup of ${data.server} finished ${data.ago} ago, longer ago than its schedule allows.`
          : `Scheduled backups of ${data.server} are late: none ran when its schedule said.`;
    }
  }
}
