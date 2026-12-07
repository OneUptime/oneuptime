import FindingAlertsUtil, {
  FINDING_ALERT_FORGET_AFTER_MS,
  FINDING_ALERT_REMINDER_MS,
  FindingAlertChange,
  FindingAlertMessage,
  FindingAlertPlan,
  FindingAlertState,
} from "../../../Types/ServerSending/FindingAlerts";
import {
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "../../../Types/InstallationHealth/InstallationHealthHistory";
import {
  SERVER_ALERT_MIN_INTERVAL_MS,
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSettings,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * TELLING MASTER ADMINS WHAT ONEUPTIME HEALTH FINDS TO FIX (#12788).
 *
 * From the findings' record, each fix-level finding nothing else tells:
 * once it opens - seen by two checks - once a day while it stays, and once
 * it clears, with how long it lasted; at most one message about it an
 * hour, through the channels master admins chose that can send now. Not
 * what the record has not seen lately, nor the server setup checklist's
 * steps, nor what a subject of its own tells.
 */

const NOW: Date = new Date("2026-11-18T10:00:00.000Z");
const SERVER: string = "oneuptime.acme.io";

const minutesAgo: (minutes: number) => string = (minutes: number): string => {
  return new Date(NOW.getTime() - minutes * 60 * 1000).toISOString();
};

const atMinutes: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() + minutes * 60 * 1000);
};

function answer(
  states: Partial<Record<ServerSendingChannel, ServerSendingState>> = {},
): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((channel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel: channel,
        state: states[channel] || ServerSendingState.Working,
      } as ServerChannelStatus;
    }),
    globalProbes: { total: 1, reporting: 1 },
  };
}

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
  isMasterAdminsFallbackOn: true,
};

const NOTHING_CHOSEN: ServerAlertSettings = {
  smsNumber: null,
  isPushOn: false,
  adminNotificationEmail: null,
  isMasterAdminsFallbackOn: false,
};

function period(data: {
  key: string;
  kind?: string | undefined;
  level?: InstallationHealthLevel | undefined;
  lastLevel?: InstallationHealthLevel | undefined;
  openedMinutesAgo: number;
  lastSeenMinutesAgo?: number | undefined;
  closedMinutesAgo?: number | null | undefined;
  checkCount?: number | undefined;
  title?: string | undefined;
  sentence?: string | undefined;
}): InstallationHealthHistoryPeriod {
  const level: InstallationHealthLevel =
    data.level || InstallationHealthLevel.Fix;
  const finding: InstallationHealthFinding = {
    id: data.key,
    level: data.lastLevel || level,
    title: data.title || "Database migrations",
    words: "",
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence:
      data.sentence ||
      "The migration AddMonitorIndex failed: OneUptime may not work as it should.",
    fixSentence: null,
  };
  const closedAt: string | null =
    data.closedMinutesAgo === undefined || data.closedMinutesAgo === null
      ? null
      : minutesAgo(data.closedMinutesAgo);

  return {
    findingKey: data.key,
    kind: data.kind || data.key,
    level: level,
    lastLevel: data.lastLevel || level,
    openedAt: minutesAgo(data.openedMinutesAgo),
    lastSeenAt: minutesAgo(
      data.lastSeenMinutesAgo ??
        (closedAt ? (data.closedMinutesAgo || 0) + 5 : 2),
    ),
    clearedAt: closedAt,
    closedAt: closedAt,
    checkCount: data.checkCount ?? 3,
    finding: finding,
    worstFinding: finding,
  };
}

function plan(data: {
  periods: Array<InstallationHealthHistoryPeriod>;
  state?: FindingAlertState | undefined;
  settings?: ServerAlertSettings | undefined;
  answer?: ServerSendingStatusAnswer | undefined;
  now?: Date | undefined;
}): FindingAlertPlan {
  return FindingAlertsUtil.plan({
    periods: data.periods,
    state: data.state || {},
    answer: data.answer || answer(),
    settings: data.settings || EVERYWHERE,
    now: data.now || NOW,
  });
}

function text(
  message: FindingAlertMessage,
  now: Date = NOW,
): { title: string; body: string } {
  return FindingAlertsUtil.getText({
    message: message,
    serverName: SERVER,
    now: now,
  });
}

