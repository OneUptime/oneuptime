import { ServerSendingFailureScope } from "../ServerSending/ServerSendingStatus";
import { getTwilioErrorCodeMeaning } from "./TwilioErrorCode";

/*
 * WHOSE A TWILIO REFUSAL IS (#12941).
 *
 * Email learned to tell one recipient's refusal from the server's own
 * (#9217, Types/Email/EmailSendFailure). SMS and calls did not: every code
 * Twilio refused a send with said the server could not send, so one
 * subscriber who replied STOP (21610) put SMS in Failing for every admin,
 * every project's Setup Health said "This server can't send SMS yet", and
 * the outage SMS to the server's admins was skipped, while every other SMS
 * still went out.
 *
 * Twilio's code says whose it is:
 *
 *   - Recipient  one number's: not a valid number, not a mobile, not
 *                reachable from the sending number, a country the account
 *                may not send or call to, a trial account's unverified
 *                number, a recipient who replied STOP. Every other SMS or
 *                call still goes out, so it is kept with that number
 *                (ServerSendingStatus' recipient refusals), never said to
 *                be the server's;
 *   - Throttled  Twilio asking the server to slow down: the server's only
 *                once it lasts (SERVER_SENDING_THROTTLE_SUSTAINED_MS);
 *   - Server     the account or the sending number: credentials Twilio
 *                does not accept, an account that is not active, a number
 *                that cannot send. Any code not listed is the server's too,
 *                so a real outage is never hidden.
 *
 * React-free and server-safe.
 */

// Twilio's codes for one number's refusal, and why each is that number's.
const TWILIO_RECIPIENT_CODES: ReadonlyArray<string> = [
  // "Invalid 'To' Phone Number".
  "21211",
  // "'To' phone number cannot be reached".
  "21214",
  /*
   * "Account not authorized to call ...": the call counterpart of 21408,
   * a country the account's geographic permissions leave out.
   */
  "21215",
  // "Phone number does not appear to be valid".
  "21217",
  /*
   * "'To' phone number not verified": the call counterpart of 21608, a
   * trial account calling a number it has not verified.
   */
  "21219",
  // "Permission to send an SMS has not been enabled for the region indicated by the 'To' number".
  "21408",
  // A trial account sending to a number it has not verified.
  "21608",
  // The recipient replied STOP.
  "21610",
  // The sending number cannot reach this number.
  "21612",
  // "'To' number is not a valid mobile number".
  "21614",
];

// Twilio asking the server to slow down.
const TWILIO_THROTTLED_CODES: ReadonlyArray<string> = [
  // "Too Many Requests".
  "20429",
  // "SMS send rate limit exceeded".
  "14107",
];

/*
 * The account's or the sending number's, listed so a reader sees them
 * named: every code not listed above is the server's anyway.
 */
export const TWILIO_SERVER_CODES: ReadonlyArray<string> = [
  // "Permission Denied" ("Authenticate"): the credentials are refused.
  "20003",
  // "Account not active".
  "20005",
  // "'From' number is not a valid message-capable Twilio number for this account".
  "21606",
  // "'From' is not a Twilio phone number or Sender ID".
  "21659",
];

/*
 * A phone number in a provider's words: a "+" and at least six digits, or
 * eight digits in a row. Twilio writes the numbers it refused into its
 * messages ("The 'To' number +15555550123 is not a valid phone number."),
 * and a reason the server keeps is read by every admin of the server.
 */
const PHONE_NUMBER_IN_TEXT: RegExp = /\+\d[\d\s().-]{4,}\d|\b\d{8,}\b/g;

// What a phone number in a provider's words is replaced with.
export const HIDDEN_PHONE_NUMBER: string = "[number]";

// A Twilio code as a callback posts it: digits only.
const TWILIO_CODE_TEXT: RegExp = /^\d{1,6}$/;

// A Twilio code as text, from the number the SDK gives or the text a callback posts.
export function readTwilioCode(value: unknown): string | null {
  if (typeof value === "number" && Number.isInteger(value) && value > 0) {
    return String(value);
  }

  if (typeof value === "string" && TWILIO_CODE_TEXT.test(value.trim())) {
    const code: string = value.trim().replace(/^0+/, "");

    return code || null;
  }

  return null;
}

export interface TwilioSendFailureOutcome {
  // Why, in Twilio's words without the numbers they name, or what its code means.
  reason: string;
  scope: ServerSendingFailureScope;
  // The number a recipient's refusal is kept with.
  recipient?: string | undefined;
}

export default class TwilioSendFailure {
  // Whose a refusal with this Twilio code is: a code not listed is the server's.
  public static getScope(code: unknown): ServerSendingFailureScope {
    const read: string | null = readTwilioCode(code);

    if (read && TWILIO_RECIPIENT_CODES.includes(read)) {
      return ServerSendingFailureScope.Recipient;
    }

    if (read && TWILIO_THROTTLED_CODES.includes(read)) {
      return ServerSendingFailureScope.Throttled;
    }

    return ServerSendingFailureScope.Server;
  }

  // A provider's words without the phone numbers in them.
  public static withoutPhoneNumbers(text: string): string {
    return text.replace(PHONE_NUMBER_IN_TEXT, HIDDEN_PHONE_NUMBER);
  }

  /*
   * Twilio's words, with its code after them: "Authenticate (Twilio error
   * 20003)". What the server says when its own account or number is
   * refused, so its admins read what Twilio said.
   */
  public static describeInTwilioWords(data: {
    code: unknown;
    message: string | null | undefined;
  }): string {
    const code: string | null = readTwilioCode(data.code);
    const words: string = TwilioSendFailure.withoutPhoneNumbers(
      (data.message || "").trim().replace(/[.\s]+$/, ""),
    );

    if (!code) {
      return words || "Twilio refused it.";
    }

    return words ? `${words} (Twilio error ${code})` : `Twilio error ${code}`;
  }

  /*
   * What a code means, in OneUptime's words where it has them (#11417):
   * "Twilio error 21610: The recipient replied STOP, ...". Twilio's own
   * words, without the numbers in them, for a code it has none for.
   */
  public static describeCode(data: {
    code: unknown;
    message?: string | null | undefined;
  }): string {
    const code: string | null = readTwilioCode(data.code);
    const meaning: string | null = getTwilioErrorCodeMeaning(code);

    if (code && meaning) {
      return `Twilio error ${code}: ${meaning}`;
    }

    const words: string = TwilioSendFailure.withoutPhoneNumbers(
      (data.message || "").trim(),
    );

    if (!code) {
      return words || "Twilio refused it.";
    }

    return words ? `Twilio error ${code}: ${words}` : `Twilio error ${code}`;
  }

  /*
   * How a send of the server's own that Twilio refused is told
   * (ServerSendingOutcomes): whose it is, by its code, why, and the
   * number a recipient's refusal is kept with.
   */
  public static getOutcome(data: {
    code: unknown;
    message: string | null | undefined;
    recipient: string;
  }): TwilioSendFailureOutcome {
    const scope: ServerSendingFailureScope = TwilioSendFailure.getScope(
      data.code,
    );

    if (scope === ServerSendingFailureScope.Recipient) {
      return {
        reason: TwilioSendFailure.describeCode(data),
        scope: scope,
        recipient: data.recipient,
      };
    }

    return {
      reason: TwilioSendFailure.describeInTwilioWords(data),
      scope: scope,
    };
  }
}
