/*
 * WHETHER THE BACKUPS RESTORE (#12907).
 *
 * A backup used to count once it was written: the Enterprise Edition read
 * its table of contents back, and `npm run backup` saw pg_dump exit 0.
 * Neither ever restored one, so a dump damaged after its table of contents,
 * or one this version cannot restore, was found in the incident. Now both
 * check:
 *
 *   - the Enterprise Edition's restore drill, weekly once switched on,
 *     restores the newest backup into scratch databases beside the live
 *     ones, counts what came back, and drops them;
 *   - `npm run backup -- --verify`, or BACKUP_VERIFY=weekly, restores the
 *     dump it just made into a scratch database, counts its projects, and
 *     drops it.
 *
 * What the server keeps of them, for the setup checklist: whether they run
 * on a schedule, when the first one ran, the newest that passed and how
 * long its restore took, and the newest since that did not pass.
 *
 * Pure: the server, the checklist's rules and their tests read it.
 */

/*
 * Scheduled checks that have not passed for this long leave the backups
 * unproven, once they have run for this long.
 */
export const BACKUP_RESTORE_PROVEN_FOR_DAYS: number = 30;

// Where a restore drill's run keeps how long its restores took, in whole seconds.
export const BACKUP_DRILL_RESTORE_SECONDS_KEY: string = "restoreSeconds";

/*
 * Where a restore drill that failed keeps that it could not run, rather
 * than that the backup did not restore: OneUptime restarted while it ran,
 * there was no backup to restore, or no scratch database could be made.
 */
export const BACKUP_DRILL_COULD_NOT_RUN_KEY: string = "couldNotRun";

// How a check went, as `npm run backup` says it.
export enum BackupRestoreCheckOutcome {
  // The backup restored, and held what it should.
  Passed = "ok",
  // The backup did not restore.
  Failed = "failed",
  // The check could not run: no scratch database could be made for it.
  Unchecked = "unchecked",
}

export interface BackupRestoreChecks {
  // Whether checks run on a schedule: the weekly restore drill, or BACKUP_VERIFY=weekly.
  isScheduled: boolean;
  // When the first check ran, as an ISO date: scheduled checks have their 30 days from it.
  firstAt: string | null;
  /*
   * The newest check that passed: when, as an ISO date, and how long its
   * restore took in whole seconds (null when it was not said).
   */
  passed: { at: string; restoreSeconds: number | null } | null;
  /*
   * The newest check after that one which did not pass: the backup did not
   * restore, or the check could not run at all (couldNotRun).
   */
  notPassed: { at: string; couldNotRun: boolean } | null;
}

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

// A date as an ISO string, or null when it is not one.
const readDate: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" && !(value instanceof Date)) {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date.toISOString();
};

// A whole number of seconds, from 0 up, or null.
export const readBackupRestoreSeconds: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    return null;
  }

  return value;
};

// How long a restore drill's restores took, from its run's runnerState, or null.
export const readBackupDrillRestoreSeconds: (
  runnerState: unknown,
) => number | null = (runnerState: unknown): number | null => {
  return isObject(runnerState)
    ? readBackupRestoreSeconds(runnerState[BACKUP_DRILL_RESTORE_SECONDS_KEY])
    : null;
};

// Whether a restore drill could not run, from its run's runnerState.
export const readBackupDrillCouldNotRun: (runnerState: unknown) => boolean = (
  runnerState: unknown,
): boolean => {
  return (
    isObject(runnerState) &&
    runnerState[BACKUP_DRILL_COULD_NOT_RUN_KEY] === true
  );
};

export const isBackupRestoreCheckOutcome: (
  value: unknown,
) => value is BackupRestoreCheckOutcome = (
  value: unknown,
): value is BackupRestoreCheckOutcome => {
  return Object.values(BackupRestoreCheckOutcome).includes(
    value as BackupRestoreCheckOutcome,
  );
};

