import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
} from "../../../Types/ServerSending/ServerSendingStatus";
import ServerSetupChecklistUtil, {
  ServerSetupCheckId,
  ServerSetupChecklistAnswer,
  ServerSetupFacts,
} from "../../../Types/ServerSetup/ServerSetupChecklist";
import WorkspaceAppHealthUtil, {
  MicrosoftTeamsAppHealthEntry,
  SlackAppHealthEntry,
  WORKSPACE_APP_SETTING_NAMES,
  WorkspaceApp,
  WorkspaceAppSetting,
  WorkspaceAppStatus,
} from "../../../Types/Workspace/WorkspaceAppHealth";
import { describe, expect, test } from "@jest/globals";

/*
 * THE SLACK AND MICROSOFT TEAMS APPS THE SERVER RUNS WITH, ON ONEUPTIME
 * HEALTH (#12944).
 *
 * When the Teams app's client secret expired, or Slack's requests stopped
 * matching SLACK_APP_SIGNING_SECRET, every project's Slack or Teams stopped
 * working at once and only the server's log said why. OneUptime Health -
 * and so `npm run doctor` - now says each problem in its own words, since
 * when, with Entra's code, the fix and the app's guide:
 *
 *   - worth a look, never something to fix: the apps are optional;
 *   - one finding a problem, and not the setup check's own finding again;
 *   - gone once the app works with the settings it runs with.
 */

const EARLIER: string = "2026-11-10T09:30:00.000Z";
const SINCE: Date = new Date("2026-12-04T08:12:00.000Z");

function minutesAfter(date: Date, minutes: number): Date {
  return new Date(date.getTime() + minutes * 60 * 1000);
}

function channel(name: ServerSendingChannel): ServerChannelStatus {
  return {
    channel: name,
    state: ServerSendingState.Working,
    hasWorked: true,
    lastWorkedAt: EARLIER,
    failingSince: null,
    lastFailure: null,
    setUpProblem: null,
  };
}

// Every setting of the app set, or only the ones named.
function settings(
  app: WorkspaceApp,
  set: ReadonlyArray<string> = WORKSPACE_APP_SETTING_NAMES[app],
): Array<WorkspaceAppSetting> {
  return WORKSPACE_APP_SETTING_NAMES[app].map(
    (name: string): WorkspaceAppSetting => {
      return { name: name, isSet: set.includes(name) };
    },
  );
}

// What MSAL throws when Microsoft Entra ID refuses an expired client secret.
const EXPIRED_SECRET_ERROR: Record<string, string> = {
  name: "ServerError",
  errorCode: "invalid_client",
  errorMessage:
    "AADSTS7000222: The provided client secret keys for app 'a1b2c3d4-0000-4000-8000-000000000001' are expired. Visit the Azure portal to create new keys for your app: https://aka.ms/NewClientSecret, or consider using certificate credentials for added security: https://aka.ms/certCreds. Trace ID: 0a1b2c3d-0000-4000-8000-000000000002 Correlation ID: 0a1b2c3d-0000-4000-8000-000000000003 Timestamp: 2026-12-04 08:12:00Z",
};

function teamsRefused(): WorkspaceAppStatus {
  const entry: MicrosoftTeamsAppHealthEntry =
    WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
      {
        isSignedIn: false,
        error: WorkspaceAppHealthUtil.readEntraError(EXPIRED_SECRET_ERROR),
      },
      SINCE,
    );

  return WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
    settings: settings(WorkspaceApp.MicrosoftTeams),
    entry: entry,
  });
}

function teamsSignedInAgain(): WorkspaceAppStatus {
  const refused: MicrosoftTeamsAppHealthEntry =
    WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
      {
        isSignedIn: false,
        error: WorkspaceAppHealthUtil.readEntraError(EXPIRED_SECRET_ERROR),
      },
      SINCE,
    );

  return WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
    settings: settings(WorkspaceApp.MicrosoftTeams),
    entry: WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      refused,
      { isSignedIn: true },
      minutesAfter(SINCE, 60),
    ),
  });
}

