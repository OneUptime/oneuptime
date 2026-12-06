import { describe, expect, test } from "@jest/globals";
import { BackupRestoreChecks } from "../../../Types/Backup/BackupRestoreChecks";
import { BackupFrequency } from "../../../Types/Backup/BackupSchedule";
import { BackupScriptRun } from "../../../Types/Backup/BackupScriptRun";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  ServerSetupBackupMadeBy,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupChecklistAnswer,
  ServerSetupFacts,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  getServerSetupRestoreCheckLines,
  readServerSetupRestoreChecks,
  SERVER_SETUP_RESTORE_CHECK_WORDS,
  ServerSetupRestoreChecks,
  toServerSetupRestoreChecks,
} from "../../../Types/ServerSetup/ServerSetupRestoreChecks";

/*
 * The setup checklist's Backups item, with what restoring the backups
 * proved (#12907): when the Enterprise Edition's restore drill, or `npm
 * run backup -- --verify`, last passed and how long the restore took, and
 * a check since that did not pass. With checks on a schedule and none
 * passed in 30 days, the item is out of date and OneUptime Health warns.
 */

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");
const DAY: number = 24 * 60 * 60 * 1000;

function daysBeforeNow(days: number): string {
  return new Date(NOW.getTime() - days * DAY).toISOString();
}

function channel(name: ServerSendingChannel): ServerChannelStatus {
  return {
    channel: name,
    state: ServerSendingState.NotSetUp,
    hasWorked: false,
    lastWorkedAt: null,
    failingSince: null,
    lastFailure: null,
    setUpProblem: null,
  };
}

function drills(
  overrides: Partial<BackupRestoreChecks> = {},
): BackupRestoreChecks {
  return {
    isScheduled: true,
    firstAt: daysBeforeNow(90),
    passed: { at: daysBeforeNow(2), restoreSeconds: 412 },
    notPassed: null,
    ...overrides,
  };
}

function serverFacts(
  overrides: Partial<ServerSetupFacts> = {},
): ServerSetupFacts {
  return {
    isHttpsSetUp: true,
    areSignupsClosed: true,
    email: channel(ServerSendingChannel.Email),
    sms: channel(ServerSendingChannel.SMS),
    call: channel(ServerSendingChannel.Call),
    emailSentThrough: null,
    smsSentThrough: null,
    callSentThrough: null,
    globalProbes: { total: 1, reporting: 1 },
    updateChecks: { isDisabled: false, lastCheckedAt: null, lastFailure: null },
    // A scheduled backup 8 hours ago, on time.
    lastBackup: {
      succeeded: true,
      finishedAt: new Date(NOW.getTime() - 8 * 60 * 60 * 1000).toISOString(),
      error: null,
    },
    backupSchedule: {
      isEnabled: true,
      frequency: BackupFrequency.Daily,
      nextBackupAt: "2026-12-05T02:00:00.000Z",
      isLicensed: true,
    },
    restoreDrills: drills(),
    hasScheduledBackups: true,
    isBrowserPushSetUp: false,
    hasAiProvider: false,
    hasSingleSignOn: false,
    choices: { choices: {}, hiddenBy: {} },
    ...overrides,
  };
}

// A run of `npm run backup` an hour ago, with these restore checks.
function scriptRun(restoreChecks?: BackupRestoreChecks): BackupScriptRun {
  return {
    at: new Date(NOW.getTime() - 60 * 60 * 1000).toISOString(),
    succeeded: true,
    sizeInBytes: 4096,
    ...(restoreChecks ? { restoreChecks: restoreChecks } : {}),
  };
}

function backups(facts: ServerSetupFacts): ServerSetupCheckResult {
  return ServerSetupChecklistUtil.evaluate(facts, NOW).find(
    (result: ServerSetupCheckResult) => {
      return result.id === ServerSetupCheckId.Backups;
    },
  )!;
}

function healthFindings(
  check: ServerSetupCheckResult,
): Array<[string, InstallationHealthLevel]> {
  const answer: ServerSetupChecklistAnswer = {
    checks: [check],
    openRequired: [],
    isHiddenForReader: false,
  };

  return InstallationHealthUtil.setupFindings({
    serverSetup: answer,
  } as unknown as InstallationHealthFacts).map(
    (finding: InstallationHealthFinding): [string, InstallationHealthLevel] => {
      return [finding.id, finding.level];
    },
  );
}

