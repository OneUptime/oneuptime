import { describe, expect, test } from "@jest/globals";
import {
  addBackupRestoreCheck,
  BACKUP_DRILL_COULD_NOT_RUN_KEY,
  BACKUP_DRILL_RESTORE_SECONDS_KEY,
  BACKUP_RESTORE_PROVEN_FOR_DAYS,
  BackupRestoreCheckOutcome,
  BackupRestoreChecks,
  isBackupRestoreCheckOutcome,
  isBackupRestoreUnproven,
  readBackupDrillCouldNotRun,
  readBackupDrillRestoreSeconds,
  readBackupRestoreChecks,
  readBackupRestoreSeconds,
} from "../../../Types/Backup/BackupRestoreChecks";

/*
 * WHETHER THE BACKUPS RESTORE (#12907): what the server keeps of the
 * restore drills and of `npm run backup -- --verify`, and when the backups
 * read as unproven - checks on a schedule that have run for 30 days, and
 * none passed in the last 30.
 */

const NOW: Date = new Date("2026-12-04T02:00:00.000Z");
const DAY: number = 24 * 60 * 60 * 1000;

function daysBeforeNow(days: number): string {
  return new Date(NOW.getTime() - days * DAY).toISOString();
}

function checks(
  overrides: Partial<BackupRestoreChecks> = {},
): BackupRestoreChecks {
  return {
    isScheduled: true,
    firstAt: daysBeforeNow(60),
    passed: { at: daysBeforeNow(3), restoreSeconds: 95 },
    notPassed: null,
    ...overrides,
  };
}

describe("how long a restore took", () => {
  test("whole seconds from 0 up; anything else is not said", () => {
    expect(readBackupRestoreSeconds(0)).toBe(0);
    expect(readBackupRestoreSeconds(95)).toBe(95);

    for (const value of [-1, 1.5, "95", null, undefined, Number.NaN, {}]) {
      expect(readBackupRestoreSeconds(value)).toBeNull();
    }
  });

  test("a drill keeps it in its run's runnerState", () => {
    expect(BACKUP_DRILL_RESTORE_SECONDS_KEY).toBe("restoreSeconds");
    expect(
      readBackupDrillRestoreSeconds({
        postgresDatabase: "oneuptimedb_drill_1",
        restoreSeconds: 412,
      }),
    ).toBe(412);
    expect(readBackupDrillRestoreSeconds({})).toBeNull();
    expect(readBackupDrillRestoreSeconds(null)).toBeNull();
    expect(readBackupDrillRestoreSeconds([412])).toBeNull();
  });
});

describe("a restore drill that could not run", () => {
  test("is said in its run's runnerState, and only true says it", () => {
    expect(BACKUP_DRILL_COULD_NOT_RUN_KEY).toBe("couldNotRun");
    expect(readBackupDrillCouldNotRun({ couldNotRun: true })).toBe(true);

    for (const value of [
      { couldNotRun: false },
      { couldNotRun: "true" },
      {},
      null,
      undefined,
      [true],
    ]) {
      expect(readBackupDrillCouldNotRun(value)).toBe(false);
    }
  });
});

describe("the outcomes", () => {
  test("ok, failed and unchecked, as the script says them", () => {
    expect(Object.values(BackupRestoreCheckOutcome).sort()).toEqual(
      ["failed", "ok", "unchecked"].sort(),
    );

    for (const outcome of Object.values(BackupRestoreCheckOutcome)) {
      expect(isBackupRestoreCheckOutcome(outcome)).toBe(true);
    }

    for (const value of ["passed", "", null, true, 1]) {
      expect(isBackupRestoreCheckOutcome(value)).toBe(false);
    }
  });
});

describe("what is kept, read back", () => {
  test("whole, as it was written", () => {
    const kept: BackupRestoreChecks = checks({
      notPassed: { at: daysBeforeNow(1), couldNotRun: true },
    });

    expect(readBackupRestoreChecks(JSON.parse(JSON.stringify(kept)))).toEqual(
      kept,
    );
  });

  test("not the checks at all: none", () => {
    for (const value of [null, undefined, "checks", [], {}, { passed: {} }]) {
      expect(readBackupRestoreChecks(value)).toBeNull();
    }
  });

  test("a part that does not read is left out", () => {
    expect(
      readBackupRestoreChecks({
        isScheduled: false,
        firstAt: "not a time",
        passed: { at: daysBeforeNow(3), restoreSeconds: "95" },
        notPassed: { at: "yesterday", couldNotRun: true },
      }),
    ).toEqual({
      isScheduled: false,
      firstAt: null,
      passed: { at: daysBeforeNow(3), restoreSeconds: null },
      notPassed: null,
    });
  });
});

