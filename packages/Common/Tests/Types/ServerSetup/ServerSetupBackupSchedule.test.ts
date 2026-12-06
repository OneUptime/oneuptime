import { describe, expect, test } from "@jest/globals";
import { BackupFrequency } from "../../../Types/Backup/BackupSchedule";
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
import {
  getBackupScheduleStop,
  SERVER_SETUP_BACKUP_SCHEDULE_WORDS,
  ServerSetupBackupSchedule,
  ServerSetupBackupScheduleStop,
} from "../../../Types/ServerSetup/ServerSetupBackupSchedule";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_STATUS_WORDS,
  ServerSetupBackupMadeBy,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupChecklistAnswer,
  ServerSetupChoiceKind,
  ServerSetupFacts,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";

/*
 * The setup checklist's Backups item, judged by the Enterprise Edition's
 * schedule (#12900). A backup that succeeded said "Backed up on a
 * schedule." however old it was, while scheduled backups stop without
 * failing: turned off, no longer licensed, or a scheduler that never runs.
 * The item is out of date (stale) then, says which, and OneUptime Health
 * warns; on time, it says when the next backup runs.
 */

const NOW: Date = new Date("2026-11-11T10:00:00.000Z");

function hoursBeforeNow(hours: number): string {
  return new Date(NOW.getTime() - hours * 60 * 60 * 1000).toISOString();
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

function schedule(
  overrides: Partial<ServerSetupBackupSchedule> = {},
): ServerSetupBackupSchedule {
  return {
    isEnabled: true,
    frequency: BackupFrequency.Daily,
    nextBackupAt: "2026-11-12T02:00:00.000Z",
    isLicensed: true,
    ...overrides,
  };
}

// A server whose newest scheduled backup succeeded `hoursAgo` hours before NOW.
function facts(data: {
  hoursAgo: number;
  backupSchedule?: ServerSetupBackupSchedule | null | undefined;
  succeeded?: boolean | undefined;
  confirmedHoursAgo?: number | undefined;
}): ServerSetupFacts {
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
    lastBackup: {
      succeeded: data.succeeded !== false,
      finishedAt: hoursBeforeNow(data.hoursAgo),
      error: data.succeeded === false ? "The bucket refused the upload." : null,
    },
    backupSchedule:
      data.backupSchedule === undefined ? schedule() : data.backupSchedule,
    hasScheduledBackups: true,
    isBrowserPushSetUp: false,
    hasAiProvider: false,
    hasSingleSignOn: false,
    choices: {
      choices:
        data.confirmedHoursAgo === undefined
          ? {}
          : {
              [ServerSetupCheckId.Backups]: {
                kind: ServerSetupChoiceKind.Confirmed,
                at: hoursBeforeNow(data.confirmedHoursAgo),
                byUserId: "user-1",
              },
            },
      hiddenBy: {},
    },
  };
}

function backups(serverFacts: ServerSetupFacts): ServerSetupCheckResult {
  return ServerSetupChecklistUtil.evaluate(serverFacts, NOW).find(
    (result: ServerSetupCheckResult) => {
      return result.id === ServerSetupCheckId.Backups;
    },
  )!;
}

