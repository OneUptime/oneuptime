import type {
  ServerSendingHealthEntry,
  ServerSendingRecipientRefusal,
} from "./ServerSendingStatus";

/*
 * WHAT CARRIERS AND PUSH SERVICES SAID AFTER THEY TOOK THE SERVER'S
 * MESSAGES (#12936).
 *
 * A provider taking a message is not the message arriving. Twilio accepts
 * every SMS from a US number that is not registered for A2P 10DLC, and the
 * carriers then refuse each one (30034); Expo accepts every push of an app
 * whose credentials Apple or Google refuse, and its receipt says so a
 * quarter of an hour later (InvalidCredentials). The server's channel read
 * Working all along: every page was accepted, and each accepted send said
 * "it went out" again.
 *
 * So what is said after the send - an SMS's final status callback, a
 * call's, a WhatsApp status webhook, an Expo receipt - is kept apart from
 * whether the provider took the send:
 *
 *   - a message delivered ends the failures before it on its way (a report
 *     that names no way ends them all) - and only a message delivered does:
 *     a send the provider accepts never does, so a page accepted while
 *     every SMS is refused neither says SMS works again nor moves since
 *     when it has failed;
 *   - one recipient's (a phone that is off, 30003) is kept with that
 *     recipient, as a refusal at send time is, and says nothing of the
 *     channel (ServerSendingStatusUtil.withRecipientRefused);
 *   - the rest are kept as a streak, and only a pattern of them says the
 *     channel fails (isPattern):
 *       - Account  the account or its credentials, refused: one is enough,
 *                  as every message on its way fails (push credentials
 *                  Apple or Google refuse, a WhatsApp Business account that
 *                  is locked);
 *       - Sender   the sending number's or the account's (30034, 30032, an
 *                  account suspended): five within the hour;
 *       - Unclear  the server's or the recipients' (30007 filtered, 30008, a
 *                  code not known, a call that failed): five within the
 *                  hour, to three recipients at least.
 *
 * "Its way" is what one report can speak for: the number an SMS or a call
 * went out from - a US number refused for A2P 10DLC is not cleared by an
 * SMS that went out from a UK one - or the kind of phone a push went to, as
 * Apple's and Google's credentials are not the same.
 *
 * A failure of the carriers where the message was going keeps where that
 * was too: the calling code of the number it was for (#13031). US carriers
 * refuse every SMS from a number not registered for A2P 10DLC (30034), and
 * the same number still reaches phones in other countries, so only an SMS
 * delivered from it to a number of the same calling code ends that
 * failure. +1 is the US and Canada alike: a number does not say which of
 * them it is in. A failure of the number or the account as a whole - a
 * queue that overflowed, an account suspended - keeps no calling code, and
 * any message delivered from that number ends it.
 *
 * A recipient is counted by a keyed hash the server makes of it
 * (ServerDeliveryOutcome), never kept as written: these failures are not
 * that recipient's, and every admin of the server reads them.
 *
 * Pure, with no Node or browser APIs.
 */

export enum ServerDeliveryFailureKind {
  // One recipient's: kept with that recipient, never the channel's.
  Recipient = "recipient",
  // The account or its credentials, refused: one is enough.
  Account = "account",
  // The sending number's or the account's: five within the hour.
  Sender = "sender",
  // The server's or the recipients': five within the hour, to three recipients.
  Unclear = "unclear",
}

// The kinds a streak keeps: one recipient's is kept with the recipient.
export type ServerDeliveryStreakKind =
  | ServerDeliveryFailureKind.Account
  | ServerDeliveryFailureKind.Sender
  | ServerDeliveryFailureKind.Unclear;

// One message the provider took and could not deliver, as the streak keeps it.
export interface ServerDeliveryFailure {
  // When it was said, as an ISO date.
  at: string;
  kind: ServerDeliveryStreakKind;
  /*
   * The way it went, when the report says: the number it was sent from,
   * the kind of phone a push went to.
   */
  path?: string | undefined;
  /*
   * Where it was going, for a failure of the carriers there (#13031): the
   * calling code of the number it was for, "+1" - never the number.
   */
  destination?: string | undefined;
  // Who it was for, as a keyed hash: never the recipient as written.
  recipientKey?: string | undefined;
}

