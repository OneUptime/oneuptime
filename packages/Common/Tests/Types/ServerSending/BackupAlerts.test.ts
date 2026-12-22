import BackupAlerts, {
  ServerAlertBackupsSignal,
} from "../../../Types/ServerSending/BackupAlerts";
import ServerAlertsUtil, {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertMessage,
  ServerAlertPlan,
  ServerAlertSettings,
  ServerAlertState,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  SERVER_SETUP_BACKUP_SCRIPT_WORDS,
  SERVER_SETUP_BACKUP_STALE_AFTER_DAYS,
  ServerInstallKind,
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupChoiceKind,
  ServerSetupFacts,
  ServerSetupStatus,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import {
  ServerSetupBackupSchedule,
  ServerSetupBackupScheduleStop,
} from "../../../Types/ServerSetup/ServerSetupBackupSchedule";
import { BackupFrequency } from "../../../Types/Backup/BackupSchedule";
import {
  BackupScriptRefusal,
  BackupScriptRun,
} from "../../../Types/Backup/BackupScriptRun";
import { describe, expect, test } from "@jest/globals";

/*
 * TELLING MASTER ADMINS WHEN THE SERVER'S BACKUPS FAIL OR STOP (#12788,
 * BACKUP-04).
 *
 * Read from the server setup checklist's Backups step: a check-in that
 * failed is told within a run, naming the failure; a week without a
 * backup is told once, and not again until backups work again; a server
 * never set up for backups is told nothing. A failed scheduled backup of
 * the Enterprise Edition is emailed by its own BackupNotifications, so it
 * is not told here. Its schedule that stopped making backups is (#13089),
 * with why.
 */

const NOW: Date = new Date("2026-11-18T10:00:00.000Z");
const SERVER: string = "oneuptime.acme.io";

const hoursAgo: (hours: number) => string = (hours: number): string => {
  return new Date(NOW.getTime() - hours * 60 * 60 * 1000).toISOString();
};

type BackupsFacts = Pick<
  ServerSetupFacts,
  | "lastBackup"
  | "lastScriptBackup"
  | "hasScheduledBackups"
  | "backupSchedule"
  | "installKind"
  | "choices"
>;

function backups(
  overrides: Partial<BackupsFacts> = {},
  now: Date = NOW,
): ServerSetupCheckResult {
  return ServerSetupChecklistUtil.getBackupsCheck(
    {
      lastBackup: null,
      lastScriptBackup: null,
      hasScheduledBackups: false,
      installKind: ServerInstallKind.DockerCompose,
      choices: { choices: {}, hiddenBy: {} },
      ...overrides,
    },
    now,
  );
}

function scriptRun(
  hours: number,
  run: Partial<BackupScriptRun> = {},
): {
  lastScriptBackup: BackupScriptRun;
} {
  return {
    lastScriptBackup: {
      at: hoursAgo(hours),
      succeeded: true,
      sizeInBytes: 2048,
      ...run,
    },
  };
}

/*
 * The newest backup, which the Enterprise Edition's daily schedule made
 * `hours` before NOW and which succeeded, and that schedule as it stands
 * (#12900).
 */
function scheduled(
  hours: number,
  schedule: Partial<ServerSetupBackupSchedule> = {},
): Partial<BackupsFacts> {
  return {
    hasScheduledBackups: true,
    lastBackup: { succeeded: true, finishedAt: hoursAgo(hours), error: null },
    backupSchedule: {
      isEnabled: true,
      frequency: BackupFrequency.Daily,
      nextBackupAt: null,
      isLicensed: true,
      ...schedule,
    },
  };
}

function text(
  isFailing: boolean,
  signal: ServerAlertBackupsSignal | null,
): { title: string; body: string } {
  return BackupAlerts.getText({
    isFailing: isFailing,
    server: SERVER,
    signal: signal,
    now: NOW,
  });
}

const answer: ServerSendingStatusAnswer = {
  channels: [
    ServerSendingChannel.Email,
    ServerSendingChannel.SMS,
    ServerSendingChannel.Call,
    ServerSendingChannel.Push,
  ].map((channel: ServerSendingChannel): ServerChannelStatus => {
    return {
      channel: channel,
      state: ServerSendingState.Working,
    } as ServerChannelStatus;
  }),
  globalProbes: { total: 1, reporting: 1 },
};

const SETTINGS: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: null,
  isMasterAdminsFallbackOn: true,
};

