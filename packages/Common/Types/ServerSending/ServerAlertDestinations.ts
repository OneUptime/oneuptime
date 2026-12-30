import { translationKey } from "../Translator";

/*
 * WHERE OUTAGE NOTIFICATIONS GO BESIDE THE MASTER ADMINS (#12789), as the
 * Admin Dashboard's Alert Destinations card adds, lists, tests and removes
 * them. What each is sent, and of what it is told, is the server's:
 * rust/crates/ou-workers/src/executors/server_alert_destinations.
 */

// GET: the rows. POST { destination }: adds one, and answers the rows.
export const SERVER_ALERT_DESTINATIONS_ROUTE: string =
  "/global-config/server-alerts/destinations";

// POST { id }: removes one, and answers the rows.
export const SERVER_ALERT_DESTINATIONS_REMOVE_ROUTE: string =
  "/global-config/server-alerts/destinations/remove";

// POST { id }: sends a test to one, and answers { took, said }.
export const SERVER_ALERT_DESTINATIONS_TEST_ROUTE: string =
  "/global-config/server-alerts/destinations/test";

export enum ServerAlertDestinationKind {
  Webhook = "webhook",
  Slack = "slack",
  MicrosoftTeams = "microsoftTeams",
  PagerDuty = "pagerDuty",
  Opsgenie = "opsgenie",
  // Another OneUptime, or OneUptime Cloud: its URL and a project's API key.
  RemoteOneUptime = "remoteOneUptime",
  // A project on this server.
  ProjectOnThisServer = "projectOnThisServer",
}

// Where a PagerDuty or Opsgenie account is served from.
export enum ServerAlertDestinationRegion {
  US = "us",
  EU = "eu",
}

// What the Admin Dashboard is shown of a destination.
export interface ServerAlertDestinationRow {
  id: string;
  kind: ServerAlertDestinationKind;
  name: string;
  /*
   * Where it goes, as a log keeps a webhook's address
   * ("https://hooks.slack.com/•••"), or the project's ID: never a secret
   * or a key.
   */
  target: string;
  addedAt: string | null;
}

export interface ServerAlertDestinationTestResult {
  took: boolean;
  // Why it was not taken, or what did not go as it would have to in an outage.
  said: string | null;
}

/*
 * Why the server refuses a destination, in its words
 * (rust/crates/ou-workers/tests/fixtures/outage_notifications.json): the card
 * says each in the reader's language.
 */
export const SERVER_ALERT_DESTINATION_PROBLEMS: {
  kind: string;
  name: string;
  url: string;
  slackUrl: string;
  teamsUrl: string;
  secret: string;
  key: string;
  apiKey: string;
  project: string;
  onCallPolicy: string;
  tooMany: string;
  notFound: string;
} = {
  kind: translationKey("Choose where to send the notifications."),
  name: translationKey("Give the destination a name of up to 100 characters."),
  url: translationKey("Enter an address that starts with https:// or http://."),
  slackUrl: translationKey(
    "Enter a Slack incoming webhook URL. It starts with https://hooks.slack.com/services/.",
  ),
  teamsUrl: translationKey(
    "Enter a Microsoft Teams incoming webhook or workflow URL.",
  ),
  secret: translationKey(
    "Enter a shared secret of 16 to 500 characters. Each event is signed with it.",
  ),
  key: translationKey("Enter the integration key."),
  apiKey: translationKey("Enter a project API key of that OneUptime."),
  project: translationKey("Choose a project on this server."),
  onCallPolicy: translationKey(
    "The on-call policy is an ID: copy it from the policy's page, or leave it empty.",
  ),
  tooMany: translationKey(
    "This server has 10 alert destinations already. Remove one to add another.",
  ),
  notFound: translationKey("This alert destination was removed."),
};

const asRecord: (value: unknown) => Record<string, unknown> = (
  value: unknown,
): Record<string, unknown> => {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
};

const isKind: (value: unknown) => value is ServerAlertDestinationKind = (
  value: unknown,
): value is ServerAlertDestinationKind => {
  return Object.values(ServerAlertDestinationKind).includes(
    value as ServerAlertDestinationKind,
  );
};

export default class ServerAlertDestinationsUtil {
  // The rows, read strictly as the Admin Dashboard gets them.
  public static parseRows(value: unknown): Array<ServerAlertDestinationRow> {
    const list: unknown = asRecord(value)["destinations"];

    if (!Array.isArray(list)) {
      return [];
    }

    const rows: Array<ServerAlertDestinationRow> = [];

    for (const entry of list) {
      const json: Record<string, unknown> = asRecord(entry);

      if (
        typeof json["id"] !== "string" ||
        !isKind(json["kind"]) ||
        typeof json["name"] !== "string"
      ) {
        continue;
      }

      rows.push({
        id: json["id"],
        kind: json["kind"],
        name: json["name"],
        target: typeof json["target"] === "string" ? json["target"] : "",
        addedAt: typeof json["addedAt"] === "string" ? json["addedAt"] : null,
      });
    }

    return rows;
  }

  // A test's answer, read strictly: anything unread was not taken.
  public static parseTestResult(
    value: unknown,
  ): ServerAlertDestinationTestResult {
    const json: Record<string, unknown> = asRecord(value);

    return {
      took: json["took"] === true,
      said:
        typeof json["said"] === "string" && json["said"] ? json["said"] : null,
    };
  }
}
