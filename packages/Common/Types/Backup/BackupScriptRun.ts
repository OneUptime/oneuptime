/*
 * `npm run backup` TELLS THE SERVER IT RAN (#7026).
 *
 * On the Community Edition a server's backups are `npm run backup`
 * (backup.sh, on the Docker Compose server): a pg_dump of PostgreSQL into
 * the Backups folder. The server used to know nothing of it, so the setup
 * checklist's Backups item was only the admin's word ("This server is
 * backed up"). Now the script tells the server each time it runs, through
 * Scripts/Install/BackupScriptRun.js, and the item is measured, as the
 * Enterprise Edition's scheduled backups are: "Backed up with npm run
 * backup", "Failing: the last backup failed on ...", or out of date.
 *
 * What is recorded is what the checklist needs and nothing else: when the
 * server was told (the run had just finished), whether pg_dump succeeded,
 * the size of the dump it wrote, how its ClickHouse part went when it was
 * asked for one (#12910), why a run that made no dump was refused
 * (#12897), and how its copy off the server went (#12899). Never a path, a
 * host, a destination or a credential.
 * One record, GlobalConfig.backupScriptLastRun, replaced by every run - but
 * for its restore checks (#12907), carried from run to run, as most runs
 * check nothing: when one last passed and how long its restore took.
 *
 * Who may tell it: only the server's operator. The script presents the
 * server's own cluster key (ONEUPTIME_SECRET, from config.env) to the
 * ingress on that same server, POST /api/admin/health/backup-run, behind
 * ClusterKeyAuthorization, as `npm run doctor` asks the server how it is.
 * No session and no API key is taken there: a project's member, an outsider
 * and a master admin's browser are all refused. A master admin says a server
 * is backed up some other way on the checklist itself.
 *
 * Pure, with no Node or browser APIs: the server, the checklist's rules and
 * their tests read it.
 */

import {
  addBackupRestoreCheck,
  BackupRestoreCheckOutcome,
  BackupRestoreChecks,
  isBackupRestoreCheckOutcome,
  readBackupRestoreChecks,
  readBackupRestoreSeconds,
} from "./BackupRestoreChecks";

// Where the script tells the server, under the app's /api/admin/health.
export const BACKUP_SCRIPT_RUN_PATH: string = "/backup-run";

// The whole address, as the script calls it on the server's own ingress.
export const BACKUP_SCRIPT_RUN_URL_PATH: string = `/api/admin/health${BACKUP_SCRIPT_RUN_PATH}`;

/*
 * How the ClickHouse part of a run went (#12910): `--with-clickhouse` and
 * `--clickhouse-native-backup` back up the telemetry after PostgreSQL, and
 * the run used to tell the server pg_dump's outcome alone, so a ClickHouse
 * part that failed every night showed as "Backed up with npm run backup".
 */
export enum BackupScriptClickhouseOutcome {
  // ClickHouse was backed up.
  Ok = "ok",
  // ClickHouse was asked for and its backup failed.
  Failed = "failed",
  // ClickHouse was not backed up this run: not asked for, or PostgreSQL failed first.
  Skipped = "skipped",
}

/*
 * Why a run made no dump although it ran (#12897): the backup folder had no
 * room for it. backup.sh refuses a dump that would fill the disk the
 * database lives on, and the checklist says the backup failed for lack of
 * disk space rather than "did not finish".
 */
export enum BackupScriptRefusal {
  NoRoom = "no-room",
}

/*
 * How the copy of a run's dump off the server went (#12899): with
 * BACKUP_OFFSITE_DESTINATION set, backup.sh copies each good dump to S3,
 * SFTP or a mounted folder. A backup on the disk of the database it is a
 * backup of does not survive the loss of that disk, so the checklist tells
 * a backup copied off the server from one on it only. A copy that failed is
 * said apart from the backup, which succeeded.
 */
export enum BackupScriptOffsiteOutcome {
  // The dump was copied, and the copy is its size.
  Ok = "ok",
  // A destination is set, and the copy failed.
  Failed = "failed",
  // Nothing was copied: no destination is set, or there was no dump to copy.
  Skipped = "skipped",
}

