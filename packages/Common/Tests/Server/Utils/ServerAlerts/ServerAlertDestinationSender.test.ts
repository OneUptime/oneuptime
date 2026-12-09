import ServerAlertDestinationPost, {
  ServerAlertDestinationPostResult,
} from "../../../../Server/Utils/ServerAlerts/ServerAlertDestinationPost";
import ServerAlertDestinationSender, {
  ServerAlertDestinationOutcome,
} from "../../../../Server/Utils/ServerAlerts/ServerAlertDestinationSender";
import { getServerAlertOneUptimeTarget } from "../../../../Server/Utils/ServerAlerts/ServerAlertOneUptimeProject";
import { NotificationProviderConfig } from "../../../../Server/Utils/Telemetry/NotificationDeliveryMetrics";
import MicrosoftTeamsUtil from "../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams";
import SlackUtil from "../../../../Server/Utils/Workspace/Slack/Slack";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import { InstallationHealthLevel } from "../../../../Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "../../../../Types/JSON";
import ServerAlertDestinationEvents, {
  ServerAlertDestinationEvent,
  ServerAlertDestinationEventType,
  ServerAlertDestinationLinks,
} from "../../../../Types/ServerSending/ServerAlertDestinationEvents";
import {
  ServerAlertDestination,
  ServerAlertDestinationKind,
  ServerAlertDestinationOpen,
  ServerAlertDestinationRegion,
  ServerAlertDestinationTestResult,
} from "../../../../Types/ServerSending/ServerAlertDestinations";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    EXTERNAL_FAULT: {},
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

// Slack's and Teams' senders, as their other messages are sent.
jest.mock("../../../../Server/Utils/Workspace/Slack/Slack", () => {
  return {
    __esModule: true,
    default: {
      sendMessageToChannelViaIncomingWebhook: jest.fn(),
      convertMarkdownToSlackRichText: jest.fn((markdown: string): string => {
        return `slack:${markdown}`;
      }),
    },
  };
});

jest.mock(
  "../../../../Server/Utils/Workspace/MicrosoftTeams/MicrosoftTeams",
  () => {
    return {
      __esModule: true,
      default: { sendMessageToChannelViaIncomingWebhook: jest.fn() },
    };
  },
);

// A OneUptime project: an alert opened, and resolved.
jest.mock(
  "../../../../Server/Utils/ServerAlerts/ServerAlertOneUptimeProject",
  () => {
    return { __esModule: true, getServerAlertOneUptimeTarget: jest.fn() };
  },
);

/*
 * SENDING ONE MESSAGE TO ONE ALERT DESTINATION (#12789).
 *
 * A webhook is posted each event, signed; Slack and Teams the message;
 * PagerDuty and Opsgenie an incident a thing, resolved when it clears; a
 * OneUptime project an alert a thing, opened once, resolved when it
 * clears. A resolve the destination did not take is kept, and tried
 * again; Send Test opens and resolves at once.
 */

const NOW: Date = new Date("2026-12-05T10:00:00.000Z");
const SERVER: string = "oneuptime.acme.io";

const LINKS: ServerAlertDestinationLinks = {
  healthUrl: "https://oneuptime.acme.io/admin/health",
  getFindingUrl: (): string => {
    return "https://oneuptime.acme.io/admin/health";
  },
  getGuideUrl: (guidePath: string): string => {
    return `https://oneuptime.acme.io${guidePath}`;
  },
};

const event: (
  type: ServerAlertDestinationEventType,
) => ServerAlertDestinationEvent = (
  type: ServerAlertDestinationEventType,
): ServerAlertDestinationEvent => {
  return {
    event: type,
    findingKey: "migration-failed",
    level: InstallationHealthLevel.Fix,
    title: "Database migrations",
    words: "A migration failed.",
    fix: "Read the migration's log.",
    adminUrl: LINKS.healthUrl,
    guideUrl: null,
    server: SERVER,
    at: NOW.toISOString(),
    openedAt: "2026-12-05T09:40:00.000Z",
  };
};

const WEBHOOK: ServerAlertDestination = {
  id: "webhook",
  kind: ServerAlertDestinationKind.Webhook,
  name: "Ops webhook",
  url: "https://hooks.example.test/oneuptime",
  secret: "a-shared-secret-of-enough-length",
  addedAt: NOW.toISOString(),
};

const SLACK: ServerAlertDestination = {
  id: "slack",
  kind: ServerAlertDestinationKind.Slack,
  name: "#ops",
  url: "https://hooks.slack.com/services/T000/B000/XXXX",
  addedAt: NOW.toISOString(),
};

