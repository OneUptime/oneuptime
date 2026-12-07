import { CallOutcome } from "./CallOutcome";
import ServerSendingOutcomes from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import { NotificationDeliveryStatus } from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import TwilioSendFailure, {
  readTwilioCode,
} from "Common/Types/CallAndSMS/TwilioSendFailure";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import {
  ServerExtendedSendingChannel,
  ServerSendingChannel,
} from "Common/Types/ServerSending/ServerSendingStatus";
import SmsStatus from "Common/Types/SmsStatus";
import WhatsAppSendFailure, {
  readWhatsAppCode,
} from "Common/Types/WhatsApp/WhatsAppSendFailure";
import WhatsAppStatus from "Common/Types/WhatsAppStatus";

/*
 * WHAT TWILIO AND META SAID OF THE SERVER'S MESSAGES AFTER THEY TOOK THEM
 * (#12936).
 *
 * The server's SMS read Working while US carriers refused every one of
 * them (30034): Twilio took each, and only the status callback said it
 * was not delivered, which wrote the SMS log and nothing else. Now the
 * callback that moves an SMS, a call or a WhatsApp message of the server's
 * own account into its final status - once, as only that one gets there,
 * so a callback Twilio sends again is not counted again - tells
 * ServerSendingOutcomes how it ended (ServerDeliveryHealth decides what it
 * means for the channel):
 *
 *   - delivered (an SMS delivered, a call answered, busy or rung out, a
 *     WhatsApp message delivered or read): the failures before it on its
 *     way are over, but for an SMS those of the carriers of another calling
 *     code than the one it reached (#13031);
 *   - not delivered: whose it is by the provider's code - one number's
 *     (kept with it), the sending number's or the account's, or unclear -
 *     in OneUptime's words for the code (TWILIO_ERROR_CODE_MEANINGS),
 *     never the provider's own, which can name the number.
 *
 * A message sent through a project's own Twilio account is never told: its
 * failures are the project's to look into (the callers check whose it is).
 */

// The way an SMS or a call went: the number it went out from, as Twilio posts it.
function readNumber(value: unknown): string | undefined {
  if (typeof value !== "string") {
    return undefined;
  }

  const number: string = value.trim();

  return number && number.length <= 64 ? number : undefined;
}

// A WhatsApp number as Meta names it: digits only, without the "+".
const WHATSAPP_RECIPIENT_DIGITS: RegExp = /^\d{6,20}$/;

// A WhatsApp recipient as Meta names it: its number's digits, without the "+".
function readWhatsAppRecipient(value: unknown): string | undefined {
  const digits: string = typeof value === "string" ? value.trim() : "";

  return WHATSAPP_RECIPIENT_DIGITS.test(digits) ? `+${digits}` : undefined;
}

export default class ServerDeliveryReports {
  /*
   * An SMS of the server's own Twilio account reached its final status:
   * delivered, or undelivered or failed with Twilio's ErrorCode.
   */
  public static async recordSms(data: {
    status: SmsStatus;
    errorCode?: string | undefined;
    from?: unknown;
    to?: unknown;
  }): Promise<void> {
    const path: string | undefined = readNumber(data.from);
    const recipient: string | undefined = readNumber(data.to);
    // Where it was going: the calling code of its number (#13031).
    const destination: string | undefined =
      Phone.getCallingCode(recipient) || undefined;

    if (data.status === SmsStatus.Delivered) {
      await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.SMS, {
        path: path,
        destination: destination,
        recipient: recipient,
      });
      return;
    }

    if (
      data.status !== SmsStatus.Undelivered &&
      data.status !== SmsStatus.Failed
    ) {
      return;
    }