describe("what the Backups item says of the checks", () => {
  test("the newest pass and how long its restore took, and a check since that did not pass", () => {
    expect(
      toServerSetupRestoreChecks(
        drills({ notPassed: { at: daysBeforeNow(1), couldNotRun: true } }),
      ),
    ).toEqual({
      passedAt: daysBeforeNow(2),
      restoreSeconds: 412,
      notPassedAt: daysBeforeNow(1),
      couldNotRun: true,
    });
    expect(
      toServerSetupRestoreChecks(
        drills({
          passed: null,
          notPassed: { at: daysBeforeNow(1), couldNotRun: false },
        }),
      ),
    ).toEqual({ notPassedAt: daysBeforeNow(1) });
  });

  test("nothing checked yet: nothing to say", () => {
    expect(
      toServerSetupRestoreChecks(drills({ passed: null, firstAt: null })),
    ).toBeNull();
  });

  test("read back in a browser, whole; a part that does not read is left out", () => {
    const said: ServerSetupRestoreChecks = {
      passedAt: daysBeforeNow(2),
      restoreSeconds: 412,
      notPassedAt: daysBeforeNow(1),
      couldNotRun: true,
    };

    expect(
      readServerSetupRestoreChecks(JSON.parse(JSON.stringify(said))),
    ).toEqual(said);
    expect(
      readServerSetupRestoreChecks({
        passedAt: "not a time",
        restoreSeconds: 412,
        notPassedAt: daysBeforeNow(1),
        couldNotRun: "yes",
      }),
    ).toEqual({ notPassedAt: daysBeforeNow(1) });

    for (const value of [null, undefined, "checks", [], {}]) {
      expect(readServerSetupRestoreChecks(value)).toBeUndefined();
    }
  });

  test("the lines under the item: when it passed with the restore's time in whole minutes, then a check since that did not pass", () => {
    const formatTime: (value: string) => string = (value: string): string => {
      return `<${value}>`;
    };

    expect(
      getServerSetupRestoreCheckLines({
        checks: {
          passedAt: daysBeforeNow(2),
          restoreSeconds: 412,
          notPassedAt: daysBeforeNow(1),
        },
        formatTime,
      }),
    ).toEqual([
      {
        template: SERVER_SETUP_RESTORE_CHECK_WORDS.restorable,
        values: { time: `<${daysBeforeNow(2)}>`, minutes: 7 },
      },
      {
        template: SERVER_SETUP_RESTORE_CHECK_WORDS.failed,
        values: { time: `<${daysBeforeNow(1)}>` },
      },
    ]);

    expect(SERVER_SETUP_RESTORE_CHECK_WORDS.restorable).toBe(
      "Restorable: checked on {{time}}, the restore took {{minutes}} min.",
    );
  });

  test("a restore under a minute says so; one whose time is not known says when alone; a check that could not run says that", () => {
    const formatTime: (value: string) => string = (value: string): string => {
      return value;
    };

    expect(
      getServerSetupRestoreCheckLines({
        checks: { passedAt: daysBeforeNow(2), restoreSeconds: 59 },
        formatTime,
      }).map((line: { template: string }): string => {
        return line.template;
      }),
    ).toEqual([SERVER_SETUP_RESTORE_CHECK_WORDS.restorableQuickly]);
    expect(
      getServerSetupRestoreCheckLines({
        checks: { passedAt: daysBeforeNow(2), restoreSeconds: 60 },
        formatTime,
      })[0]!.values,
    ).toEqual({ time: daysBeforeNow(2), minutes: 1 });
    expect(
      getServerSetupRestoreCheckLines({
        checks: {
          passedAt: daysBeforeNow(2),
          notPassedAt: daysBeforeNow(1),
          couldNotRun: true,
        },
        formatTime,
      }).map((line: { template: string }): string => {
        return line.template;
      }),
    ).toEqual([
      SERVER_SETUP_RESTORE_CHECK_WORDS.restorableAt,
      SERVER_SETUP_RESTORE_CHECK_WORDS.couldNotRun,
    ]);
  });
});

