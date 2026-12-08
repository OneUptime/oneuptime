import WorkspaceAppAlerts, {
  ServerAlertWorkspaceAppsSignal,
  WorkspaceAppAlertSubject,
} from "../../../Types/ServerSending/WorkspaceAppAlerts";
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
import WorkspaceAppHealthUtil, {
  MicrosoftTeamsAppHealthEntry,
  SlackAppHealthEntry,
  WorkspaceApp,
  WorkspaceAppProblem,
  WorkspaceAppSetting,
  WorkspaceAppState,
  WorkspaceAppStatus,
} from "../../../Types/Workspace/WorkspaceAppHealth";
import { describe, expect, test } from "@jest/globals";

/*
 * MASTER ADMINS ARE TOLD WHEN THE SERVER'S OWN SLACK OR MICROSOFT TEAMS APP
 * STOPS WORKING (#13056).
 *
 * The server's apps fail for every project at once - Entra refusing the
 * Teams app's expired client secret, Slack's requests no longer matching
 * the signing secret - and only OneUptime Health said so. Now each app is
 * one of the Outage Notifications' subjects:
 *
 *   - failing while an app that worked with its settings fails, working
 *     again once it works; nothing to say while an app is not set up, set
 *     up in part, not checked yet, or never worked with its settings, so
 *     what was last told stands: those stay OneUptime Health's findings;
 *   - told by the rules of every subject: only a change, the first look
 *     telling one failing already once, the all-clear on the next look;
 *   - the Teams app never through a project on this server, whose Teams
 *     pages it stops; the Slack app's posts go out, so a project may carry
 *     its message;
 *   - in words that name the app and what was found, short enough for an
 *     SMS, never a provider's answer.
 */

const MINUTE: number = 60 * 1000;

const NOW: Date = new Date("2026-12-07T09:00:00.000Z");

const at: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() + minutes * MINUTE);
};

const SERVER: string = "oneuptime.acme.io";

const CLIENT_ID: string = "3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80";

const OTHER_APP_ID: string = "9b2e4d61-0c3a-4f5e-8a7b-1d2c3e4f5a6b";

function settings(
  names: Array<string>,
  unset: Array<string> = [],
): Array<WorkspaceAppSetting> {
  return names.map((name: string): WorkspaceAppSetting => {
    return { name: name, isSet: !unset.includes(name) };
  });
}

const TEAMS_SETTINGS: Array<string> = [
  "MICROSOFT_TEAMS_APP_CLIENT_ID",
  "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
  "MICROSOFT_TEAMS_APP_TENANT_ID",
];

const SLACK_SETTINGS: Array<string> = [
  "SLACK_APP_CLIENT_ID",
  "SLACK_APP_CLIENT_SECRET",
  "SLACK_APP_SIGNING_SECRET",
];

const TEAMS_EMPTY: MicrosoftTeamsAppHealthEntry =
  WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null);

const SLACK_EMPTY: SlackAppHealthEntry =
  WorkspaceAppHealthUtil.readSlackEntry(null);

const teamsSignedIn: MicrosoftTeamsAppHealthEntry =
  WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
    TEAMS_EMPTY,
    { isSignedIn: true },
    NOW,
  );

const expire: (
  entry: MicrosoftTeamsAppHealthEntry,
) => MicrosoftTeamsAppHealthEntry = (
  entry: MicrosoftTeamsAppHealthEntry,
): MicrosoftTeamsAppHealthEntry => {
  return WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
    entry,
    {
      isSignedIn: false,
      error: {
        isRefusal: true,
        problem: WorkspaceAppProblem.SecretExpired,
        code: "AADSTS7000222",
        description: "The provided client secret keys are expired.",
        detail: null,
      },
    },
    at(60),
  );
};

const teams: (
  entry: MicrosoftTeamsAppHealthEntry,
  unset?: Array<string>,
) => WorkspaceAppStatus = (
  entry: MicrosoftTeamsAppHealthEntry,
  unset: Array<string> = [],
): WorkspaceAppStatus => {
  return WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
    settings: settings(TEAMS_SETTINGS, unset),
    entry: entry,
    clientId: CLIENT_ID,
  });
};

const slack: (entry: SlackAppHealthEntry) => WorkspaceAppStatus = (
  entry: SlackAppHealthEntry,
): WorkspaceAppStatus => {
  return WorkspaceAppHealthUtil.getSlackStatus({
    settings: settings(SLACK_SETTINGS),
    entry: entry,
  });
};

const slackAccepted: SlackAppHealthEntry =
  WorkspaceAppHealthUtil.withSlackRequest(SLACK_EMPTY, true, NOW);

