import { InstallationHealthLevel } from "../InstallationHealth/InstallationHealth";
import { JSONObject } from "../JSON";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../Utils/Markdown/FeedMarkdown";
import {
  FindingAlertChange,
  FindingAlertItem,
  FindingAlertMessage,
} from "./FindingAlerts";
import { ServerAlertCondition, ServerAlertMessage } from "./ServerAlerts";
import { ONEUPTIME_SERVER_ALERT_LABEL } from "./ServerAlertDestinations";

/*
 * WHAT AN ALERT DESTINATION IS SENT (#12789).
 *
 * Every message the server-alerts job decides to send - a subject that
 * stops working or works again, a finding that opens, stays or clears -
 * is one event a thing, in the words the push, the SMS and the email say
 * it in:
 *
 *   {
 *     "event": "opened" | "reminder" | "cleared" | "test",
 *     "findingKey": "clickhouse-disk-default", // or "outage:email" for a subject
 *     "level": "fix" | "warn",
 *     "title": "...", "words": "...", "fix": "...",
 *     "adminUrl": "https://oneuptime.example.com/admin/health/...",
 *     "guideUrl": "https://oneuptime.example.com/docs/...", // or null
 *     "server": "oneuptime.example.com",
 *     "at": "2026-12-05T10:00:00.000Z",
 *     "openedAt": "2026-12-05T09:50:00.000Z" // or null
 *   }
 *
 * A webhook is posted it as it is (toWebhookPayload). PagerDuty and
 * Opsgenie get it in their own APIs' shapes: an incident a key opens, a
 * reminder that leaves it open, and a resolve when it clears. Slack and
 * Teams get the message in Markdown, a line a thing, with links to
 * OneUptime Health and the guide. A OneUptime project gets an alert of
 * each, labelled oneuptime-server, resolved when it clears.
 *
 * The links come from the server (ServerAlertLinks): the page each
 * finding's title links in OneUptime Health (InstallationHealthFindingLink),
 * its guide (InstallationHealthGuides), or OneUptime Health's overview.
 *
 * Pure, with no Node or browser APIs.
 */

export enum ServerAlertDestinationEventType {
  Opened = "opened",
  Reminder = "reminder",
  Cleared = "cleared",
  Test = "test",
}

export interface ServerAlertDestinationEvent {
  event: ServerAlertDestinationEventType;
  // A finding's key, or "outage:<subject>" for a subject of its own.
  findingKey: string;
  level: InstallationHealthLevel;
  title: string;
  // What is wrong.
  words: string;
  // What to do; empty where the words say it.
  fix: string;
  // Where it is fixed in the Admin Dashboard, or OneUptime Health.
  adminUrl: string;
  guideUrl: string | null;
  // The server, by its host.
  server: string;
  at: string;
  // When it opened: the first time master admins were told.
  openedAt: string | null;
}

// Where the events link, worked out by the server (ServerAlertLinks).
export interface ServerAlertDestinationLinks {
  // OneUptime Health's overview.
  healthUrl: string;
  // The page a finding's title links, or OneUptime Health.
  getFindingUrl: (item: FindingAlertItem) => string;
  // A guide's path on this server, as a URL.
  getGuideUrl: (guidePath: string) => string;
}

// The key of a subject of its own: "outage:email".
export const getOutageEventKey: (subject: string) => string = (
  subject: string,
): string => {
  return `outage:${subject}`;
};

// PagerDuty's summary, Opsgenie's message and description, a OneUptime alert's title.
const PAGERDUTY_SUMMARY_MAX_LENGTH: number = 1024;
const OPSGENIE_MESSAGE_MAX_LENGTH: number = 130;
const OPSGENIE_ALIAS_MAX_LENGTH: number = 512;
const OPSGENIE_DESCRIPTION_MAX_LENGTH: number = 15000;
const ALERT_TITLE_MAX_LENGTH: number = 200;

const cut: (text: string, maxLength: number) => string = (
  text: string,
  maxLength: number,
): string => {
  return text.length <= maxLength
    ? text
    : `${text.slice(0, Math.max(0, maxLength - 1))}…`;
};

const TEST_WORDS: { title: string; words: string } = {
  title: "Test of an alert destination",
  words:
    "This is a test from the Outage Notifications card. Nothing is wrong, and it is resolved at once.",
};

export default class ServerAlertDestinationEvents {
  // The event of a subject's message: what stopped working, or works again.
  public static fromSubjectMessage(data: {
    message: ServerAlertMessage;
    text: { title: string; body: string };
    server: string;
    links: ServerAlertDestinationLinks;
    now: Date;
  }): ServerAlertDestinationEvent {
    const event: ServerAlertDestinationEventType =
      data.message.condition === ServerAlertCondition.Working
        ? ServerAlertDestinationEventType.Cleared
        : data.message.isReminder
          ? ServerAlertDestinationEventType.Reminder
          : ServerAlertDestinationEventType.Opened;

    return {
      event: event,
      findingKey: getOutageEventKey(data.message.subject),
      level: InstallationHealthLevel.Fix,
      title: data.text.title,
      words: data.text.body,
      fix: "",
      adminUrl: data.links.healthUrl,
      guideUrl: null,
      server: data.server,
      at: data.now.toISOString(),
      openedAt: data.message.since || null,
    };
  }

