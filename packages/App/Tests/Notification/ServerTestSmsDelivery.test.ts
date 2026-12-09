jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      error: jest.fn(),
      warn: jest.fn(),
    },
  };
});

import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import ServerTestSmsDelivery, {
  SERVER_TEST_SMS_DELIVERY_POLL_MS,
  SERVER_TEST_SMS_DELIVERY_WAIT_MS,
  TwilioAcceptedSms,
  TwilioSmsStanding,
} from "../../FeatureSet/Notification/Utils/ServerTestSmsDelivery";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import { ServerDeliveryFailureKind } from "Common/Types/ServerSending/ServerDeliveryHealth";
import { ServerSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import {
  getServerTestSendSentence,
  ServerTestSendAnswer,
  ServerTestSendResult,
  SERVER_TEST_SEND_WORDS,
} from "Common/Types/ServerSetup/ServerTestSend";

/*
 * HOW THE SERVER'S TEST SMS ENDED (#12936).
 *
 * "Send test SMS" said Twilio accepted it, and a US number not registered
 * for A2P 10DLC passed the test while carriers refused every SMS it sent.
 * Now the test asks Twilio how the SMS ended, for a few seconds, and
 * answers with that - telling the server's SMS channel too.
 */

const FROM: string = "+14155550100";
const TO: string = "+14155550123";

const ACCEPTED: ServerTestSendAnswer = {
  channel: ServerSendingChannel.SMS,
  result: ServerTestSendResult.Accepted,
  to: TO,
  sentThrough: "Twilio",
  message: null,
};

let outcomes: Array<ServerSendingOutcome>;
let slept: Array<number>;

// Twilio's answers, one a look; the last is said again.
function twilioSays(...standings: Array<TwilioSmsStanding | Error>): {
  accepted: TwilioAcceptedSms;
  looks: () => number;
} {
  let looks: number = 0;

  return {
    accepted: {
      sid: "SM0123456789abcdef0123456789abcdef",
      from: FROM,
      readStanding: async (): Promise<TwilioSmsStanding> => {
        const standing: TwilioSmsStanding | Error =
          standings[Math.min(looks, standings.length - 1)]!;

        looks++;

        if (standing instanceof Error) {
          throw standing;
        }

        return standing;
      },
    },
    looks: (): number => {
      return looks;
    },
  };
}

async function sleep(ms: number): Promise<void> {
  slept.push(ms);
}

beforeEach(() => {
  outcomes = [];
  slept = [];
  ServerSendingOutcomes.register(
    async (outcome: ServerSendingOutcome): Promise<void> => {
      outcomes.push(outcome);
    },
  );
});

afterEach(() => {
  ServerSendingOutcomes.register(null);
});

describe("a test SMS Twilio took", () => {
  test("refused by the carriers with 30034: not delivered, saying what 30034 means - not that it was accepted", async () => {
    const twilio: ReturnType<typeof twilioSays> = twilioSays(
      { status: "queued" },
      { status: "sent" },
      { status: "undelivered", errorCode: 30034 },
    );

    const answer: ServerTestSendAnswer = await ServerTestSmsDelivery.answer({
      answer: ACCEPTED,
      accepted: twilio.accepted,
      sleep: sleep,
    });

    expect(answer).toEqual({
      ...ACCEPTED,
      result: ServerTestSendResult.Undelivered,
      message:
        "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
    });
    expect(getServerTestSendSentence(answer)).toEqual({
      template: SERVER_TEST_SEND_WORDS.smsUndelivered,
      values: { sentThrough: "Twilio", to: TO },
      details:
        "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
    });
    expect(twilio.looks()).toBe(3);

    /*
     * The server's SMS channel is told, as a status callback would tell it:
     * with where it was going, as US carriers refused it (#13031).
     */
    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.SMS,
        succeeded: false,
        reason:
          "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
        delivery: {
          kind: ServerDeliveryFailureKind.Sender,
          path: FROM,
          destination: "+1",
        },
        recipient: TO,
      },
    ]);
  });

  test("refused for the sending number as a whole: told with no calling code, as any SMS delivered from it ends it (#13031)", async () => {
    await ServerTestSmsDelivery.answer({
      answer: ACCEPTED,
      accepted: twilioSays({ status: "undelivered", errorCode: 30001 })
        .accepted,
      sleep: sleep,
    });

    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.SMS,
        succeeded: false,
        reason: expect.stringMatching(
          /^Twilio error 30001/,
        ) as unknown as string,
        delivery: { kind: ServerDeliveryFailureKind.Sender, path: FROM },
        recipient: TO,
      },
    ]);
  });

  test("failed with no code: not delivered, and says Twilio gave none", async () => {
    const answer: ServerTestSendAnswer = await ServerTestSmsDelivery.answer({
      answer: ACCEPTED,
      accepted: twilioSays({ status: "failed", errorCode: null }).accepted,
      sleep: sleep,
    });

    expect(answer.result).toBe(ServerTestSendResult.Undelivered);
    expect(answer.message).toBe(
      "The SMS was not delivered, and Twilio gave no error code.",
    );
  });

  test("delivered: accepted, and says it was delivered", async () => {
    const answer: ServerTestSendAnswer = await ServerTestSmsDelivery.answer({
      answer: ACCEPTED,
      accepted: twilioSays({ status: "sent" }, { status: "delivered" })
        .accepted,
      sleep: sleep,
    });

    expect(answer).toEqual({ ...ACCEPTED, isDelivered: true });
    expect(getServerTestSendSentence(answer)).toEqual({
      template: SERVER_TEST_SEND_WORDS.smsDelivered,
      values: { sentThrough: "Twilio", to: TO },
    });
    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.SMS,
        succeeded: true,
        delivery: { path: FROM, destination: "+1" },
        recipient: TO,
      },
    ]);
  });

  test("still on its way when the wait is over: accepted, as before, and nothing told", async () => {
    const twilio: ReturnType<typeof twilioSays> = twilioSays({
      status: "sent",
    });

    const answer: ServerTestSendAnswer = await ServerTestSmsDelivery.answer({
      answer: ACCEPTED,
      accepted: twilio.accepted,
      sleep: sleep,
    });

    expect(answer).toEqual(ACCEPTED);
    expect(outcomes).toEqual([]);
    // Every two seconds, for twenty.
    expect(SERVER_TEST_SMS_DELIVERY_WAIT_MS).toBe(20 * 1000);
    expect(SERVER_TEST_SMS_DELIVERY_POLL_MS).toBe(2 * 1000);
    expect(twilio.looks()).toBe(10);
    expect(slept).toEqual(new Array(10).fill(2 * 1000));
  });

  test("Twilio could not be asked: accepted, as before, and nothing told", async () => {
    const twilio: ReturnType<typeof twilioSays> = twilioSays(
      new Error("socket hang up"),
    );

    const answer: ServerTestSendAnswer = await ServerTestSmsDelivery.answer({
      answer: ACCEPTED,
      accepted: twilio.accepted,
      sleep: sleep,
    });

    expect(answer).toEqual(ACCEPTED);
    expect(twilio.looks()).toBe(1);
    expect(outcomes).toEqual([]);
  });
});
