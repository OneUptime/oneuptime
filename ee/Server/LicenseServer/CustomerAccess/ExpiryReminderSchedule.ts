import { ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS } from "Common/Types/EnterpriseLicense/EnterpriseLicensePeriods";
import EnterpriseLicenseReminderStage from "Common/Types/EnterpriseLicense/EnterpriseLicenseReminderStage";

/*
 * WHEN A LICENSE'S CUSTOMER IS REMINDED OF ITS EXPIRY (#13779).
 *
 * Before: a reminder every day from 45 days before the expiry until two
 * weeks after the grace period ended - some sixty emails per license, to
 * every master admin, each saying nearly the same thing. Now a few, each
 * once, when there is something new to say:
 *
 *   FirstNotice   when the reminder period starts (45 days before, unless
 *                 Settings change it)
 *   TwoWeeks      14 days before
 *   OneWeek       7 days before
 *   OneDay        1 day before
 *   Expired       when it expires, and the grace period starts
 *   GraceEnding   7 days before the grace period ends
 *   GraceEnded    when the grace period ends, and enterprise features stop
 *
 * A stage before the reminder period starts is left out. The job runs once
 * a day; a stage is sent by the first run after it falls due, and only
 * while it is the latest stage due and fell due less than
 * STAGE_CATCH_UP_HOURS ago: a license issued (or renewed) with less time
 * left than a stage is not sent that stage late, after the email that told
 * its customer when it expires; a day the job missed does not send two
 * reminders at once. Each stage is sent once per expiry date (the job
 * claims it, LicenseActivity), so a renewal - a new expiry - starts the
 * stages over.
 */

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

/*
 * How long after it falls due a stage is still sent: the job runs daily,
 * with room for a run that starts late or fails once.
 */
export const STAGE_CATCH_UP_HOURS: number = 36;

export interface DueReminder {
  stage: EnterpriseLicenseReminderStage;
  dueAt: Date;
}

// Each stage, and when it falls due for a license expiring at `expiresAt`.
export const getReminderStages: (data: {
  expiresAt: Date;
  reminderDays: number;
}) => Array<DueReminder> = (data: {
  expiresAt: Date;
  reminderDays: number;
}): Array<DueReminder> => {
  const expiresAtMs: number = data.expiresAt.getTime();
  const graceEndsAtMs: number =
    expiresAtMs + ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS * DAY_IN_MS;
  const reminderDays: number = Math.max(0, Math.floor(data.reminderDays));

  const before: Array<{ stage: EnterpriseLicenseReminderStage; days: number }> =
    [
      { stage: EnterpriseLicenseReminderStage.FirstNotice, days: reminderDays },
      { stage: EnterpriseLicenseReminderStage.TwoWeeks, days: 14 },
      { stage: EnterpriseLicenseReminderStage.OneWeek, days: 7 },
      { stage: EnterpriseLicenseReminderStage.OneDay, days: 1 },
    ];

  const stages: Array<DueReminder> = [];

  for (const { stage, days } of before) {
    /*
     * Within the reminder period only - and a first notice that falls on
     * another stage's day is that stage (a period of 14 days is the
     * two-week reminder).
     */
    if (days <= 0 || days > reminderDays) {
      continue;
    }

    if (
      stage === EnterpriseLicenseReminderStage.FirstNotice &&
      [14, 7, 1].includes(days)
    ) {
      continue;
    }

    stages.push({ stage, dueAt: new Date(expiresAtMs - days * DAY_IN_MS) });
  }

  stages.push(
    {
      stage: EnterpriseLicenseReminderStage.Expired,
      dueAt: new Date(expiresAtMs),
    },
    {
      stage: EnterpriseLicenseReminderStage.GraceEnding,
      dueAt: new Date(graceEndsAtMs - 7 * DAY_IN_MS),
    },
    {
      stage: EnterpriseLicenseReminderStage.GraceEnded,
      dueAt: new Date(graceEndsAtMs),
    },
  );

  return stages;
};

/*
 * The reminder to send now, if any: the latest stage that has fallen due,
 * when it fell due less than STAGE_CATCH_UP_HOURS ago. Whether it was sent
 * already is the job's to know (LicenseActivity).
 */
export const getDueReminder: (data: {
  expiresAt: Date;
  reminderDays: number;
  now: Date;
}) => DueReminder | null = (data: {
  expiresAt: Date;
  reminderDays: number;
  now: Date;
}): DueReminder | null => {
  const nowMs: number = data.now.getTime();

  const due: Array<DueReminder> = getReminderStages(data).filter(
    (reminder: DueReminder): boolean => {
      return reminder.dueAt.getTime() <= nowMs;
    },
  );

  const latest: DueReminder | undefined = due[due.length - 1];

  if (!latest) {
    return null;
  }

  if (nowMs - latest.dueAt.getTime() >= STAGE_CATCH_UP_HOURS * HOUR_IN_MS) {
    return null;
  }

  return latest;
};

// The key a reminder is claimed with: one stage, for one expiry date.
export const getReminderDedupKey: (data: {
  stage: EnterpriseLicenseReminderStage;
  expiresAt: Date;
}) => string = (data: {
  stage: EnterpriseLicenseReminderStage;
  expiresAt: Date;
}): string => {
  return `ExpiryReminder:${data.stage}:${data.expiresAt.toISOString()}`;
};