describe("the Backups item, with the restore drills of the schedule that made the backups", () => {
  test("a drill that passed: done as before, and when it passed and how long the restore took", () => {
    const result: ServerSetupCheckResult = backups(serverFacts());

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.backupMadeBy).toBe(ServerSetupBackupMadeBy.Schedule);
    expect(result.restoreChecks).toEqual({
      passedAt: daysBeforeNow(2),
      restoreSeconds: 412,
    });
    expect(result.isRestoreUnproven).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(result)).toBe(
      "Backed up on a schedule.",
    );
    expect(healthFindings(result)).toEqual([]);
  });

  test("drills on and none passed in 30 days: out of date, says why, and OneUptime Health warns", () => {
    const result: ServerSetupCheckResult = backups(
      serverFacts({
        restoreDrills: drills({
          passed: { at: daysBeforeNow(37), restoreSeconds: 412 },
          notPassed: { at: daysBeforeNow(2), couldNotRun: false },
        }),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Stale);
    expect(result.isFinished).toBe(false);
    expect(result.isRestoreUnproven).toBe(true);
    expect(result.restoreChecks).toEqual({
      passedAt: daysBeforeNow(37),
      restoreSeconds: 412,
      notPassedAt: daysBeforeNow(2),
    });
    expect(ServerSetupChecklistUtil.getStatusWords(result)).toBe(
      "Not proven restorable: no restore check has passed in 30 days.",
    );
    // "This server is backed up" proves no restore: no choice is offered for it.
    expect(result.canChoose).toBeNull();
    /*
     * A warning, where backups that failed or stopped are something to fix
     * (#12788): these were made on time.
     */
    expect(healthFindings(result)).toEqual([
      ["setup-backups", InstallationHealthLevel.Warn],
    ]);
  });

  test("drills turned off: what the last ones proved is still said, and nothing is out of date for want of one", () => {
    const result: ServerSetupCheckResult = backups(
      serverFacts({
        restoreDrills: drills({
          isScheduled: false,
          passed: { at: daysBeforeNow(70), restoreSeconds: 412 },
        }),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.restoreChecks?.passedAt).toBe(daysBeforeNow(70));
    expect(result.isRestoreUnproven).toBeUndefined();
  });

  test("drills just turned on, in their first 30 days: nothing is out of date yet", () => {
    const result: ServerSetupCheckResult = backups(
      serverFacts({
        restoreDrills: drills({
          firstAt: daysBeforeNow(6),
          passed: null,
          notPassed: { at: daysBeforeNow(6), couldNotRun: false },
        }),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.restoreChecks).toEqual({ notPassedAt: daysBeforeNow(6) });
  });

  test("a backup that failed says that first: the drills change nothing of it", () => {
    const result: ServerSetupCheckResult = backups(
      serverFacts({
        lastBackup: {
          succeeded: false,
          finishedAt: daysBeforeNow(1),
          error: "The bucket refused the upload.",
        },
        restoreDrills: drills({ passed: null }),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Failing);
    expect(result.isRestoreUnproven).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(result)).not.toBe(
      SERVER_SETUP_RESTORE_CHECK_WORDS.unproven,
    );
  });

  test("an install without drills, or a server older than them, says what it said before", () => {
    for (const restoreDrills of [null, undefined]) {
      const result: ServerSetupCheckResult = backups(
        serverFacts({ restoreDrills: restoreDrills }),
      );

      expect(result.status).toBe(ServerSetupStatus.Done);
      expect(result.restoreChecks).toBeUndefined();
      expect(result.isRestoreUnproven).toBeUndefined();
    }
  });
});

describe("the Backups item, with the restore checks of npm run backup", () => {
  test("the script's checks, not the drills', when the script made the newest backup", () => {
    const result: ServerSetupCheckResult = backups(
      serverFacts({
        lastBackup: null,
        backupSchedule: null,
        restoreDrills: null,
        lastScriptBackup: scriptRun(
          drills({ passed: { at: daysBeforeNow(5), restoreSeconds: 30 } }),
        ),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.backupMadeBy).toBe(ServerSetupBackupMadeBy.Script);
    expect(result.restoreChecks).toEqual({
      passedAt: daysBeforeNow(5),
      restoreSeconds: 30,
    });
  });

  test("BACKUP_VERIFY=weekly and no check passed in 30 days: out of date, and OneUptime Health warns", () => {
    const result: ServerSetupCheckResult = backups(
      serverFacts({
        lastBackup: null,
        backupSchedule: null,
        restoreDrills: null,
        lastScriptBackup: scriptRun(
          drills({
            passed: null,
            notPassed: { at: daysBeforeNow(1), couldNotRun: true },
          }),
        ),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Stale);
    expect(result.isRestoreUnproven).toBe(true);
    expect(result.restoreChecks).toEqual({
      notPassedAt: daysBeforeNow(1),
      couldNotRun: true,
    });
    expect(healthFindings(result)).toEqual([
      ["setup-backups", InstallationHealthLevel.Warn],
    ]);
  });

  test("one --verify long ago, with no weekly checks: said, never out of date for it", () => {
    const result: ServerSetupCheckResult = backups(
      serverFacts({
        lastBackup: null,
        backupSchedule: null,
        restoreDrills: null,
        lastScriptBackup: scriptRun(
          drills({
            isScheduled: false,
            passed: { at: daysBeforeNow(200), restoreSeconds: 30 },
          }),
        ),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.restoreChecks?.passedAt).toBe(daysBeforeNow(200));
  });
});

describe("the answer, read in a browser", () => {
  test("keeps what the checks proved, and why the item is out of date", () => {
    const unproven: ServerSetupCheckResult = backups(
      serverFacts({
        restoreDrills: drills({
          passed: { at: daysBeforeNow(37), restoreSeconds: 412 },
        }),
      }),
    );

    const parsed: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(
          JSON.stringify({
            checks: [
              unproven,
              {
                ...unproven,
                restoreChecks: { passedAt: "not a time" },
                isRestoreUnproven: "yes",
              },
            ],
            openRequired: [],
            isHiddenForReader: false,
          }),
        ),
      );

    expect(parsed?.checks[0]?.restoreChecks).toEqual({
      passedAt: daysBeforeNow(37),
      restoreSeconds: 412,
    });
    expect(parsed?.checks[0]?.isRestoreUnproven).toBe(true);
    expect(ServerSetupChecklistUtil.getStatusWords(parsed!.checks[0]!)).toBe(
      SERVER_SETUP_RESTORE_CHECK_WORDS.unproven,
    );
    expect(parsed?.checks[1]?.restoreChecks).toBeUndefined();
    expect(parsed?.checks[1]?.isRestoreUnproven).toBeUndefined();
  });
});