/*
 * The checks kept, read whole, or null when there are none or the value is
 * not them. A part that does not read is left out.
 */
export const readBackupRestoreChecks: (
  value: unknown,
) => BackupRestoreChecks | null = (
  value: unknown,
): BackupRestoreChecks | null => {
  if (!isObject(value) || typeof value["isScheduled"] !== "boolean") {
    return null;
  }

  const passedValue: unknown = value["passed"];
  const notPassedValue: unknown = value["notPassed"];
  const passedAt: string | null = isObject(passedValue)
    ? readDate(passedValue["at"])
    : null;
  const notPassedAt: string | null = isObject(notPassedValue)
    ? readDate(notPassedValue["at"])
    : null;

  return {
    isScheduled: value["isScheduled"],
    firstAt: readDate(value["firstAt"]),
    passed:
      passedAt && isObject(passedValue)
        ? {
            at: passedAt,
            restoreSeconds: readBackupRestoreSeconds(
              passedValue["restoreSeconds"],
            ),
          }
        : null,
    notPassed:
      notPassedAt && isObject(notPassedValue)
        ? {
            at: notPassedAt,
            couldNotRun: notPassedValue["couldNotRun"] === true,
          }
        : null,
  };
};

/*
 * The checks once one more ran at `now`, as the server carries them from
 * one run of `npm run backup` to the next: a pass replaces the one before
 * and clears a failure; a failure, or a check that could not run, is kept
 * beside the last pass. Whether checks are scheduled is what the newest run
 * said. Null while nothing was ever checked or scheduled.
 */
export const addBackupRestoreCheck: (data: {
  previous: BackupRestoreChecks | null;
  outcome: BackupRestoreCheckOutcome | undefined;
  restoreSeconds: number | null;
  isScheduled: boolean;
  now: Date;
}) => BackupRestoreChecks | null = (data: {
  previous: BackupRestoreChecks | null;
  outcome: BackupRestoreCheckOutcome | undefined;
  restoreSeconds: number | null;
  isScheduled: boolean;
  now: Date;
}): BackupRestoreChecks | null => {
  if (!data.previous && !data.outcome && !data.isScheduled) {
    return null;
  }

  const at: string = data.now.toISOString();
  const checks: BackupRestoreChecks = {
    isScheduled: data.isScheduled,
    firstAt: data.previous?.firstAt || null,
    passed: data.previous?.passed || null,
    notPassed: data.previous?.notPassed || null,
  };

  if (!data.outcome) {
    return checks;
  }

  checks.firstAt = checks.firstAt || at;

  if (data.outcome === BackupRestoreCheckOutcome.Passed) {
    checks.passed = { at: at, restoreSeconds: data.restoreSeconds };
    checks.notPassed = null;
  } else {
    checks.notPassed = {
      at: at,
      couldNotRun: data.outcome === BackupRestoreCheckOutcome.Unchecked,
    };
  }

  return checks;
};

/*
 * Whether the backups are unproven: checks run on a schedule, have run for
 * 30 days, and none passed in the last 30. Never before the first check,
 * nor in its first 30 days: a schedule just switched on has not had the
 * time to prove anything.
 */
export const isBackupRestoreUnproven: (data: {
  checks: BackupRestoreChecks;
  now: Date;
}) => boolean = (data: { checks: BackupRestoreChecks; now: Date }): boolean => {
  if (!data.checks.isScheduled || !data.checks.firstAt) {
    return false;
  }

  const window: number = BACKUP_RESTORE_PROVEN_FOR_DAYS * DAY_IN_MS;
  const firstAt: number = new Date(data.checks.firstAt).getTime();

  if (Number.isNaN(firstAt) || data.now.getTime() - firstAt < window) {
    return false;
  }

  const passedAt: number = data.checks.passed
    ? new Date(data.checks.passed.at).getTime()
    : NaN;

  return Number.isNaN(passedAt) || data.now.getTime() - passedAt > window;
};