const MIGRATION: string = InstallationHealthFindingId.MigrationFailed;

describe("FindingAlerts: a finding that opens", () => {
  test("is told once two checks saw it, not after one", () => {
    expect(
      plan({
        periods: [
          period({ key: MIGRATION, openedMinutesAgo: 4, checkCount: 1 }),
        ],
      }).messages,
    ).toEqual([]);

    const result: FindingAlertPlan = plan({
      periods: [period({ key: MIGRATION, openedMinutesAgo: 9, checkCount: 2 })],
    });

    expect(result.messages).toHaveLength(1);

    const message: FindingAlertMessage = result.messages[0]!;

    expect(message.change).toBe(FindingAlertChange.Opened);
    expect(
      message.items.map((item: { findingKey: string }) => {
        return item.findingKey;
      }),
    ).toEqual([MIGRATION]);
    // Every channel chosen that can send now, each master admin's own email last.
    expect(message.channels).toEqual([
      ServerAlertChannel.Push,
      ServerAlertChannel.SMS,
      ServerAlertChannel.Email,
      ServerAlertChannel.MasterAdmins,
    ]);
    expect(text(message)).toEqual({
      title: `To fix on ${SERVER}: Database migrations`,
      body: `On ${SERVER}: The migration AddMonitorIndex failed: OneUptime may not work as it should. See OneUptime Health in the Admin Dashboard.`,
    });
    expect(FindingAlertsUtil.toServerAlertMessage(message)).toEqual({
      subject: ServerAlertSubject.HealthFindings,
      condition: ServerAlertCondition.Failing,
      channels: message.channels,
    });
  });

  test("is told only while it is something to fix", () => {
    expect(
      plan({
        periods: [
          period({
            key: InstallationHealthFindingId.UpdateAvailable,
            level: InstallationHealthLevel.Warn,
            openedMinutesAgo: 60,
          }),
          // Something to fix once, a warning now: not told now.
          period({
            key: InstallationHealthFindingId.ClickhouseTooManyParts,
            level: InstallationHealthLevel.Fix,
            lastLevel: InstallationHealthLevel.Warn,
            openedMinutesAgo: 60,
          }),
        ],
      }).messages,
    ).toEqual([]);
  });

  test("never the server setup checklist's steps, nor what a subject of its own tells", () => {
    const told: FindingAlertPlan = plan({
      periods: [
        period({ key: "setup-backups", openedMinutesAgo: 60 }),
        period({ key: "setup-email", openedMinutesAgo: 60 }),
        period({
          key: InstallationHealthFindingId.ValkeyMemory,
          openedMinutesAgo: 60,
        }),
        period({
          key: `${InstallationHealthFindingId.GlobalProbeBehind}-probe-1`,
          kind: InstallationHealthFindingId.GlobalProbeBehind,
          openedMinutesAgo: 60,
        }),
        period({
          key: InstallationHealthFindingId.OutageNotificationsReachNobody,
          openedMinutesAgo: 60,
        }),
        // ServerAlertSubject.GlobalRunners and ClickhouseDisk tell these (#12963, #12783).
        period({
          key: `${InstallationHealthFindingId.GlobalRunnerSilent}-runner-1`,
          kind: InstallationHealthFindingId.GlobalRunnerSilent,
          openedMinutesAgo: 60,
        }),
        period({
          key: InstallationHealthFindingId.ClickhouseDisk,
          openedMinutesAgo: 60,
        }),
        // ServerAlertSubject.SlackApp and MicrosoftTeamsApp tell these, were one ever to fix (#13056).
        period({
          key: `${InstallationHealthFindingId.WorkspaceAppFailing}-microsoft-teams-secret-expired`,
          kind: InstallationHealthFindingId.WorkspaceAppFailing,
          openedMinutesAgo: 60,
        }),
      ],
    });

    expect(told.messages).toEqual([]);
    expect(told.hasStateChanged).toBe(false);
  });

  test("is not told while the record has not seen it lately", () => {
    expect(
      plan({
        periods: [
          period({
            key: MIGRATION,
            openedMinutesAgo: 120,
            lastSeenMinutesAgo: 30,
          }),
        ],
      }).messages,
    ).toEqual([]);
  });

  test("waits for a channel that can carry it, and the hour after one that took nothing", () => {
    const periods: Array<InstallationHealthHistoryPeriod> = [
      period({ key: MIGRATION, openedMinutesAgo: 30 }),
    ];

    expect(plan({ periods, settings: NOTHING_CHOSEN }).messages).toEqual([]);

    // Only the master admins' own email, while the server's email fails.
    expect(
      plan({
        periods,
        settings: { ...NOTHING_CHOSEN, isMasterAdminsFallbackOn: true },
        answer: answer({
          [ServerSendingChannel.Email]: ServerSendingState.Failing,
        }),
      }).messages,
    ).toEqual([]);

    const triedAgo: (minutes: number) => FindingAlertState = (
      minutes: number,
    ): FindingAlertState => {
      return {
        [MIGRATION]: {
          told: ServerAlertCondition.Working,
          openedAt: minutesAgo(30),
          since: minutesAgo(30),
          toldAt: null,
          triedAt: minutesAgo(minutes),
        },
      };
    };

    expect(plan({ periods, state: triedAgo(20) }).messages).toEqual([]);
    expect(plan({ periods, state: triedAgo(61) }).messages).toHaveLength(1);
  });

  test("several at once are one message, by name", () => {
    const titles: Array<string> = [
      "Database migrations",
      "TLS certificate",
      "ClickHouse",
      "Valkey persistence",
      "Environment",
    ];
    const periods: Array<InstallationHealthHistoryPeriod> = titles.map(
      (title: string, index: number): InstallationHealthHistoryPeriod => {
        return period({
          key: `finding-${index}`,
          openedMinutesAgo: 30,
          title: title,
        });
      },
    );

    const two: FindingAlertPlan = plan({ periods: periods.slice(0, 2) });

    expect(two.messages).toHaveLength(1);
    expect(text(two.messages[0]!)).toEqual({
      title: `2 things to fix on ${SERVER}`,
      body: `On ${SERVER}, 2 things need fixing: Database migrations and TLS certificate. See OneUptime Health in the Admin Dashboard.`,
    });

    const five: FindingAlertPlan = plan({ periods });

    expect(text(five.messages[0]!).body).toBe(
      `On ${SERVER}, 5 things need fixing: Database migrations, TLS certificate, ClickHouse and 2 more. See OneUptime Health in the Admin Dashboard.`,
    );
  });
});

