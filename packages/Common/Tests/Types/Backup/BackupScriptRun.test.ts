import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { BackupRestoreCheckOutcome } from "../../../Types/Backup/BackupRestoreChecks";
import {
  BACKUP_SCRIPT_RUN_PATH,
  BACKUP_SCRIPT_RUN_URL_PATH,
  BackupScriptClickhouseOutcome,
  BackupScriptOffsiteOutcome,
  BackupScriptRefusal,
  BackupScriptRun,
  isBackupScriptClickhouseFailed,
  isBackupScriptOffsiteFailed,
  readBackupScriptCheckIn,
  readBackupScriptRun,
  toBackupScriptRun,
} from "../../../Types/Backup/BackupScriptRun";

/*
 * WHAT `npm run backup` TELLS THE SERVER, AND WHAT THE SERVER KEEPS (#7026).
 *
 * The script says whether pg_dump finished and the size of its dump; the
 * server keeps that with the time it was told, and nothing else the body
 * holds. What is kept is read back whole, or not at all.
 */

const NOW: Date = new Date("2026-11-17T02:00:00.000Z");

describe("what the script says", () => {
  test("whether the backup succeeded, and the dump's size", () => {
    expect(
      readBackupScriptCheckIn({ succeeded: true, sizeInBytes: 4096 }),
    ).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
    });
    expect(readBackupScriptCheckIn({ succeeded: false })).toEqual({
      succeeded: false,
      sizeInBytes: null,
    });
  });

  test("a body that does not say whether it succeeded is no check-in", () => {
    for (const body of [
      null,
      undefined,
      "succeeded",
      [],
      {},
      { succeeded: "true" },
      { succeeded: 1 },
      { sizeInBytes: 10 },
    ]) {
      expect(readBackupScriptCheckIn(body)).toBeNull();
    }
  });

  test("a size that is not a whole number of bytes is left out, and a failed run has none", () => {
    for (const size of [-1, 1.5, "10", Number.NaN, Infinity, 2 ** 60]) {
      expect(
        readBackupScriptCheckIn({ succeeded: true, sizeInBytes: size }),
      ).toEqual({ succeeded: true, sizeInBytes: null });
    }

    expect(
      readBackupScriptCheckIn({ succeeded: false, sizeInBytes: 4096 }),
    ).toEqual({ succeeded: false, sizeInBytes: null });
  });

  test("nothing else the body holds is read: no path, host, time or credential", () => {
    const checkIn: unknown = readBackupScriptCheckIn({
      succeeded: true,
      sizeInBytes: 1,
      at: "1999-01-01T00:00:00.000Z",
      file: "/home/ada/oneuptime/Backups/db-17.backup",
      password: "secret",
    });

    expect(Object.keys(checkIn as Record<string, unknown>).sort()).toEqual(
      ["sizeInBytes", "succeeded"].sort(),
    );
  });
});

describe("what the server keeps", () => {
  test("the time it was told, not a time the script sent", () => {
    const run: BackupScriptRun = toBackupScriptRun({
      checkIn: { succeeded: true, sizeInBytes: 10 },
      now: NOW,
    });

    expect(run).toEqual({
      at: NOW.toISOString(),
      succeeded: true,
      sizeInBytes: 10,
    });
  });

  test("is read back whole", () => {
    const run: BackupScriptRun = toBackupScriptRun({
      checkIn: { succeeded: false, sizeInBytes: null },
      now: NOW,
    });

    expect(readBackupScriptRun(JSON.parse(JSON.stringify(run)))).toEqual(run);
  });

  test("anything that is not a run reads as none: a server never told, or a damaged value", () => {
    for (const value of [
      null,
      undefined,
      {},
      "x",
      { succeeded: true },
      { succeeded: true, at: "yesterday" },
      { succeeded: "yes", at: NOW.toISOString() },
      { at: NOW.toISOString() },
    ]) {
      expect(readBackupScriptRun(value)).toBeNull();
    }

    expect(
      readBackupScriptRun({
        succeeded: false,
        at: NOW.toISOString(),
        sizeInBytes: 99,
      }),
    ).toEqual({ succeeded: false, at: NOW.toISOString(), sizeInBytes: null });
  });
});