// Slack's requests refused for their signature, a refusal every five minutes for `minutes`.
function slackRefusedFor(minutes: number): WorkspaceAppStatus {
  let entry: SlackAppHealthEntry = WorkspaceAppHealthUtil.readSlackEntry(null);

  for (let at: number = 0; at <= minutes; at += 5) {
    entry = WorkspaceAppHealthUtil.withSlackRequest(
      entry,
      false,
      minutesAfter(SINCE, at),
    );
  }

  return WorkspaceAppHealthUtil.getSlackStatus({
    settings: settings(WorkspaceApp.Slack),
    entry: entry,
  });
}

function slackPartlySetUp(): WorkspaceAppStatus {
  return WorkspaceAppHealthUtil.getSlackStatus({
    settings: settings(WorkspaceApp.Slack, ["SLACK_APP_CLIENT_ID"]),
    entry: WorkspaceAppHealthUtil.readSlackEntry(null),
  });
}

function notSetUp(app: WorkspaceApp): WorkspaceAppStatus {
  return app === WorkspaceApp.Slack
    ? WorkspaceAppHealthUtil.getSlackStatus({
        settings: settings(app, []),
        entry: WorkspaceAppHealthUtil.readSlackEntry(null),
      })
    : WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
        settings: settings(app, []),
        entry: WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
      });
}

function checklist(
  workspaceApps: Array<WorkspaceAppStatus>,
): ServerSetupChecklistAnswer {
  const facts: ServerSetupFacts = {
    isHttpsSetUp: true,
    areSignupsClosed: true,
    email: channel(ServerSendingChannel.Email),
    sms: channel(ServerSendingChannel.SMS),
    call: channel(ServerSendingChannel.Call),
    emailSentThrough: "smtp.example.com",
    smsSentThrough: "Twilio",
    callSentThrough: "Twilio",
    globalProbes: { total: 1, reporting: 1 },
    updateChecks: {
      isDisabled: false,
      lastCheckedAt: EARLIER,
      lastFailure: null,
    },
    lastBackup: { succeeded: true, finishedAt: EARLIER, error: null },
    hasScheduledBackups: true,
    isBrowserPushSetUp: true,
    workspaceApps: workspaceApps,
    hasAiProvider: true,
    hasSingleSignOn: true,
    choices: { choices: {}, hiddenBy: {} },
  };

  return ServerSetupChecklistUtil.getAnswer({
    facts: facts,
    readerUserId: null,
  });
}

function facts(
  workspaceApps: Array<WorkspaceAppStatus>,
): InstallationHealthFacts {
  return {
    isPostgresConnected: true,
    isClickhouseConnected: true,
    isValkeyConnected: true,
    migrations: { pending: 0, failure: null },
    clickhouseDisks: [],
    queues: [],
    version: {
      current: "18.1.0",
      latest: null,
      isUpdateAvailable: false,
      isUpdateCheckDisabled: false,
    },
    serverSetup: checklist(workspaceApps),
  };
}

function findings(
  workspaceApps: Array<WorkspaceAppStatus>,
): Array<InstallationHealthFinding> {
  return InstallationHealthUtil.evaluate(facts(workspaceApps));
}

// The one finding OneUptime Health has.
function only(
  workspaceApps: Array<WorkspaceAppStatus>,
): InstallationHealthFinding {
  const said: Array<InstallationHealthFinding> = findings(workspaceApps);

  expect(said).toHaveLength(1);

  return said[0]!;
}

describe("the Microsoft Teams app this server runs with", () => {
  test("an expired client secret is worth a look: since when, Entra's code, the fix and the guide", () => {
    const finding: InstallationHealthFinding = only([
      notSetUp(WorkspaceApp.Slack),
      teamsRefused(),
    ]);

    expect(finding).toMatchObject({
      id: `${InstallationHealthFindingId.WorkspaceAppFailing}-microsoft-teams-secret-expired`,
      level: InstallationHealthLevel.Warn,
      title: "Microsoft Teams",
      times: { since: SINCE.toISOString() },
      adminPath: null,
      guidePath:
        "/docs/self-hosted/microsoft-teams-integration#when-oneuptime-health-says-the-microsoft-teams-app-does-not-work",
      sentence:
        "The Microsoft Teams app's client secret has expired: Microsoft Entra ID has refused it since 2026-12-04 08:12 UTC (AADSTS7000222), so OneUptime cannot post to Microsoft Teams in any project.",
      fixSentence:
        "Create a new client secret under Certificates & secrets of the app's registration in Microsoft Entra ID, set MICROSOFT_TEAMS_APP_CLIENT_SECRET (Helm: microsoftTeamsApp.clientSecret) to its value, then restart OneUptime.",
    });
  });

  test("Entra's first sentence only: never its trace or correlation ID", () => {
    const finding: InstallationHealthFinding = only([
      notSetUp(WorkspaceApp.Slack),
      teamsRefused(),
    ]);
    const said: string = JSON.stringify(finding);

    expect(finding.values["error"]).toBe(
      "AADSTS7000222: The provided client secret keys for app 'a1b2c3d4-0000-4000-8000-000000000001' are expired.",
    );
    expect(said).not.toContain("Trace ID");
    expect(said).not.toContain("0a1b2c3d-0000-4000-8000-000000000002");
    expect(said).not.toContain("0a1b2c3d-0000-4000-8000-000000000003");
  });

  test("gone at the next sign-in that works", () => {
    expect(
      findings([notSetUp(WorkspaceApp.Slack), teamsSignedInAgain()]),
    ).toEqual([]);
  });
});

