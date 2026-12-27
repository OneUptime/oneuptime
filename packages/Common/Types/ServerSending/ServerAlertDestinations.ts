import ObjectID from "../ObjectID";
import { translationKey } from "../Translator";
import WebhookAddressMask from "../../Utils/WebhookAddressMask";
import {
  isServerAlertPagedThroughThisServer,
  ServerAlertDestinationReach,
  ServerAlertSubject,
} from "./ServerAlerts";

/*
 * WHERE OUTAGE NOTIFICATIONS GO BESIDE THE MASTER ADMINS (#12789).
 *
 * Master admins were reached three ways: a push to their own devices, one
 * number texted and the Admin Notification Email. The rota that owns the
 * platform is paged through Slack, Microsoft Teams, PagerDuty, Opsgenie or a
 * webhook - or OneUptime itself. So a master admin adds alert destinations
 * on Settings > Emails > Outage Notifications, and every message the
 * server-alerts job decides to send (ServerAlerts, FindingAlerts) goes to
 * each of them too, as one more channel (ServerAlertChannel.Destinations):
 * decided once, by the same rules, and delivered to every destination.
 *
 *   - Webhook: a URL and a shared secret. Each event is a JSON POST
 *     (ServerAlertDestinationEvents), signed with the secret in the
 *     X-OneUptime-Signature header, as a project's webhooks are (#12031).
 *   - Slack and Microsoft Teams: an incoming webhook's URL.
 *   - PagerDuty and Opsgenie: the Events API's routing key, or an API
 *     integration's key, and the region: an incident each finding opens,
 *     resolved when it clears.
 *   - Another OneUptime, or OneUptime Cloud: its URL and a project's API
 *     key. A project on this server: picked from its projects. Either opens
 *     an alert labelled `oneuptime-server` that the project's on-call
 *     pages, and resolves it when it clears. A project on this server goes
 *     down with it, and pages through its email, SMS and background work,
 *     so it never carries what stops those (canCarry), and the card says to
 *     prefer another OneUptime.
 *
 * Kept in GlobalConfig.serverAlertDestinations, encrypted, written by the
 * routes below as OneUptime itself, after they checked what was sent
 * (getProblem). The Admin Dashboard reads rows (toRow): never a secret, a
 * key, or more of an address than a log keeps (WebhookAddressMask).
 *
 * Pure, with no Node or browser APIs.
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

// At most this many: each message waits for every one of them.
export const MAX_SERVER_ALERT_DESTINATIONS: number = 10;

// The label of every alert a OneUptime project is sent: what its on-call rules match.
export const ONEUPTIME_SERVER_ALERT_LABEL: string = "oneuptime-server";

/*
 * Where serverAlertState keeps what each destination that opens an
 * incident or an alert has open, beside the subjects' and the findings'.
 */
export const SERVER_ALERT_DESTINATIONS_STATE_KEY: string = "destinations";

const MAX_NAME_LENGTH: number = 100;
const MAX_URL_LENGTH: number = 2000;
const MAX_SECRET_LENGTH: number = 500;
const MIN_SECRET_LENGTH: number = 16;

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

export const PAGERDUTY_EVENTS_URLS: Record<
  ServerAlertDestinationRegion,
  string
> = {
  [ServerAlertDestinationRegion.US]: "https://events.pagerduty.com/v2/enqueue",
  [ServerAlertDestinationRegion.EU]:
    "https://events.eu.pagerduty.com/v2/enqueue",
};

export const OPSGENIE_ALERTS_URLS: Record<
  ServerAlertDestinationRegion,
  string
> = {
  [ServerAlertDestinationRegion.US]: "https://api.opsgenie.com/v2/alerts",
  [ServerAlertDestinationRegion.EU]: "https://api.eu.opsgenie.com/v2/alerts",
};