describe("BackupAlerts: where backups stand", () => {
  test("a check-in that failed is failing, naming the failure", () => {
    const signal: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups(scriptRun(3, { succeeded: false, sizeInBytes: null })),
    );

    expect(signal).toEqual({
      isFailing: true,
      isStale: false,
      reason: SERVER_SETUP_BACKUP_SCRIPT_WORDS.failed,
      lastBackupAt: hoursAgo(3),
      isConfirmed: false,
    });
    expect(text(true, signal)).toEqual({
      title: `Backups of ${SERVER} are failing`,
      body: `On ${SERVER}: npm run backup did not finish a backup. Run it on the server to see why. See Server Setup in the Admin Dashboard.`,
    });

    const noRoom: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups(
        scriptRun(3, {
          succeeded: false,
          sizeInBytes: null,
          refused: BackupScriptRefusal.NoRoom,
        }),
      ),
    );

    expect(noRoom?.reason).toBe(SERVER_SETUP_BACKUP_SCRIPT_WORDS.noRoom);
  });

  test("a week without a backup is failing: stopped, for how long", () => {
    const hours: number = (SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 1) * 24;
    const signal: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups(scriptRun(hours)),
    );

    expect(signal).toEqual({
      isFailing: true,
      isStale: true,
      reason: null,
      lastBackupAt: hoursAgo(hours),
      isConfirmed: false,
    });
    expect(text(true, signal)).toEqual({
      title: `Backups of ${SERVER} stopped`,
      body: `Nothing has backed up ${SERVER} for 8 days: its last backup is more than 7 days old. See Server Setup in the Admin Dashboard.`,
    });
  });

  test("a backup made, or a master admin's word, is working again", () => {
    const done: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups(scriptRun(2)),
    );

    expect(done).toEqual({
      isFailing: false,
      isStale: false,
      reason: null,
      lastBackupAt: hoursAgo(2),
      isConfirmed: false,
    });
    expect(text(false, done)).toEqual({
      title: `Backups of ${SERVER} work again`,
      body: `A backup of ${SERVER} finished 2 hours ago.`,
    });

    const confirmed: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups({
        ...scriptRun(48, { succeeded: false, sizeInBytes: null }),
        choices: {
          choices: {
            [ServerSetupCheckId.Backups]: {
              kind: ServerSetupChoiceKind.Confirmed,
              at: hoursAgo(1),
              byUserId: "user-1",
            },
          },
          hiddenBy: {},
        },
      }),
    );

    expect(confirmed?.isFailing).toBe(false);
    expect(confirmed?.isConfirmed).toBe(true);
    expect(text(false, confirmed).body).toBe(
      `A master admin confirmed ${SERVER} is backed up.`,
    );
  });

  test("never set up says nothing: the step's warning is enough", () => {
    expect(backups().status).toBe(ServerSetupStatus.NotSetUp);
    expect(BackupAlerts.evaluate(backups())).toBeNull();
    expect(BackupAlerts.evaluate(null)).toBeNull();
  });

  test("a failed scheduled backup is BackupNotifications' to email; one that worked is working", () => {
    expect(
      BackupAlerts.evaluate(
        backups({
          hasScheduledBackups: true,
          lastBackup: {
            succeeded: false,
            finishedAt: hoursAgo(1),
            error: "pg_dump: connection refused",
          },
        }),
      ),
    ).toBeNull();

    expect(
      BackupAlerts.evaluate(
        backups({
          hasScheduledBackups: true,
          lastBackup: {
            succeeded: true,
            finishedAt: hoursAgo(1),
            error: null,
          },
        }),
      )?.isFailing,
    ).toBe(false);
  });
});

/*
 * #13089: the Enterprise Edition's scheduled backups that stop making
 * backups turn the Backups step out of date, with why
 * (ServerSetupBackupScheduleStop). The notification says that why, not
 * that nothing backed the server up for a week.
 */
