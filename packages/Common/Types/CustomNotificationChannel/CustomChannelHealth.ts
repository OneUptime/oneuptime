import { JSONObject } from "../JSON";
import ServerSendingStatusUtil, {
  ServerSendingHealthEntry,
} from "../ServerSending/ServerSendingStatus";

/*
 * HOW A CUSTOM CHANNEL'S PAGES GO (#12943).
 *
 * A custom channel is often how a page reaches a phone at all - the
 * company's own app in place of push - and one can page everyone in every
 * project. When its service went down, every page through it failed once
 * its retries ran out, and only the server's log said so: the people paged
 * saw "Not delivered" on their on-call log rows, and the installation's
 * admin, the only one who can fix it, saw nothing.
 *
 * So each channel keeps the entry the server's own channels keep, written
 * by the same rules (ServerSendingStatusUtil): when a page last got
 * through, since when they have been failing, and why - the HTTP status
 * its service answered, or how it did not answer - with how many attempts
 * the last failed page took. News is written at once - the first page that
 * gets through, the first that fails, a new reason - and the same news at
 * most once an hour. A page that gets through clears it, a test included;
 * saving a new URL or secret starts it again (CustomNotificationChannelService).
 *
 * What is kept is in OneUptime's words, never the service's answer or the
 * error a request threw: either can carry the URL, which is the admin's
 * alone. Only master admins read the column (CustomNotificationChannel).
 *
 * Read by the Admin Dashboard's Custom Channels page, by OneUptime Health
 * (a finding, to fix when the channel pages everyone) and by the master
 * admins' Outage Notifications (server_alert_subjects in Rust).
 *
 * Pure, with no Node or browser APIs.
 */

// How a page did not get through.
export enum CustomChannelFailure {
  // The service answered, with a status other than 2xx.
  HttpStatus = "http-status",
  // It did not answer in time.
  Timeout = "timeout",
  // Nothing took the connection at its address.
  ConnectionRefused = "connection-refused",
  // Its host name was not found.
  HostNotFound = "host-not-found",
  // Its TLS certificate was refused: expired, self-signed, for another name.
  Certificate = "certificate",
  // Anything else that left the request without an answer.
  NoAnswer = "no-answer",
  // Its URL was refused before anything was sent (SafeWebhookRequest).
  UrlRefused = "url-refused",
  // The broker rejected the channel's credentials or authorization.
  AuthenticationFailed = "authentication-failed",
  // The broker refused the connection or publish.
  BrokerRefused = "broker-refused",
}

// Where a channel stands.
export enum CustomChannelHealthState {
  // No page has got through it or failed since its URL or secret were saved.
  Untested = "untested",
  // The last page got through.
  Working = "working",
  // Pages have failed since `failingSince`.
  Failing = "failing",
}

/*
 * What a channel keeps of its pages: the server's channels' entry, and of
 * the last page that failed, how, the status its service answered and how
 * many attempts it took.
 */
export interface CustomChannelHealthEntry extends ServerSendingHealthEntry {
  failure?: CustomChannelFailure | undefined;
  statusCode?: number | undefined;
  attempts?: number | undefined;
}

// How one page, or one test, went.
export type CustomChannelOutcome =
  | {
      isDelivered: true;
    }
  | {
      isDelivered: false;
      failure: CustomChannelFailure;
      // The status the service answered the last attempt, when it did.
      statusCode?: number | undefined;
      attempts: number;
    };

/*
 * A channel that is on, as OneUptime Health and the Outage Notifications
 * read it: its name, whether it pages everyone, and where it stands.
 */
export interface CustomChannelHealthFact {
  // The channel's id, which names its finding in OneUptime Health.
  id: string;
  name: string;
  pagesEveryone: boolean;
  state: CustomChannelHealthState;
  lastDeliveredAt: string | null;
  failingSince: string | null;
  failure: CustomChannelFailure | null;
  statusCode: number | null;
  // Why, in OneUptime's English words: "HTTP 503", "no answer in time".
  reason: string | null;
}

// The most attempts a page is said to have taken.
const MAX_ATTEMPTS: number = 100;

