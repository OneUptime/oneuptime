import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import ServerPushDeliveryReports, {
  ServerPushReceiptReading,
} from "../../../../Server/Utils/ServerSending/ServerPushDeliveryReports";
import ServerSendingOutcomes, {
  ServerSendingOutcome,
} from "../../../../Server/Utils/ServerSending/ServerSendingOutcomes";
import { ServerDeliveryFailureKind } from "../../../../Types/ServerSending/ServerDeliveryHealth";
import { ServerSendingChannel } from "../../../../Types/ServerSending/ServerSendingStatus";

/*
 * What a run's Expo receipts tell the server's push channel (#12936): push
 * credentials Apple or Google refuse are the server's, at once; a push
 * delivered ends that on its kind of phone; everything else is one phone's
 * or one push's. Once a way, in the order the pushes were sent.
 */

const SENT_AT: number = Date.UTC(2026, 11, 4, 9, 0, 0);

const RELAY_REFUSED: string =
  "Apple or Google refused the push credentials of the OneUptime push relay (InvalidCredentials). Contact OneUptime support.";

const OWN_REFUSED: string =
  "Apple or Google refused the push credentials of the Expo project of EXPO_ACCESS_TOKEN (MismatchSenderId). Check that project's push credentials in Expo.";

let outcomes: Array<ServerSendingOutcome>;

function reading(
  more: Partial<ServerPushReceiptReading>,
): ServerPushReceiptReading {
  return {
    via: "relay",
    deviceType: "ios",
    sentAt: SENT_AT,
    isDelivered: true,
    ...more,
  };
}

beforeEach(() => {
  outcomes = [];
  ServerSendingOutcomes.register(
    async (outcome: ServerSendingOutcome): Promise<void> => {
      outcomes.push(outcome);
    },
  );
});

afterEach(() => {
  ServerSendingOutcomes.register(null);
});

describe("credentials refused", () => {
  test("through the relay: the server's push fails, with words that send the admin to OneUptime support", async () => {
    await ServerPushDeliveryReports.record({
      readings: [reading({ isDelivered: false, code: "InvalidCredentials" })],
      currentVia: "relay",
    });

    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.Push,
        succeeded: false,
        reason: RELAY_REFUSED,
        delivery: {
          kind: ServerDeliveryFailureKind.Account,
          path: "ios",
        },
      },
    ]);
  });

  test("with the server's own EXPO_ACCESS_TOKEN: its own Expo project's credentials", async () => {
    await ServerPushDeliveryReports.record({
      readings: [
        reading({
          via: "expo",
          deviceType: "android",
          isDelivered: false,
          code: "MismatchSenderId",
        }),
      ],
      currentVia: "expo",
    });

    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.Push,
        succeeded: false,
        reason: OWN_REFUSED,
        delivery: {
          kind: ServerDeliveryFailureKind.Account,
          path: "android",
        },
      },
    ]);
  });

  test("a run of 300 refused: told once", async () => {
    const readings: Array<ServerPushReceiptReading> = [];

    for (let i: number = 0; i < 300; i++) {
      readings.push(
        reading({
          sentAt: SENT_AT + i,
          isDelivered: false,
          code: "InvalidCredentials",
        }),
      );
    }

    await ServerPushDeliveryReports.record({
      readings: readings,
      currentVia: "relay",
    });

    expect(outcomes).toHaveLength(1);
  });
});

describe("what says nothing of the server's", () => {
  test.each([
    "DeviceNotRegistered",
    "MessageTooBig",
    "MessageRateExceeded",
    "DeveloperError",
    "ExpoError",
    "ProviderError",
    "SomethingNew",
    undefined,
  ])("a receipt with %s: nothing told", async (code: string | undefined) => {
    await ServerPushDeliveryReports.record({
      readings: [reading({ isDelivered: false, code: code })],
      currentVia: "relay",
    });

    expect(outcomes).toEqual([]);
  });

  test("a receipt of a push sent the way the server no longer sends: nothing told", async () => {
    await ServerPushDeliveryReports.record({
      readings: [
        reading({
          via: "expo",
          isDelivered: false,
          code: "InvalidCredentials",
        }),
        reading({ via: "expo", isDelivered: true }),
      ],
      currentVia: "relay",
    });

    expect(outcomes).toEqual([]);
  });

  test("no receipts: nothing told", async () => {
    await ServerPushDeliveryReports.record({
      readings: [],
      currentVia: "relay",
    });

    expect(outcomes).toEqual([]);
  });
});

describe("delivered", () => {
  test("told once a kind of phone, on that kind", async () => {
    await ServerPushDeliveryReports.record({
      readings: [
        reading({ deviceType: "ios" }),
        reading({ deviceType: "ios", sentAt: SENT_AT + 1 }),
        reading({ deviceType: "android" }),
      ],
      currentVia: "relay",
    });

    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.Push,
        succeeded: true,
        delivery: { path: "ios" },
      },
      {
        channel: ServerSendingChannel.Push,
        succeeded: true,
        delivery: { path: "android" },
      },
    ]);
  });

  test("a receipt that names no kind of phone - kept by an older version - on no way", async () => {
    await ServerPushDeliveryReports.record({
      readings: [reading({ deviceType: undefined })],
      currentVia: "relay",
    });

    expect(outcomes).toEqual([
      {
        channel: ServerSendingChannel.Push,
        succeeded: true,
        delivery: {},
      },
    ]);
  });

  test("delivered after refused, on one kind: told last, so it stands", async () => {
    await ServerPushDeliveryReports.record({
      readings: [
        reading({ sentAt: SENT_AT + 5 }),
        reading({ isDelivered: false, code: "InvalidCredentials" }),
      ],
      currentVia: "relay",
    });

    expect(
      outcomes.map((outcome: ServerSendingOutcome): boolean => {
        return outcome.succeeded;
      }),
    ).toEqual([false, true]);
  });

  test("refused after delivered, on one kind: told last, so it stands", async () => {
    await ServerPushDeliveryReports.record({
      readings: [
        reading({
          sentAt: SENT_AT + 5,
          isDelivered: false,
          code: "InvalidCredentials",
        }),
        reading({}),
      ],
      currentVia: "relay",
    });

    expect(
      outcomes.map((outcome: ServerSendingOutcome): boolean => {
        return outcome.succeeded;
      }),
    ).toEqual([true, false]);
  });
});

test("never a push token: a reading carries none, and nothing told names one", async () => {
  await ServerPushDeliveryReports.record({
    readings: [
      reading({ isDelivered: false, code: "InvalidCredentials" }),
      reading({ deviceType: "android" }),
    ],
    currentVia: "relay",
  });

  expect(JSON.stringify(outcomes)).not.toContain("ExponentPushToken");
});