describe("scheduled backups, judged by their schedule", () => {
  test("on time: done, backed up on a schedule, with when the next one runs", () => {
    const result: ServerSetupCheckResult = backups(facts({ hoursAgo: 8 }));

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.backupMadeBy).toBe(ServerSetupBackupMadeBy.Schedule);
    expect(result.nextBackupAt).toBe("2026-11-12T02:00:00.000Z");
    expect(result.backupScheduleStop).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(result)).toBe(
      "Backed up on a schedule.",
    );
    // A backup the server made says more than a confirmation: none is offered.
    expect(result.canChoose).toBeNull();
  });

  test("daily backups whose newest success is 3 days old: out of date, and OneUptime Health says to fix it", () => {
    const result: ServerSetupCheckResult = backups(
      facts({ hoursAgo: 72, backupSchedule: schedule({ nextBackupAt: null }) }),
    );

    expect(result.status).toBe(ServerSetupStatus.Stale);
    expect(result.isFinished).toBe(false);
    expect(result.backupScheduleStop).toBe(ServerSetupBackupScheduleStop.Late);
    expect(result.time).toBe(hoursBeforeNow(72));
    expect(ServerSetupChecklistUtil.getStatusWords(result)).toBe(
      SERVER_SETUP_BACKUP_SCHEDULE_WORDS.late,
    );

    const answer: ServerSetupChecklistAnswer = {
      checks: [result],
      openRequired: [],
      isHiddenForReader: false,
    };
    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.setupFindings({
        serverSetup: answer,
      } as unknown as InstallationHealthFacts);

    // Backups that stopped are something to fix, as ones that failed (#12788).
    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level];
      }),
    ).toEqual([["setup-backups", InstallationHealthLevel.Fix]]);
  });

  test("a next backup more than an interval overdue is out of date: the scheduler is not running", () => {
    const result: ServerSetupCheckResult = backups(
      facts({
        hoursAgo: 30,
        backupSchedule: schedule({ nextBackupAt: hoursBeforeNow(26) }),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Stale);
    expect(result.backupScheduleStop).toBe(ServerSetupBackupScheduleStop.Late);
  });

  test("turned off: no longer backed up on a schedule, and says so with the last backup's time", () => {
    const result: ServerSetupCheckResult = backups(
      facts({ hoursAgo: 8, backupSchedule: schedule({ isEnabled: false }) }),
    );

    expect(result.status).toBe(ServerSetupStatus.Stale);
    expect(result.backupScheduleStop).toBe(
      ServerSetupBackupScheduleStop.TurnedOff,
    );
    expect(result.nextBackupAt).toBeUndefined();
    expect(ServerSetupChecklistUtil.getStatusWords(result)).toBe(
      "Scheduled backups are off; the last one finished on {{time}}.",
    );
    expect(ServerSetupChecklistUtil.getStatusWords(result)).not.toBe(
      SERVER_SETUP_STATUS_WORDS[ServerSetupCheckId.Backups][
        ServerSetupStatus.Done
      ],
    );
  });

  test("a license that lapsed: backups stopped because of the license, whether the schedule is on or off", () => {
    for (const isEnabled of [true, false]) {
      const result: ServerSetupCheckResult = backups(
        facts({
          hoursAgo: 8,
          backupSchedule: schedule({ isEnabled, isLicensed: false }),
        }),
      );

      expect(result.status).toBe(ServerSetupStatus.Stale);
      expect(ServerSetupChecklistUtil.getStatusWords(result)).toBe(
        "Backups stopped: the license does not include them.",
      );
    }
  });

  test("an admin who backs the server up some other way may say so once the schedule stopped; a backup after that says more", () => {
    const stopped: ServerSetupCheckResult = backups(
      facts({ hoursAgo: 72, backupSchedule: schedule({ isEnabled: false }) }),
    );

    expect(stopped.canChoose).toBe(ServerSetupChoiceKind.Confirmed);

    expect(
      backups(
        facts({
          hoursAgo: 72,
          backupSchedule: schedule({ isEnabled: false }),
          confirmedHoursAgo: 2,
        }),
      ).status,
    ).toBe(ServerSetupStatus.Confirmed);

    expect(
      backups(
        facts({
          hoursAgo: 72,
          backupSchedule: schedule({ isEnabled: false }),
          confirmedHoursAgo: 80,
        }),
      ).status,
    ).toBe(ServerSetupStatus.Stale);

    // On time, the schedule's backup outranks the confirmation.
    expect(backups(facts({ hoursAgo: 8, confirmedHoursAgo: 2 })).status).toBe(
      ServerSetupStatus.Done,
    );
  });

  test("a scheduled backup that failed is failing, whatever the schedule says", () => {
    const result: ServerSetupCheckResult = backups(
      facts({
        hoursAgo: 8,
        succeeded: false,
        backupSchedule: schedule({ isEnabled: false }),
      }),
    );

    expect(result.status).toBe(ServerSetupStatus.Failing);
    expect(result.reason).toBe("The bucket refused the upload.");
  });

  test("without a schedule to judge by (an older server, or one it could not read), the last backup decides as before", () => {
    const result: ServerSetupCheckResult = backups(
      facts({ hoursAgo: 72 * 10, backupSchedule: null }),
    );

    expect(result.status).toBe(ServerSetupStatus.Done);
    expect(result.nextBackupAt).toBeUndefined();
  });

  test("the answer, read in a browser, keeps why the schedule stopped and when the next backup runs", () => {
    const stopped: ServerSetupCheckResult = backups(
      facts({ hoursAgo: 8, backupSchedule: schedule({ isEnabled: false }) }),
    );
    const onTime: ServerSetupCheckResult = backups(facts({ hoursAgo: 8 }));

    const parsed: ServerSetupChecklistAnswer | null =
      ServerSetupChecklistUtil.parseAnswer(
        JSON.parse(
          JSON.stringify({
            checks: [
              stopped,
              { ...onTime, id: ServerSetupCheckId.Backups },
              {
                ...stopped,
                backupScheduleStop: "not-a-reason",
                nextBackupAt: "not-a-time",
              },
            ],
            openRequired: [],
            isHiddenForReader: false,
          }),
        ),
      );

    expect(parsed?.checks[0]?.backupScheduleStop).toBe(
      ServerSetupBackupScheduleStop.TurnedOff,
    );
    expect(parsed?.checks[1]?.nextBackupAt).toBe("2026-11-12T02:00:00.000Z");
    expect(parsed?.checks[2]?.backupScheduleStop).toBeUndefined();
    expect(parsed?.checks[2]?.nextBackupAt).toBeUndefined();
  });
});

describe("when a schedule is late", () => {
  test.each([
    [BackupFrequency.EveryHour, 1.5, null],
    [BackupFrequency.EveryHour, 3, ServerSetupBackupScheduleStop.Late],
    [BackupFrequency.Every6Hours, 11, null],
    [BackupFrequency.Every6Hours, 13, ServerSetupBackupScheduleStop.Late],
    [BackupFrequency.Daily, 47, null],
    [BackupFrequency.Daily, 49, ServerSetupBackupScheduleStop.Late],
    [BackupFrequency.Weekly, 10 * 24, null],
    [BackupFrequency.Weekly, 15 * 24, ServerSetupBackupScheduleStop.Late],
  ])(
    "%s, the newest backup %s hours old: %s",
    (
      frequency: BackupFrequency,
      hoursAgo: number,
      expected: ServerSetupBackupScheduleStop | null,
    ) => {
      expect(
        getBackupScheduleStop({
          schedule: schedule({ frequency, nextBackupAt: null }),
          lastFinishedAt: hoursBeforeNow(hoursAgo),
          now: NOW,
        }),
      ).toBe(expected);
    },
  );

  test("a backup whose finish is not known is not judged late", () => {
    expect(
      getBackupScheduleStop({
        schedule: schedule({ nextBackupAt: null }),
        lastFinishedAt: null,
        now: NOW,
      }),
    ).toBeNull();
  });
});
