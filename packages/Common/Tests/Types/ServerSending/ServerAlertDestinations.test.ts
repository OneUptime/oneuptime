import ServerAlertDestinationsUtil, {
  MAX_SERVER_ALERT_DESTINATIONS,
  SERVER_ALERT_DESTINATION_PROBLEMS,
  ServerAlertDestination,
  ServerAlertDestinationKind,
  ServerAlertDestinationRegion,
  ServerAlertDestinationRow,
} from "../../../Types/ServerSending/ServerAlertDestinations";
import ServerAlertsUtil, {
  ServerAlertChannel,
  ServerAlertSettings,
  ServerAlertSubject,
  getServerAlertSettings,
} from "../../../Types/ServerSending/ServerAlerts";
import ServerAlertReachUtil from "../../../Types/ServerSending/ServerAlertReach";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * WHERE OUTAGE NOTIFICATIONS GO BESIDE THE MASTER ADMINS (#12789).
 *
 * The alert destinations master admins add under Outage Notifications: a
 * webhook with a shared secret, Slack, Microsoft Teams, PagerDuty,
 * Opsgenie, another OneUptime with a project API key, or a project on
 * this server. Each is read strictly, refused with why in the card's
 * words, shown without its secret or key, and is one channel of the
 * alerts - never for what would stop it: a project on this server pages
 * its on-call through this server's own channels.
 */

const NOW: Date = new Date("2026-12-05T10:00:00.000Z");
const PROJECT_ID: string = "9b5a7a7e-6c2f-4f39-a0f4-0d5c0a2f3e11";
const API_KEY: string = "5d0c5a63-6a3e-4c6e-9df1-2f0f1b7f5e42";
const POLICY_ID: string = "0f4f3c2e-1d3b-4c5a-8e7f-6a5b4c3d2e1f";
const SLACK_URL: string =
  "https://hooks.slack.com/services/T000/B000/XXXXXXXXXXXXXXXXXXXXXXXX";

const fromInput: (input: unknown) => ServerAlertDestination | null = (
  input: unknown,
): ServerAlertDestination | null => {
  return ServerAlertDestinationsUtil.fromInput({
    input: input,
    id: "destination-1",
    now: NOW,
  });
};

const problemOf: (input: unknown) => string | null = (
  input: unknown,
): string | null => {
  return ServerAlertDestinationsUtil.getProblem(fromInput(input));
};

const WEBHOOK: ServerAlertDestination = {
  id: "webhook",
  kind: ServerAlertDestinationKind.Webhook,
  name: "Ops webhook",
  url: "https://hooks.example.test/oneuptime?token=abc",
  secret: "a-shared-secret-of-enough-length",
  addedAt: NOW.toISOString(),
};

const LOCAL_PROJECT: ServerAlertDestination = {
  id: "local",
  kind: ServerAlertDestinationKind.ProjectOnThisServer,
  name: "Platform project",
  projectId: PROJECT_ID,
  addedAt: NOW.toISOString(),
};

const PAGERDUTY: ServerAlertDestination = {
  id: "pagerduty",
  kind: ServerAlertDestinationKind.PagerDuty,
  name: "Platform rota",
  key: "R0UTINGKEY0123456789abcdefABCDEF",
  region: ServerAlertDestinationRegion.EU,
  addedAt: NOW.toISOString(),
};

function standing(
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
    globalProbes: { total: 2, reporting: 2 },
  };
}

describe("a destination, from what a master admin sent", () => {
  test("a webhook keeps its address and its secret, and nothing of another kind", () => {
    expect(
      fromInput({
        kind: "webhook",
        name: "  Ops webhook ",
        url: " https://hooks.example.test/oneuptime ",
        secret: "a-shared-secret-of-enough-length",
        key: "left out",
        projectId: PROJECT_ID,
      }),
    ).toEqual({
      id: "destination-1",
      kind: ServerAlertDestinationKind.Webhook,
      name: "Ops webhook",
      url: "https://hooks.example.test/oneuptime",
      secret: "a-shared-secret-of-enough-length",
      addedAt: NOW.toISOString(),
    });
  });

  test("PagerDuty and Opsgenie keep a key and a region, the US when none is given", () => {
    expect(
      fromInput({ kind: "pagerDuty", name: "Rota", key: "k".repeat(32) }),
    ).toMatchObject({ key: "k".repeat(32), region: "us" });
    expect(
      fromInput({
        kind: "opsgenie",
        name: "Rota",
        key: API_KEY,
        region: "eu",
      }),
    ).toMatchObject({ key: API_KEY, region: "eu" });
  });

  test("another OneUptime keeps its address without a trailing slash, its key and an on-call policy", () => {
    expect(
      fromInput({
        kind: "remoteOneUptime",
        name: "Cloud",
        url: "https://oneuptime.com/",
        key: API_KEY,
        onCallPolicyId: POLICY_ID,
      }),
    ).toEqual({
      id: "destination-1",
      kind: ServerAlertDestinationKind.RemoteOneUptime,
      name: "Cloud",
      url: "https://oneuptime.com",
      key: API_KEY,
      onCallPolicyId: POLICY_ID,
      addedAt: NOW.toISOString(),
    });
  });

  test("an unknown kind is no destination", () => {
    expect(fromInput({ kind: "carrier-pigeon", name: "Coo" })).toBeNull();
    expect(problemOf({ kind: "carrier-pigeon", name: "Coo" })).toBe(
      SERVER_ALERT_DESTINATION_PROBLEMS.kind,
    );
    expect(problemOf(null)).toBe(SERVER_ALERT_DESTINATION_PROBLEMS.kind);
  });
});