/*
 * Why a page failed, in English, for the log, the terminals and the Outage
 * Notifications. The Admin Dashboard says the same in its reader's
 * language (CustomChannelHealthCell).
 */
const REASONS: Readonly<Record<CustomChannelFailure, string>> = {
  [CustomChannelFailure.HttpStatus]: "an HTTP error",
  [CustomChannelFailure.Timeout]: "no answer in time",
  [CustomChannelFailure.ConnectionRefused]: "connection refused",
  [CustomChannelFailure.HostNotFound]: "host name not found",
  [CustomChannelFailure.Certificate]: "TLS certificate refused",
  [CustomChannelFailure.NoAnswer]: "no answer",
  [CustomChannelFailure.UrlRefused]: "URL not allowed",
  [CustomChannelFailure.AuthenticationFailed]: "authentication refused",
  [CustomChannelFailure.BrokerRefused]: "broker refused delivery",
};

/*
 * How a request that got no answer failed, read from what it threw
 * (Node's and axios's codes in its message). Checked in this order: a TLS
 * error can mention a reset, and a timeout a refusal.
 */
const NO_ANSWER_PATTERNS: ReadonlyArray<{
  failure: CustomChannelFailure;
  pattern: RegExp;
}> = [
  {
    failure: CustomChannelFailure.Certificate,
    pattern:
      /certificate|CERT_|self[- ]signed|UNABLE_TO_VERIFY|altnames|SSL routines|ERR_TLS|ERR_SSL|tlsv1 alert|sslv3 alert/i,
  },
  {
    failure: CustomChannelFailure.Timeout,
    pattern: /timeout|timed out|ETIMEDOUT|ESOCKETTIMEDOUT|ECONNABORTED/i,
  },
  {
    failure: CustomChannelFailure.HostNotFound,
    pattern:
      /ENOTFOUND|EAI_AGAIN|getaddrinfo|could not be resolved|resolved to no addresses/i,
  },
  {
    failure: CustomChannelFailure.ConnectionRefused,
    pattern: /ECONNREFUSED|connection refused/i,
  },
];

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const isFailure: (value: unknown) => value is CustomChannelFailure = (
  value: unknown,
): value is CustomChannelFailure => {
  return Object.values(CustomChannelFailure).includes(
    value as CustomChannelFailure,
  );
};

const readStatusCode: (value: unknown) => number | undefined = (
  value: unknown,
): number | undefined => {
  return typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 100 &&
    value <= 599
    ? value
    : undefined;
};

const readAttempts: (value: unknown) => number | undefined = (
  value: unknown,
): number | undefined => {
  return typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 0 &&
    value <= MAX_ATTEMPTS
    ? value
    : undefined;
};

export default class CustomChannelHealthUtil {
  // A channel's entry, read whole from whatever was stored.
  public static readEntry(value: unknown): CustomChannelHealthEntry {
    const entry: CustomChannelHealthEntry =
      ServerSendingStatusUtil.readEntry(value);

    if (!isObject(value)) {
      return entry;
    }

    if (isFailure(value["failure"])) {
      entry.failure = value["failure"];
    }

    const statusCode: number | undefined = readStatusCode(value["statusCode"]);

    if (statusCode !== undefined) {
      entry.statusCode = statusCode;
    }

    const attempts: number | undefined = readAttempts(value["attempts"]);

    if (attempts !== undefined) {
      entry.attempts = attempts;
    }

    return entry;
  }

  public static toJSON(entry: CustomChannelHealthEntry): JSONObject {
    return JSON.parse(JSON.stringify(entry)) as JSONObject;
  }

  // Why a page failed, in English: "HTTP 503", "no answer in time".
  public static getReason(data: {
    failure: CustomChannelFailure;
    statusCode?: number | null | undefined;
  }): string {
    if (data.failure === CustomChannelFailure.HttpStatus && data.statusCode) {
      return `HTTP ${data.statusCode}`;
    }

    return REASONS[data.failure];
  }

