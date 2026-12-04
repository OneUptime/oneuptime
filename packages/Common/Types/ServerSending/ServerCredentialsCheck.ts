import type { ServerSendingHealthEntry } from "./ServerSendingStatus";

/*
 * WHETHER THE PROVIDERS STILL TAKE THE SERVER'S OWN CREDENTIALS (#12949).
 *
 * A channel's state changed only when something was sent. On a quiet
 * server with no incident for weeks, a rotated Twilio auth token, a
 * suspended Twilio account, an expired SendGrid or Postmark key, a revoked
 * Telegram bot token or an expired Meta access token all read "Working"
 * until the next page failed.
 *
 * So a worker job (Workers/Jobs/ServerSending/CheckServerCredentials) asks
 * each provider the server's own email, SMS, calls, WhatsApp and Telegram
 * go out through, once a day and within minutes of their settings being
 * saved, with a request that reads and never sends
 * (Notification/Utils/ServerCredentialsChecks). What it found is kept on
 * the channel's own entry (ServerSendingHealthEntry), not as a state of
 * its own:
 *
 *   - credentialsCheckedAt     when the check last ran;
 *   - credentialsProblem       what the provider said when it refused the
 *                              credentials or the account - in its words -
 *                              while it does: the channel is Failing;
 *   - credentialsFailingSince  since when it has;
 *   - credentialsUnchecked     why the last check could not tell: the
 *                              provider was not reached or failed itself,
 *                              or the key may only send. It says nothing
 *                              of the channel.
 *
 * A check that passed is never a message that went out: lastSucceededAt
 * is left as it was, so a channel nobody has tested stays untested. A
 * send that goes out ends a refusal (ServerSendingStatusUtil.withSucceeded):
 * the credentials work. Saving the channel's settings forgets the entry,
 * so the job checks the new ones at its next run.
 *
 * Pure, with no Node or browser APIs.
 */

export enum ServerCredentialsCheckResult {
  // The provider took the credentials, and the account may send.
  Accepted = "accepted",
  // It refused them, or the account is suspended or closed: `reason` says what it said.
  Refused = "refused",
  // The check could not tell: `reason` says why.
  Unchecked = "unchecked",
}

// What one check found.
export interface ServerCredentialsCheckOutcome {
  result: ServerCredentialsCheckResult;
  // What the provider said (Refused), or why the check could not tell (Unchecked).
  reason?: string | undefined;
}

/*
 * How long after a check the next one is due: a day, less the hour a
 * check may come late by, so the credentials are never more than a day
 * from their last check.
 */
export const SERVER_CREDENTIALS_CHECK_INTERVAL_MS: number = 23 * 60 * 60 * 1000;

/*
 * How long after a check that found the credentials refused, or could not
 * tell, the next one is due: an hour, so a fix made at the provider shows
 * within one.
 */
export const SERVER_CREDENTIALS_RECHECK_INTERVAL_MS: number = 60 * 60 * 1000;

// The longest reason kept: a provider's answer can be long.
export const MAX_SERVER_CREDENTIALS_REASON_LENGTH: number = 500;

const DEFAULT_REFUSED_REASON: string = "The provider refused the credentials.";

const DEFAULT_UNCHECKED_REASON: string = "The provider did not answer.";

const readDate: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" && !(value instanceof Date)) {
    return null;
  }

  const date: Date = value instanceof Date ? value : new Date(value);

  return Number.isNaN(date.getTime()) ? null : date.toISOString();
};

const readReason: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.replace(/\s+/g, " ").trim();

  return text ? text.slice(0, MAX_SERVER_CREDENTIALS_REASON_LENGTH) : null;
};