export interface ServerAlertDestination {
  id: string;
  kind: ServerAlertDestinationKind;
  // What master admins call it: "Platform on-call".
  name: string;
  // A webhook's, Slack's or Teams' URL; another OneUptime's address.
  url?: string | undefined;
  // The webhook's shared secret: what its events are signed with.
  secret?: string | undefined;
  // PagerDuty's routing key, Opsgenie's API key, another OneUptime's API key.
  key?: string | undefined;
  // PagerDuty's or Opsgenie's region.
  region?: ServerAlertDestinationRegion | undefined;
  // A project on this server.
  projectId?: string | undefined;
  // A OneUptime project's on-call policy its alerts page, beside its rules.
  onCallPolicyId?: string | undefined;
  addedAt: string;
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
 * What each destination that opens something of its own - a PagerDuty or
 * Opsgenie incident, a OneUptime alert - has open, by the event's key: so
 * a cleared finding resolves what it opened, and a resolve that failed is
 * tried again on the job's next look.
 */
export interface ServerAlertDestinationOpen {
  openedAt: string;
  // The alert a OneUptime project opened.
  alertId?: string | undefined;
  // It cleared, and the destination has not taken the resolve yet.
  isResolvePending?: boolean | undefined;
}

export type ServerAlertDestinationState = Record<
  string,
  Record<string, ServerAlertDestinationOpen>
>;

/*
 * Why a destination was refused, in the Admin Dashboard's words (its
 * en.json holds each).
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

const asText: (value: unknown) => string = (value: unknown): string => {
  return typeof value === "string" ? value.trim() : "";
};

const isKind: (value: unknown) => value is ServerAlertDestinationKind = (
  value: unknown,
): value is ServerAlertDestinationKind => {
  return Object.values(ServerAlertDestinationKind).includes(
    value as ServerAlertDestinationKind,
  );
};

const isRegion: (value: unknown) => value is ServerAlertDestinationRegion = (
  value: unknown,
): value is ServerAlertDestinationRegion => {
  return Object.values(ServerAlertDestinationRegion).includes(
    value as ServerAlertDestinationRegion,
  );
};

// An http or https address, with a host, and nothing that is not one.
const isWebAddress: (value: string) => boolean = (value: string): boolean => {
  if (!value || value.length > MAX_URL_LENGTH) {
    return false;
  }

  try {
    const parsed: globalThis.URL = new globalThis.URL(value);

    return (
      (parsed.protocol === "https:" || parsed.protocol === "http:") &&
      Boolean(parsed.hostname)
    );
  } catch {
    return false;
  }
};

// A routing or API key: letters, digits and dashes, as PagerDuty's and Opsgenie's are.
const INTEGRATION_KEY: RegExp = /^[A-Za-z0-9_-]{16,128}$/;

const isIntegrationKey: (value: string) => boolean = (
  value: string,
): boolean => {
  return INTEGRATION_KEY.test(value);
};

export default class ServerAlertDestinationsUtil {
  /*
   * The destinations kept, read strictly: one that is not whole - an
   * unknown kind, no id - is left out, never guessed at.
   */
  public static read(value: unknown): Array<ServerAlertDestination> {
    let list: unknown = value;

    if (typeof value === "string") {
      try {
        list = JSON.parse(value);
      } catch {
        return [];
      }
    }

    if (!Array.isArray(list)) {
      return [];
    }

    const destinations: Array<ServerAlertDestination> = [];

    for (const entry of list) {
      const destination: ServerAlertDestination | null =
        ServerAlertDestinationsUtil.readOne(entry);

      if (
        destination &&
        !destinations.some((one: ServerAlertDestination): boolean => {
          return one.id === destination.id;
        })
      ) {
        destinations.push(destination);
      }
    }

    return destinations.slice(0, MAX_SERVER_ALERT_DESTINATIONS);
  }

  // What is kept: the column is text, encrypted as a whole.
  public static toStored(destinations: Array<ServerAlertDestination>): string {
    return JSON.stringify(destinations);
  }

  /*
   * A destination from what a master admin sent, with its id and when it
   * was added; its problem first (getProblem).
   */
  public static fromInput(data: {
    input: unknown;
    id: string;
    now: Date;
  }): ServerAlertDestination | null {
    const json: Record<string, unknown> = asRecord(data.input);

    if (!isKind(json["kind"])) {
      return null;
    }

    const kind: ServerAlertDestinationKind = json["kind"];
    const destination: ServerAlertDestination = {
      id: data.id,
      kind: kind,
      name: asText(json["name"]),
      addedAt: data.now.toISOString(),
    };

    switch (kind) {
      case ServerAlertDestinationKind.Webhook:
        destination.url = asText(json["url"]);
        destination.secret = asText(json["secret"]);
        break;
      case ServerAlertDestinationKind.Slack:
      case ServerAlertDestinationKind.MicrosoftTeams:
        destination.url = asText(json["url"]);
        break;
      case ServerAlertDestinationKind.PagerDuty:
      case ServerAlertDestinationKind.Opsgenie:
        destination.key = asText(json["key"]);
        destination.region = isRegion(json["region"])
          ? json["region"]
          : ServerAlertDestinationRegion.US;
        break;
      case ServerAlertDestinationKind.RemoteOneUptime:
        destination.url = asText(json["url"]).replace(/\/+$/, "");
        destination.key = asText(json["key"]);
        break;
      case ServerAlertDestinationKind.ProjectOnThisServer:
        destination.projectId = asText(json["projectId"]);
        break;
    }

    if (
      kind === ServerAlertDestinationKind.RemoteOneUptime ||
      kind === ServerAlertDestinationKind.ProjectOnThisServer
    ) {
      const onCallPolicyId: string = asText(json["onCallPolicyId"]);

      if (onCallPolicyId) {
        destination.onCallPolicyId = onCallPolicyId;
      }
    }

    return destination;
  }