describe("what is refused, in the card's words", () => {
  test.each([
    [
      "no name",
      {
        kind: "webhook",
        name: " ",
        url: "https://a.test",
        secret: "s".repeat(16),
      },
      SERVER_ALERT_DESTINATION_PROBLEMS.name,
    ],
    [
      "a name over 100 characters",
      {
        kind: "webhook",
        name: "n".repeat(101),
        url: "https://a.test",
        secret: "s".repeat(16),
      },
      SERVER_ALERT_DESTINATION_PROBLEMS.name,
    ],
    [
      "a webhook that is no web address",
      {
        kind: "webhook",
        name: "Hook",
        url: "ftp://a.test",
        secret: "s".repeat(16),
      },
      SERVER_ALERT_DESTINATION_PROBLEMS.url,
    ],
    [
      "a webhook's secret under 16 characters",
      { kind: "webhook", name: "Hook", url: "https://a.test", secret: "short" },
      SERVER_ALERT_DESTINATION_PROBLEMS.secret,
    ],
    [
      "a Slack address that is not Slack's",
      { kind: "slack", name: "Chat", url: "https://example.test/services/x" },
      SERVER_ALERT_DESTINATION_PROBLEMS.slackUrl,
    ],
    [
      "a Teams address that is not https",
      { kind: "microsoftTeams", name: "Chat", url: "http://example.test/hook" },
      SERVER_ALERT_DESTINATION_PROBLEMS.teamsUrl,
    ],
    [
      "a PagerDuty key that is too short",
      { kind: "pagerDuty", name: "Rota", key: "short" },
      SERVER_ALERT_DESTINATION_PROBLEMS.key,
    ],
    [
      "another OneUptime's key that is not an API key",
      {
        kind: "remoteOneUptime",
        name: "Cloud",
        url: "https://oneuptime.com",
        key: "not-a-key",
      },
      SERVER_ALERT_DESTINATION_PROBLEMS.apiKey,
    ],
    [
      "an on-call policy that is not an ID",
      {
        kind: "remoteOneUptime",
        name: "Cloud",
        url: "https://oneuptime.com",
        key: API_KEY,
        onCallPolicyId: "Platform on-call",
      },
      SERVER_ALERT_DESTINATION_PROBLEMS.onCallPolicy,
    ],
    [
      "a project that is not an ID",
      { kind: "projectOnThisServer", name: "Platform", projectId: "platform" },
      SERVER_ALERT_DESTINATION_PROBLEMS.project,
    ],
  ])("%s", (_name: string, input: unknown, problem: string) => {
    expect(problemOf(input)).toBe(problem);
  });

  test.each([
    [
      {
        kind: "webhook",
        name: "Hook",
        url: "http://10.0.0.5:8080/hook",
        secret: "s".repeat(16),
      },
    ],
    [{ kind: "slack", name: "Chat", url: SLACK_URL }],
    [
      {
        kind: "microsoftTeams",
        name: "Chat",
        url: "https://acme.webhook.office.com/webhookb2/x",
      },
    ],
    [
      {
        kind: "pagerDuty",
        name: "Rota",
        key: "R0UTINGKEY0123456789abcdefABCDEF",
      },
    ],
    [{ kind: "opsgenie", name: "Rota", key: API_KEY, region: "eu" }],
    [
      {
        kind: "remoteOneUptime",
        name: "Cloud",
        url: "https://oneuptime.com",
        key: API_KEY,
      },
    ],
    [
      {
        kind: "projectOnThisServer",
        name: "Platform",
        projectId: PROJECT_ID,
        onCallPolicyId: POLICY_ID,
      },
    ],
  ])("%j is kept", (input: unknown) => {
    expect(problemOf(input)).toBeNull();
  });
});