  /*
   * How a request that got no answer failed, from what it threw. What it
   * threw is never kept: it can name the URL.
   */
  public static getNoAnswerFailure(
    error: string | null | undefined,
  ): CustomChannelFailure {
    const text: string = error || "";

    for (const entry of NO_ANSWER_PATTERNS) {
      if (entry.pattern.test(text)) {
        return entry.failure;
      }
    }

    return CustomChannelFailure.NoAnswer;
  }

  /*
   * Whether how a page went is news worth a write (ServerSendingStatusUtil's
   * rules): the first that gets through, the first after failures, the
   * first failure, a new reason, or the same news an hour later.
   */
  public static isNews(
    entry: CustomChannelHealthEntry,
    outcome: CustomChannelOutcome,
    now: Date,
  ): boolean {
    if (outcome.isDelivered) {
      return ServerSendingStatusUtil.shouldWriteSucceeded(entry, now);
    }

    return ServerSendingStatusUtil.shouldWriteFailed(
      entry,
      CustomChannelHealthUtil.getReason(outcome),
      now,
    );
  }

  // The entry after a page went as it did.
  public static withOutcome(
    entry: CustomChannelHealthEntry,
    outcome: CustomChannelOutcome,
    now: Date,
  ): CustomChannelHealthEntry {
    if (outcome.isDelivered) {
      return ServerSendingStatusUtil.withSucceeded(
        entry,
        now,
      ) as CustomChannelHealthEntry;
    }

    const next: CustomChannelHealthEntry = {
      ...ServerSendingStatusUtil.withFailed(
        entry,
        CustomChannelHealthUtil.getReason(outcome),
        now,
      ),
      failure: outcome.failure,
    };

    const statusCode: number | undefined = readStatusCode(outcome.statusCode);

    if (statusCode !== undefined) {
      next.statusCode = statusCode;
    } else {
      delete next.statusCode;
    }

    const attempts: number | undefined = readAttempts(outcome.attempts);

    if (attempts !== undefined) {
      next.attempts = attempts;
    } else {
      delete next.attempts;
    }

    return next;
  }

  public static getState(
    entry: CustomChannelHealthEntry,
  ): CustomChannelHealthState {
    if (entry.failingSince) {
      return CustomChannelHealthState.Failing;
    }

    if (entry.lastSucceededAt) {
      return CustomChannelHealthState.Working;
    }

    return CustomChannelHealthState.Untested;
  }

  // A channel that is on, where it stands, from its stored column.
  public static getFact(data: {
    id: string;
    name: string | null | undefined;
    pagesEveryone: boolean;
    deliveryHealth: unknown;
  }): CustomChannelHealthFact {
    const entry: CustomChannelHealthEntry = CustomChannelHealthUtil.readEntry(
      data.deliveryHealth,
    );

    const state: CustomChannelHealthState =
      CustomChannelHealthUtil.getState(entry);

    const isFailing: boolean = state === CustomChannelHealthState.Failing;
    const failure: CustomChannelFailure | null = isFailing
      ? entry.failure || CustomChannelFailure.NoAnswer
      : null;

    return {
      id: data.id,
      name: (data.name || "").trim() || "Custom channel",
      pagesEveryone: data.pagesEveryone,
      state: state,
      lastDeliveredAt: entry.lastSucceededAt,
      failingSince: isFailing ? entry.failingSince : null,
      failure: failure,
      statusCode: isFailing ? entry.statusCode || null : null,
      reason: failure
        ? CustomChannelHealthUtil.getReason({
            failure: failure,
            statusCode: entry.statusCode,
          })
        : null,
    };
  }

  // The channels failing now, those that page everyone first.
  public static getFailing(
    facts: Array<CustomChannelHealthFact> | null | undefined,
  ): Array<CustomChannelHealthFact> {
    const failing: Array<CustomChannelHealthFact> = (facts || []).filter(
      (fact: CustomChannelHealthFact): boolean => {
        return fact.state === CustomChannelHealthState.Failing;
      },
    );

    return [
      ...failing.filter((fact: CustomChannelHealthFact): boolean => {
        return fact.pagesEveryone;
      }),
      ...failing.filter((fact: CustomChannelHealthFact): boolean => {
        return !fact.pagesEveryone;
      }),
    ];
  }
}