// How long a streak counts back, for a pattern to form in.
export const SERVER_DELIVERY_FAILURE_WINDOW_MS: number = 60 * 60 * 1000;

// How many messages of the sender's, or failed unclearly, make a pattern.
export const SERVER_DELIVERY_FAILURES_TO_FAIL: number = 5;

// How many recipients unclear failures have to be for, to make a pattern.
export const SERVER_DELIVERY_RECIPIENTS_TO_FAIL: number = 3;

// The most failures a streak keeps, newest first.
export const MAX_SERVER_DELIVERY_FAILURES: number = 10;

/*
 * How often a channel whose delivered messages keep failing on the same way
 * for the same reason writes that down again, once it fails: as a send's
 * failure is (SERVER_SENDING_HEALTH_REWRITE_INTERVAL_MS).
 */
export const SERVER_DELIVERY_REWRITE_INTERVAL_MS: number = 60 * 60 * 1000;

// The longest reason, way and recipient key kept.
const MAX_REASON_LENGTH: number = 500;
const MAX_PATH_LENGTH: number = 64;
const MAX_RECIPIENT_KEY_LENGTH: number = 64;

// A calling code, as where a message was going is kept: "+1", "+44", "+353".
const CALLING_CODE: RegExp = /^\+[1-9]\d{0,2}$/;

// The longest recipient kept, as ServerSendingStatus keeps one.
const MAX_RECIPIENT_LENGTH: number = 320;

const UNKNOWN_REASON: string = "Unknown error.";

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readDate: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" && !(value instanceof Date)) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  return Number.isNaN(date.getTime()) ? null : date.toISOString();
};

const readShortText: (value: unknown, maxLength: number) => string | null = (
  value: unknown,
  maxLength: number,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text && text.length <= maxLength ? text : null;
};

// Where a message was going, as a calling code, or null.
const readDestination: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const code: string = value.trim();

  return CALLING_CODE.test(code) ? code : null;
};

const readReason: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, MAX_REASON_LENGTH) : null;
};

const isSameRecipient: (a: string, b: string) => boolean = (
  a: string,
  b: string,
): boolean => {
  return a.trim().toLowerCase() === b.trim().toLowerCase();
};

// A message delivered: the way it went, where to, and who to.
export interface ServerDeliveredReport {
  path?: string | undefined;
  // The calling code of the number it reached (#13031).
  destination?: string | undefined;
  // Taken off the recipients kept as refused: a message reached them.
  recipient?: string | undefined;
}

// A message not delivered, for a reason that is not one recipient's.
export interface ServerNotDeliveredReport {
  kind: ServerDeliveryStreakKind;
  reason: string;
  path?: string | undefined;
  /*
   * The calling code of the number it was for, for a failure of the
   * carriers there (#13031); left out for one of the number or the account.
   */
  destination?: string | undefined;
  recipientKey?: string | undefined;
}

export default class ServerDeliveryHealth {
  public static isKind(value: unknown): value is ServerDeliveryFailureKind {
    return Object.values(ServerDeliveryFailureKind).includes(
      value as ServerDeliveryFailureKind,
    );
  }

  public static isStreakKind(
    value: unknown,
  ): value is ServerDeliveryStreakKind {
    return (
      value === ServerDeliveryFailureKind.Account ||
      value === ServerDeliveryFailureKind.Sender ||
      value === ServerDeliveryFailureKind.Unclear
    );
  }

