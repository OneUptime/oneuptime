import {
  ServerSetupCheckId,
  ServerSetupCheckResult,
  ServerSetupChecklistAnswer,
  ServerSetupStatus,
} from "../ServerSetup/ServerSetupChecklist";
import { translationKey } from "../Translator";

/*
 * WHY THE SERVER'S EMAIL, SMS, CALLS OR PUSH FAIL, IN ADMIN HEALTH AND
 * `npm run doctor` (#12942).
 *
 * Admin Health, `npm run doctor` and the support bundle said "SMS and
 * calls: Failing: SMS or calls have not gone out since ..." and no more,
 * while the checklist's check carried what Twilio answered, and the Setup
 * page showed it. Now a failing check that says why does so there too, in
 * the provider's words - scrubbed of anything that looks like a secret
 * where the facts are read (AdminHealth), and cut to what a line shows -
 * in words of its own: the checklist's status words are left as they are.
 *
 * And a channel that pages people - SMS and calls, push - that was set up
 * and now fails is something to fix, not worth a look: `npm run doctor`
 * exits 1 for it. Not set up yet, or not tried yet, stays as it was.
 *
 * A channel whose provider refused the server's credentials when they
 * were last checked, without sending (#12949), says that, and when they
 * were checked, rather than that nothing has gone out.
 */

// The longest reason a finding carries: what one line of a terminal shows.
export const MAX_INSTALLATION_HEALTH_SETUP_REASON_LENGTH: number = 300;

/*
 * A failing check's words with why, by check: each the checklist's status
 * words (SERVER_SETUP_STATUS_WORDS, SERVER_SETUP_UNDELIVERED_WORDS), then
 * what the provider said, as the Setup page says it. Keys of the Admin
 * Dashboard's locales.
 */
export const INSTALLATION_HEALTH_SETUP_REASON_WORDS: {
  email: string;
  smsAndCalls: string;
  smsAndCallsUndelivered: string;
  push: string;
  pushUndelivered: string;
  credentialsRefused: string;
} = {
  email: translationKey(
    "Failing: emails have not gone out since {{time}}. {{sentThrough}} said: {{reason}}",
  ),
  smsAndCalls: translationKey(
    "Failing: SMS or calls have not gone out since {{time}}. {{sentThrough}} said: {{reason}}",
  ),
  smsAndCallsUndelivered: translationKey(
    "Failing: SMS or calls sent since {{time}} were not delivered. {{sentThrough}} said: {{reason}}",
  ),
  push: translationKey(
    "Failing: push notifications have not gone out since {{time}}. The push service said: {{reason}}",
  ),
  pushUndelivered: translationKey(
    "Failing: push notifications sent since {{time}} were not delivered. {{reason}}",
  ),
  // Email's, or SMS and calls', refused when they were checked (#12949).
  credentialsRefused: translationKey(
    "Failing: {{sentThrough}} refused this server's credentials when they were checked on {{time}}. {{sentThrough}} said: {{reason}}",
  ),
};

// Who refused the credentials, when the check does not say whom it sent through.
const UNNAMED_PROVIDER: string = "The provider";

// The checks whose credentials the server checks (#12949).
const CREDENTIALS_CHECKS: ReadonlyArray<ServerSetupCheckId> = [
  ServerSetupCheckId.Email,
  ServerSetupCheckId.SmsAndCalls,
];

// The checks of channels that page people: failing, they are something to fix.
const PAGING_CHANNEL_CHECKS: ReadonlyArray<ServerSetupCheckId> = [
  ServerSetupCheckId.SmsAndCalls,
  ServerSetupCheckId.BrowserPush,
];