/*
 * #12910: `succeeded` is pg_dump's alone, and a run that was asked to back
 * up ClickHouse says how that went beside it: ok, failed or skipped. A
 * script from before it said so leaves it out, and its runs read as before.
 */
describe("how the ClickHouse part went", () => {
  test("ok, failed and skipped are kept beside pg_dump's outcome", () => {
    for (const clickhouse of Object.values(BackupScriptClickhouseOutcome)) {
      expect(
        readBackupScriptCheckIn({
          succeeded: true,
          sizeInBytes: 4096,
          clickhouse: clickhouse,
        }),
      ).toEqual({ succeeded: true, sizeInBytes: 4096, clickhouse: clickhouse });
    }

    expect(Object.values(BackupScriptClickhouseOutcome).sort()).toEqual(
      ["failed", "ok", "skipped"].sort(),
    );
  });

  test("anything else is left out, as an older script leaves it out", () => {
    for (const clickhouse of [undefined, null, "", "FAILED", true, 1, {}]) {
      const checkIn: unknown = readBackupScriptCheckIn({
        succeeded: true,
        sizeInBytes: 1,
        clickhouse: clickhouse,
      });

      expect(Object.keys(checkIn as Record<string, unknown>).sort()).toEqual(
        ["sizeInBytes", "succeeded"].sort(),
      );
    }
  });

  test("the server keeps it, and reads it back whole", () => {
    const run: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        clickhouse: BackupScriptClickhouseOutcome.Failed,
      },
      now: NOW,
    });

    expect(run).toEqual({
      at: NOW.toISOString(),
      succeeded: true,
      sizeInBytes: 10,
      clickhouse: "failed",
    });
    expect(readBackupScriptRun(JSON.parse(JSON.stringify(run)))).toEqual(run);
    // A damaged value reads as a run that never said, not as a failure.
    expect(readBackupScriptRun({ ...run, clickhouse: "broken" })).toEqual({
      at: NOW.toISOString(),
      succeeded: true,
      sizeInBytes: 10,
    });
  });

  test("a run kept before it said how ClickHouse went reads as before", () => {
    const run: BackupScriptRun | null = readBackupScriptRun({
      at: NOW.toISOString(),
      succeeded: true,
      sizeInBytes: 10,
    });

    expect(run).toEqual({
      at: NOW.toISOString(),
      succeeded: true,
      sizeInBytes: 10,
    });
    expect(isBackupScriptClickhouseFailed(run as BackupScriptRun)).toBe(false);
  });

  test("failed ClickHouse counts only when PostgreSQL was backed up: a failed pg_dump is the failure", () => {
    const at: string = NOW.toISOString();

    expect(
      isBackupScriptClickhouseFailed({
        at: at,
        succeeded: true,
        sizeInBytes: 10,
        clickhouse: BackupScriptClickhouseOutcome.Failed,
      }),
    ).toBe(true);

    for (const clickhouse of [
      BackupScriptClickhouseOutcome.Ok,
      BackupScriptClickhouseOutcome.Skipped,
      undefined,
    ]) {
      expect(
        isBackupScriptClickhouseFailed({
          at: at,
          succeeded: true,
          sizeInBytes: 10,
          clickhouse: clickhouse,
        }),
      ).toBe(false);
    }

    expect(
      isBackupScriptClickhouseFailed({
        at: at,
        succeeded: false,
        sizeInBytes: null,
        clickhouse: BackupScriptClickhouseOutcome.Failed,
      }),
    ).toBe(false);
  });

  test("the script sends the same three words", () => {
    const tool: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../..",
        "Scripts/Install/BackupScriptRun.js",
      ),
      "utf8",
    );

    expect(tool).toContain(
      `const CLICKHOUSE_OUTCOMES = ${JSON.stringify(
        Object.values(BackupScriptClickhouseOutcome),
      ).replace(/,/g, ", ")};`,
    );
  });
});

/*
 * #12897: a run backup.sh refused, because the backup folder had no room
 * for its dump, says so beside its failure, so the checklist can say the
 * backup failed for lack of disk space.
 */
