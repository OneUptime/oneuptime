import { describe, expect, test } from "@jest/globals";
import {
  BACKUP_LICENSE_REQUIRED_MESSAGE,
  BackupRunStatus,
} from "../../../Types/Backup/BackupRunTypes";
import {
  PRE_UPGRADE_BACKUP_COVERS_FOR_MS,
  PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS,
  PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS,
  PreUpgradeBackupRun,
  PreUpgradeBackupVerdict,
  describePreUpgradeBackupRefusal,
  isCoveringPreUpgradeBackup,
  isPreUpgradeBackupUnderWay,
  judgePreUpgradeBackup,
} from "../../../Types/Backup/PreUpgradeBackup";

/*
 * What the backup an upgrade takes before its migrations decides from its
 * run's row (#12908): which backup already covers the database, which run
 * is waited for, and when the wait ends - and how.
 */

const NOW: number = Date.parse("2026-12-06T02:00:00.000Z");
const MINUTE: number = 60 * 1000;
const NEWEST: string = "AddCustomDomainCertificateNotice1809330010000";

function run(data: Partial<PreUpgradeBackupRun>): PreUpgradeBackupRun {
  return {
    status: BackupRunStatus.Queued,
    error: null,
    createdAtMs: NOW,
    startedAtMs: null,
    heartbeatAtMs: null,
    finishedAtMs: null,
    lastMigration: null,
    ...data,
  };
}

function judge(
  candidate: PreUpgradeBackupRun,
  data: { waitedMs?: number; lastWorkerSignMs?: number | null } = {},
): PreUpgradeBackupVerdict {
  return judgePreUpgradeBackup({
    run: candidate,
    nowMs: NOW,
    waitedMs: data.waitedMs ?? 0,
    timeoutMs: 60 * MINUTE,
    lastWorkerSignMs: data.lastWorkerSignMs ?? null,
  });
}

describe("isCoveringPreUpgradeBackup", () => {
  const succeeded: PreUpgradeBackupRun = run({
    status: BackupRunStatus.Succeeded,
    finishedAtMs: NOW - 30 * MINUTE,
    lastMigration: NEWEST,
  });

  test("a backup that succeeded lately, of the database as it is, covers it", () => {
    expect(
      isCoveringPreUpgradeBackup({
        run: succeeded,
        newestMigration: NEWEST,
        nowMs: NOW,
      }),
    ).toBe(true);
  });

  test("not once a migration ran since it", () => {
    expect(
      isCoveringPreUpgradeBackup({
        run: succeeded,
        newestMigration: "AddFoo1809340000000",
        nowMs: NOW,
      }),
    ).toBe(false);
  });

  test("not once it is older than the hours an update takes", () => {
    expect(
      isCoveringPreUpgradeBackup({
        run: succeeded,
        newestMigration: NEWEST,
        nowMs: NOW + PRE_UPGRADE_BACKUP_COVERS_FOR_MS,
      }),
    ).toBe(false);
  });

  test("not one that failed, nor any when the migrations cannot be read", () => {
    expect(
      isCoveringPreUpgradeBackup({
        run: { ...succeeded, status: BackupRunStatus.Failed },
        newestMigration: NEWEST,
        nowMs: NOW,
      }),
    ).toBe(false);
    expect(
      isCoveringPreUpgradeBackup({
        run: { ...succeeded, lastMigration: null },
        newestMigration: null,
        nowMs: NOW,
      }),
    ).toBe(false);
  });
});

describe("isPreUpgradeBackupUnderWay", () => {
  test("a queued run, and a running one whose worker answers, are waited for", () => {
    expect(isPreUpgradeBackupUnderWay({ run: run({}), nowMs: NOW })).toBe(true);
    expect(
      isPreUpgradeBackupUnderWay({
        run: run({
          status: BackupRunStatus.Running,
          heartbeatAtMs: NOW - MINUTE,
        }),
        nowMs: NOW,
      }),
    ).toBe(true);
  });

  test("a running one whose worker stopped, and one that ended, are not", () => {
    expect(
      isPreUpgradeBackupUnderWay({
        run: run({
          status: BackupRunStatus.Running,
          heartbeatAtMs: NOW - PRE_UPGRADE_BACKUP_STOPPED_AFTER_MS - 1,
        }),
        nowMs: NOW,
      }),
    ).toBe(false);
    expect(
      isPreUpgradeBackupUnderWay({
        run: run({ status: BackupRunStatus.Failed }),
        nowMs: NOW,
      }),
    ).toBe(false);
  });
});