  // An event a finding of a finding's message: each opened, still open or cleared.
  public static fromFindingMessage(data: {
    message: FindingAlertMessage;
    server: string;
    links: ServerAlertDestinationLinks;
    now: Date;
  }): Array<ServerAlertDestinationEvent> {
    const event: ServerAlertDestinationEventType =
      data.message.change === FindingAlertChange.Cleared
        ? ServerAlertDestinationEventType.Cleared
        : data.message.change === FindingAlertChange.StillOpen
          ? ServerAlertDestinationEventType.Reminder
          : ServerAlertDestinationEventType.Opened;

    return data.message.items.map(
      (item: FindingAlertItem): ServerAlertDestinationEvent => {
        return {
          event: event,
          findingKey: item.findingKey,
          level: item.level || InstallationHealthLevel.Fix,
          title: item.title,
          words: item.sentence,
          fix: item.fix || "",
          adminUrl: data.links.getFindingUrl(item),
          guideUrl: item.guidePath
            ? data.links.getGuideUrl(item.guidePath)
            : null,
          server: data.server,
          at: data.now.toISOString(),
          openedAt: item.since || item.openedAt || null,
        };
      },
    );
  }

  // What Send Test sends: an event that says it is one, resolved at once.
  public static getTestEvent(data: {
    server: string;
    links: ServerAlertDestinationLinks;
    now: Date;
  }): ServerAlertDestinationEvent {
    return {
      event: ServerAlertDestinationEventType.Test,
      findingKey: `test-${data.now.getTime()}`,
      level: InstallationHealthLevel.Warn,
      title: `${TEST_WORDS.title} on ${data.server}`,
      words: TEST_WORDS.words,
      fix: "",
      adminUrl: data.links.healthUrl,
      guideUrl: null,
      server: data.server,
      at: data.now.toISOString(),
      openedAt: data.now.toISOString(),
    };
  }

  // A webhook's body: the event as it is.
  public static toWebhookPayload(
    event: ServerAlertDestinationEvent,
  ): JSONObject {
    return {
      event: event.event,
      findingKey: event.findingKey,
      level: event.level,
      title: event.title,
      words: event.words,
      fix: event.fix,
      adminUrl: event.adminUrl,
      guideUrl: event.guideUrl,
      server: event.server,
      at: event.at,
      openedAt: event.openedAt,
    };
  }

  // The X-OneUptime-Event header of a webhook's post: "server-alert.opened".
  public static getWebhookEventType(
    event: ServerAlertDestinationEvent,
  ): string {
    return `server-alert.${event.event}`;
  }

  /*
   * What a key opens is known by, at PagerDuty and Opsgenie: the server
   * and the key, so two servers sending to one service never close each
   * other's.
   */
  public static getDedupKey(event: ServerAlertDestinationEvent): string {
    return `oneuptime:${event.server}:${event.findingKey}`;
  }

  // Whether the event opens, or keeps open, an incident: a test opens one too.
  public static isOpening(event: ServerAlertDestinationEvent): boolean {
    return event.event !== ServerAlertDestinationEventType.Cleared;
  }

  /*
   * PagerDuty's Events API v2: trigger - again for a reminder, which its
   * dedup key keeps one incident - or resolve.
   */
  public static toPagerDuty(data: {
    event: ServerAlertDestinationEvent;
    routingKey: string;
    resolve: boolean;
  }): JSONObject {
    const dedupKey: string = ServerAlertDestinationEvents.getDedupKey(
      data.event,
    );

    if (data.resolve) {
      return {
        routing_key: data.routingKey,
        event_action: "resolve",
        dedup_key: dedupKey,
      };
    }

    return {
      routing_key: data.routingKey,
      event_action: "trigger",
      dedup_key: dedupKey,
      payload: {
        summary: cut(
          `${data.event.title} (${data.event.server})`,
          PAGERDUTY_SUMMARY_MAX_LENGTH,
        ),
        source: data.event.server,
        severity:
          data.event.event === ServerAlertDestinationEventType.Test
            ? "info"
            : data.event.level === InstallationHealthLevel.Fix
              ? "critical"
              : "warning",
        component: "OneUptime",
        class: data.event.findingKey,
        custom_details: {
          words: data.event.words,
          fix: data.event.fix,
          adminUrl: data.event.adminUrl,
          guideUrl: data.event.guideUrl,
          openedAt: data.event.openedAt,
        },
      },
      client: "OneUptime",
      client_url: data.event.adminUrl,
      links: ServerAlertDestinationEvents.getLinks(data.event).map(
        (link: { href: string; text: string }): JSONObject => {
          return { href: link.href, text: link.text };
        },
      ),
    };
  }

