import ServerDeliveryReports from "./ServerDeliveryReports";
import logger from "Common/Server/Utils/Logger";
import { readTwilioCode } from "Common/Types/CallAndSMS/TwilioSendFailure";
import {
  ServerTestSendAnswer,
  ServerTestSendResult,
} from "Common/Types/ServerSetup/ServerTestSend";
import SmsStatus from "Common/Types/SmsStatus";

/*
 * HOW THE SERVER'S TEST SMS ENDED (#12936).
 *
 * "Send test SMS" said Twilio accepted it, and that was all it could say:
 * an SMS with no project has no log, so no status callback, and a US
 * number not registered for A2P 10DLC passed the test while carriers
 * refused every SMS it sent (30034). Now the test waits a few seconds for
 * Twilio to say how the SMS ended - reading the message as Twilio has it -
 * and answers with that:
 *
 *   - delivered: it reached the phone;
 *   - undelivered or failed: not delivered, and why - Twilio's code in
 *     OneUptime's words - with the test refused as it would be;
 *   - still on its way when the wait is over, or Twilio could not be
 *     asked: accepted, as before.
 *
 * And it tells the server's SMS channel, as a status callback of the
 * server's own account does (ServerDeliveryReports), so a test after the
 * number is registered ends the failures before it.
 */

// How long a test SMS waits for Twilio to say how it ended.
export const SERVER_TEST_SMS_DELIVERY_WAIT_MS: number = 20 * 1000;

// How often Twilio is asked meanwhile.
export const SERVER_TEST_SMS_DELIVERY_POLL_MS: number = 2 * 1000;

// How an SMS stands, as Twilio has it.
export interface TwilioSmsStanding {
  status: string;
  errorCode?: number | string | null | undefined;
}

// What Twilio took: the message, the number it went out from, and a way to read how it stands.
export interface TwilioAcceptedSms {
  sid: string;
  from: string;
  readStanding: () => Promise<TwilioSmsStanding>;
}

const DELIVERED_STATUSES: ReadonlyArray<string> = ["delivered", "read"];

const NOT_DELIVERED_STATUSES: ReadonlyArray<string> = ["undelivered", "failed"];

const wait: (ms: number) => Promise<void> = (ms: number): Promise<void> => {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
};

export default class ServerTestSmsDelivery {
  /*
   * How the SMS ended, once Twilio says it within the wait: delivered, or
   * undelivered or failed with its code. Null when it is still on its way,
   * or Twilio could not be asked.
   */
  public static async waitForEnd(data: {
    accepted: TwilioAcceptedSms;
    waitMs?: number | undefined;
    pollMs?: number | undefined;
    sleep?: ((ms: number) => Promise<void>) | undefined;
  }): Promise<TwilioSmsStanding | null> {
    const waitMs: number = data.waitMs ?? SERVER_TEST_SMS_DELIVERY_WAIT_MS;
    const pollMs: number = data.pollMs ?? SERVER_TEST_SMS_DELIVERY_POLL_MS;
    const sleep: (ms: number) => Promise<void> = data.sleep || wait;

    for (let waited: number = 0; waited < waitMs; waited += pollMs) {
      await sleep(pollMs);

      let standing: TwilioSmsStanding;

      try {
        standing = await data.accepted.readStanding();
      } catch (err) {
        logger.warn(
          "Could not ask Twilio how the test SMS through this server's settings ended.",
        );
        logger.warn(err);
        return null;
      }

      const status: string = (standing.status || "").trim().toLowerCase();

      if (
        DELIVERED_STATUSES.includes(status) ||
        NOT_DELIVERED_STATUSES.includes(status)
      ) {
        return { status: status, errorCode: standing.errorCode ?? null };
      }
    }

    return null;
  }

  /*
   * The test's answer once Twilio took the SMS: how it ended, as Twilio
   * said within the wait - told to the server's SMS channel too - or
   * accepted, as before, when it did not say.
   */
  public static async answer(data: {
    answer: ServerTestSendAnswer;
    accepted: TwilioAcceptedSms;
    waitMs?: number | undefined;
    pollMs?: number | undefined;
    sleep?: ((ms: number) => Promise<void>) | undefined;
  }): Promise<ServerTestSendAnswer> {
    const ended: TwilioSmsStanding | null =
      await ServerTestSmsDelivery.waitForEnd(data);

    if (!ended) {
      return data.answer;
    }

    const isDelivered: boolean = DELIVERED_STATUSES.includes(ended.status);
    const errorCode: string | undefined =
      readTwilioCode(ended.errorCode) || undefined;

    await ServerDeliveryReports.recordSms({
      status: isDelivered
        ? SmsStatus.Delivered
        : ended.status === "failed"
          ? SmsStatus.Failed
          : SmsStatus.Undelivered,
      errorCode: errorCode,
      from: data.accepted.from,
      to: data.answer.to,
    });

    if (isDelivered) {
      return { ...data.answer, isDelivered: true };
    }

    logger.warn(
      `A test SMS through this server's settings was taken by Twilio and not delivered${errorCode ? ` (Twilio error ${errorCode})` : ""}.`,
    );

    return {
      ...data.answer,
      result: ServerTestSendResult.Undelivered,
      message: ServerDeliveryReports.describeSmsNotDelivered(errorCode),
    };
  }
}
