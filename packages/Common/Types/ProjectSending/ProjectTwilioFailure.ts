import TwilioSendFailure from "../CallAndSMS/TwilioSendFailure";
import { ServerSendingFailureScope } from "../ServerSending/ServerSendingStatus";

/*
 * WHOSE PROBLEM AN SMS OR A CALL TWILIO REFUSED IS, FOR A PROJECT'S OWN
 * TWILIO CONFIG (#12937).
 *
 * Twilio answers a refused request with an HTTP status and a code of its
 * own, the code its documentation is indexed by. A code is read as the
 * server's own account reads it (#12941, TwilioSendFailure.getScope), so
 * the two never disagree about whose it is:
 *
 *   - one recipient's: a number that is not a phone number (21211, 21214,
 *     21217), a country the account may not send to or call (21408,
 *     21215), a trial account's unverified number (21608, 21219), someone
 *     who replied STOP (21610), a number the sender cannot reach (21612)
 *     or that is not a mobile (21614). Every other message still goes
 *     out: the config does not fail for it, and the message's log row
 *     says why;
 *   - one that may pass by itself - Twilio asking to slow down (HTTP 429,
 *     20429, 14107), Twilio's own servers failing (an HTTP 5xx), or no
 *     answer from Twilio at all (a timeout, a refused connection, with
 *     neither a status nor a code): the config's problem only once it has
 *     lasted (ServerSendingStatusUtil.withThrottled), so one blip never
 *     marks a config that sends a page a week as failing for that week;
 *   - everything else, a code not listed included: the config's.
 *
 * And of the config's, the ones about the account itself - credentials
 * Twilio does not accept (20003, an HTTP 401), an account it no longer
 * serves (20005) - stop its SMS and its calls alike
 * (ProjectSendingPart.Account).
 *
 * Pure, with no server or browser APIs.
 */

export const TWILIO_ACCOUNT_ERROR_CODES: ReadonlyArray<number> = [20003, 20005];

export interface ProjectTwilioFailure {
  scope: ServerSendingFailureScope;
  // Twilio refused the account itself: its SMS and its calls fail alike.
  isAccountWide: boolean;
  // Twilio's code, as text: "20003". None for a request that never reached it.
  errorCode: string | undefined;
}

// A code or status Twilio wrote as text: digits only.
const DIGITS: RegExp = /^\d+$/;

const readNumber: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }

  if (typeof value === "string" && DIGITS.test(value.trim())) {
    return Number(value.trim());
  }

  return null;
};

export default class ProjectTwilioFailureUtil {
  // Whose problem a failed SMS or call is, from what the Twilio client threw.
  public static classify(error: unknown): ProjectTwilioFailure {
    const thrown: Record<string, unknown> =
      error && typeof error === "object"
        ? (error as Record<string, unknown>)
        : {};

    const code: number | null = readNumber(thrown["code"]);
    const status: number | null = readNumber(thrown["status"]);

    const failure: ProjectTwilioFailure = {
      scope: ServerSendingFailureScope.Server,
      isAccountWide: false,
      errorCode: code === null ? undefined : String(code),
    };

    // Whose a code is, as the server's own account reads it (#12941).
    const codeScope: ServerSendingFailureScope | null =
      code === null ? null : TwilioSendFailure.getScope(code);

    if (codeScope === ServerSendingFailureScope.Recipient) {
      failure.scope = ServerSendingFailureScope.Recipient;
      return failure;
    }

    // Twilio's servers failing, or no answer from Twilio at all.
    const isNoAnswer: boolean =
      (status !== null && status >= 500) || (status === null && code === null);

    if (
      codeScope === ServerSendingFailureScope.Throttled ||
      (code === null && status === 429) ||
      isNoAnswer
    ) {
      failure.scope = ServerSendingFailureScope.Throttled;
      return failure;
    }

    if (
      (code !== null && TWILIO_ACCOUNT_ERROR_CODES.includes(code)) ||
      status === 401
    ) {
      failure.isAccountWide = true;
    }

    return failure;
  }
}