// One run of `npm run backup`, as the server keeps it.
export interface BackupScriptRun {
  // When the server was told, as an ISO date: the run had just finished.
  at: string;
  // Whether pg_dump finished and wrote a dump that is not empty.
  succeeded: boolean;
  // The size of the dump it wrote, when it said; never for a failed run.
  sizeInBytes: number | null;
  /*
   * How its ClickHouse part went. Left out by a script from before it said
   * so, which reads as a run that backed up PostgreSQL alone.
   */
  clickhouse?: BackupScriptClickhouseOutcome | undefined;
  // Why a failed run made no dump, when it was refused (#12897); never for one that succeeded.
  refused?: BackupScriptRefusal | undefined;
  /*
   * How the copy off the server went (#12899). Left out by a script from
   * before it copied, which reads as a backup the checklist says nothing
   * more of.
   */
  offsite?: BackupScriptOffsiteOutcome | undefined;
  /*
   * The restore checks of `npm run backup -- --verify` and BACKUP_VERIFY
   * (#12907), carried from the runs before: left out until a run checked,
   * or said checks run weekly.
   */
  restoreChecks?: BackupRestoreChecks | undefined;
}

// What the script sends: how the run went. The server keeps the time itself.
export interface BackupScriptCheckIn {
  succeeded: boolean;
  sizeInBytes: number | null;
  clickhouse?: BackupScriptClickhouseOutcome | undefined;
  refused?: BackupScriptRefusal | undefined;
  offsite?: BackupScriptOffsiteOutcome | undefined;
  /*
   * How this run's restore check went (#12907): ok, failed, or unchecked
   * when it could not run; left out when the run checked nothing.
   */
  verified?: BackupRestoreCheckOutcome | undefined;
  // How long that check's restore took, in whole seconds.
  verifySeconds?: number | null | undefined;
  // Whether checks run weekly (BACKUP_VERIFY=weekly).
  verifyWeekly?: boolean | undefined;
}

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

// A size that is one: a whole number of bytes, from 0 up.
const readSize: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    return null;
  }

  return value;
};

/*
 * `clickhouse`, to spread into a record, when the value is ok, failed or
 * skipped; nothing otherwise, so a record that never said it has no key.
 */
const clickhouseOutcomeOf: (value: unknown) => {
  clickhouse?: BackupScriptClickhouseOutcome;
} = (
  value: unknown,
): {
  clickhouse?: BackupScriptClickhouseOutcome;
} => {
  return Object.values(BackupScriptClickhouseOutcome).includes(
    value as BackupScriptClickhouseOutcome,
  )
    ? { clickhouse: value as BackupScriptClickhouseOutcome }
    : {};
};

/*
 * `offsite`, to spread into a record, when the value is ok, failed or
 * skipped; nothing otherwise, so a record that never said it has no key.
 */
const offsiteOutcomeOf: (value: unknown) => {
  offsite?: BackupScriptOffsiteOutcome;
} = (
  value: unknown,
): {
  offsite?: BackupScriptOffsiteOutcome;
} => {
  return Object.values(BackupScriptOffsiteOutcome).includes(
    value as BackupScriptOffsiteOutcome,
  )
    ? { offsite: value as BackupScriptOffsiteOutcome }
    : {};
};

/*
 * `refused`, to spread into a record, when a run that failed says why it
 * was refused; nothing for any other value, or for a run that succeeded.
 */
const refusalOf: (
  succeeded: boolean,
  value: unknown,
) => {
  refused?: BackupScriptRefusal;
} = (
  succeeded: boolean,
  value: unknown,
): {
  refused?: BackupScriptRefusal;
} => {
  return !succeeded &&
    Object.values(BackupScriptRefusal).includes(value as BackupScriptRefusal)
    ? { refused: value as BackupScriptRefusal }
    : {};
};

/*
 * How a run's restore check went (#12907), to spread into a check-in:
 * `verified` when it is ok, failed or unchecked, and only for a run that
 * made its dump; how long the restore took when it is a whole number of
 * seconds, beside a check that ran; and `verifyWeekly` when it is true.
 */
const restoreCheckOf: (
  succeeded: boolean,
  body: Record<string, unknown>,
) => {
  verified?: BackupRestoreCheckOutcome;
  verifySeconds?: number;
  verifyWeekly?: boolean;
} = (
  succeeded: boolean,
  body: Record<string, unknown>,
): {
  verified?: BackupRestoreCheckOutcome;
  verifySeconds?: number;
  verifyWeekly?: boolean;
} => {
  const verified: unknown = body["verified"];
  const seconds: number | null = readBackupRestoreSeconds(
    body["verifySeconds"],
  );
  const hasCheck: boolean = succeeded && isBackupRestoreCheckOutcome(verified);

  return {
    ...(hasCheck ? { verified: verified as BackupRestoreCheckOutcome } : {}),
    ...(hasCheck &&
    verified !== BackupRestoreCheckOutcome.Unchecked &&
    seconds !== null
      ? { verifySeconds: seconds }
      : {}),
    ...(body["verifyWeekly"] === true ? { verifyWeekly: true } : {}),
  };
};