describe("one more check", () => {
  test("nothing checked, nothing before and nothing scheduled: nothing to keep", () => {
    expect(
      addBackupRestoreCheck({
        previous: null,
        outcome: undefined,
        restoreSeconds: null,
        isScheduled: false,
        now: NOW,
      }),
    ).toBeNull();
  });

  test("scheduled, before the first check: kept as scheduled, with nothing proved yet", () => {
    expect(
      addBackupRestoreCheck({
        previous: null,
        outcome: undefined,
        restoreSeconds: null,
        isScheduled: true,
        now: NOW,
      }),
    ).toEqual({
      isScheduled: true,
      firstAt: null,
      passed: null,
      notPassed: null,
    });
  });

  test("the first check sets when checks started; later ones keep it", () => {
    const first: BackupRestoreChecks | null = addBackupRestoreCheck({
      previous: null,
      outcome: BackupRestoreCheckOutcome.Failed,
      restoreSeconds: 3,
      isScheduled: true,
      now: NOW,
    });

    expect(first).toEqual({
      isScheduled: true,
      firstAt: NOW.toISOString(),
      passed: null,
      notPassed: { at: NOW.toISOString(), couldNotRun: false },
    });

    const later: Date = new Date(NOW.getTime() + 7 * DAY);

    expect(
      addBackupRestoreCheck({
        previous: first,
        outcome: BackupRestoreCheckOutcome.Passed,
        restoreSeconds: 80,
        isScheduled: true,
        now: later,
      }),
    ).toEqual({
      isScheduled: true,
      firstAt: NOW.toISOString(),
      passed: { at: later.toISOString(), restoreSeconds: 80 },
      notPassed: null,
    });
  });
});

describe("unproven", () => {
  test(`checks on a schedule, none passed in ${BACKUP_RESTORE_PROVEN_FOR_DAYS} days`, () => {
    expect(BACKUP_RESTORE_PROVEN_FOR_DAYS).toBe(30);
    expect(
      isBackupRestoreUnproven({
        checks: checks({
          passed: { at: daysBeforeNow(31), restoreSeconds: 1 },
        }),
        now: NOW,
      }),
    ).toBe(true);
    expect(
      isBackupRestoreUnproven({
        checks: checks({
          passed: null,
          notPassed: { at: daysBeforeNow(2), couldNotRun: false },
        }),
        now: NOW,
      }),
    ).toBe(true);
  });

  test("a check that could not run for 30 days proves nothing either", () => {
    expect(
      isBackupRestoreUnproven({
        checks: checks({
          passed: { at: daysBeforeNow(40), restoreSeconds: 1 },
          notPassed: { at: daysBeforeNow(1), couldNotRun: true },
        }),
        now: NOW,
      }),
    ).toBe(true);
  });

  test("a pass in the last 30 days proves them", () => {
    expect(
      isBackupRestoreUnproven({
        checks: checks({
          passed: { at: daysBeforeNow(29), restoreSeconds: 1 },
        }),
        now: NOW,
      }),
    ).toBe(false);
  });

  test("never while checks are not scheduled: a one-off --verify proves what it proves", () => {
    expect(
      isBackupRestoreUnproven({
        checks: checks({ isScheduled: false, passed: null }),
        now: NOW,
      }),
    ).toBe(false);
  });

  test("never before the first check, nor in its first 30 days: a schedule just turned on has proved nothing yet", () => {
    expect(
      isBackupRestoreUnproven({
        checks: checks({ firstAt: null, passed: null }),
        now: NOW,
      }),
    ).toBe(false);
    expect(
      isBackupRestoreUnproven({
        checks: checks({
          firstAt: daysBeforeNow(20),
          passed: null,
          notPassed: { at: daysBeforeNow(6), couldNotRun: false },
        }),
        now: NOW,
      }),
    ).toBe(false);
  });
});