  /*
   * Why a destination cannot be kept, in the Admin Dashboard's words
   * (SERVER_ALERT_DESTINATION_PROBLEMS), or null when it can. The server
   * checks more of a Slack or Teams address, and whether a project is one.
   */
  public static getProblem(
    destination: ServerAlertDestination | null,
  ): string | null {
    if (!destination || !isKind(destination.kind)) {
      return SERVER_ALERT_DESTINATION_PROBLEMS.kind;
    }

    if (!destination.name || destination.name.length > MAX_NAME_LENGTH) {
      return SERVER_ALERT_DESTINATION_PROBLEMS.name;
    }

    const url: string = destination.url || "";
    const key: string = destination.key || "";

    switch (destination.kind) {
      case ServerAlertDestinationKind.Webhook: {
        if (!isWebAddress(url)) {
          return SERVER_ALERT_DESTINATION_PROBLEMS.url;
        }

        const secret: string = destination.secret || "";

        if (
          secret.length < MIN_SECRET_LENGTH ||
          secret.length > MAX_SECRET_LENGTH
        ) {
          return SERVER_ALERT_DESTINATION_PROBLEMS.secret;
        }

        return null;
      }
      case ServerAlertDestinationKind.Slack:
        return url.startsWith("https://hooks.slack.com/services/") &&
          isWebAddress(url)
          ? null
          : SERVER_ALERT_DESTINATION_PROBLEMS.slackUrl;
      case ServerAlertDestinationKind.MicrosoftTeams:
        return url.startsWith("https://") && isWebAddress(url)
          ? null
          : SERVER_ALERT_DESTINATION_PROBLEMS.teamsUrl;
      case ServerAlertDestinationKind.PagerDuty:
      case ServerAlertDestinationKind.Opsgenie:
        return isIntegrationKey(key)
          ? null
          : SERVER_ALERT_DESTINATION_PROBLEMS.key;
      case ServerAlertDestinationKind.RemoteOneUptime:
        if (!isWebAddress(url)) {
          return SERVER_ALERT_DESTINATION_PROBLEMS.url;
        }

        if (!ObjectID.isValidUUID(key)) {
          return SERVER_ALERT_DESTINATION_PROBLEMS.apiKey;
        }

        return ServerAlertDestinationsUtil.getOnCallPolicyProblem(destination);
      case ServerAlertDestinationKind.ProjectOnThisServer:
        if (!ObjectID.isValidUUID(destination.projectId || "")) {
          return SERVER_ALERT_DESTINATION_PROBLEMS.project;
        }

        return ServerAlertDestinationsUtil.getOnCallPolicyProblem(destination);
    }

    return SERVER_ALERT_DESTINATION_PROBLEMS.kind;
  }

  // How many destinations reach people elsewhere, and how many are projects on this server.
  public static getReach(
    destinations: Array<ServerAlertDestination>,
  ): ServerAlertDestinationReach {
    let onThisServer: number = 0;

    for (const destination of destinations) {
      if (ServerAlertDestinationsUtil.isOnThisServer(destination)) {
        onThisServer++;
      }
    }

    return {
      elsewhere: destinations.length - onThisServer,
      onThisServer: onThisServer,
    };
  }

  // The reach of the destinations kept, or nothing when there are none.
  public static getReachOf(
    destinations: Array<ServerAlertDestination>,
  ): ServerAlertDestinationReach | undefined {
    return destinations.length > 0
      ? ServerAlertDestinationsUtil.getReach(destinations)
      : undefined;
  }