const TEAMS: ServerAlertDestination = {
  id: "teams",
  kind: ServerAlertDestinationKind.MicrosoftTeams,
  name: "Ops channel",
  url: "https://acme.webhook.office.com/webhookb2/x",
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

const OPSGENIE: ServerAlertDestination = {
  id: "opsgenie",
  kind: ServerAlertDestinationKind.Opsgenie,
  name: "Platform team",
  key: "5d0c5a63-6a3e-4c6e-9df1-2f0f1b7f5e42",
  addedAt: NOW.toISOString(),
};

const PROJECT: ServerAlertDestination = {
  id: "project",
  kind: ServerAlertDestinationKind.RemoteOneUptime,
  name: "OneUptime Cloud",
  url: "https://oneuptime.com",
  key: "5d0c5a63-6a3e-4c6e-9df1-2f0f1b7f5e42",
  addedAt: NOW.toISOString(),
};

const TAKEN: ServerAlertDestinationPostResult = {
  took: true,
  statusCode: 202,
  said: null,
  data: null,
};

const REFUSED: ServerAlertDestinationPostResult = {
  took: false,
  statusCode: 503,
  said: "The receiver answered 503.",
  data: null,
};

let postSpy: SpyInstance<typeof ServerAlertDestinationPost.send>;
let opens: Mock<() => Promise<unknown>>;
let resolves: Mock<() => Promise<unknown>>;

const send: (
  destination: ServerAlertDestination,
  events: Array<ServerAlertDestinationEvent>,
  open?: Record<string, ServerAlertDestinationOpen>,
) => Promise<ServerAlertDestinationOutcome> = async (
  destination: ServerAlertDestination,
  events: Array<ServerAlertDestinationEvent>,
  open: Record<string, ServerAlertDestinationOpen> = {},
): Promise<ServerAlertDestinationOutcome> => {
  return await ServerAlertDestinationSender.send({
    destination: destination,
    events: events,
    title: "To fix on oneuptime.acme.io: Database migrations",
    links: LINKS,
    open: open,
    now: NOW,
  });
};

beforeEach(() => {
  postSpy = jest
    .spyOn(ServerAlertDestinationPost, "send")
    .mockResolvedValue(TAKEN);

  opens = jest.fn(async (): Promise<unknown> => {
    return { alertId: "alert-1", said: null };
  });
  resolves = jest.fn(async (): Promise<unknown> => {
    return { took: true, said: null };
  });

  (getServerAlertOneUptimeTarget as unknown as jest.Mock).mockReturnValue({
    open: opens,
    resolve: resolves,
  });
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a webhook", () => {
  test("is posted each event, signed with its secret, and took them when each was taken", async () => {
    const outcome: ServerAlertDestinationOutcome = await send(WEBHOOK, [
      event(ServerAlertDestinationEventType.Opened),
      {
        ...event(ServerAlertDestinationEventType.Opened),
        findingKey: "queue-backlog-paging",
      },
    ]);

    expect(outcome).toEqual({ took: true, said: null, open: {} });
    expect(postSpy).toHaveBeenCalledTimes(2);
    expect(postSpy.mock.calls[0]![0]).toEqual({
      url: WEBHOOK.url,
      body: ServerAlertDestinationEvents.toWebhookPayload(
        event(ServerAlertDestinationEventType.Opened),
      ),
      secret: WEBHOOK.secret,
      eventType: "server-alert.opened",
    });
  });

  test("one refused is not taken, and says why", async () => {
    postSpy.mockResolvedValue(REFUSED);

    expect(
      await send(WEBHOOK, [event(ServerAlertDestinationEventType.Cleared)]),
    ).toEqual({ took: false, said: "The receiver answered 503.", open: {} });
  });
});

describe("Slack and Teams", () => {
  test("Slack is sent the message once, in its own Markdown, as the installation's", async () => {
    const slackSend: jest.Mock =
      SlackUtil.sendMessageToChannelViaIncomingWebhook as unknown as jest.Mock;
    slackSend.mockResolvedValue(
      new HTTPResponse<JSONObject>(200, {}, {}) as never,
    );

    const outcome: ServerAlertDestinationOutcome = await send(SLACK, [
      event(ServerAlertDestinationEventType.Opened),
      { ...event(ServerAlertDestinationEventType.Opened), findingKey: "other" },
    ]);

    expect(outcome.took).toBe(true);
    expect(slackSend).toHaveBeenCalledTimes(1);

    const sent: {
      url: { toString(): string };
      text: string;
      providerConfig: unknown;
    } = slackSend.mock.calls[0]![0] as {
      url: { toString(): string };
      text: string;
      providerConfig: unknown;
    };

    expect(sent.url.toString()).toBe(SLACK.url);
    expect(sent.text.startsWith("slack:**To fix on oneuptime.acme.io")).toBe(
      true,
    );
    expect(sent.providerConfig).toBe(NotificationProviderConfig.Global);
    expect(postSpy).not.toHaveBeenCalled();
  });

  test("Teams that refuses it was not sent it, and says why", async () => {
    (
      MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook as unknown as jest.Mock
    ).mockResolvedValue(
      new HTTPErrorResponse(403, { message: "Webhook disabled" }, {}) as never,
    );

    const outcome: ServerAlertDestinationOutcome = await send(TEAMS, [
      event(ServerAlertDestinationEventType.Opened),
    ]);

    expect(outcome.took).toBe(false);
    expect(outcome.said).toBeTruthy();
  });
});

describe("PagerDuty and Opsgenie", () => {
  test("PagerDuty: opened triggers at the region's API, and cleared resolves the same key", async () => {
    const opened: ServerAlertDestinationOutcome = await send(PAGERDUTY, [
      event(ServerAlertDestinationEventType.Opened),
    ]);

    expect(postSpy.mock.calls[0]![0]).toMatchObject({
      url: "https://events.eu.pagerduty.com/v2/enqueue",
      body: {
        routing_key: PAGERDUTY.key,
        event_action: "trigger",
        dedup_key: "oneuptime:oneuptime.acme.io:migration-failed",
      },
    });
    expect(opened.open).toEqual({
      "migration-failed": { openedAt: NOW.toISOString() },
    });

    const cleared: ServerAlertDestinationOutcome = await send(
      PAGERDUTY,
      [event(ServerAlertDestinationEventType.Cleared)],
      opened.open,
    );

    expect(postSpy.mock.calls[1]![0]).toMatchObject({
      body: {
        event_action: "resolve",
        dedup_key: "oneuptime:oneuptime.acme.io:migration-failed",
      },
    });
    expect(cleared).toEqual({ took: true, said: null, open: {} });
  });

  test("a resolve not taken is kept, tried again, and forgotten once taken", async () => {
    const open: Record<string, ServerAlertDestinationOpen> = {
      "migration-failed": { openedAt: NOW.toISOString() },
    };

    postSpy.mockResolvedValueOnce(REFUSED);

    const cleared: ServerAlertDestinationOutcome = await send(
      PAGERDUTY,
      [event(ServerAlertDestinationEventType.Cleared)],
      open,
    );

    expect(cleared.took).toBe(false);
    expect(cleared.open).toEqual({
      "migration-failed": {
        openedAt: NOW.toISOString(),
        isResolvePending: true,
      },
    });

    expect(
      await ServerAlertDestinationSender.resolvePending({
        destination: PAGERDUTY,
        open: cleared.open,
        server: SERVER,
        links: LINKS,
        now: NOW,
      }),
    ).toEqual({});
    expect(postSpy.mock.calls[1]![0]).toMatchObject({
      body: {
        event_action: "resolve",
        dedup_key: "oneuptime:oneuptime.acme.io:migration-failed",
      },
    });
  });

  test("opened again before a resolve went through, it stays open", async () => {
    const outcome: ServerAlertDestinationOutcome = await send(
      PAGERDUTY,
      [event(ServerAlertDestinationEventType.Opened)],
      {
        "migration-failed": {
          openedAt: "2026-12-05T08:00:00.000Z",
          isResolvePending: true,
        },
      },
    );

    expect(outcome.open).toEqual({
      "migration-failed": { openedAt: "2026-12-05T08:00:00.000Z" },
    });
  });

  test("Opsgenie: an alert by its alias, closed by it, with the API key", async () => {
    await send(OPSGENIE, [event(ServerAlertDestinationEventType.Opened)]);
    await send(OPSGENIE, [event(ServerAlertDestinationEventType.Cleared)], {
      "migration-failed": { openedAt: NOW.toISOString() },
    });

    expect(postSpy.mock.calls[0]![0]).toMatchObject({
      url: "https://api.opsgenie.com/v2/alerts",
      headers: { Authorization: `GenieKey ${OPSGENIE.key}` },
      body: { alias: "oneuptime:oneuptime.acme.io:migration-failed" },
    });
    expect(postSpy.mock.calls[1]![0]).toMatchObject({
      url: `https://api.opsgenie.com/v2/alerts/${encodeURIComponent(
        "oneuptime:oneuptime.acme.io:migration-failed",
      )}/close?identifierType=alias`,
      headers: { Authorization: `GenieKey ${OPSGENIE.key}` },
    });
  });
});

describe("a OneUptime project", () => {
  test("an alert is opened once - a reminder opens no second - and resolved when it clears", async () => {
    const opened: ServerAlertDestinationOutcome = await send(PROJECT, [
      event(ServerAlertDestinationEventType.Opened),
    ]);

    expect(opens).toHaveBeenCalledTimes(1);
    expect(opened.open).toEqual({
      "migration-failed": { openedAt: NOW.toISOString(), alertId: "alert-1" },
    });

    const reminded: ServerAlertDestinationOutcome = await send(
      PROJECT,
      [event(ServerAlertDestinationEventType.Reminder)],
      opened.open,
    );

    expect(reminded.took).toBe(true);
    expect(opens).toHaveBeenCalledTimes(1);

    const cleared: ServerAlertDestinationOutcome = await send(
      PROJECT,
      [event(ServerAlertDestinationEventType.Cleared)],
      reminded.open,
    );

    expect(resolves).toHaveBeenCalledWith("alert-1");
    expect(cleared).toEqual({ took: true, said: null, open: {} });
  });

  test("an alert that could not be opened says why", async () => {
    opens.mockImplementation(async (): Promise<unknown> => {
      return {
        alertId: null,
        said: "The project has no alert severity to open the alert at.",
      };
    });

    expect(
      await send(PROJECT, [event(ServerAlertDestinationEventType.Opened)]),
    ).toEqual({
      took: false,
      said: "The project has no alert severity to open the alert at.",
      open: {},
    });
  });

  test("a resolve not taken is kept, and tried again", async () => {
    resolves.mockImplementationOnce(async (): Promise<unknown> => {
      return { took: false, said: "The OneUptime did not answer." };
    });

    const cleared: ServerAlertDestinationOutcome = await send(
      PROJECT,
      [event(ServerAlertDestinationEventType.Cleared)],
      {
        "migration-failed": { openedAt: NOW.toISOString(), alertId: "alert-1" },
      },
    );

    expect(cleared.open["migration-failed"]).toMatchObject({
      alertId: "alert-1",
      isResolvePending: true,
    });

    expect(
      await ServerAlertDestinationSender.resolvePending({
        destination: PROJECT,
        open: cleared.open,
        server: SERVER,
        links: LINKS,
        now: NOW,
      }),
    ).toEqual({});
    expect(resolves).toHaveBeenCalledTimes(2);
  });

  test("a clear of what it never opened resolves nothing", async () => {
    expect(
      await send(PROJECT, [event(ServerAlertDestinationEventType.Cleared)]),
    ).toEqual({ took: true, said: null, open: {} });
    expect(resolves).not.toHaveBeenCalled();
  });
});

describe("Send Test", () => {
  test("a webhook is sent a test event", async () => {
    const result: ServerAlertDestinationTestResult =
      await ServerAlertDestinationSender.sendTest({
        destination: WEBHOOK,
        server: SERVER,
        links: LINKS,
        now: NOW,
      });

    expect(result).toEqual({ took: true, said: null });
    expect(postSpy).toHaveBeenCalledTimes(1);
    expect(postSpy.mock.calls[0]![0]).toMatchObject({
      eventType: "server-alert.test",
      body: { event: "test", level: "warn" },
    });
  });

  test("PagerDuty is sent a test incident, resolved at once", async () => {
    const result: ServerAlertDestinationTestResult =
      await ServerAlertDestinationSender.sendTest({
        destination: PAGERDUTY,
        server: SERVER,
        links: LINKS,
        now: NOW,
      });

    expect(result).toEqual({ took: true, said: null });
    expect(
      postSpy.mock.calls.map((call: Array<unknown>): unknown => {
        return ((call[0] as { body: JSONObject }).body as JSONObject)[
          "event_action"
        ];
      }),
    ).toEqual(["trigger", "resolve"]);
  });

  test("a test opened but not resolved says so", async () => {
    postSpy.mockResolvedValueOnce(TAKEN).mockResolvedValueOnce(REFUSED);

    expect(
      await ServerAlertDestinationSender.sendTest({
        destination: PAGERDUTY,
        server: SERVER,
        links: LINKS,
        now: NOW,
      }),
    ).toEqual({
      took: true,
      said: "The test was opened, but could not be resolved: The receiver answered 503.",
    });
  });

  test("a test refused says why", async () => {
    postSpy.mockResolvedValue(REFUSED);

    expect(
      await ServerAlertDestinationSender.sendTest({
        destination: WEBHOOK,
        server: SERVER,
        links: LINKS,
        now: NOW,
      }),
    ).toEqual({ took: false, said: "The receiver answered 503." });
  });
});