  /*
   * The delivery fields of a stored entry, read whole: a failure that is
   * not one is left out, and so is a field that is not one.
   */
  public static readFields(
    value: Record<string, unknown>,
  ): Partial<ServerSendingHealthEntry> {
    const fields: Partial<ServerSendingHealthEntry> = {};
    const failures: Array<ServerDeliveryFailure> = [];

    if (Array.isArray(value["deliveryFailures"])) {
      for (const row of value["deliveryFailures"] as Array<unknown>) {
        const failure: ServerDeliveryFailure | null =
          ServerDeliveryHealth.readFailure(row);

        if (failure) {
          failures.push(failure);
        }

        if (failures.length >= MAX_SERVER_DELIVERY_FAILURES) {
          break;
        }
      }
    }

    if (failures.length > 0) {
      fields.deliveryFailures = failures;
    }

    const failingSince: string | null = readDate(value["deliveryFailingSince"]);

    if (failingSince) {
      fields.deliveryFailingSince = failingSince;
    }

    const lastFailure: string | null = readReason(value["lastDeliveryFailure"]);

    if (lastFailure) {
      fields.lastDeliveryFailure = lastFailure;
    }

    const lastFailedAt: string | null = readDate(value["lastDeliveryFailedAt"]);

    if (lastFailedAt) {
      fields.lastDeliveryFailedAt = lastFailedAt;
    }

    return fields;
  }

  private static readFailure(value: unknown): ServerDeliveryFailure | null {
    if (!isObject(value) || !ServerDeliveryHealth.isStreakKind(value["kind"])) {
      return null;
    }

    const at: string | null = readDate(value["at"]);

    if (!at) {
      return null;
    }

    const failure: ServerDeliveryFailure = { at: at, kind: value["kind"] };

    const path: string | null = readShortText(value["path"], MAX_PATH_LENGTH);

    if (path) {
      failure.path = path;
    }

    const destination: string | null = readDestination(value["destination"]);

    if (destination) {
      failure.destination = destination;
    }

    const recipientKey: string | null = readShortText(
      value["recipientKey"],
      MAX_RECIPIENT_KEY_LENGTH,
    );

    if (recipientKey) {
      failure.recipientKey = recipientKey;
    }

    return failure;
  }

  // Whether messages the provider took are failing to arrive.
  public static isFailing(entry: ServerSendingHealthEntry): boolean {
    return Boolean(entry.deliveryFailingSince);
  }

  /*
   * Since when failures make a pattern that says the channel fails - one
   * of the account's; five of the sender's; or five unclear ones, the
   * sender's counted with them, to three recipients at least - or null
   * when they make none. Since the first failure of the pattern: the
   * oldest of its kind the streak keeps.
   */
  public static getPatternSince(
    failures: Array<ServerDeliveryFailure>,
  ): string | null {
    const ofKinds: (
      kinds: Array<ServerDeliveryStreakKind>,
    ) => Array<ServerDeliveryFailure> = (
      kinds: Array<ServerDeliveryStreakKind>,
    ): Array<ServerDeliveryFailure> => {
      return failures.filter((failure: ServerDeliveryFailure): boolean => {
        return kinds.includes(failure.kind);
      });
    };

    const oldest: (of: Array<ServerDeliveryFailure>) => string = (
      of: Array<ServerDeliveryFailure>,
    ): string => {
      return of.reduce(
        (since: string, failure: ServerDeliveryFailure): string => {
          return failure.at < since ? failure.at : since;
        },
        of[0]!.at,
      );
    };

    const ofTheAccount: Array<ServerDeliveryFailure> = ofKinds([
      ServerDeliveryFailureKind.Account,
    ]);

    if (ofTheAccount.length > 0) {
      return oldest(ofTheAccount);
    }

    const ofTheSender: Array<ServerDeliveryFailure> = ofKinds([
      ServerDeliveryFailureKind.Sender,
    ]);

    if (ofTheSender.length >= SERVER_DELIVERY_FAILURES_TO_FAIL) {
      return oldest(ofTheSender);
    }

    const counted: Array<ServerDeliveryFailure> = ofKinds([
      ServerDeliveryFailureKind.Sender,
      ServerDeliveryFailureKind.Unclear,
    ]);

    if (counted.length < SERVER_DELIVERY_FAILURES_TO_FAIL) {
      return null;
    }

    const recipients: Set<string> = new Set<string>();

    for (const failure of counted) {
      if (failure.recipientKey) {
        recipients.add(failure.recipientKey);
      }
    }

    return recipients.size >= SERVER_DELIVERY_RECIPIENTS_TO_FAIL
      ? oldest(counted)
      : null;
  }

