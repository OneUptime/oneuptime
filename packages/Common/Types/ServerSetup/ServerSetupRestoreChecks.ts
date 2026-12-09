import { TemplateValues, translationKey } from "../Translator";
import { BackupRestoreChecks } from "../Backup/BackupRestoreChecks";

/*
 * WHAT THE BACKUPS ITEM SAYS OF RESTORING THE BACKUPS (#12907).
 *
 * The Enterprise Edition's restore drill and `npm run backup -- --verify`
 * restore a backup into a scratch database and drop it
 * (Types/Backup/BackupRestoreChecks). Server Setup says when one last
 * passed, and how long its restore took - how long a restore would take in
 * an incident - and a check since that did not pass. Checks that run on a
 * schedule and have not passed for 30 days leave the item out of date, and
 * Admin Health says so.
 *
 * Pure: the server, the Admin Dashboard and their tests read it.
 */

export const SERVER_SETUP_RESTORE_CHECK_WORDS: {
  restorable: string;
  restorableQuickly: string;
  restorableAt: string;
  failed: string;
  couldNotRun: string;
  unproven: string;
} = {
  restorable: translationKey(
    "Restorable: checked on {{time}}, the restore took {{minutes}} min.",
  ),
  restorableQuickly: translationKey(
    "Restorable: checked on {{time}}, the restore took under a minute.",
  ),
  restorableAt: translationKey("Restorable: checked on {{time}}."),
  failed: translationKey(
    "The last restore check failed on {{time}}: the backup did not restore.",
  ),
  couldNotRun: translationKey(
    "The last restore check could not run on {{time}}.",
  ),
  unproven: translationKey(
    "Not proven restorable: no restore check has passed in 30 days.",
  ),
};

// What the Backups item carries of the checks, for the lines under it.
export interface ServerSetupRestoreChecks {
  // When the newest check that passed finished, as an ISO date.
  passedAt?: string | undefined;
  // How long its restore took, in whole seconds.
  restoreSeconds?: number | undefined;
  // When the newest check since that did not pass finished, as an ISO date.
  notPassedAt?: string | undefined;
  // Whether that check could not run at all, rather than restore the backup.
  couldNotRun?: boolean | undefined;
}

const isDate: (value: unknown) => value is string = (
  value: unknown,
): value is string => {
  return typeof value === "string" && !Number.isNaN(new Date(value).getTime());
};

// What the item says of the checks kept, or null when there is nothing to say.
export function toServerSetupRestoreChecks(
  checks: BackupRestoreChecks,
): ServerSetupRestoreChecks | null {
  const said: ServerSetupRestoreChecks = {};

  if (checks.passed) {
    said.passedAt = checks.passed.at;

    if (checks.passed.restoreSeconds !== null) {
      said.restoreSeconds = checks.passed.restoreSeconds;
    }
  }

  if (checks.notPassed) {
    said.notPassedAt = checks.notPassed.at;

    if (checks.notPassed.couldNotRun) {
      said.couldNotRun = true;
    }
  }

  return Object.keys(said).length > 0 ? said : null;
}

// The same, read back from an answer; undefined when it holds none.
export function readServerSetupRestoreChecks(
  value: unknown,
): ServerSetupRestoreChecks | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const row: Record<string, unknown> = value as Record<string, unknown>;
  const said: ServerSetupRestoreChecks = {};

  if (isDate(row["passedAt"])) {
    said.passedAt = row["passedAt"];
  }

  const seconds: unknown = row["restoreSeconds"];

  if (
    said.passedAt &&
    typeof seconds === "number" &&
    Number.isSafeInteger(seconds) &&
    seconds >= 0
  ) {
    said.restoreSeconds = seconds;
  }

  if (isDate(row["notPassedAt"])) {
    said.notPassedAt = row["notPassedAt"];

    if (row["couldNotRun"] === true) {
      said.couldNotRun = true;
    }
  }

  return Object.keys(said).length > 0 ? said : undefined;
}

/*
 * The lines under the item: the newest pass with how long its restore took
 * (in whole minutes, rounded up; under a minute said so), then a check since
 * that did not pass. `formatTime` writes a date in the reader's words.
 */
export function getServerSetupRestoreCheckLines(data: {
  checks: ServerSetupRestoreChecks;
  formatTime: (value: string) => string;
}): Array<{ template: string; values: TemplateValues }> {
  const lines: Array<{ template: string; values: TemplateValues }> = [];

  if (data.checks.passedAt) {
    const seconds: number | undefined = data.checks.restoreSeconds;

    if (seconds !== undefined && seconds >= 60) {
      lines.push({
        template: SERVER_SETUP_RESTORE_CHECK_WORDS.restorable,
        values: {
          time: data.formatTime(data.checks.passedAt),
          minutes: Math.ceil(seconds / 60),
        },
      });
    } else if (seconds !== undefined) {
      lines.push({
        template: SERVER_SETUP_RESTORE_CHECK_WORDS.restorableQuickly,
        values: { time: data.formatTime(data.checks.passedAt) },
      });
    } else {
      // How long is not known: when it passed is still worth saying.
      lines.push({
        template: SERVER_SETUP_RESTORE_CHECK_WORDS.restorableAt,
        values: { time: data.formatTime(data.checks.passedAt) },
      });
    }
  }

  if (data.checks.notPassedAt) {
    lines.push({
      template: data.checks.couldNotRun
        ? SERVER_SETUP_RESTORE_CHECK_WORDS.couldNotRun
        : SERVER_SETUP_RESTORE_CHECK_WORDS.failed,
      values: { time: data.formatTime(data.checks.notPassedAt) },
    });
  }

  return lines;
}