// A reason as a finding carries it: trimmed, on one line, cut to what a line shows.
function readReason(reason: string | null | undefined): string | null {
  const text: string = (reason || "").replace(/\s+/g, " ").trim();

  if (!text) {
    return null;
  }

  if (text.length <= MAX_INSTALLATION_HEALTH_SETUP_REASON_LENGTH) {
    return text;
  }

  return `${text.slice(0, MAX_INSTALLATION_HEALTH_SETUP_REASON_LENGTH - 1).trimEnd()}…`;
}

export default class InstallationHealthSetupReason {
  /*
   * Whether a check is of a channel that pages people, set up and now
   * failing: something to fix.
   */
  public static isPagingChannelFailing(check: ServerSetupCheckResult): boolean {
    return (
      check.status === ServerSetupStatus.Failing &&
      PAGING_CHANNEL_CHECKS.includes(check.id)
    );
  }

  /*
   * A failing check's words with why, or null when it says no why - or,
   * for email, SMS and calls, not whom it was sent through - and the
   * checklist's words are said alone.
   */
  public static getWords(check: ServerSetupCheckResult): string | null {
    if (
      check.status !== ServerSetupStatus.Failing ||
      !readReason(check.reason)
    ) {
      return null;
    }

    const hasSentThrough: boolean = Boolean((check.sentThrough || "").trim());

    // The credentials refused when they were checked (#12949).
    if (check.isCredentialsRefused && CREDENTIALS_CHECKS.includes(check.id)) {
      return INSTALLATION_HEALTH_SETUP_REASON_WORDS.credentialsRefused;
    }

    switch (check.id) {
      case ServerSetupCheckId.Email:
        return hasSentThrough
          ? INSTALLATION_HEALTH_SETUP_REASON_WORDS.email
          : null;
      case ServerSetupCheckId.SmsAndCalls:
        if (!hasSentThrough) {
          return null;
        }

        return check.isUndelivered
          ? INSTALLATION_HEALTH_SETUP_REASON_WORDS.smsAndCallsUndelivered
          : INSTALLATION_HEALTH_SETUP_REASON_WORDS.smsAndCalls;
      case ServerSetupCheckId.BrowserPush:
        return check.isUndelivered
          ? INSTALLATION_HEALTH_SETUP_REASON_WORDS.pushUndelivered
          : INSTALLATION_HEALTH_SETUP_REASON_WORDS.push;
      default:
        return null;
    }
  }

  // What the words with why are filled with, beside the time.
  public static getValues(
    check: ServerSetupCheckResult,
  ): Record<string, string> {
    const values: Record<string, string> = {};
    const reason: string | null = readReason(check.reason);
    const sentThrough: string = (check.sentThrough || "").trim();

    if (check.status === ServerSetupStatus.Failing && reason) {
      values["reason"] = reason;
    }

    if (sentThrough) {
      values["sentThrough"] = sentThrough;
    } else if (
      check.status === ServerSetupStatus.Failing &&
      check.isCredentialsRefused &&
      CREDENTIALS_CHECKS.includes(check.id)
    ) {
      values["sentThrough"] = UNNAMED_PROVIDER;
    }

    return values;
  }

  /*
   * The checklist's answer with what each provider said scrubbed by
   * `scrub` - the support bundle's scrubber, where the server reads its
   * health - the checks' reasons and their channels' last failures.
   */
  public static withScrubbedReasons(
    answer: ServerSetupChecklistAnswer,
    scrub: (text: string) => string,
  ): ServerSetupChecklistAnswer {
    return {
      ...answer,
      checks: answer.checks.map(
        (check: ServerSetupCheckResult): ServerSetupCheckResult => {
          return {
            ...check,
            reason: check.reason ? scrub(check.reason) : check.reason,
            channels: (check.channels || []).map(
              (
                channel: ServerSetupCheckResult["channels"][number],
              ): ServerSetupCheckResult["channels"][number] => {
                return {
                  ...channel,
                  lastFailure: channel.lastFailure
                    ? scrub(channel.lastFailure)
                    : channel.lastFailure,
                };
              },
            ),
          };
        },
      ),
    };
  }
}