/*
 * What a request to the route carries, or null when it is not a check-in:
 * `succeeded` must be true or false; a size that is not a whole number of
 * bytes is left out, and so is any size of a run that failed; `clickhouse`
 * is kept when it is ok, failed or skipped, and left out otherwise, as an
 * older script leaves it out; `refused` is kept when a failed run says
 * no-room; `offsite` is kept as `clickhouse` is. Nothing else the body
 * holds is read.
 *
 * An older server reads `succeeded` and `sizeInBytes` alone, so it still
 * takes the newer script's check-in, as a run that backed up PostgreSQL.
 */
export const readBackupScriptCheckIn: (
  body: unknown,
) => BackupScriptCheckIn | null = (
  body: unknown,
): BackupScriptCheckIn | null => {
  if (!isObject(body) || typeof body["succeeded"] !== "boolean") {
    return null;
  }

  const succeeded: boolean = body["succeeded"];

  return {
    succeeded: succeeded,
    sizeInBytes: succeeded ? readSize(body["sizeInBytes"]) : null,
    ...clickhouseOutcomeOf(body["clickhouse"]),
    ...refusalOf(succeeded, body["refused"]),
    ...offsiteOutcomeOf(body["offsite"]),
    ...restoreCheckOf(succeeded, body),
  };
};

/*
 * The run the server kept (GlobalConfig.backupScriptLastRun), read whole, or
 * null when there is none or it is not one: a server that has never been
 * told, and one upgraded from before the script told it.
 */
export const readBackupScriptRun: (value: unknown) => BackupScriptRun | null = (
  value: unknown,
): BackupScriptRun | null => {
  if (!isObject(value) || typeof value["succeeded"] !== "boolean") {
    return null;
  }

  const at: unknown = value["at"];

  if (typeof at !== "string") {
    return null;
  }

  const date: Date = new Date(at);

  if (Number.isNaN(date.getTime())) {
    return null;
  }

  const succeeded: boolean = value["succeeded"];
  const restoreChecks: BackupRestoreChecks | null = readBackupRestoreChecks(
    value["restoreChecks"],
  );

  return {
    at: date.toISOString(),
    succeeded: succeeded,
    sizeInBytes: succeeded ? readSize(value["sizeInBytes"]) : null,
    ...clickhouseOutcomeOf(value["clickhouse"]),
    ...refusalOf(succeeded, value["refused"]),
    ...offsiteOutcomeOf(value["offsite"]),
    ...(restoreChecks ? { restoreChecks: restoreChecks } : {}),
  };
};

/*
 * The run to keep for a check-in the server was handed at `now`, with the
 * restore checks of the run before it carried on (#12907): `previous` is
 * that run, when the server could read it.
 */
export const toBackupScriptRun: (data: {
  checkIn: BackupScriptCheckIn;
  now: Date;
  previous?: BackupScriptRun | null | undefined;
}) => BackupScriptRun = (data: {
  checkIn: BackupScriptCheckIn;
  now: Date;
  previous?: BackupScriptRun | null | undefined;
}): BackupScriptRun => {
  const restoreChecks: BackupRestoreChecks | null = addBackupRestoreCheck({
    previous: data.previous?.restoreChecks || null,
    outcome: data.checkIn.succeeded ? data.checkIn.verified : undefined,
    restoreSeconds:
      data.checkIn.verifySeconds === undefined
        ? null
        : data.checkIn.verifySeconds,
    isScheduled: data.checkIn.verifyWeekly === true,
    now: data.now,
  });

  return {
    at: data.now.toISOString(),
    succeeded: data.checkIn.succeeded,
    sizeInBytes: data.checkIn.succeeded ? data.checkIn.sizeInBytes : null,
    ...clickhouseOutcomeOf(data.checkIn.clickhouse),
    ...refusalOf(data.checkIn.succeeded, data.checkIn.refused),
    ...offsiteOutcomeOf(data.checkIn.offsite),
    ...(restoreChecks ? { restoreChecks: restoreChecks } : {}),
  };
};

/*
 * Whether a run that backed up PostgreSQL failed its ClickHouse part: what
 * the setup checklist calls failing although pg_dump succeeded.
 */
export const isBackupScriptClickhouseFailed: (
  run: BackupScriptRun,
) => boolean = (run: BackupScriptRun): boolean => {
  return (
    run.succeeded && run.clickhouse === BackupScriptClickhouseOutcome.Failed
  );
};

/*
 * Whether a run that backed up PostgreSQL failed to copy it off the server
 * (#12899): the backup is there, on the server only, although a destination
 * is set.
 */
export const isBackupScriptOffsiteFailed: (run: BackupScriptRun) => boolean = (
  run: BackupScriptRun,
): boolean => {
  return run.succeeded && run.offsite === BackupScriptOffsiteOutcome.Failed;
};