describe("why a run was refused", () => {
  test("no-room is kept beside a failed run, and read back whole", () => {
    expect(
      readBackupScriptCheckIn({
        succeeded: false,
        sizeInBytes: null,
        refused: "no-room",
      }),
    ).toEqual({ succeeded: false, sizeInBytes: null, refused: "no-room" });

    const run: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: false,
        sizeInBytes: null,
        refused: BackupScriptRefusal.NoRoom,
      },
      now: NOW,
    });

    expect(run).toEqual({
      at: NOW.toISOString(),
      succeeded: false,
      sizeInBytes: null,
      refused: "no-room",
    });
    expect(readBackupScriptRun(JSON.parse(JSON.stringify(run)))).toEqual(run);
  });

  test("a run that made its dump was not refused, and anything but no-room is left out", () => {
    expect(
      readBackupScriptCheckIn({
        succeeded: true,
        sizeInBytes: 10,
        refused: "no-room",
      }),
    ).toEqual({ succeeded: true, sizeInBytes: 10 });

    for (const refused of [undefined, null, "", "NO-ROOM", "disk", true, {}]) {
      expect(
        readBackupScriptCheckIn({
          succeeded: false,
          sizeInBytes: null,
          refused: refused,
        }),
      ).toEqual({ succeeded: false, sizeInBytes: null });
      expect(
        readBackupScriptRun({
          at: NOW.toISOString(),
          succeeded: false,
          sizeInBytes: null,
          refused: refused,
        }),
      ).toEqual({ at: NOW.toISOString(), succeeded: false, sizeInBytes: null });
    }
  });

  test("the script sends the same words", () => {
    const tool: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../..",
        "Scripts/Install/BackupScriptRun.js",
      ),
      "utf8",
    );

    expect(tool).toContain(
      `const REFUSALS = ${JSON.stringify(Object.values(BackupScriptRefusal))};`,
    );
  });
});

/*
 * #12899: with BACKUP_OFFSITE_DESTINATION set, backup.sh copies each good
 * dump off the server, and says how that went beside the backup's own
 * outcome: a copy that failed is no failed backup.
 */
describe("how the copy off the server went", () => {
  test("ok, failed and skipped are kept beside pg_dump's outcome, and read back whole", () => {
    for (const offsite of Object.values(BackupScriptOffsiteOutcome)) {
      expect(
        readBackupScriptCheckIn({
          succeeded: true,
          sizeInBytes: 4096,
          offsite: offsite,
        }),
      ).toEqual({ succeeded: true, sizeInBytes: 4096, offsite: offsite });
    }

    expect(Object.values(BackupScriptOffsiteOutcome).sort()).toEqual(
      ["failed", "ok", "skipped"].sort(),
    );

    const run: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        offsite: BackupScriptOffsiteOutcome.Failed,
      },
      now: NOW,
    });

    expect(run).toEqual({
      at: NOW.toISOString(),
      succeeded: true,
      sizeInBytes: 10,
      offsite: "failed",
    });
    expect(readBackupScriptRun(JSON.parse(JSON.stringify(run)))).toEqual(run);
  });

  test("anything else is left out, as an older script leaves it out", () => {
    for (const offsite of [undefined, null, "", "true", true, false, 1, {}]) {
      expect(
        readBackupScriptCheckIn({
          succeeded: true,
          sizeInBytes: 1,
          offsite: offsite,
        }),
      ).toEqual({ succeeded: true, sizeInBytes: 1 });
      expect(
        readBackupScriptRun({
          at: NOW.toISOString(),
          succeeded: true,
          sizeInBytes: 1,
          offsite: offsite,
        }),
      ).toEqual({ at: NOW.toISOString(), succeeded: true, sizeInBytes: 1 });
    }
  });

  test("a failed copy counts only when PostgreSQL was backed up", () => {
    const at: string = NOW.toISOString();

    expect(
      isBackupScriptOffsiteFailed({
        at: at,
        succeeded: true,
        sizeInBytes: 10,
        offsite: BackupScriptOffsiteOutcome.Failed,
      }),
    ).toBe(true);

    for (const offsite of [
      BackupScriptOffsiteOutcome.Ok,
      BackupScriptOffsiteOutcome.Skipped,
      undefined,
    ]) {
      expect(
        isBackupScriptOffsiteFailed({
          at: at,
          succeeded: true,
          sizeInBytes: 10,
          offsite: offsite,
        }),
      ).toBe(false);
    }

    expect(
      isBackupScriptOffsiteFailed({
        at: at,
        succeeded: false,
        sizeInBytes: null,
        offsite: BackupScriptOffsiteOutcome.Failed,
      }),
    ).toBe(false);
  });

  test("the script sends the same three words", () => {
    const tool: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../..",
        "Scripts/Install/BackupScriptRun.js",
      ),
      "utf8",
    );

    expect(tool).toContain(
      `const OFFSITE_OUTCOMES = ${JSON.stringify(
        Object.values(BackupScriptOffsiteOutcome),
      ).replace(/,/g, ", ")};`,
    );
  });
});

