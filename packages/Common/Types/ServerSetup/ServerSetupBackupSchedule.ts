import { translationKey } from "../Translator";
import {
  BackupFrequency,
  getBackupIntervalInMs,
} from "../Backup/BackupSchedule";

/*
 * WHETHER THE ENTERPRISE EDITION'S SCHEDULED BACKUPS STILL MAKE BACKUPS (#12900).
 *
 * The setup checklist's Backups item read the newest backup the server
 * made, and a backup that succeeded said "Backed up on a schedule." however
 * old it was. Scheduled backups stop without failing: a master admin turns
 * them off, the license stops including them, or the scheduler never gets
 * to run. Nothing is queued then, so nothing fails and nobody is emailed,
 * while the item kept saying the server was backed up. The item now reads
 * the schedule too, and says which of these it is.
 *
 * Pure: the server, the Admin Dashboard and their tests read it.
 */

// The schedule, as the setup checklist reads it.
export interface ServerSetupBackupSchedule {
  // Whether a master admin left scheduled backups on.
  isEnabled: boolean;
  frequency: BackupFrequency;
  /*
   * When the next backup runs, as an ISO date: the schedule's own time, or
   * the retry of one a restart cut short when that comes first (#12911).
   */
  nextBackupAt: string | null;
  // Whether the license includes backups: without it, nothing is queued.
  isLicensed: boolean;
}

// Why scheduled backups made no backup lately, when they did not.
export enum ServerSetupBackupScheduleStop {
  // A master admin turned scheduled backups off.
  TurnedOff = "turned-off",
  // The license no longer includes backups.
  Unlicensed = "unlicensed",
  /*
   * On, and licensed, and still the newest backup is older than twice the
   * schedule's interval, or the next one is more than an interval overdue:
   * the scheduler is not running, or every run since failed to start.
   */
  Late = "late",
}

/*
 * What the Backups item says of the schedule: the status line of scheduled
 * backups that stopped, in place of "Out of date: the last backup finished
 * on {{time}}, more than a week ago.", and when the next one runs, under
 * "Backed up on a schedule.".
 */
export const SERVER_SETUP_BACKUP_SCHEDULE_WORDS: {
  late: string;
  turnedOff: string;
  unlicensed: string;
  nextBackup: string;
} = {
  late: translationKey(
    "Out of date: the last backup finished on {{time}}, longer ago than the schedule allows.",
  ),
  turnedOff: translationKey(
    "Scheduled backups are off; the last one finished on {{time}}.",
  ),
  unlicensed: translationKey(
    "Backups stopped: the license does not include them.",
  ),
  nextBackup: translationKey("The next backup runs on {{time}}."),
};

/*
 * Why the scheduled backups made no backup lately, or null while they make
 * them on time. The license is said first: it stops the schedule whether it
 * is on or off. A newest backup whose finish is not known is not judged
 * late: a check that cannot tell never says a server is not backed up.
 *
 *   Every hour     late after 2 hours
 *   Every day      late after 2 days
 *   Every week     late after 14 days
 */
export function getBackupScheduleStop(data: {
  schedule: ServerSetupBackupSchedule;
  // When the newest backup the server made finished, as an ISO date.
  lastFinishedAt: string | null;
  now: Date;
}): ServerSetupBackupScheduleStop | null {
  if (!data.schedule.isLicensed) {
    return ServerSetupBackupScheduleStop.Unlicensed;
  }

  if (!data.schedule.isEnabled) {
    return ServerSetupBackupScheduleStop.TurnedOff;
  }

  const interval: number = getBackupIntervalInMs(data.schedule.frequency);
  const finishedAt: number = data.lastFinishedAt
    ? new Date(data.lastFinishedAt).getTime()
    : NaN;

  if (
    !Number.isNaN(finishedAt) &&
    data.now.getTime() - finishedAt > 2 * interval
  ) {
    return ServerSetupBackupScheduleStop.Late;
  }

  const nextBackupAt: number = data.schedule.nextBackupAt
    ? new Date(data.schedule.nextBackupAt).getTime()
    : NaN;

  if (
    !Number.isNaN(nextBackupAt) &&
    data.now.getTime() - nextBackupAt > interval
  ) {
    return ServerSetupBackupScheduleStop.Late;
  }

  return null;
}

// The Backups item's status line for scheduled backups that stopped, and why.
export function getBackupScheduleStopWords(
  stop: ServerSetupBackupScheduleStop,
): string {
  switch (stop) {
    case ServerSetupBackupScheduleStop.TurnedOff:
      return SERVER_SETUP_BACKUP_SCHEDULE_WORDS.turnedOff;
    case ServerSetupBackupScheduleStop.Unlicensed:
      return SERVER_SETUP_BACKUP_SCHEDULE_WORDS.unlicensed;
    default:
      return SERVER_SETUP_BACKUP_SCHEDULE_WORDS.late;
  }
}