  // The failures of a streak still inside the window at `now`.
  private static withinWindow(
    failures: Array<ServerDeliveryFailure>,
    now: Date,
  ): Array<ServerDeliveryFailure> {
    return failures.filter((failure: ServerDeliveryFailure): boolean => {
      return (
        now.getTime() - new Date(failure.at).getTime() <
        SERVER_DELIVERY_FAILURE_WINDOW_MS
      );
    });
  }

  /*
   * The entry after a message the provider took was not delivered, for a
   * reason that is not one recipient's: kept in the streak, newest first.
   * Failing once the streak makes a pattern, since the first failure of
   * it - and failing it stays, whatever the provider accepts meanwhile,
   * until a message is delivered (withDelivered). While it fails, the
   * streak is kept whole, so that a message delivered on one way leaves
   * the failures of another.
   */
  public static withNotDelivered(
    entry: ServerSendingHealthEntry,
    report: ServerNotDeliveredReport,
    now: Date,
  ): ServerSendingHealthEntry {
    const isFailing: boolean = ServerDeliveryHealth.isFailing(entry);
    const before: Array<ServerDeliveryFailure> = isFailing
      ? entry.deliveryFailures || []
      : ServerDeliveryHealth.withinWindow(entry.deliveryFailures || [], now);

    const added: ServerDeliveryFailure = {
      at: now.toISOString(),
      kind: report.kind,
    };

    const path: string | null = readShortText(report.path, MAX_PATH_LENGTH);

    if (path) {
      added.path = path;
    }

    const destination: string | null = readDestination(report.destination);

    if (destination) {
      added.destination = destination;
    }

    const recipientKey: string | null = readShortText(
      report.recipientKey,
      MAX_RECIPIENT_KEY_LENGTH,
    );

    if (recipientKey) {
      added.recipientKey = recipientKey;
    }

    const streak: Array<ServerDeliveryFailure> = [added, ...before].slice(
      0,
      MAX_SERVER_DELIVERY_FAILURES,
    );

    const next: ServerSendingHealthEntry = {
      ...entry,
      deliveryFailures: streak,
      lastDeliveryFailedAt: now.toISOString(),
      lastDeliveryFailure: readReason(report.reason) || UNKNOWN_REASON,
    };

    if (!isFailing) {
      const since: string | null = ServerDeliveryHealth.getPatternSince(streak);

      if (since) {
        next.deliveryFailingSince = since;
      }
    }

    return next;
  }

  /*
   * Whether a message not delivered is news worth a write: every one until
   * the streak makes a pattern - each counts - then the first on a way, or
   * to a calling code (#13031), the streak does not have yet, a new reason,
   * or the same an hour later.
   */
  public static shouldWriteNotDelivered(
    entry: ServerSendingHealthEntry,
    report: ServerNotDeliveredReport,
    now: Date,
  ): boolean {
    if (!ServerDeliveryHealth.isFailing(entry) || !entry.lastDeliveryFailedAt) {
      return true;
    }

    const path: string | null = readShortText(report.path, MAX_PATH_LENGTH);
    const destination: string | null = readDestination(report.destination);

    if (
      (path || destination) &&
      !(entry.deliveryFailures || []).some(
        (kept: ServerDeliveryFailure): boolean => {
          return (
            (!path || kept.path === path) &&
            (!destination || kept.destination === destination)
          );
        },
      )
    ) {
      return true;
    }

    if (
      (readReason(report.reason) || UNKNOWN_REASON) !==
      entry.lastDeliveryFailure
    ) {
      return true;
    }

    return (
      now.getTime() - new Date(entry.lastDeliveryFailedAt).getTime() >=
      SERVER_DELIVERY_REWRITE_INTERVAL_MS
    );
  }