/*
 * #12907: `npm run backup -- --verify`, or BACKUP_VERIFY=weekly, restores
 * the dump it made into a scratch database and says how that went. The
 * server carries the checks from run to run, as most runs check nothing.
 */
describe("whether the backup restores", () => {
  test("ok, failed and unchecked are kept beside a run that made its dump, with how long the restore took", () => {
    expect(
      readBackupScriptCheckIn({
        succeeded: true,
        sizeInBytes: 4096,
        verified: "ok",
        verifySeconds: 95,
        verifyWeekly: true,
      }),
    ).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      verified: BackupRestoreCheckOutcome.Passed,
      verifySeconds: 95,
      verifyWeekly: true,
    });
    expect(
      readBackupScriptCheckIn({
        succeeded: true,
        sizeInBytes: 4096,
        verified: "failed",
        verifySeconds: 3,
      }),
    ).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      verified: BackupRestoreCheckOutcome.Failed,
      verifySeconds: 3,
    });
    // A check that could not run took no time to speak of.
    expect(
      readBackupScriptCheckIn({
        succeeded: true,
        sizeInBytes: 4096,
        verified: "unchecked",
        verifySeconds: 3,
      }),
    ).toEqual({
      succeeded: true,
      sizeInBytes: 4096,
      verified: BackupRestoreCheckOutcome.Unchecked,
    });

    expect(Object.values(BackupRestoreCheckOutcome).sort()).toEqual(
      ["failed", "ok", "unchecked"].sort(),
    );
  });

  test("anything else is left out, as an older script leaves it out; a run that made no dump checked nothing", () => {
    for (const verified of [undefined, null, "", "passed", true, 1, {}]) {
      expect(
        readBackupScriptCheckIn({
          succeeded: true,
          sizeInBytes: 1,
          verified: verified,
          verifySeconds: 5,
        }),
      ).toEqual({ succeeded: true, sizeInBytes: 1 });
    }

    for (const seconds of [-1, 1.5, "60", null, Number.NaN]) {
      expect(
        readBackupScriptCheckIn({
          succeeded: true,
          sizeInBytes: 1,
          verified: "ok",
          verifySeconds: seconds,
        }),
      ).toEqual({
        succeeded: true,
        sizeInBytes: 1,
        verified: BackupRestoreCheckOutcome.Passed,
      });
    }

    expect(
      readBackupScriptCheckIn({
        succeeded: false,
        verified: "ok",
        verifySeconds: 5,
        verifyWeekly: "true",
      }),
    ).toEqual({ succeeded: false, sizeInBytes: null });
  });

  test("a pass is kept with when and how long; the runs after it that check nothing carry it on", () => {
    const passed: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        verified: BackupRestoreCheckOutcome.Passed,
        verifySeconds: 95,
        verifyWeekly: true,
      },
      now: NOW,
    });

    expect(passed.restoreChecks).toEqual({
      isScheduled: true,
      firstAt: NOW.toISOString(),
      passed: { at: NOW.toISOString(), restoreSeconds: 95 },
      notPassed: null,
    });
    expect(readBackupScriptRun(JSON.parse(JSON.stringify(passed)))).toEqual(
      passed,
    );

    const nextDay: Date = new Date("2026-11-18T02:00:00.000Z");
    const next: BackupScriptRun = toBackupScriptRun({
      checkIn: { succeeded: true, sizeInBytes: 11, verifyWeekly: true },
      now: nextDay,
      previous: passed,
    });

    expect(next.at).toBe(nextDay.toISOString());
    expect(next.restoreChecks).toEqual(passed.restoreChecks);
  });

  test("a failure, or a check that could not run, is kept beside the last pass; the next pass clears it", () => {
    const passed: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        verified: BackupRestoreCheckOutcome.Passed,
        verifySeconds: 95,
        verifyWeekly: true,
      },
      now: NOW,
    });
    const weekOn: Date = new Date("2026-11-24T02:00:00.000Z");
    const failed: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        verified: BackupRestoreCheckOutcome.Failed,
        verifySeconds: 4,
        verifyWeekly: true,
      },
      now: weekOn,
      previous: passed,
    });

    expect(failed.restoreChecks).toEqual({
      isScheduled: true,
      firstAt: NOW.toISOString(),
      passed: { at: NOW.toISOString(), restoreSeconds: 95 },
      notPassed: { at: weekOn.toISOString(), couldNotRun: false },
    });

    const unchecked: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        verified: BackupRestoreCheckOutcome.Unchecked,
        verifyWeekly: true,
      },
      now: weekOn,
      previous: passed,
    });

    expect(unchecked.restoreChecks?.notPassed).toEqual({
      at: weekOn.toISOString(),
      couldNotRun: true,
    });

    const twoWeeksOn: Date = new Date("2026-12-01T02:00:00.000Z");
    const passedAgain: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        verified: BackupRestoreCheckOutcome.Passed,
        verifySeconds: 101,
        verifyWeekly: true,
      },
      now: twoWeeksOn,
      previous: failed,
    });

    expect(passedAgain.restoreChecks).toEqual({
      isScheduled: true,
      firstAt: NOW.toISOString(),
      passed: { at: twoWeeksOn.toISOString(), restoreSeconds: 101 },
      notPassed: null,
    });
  });

  test("a run that made no dump checks nothing, and keeps the checks before it", () => {
    const passed: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: true,
        sizeInBytes: 10,
        verified: BackupRestoreCheckOutcome.Passed,
        verifySeconds: 95,
      },
      now: NOW,
    });
    const failedRun: BackupScriptRun = toBackupScriptRun({
      checkIn: {
        succeeded: false,
        sizeInBytes: null,
        verified: BackupRestoreCheckOutcome.Failed,
      },
      now: new Date("2026-11-18T02:00:00.000Z"),
      previous: passed,
    });

    expect(failedRun.restoreChecks).toEqual({
      isScheduled: false,
      firstAt: NOW.toISOString(),
      passed: { at: NOW.toISOString(), restoreSeconds: 95 },
      notPassed: null,
    });
  });

  test("never checked and not scheduled: nothing is kept, as before", () => {
    expect(
      toBackupScriptRun({
        checkIn: { succeeded: true, sizeInBytes: 10 },
        now: NOW,
        previous: { at: NOW.toISOString(), succeeded: true, sizeInBytes: 9 },
      }),
    ).toEqual({ at: NOW.toISOString(), succeeded: true, sizeInBytes: 10 });
  });

  test("checks kept in a damaged form read as none, and the run around them still reads", () => {
    expect(
      readBackupScriptRun({
        at: NOW.toISOString(),
        succeeded: true,
        sizeInBytes: 1,
        restoreChecks: { passed: { at: NOW.toISOString() } },
      }),
    ).toEqual({ at: NOW.toISOString(), succeeded: true, sizeInBytes: 1 });
  });

  test("the script sends the same three words", () => {
    const tool: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../..",
        "Scripts/Install/BackupScriptRun.js",
      ),
      "utf8",
    );

    expect(tool).toContain(
      `const VERIFY_OUTCOMES = ${JSON.stringify(
        Object.values(BackupRestoreCheckOutcome),
      ).replace(/,/g, ", ")};`,
    );
  });
});

describe("where the script tells it", () => {
  test("under the app's OneUptime Health router, beside the doctor's POST", () => {
    expect(BACKUP_SCRIPT_RUN_PATH).toBe("/backup-run");
    expect(BACKUP_SCRIPT_RUN_URL_PATH).toBe("/api/admin/health/backup-run");

    const repository: string = path.join(__dirname, "../../../../..");
    const route: string = fs.readFileSync(
      path.join(repository, "packages/App/API/AdminHealth.ts"),
      "utf8",
    );
    const tool: string = fs.readFileSync(
      path.join(repository, "Scripts/Install/BackupScriptRun.js"),
      "utf8",
    );

    expect(route).toContain(`"${BACKUP_SCRIPT_RUN_PATH}",`);
    expect(tool).toContain(
      `const BACKUP_SCRIPT_RUN_PATH = "${BACKUP_SCRIPT_RUN_URL_PATH}";`,
    );
  });
});