describe("FindingAlerts: a finding told of", () => {
  const toldFailing: (
    toldMinutesAgo: number,
    openedMinutesAgo?: number,
  ) => FindingAlertState = (
    toldMinutesAgo: number,
    openedMinutesAgo: number = toldMinutesAgo + 10,
  ): FindingAlertState => {
    return {
      [MIGRATION]: {
        told: ServerAlertCondition.Failing,
        openedAt: minutesAgo(openedMinutesAgo),
        since: minutesAgo(openedMinutesAgo),
        toldAt: minutesAgo(toldMinutesAgo),
        triedAt: minutesAgo(toldMinutesAgo),
      },
    };
  };

  test("is not told again while it stays, until a day has gone by", () => {
    const opened: number = 60 * 25;

    expect(
      plan({
        periods: [period({ key: MIGRATION, openedMinutesAgo: 70 })],
        state: toldFailing(60, 70),
      }).messages,
    ).toEqual([]);

    const reminded: FindingAlertPlan = plan({
      periods: [period({ key: MIGRATION, openedMinutesAgo: opened })],
      state: toldFailing(FINDING_ALERT_REMINDER_MS / 60000, opened),
    });

    expect(reminded.messages).toHaveLength(1);
    expect(reminded.messages[0]!.change).toBe(FindingAlertChange.StillOpen);
    expect(text(reminded.messages[0]!)).toEqual({
      title: `Still to fix on ${SERVER}: Database migrations`,
      body: `On ${SERVER}, for 25 hours: The migration AddMonitorIndex failed: OneUptime may not work as it should. See OneUptime Health in the Admin Dashboard.`,
    });
  });

  test("is told once it clears, with how long it lasted", () => {
    const result: FindingAlertPlan = plan({
      periods: [
        period({
          key: MIGRATION,
          openedMinutesAgo: 180,
          closedMinutesAgo: 10,
        }),
      ],
      state: toldFailing(170, 180),
    });

    expect(result.messages).toHaveLength(1);

    const message: FindingAlertMessage = result.messages[0]!;

    expect(message.change).toBe(FindingAlertChange.Cleared);
    expect(FindingAlertsUtil.toServerAlertMessage(message).condition).toBe(
      ServerAlertCondition.Working,
    );
    expect(text(message)).toEqual({
      title: `No longer to fix on ${SERVER}: Database migrations`,
      body: `On ${SERVER}, OneUptime Health no longer finds this: Database migrations. It lasted 2 hours.`,
    });
  });

  test("that clears minutes after it was told is told so on the next look, not an hour after (#13065)", () => {
    const result: FindingAlertPlan = plan({
      periods: [
        period({
          key: MIGRATION,
          openedMinutesAgo: 15,
          closedMinutesAgo: 2,
        }),
      ],
      state: toldFailing(5, 15),
    });

    expect(result.messages).toHaveLength(1);
    expect(result.messages[0]!.change).toBe(FindingAlertChange.Cleared);
  });

  test("whose clear no channel took is tried again an hour later, not on every look", () => {
    const tried: FindingAlertState = {
      [MIGRATION]: {
        ...toldFailing(30, 40)[MIGRATION]!,
        triedAt: minutesAgo(5),
      },
    };
    const periods: Array<InstallationHealthHistoryPeriod> = [
      period({ key: MIGRATION, openedMinutesAgo: 40, closedMinutesAgo: 20 }),
    ];

    expect(plan({ periods: periods, state: tried }).messages).toEqual([]);
    expect(
      plan({
        periods: periods,
        state: tried,
        now: atMinutes(SERVER_ALERT_MIN_INTERVAL_MS / 60000 - 5),
      }).messages,
    ).toHaveLength(1);
  });

  test("that cleared and came back before that was told is one finding, told once", () => {
    const state: FindingAlertState = toldFailing(30, 40);
    const result: FindingAlertPlan = plan({
      periods: [
        period({ key: MIGRATION, openedMinutesAgo: 5, checkCount: 2 }),
        period({
          key: MIGRATION,
          openedMinutesAgo: 40,
          closedMinutesAgo: 15,
        }),
      ],
      state: state,
    });

    expect(result.messages).toEqual([]);
    expect(result.hasStateChanged).toBe(true);
    // Still the one told of, from when it was first told.
    expect(result.state[MIGRATION]).toEqual({
      ...state[MIGRATION]!,
      openedAt: minutesAgo(5),
    });
  });

  test("whose period is no longer read is forgotten, untold", () => {
    const result: FindingAlertPlan = plan({
      periods: [],
      state: toldFailing(60 * 24 * 9),
    });

    expect(result.messages).toEqual([]);
    expect(result.state).toEqual({});
    expect(result.hasStateChanged).toBe(true);
  });

  test("that cleared is forgotten a week later, and one that comes back within the hour waits for it", () => {
    const cleared: FindingAlertState = {
      [MIGRATION]: {
        told: ServerAlertCondition.Working,
        openedAt: minutesAgo(200),
        since: minutesAgo(200),
        toldAt: minutesAgo(30),
        triedAt: minutesAgo(30),
      },
    };

    expect(
      plan({
        periods: [period({ key: MIGRATION, openedMinutesAgo: 10 })],
        state: cleared,
      }).messages,
    ).toEqual([]);
    expect(
      plan({
        periods: [
          // Seen by the check before the hour was up.
          period({
            key: MIGRATION,
            openedMinutesAgo: 10,
            lastSeenMinutesAgo: -55,
          }),
        ],
        state: cleared,
        now: new Date(NOW.getTime() + SERVER_ALERT_MIN_INTERVAL_MS),
      }).messages,
    ).toHaveLength(1);

    const forgotten: FindingAlertPlan = plan({
      periods: [],
      state: cleared,
      now: new Date(NOW.getTime() + FINDING_ALERT_FORGET_AFTER_MS + 1),
    });

    expect(forgotten.state).toEqual({});
    expect(forgotten.hasStateChanged).toBe(true);
  });
});