// Slack's requests refused for twelve minutes, three times: the signing secret.
const slackRefused: SlackAppHealthEntry = [1, 6, 13].reduce(
  (entry: SlackAppHealthEntry, minutes: number): SlackAppHealthEntry => {
    return WorkspaceAppHealthUtil.withSlackRequest(entry, false, at(minutes));
  },
  slackAccepted,
);

const signal: (
  ...statuses: Array<WorkspaceAppStatus>
) => ServerAlertWorkspaceAppsSignal = (
  ...statuses: Array<WorkspaceAppStatus>
): ServerAlertWorkspaceAppsSignal => {
  return { statuses: statuses };
};

// A failing app that worked, with one problem.
const failingWith: (
  app: WorkspaceApp,
  problem: WorkspaceAppProblem,
) => WorkspaceAppStatus = (
  app: WorkspaceApp,
  problem: WorkspaceAppProblem,
): WorkspaceAppStatus => {
  return {
    app: app,
    state: WorkspaceAppState.Failing,
    failures: [
      {
        problem: problem,
        since: at(60).toISOString(),
        code: "AADSTS7000222",
        error: "The provided client secret keys are expired.",
        setting: null,
      },
    ],
    lastWorkedAt: NOW.toISOString(),
    lastCheckedAt: null,
    checkProblem: null,
  };
};

function answer(): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((sendingChannel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel: sendingChannel,
        state: ServerSendingState.Working,
      } as ServerChannelStatus;
    }),
    globalProbes: null,
  };
}

const EVERYWHERE: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
};

describe("the subjects", () => {
  test("are spelled as ServerAlertSubject spells them, an app each", () => {
    expect(Object.values(WorkspaceAppAlertSubject)).toEqual([
      ServerAlertSubject.SlackApp,
      ServerAlertSubject.MicrosoftTeamsApp,
    ]);
    expect(WorkspaceAppAlerts.getApp(ServerAlertSubject.SlackApp)).toBe(
      WorkspaceApp.Slack,
    );
    expect(
      WorkspaceAppAlerts.getApp(ServerAlertSubject.MicrosoftTeamsApp),
    ).toBe(WorkspaceApp.MicrosoftTeams);

    for (const subject of [
      ServerAlertSubject.Email,
      ServerAlertSubject.CustomChannels,
      "slack",
      "microsoft-teams",
    ]) {
      expect(WorkspaceAppAlerts.getApp(subject)).toBeNull();
    }
  });
});

