import {
  ServerAlertSenders,
  tellMasterAdmins,
} from "../../FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import UserPushService from "Common/Server/Services/UserPushService";
import UserService from "Common/Server/Services/UserService";
import SafeWebhookRequest, {
  WebhookTarget,
} from "Common/Server/Utils/SafeWebhookRequest";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import CustomChannelHealthReader from "Common/Server/Utils/Notification/CustomChannelHealthReader";
import CapacityEmailCoverage from "Common/Server/Utils/ServerAlerts/CapacityEmailCoverage";
import BackupsAlertReader from "Common/Server/Utils/ServerAlerts/BackupsAlertReader";
import FindingAlertsReader from "Common/Server/Utils/ServerAlerts/FindingAlertsReader";
import ServerAlertDestinationPost from "Common/Server/Utils/ServerAlerts/ServerAlertDestinationPost";
import { getServerAlertOneUptimeTarget } from "Common/Server/Utils/ServerAlerts/ServerAlertOneUptimeProject";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import User from "Common/Models/DatabaseModels/User";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import Email from "Common/Types/Email";
import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import { ServerAlertDestinationEvent } from "Common/Types/ServerSending/ServerAlertDestinationEvents";
import ServerAlertDestinationsUtil, {
  SERVER_ALERT_DESTINATIONS_STATE_KEY,
  ServerAlertDestination,
  ServerAlertDestinationKind,
} from "Common/Types/ServerSending/ServerAlertDestinations";
import { SERVER_ALERT_MIN_INTERVAL_MS } from "Common/Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "Common/Types/ServerSending/ServerSendingStatus";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import crypto from "crypto";