  public static isOnThisServer(destination: ServerAlertDestination): boolean {
    return destination.kind === ServerAlertDestinationKind.ProjectOnThisServer;
  }

  /*
   * Whether a destination may carry a message about the subject: never one
   * that would be told through what stopped - a project on this server,
   * of what stops it paging (isServerAlertPagedThroughThisServer).
   */
  public static canCarry(
    destination: ServerAlertDestination,
    subject: ServerAlertSubject,
  ): boolean {
    return (
      !ServerAlertDestinationsUtil.isOnThisServer(destination) ||
      !isServerAlertPagedThroughThisServer(subject)
    );
  }

  // Whether a destination opens something of its own that a clear resolves.
  public static opensIncidents(destination: ServerAlertDestination): boolean {
    return [
      ServerAlertDestinationKind.PagerDuty,
      ServerAlertDestinationKind.Opsgenie,
      ServerAlertDestinationKind.RemoteOneUptime,
      ServerAlertDestinationKind.ProjectOnThisServer,
    ].includes(destination.kind);
  }

  // What the Admin Dashboard is shown of one: never a secret or a key.
  public static toRow(
    destination: ServerAlertDestination,
  ): ServerAlertDestinationRow {
    return {
      id: destination.id,
      kind: destination.kind,
      name: destination.name,
      target: ServerAlertDestinationsUtil.getTarget(destination),
      addedAt: destination.addedAt || null,
    };
  }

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

  /*
   * What each destination has open, read strictly, for the destinations
   * that are kept: one removed is forgotten.
   */
  public static readState(data: {
    value: unknown;
    destinations: Array<ServerAlertDestination>;
  }): ServerAlertDestinationState {
    const json: Record<string, unknown> = asRecord(data.value);
    const state: ServerAlertDestinationState = {};

    for (const destination of data.destinations) {
      const opens: Record<string, unknown> = asRecord(json[destination.id]);
      const kept: Record<string, ServerAlertDestinationOpen> = {};

      for (const key of Object.keys(opens)) {
        const open: Record<string, unknown> = asRecord(opens[key]);
        const openedAt: unknown = open["openedAt"];

        if (
          typeof openedAt !== "string" ||
          Number.isNaN(Date.parse(openedAt))
        ) {
          continue;
        }

        kept[key] = {
          openedAt: openedAt,
          ...(typeof open["alertId"] === "string" && open["alertId"]
            ? { alertId: open["alertId"] }
            : {}),
          ...(open["isResolvePending"] === true
            ? { isResolvePending: true }
            : {}),
        };
      }

      if (Object.keys(kept).length > 0) {
        state[destination.id] = kept;
      }
    }

    return state;
  }

  /*
   * One destination as it was kept: its id, kind and fields. One kept
   * before a rule was tightened stays; what it fails says so when it sends.
   */
  private static readOne(value: unknown): ServerAlertDestination | null {
    const json: Record<string, unknown> = asRecord(value);
    const id: string = asText(json["id"]);

    if (!id) {
      return null;
    }

    const destination: ServerAlertDestination | null =
      ServerAlertDestinationsUtil.fromInput({
        input: json,
        id: id,
        now: new Date(0),
      });

    if (!destination) {
      return null;
    }

    const addedAt: string = asText(json["addedAt"]);

    destination.addedAt = Number.isNaN(Date.parse(addedAt)) ? "" : addedAt;

    return destination;
  }

  private static getOnCallPolicyProblem(
    destination: ServerAlertDestination,
  ): string | null {
    return destination.onCallPolicyId &&
      !ObjectID.isValidUUID(destination.onCallPolicyId)
      ? SERVER_ALERT_DESTINATION_PROBLEMS.onCallPolicy
      : null;
  }

  private static getTarget(destination: ServerAlertDestination): string {
    switch (destination.kind) {
      case ServerAlertDestinationKind.PagerDuty:
        return WebhookAddressMask.mask(
          PAGERDUTY_EVENTS_URLS[
            destination.region || ServerAlertDestinationRegion.US
          ],
        );
      case ServerAlertDestinationKind.Opsgenie:
        return WebhookAddressMask.mask(
          OPSGENIE_ALERTS_URLS[
            destination.region || ServerAlertDestinationRegion.US
          ],
        );
      case ServerAlertDestinationKind.ProjectOnThisServer:
        return destination.projectId || "";
      default:
        return WebhookAddressMask.mask(destination.url || "");
    }
  }
}