  // Opsgenie's alert, by its alias: what a close names.
  public static getOpsgenieAlias(event: ServerAlertDestinationEvent): string {
    return cut(
      ServerAlertDestinationEvents.getDedupKey(event),
      OPSGENIE_ALIAS_MAX_LENGTH,
    );
  }

  // Opsgenie's Alert API: an alert by its alias, which keeps one open.
  public static toOpsgenieCreate(
    event: ServerAlertDestinationEvent,
  ): JSONObject {
    return {
      message: cut(event.title, OPSGENIE_MESSAGE_MAX_LENGTH),
      alias: ServerAlertDestinationEvents.getOpsgenieAlias(event),
      description: cut(
        ServerAlertDestinationEvents.toPlainDescription(event),
        OPSGENIE_DESCRIPTION_MAX_LENGTH,
      ),
      priority:
        event.event === ServerAlertDestinationEventType.Test
          ? "P5"
          : event.level === InstallationHealthLevel.Fix
            ? "P1"
            : "P3",
      source: `OneUptime (${event.server})`,
      entity: event.server,
      tags: [ONEUPTIME_SERVER_ALERT_LABEL],
      details: {
        findingKey: event.findingKey,
        adminUrl: event.adminUrl,
        ...(event.guideUrl ? { guideUrl: event.guideUrl } : {}),
      },
    };
  }

  public static toOpsgenieClose(
    event: ServerAlertDestinationEvent,
  ): JSONObject {
    return {
      source: `OneUptime (${event.server})`,
      note:
        event.event === ServerAlertDestinationEventType.Test
          ? "Test over."
          : `Cleared: ${cut(event.title, OPSGENIE_MESSAGE_MAX_LENGTH)}`,
    };
  }

  // A OneUptime alert's title: the thing, and the server it is on.
  public static toAlertTitle(event: ServerAlertDestinationEvent): string {
    return cut(`${event.title} (${event.server})`, ALERT_TITLE_MAX_LENGTH);
  }

  // A OneUptime alert's description, in Markdown: what, what to do, and where.
  public static toAlertDescription(event: ServerAlertDestinationEvent): string {
    const lines: Array<MarkdownText> = [mdText`${event.words}`];

    if (event.fix) {
      lines.push(mdText`**What to do:** ${event.fix}`);
    }

    lines.push(ServerAlertDestinationEvents.getLinkLine(event));

    return lines
      .map((line: MarkdownText): string => {
        return line.toString();
      })
      .join("\n\n");
  }

  /*
   * Slack's and Teams' message: the title, a line a thing with its links,
   * and OneUptime Health. Markdown, as each workspace's other messages are
   * written; Slack's is made mrkdwn by its sender.
   */
  public static toChatMarkdown(data: {
    title: string;
    events: Array<ServerAlertDestinationEvent>;
    healthUrl: string;
  }): string {
    const lines: Array<MarkdownText> = [mdText`**${data.title}**`];

    for (const event of data.events) {
      const thing: MarkdownText = event.fix
        ? mdText`**${event.title}**: ${event.words} ${event.fix}`
        : mdText`**${event.title}**: ${event.words}`;

      lines.push(
        event.guideUrl || event.adminUrl !== data.healthUrl
          ? mdText`${thing} ${ServerAlertDestinationEvents.getLinkLine(event)}`
          : thing,
      );
    }

    lines.push(FeedMarkdown.link("Open OneUptime Health", data.healthUrl));

    return lines
      .map((line: MarkdownText): string => {
        return line.toString();
      })
      .join("\n\n");
  }

  // Its links, for PagerDuty's and a description's: the page, then the guide.
  private static getLinks(
    event: ServerAlertDestinationEvent,
  ): Array<{ href: string; text: string }> {
    const links: Array<{ href: string; text: string }> = [
      { href: event.adminUrl, text: "Open in OneUptime Health" },
    ];

    if (event.guideUrl) {
      links.push({ href: event.guideUrl, text: "Read the guide" });
    }

    return links;
  }

  private static getLinkLine(event: ServerAlertDestinationEvent): MarkdownText {
    return FeedMarkdown.join(
      ServerAlertDestinationEvents.getLinks(event).map(
        (link: { href: string; text: string }): MarkdownText => {
          return FeedMarkdown.link(link.text, link.href);
        },
      ),
      " · ",
    );
  }

  // Opsgenie's description: plain text, as it shows it.
  private static toPlainDescription(
    event: ServerAlertDestinationEvent,
  ): string {
    const lines: Array<string> = [event.words];

    if (event.fix) {
      lines.push(`What to do: ${event.fix}`);
    }

    for (const link of ServerAlertDestinationEvents.getLinks(event)) {
      lines.push(`${link.text}: ${link.href}`);
    }

    return lines.join("\n\n");
  }
}