describe("the Slack app this server runs with", () => {
  test("a wrong signing secret is worth a look once Slack's requests have been refused for 10 minutes", () => {
    expect(
      findings([slackRefusedFor(5), notSetUp(WorkspaceApp.MicrosoftTeams)]),
    ).toEqual([]);

    const finding: InstallationHealthFinding = only([
      slackRefusedFor(10),
      notSetUp(WorkspaceApp.MicrosoftTeams),
    ]);

    expect(finding).toMatchObject({
      id: `${InstallationHealthFindingId.WorkspaceAppFailing}-slack-signing-secret-refused`,
      level: InstallationHealthLevel.Warn,
      title: "Slack",
      guidePath:
        "/docs/self-hosted/slack-integration#when-oneuptime-health-says-the-slack-app-does-not-work",
      sentence:
        "OneUptime has refused Slack's requests since 2026-12-04 08:12 UTC: their signature does not match SLACK_APP_SIGNING_SECRET, so buttons, slash commands and events from Slack do nothing in any project.",
      fixSentence:
        "Set SLACK_APP_SIGNING_SECRET (Helm: slackApp.signingSecret) to the Signing Secret under Basic Information on your Slack app's page at api.slack.com, then restart OneUptime.",
    });
  });

  test("set up in part: the settings that are not set, by name", () => {
    const finding: InstallationHealthFinding = only([
      slackPartlySetUp(),
      notSetUp(WorkspaceApp.MicrosoftTeams),
    ]);

    expect(finding).toMatchObject({
      id: `${InstallationHealthFindingId.WorkspaceAppFailing}-slack-setting-missing`,
      level: InstallationHealthLevel.Warn,
      sentence:
        "The Slack app is only partly set up, so it does not fully work in any project. Not set: SLACK_APP_CLIENT_SECRET, SLACK_APP_SIGNING_SECRET.",
      fixSentence:
        "Set SLACK_APP_CLIENT_SECRET, SLACK_APP_SIGNING_SECRET in config.env or your Helm values, then restart OneUptime.",
    });
  });
});

describe("both apps", () => {
  test("one finding a problem, and never the setup check's own finding too", () => {
    const said: Array<InstallationHealthFinding> = findings([
      slackRefusedFor(15),
      teamsRefused(),
    ]);

    expect(
      said.map((finding: InstallationHealthFinding): string => {
        return finding.id;
      }),
    ).toEqual([
      `${InstallationHealthFindingId.WorkspaceAppFailing}-slack-signing-secret-refused`,
      `${InstallationHealthFindingId.WorkspaceAppFailing}-microsoft-teams-secret-expired`,
    ]);
    expect(
      said.some((finding: InstallationHealthFinding): boolean => {
        return finding.id.includes(ServerSetupCheckId.SlackAndMicrosoftTeams);
      }),
    ).toBe(false);
  });

  test("neither set up, or a server that says nothing of them: nothing to say", () => {
    expect(
      findings([
        notSetUp(WorkspaceApp.Slack),
        notSetUp(WorkspaceApp.MicrosoftTeams),
      ]),
    ).toEqual([]);
    expect(findings([])).toEqual([]);
    expect(
      InstallationHealthUtil.evaluate({
        ...facts([teamsRefused()]),
        serverSetup: null,
      }),
    ).toEqual([]);
  });
});
