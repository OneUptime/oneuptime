import { JSONObject, JSONValue } from "../JSON";
import { ScrubbedAddressSignal } from "../../Utils/SecurityEvent/ScrubbedAddress";

/*
 * WHERE A STEP OF A CASE'S RESPONSE PLAN POINTS, AS A DESCRIPTOR (#10340):
 * the traces of its requests, the security events about an address, a user
 * or a host in the product that holds it, the scrub rules that hid an
 * address. The plan and its checks' evidence say what to open; each reader
 * turns it into its own address - the Dashboard into a route of its own
 * (SecurityCaseResponseLinks.ts there), the mobile app and OneUptime AI into
 * theirs - so one plan is built the same on the server and in the browser,
 * with no app's routes in it.
 *
 * Kept in a check's evidence (SecurityCaseStepCheck.evidence), so read back
 * with readResponseLink: a stored link is data, and only what fits a kind is
 * kept.
 */

export enum ResponseLinkKind {
  // The Traces explorer on these traces.
  OpenTraces = "OpenTraces",
  // The Security Events explorer on the events that name a value.
  OpenEvents = "OpenEvents",
  // A page of the product that holds the evidence: a user in Okta, a host in CrowdStrike.
  OpenProvider = "OpenProvider",
  // The Scrub Rules of the logs or the traces: where a rule hid a case's address (#10397).
  OpenScrubRules = "OpenScrubRules",
  // The project's Blocklist, on the block of an address or a range (#10562).
  OpenBlocklist = "OpenBlocklist",
  /*
   * Cloud → Connect, on the form of the cloud connection a step's line
   * means: the AWS connection to turn Security case checks on for - or
   * the page itself, to connect one (#11039).
   */
  OpenCloudConnection = "OpenCloudConnection",
  /*
   * Security Events → Connections, on the form of the connection a step's
   * line means: the Google Workspace connection whose delegation lacks a
   * scope - or the page itself, to connect a product (#11376).
   */
  OpenSecurityEventConnection = "OpenSecurityEventConnection",
}

// The most traces a link carries.
export const RESPONSE_LINK_MAX_TRACES: number = 20;

// The longest value or address a stored link keeps.
const MAX_TEXT_LENGTH: number = 2048;

// An https address, with nothing after it but more of the address.
const HTTPS_ADDRESS: RegExp = /^https:\/\/[^\s]+$/i;

// An IPv4 or IPv6 address or range, as the Blocklist writes one: hex digits, dots, colons and a length.
const BLOCK_VALUE: RegExp = /^[0-9a-f.:]+(\/\d{1,3})?$/i;

// A record's id, as OneUptime writes one: a UUID.
const RECORD_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export interface ResponseTracesLink {
  kind: ResponseLinkKind.OpenTraces;
  traceIds: Array<string>;
  // The window to open them over, as ISO times: both or neither.
  startTime?: string | undefined;
  endTime?: string | undefined;
}

export interface ResponseEventsLink {
  kind: ResponseLinkKind.OpenEvents;
  // The value the events name, as an observable: an address, a user, a host.
  observable: string;
  startTime: string;
  endTime: string;
}

export interface ResponseProviderLink {
  kind: ResponseLinkKind.OpenProvider;
  // The product, as its name is written: "Okta", "CrowdStrike Falcon".
  provider: string;
  // An https address in that product.
  url: string;
}

export interface ResponseScrubRulesLink {
  kind: ResponseLinkKind.OpenScrubRules;
  // The kind of record the rule hid the address, or the user, in.
  signal: ScrubbedAddressSignal;
}

export interface ResponseBlocklistLink {
  kind: ResponseLinkKind.OpenBlocklist;
  // The block's value, as blocks are written: an address or a range.
  value: string;
}

export interface ResponseCloudConnectionLink {
  kind: ResponseLinkKind.OpenCloudConnection;
  // The connection whose form opens on Cloud → Connect: none for the page itself.
  connectionId?: string | undefined;
}