describe("the destinations kept", () => {
  test("are read strictly: one that is not whole is left out, an id is kept once, and at most ten", () => {
    const many: Array<ServerAlertDestination> = Array.from(
      { length: MAX_SERVER_ALERT_DESTINATIONS + 2 },
      (_value: unknown, index: number): ServerAlertDestination => {
        return { ...WEBHOOK, id: `webhook-${index}` };
      },
    );

    expect(
      ServerAlertDestinationsUtil.read(
        ServerAlertDestinationsUtil.toStored(many),
      ),
    ).toHaveLength(MAX_SERVER_ALERT_DESTINATIONS);

    expect(
      ServerAlertDestinationsUtil.read(
        JSON.stringify([
          WEBHOOK,
          { ...WEBHOOK, name: "The same id twice" },
          { ...WEBHOOK, id: "" },
          { ...WEBHOOK, id: "unknown", kind: "fax" },
          "not a destination",
        ]),
      ),
    ).toEqual([WEBHOOK]);

    expect(ServerAlertDestinationsUtil.read("not JSON")).toEqual([]);
    expect(ServerAlertDestinationsUtil.read(undefined)).toEqual([]);
    expect(ServerAlertDestinationsUtil.read({ id: "x" })).toEqual([]);
  });

  test("are shown without a secret, a key or more of an address than a log keeps", () => {
    const rows: Array<ServerAlertDestinationRow> = [
      WEBHOOK,
      PAGERDUTY,
      LOCAL_PROJECT,
    ].map((destination: ServerAlertDestination): ServerAlertDestinationRow => {
      return ServerAlertDestinationsUtil.toRow(destination);
    });

    const shown: string = JSON.stringify(rows);

    expect(shown).not.toContain(WEBHOOK.secret);
    expect(shown).not.toContain("token=abc");
    expect(shown).not.toContain(PAGERDUTY.key);
    expect(rows[0]).toMatchObject({
      id: "webhook",
      kind: ServerAlertDestinationKind.Webhook,
      name: "Ops webhook",
    });
    expect(rows[0]!.target.startsWith("https://hooks.example.test")).toBe(true);
    expect(rows[1]!.target.startsWith("https://events.eu.pagerduty.com")).toBe(
      true,
    );
    expect(rows[2]!.target).toBe(PROJECT_ID);

    // As the Admin Dashboard reads them back.
    expect(
      ServerAlertDestinationsUtil.parseRows(
        JSON.parse(JSON.stringify({ destinations: rows })),
      ),
    ).toEqual(rows);
    expect(
      ServerAlertDestinationsUtil.parseRows({
        destinations: [{ id: 1 }, { id: "x", kind: "fax", name: "y" }],
      }),
    ).toEqual([]);
  });

  test("a test's answer is read strictly", () => {
    expect(
      ServerAlertDestinationsUtil.parseTestResult({ took: true, said: null }),
    ).toEqual({ took: true, said: null });
    expect(
      ServerAlertDestinationsUtil.parseTestResult({
        took: "yes",
        said: "The receiver answered 404.",
      }),
    ).toEqual({ took: false, said: "The receiver answered 404." });
    expect(ServerAlertDestinationsUtil.parseTestResult(null)).toEqual({
      took: false,
      said: null,
    });
  });

  test("what each has open is read for those kept: one removed is forgotten", () => {
    expect(
      ServerAlertDestinationsUtil.readState({
        value: {
          webhook: { "outage:email": { openedAt: NOW.toISOString() } },
          local: {
            "migration-failed": {
              openedAt: NOW.toISOString(),
              alertId: "alert-1",
              isResolvePending: true,
            },
            broken: { openedAt: "not a time" },
          },
          removed: { "outage:sms": { openedAt: NOW.toISOString() } },
        },
        destinations: [WEBHOOK, LOCAL_PROJECT],
      }),
    ).toEqual({
      webhook: { "outage:email": { openedAt: NOW.toISOString() } },
      local: {
        "migration-failed": {
          openedAt: NOW.toISOString(),
          alertId: "alert-1",
          isResolvePending: true,
        },
      },
    });
  });
});

