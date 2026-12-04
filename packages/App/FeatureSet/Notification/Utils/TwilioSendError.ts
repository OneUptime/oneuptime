import TwilioSendFailure, {
  TwilioSendFailureOutcome,
} from "Common/Types/CallAndSMS/TwilioSendFailure";
import BadDataException from "Common/Types/Exception/BadDataException";
import Exception from "Common/Types/Exception/Exception";
import { ServerSendingFailureScope } from "Common/Types/ServerSending/ServerSendingStatus";
import ErrorClass, {
  DeclaredErrorClass,
  declaredErrorClass,
} from "Common/Types/Telemetry/ErrorClass";

/*
 * Twilio's own refusal of an SMS or a call, as the Notification service
 * answers it.
 *
 * The Twilio SDK throws a RestException - not one of our Exceptions - so the
 * route's error handler answered every one of them with a bare 500 "Server
 * Error". Twilio had said exactly what was wrong ("Permission to send an SMS
 * has not been enabled for the region indicated by the 'To' number", error
 * 21408), the SMS log recorded it, and the caller - a person waiting for a
 * verification code - was told nothing it could act on. This keeps Twilio's
 * words and its error code, which is what Twilio's documentation is indexed
 * by.
 *
 * Only Twilio REFUSING the request (a 4xx: a number it will not reach, an
 * account that may not, credentials it does not accept) is translated: that
 * is the account's setup, something a person can act on, and a user error,
 * not a defect of ours. Twilio FAILING (a 5xx) is left as it was - an outage
 * on their side, classified and alerted on as before - and the person is
 * told to try again in a moment (ChannelVerification.getSendFailureReason).
 */

export enum TwilioSendKind {
  SMS = "SMS",
  Call = "Call",
}

const WHAT_TWILIO_COULD_NOT_DO: Readonly<Record<TwilioSendKind, string>> = {
  [TwilioSendKind.SMS]: "send this SMS",
  [TwilioSendKind.Call]: "place this call",
};

/*
 * Twilio's error for an SMS from a number it will not send SMS from
 * ("'From' number is not a valid message-capable Twilio number for this
 * account"): most often a number that can only make calls - in Singapore,
 * for example, a national number, which is voice-only, where SMS need a
 * mobile one. A config can send SMS from numbers of their own (Twilio SMS
 * Phone Numbers), and the refusal says so.
 */
export const TWILIO_FROM_NUMBER_CANNOT_SEND_SMS_CODE: number = 21606;

export const SMS_NUMBER_HINT: string =
  "If this number can only make calls, add a number that can send SMS to Twilio SMS Phone Numbers in its Twilio config.";

interface TwilioRestError {
  status: number;
  message?: string | undefined;
  code?: number | undefined;
}

export default class TwilioSendError {
  // The shape of the SDK's RestException: an Error with Twilio's HTTP status.
  public static isTwilioRestError(error: unknown): error is TwilioRestError {
    return (
      error instanceof Error &&
      !(error instanceof Exception) &&
      typeof (error as unknown as TwilioRestError).status === "number"
    );
  }

  /*
   * What to throw for a failed send: Twilio's refusal in words the caller
   * can act on, or whatever was thrown, untouched - our own Exceptions
   * (no Twilio account, the project's settings) already say what they mean.
   */
  public static toSendError(error: unknown, kind: TwilioSendKind): unknown {
    if (!TwilioSendError.isTwilioRestError(error) || error.status >= 500) {
      return error;
    }

    // Twilio's sentence without its full stop, so the code can follow it.
    const twilioMessage: string = (error.message || "")
      .trim()
      .replace(/[.\s]+$/, "");
    const code: string =
      error.code || error.code === 0 ? ` (Twilio error ${error.code})` : "";

    const hint: string =
      kind === TwilioSendKind.SMS &&
      error.code === TWILIO_FROM_NUMBER_CANNOT_SEND_SMS_CODE
        ? ` ${SMS_NUMBER_HINT}`
        : "";

    const exception: BadDataException = new BadDataException(
      `Twilio could not ${WHAT_TWILIO_COULD_NOT_DO[kind]}: ${
        twilioMessage || `HTTP ${error.status}`
      }${code}.${hint}`,
    );

    return exception.asUserError();
  }

  /*
   * How a send of the server's own that failed is told to
   * ServerSendingOutcomes (#12941): Twilio's refusal by its code - one
   * number's (21610, its recipient replied STOP) is kept with that number,
   * and never says the server's SMS or calls fail - and anything else, the
   * gateway's refusal, a way to Twilio that failed, as the server's, in the
   * words the send's log keeps.
   */
  public static getServerSendFailure(data: {
    error: unknown;
    statusMessage: string;
    recipient: string;
  }): TwilioSendFailureOutcome {
    if (!TwilioSendError.isTwilioRestError(data.error)) {
      return {
        reason: data.statusMessage,
        scope: ServerSendingFailureScope.Server,
      };
    }

    return TwilioSendFailure.getOutcome({
      code: data.error.code,
      message: data.error.message || data.statusMessage,
      recipient: data.recipient,
    });
  }

  /*
   * Whether a failed send was refused for a reason the person who asked for
   * it can act on - Twilio's refusal, kept in Twilio's words by
   * toSendError, or the project's own settings - rather than a failure of
   * ours or an outage. A test send answers with such a reason as it is.
   *
   * Only a refusal declared as the user's at the place it was thrown
   * (asUserError) counts: every BadDataException is a user error by its
   * class's default, which says nothing about this one - a bad value of our
   * own making would be passed on as if it were the config's fault.
   */
  public static isActionableRefusal(error: unknown): boolean {
    if (!(error instanceof BadDataException)) {
      return false;
    }

    const declared: DeclaredErrorClass | null = declaredErrorClass(error);

    return (
      declared !== null &&
      declared.authoritative &&
      declared.errorClass === ErrorClass.UserError
    );
  }
}