describe("FindingAlerts: one alert when it opens, one when it clears", () => {
  test.each([
    [InstallationHealthFindingId.MigrationFailed, "Database migrations"],
    [InstallationHealthFindingId.TlsCertificateExpiry, "TLS certificate"],
    [InstallationHealthFindingId.Clickhouse, "ClickHouse"],
    [InstallationHealthFindingId.InvalidEnvironmentConfig, "Environment"],
  ])(
    "%s, checked every five minutes for a day",
    (key: string, title: string) => {
      let state: FindingAlertState = {};
      const told: Array<FindingAlertChange> = [];
      const openedAt: number = -5;
      const clearedAt: number = 60 * 6;

      for (let minute: number = 0; minute <= 60 * 24; minute += 5) {
        const now: Date = atMinutes(minute);
        const isOpen: boolean = minute < clearedAt;
        const seen: number =
          Math.floor((Math.min(minute, clearedAt - 5) - openedAt) / 5) + 1;
        const record: InstallationHealthHistoryPeriod = {
          ...period({ key, openedMinutesAgo: 0, title }),
          openedAt: atMinutes(openedAt).toISOString(),
          lastSeenAt: atMinutes(isOpen ? minute : clearedAt - 5).toISOString(),
          checkCount: seen,
          clearedAt: isOpen ? null : atMinutes(clearedAt).toISOString(),
          closedAt: isOpen ? null : atMinutes(clearedAt).toISOString(),
        };

        const result: FindingAlertPlan = FindingAlertsUtil.plan({
          periods: [record],
          state: state,
          answer: answer(),
          settings: EVERYWHERE,
          now: now,
        });

        state = result.state;

        for (const message of result.messages) {
          told.push(message.change);
          state = FindingAlertsUtil.afterSending({
            state: state,
            message: message,
            sentThrough: [ServerAlertChannel.Push],
            now: now,
          });
        }
      }

      expect(told).toEqual([
        FindingAlertChange.Opened,
        FindingAlertChange.Cleared,
      ]);
    },
  );
});