describe("BackupAlerts: scheduled backups that stopped (#13089)", () => {
  test.each<
    [
      ServerSetupBackupScheduleStop,
      Partial<ServerSetupBackupSchedule>,
      number,
      string,
    ]
  >([
    [
      ServerSetupBackupScheduleStop.Unlicensed,
      { isLicensed: false },
      3,
      `Scheduled backups of ${SERVER} stopped: the license no longer includes backups. The last one finished 3 hours ago. See Server Setup in the Admin Dashboard.`,
    ],
    [
      ServerSetupBackupScheduleStop.TurnedOff,
      { isEnabled: false },
      3,
      `Scheduled backups of ${SERVER} were turned off. The last one finished 3 hours ago. See Server Setup in the Admin Dashboard.`,
    ],
    [
      ServerSetupBackupScheduleStop.Late,
      {},
      50,
      `The last scheduled backup of ${SERVER} finished 2 days ago, longer ago than its schedule allows. See Server Setup in the Admin Dashboard.`,
    ],
  ])(
    "%s: stopped, and why",
    (
      stop: ServerSetupBackupScheduleStop,
      schedule: Partial<ServerSetupBackupSchedule>,
      hours: number,
      body: string,
    ) => {
      const check: ServerSetupCheckResult = backups(scheduled(hours, schedule));

      // The step says it so.
      expect(check.status).toBe(ServerSetupStatus.Stale);
      expect(check.backupScheduleStop).toBe(stop);

      const signal: ServerAlertBackupsSignal | null =
        BackupAlerts.evaluate(check);

      expect(signal).toEqual({
        isFailing: true,
        isStale: true,
        reason: null,
        lastBackupAt: hoursAgo(hours),
        isConfirmed: false,
        scheduleStop: stop,
      });
      expect(text(true, signal)).toEqual({
        title: `Backups of ${SERVER} stopped`,
        body: body,
      });
    },
  );

  test("a schedule that runs late with no finish known says it ran late, never for how long", () => {
    const signal: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups({
        ...scheduled(0, { nextBackupAt: hoursAgo(30) }),
        lastBackup: { succeeded: true, finishedAt: null, error: null },
      }),
    );

    expect(signal?.scheduleStop).toBe(ServerSetupBackupScheduleStop.Late);
    expect(signal?.lastBackupAt).toBeNull();
    expect(text(true, signal).body).toBe(
      `Scheduled backups of ${SERVER} are late: none ran when its schedule said. See Server Setup in the Admin Dashboard.`,
    );
    expect(
      text(true, {
        ...signal!,
        scheduleStop: ServerSetupBackupScheduleStop.TurnedOff,
      }).body,
    ).toBe(
      `Scheduled backups of ${SERVER} were turned off. See Server Setup in the Admin Dashboard.`,
    );
    expect(
      text(true, {
        ...signal!,
        scheduleStop: ServerSetupBackupScheduleStop.Unlicensed,
      }).body,
    ).toBe(
      `Scheduled backups of ${SERVER} stopped: the license no longer includes backups. See Server Setup in the Admin Dashboard.`,
    );
  });

  test("a schedule that backs up on time works, and names no stop", () => {
    const signal: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups(scheduled(3)),
    );

    expect(signal).toEqual({
      isFailing: false,
      isStale: false,
      reason: null,
      lastBackupAt: hoursAgo(3),
      isConfirmed: false,
    });
    expect(signal).not.toHaveProperty("scheduleStop");
  });

  test("a master admin's word after scheduled backups stopped is working again", () => {
    const signal: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups({
        ...scheduled(3, { isEnabled: false }),
        choices: {
          choices: {
            [ServerSetupCheckId.Backups]: {
              kind: ServerSetupChoiceKind.Confirmed,
              at: hoursAgo(1),
              byUserId: "user-1",
            },
          },
          hiddenBy: {},
        },
      }),
    );

    expect(signal?.isFailing).toBe(false);
    expect(signal?.isConfirmed).toBe(true);
    expect(signal).not.toHaveProperty("scheduleStop");
    expect(text(false, signal).body).toBe(
      `A master admin confirmed ${SERVER} is backed up.`,
    );
  });

  test("a week without a backup of npm run backup names no stop, as before", () => {
    const signal: ServerAlertBackupsSignal | null = BackupAlerts.evaluate(
      backups(scriptRun((SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 1) * 24)),
    );

    expect(signal?.isStale).toBe(true);
    expect(signal).not.toHaveProperty("scheduleStop");
  });
});