describe("where an app stands", () => {
  test("failing once an app that worked fails: Entra refusing the Teams app, the bot refusing Teams' tokens, Slack's requests refused", () => {
    const incomingRefused: MicrosoftTeamsAppHealthEntry = [61, 62, 63].reduce(
      (
        entry: MicrosoftTeamsAppHealthEntry,
        minutes: number,
      ): MicrosoftTeamsAppHealthEntry => {
        return WorkspaceAppHealthUtil.withMicrosoftTeamsIncoming(
          entry,
          {
            isAccepted: false,
            problem: WorkspaceAppProblem.BotAppIdMismatch,
            refusal: OTHER_APP_ID,
          },
          at(minutes),
        );
      },
      teamsSignedIn,
    );

    expect(
      WorkspaceAppAlerts.isFailing(
        WorkspaceApp.MicrosoftTeams,
        signal(slack(slackAccepted), teams(expire(teamsSignedIn))),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppAlerts.isFailing(
        WorkspaceApp.MicrosoftTeams,
        signal(teams(incomingRefused)),
      ),
    ).toBe(true);
    expect(
      WorkspaceAppAlerts.isFailing(
        WorkspaceApp.Slack,
        signal(slack(slackRefused), teams(teamsSignedIn)),
      ),
    ).toBe(true);
  });

  test("working while it works", () => {
    expect(
      WorkspaceAppAlerts.isFailing(
        WorkspaceApp.MicrosoftTeams,
        signal(teams(teamsSignedIn)),
      ),
    ).toBe(false);
    expect(
      WorkspaceAppAlerts.isFailing(
        WorkspaceApp.Slack,
        signal(slack(slackAccepted)),
      ),
    ).toBe(false);
  });

  test("nothing to say while not set up, set up in part, not checked yet, never worked with these settings, or not read", () => {
    const notSetUp: WorkspaceAppStatus = WorkspaceAppHealthUtil.getSlackStatus({
      settings: settings(SLACK_SETTINGS, SLACK_SETTINGS),
      entry: SLACK_EMPTY,
    });
    // A setting taken away from an app that worked: Server Setup says which.
    const inPart: WorkspaceAppStatus = teams(teamsSignedIn, [
      "MICROSOFT_TEAMS_APP_TENANT_ID",
    ]);
    // Set up with a secret Entra refuses from the first: never worked.
    const neverWorked: WorkspaceAppStatus = teams(expire(TEAMS_EMPTY));

    expect(notSetUp.state).toBe(WorkspaceAppState.NotSetUp);
    expect(inPart.state).toBe(WorkspaceAppState.Failing);
    expect(neverWorked.state).toBe(WorkspaceAppState.Failing);

    for (const status of [
      notSetUp,
      inPart,
      neverWorked,
      teams(TEAMS_EMPTY),
      slack(SLACK_EMPTY),
    ]) {
      expect(
        WorkspaceAppAlerts.isFailing(status.app, signal(status)),
      ).toBeNull();
    }

    expect(
      WorkspaceAppAlerts.isFailing(
        WorkspaceApp.Slack,
        signal(teams(expire(teamsSignedIn))),
      ),
    ).toBeNull();
    expect(WorkspaceAppAlerts.isFailing(WorkspaceApp.Slack, null)).toBeNull();
    expect(
      WorkspaceAppAlerts.isFailing(WorkspaceApp.MicrosoftTeams, undefined),
    ).toBeNull();
  });
});

describe("the words", () => {
  test("name the app and what was found, never the provider's answer", () => {
    expect(
      WorkspaceAppAlerts.getText({
        app: WorkspaceApp.MicrosoftTeams,
        isFailing: true,
        server: SERVER,
        signal: signal(teams(expire(teamsSignedIn))),
      }),
    ).toEqual({
      title: "The Microsoft Teams app of oneuptime.acme.io stopped working",
      body: "The Microsoft Teams app of oneuptime.acme.io stopped working: its client secret expired. See OneUptime Health in the Admin Dashboard.",
    });
    expect(
      WorkspaceAppAlerts.getText({
        app: WorkspaceApp.Slack,
        isFailing: true,
        server: SERVER,
        signal: signal(slack(slackRefused)),
      }).body,
    ).toBe(
      "The Slack app of oneuptime.acme.io stopped working: Slack's requests do not match its signing secret. See OneUptime Health in the Admin Dashboard.",
    );
  });

  test("working again", () => {
    expect(
      WorkspaceAppAlerts.getText({
        app: WorkspaceApp.Slack,
        isFailing: false,
        server: SERVER,
        signal: signal(slack(slackAccepted)),
      }),
    ).toEqual({
      title: "The Slack app of oneuptime.acme.io works again",
      body: "The Slack app of oneuptime.acme.io works again.",
    });
  });

  test("every problem fits in an SMS, and none says the provider's own words", () => {
    const problems: Array<WorkspaceAppProblem> = Object.values(
      WorkspaceAppProblem,
    ).filter((problem: WorkspaceAppProblem): boolean => {
      return problem !== WorkspaceAppProblem.SettingMissing;
    });

    for (const app of Object.values(WorkspaceApp)) {
      for (const problem of problems) {
        const text: { title: string; body: string } =
          WorkspaceAppAlerts.getText({
            app: app,
            isFailing: true,
            server: SERVER,
            signal: signal(failingWith(app, problem)),
          });

        expect({ problem, length: text.body.length <= 160 }).toEqual({
          problem,
          length: true,
        });
        expect(text.body).toMatch(/stopped working: [^.]+\. See OneUptime/);
        expect(text.body).not.toContain("AADSTS");
        expect(text.body).not.toContain("The provided client secret keys");
      }
    }
  });

  test("a failure with no words of its own, or none read, still says the app stopped", () => {
    expect(
      WorkspaceAppAlerts.getText({
        app: WorkspaceApp.MicrosoftTeams,
        isFailing: true,
        server: SERVER,
        signal: null,
      }).body,
    ).toBe(
      "The Microsoft Teams app of oneuptime.acme.io stopped working. See OneUptime Health in the Admin Dashboard.",
    );
  });
});

describe("as an Outage Notifications subject", () => {
  const plan: (data: {
    state: ServerAlertState;
    workspaceApps: ServerAlertWorkspaceAppsSignal | null;
    now: Date;
    settings?: ServerAlertSettings;
  }) => ServerAlertPlan = (data: {
    state: ServerAlertState;
    workspaceApps: ServerAlertWorkspaceAppsSignal | null;
    now: Date;
    settings?: ServerAlertSettings;
  }): ServerAlertPlan => {
    return ServerAlertsUtil.plan({
      answer: answer(),
      state: data.state,
      settings: data.settings || EVERYWHERE,
      now: data.now,
      clusterSignals: { workspaceApps: data.workspaceApps },
    });
  };

  const ofApps: (plan: ServerAlertPlan) => Array<ServerAlertMessage> = (
    told: ServerAlertPlan,
  ): Array<ServerAlertMessage> => {
    return told.messages.filter((message: ServerAlertMessage): boolean => {
      return (
        message.subject === ServerAlertSubject.SlackApp ||
        message.subject === ServerAlertSubject.MicrosoftTeamsApp
      );
    });
  };

  const working: ServerAlertWorkspaceAppsSignal = signal(
    slack(slackAccepted),
    teams(teamsSignedIn),
  );

  const teamsExpired: ServerAlertWorkspaceAppsSignal = signal(
    slack(slackAccepted),
    teams(expire(teamsSignedIn)),
  );

  test("the first look notes apps that work, and tells one failing already once (#12787)", () => {
    const noted: ServerAlertPlan = plan({
      state: {},
      workspaceApps: working,
      now: NOW,
    });

    expect(ofApps(noted)).toEqual([]);
    expect(noted.state[ServerAlertSubject.SlackApp]?.told).toBe(
      ServerAlertCondition.Working,
    );
    expect(noted.state[ServerAlertSubject.MicrosoftTeamsApp]?.told).toBe(
      ServerAlertCondition.Working,
    );

    expect(
      ofApps(plan({ state: {}, workspaceApps: teamsExpired, now: NOW })),
    ).toEqual([
      {
        subject: ServerAlertSubject.MicrosoftTeamsApp,
        condition: ServerAlertCondition.Failing,
        channels: [
          ServerAlertChannel.Push,
          ServerAlertChannel.SMS,
          ServerAlertChannel.Email,
        ],
      },
    ]);
  });

  test("an app that stops working is told once, and once more on the next look after it works again (#13065)", () => {
    const noted: ServerAlertState = plan({
      state: {},
      workspaceApps: working,
      now: NOW,
    }).state;

    const broke: ServerAlertPlan = plan({
      state: noted,
      workspaceApps: teamsExpired,
      now: at(65),
    });

    expect(
      ofApps(broke).map((message: ServerAlertMessage): string => {
        return `${message.subject} ${message.condition}`;
      }),
    ).toEqual([
      `${ServerAlertSubject.MicrosoftTeamsApp} ${ServerAlertCondition.Failing}`,
    ]);

    const told: ServerAlertState = ServerAlertsUtil.afterSending({
      state: broke.state,
      message: ofApps(broke)[0]!,
      sentThrough: [ServerAlertChannel.Push],
      now: at(65),
    });

    // Failing still: nothing new.
    expect(
      ofApps(plan({ state: told, workspaceApps: teamsExpired, now: at(70) })),
    ).toEqual([]);

    expect(
      ofApps(plan({ state: told, workspaceApps: working, now: at(70) })).map(
        (message: ServerAlertMessage): string => {
          return `${message.subject} ${message.condition}`;
        },
      ),
    ).toEqual([
      `${ServerAlertSubject.MicrosoftTeamsApp} ${ServerAlertCondition.Working}`,
    ]);
  });

  test("an app told failing whose settings change says nothing until it works again: what was told stands", () => {
    const told: ServerAlertState = ServerAlertsUtil.afterSending({
      state: plan({ state: {}, workspaceApps: teamsExpired, now: NOW }).state,
      message: {
        subject: ServerAlertSubject.MicrosoftTeamsApp,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Push],
      },
      sentThrough: [ServerAlertChannel.Push],
      now: NOW,
    });

    // A new secret, not checked yet: neither stopped nor working.
    const untested: ServerAlertPlan = plan({
      state: told,
      workspaceApps: signal(slack(slackAccepted), teams(TEAMS_EMPTY)),
      now: at(30),
    });

    expect(ofApps(untested)).toEqual([]);
    expect(untested.state[ServerAlertSubject.MicrosoftTeamsApp]).toEqual(
      told[ServerAlertSubject.MicrosoftTeamsApp],
    );
  });

  test("a project on this server never carries the Teams app's message, whose pages it stops; it may carry the Slack app's", () => {
    const toProjects: ServerAlertSettings = {
      smsNumber: null,
      isPushOn: false,
      adminNotificationEmail: null,
      destinations: { elsewhere: 0, onThisServer: 1 },
    };

    expect(
      ofApps(
        plan({
          state: {},
          workspaceApps: signal(
            slack(slackRefused),
            teams(expire(teamsSignedIn)),
          ),
          now: NOW,
          settings: toProjects,
        }),
      ),
    ).toEqual([
      {
        subject: ServerAlertSubject.SlackApp,
        condition: ServerAlertCondition.Failing,
        channels: [ServerAlertChannel.Destinations],
      },
    ]);
  });
});