describe("as a channel of the alerts", () => {
  const NOWHERE_ELSE: ServerAlertSettings = {
    smsNumber: null,
    isPushOn: false,
    adminNotificationEmail: null,
    isMasterAdminsFallbackOn: true,
  };

  test("a destination elsewhere carries every subject, before the master admins' own email", () => {
    const settings: ServerAlertSettings = {
      ...NOWHERE_ELSE,
      destinations: ServerAlertDestinationsUtil.getReachOf([WEBHOOK]),
    };

    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.Email,
        standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
        settings,
      ),
    ).toEqual([ServerAlertChannel.Destinations]);
    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.HealthFindings,
        standing(),
        settings,
      ),
    ).toEqual([
      ServerAlertChannel.Destinations,
      ServerAlertChannel.MasterAdmins,
    ]);
  });

  test("a project on this server never carries what stops it paging", () => {
    const settings: ServerAlertSettings = {
      ...NOWHERE_ELSE,
      destinations: ServerAlertDestinationsUtil.getReachOf([LOCAL_PROJECT]),
    };

    for (const subject of [
      ServerAlertSubject.Email,
      ServerAlertSubject.SMS,
      ServerAlertSubject.Push,
      ServerAlertSubject.BackgroundWork,
      ServerAlertSubject.PostgresConnections,
    ]) {
      expect([
        subject,
        ServerAlertsUtil.getChannels(subject, standing(), settings).includes(
          ServerAlertChannel.Destinations,
        ),
      ]).toEqual([subject, false]);
      expect(ServerAlertDestinationsUtil.canCarry(LOCAL_PROJECT, subject)).toBe(
        false,
      );
      expect(ServerAlertDestinationsUtil.canCarry(WEBHOOK, subject)).toBe(true);
    }

    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.HealthFindings,
        standing(),
        settings,
      ),
    ).toContain(ServerAlertChannel.Destinations);
    expect(
      ServerAlertDestinationsUtil.canCarry(
        LOCAL_PROJECT,
        ServerAlertSubject.HealthFindings,
      ),
    ).toBe(true);
  });

  test("none added: the channels are as they were", () => {
    expect(ServerAlertDestinationsUtil.getReachOf([])).toBeUndefined();
    expect(
      ServerAlertDestinationsUtil.getReach([WEBHOOK, PAGERDUTY, LOCAL_PROJECT]),
    ).toEqual({ elsewhere: 2, onThisServer: 1 });
    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.HealthFindings,
        standing(),
        NOWHERE_ELSE,
      ),
    ).toEqual([ServerAlertChannel.MasterAdmins]);
  });

  test("they carry the alerts on OneUptime Cloud too, where nothing else is chosen", () => {
    const settings: ServerAlertSettings = getServerAlertSettings({
      smsNumber: null,
      isPushOn: null,
      adminNotificationEmail: null,
      isBillingEnabled: true,
      destinations: { elsewhere: 1, onThisServer: 0 },
    });

    expect(
      ServerAlertsUtil.getChannels(
        ServerAlertSubject.HealthFindings,
        standing(),
        settings,
      ),
    ).toEqual([ServerAlertChannel.Destinations]);
  });

  test("a destination elsewhere reaches someone when this server's email fails", () => {
    const reachesWhenEmailFails: (destinations: {
      elsewhere: number;
      onThisServer: number;
    }) => boolean = (destinations: {
      elsewhere: number;
      onThisServer: number;
    }): boolean => {
      return ServerAlertReachUtil.getReach({
        settings: {
          smsNumber: null,
          isPushOn: false,
          adminNotificationEmail: null,
          isMasterAdminsFallbackOn: true,
          destinations: destinations,
        },
        answer: standing({
          [ServerSendingChannel.Email]: ServerSendingState.Failing,
        }),
        masterAdmins: 1,
        masterAdminsWithDevices: 0,
        devices: 0,
      }).reachesWhenEmailFails;
    };

    expect(reachesWhenEmailFails({ elsewhere: 1, onThisServer: 0 })).toBe(true);
    // A project on this server pages through this server's email too.
    expect(reachesWhenEmailFails({ elsewhere: 0, onThisServer: 1 })).toBe(
      false,
    );
  });

  test("opens incidents that a clear resolves: PagerDuty, Opsgenie and OneUptime projects", () => {
    expect(ServerAlertDestinationsUtil.opensIncidents(PAGERDUTY)).toBe(true);
    expect(ServerAlertDestinationsUtil.opensIncidents(LOCAL_PROJECT)).toBe(
      true,
    );
    expect(ServerAlertDestinationsUtil.opensIncidents(WEBHOOK)).toBe(false);
  });
});