export default class ServerCredentialsCheck {
  /*
   * The credentials fields of a stored entry, read whole: a field that is
   * not one is left out.
   */
  public static readFields(
    value: Record<string, unknown>,
  ): Partial<ServerSendingHealthEntry> {
    const fields: Partial<ServerSendingHealthEntry> = {};

    const checkedAt: string | null = readDate(value["credentialsCheckedAt"]);

    if (checkedAt) {
      fields.credentialsCheckedAt = checkedAt;
    }

    const problem: string | null = readReason(value["credentialsProblem"]);

    if (problem) {
      fields.credentialsProblem = problem;

      const failingSince: string | null = readDate(
        value["credentialsFailingSince"],
      );

      if (failingSince) {
        fields.credentialsFailingSince = failingSince;
      }
    }

    const unchecked: string | null = readReason(value["credentialsUnchecked"]);

    if (unchecked) {
      fields.credentialsUnchecked = unchecked;
    }

    return fields;
  }

  // Whether the provider refused the credentials when they were last checked.
  public static isRefused(entry: ServerSendingHealthEntry): boolean {
    return Boolean(entry.credentialsProblem);
  }

  /*
   * The entry after a check: when it ran, and what it found. Taken, the
   * credentials are no longer refused; refused, since the first check
   * that refused them; and a check that could not tell leaves a refusal
   * found before as it was, until a check or a send says otherwise.
   * Nothing else of the entry changes: a check is never a send.
   */
  public static withChecked(
    entry: ServerSendingHealthEntry,
    outcome: ServerCredentialsCheckOutcome,
    now: Date,
  ): ServerSendingHealthEntry {
    const next: ServerSendingHealthEntry = {
      ...entry,
      credentialsCheckedAt: now.toISOString(),
    };

    switch (outcome.result) {
      case ServerCredentialsCheckResult.Accepted:
        delete next.credentialsProblem;
        delete next.credentialsFailingSince;
        delete next.credentialsUnchecked;
        break;
      case ServerCredentialsCheckResult.Refused:
        next.credentialsProblem =
          readReason(outcome.reason) || DEFAULT_REFUSED_REASON;
        next.credentialsFailingSince =
          entry.credentialsProblem && entry.credentialsFailingSince
            ? entry.credentialsFailingSince
            : now.toISOString();
        delete next.credentialsUnchecked;
        break;
      default:
        next.credentialsUnchecked =
          readReason(outcome.reason) || DEFAULT_UNCHECKED_REASON;
        break;
    }

    return next;
  }

  /*
   * The entry after a send went out with the credentials it was learned
   * with: they work, whatever a check said before. A refusal it ends takes
   * the check's time with it - that check did not take them - so the next
   * check is due at once.
   */
  public static withSent(
    entry: ServerSendingHealthEntry,
  ): ServerSendingHealthEntry {
    if (!entry.credentialsProblem) {
      return { ...entry };
    }

    const next: ServerSendingHealthEntry = { ...entry };

    delete next.credentialsProblem;
    delete next.credentialsFailingSince;
    delete next.credentialsCheckedAt;
    delete next.credentialsUnchecked;

    return next;
  }

  /*
   * Whether the credentials are due a check at `now`: never checked with
   * these settings, or checked longer ago than the interval - an hour
   * while they are refused or the last check could not tell, else
   * SERVER_CREDENTIALS_CHECK_INTERVAL_MS. A check dated further ahead than
   * that is a clock that went back, and is due too.
   */
  public static isDue(entry: ServerSendingHealthEntry, now: Date): boolean {
    const checkedAt: number = entry.credentialsCheckedAt
      ? new Date(entry.credentialsCheckedAt).getTime()
      : NaN;

    if (Number.isNaN(checkedAt)) {
      return true;
    }

    const interval: number =
      entry.credentialsProblem || entry.credentialsUnchecked
        ? SERVER_CREDENTIALS_RECHECK_INTERVAL_MS
        : SERVER_CREDENTIALS_CHECK_INTERVAL_MS;

    const sinceCheck: number = now.getTime() - checkedAt;

    return sinceCheck >= interval || sinceCheck <= -interval;
  }
}