export interface ResponseSecurityEventConnectionLink {
  kind: ResponseLinkKind.OpenSecurityEventConnection;
  // The connection whose form opens on Security Events → Connections: none for the page itself.
  connectionId?: string | undefined;
}

export type ResponseLink =
  | ResponseTracesLink
  | ResponseEventsLink
  | ResponseProviderLink
  | ResponseScrubRulesLink
  | ResponseBlocklistLink
  | ResponseCloudConnectionLink
  | ResponseSecurityEventConnectionLink;

function readText(value: JSONValue | undefined): string {
  return typeof value === "string"
    ? value.trim().slice(0, MAX_TEXT_LENGTH)
    : "";
}

function readTime(value: JSONValue | undefined): string {
  const text: string = readText(value);

  return text && !Number.isNaN(new Date(text).getTime()) ? text : "";
}

/*
 * A link as stored, read back: null for anything that is not one of the
 * kinds, or that misses what its kind needs. A provider's address is kept
 * only when it is https.
 */
export function readResponseLink(value: unknown): ResponseLink | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const link: JSONObject = value as JSONObject;

  switch (link["kind"]) {
    case ResponseLinkKind.OpenTraces: {
      const traceIds: Array<string> = Array.isArray(link["traceIds"])
        ? Array.from(
            new Set(
              (link["traceIds"] as Array<JSONValue>)
                .map((traceId: JSONValue): string => {
                  return readText(traceId);
                })
                .filter(Boolean),
            ),
          ).slice(0, RESPONSE_LINK_MAX_TRACES)
        : [];
      const startTime: string = readTime(link["startTime"]);
      const endTime: string = readTime(link["endTime"]);

      if (traceIds.length === 0) {
        return null;
      }

      return {
        kind: ResponseLinkKind.OpenTraces,
        traceIds,
        ...(startTime && endTime ? { startTime, endTime } : {}),
      };
    }

    case ResponseLinkKind.OpenEvents: {
      const observable: string = readText(link["observable"]);
      const startTime: string = readTime(link["startTime"]);
      const endTime: string = readTime(link["endTime"]);

      return observable && startTime && endTime
        ? { kind: ResponseLinkKind.OpenEvents, observable, startTime, endTime }
        : null;
    }

    case ResponseLinkKind.OpenProvider: {
      const provider: string = readText(link["provider"]);
      const url: string = readText(link["url"]);

      return provider && HTTPS_ADDRESS.test(url)
        ? { kind: ResponseLinkKind.OpenProvider, provider, url }
        : null;
    }

    case ResponseLinkKind.OpenScrubRules: {
      const signal: JSONValue | undefined = link["signal"];

      return signal === "log" || signal === "trace"
        ? { kind: ResponseLinkKind.OpenScrubRules, signal }
        : null;
    }

    // Only an address or a range, written as blocks are: never anything else.
    case ResponseLinkKind.OpenBlocklist: {
      const value: string = readText(link["value"]);

      return value && BLOCK_VALUE.test(value) && value.length <= 64
        ? { kind: ResponseLinkKind.OpenBlocklist, value }
        : null;
    }

    /*
     * Cloud → Connect (#11039), on a connection by its id - and only an id:
     * anything else stored there is the page itself, never a guess at a
     * connection.
     */
    case ResponseLinkKind.OpenCloudConnection: {
      const connectionId: string = readText(link["connectionId"]);

      return RECORD_ID.test(connectionId)
        ? {
            kind: ResponseLinkKind.OpenCloudConnection,
            connectionId: connectionId.toLowerCase(),
          }
        : { kind: ResponseLinkKind.OpenCloudConnection };
    }

    // Security Events → Connections (#11376), the same way: an id, or the page itself.
    case ResponseLinkKind.OpenSecurityEventConnection: {
      const connectionId: string = readText(link["connectionId"]);

      return RECORD_ID.test(connectionId)
        ? {
            kind: ResponseLinkKind.OpenSecurityEventConnection,
            connectionId: connectionId.toLowerCase(),
          }
        : { kind: ResponseLinkKind.OpenSecurityEventConnection };
    }

    default:
      return null;
  }
}