/*
 * OUTAGE NOTIFICATIONS TO THE ALERT DESTINATIONS, AS THE JOB SENDS THEM
 * (#12789).
 *
 * The job decides once what to tell - a subject that stops or works again,
 * a finding to fix that opens or clears - and the alert destinations are
 * one of the channels it goes through: every destination is sent it. A
 * webhook gets each event, signed with its secret; PagerDuty an incident,
 * resolved when it clears; a OneUptime project an alert, resolved when it
 * clears. A project on this server is never told what stops it paging. A
 * destination that refuses keeps no other from being told, and a resolve
 * it did not take is tried again on the next look. Where the destinations
 * took the message, the master admins' own email is not sent.
 *
 * The database, where the server stands and the receivers are stood in for.
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    Host: "oneuptime.acme.io",
    HttpProtocol: "https://",
    IsBillingEnabled: false,
  };
});

jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return { __esModule: true, default: jest.fn() };
});

jest.mock(
  "../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock",
  () => {
    return {
      __esModule: true,
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES: 15,
      INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS: 1200,
      runWithInstanceHealthLease: jest.fn(
        async (data: { run: () => Promise<void> }): Promise<void> => {
          await data.run();
        },
      ),
    };
  },
);

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneById: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/ServerSending/ServerSendingStatus", () => {
  return { __esModule: true, default: { getAnswer: jest.fn() } };
});

jest.mock("Common/Server/Utils/Probe/GlobalProbesBehind", () => {
  return {
    __esModule: true,
    default: {
      read: jest.fn(),
      getAlarmEntries: jest.fn((): Array<unknown> => {
        return [];
      }),
      getAlarmText: jest.fn((): string => {
        return "";
      }),
    },
  };
});

jest.mock("Common/Server/Services/UserService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/UserPushService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/PushNotificationService", () => {
  return { __esModule: true, default: { sendPushNotification: jest.fn() } };
});

jest.mock("Common/Server/Utils/Notification/CustomChannelHealthReader", () => {
  return { __esModule: true, default: { readChannelsThatAreOn: jest.fn() } };
});

jest.mock("Common/Server/Utils/ServerAlerts/FindingAlertsReader", () => {
  return { __esModule: true, default: { readPeriods: jest.fn() } };
});

jest.mock("Common/Server/Utils/ServerAlerts/BackupsAlertReader", () => {
  return {
    __esModule: true,
    BACKUPS_ALERT_SELECT: {},
    default: { read: jest.fn() },
  };
});

// A OneUptime project: an alert opened and resolved, as its API answers.
jest.mock(
  "Common/Server/Utils/ServerAlerts/ServerAlertOneUptimeProject",
  () => {
    return { __esModule: true, getServerAlertOneUptimeTarget: jest.fn() };
  },
);

jest.mock("Common/Server/Utils/Logger");

const findOneById: jest.Mock =
  GlobalConfigService.findOneById as unknown as jest.Mock;
const updateOneById: jest.Mock =
  GlobalConfigService.updateOneById as unknown as jest.Mock;
const getAnswer: jest.Mock =
  ServerSendingStatus.getAnswer as unknown as jest.Mock;
const readFindingPeriods: jest.Mock =
  FindingAlertsReader.readPeriods as unknown as jest.Mock;

const NOW: Date = new Date("2026-12-05T10:00:00.000Z");
const OPENED_AT: string = "2026-12-05T09:30:00.000Z";
const SECRET: string = "a-shared-secret-of-enough-length";

const later: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() + minutes * 60 * 1000);
};

const WEBHOOK: ServerAlertDestination = {
  id: "webhook",
  kind: ServerAlertDestinationKind.Webhook,
  name: "Ops webhook",
  url: "https://hooks.example.test/oneuptime",
  secret: SECRET,
  addedAt: NOW.toISOString(),
};

const PAGERDUTY: ServerAlertDestination = {
  id: "pagerduty",
  kind: ServerAlertDestinationKind.PagerDuty,
  name: "Platform rota",
  key: "R0UTINGKEY0123456789abcdefABCDEF",
  addedAt: NOW.toISOString(),
};

const CLOUD_PROJECT: ServerAlertDestination = {
  id: "cloud",
  kind: ServerAlertDestinationKind.RemoteOneUptime,
  name: "OneUptime Cloud",
  url: "https://oneuptime.com",
  key: "5d0c5a63-6a3e-4c6e-9df1-2f0f1b7f5e42",
  addedAt: NOW.toISOString(),
};

const LOCAL_PROJECT: ServerAlertDestination = {
  id: "local",
  kind: ServerAlertDestinationKind.ProjectOnThisServer,
  name: "Platform project",
  projectId: "9b5a7a7e-6c2f-4f39-a0f4-0d5c0a2f3e11",
  addedAt: NOW.toISOString(),
};

interface Posted {
  url: string;
  body: JSONObject;
  headers: Record<string, string>;
}

let posted: Array<Posted>;
// The hosts that answer 503 to everything.
let refusingHosts: Set<string>;
let emailed: Array<string>;
let alertOpens: Array<string>;
let alertResolves: Array<string>;

let stored: {
  serverAlertPhoneNumber: Phone | undefined;
  isServerAlertPushOn: boolean | undefined;
  adminNotificationEmail: Email | undefined;
  serverAlertState: JSONObject | undefined;
  serverAlertDestinations: string | undefined;
};

const senders: ServerAlertSenders = {
  push: async (): Promise<boolean> => {
    return false;
  },
  sms: async (): Promise<boolean> => {
    return false;
  },
  email: async (data: { to: Email }): Promise<boolean> => {
    emailed.push(data.to.toString());
    return true;
  },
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

function migrationFailed(
  seenAt: Date,
  closedAt?: Date | undefined,
): InstallationHealthHistoryPeriod {
  const finding: InstallationHealthFinding = {
    id: "migration-failed",
    level: InstallationHealthLevel.Fix,
    title: "Database migrations",
    words: "",
    fix: null,
    values: {},
    adminPath: "/admin/settings/migrations",
    guidePath: null,
    sentence:
      "The migration AddMonitorIndex failed: OneUptime may not work as it should.",
    fixSentence: "Read why on the Migrations page, and run it again.",
  };
  const closed: string | null = closedAt ? closedAt.toISOString() : null;

  return {
    findingKey: "migration-failed",
    kind: "migration-failed",
    level: InstallationHealthLevel.Fix,
    lastLevel: InstallationHealthLevel.Fix,
    openedAt: OPENED_AT,
    lastSeenAt: seenAt.toISOString(),
    clearedAt: closed,
    closedAt: closed,
    checkCount: 3,
    finding: finding,
    worstFinding: finding,
  };
}

function destinations(...list: Array<ServerAlertDestination>): void {
  stored.serverAlertDestinations = ServerAlertDestinationsUtil.toStored(list);
}

async function runAt(
  now: Date,
  answer: ServerSendingStatusAnswer = standing(),
): Promise<void> {
  getAnswer.mockResolvedValue(answer as never);
  await tellMasterAdmins({ now, senders });
}

function postedTo(host: string): Array<Posted> {
  return posted.filter((one: Posted): boolean => {
    return new globalThis.URL(one.url).host === host;
  });
}

function openAt(destinationId: string): JSONObject | undefined {
  return (
    stored.serverAlertState?.[SERVER_ALERT_DESTINATIONS_STATE_KEY] as
      | JSONObject
      | undefined
  )?.[destinationId] as JSONObject | undefined;
}

beforeEach(() => {
  jest.clearAllMocks();
  posted = [];
  refusingHosts = new Set<string>();
  emailed = [];
  alertOpens = [];
  alertResolves = [];

  (GlobalProbesBehind.read as unknown as jest.Mock).mockResolvedValue(
    [] as never,
  );
  (
    CustomChannelHealthReader.readChannelsThatAreOn as unknown as jest.Mock
  ).mockResolvedValue(null as never);
  readFindingPeriods.mockResolvedValue([] as never);
  (BackupsAlertReader.read as unknown as jest.Mock).mockResolvedValue(
    null as never,
  );
  // One master admin, with no device: told by their own email when nothing else takes it.
  const admin: User = new User();
  admin.id = ObjectID.generate();
  admin.email = new Email("ada@example.test");
  (UserService.findBy as unknown as jest.Mock).mockResolvedValue([
    admin,
  ] as never);
  (UserPushService.findBy as unknown as jest.Mock).mockResolvedValue(
    [] as never,
  );

  jest
    .spyOn(CapacityEmailCoverage, "areFindingsToldByEmail")
    .mockResolvedValue(false);
  jest
    .spyOn(CapacityEmailCoverage, "isToldByCapacityEmail")
    .mockResolvedValue(false);

  // Nobody waits between attempts.
  jest.spyOn(ServerAlertDestinationPost, "sleep").mockResolvedValue(undefined);

  jest
    .spyOn(SafeWebhookRequest, "resolveTarget")
    .mockImplementation(async (url: string | URL): Promise<WebhookTarget> => {
      return {
        url: new globalThis.URL(url.toString()),
        addresses: [{ address: "93.184.216.34", family: 4 }],
      };
    });

  jest.spyOn(SafeWebhookRequest, "send").mockImplementation((async (
    target: WebhookTarget,
    request: { data: JSONObject; headers: Record<string, string> },
  ): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
    posted.push({
      url: target.url.toString(),
      body: request.data,
      headers: request.headers,
    });

    return refusingHosts.has(target.url.host)
      ? new HTTPErrorResponse(503, { message: "Unavailable" }, {})
      : new HTTPResponse<JSONObject>(202, { status: "success" }, {});
  }) as never);

  (getServerAlertOneUptimeTarget as unknown as jest.Mock).mockImplementation(
    (destination: unknown) => {
      const id: string = (destination as ServerAlertDestination).id;

      return {
        open: async (event: ServerAlertDestinationEvent): Promise<unknown> => {
          alertOpens.push(`${id} ${event.findingKey}`);
          return { alertId: `alert-${id}`, said: null };
        },
        resolve: async (alertId: string): Promise<unknown> => {
          alertResolves.push(alertId);
          return { took: true, said: null };
        },
      };
    },
  );

  // Nothing chosen beside the destinations: no number, no push, no address.
  stored = {
    serverAlertPhoneNumber: undefined,
    isServerAlertPushOn: false,
    adminNotificationEmail: undefined,
    serverAlertState: undefined,
    serverAlertDestinations: undefined,
  };

  findOneById.mockImplementation(async (): Promise<GlobalConfig> => {
    return { ...stored } as unknown as GlobalConfig;
  });

  updateOneById.mockImplementation(async (data: unknown): Promise<void> => {
    stored.serverAlertState = (
      data as { data: { serverAlertState: JSONObject } }
    ).data.serverAlertState;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a finding to fix that opens and clears", () => {
  test("is told to every destination, opened then cleared: the webhook's events signed, PagerDuty's incident and the project's alert resolved", async () => {
    destinations(WEBHOOK, PAGERDUTY, CLOUD_PROJECT);

    await runAt(NOW);
    expect(posted).toEqual([]);

    readFindingPeriods.mockResolvedValue([migrationFailed(later(5))] as never);
    await runAt(later(5));

    // The webhook: one event, signed with its secret.
    const hooked: Array<Posted> = postedTo("hooks.example.test");

    expect(hooked).toHaveLength(1);
    expect(hooked[0]!.body).toMatchObject({
      event: "opened",
      findingKey: "migration-failed",
      level: "fix",
      title: "Database migrations",
      words:
        "The migration AddMonitorIndex failed: OneUptime may not work as it should.",
      fix: "Read why on the Migrations page, and run it again.",
      adminUrl: "https://oneuptime.acme.io/admin/settings/migrations",
      server: "oneuptime.acme.io",
      at: later(5).toISOString(),
    });
    expect(hooked[0]!.headers["X-OneUptime-Signature"]).toBe(
      `sha256=${crypto
        .createHmac("sha256", SECRET)
        .update(JSON.stringify(hooked[0]!.body))
        .digest("hex")}`,
    );
    expect(hooked[0]!.headers["X-OneUptime-Event"]).toBe("server-alert.opened");

    // PagerDuty: an incident; the project: an alert.
    expect(postedTo("events.pagerduty.com")[0]!.body).toMatchObject({
      event_action: "trigger",
      dedup_key: "oneuptime:oneuptime.acme.io:migration-failed",
    });
    expect(alertOpens).toEqual(["cloud migration-failed"]);

    // Told: no master admin's own email.
    expect(emailed).toEqual([]);

    // What each has open is kept with what the job told.
    expect(openAt("pagerduty")).toEqual({
      "migration-failed": { openedAt: later(5).toISOString() },
    });
    expect(openAt("cloud")).toEqual({
      "migration-failed": {
        openedAt: later(5).toISOString(),
        alertId: "alert-cloud",
      },
    });

    // Open still: nothing more, and nothing written.
    posted = [];
    updateOneById.mockClear();
    readFindingPeriods.mockResolvedValue([migrationFailed(later(10))] as never);
    await runAt(later(10));

    expect(posted).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();

    // Cleared: every destination is told, and what was opened is resolved.
    readFindingPeriods.mockResolvedValue([
      migrationFailed(later(65), later(70)),
    ] as never);
    await runAt(later(75));

    expect(postedTo("hooks.example.test")[0]!.body).toMatchObject({
      event: "cleared",
      findingKey: "migration-failed",
    });
    expect(postedTo("events.pagerduty.com")[0]!.body).toEqual({
      routing_key: PAGERDUTY.key,
      event_action: "resolve",
      dedup_key: "oneuptime:oneuptime.acme.io:migration-failed",
    });
    expect(alertResolves).toEqual(["alert-cloud"]);
    expect(
      stored.serverAlertState?.[SERVER_ALERT_DESTINATIONS_STATE_KEY],
    ).toBeUndefined();
  });

  test("a resolve a destination did not take is tried again on the next look", async () => {
    destinations(PAGERDUTY);

    await runAt(NOW);
    readFindingPeriods.mockResolvedValue([migrationFailed(later(5))] as never);
    await runAt(later(5));

    refusingHosts.add("events.pagerduty.com");
    readFindingPeriods.mockResolvedValue([
      migrationFailed(later(65), later(70)),
    ] as never);
    await runAt(later(75));

    expect(openAt("pagerduty")).toEqual({
      "migration-failed": {
        openedAt: later(5).toISOString(),
        isResolvePending: true,
      },
    });
    // Nothing took it: the master admins' own email says it.
    expect(emailed).toEqual(["ada@example.test"]);

    posted = [];
    refusingHosts.clear();
    await runAt(later(80));

    expect(postedTo("events.pagerduty.com")).toHaveLength(1);
    expect(postedTo("events.pagerduty.com")[0]!.body).toMatchObject({
      event_action: "resolve",
    });
    expect(
      stored.serverAlertState?.[SERVER_ALERT_DESTINATIONS_STATE_KEY],
    ).toBeUndefined();
  });
});

describe("a subject that stops", () => {
  test("is never sent to a project on this server it would page through; a destination elsewhere is told", async () => {
    destinations(LOCAL_PROJECT, WEBHOOK);

    await runAt(NOW);
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(postedTo("hooks.example.test")[0]!.body).toMatchObject({
      event: "opened",
      findingKey: "outage:email",
      adminUrl: "https://oneuptime.acme.io/admin/health",
    });
    expect(alertOpens).toEqual([]);
  });

  test("a destination that refuses keeps no other from being told, and works again is told to both", async () => {
    destinations(WEBHOOK, PAGERDUTY);
    refusingHosts.add("hooks.example.test");

    await runAt(NOW);
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.SMS]: ServerSendingState.Failing }),
    );

    // The webhook was tried three times; PagerDuty took it.
    expect(postedTo("hooks.example.test")).toHaveLength(3);
    expect(postedTo("events.pagerduty.com")[0]!.body).toMatchObject({
      event_action: "trigger",
      dedup_key: "oneuptime:oneuptime.acme.io:outage:sms",
    });
    expect(emailed).toEqual([]);

    posted = [];
    refusingHosts.clear();
    await runAt(
      new Date(later(5).getTime() + SERVER_ALERT_MIN_INTERVAL_MS + 60000),
    );

    expect(postedTo("hooks.example.test")[0]!.body).toMatchObject({
      event: "cleared",
      findingKey: "outage:sms",
    });
    expect(postedTo("events.pagerduty.com")[0]!.body).toMatchObject({
      event_action: "resolve",
    });
  });

  test("working again five minutes after it stopped resolves PagerDuty's incident on the next run, not an hour later (#13065)", async () => {
    destinations(PAGERDUTY);

    await runAt(NOW);
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.SMS]: ServerSendingState.Failing }),
    );

    expect(postedTo("events.pagerduty.com")[0]!.body).toMatchObject({
      event_action: "trigger",
      dedup_key: "oneuptime:oneuptime.acme.io:outage:sms",
    });

    posted = [];
    await runAt(later(10));

    expect(postedTo("events.pagerduty.com")).toHaveLength(1);
    expect(postedTo("events.pagerduty.com")[0]!.body).toMatchObject({
      event_action: "resolve",
      dedup_key: "oneuptime:oneuptime.acme.io:outage:sms",
    });
  });
});