describe("FindingAlerts: what is kept", () => {
  const message: FindingAlertMessage = {
    change: FindingAlertChange.Opened,
    items: [
      {
        findingKey: MIGRATION,
        kind: MIGRATION,
        title: "Database migrations",
        sentence: "The migration failed.",
        openedAt: minutesAgo(10),
        since: minutesAgo(10),
        clearedAt: null,
      },
    ],
    channels: [ServerAlertChannel.Push],
  };

  test("a message any channel took is told; one none took is only tried", () => {
    expect(
      FindingAlertsUtil.afterSending({
        state: {},
        message: message,
        sentThrough: [ServerAlertChannel.Push],
        now: NOW,
      }),
    ).toEqual({
      [MIGRATION]: {
        told: ServerAlertCondition.Failing,
        openedAt: minutesAgo(10),
        since: minutesAgo(10),
        toldAt: NOW.toISOString(),
        triedAt: NOW.toISOString(),
      },
    });

    expect(
      FindingAlertsUtil.afterSending({
        state: {},
        message: message,
        sentThrough: [],
        now: NOW,
      }),
    ).toEqual({
      [MIGRATION]: {
        told: ServerAlertCondition.Working,
        openedAt: minutesAgo(10),
        since: minutesAgo(10),
        toldAt: null,
        triedAt: NOW.toISOString(),
      },
    });
  });

  test("is read strictly: what cannot be read is as if nothing was told", () => {
    expect(FindingAlertsUtil.readState(null)).toEqual({});
    expect(FindingAlertsUtil.readState([])).toEqual({});
    expect(
      FindingAlertsUtil.readState({
        broken: "yes",
        noTold: { openedAt: minutesAgo(1) },
        noOpenedAt: { told: ServerAlertCondition.Failing },
        [MIGRATION]: {
          told: ServerAlertCondition.Failing,
          openedAt: minutesAgo(10),
          toldAt: minutesAgo(5),
          triedAt: "not a time",
        },
      }),
    ).toEqual({
      [MIGRATION]: {
        told: ServerAlertCondition.Failing,
        openedAt: minutesAgo(10),
        since: minutesAgo(10),
        toldAt: minutesAgo(5),
        triedAt: null,
      },
    });
  });
});