describe("judgePreUpgradeBackup", () => {
  test("a run that ended says how", () => {
    expect(judge(run({ status: BackupRunStatus.Succeeded }))).toBe(
      PreUpgradeBackupVerdict.Succeeded,
    );
    expect(
      judge(run({ status: BackupRunStatus.Failed, error: "Disk full." })),
    ).toBe(PreUpgradeBackupVerdict.Failed);
    expect(judge(run({ status: BackupRunStatus.Cancelled }))).toBe(
      PreUpgradeBackupVerdict.Cancelled,
    );
  });

  test("one the license refused lets the migrations through", () => {
    expect(
      judge(
        run({
          status: BackupRunStatus.Failed,
          error: BACKUP_LICENSE_REQUIRED_MESSAGE,
        }),
      ),
    ).toBe(PreUpgradeBackupVerdict.NotLicensed);
  });

  test("a queued run is waited for until nothing took it for three minutes", () => {
    expect(
      judge(
        run({ createdAtMs: NOW - PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS + 1 }),
      ),
    ).toBe(PreUpgradeBackupVerdict.Wait);
    expect(
      judge(run({ createdAtMs: NOW - PRE_UPGRADE_BACKUP_UNCLAIMED_AFTER_MS })),
    ).toBe(PreUpgradeBackupVerdict.NoWorker);
  });

  test("a worker seen at work on another run since keeps it waiting", () => {
    expect(
      judge(run({ createdAtMs: NOW - 20 * MINUTE }), {
        lastWorkerSignMs: NOW - MINUTE,
      }),
    ).toBe(PreUpgradeBackupVerdict.Wait);
    expect(
      judge(run({ createdAtMs: NOW - 20 * MINUTE }), {
        lastWorkerSignMs: NOW - 4 * MINUTE,
      }),
    ).toBe(PreUpgradeBackupVerdict.NoWorker);
  });

  test("a running one is waited for while its worker answers", () => {
    expect(
      judge(
        run({
          status: BackupRunStatus.Running,
          startedAtMs: NOW - 30 * MINUTE,
          heartbeatAtMs: NOW - 15 * 1000,
        }),
      ),
    ).toBe(PreUpgradeBackupVerdict.Wait);
    expect(
      judge(
        run({
          status: BackupRunStatus.Running,
          startedAtMs: NOW - 30 * MINUTE,
          heartbeatAtMs: NOW - 6 * MINUTE,
        }),
      ),
    ).toBe(PreUpgradeBackupVerdict.Stopped);
  });

  test("the wait is bounded, but a run that ended meanwhile still counts", () => {
    expect(
      judge(run({ status: BackupRunStatus.Running, heartbeatAtMs: NOW }), {
        waitedMs: 60 * MINUTE,
      }),
    ).toBe(PreUpgradeBackupVerdict.TimedOut);
    expect(
      judge(run({ status: BackupRunStatus.Succeeded }), {
        waitedMs: 60 * MINUTE,
      }),
    ).toBe(PreUpgradeBackupVerdict.Succeeded);
  });

  test("a status a newer release writes is waited for", () => {
    expect(judge(run({ status: "verifying" }))).toBe(
      PreUpgradeBackupVerdict.Wait,
    );
  });
});

describe("describePreUpgradeBackupRefusal", () => {
  test("names the backup's own error, where to see it, and the way past it", () => {
    expect(
      describePreUpgradeBackupRefusal({
        verdict: PreUpgradeBackupVerdict.Failed,
        error: "Could not reach the destination: getaddrinfo ENOTFOUND minio.",
        timeoutMinutes: 60,
      }),
    ).toBe(
      "No migration ran: the backup an upgrade takes before its migrations did not succeed, as it failed: Could not reach the destination: getaddrinfo ENOTFOUND minio. The Admin Dashboard's Settings > Backups shows the run. Fix what stopped it and upgrade again, or set SKIP_PRE_UPGRADE_BACKUP=true for this one upgrade to migrate without that backup.",
    );
  });

  test("and a wait that ran out, with its setting", () => {
    expect(
      describePreUpgradeBackupRefusal({
        verdict: PreUpgradeBackupVerdict.TimedOut,
        error: null,
        timeoutMinutes: 90,
      }),
    ).toContain(
      "as it did not finish within 90\u00A0minutes (DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES).",
    );
  });
});