  /*
   * The failures a message delivered on `path` leaves: those of other ways,
   * and those of the carriers of another calling code than the one it
   * reached (#13031) - one of a number or an account as a whole keeps none.
   */
  private static leftAfterDelivered(
    entry: ServerSendingHealthEntry,
    report: ServerDeliveredReport,
  ): Array<ServerDeliveryFailure> {
    const path: string | null = readShortText(report.path, MAX_PATH_LENGTH);

    if (!path) {
      return [];
    }

    const destination: string | null = readDestination(report.destination);

    return (entry.deliveryFailures || []).filter(
      (failure: ServerDeliveryFailure): boolean => {
        if (failure.path && failure.path !== path) {
          return true;
        }

        return (
          Boolean(failure.destination) && failure.destination !== destination
        );
      },
    );
  }

  // Whether the channel still fails once a message was delivered.
  private static isStillFailing(
    entry: ServerSendingHealthEntry,
    left: Array<ServerDeliveryFailure>,
  ): boolean {
    return (
      ServerDeliveryHealth.isFailing(entry) &&
      ServerDeliveryHealth.getPatternSince(left) !== null
    );
  }

  // The recipient a report names, as it is kept, or null.
  private static readRecipient(value: string | undefined): string | null {
    const recipient: string = (value || "").trim();

    return recipient && recipient.length <= MAX_RECIPIENT_LENGTH
      ? recipient
      : null;
  }

  /*
   * The entry after a message was delivered: the failures before it on its
   * way are over - all of them, for a report that names no way - but those
   * of the carriers of another calling code (#13031), and the channel fails
   * no more, unless what is left still makes a pattern. A recipient kept as
   * refused is taken off: a message reached them.
   */
  public static withDelivered(
    entry: ServerSendingHealthEntry,
    report: ServerDeliveredReport,
  ): ServerSendingHealthEntry {
    const left: Array<ServerDeliveryFailure> =
      ServerDeliveryHealth.leftAfterDelivered(entry, report);

    const next: ServerSendingHealthEntry = { ...entry };

    if (left.length > 0) {
      next.deliveryFailures = left;
    } else {
      delete next.deliveryFailures;
    }

    if (
      ServerDeliveryHealth.isFailing(entry) &&
      !ServerDeliveryHealth.isStillFailing(entry, left)
    ) {
      delete next.deliveryFailingSince;
      delete next.lastDeliveryFailure;
      delete next.lastDeliveryFailedAt;
    }

    const recipient: string | null = ServerDeliveryHealth.readRecipient(
      report.recipient,
    );

    if (recipient) {
      const refusals: Array<ServerSendingRecipientRefusal> = (
        entry.recipientRefusals || []
      ).filter((refusal: ServerSendingRecipientRefusal): boolean => {
        return !isSameRecipient(refusal.recipient, recipient);
      });

      if (refusals.length > 0) {
        next.recipientRefusals = refusals;
      } else {
        delete next.recipientRefusals;
      }
    }

    return next;
  }

  /*
   * Whether a message delivered is news worth a write: only when it ends
   * something - failures on its way, the channel failing, a refusal of its
   * recipient. A server whose messages arrive writes nothing for them.
   */
  public static shouldWriteDelivered(
    entry: ServerSendingHealthEntry,
    report: ServerDeliveredReport,
  ): boolean {
    const left: Array<ServerDeliveryFailure> =
      ServerDeliveryHealth.leftAfterDelivered(entry, report);

    if (left.length !== (entry.deliveryFailures || []).length) {
      return true;
    }

    if (
      ServerDeliveryHealth.isFailing(entry) &&
      !ServerDeliveryHealth.isStillFailing(entry, left)
    ) {
      return true;
    }

    const recipient: string | null = ServerDeliveryHealth.readRecipient(
      report.recipient,
    );

    return Boolean(
      recipient &&
        (entry.recipientRefusals || []).some(
          (refusal: ServerSendingRecipientRefusal): boolean => {
            return isSameRecipient(refusal.recipient, recipient);
          },
        ),
    );
  }
}