describe("BackupAlerts: as an outage notification", () => {
  const run: (data: {
    check: ServerSetupCheckResult;
    state: ServerAlertState;
    now?: Date | undefined;
  }) => ServerAlertPlan = (data: {
    check: ServerSetupCheckResult;
    state: ServerAlertState;
    now?: Date | undefined;
  }): ServerAlertPlan => {
    return ServerAlertsUtil.plan({
      answer: answer,
      state: data.state,
      settings: SETTINGS,
      now: data.now || NOW,
      clusterSignals: { backups: BackupAlerts.evaluate(data.check) },
    });
  };

  const backupMessages: (plan: ServerAlertPlan) => Array<ServerAlertMessage> = (
    plan: ServerAlertPlan,
  ): Array<ServerAlertMessage> => {
    return plan.messages.filter((message: ServerAlertMessage): boolean => {
      return message.subject === ServerAlertSubject.Backups;
    });
  };

  test("a check-in that failed is told at the next run, once, and backups that work again once more", () => {
    const failed: ServerSetupCheckResult = backups(
      scriptRun(1, { succeeded: false, sizeInBytes: null }),
    );

    // The first look at a server whose backup failed tells it (#12787).
    const first: ServerAlertPlan = run({ check: failed, state: {} });

    expect(backupMessages(first)).toEqual([
      {
        subject: ServerAlertSubject.Backups,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.MasterAdmins,
        ],
      },
    ]);

    const toldFailing: ServerAlertState = ServerAlertsUtil.afterSending({
      state: first.state,
      message: backupMessages(first)[0]!,
      sentThrough: [ServerAlertChannel.Push],
      now: NOW,
    });

    expect(
      backupMessages(
        run({
          check: failed,
          state: toldFailing,
          now: new Date(NOW.getTime() + 5 * 60 * 1000),
        }),
      ),
    ).toEqual([]);

    const later: Date = new Date(NOW.getTime() + 2 * 60 * 60 * 1000);
    const again: ServerAlertPlan = run({
      check: backups(scriptRun(0), later),
      state: toldFailing,
      now: later,
    });

    expect(
      backupMessages(again).map((message: ServerAlertMessage) => {
        return message.condition;
      }),
    ).toEqual([ServerAlertCondition.Working]);
    expect(
      ServerAlertsUtil.getText({
        message: backupMessages(again)[0]!,
        serverName: SERVER,
        probes: answer.globalProbes,
        clusterSignals: {
          backups: BackupAlerts.evaluate(backups(scriptRun(0), later)),
        },
        now: later,
      }).title,
    ).toBe(`Backups of ${SERVER} work again`);
  });

  // Not again while they stay stopped - till a day on, when once more (#12788).
  test("backups that stop are told once, and not again while they stay stopped, but once a day", () => {
    const stale: ServerSetupCheckResult = backups(
      scriptRun((SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 1) * 24),
    );
    const working: ServerAlertState = {
      [ServerAlertSubject.Backups]: {
        told: ServerAlertCondition.Working,
        toldAt: hoursAgo(24 * 7),
        triedAt: hoursAgo(24 * 7),
      },
    };

    const told: ServerAlertPlan = run({ check: stale, state: working });

    expect(backupMessages(told)).toHaveLength(1);

    const after: ServerAlertState = ServerAlertsUtil.afterSending({
      state: told.state,
      message: backupMessages(told)[0]!,
      sentThrough: [ServerAlertChannel.SMS],
      now: NOW,
    });

    const messagesAt: (hours: number) => Array<ServerAlertMessage> = (
      hours: number,
    ): Array<ServerAlertMessage> => {
      const now: Date = new Date(NOW.getTime() + hours * 60 * 60 * 1000);

      return backupMessages(
        run({
          check: backups(
            scriptRun((SERVER_SETUP_BACKUP_STALE_AFTER_DAYS + 1) * 24 + hours),
            now,
          ),
          state: after,
          now: now,
        }),
      );
    };

    for (const hours of [1, 6, 23]) {
      expect(messagesAt(hours)).toEqual([]);
    }

    // A day after master admins were told, stopped still: told once more.
    expect(messagesAt(24)).toEqual([
      expect.objectContaining({
        subject: ServerAlertSubject.Backups,
        condition: ServerAlertCondition.Failing,
        isReminder: true,
        since: NOW.toISOString(),
      }),
    ]);
  });

  /*
   * #13089: scheduled backups that stopped are told once they stop, as any
   * backups that stop are. A master admin turned them off: told once, and
   * not a day on, nor a week on - one of them chose it, and Server Setup
   * says it till they are on again or a master admin confirms the server
   * is backed up another way. The license, or a schedule that runs late,
   * is told a day on too.
   */
  test.each<
    [ServerSetupBackupScheduleStop, Partial<ServerSetupBackupSchedule>]
  >([
    [ServerSetupBackupScheduleStop.TurnedOff, { isEnabled: false }],
    [ServerSetupBackupScheduleStop.Unlicensed, { isLicensed: false }],
    [ServerSetupBackupScheduleStop.Late, {}],
  ])(
    "scheduled backups that stopped (%s) are told once, and a day on unless a master admin turned them off",
    (
      stop: ServerSetupBackupScheduleStop,
      schedule: Partial<ServerSetupBackupSchedule>,
    ) => {
      // The newest backup finished 50 hours before NOW: late for a daily schedule.
      const stopped: (now: Date) => ServerSetupCheckResult = (
        now: Date,
      ): ServerSetupCheckResult => {
        return backups(scheduled(50, schedule), now);
      };
      const working: ServerAlertState = {
        [ServerAlertSubject.Backups]: {
          told: ServerAlertCondition.Working,
          toldAt: hoursAgo(24 * 7),
          triedAt: hoursAgo(24 * 7),
        },
      };

      expect(stopped(NOW).backupScheduleStop).toBe(stop);

      const told: ServerAlertPlan = run({
        check: stopped(NOW),
        state: working,
      });

      expect(backupMessages(told)).toEqual([
        expect.objectContaining({
          subject: ServerAlertSubject.Backups,
          condition: ServerAlertCondition.Failing,
        }),
      ]);
      expect(backupMessages(told)[0]).not.toHaveProperty("isReminder");

      const after: ServerAlertState = ServerAlertsUtil.afterSending({
        state: told.state,
        message: backupMessages(told)[0]!,
        sentThrough: [ServerAlertChannel.SMS],
        now: NOW,
      });

      const messagesAt: (hours: number) => Array<ServerAlertMessage> = (
        hours: number,
      ): Array<ServerAlertMessage> => {
        const now: Date = new Date(NOW.getTime() + hours * 60 * 60 * 1000);

        return backupMessages(
          run({ check: stopped(now), state: after, now: now }),
        );
      };

      expect(messagesAt(6)).toEqual([]);

      if (stop === ServerSetupBackupScheduleStop.TurnedOff) {
        expect(messagesAt(24)).toEqual([]);
        expect(messagesAt(24 * 7)).toEqual([]);
        return;
      }

      expect(messagesAt(24)).toEqual([
        expect.objectContaining({
          subject: ServerAlertSubject.Backups,
          condition: ServerAlertCondition.Failing,
          isReminder: true,
          since: NOW.toISOString(),
        }),
      ]);
    },
  );

  test("a server never set up for backups is told nothing", () => {
    const plan: ServerAlertPlan = run({ check: backups(), state: {} });

    expect(backupMessages(plan)).toEqual([]);
    expect(plan.state[ServerAlertSubject.Backups]).toBeUndefined();
  });

  test("OneUptime Health's findings are told finding by finding, never by a condition of their own", () => {
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.HealthFindings,
        answer,
        null,
        null,
        null,
      ),
    ).toBeNull();
    expect(
      ServerAlertsUtil.getCondition(
        ServerAlertSubject.Backups,
        answer,
        null,
        null,
        null,
      ),
    ).toBeNull();
  });
});