    await ServerSendingOutcomes.recordNotDelivered(
      ServerSendingChannel.SMS,
      ServerDeliveryReports.describeSmsNotDelivered(data.errorCode),
      {
        kind: TwilioSendFailure.getDeliveryKind(data.errorCode),
        path: path,
        /*
         * Only a refusal of the carriers where it was going keeps where
         * that was: one of the number or the account is every SMS's.
         */
        destination: TwilioSendFailure.isBoundToDestination(data.errorCode)
          ? destination
          : undefined,
        recipient: recipient,
      },
    );
  }

  /*
   * A call of the server's own Twilio account ended: answered, busy or
   * rung out, it reached the phone; failed, it did not - whose that is by
   * Twilio's ErrorCode, when its callback carries one, else unclear.
   */
  public static async recordCall(data: {
    outcome: CallOutcome;
    errorCode?: unknown;
    from?: unknown;
    to?: unknown;
  }): Promise<void> {
    const path: string | undefined = readNumber(data.from);
    const recipient: string | undefined = readNumber(data.to);

    if (data.outcome.deliveryStatus !== NotificationDeliveryStatus.Failed) {
      await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.Call, {
        path: path,
        recipient: recipient,
      });
      return;
    }

    await ServerSendingOutcomes.recordNotDelivered(
      ServerSendingChannel.Call,
      ServerDeliveryReports.describeTwilioCode({
        code: data.errorCode,
        withoutCode:
          "The call could not be connected, and Twilio gave no error code.",
      }),
      {
        kind: TwilioSendFailure.getDeliveryKind(data.errorCode),
        path: path,
        recipient: recipient,
      },
    );
  }

  /*
   * A WhatsApp message - every one goes out through the server's own
   * WhatsApp Business account - reached its final status: delivered or
   * read, or failed with Meta's error.
   */
  public static async recordWhatsApp(data: {
    status: WhatsAppStatus;
    statusPayload: JSONObject;
  }): Promise<void> {
    const recipient: string | undefined = readWhatsAppRecipient(
      data.statusPayload["recipient_id"],
    );

    if (
      data.status === WhatsAppStatus.Delivered ||
      data.status === WhatsAppStatus.Read
    ) {
      await ServerSendingOutcomes.recordDelivered(
        ServerExtendedSendingChannel.WhatsApp,
        { recipient: recipient },
      );
      return;
    }

    if (data.status !== WhatsAppStatus.Failed) {
      return;
    }

    const errors: JSONArray | undefined = Array.isArray(
      data.statusPayload["errors"],
    )
      ? (data.statusPayload["errors"] as JSONArray)
      : undefined;
    const firstError: JSONObject =
      errors && errors[0] && typeof errors[0] === "object"
        ? (errors[0] as JSONObject)
        : {};
    const code: string | null = readWhatsAppCode(firstError["code"]);
    const title: unknown = firstError["title"] || firstError["message"];

    await ServerSendingOutcomes.recordNotDelivered(
      ServerExtendedSendingChannel.WhatsApp,
      WhatsAppSendFailure.describe({
        code: code,
        // Meta's words, without a number they may name.
        message:
          typeof title === "string" && title.trim()
            ? TwilioSendFailure.withoutPhoneNumbers(title)
            : "Meta could not deliver the WhatsApp message.",
      }),
      {
        kind: WhatsAppSendFailure.getDeliveryKind(code),
        recipient: recipient,
      },
    );
  }

  // Why an SMS Twilio took was not delivered, by its code (describeTwilioCode).
  public static describeSmsNotDelivered(errorCode: unknown): string {
    return ServerDeliveryReports.describeTwilioCode({
      code: errorCode,
      withoutCode: "The SMS was not delivered, and Twilio gave no error code.",
    });
  }

  /*
   * Twilio's code in OneUptime's words where it has them: "Twilio error
   * 30034: The sending number is not registered for A2P 10DLC, which US
   * carriers require." A code it has none for is said bare - a status
   * carries no words of Twilio's - and no code says so.
   */
  private static describeTwilioCode(data: {
    code: unknown;
    withoutCode: string;
  }): string {
    if (!readTwilioCode(data.code)) {
      return data.withoutCode;
    }

    return TwilioSendFailure.describeCode({ code: data.code });
  }
}
