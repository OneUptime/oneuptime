import { InstallationHealthLevel } from "../../../Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "../../../Types/JSON";
import {
  FindingAlertChange,
  FindingAlertItem,
  FindingAlertMessage,
} from "../../../Types/ServerSending/FindingAlerts";
import ServerAlertDestinationEvents, {
  ServerAlertDestinationEvent,
  ServerAlertDestinationEventType,
  ServerAlertDestinationLinks,
} from "../../../Types/ServerSending/ServerAlertDestinationEvents";
import {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT AN ALERT DESTINATION IS SENT (#12789).
 *
 * Each message the server-alerts job decides on is an event a thing:
 * opened, a reminder while it stays, cleared - in the words the push and
 * the email say it in, with where to fix it and its guide. A webhook gets
 * it as it is; PagerDuty and Opsgenie in their APIs' shapes, one incident
 * a thing and server, resolved when it clears; Slack and Teams in
 * Markdown; a OneUptime project an alert's title and description.
 */

const NOW: Date = new Date("2026-12-05T10:00:00.000Z");
const SERVER: string = "oneuptime.acme.io";

const LINKS: ServerAlertDestinationLinks = {
  healthUrl: "https://oneuptime.acme.io/admin/health",
  getFindingUrl: (item: FindingAlertItem): string => {
    return item.adminPath
      ? `https://oneuptime.acme.io${item.adminPath}`
      : "https://oneuptime.acme.io/admin/health";
  },
  getGuideUrl: (guidePath: string): string => {
    return `https://oneuptime.acme.io${guidePath}`;
  },
};

const ITEM: FindingAlertItem = {
  findingKey: "clickhouse-disk-default",
  kind: "clickhouse-disk",
  title: "ClickHouse disk",
  sentence: "The disk default is 93% full.",
  openedAt: "2026-12-05T09:40:00.000Z",
  since: "2026-12-05T09:40:00.000Z",
  clearedAt: null,
  findingId: "clickhouse-disk-default",
  level: InstallationHealthLevel.Fix,
  fix: "Give the disk more space.",
  adminPath: "/admin/health/clickhouse",
  guidePath: "/docs/self-hosted/oneuptime-health#clickhouse-disk",
};

const findingMessage: (change: FindingAlertChange) => FindingAlertMessage = (
  change: FindingAlertChange,
): FindingAlertMessage => {
  return {
    change: change,
    items: [ITEM],
    channels: [ServerAlertChannel.Destinations],
  };
};

const opened: () => ServerAlertDestinationEvent =
  (): ServerAlertDestinationEvent => {
    return ServerAlertDestinationEvents.fromFindingMessage({
      message: findingMessage(FindingAlertChange.Opened),
      server: SERVER,
      links: LINKS,
      now: NOW,
    })[0]!;
  };

describe("the events of a message", () => {
  test("a finding that opens is an opened event, with its page, its fix and its guide", () => {
    expect(opened()).toEqual({
      event: ServerAlertDestinationEventType.Opened,
      findingKey: "clickhouse-disk-default",
      level: InstallationHealthLevel.Fix,
      title: "ClickHouse disk",
      words: "The disk default is 93% full.",
      fix: "Give the disk more space.",
      adminUrl: "https://oneuptime.acme.io/admin/health/clickhouse",
      guideUrl:
        "https://oneuptime.acme.io/docs/self-hosted/oneuptime-health#clickhouse-disk",
      server: SERVER,
      at: NOW.toISOString(),
      openedAt: "2026-12-05T09:40:00.000Z",
    });
  });

  test("one still open is a reminder, one gone is cleared, an event a finding", () => {
    expect(
      ServerAlertDestinationEvents.fromFindingMessage({
        message: {
          ...findingMessage(FindingAlertChange.StillOpen),
          items: [ITEM, { ...ITEM, findingKey: "queue-backlog-paging" }],
        },
        server: SERVER,
        links: LINKS,
        now: NOW,
      }).map((event: ServerAlertDestinationEvent): string => {
        return `${event.event} ${event.findingKey}`;
      }),
    ).toEqual([
      "reminder clickhouse-disk-default",
      "reminder queue-backlog-paging",
    ]);
    expect(
      ServerAlertDestinationEvents.fromFindingMessage({
        message: findingMessage(FindingAlertChange.Cleared),
        server: SERVER,
        links: LINKS,
        now: NOW,
      })[0]!.event,
    ).toBe(ServerAlertDestinationEventType.Cleared);
  });

  test("an item read before its level, fix and pages were kept is a fix-level event that links OneUptime Health", () => {
    const event: ServerAlertDestinationEvent =
      ServerAlertDestinationEvents.fromFindingMessage({
        message: {
          ...findingMessage(FindingAlertChange.Opened),
          items: [
            {
              findingKey: "migration-failed",
              kind: "migration-failed",
              title: "Database migrations",
              sentence: "A migration failed.",
              openedAt: "2026-12-05T09:40:00.000Z",
              since: "2026-12-05T09:40:00.000Z",
              clearedAt: null,
            },
          ],
        },
        server: SERVER,
        links: LINKS,
        now: NOW,
      })[0]!;

    expect(event).toMatchObject({
      level: InstallationHealthLevel.Fix,
      fix: "",
      adminUrl: LINKS.healthUrl,
      guideUrl: null,
    });
  });

  test("a subject that stops is opened, a day on a reminder, and working again cleared", () => {
    const text: { title: string; body: string } = {
      title: "Email of oneuptime.acme.io stopped working",
      body: "On oneuptime.acme.io: SMTP refused the password.",
    };

    const stopped: ServerAlertDestinationEvent =
      ServerAlertDestinationEvents.fromSubjectMessage({
        message: {
          subject: ServerAlertSubject.Email,
          condition: ServerAlertCondition.Failing,
          channels: [ServerAlertChannel.Destinations],
        },
        text: text,
        server: SERVER,
        links: LINKS,
        now: NOW,
      });

    expect(stopped).toEqual({
      event: ServerAlertDestinationEventType.Opened,
      findingKey: "outage:email",
      level: InstallationHealthLevel.Fix,
      title: text.title,
      words: text.body,
      fix: "",
      adminUrl: LINKS.healthUrl,
      guideUrl: null,
      server: SERVER,
      at: NOW.toISOString(),
      openedAt: null,
    });

    expect(
      ServerAlertDestinationEvents.fromSubjectMessage({
        message: {
          subject: ServerAlertSubject.Email,
          condition: ServerAlertCondition.Failing,
          channels: [],
          isReminder: true,
          since: "2026-12-04T10:00:00.000Z",
        },
        text: text,
        server: SERVER,
        links: LINKS,
        now: NOW,
      }),
    ).toMatchObject({
      event: ServerAlertDestinationEventType.Reminder,
      openedAt: "2026-12-04T10:00:00.000Z",
    });

    expect(
      ServerAlertDestinationEvents.fromSubjectMessage({
        message: {
          subject: ServerAlertSubject.Email,
          condition: ServerAlertCondition.Working,
          channels: [],
        },
        text: text,
        server: SERVER,
        links: LINKS,
        now: NOW,
      }).event,
    ).toBe(ServerAlertDestinationEventType.Cleared);
  });
});

describe("a webhook's", () => {
  test("body is the event, with the fields the docs name", () => {
    const body: JSONObject =
      ServerAlertDestinationEvents.toWebhookPayload(opened());

    expect(Object.keys(body)).toEqual([
      "event",
      "findingKey",
      "level",
      "title",
      "words",
      "fix",
      "adminUrl",
      "guideUrl",
      "server",
      "at",
      "openedAt",
    ]);
    expect(body["event"]).toBe("opened");
    expect(body["level"]).toBe("fix");
    expect(ServerAlertDestinationEvents.getWebhookEventType(opened())).toBe(
      "server-alert.opened",
    );
  });
});

describe("PagerDuty's", () => {
  test("trigger names the server and the finding in its dedup key, at critical for a fix", () => {
    const body: JSONObject = ServerAlertDestinationEvents.toPagerDuty({
      event: opened(),
      routingKey: "routing-key",
      resolve: false,
    });

    expect(body).toMatchObject({
      routing_key: "routing-key",
      event_action: "trigger",
      dedup_key: "oneuptime:oneuptime.acme.io:clickhouse-disk-default",
      payload: {
        summary: "ClickHouse disk (oneuptime.acme.io)",
        source: SERVER,
        severity: "critical",
      },
      client_url: "https://oneuptime.acme.io/admin/health/clickhouse",
    });
    expect(body["links"]).toEqual([
      {
        href: "https://oneuptime.acme.io/admin/health/clickhouse",
        text: "Open in OneUptime Health",
      },
      {
        href: "https://oneuptime.acme.io/docs/self-hosted/oneuptime-health#clickhouse-disk",
        text: "Read the guide",
      },
    ]);
  });

  test("resolve names the same key, and nothing else", () => {
    expect(
      ServerAlertDestinationEvents.toPagerDuty({
        event: { ...opened(), event: ServerAlertDestinationEventType.Cleared },
        routingKey: "routing-key",
        resolve: true,
      }),
    ).toEqual({
      routing_key: "routing-key",
      event_action: "resolve",
      dedup_key: "oneuptime:oneuptime.acme.io:clickhouse-disk-default",
    });
  });

  test("a test is info", () => {
    expect(
      (
        ServerAlertDestinationEvents.toPagerDuty({
          event: ServerAlertDestinationEvents.getTestEvent({
            server: SERVER,
            links: LINKS,
            now: NOW,
          }),
          routingKey: "routing-key",
          resolve: false,
        })["payload"] as JSONObject
      )["severity"],
    ).toBe("info");
  });
});

describe("Opsgenie's", () => {
  test("alert is known by its alias, labelled oneuptime-server, at P1 for a fix", () => {
    const body: JSONObject =
      ServerAlertDestinationEvents.toOpsgenieCreate(opened());

    expect(body).toMatchObject({
      message: "ClickHouse disk",
      alias: "oneuptime:oneuptime.acme.io:clickhouse-disk-default",
      priority: "P1",
      entity: SERVER,
      tags: ["oneuptime-server"],
    });
    expect(body["description"]).toContain(
      "What to do: Give the disk more space.",
    );
  });

  test("a message over 130 characters is cut", () => {
    expect(
      (
        ServerAlertDestinationEvents.toOpsgenieCreate({
          ...opened(),
          title: "t".repeat(200),
        })["message"] as string
      ).length,
    ).toBe(130);
  });
});

describe("a OneUptime alert's and a chat's", () => {
  test("title names the server, and the description what to do and where", () => {
    expect(ServerAlertDestinationEvents.toAlertTitle(opened())).toBe(
      "ClickHouse disk (oneuptime.acme.io)",
    );

    const description: string =
      ServerAlertDestinationEvents.toAlertDescription(opened());

    expect(description).toContain("The disk default is 93% full.");
    expect(description).toContain("**What to do:** Give the disk more space.");
    expect(description).toContain(
      "[Open in OneUptime Health](https://oneuptime.acme.io/admin/health/clickhouse)",
    );
  });

  test("chat message is the title, a line a thing, and a link to OneUptime Health", () => {
    const markdown: string = ServerAlertDestinationEvents.toChatMarkdown({
      title: "To fix on oneuptime.acme.io: ClickHouse disk",
      events: [opened()],
      healthUrl: LINKS.healthUrl,
    });

    expect(markdown.split("\n\n")[0]).toBe(
      "**To fix on oneuptime.acme.io: ClickHouse disk**",
    );
    expect(markdown).toContain(
      "**ClickHouse disk**: The disk default is 93% full. Give the disk more space.",
    );
    expect(markdown).toContain("[Read the guide]");
    expect(
      markdown.endsWith(`[Open OneUptime Health](${LINKS.healthUrl})`),
    ).toBe(true);
  });
});
