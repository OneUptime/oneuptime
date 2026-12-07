import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { PushNotificationRelayUrl } from "../../../Server/EnvironmentConfig";
import PushNotificationService, {
  EXPO_PUSH_SEND_TIMEOUT_MESSAGE,
  EXPO_PUSH_SEND_TIMEOUT_MS,
  PUSH_RELAY_SEND_TIMEOUT_MS,
  PushFailureOwner,
  PushSendFailure,
} from "../../../Server/Services/PushNotificationService";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import APIException from "../../../Types/Exception/ApiException";
import { JSONObject } from "../../../Types/JSON";
import PushDeviceType from "../../../Types/PushNotification/PushDeviceType";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import API, { APIRequestOptions } from "../../../Utils/API";

/*
 * A PUSH THAT EXPO, OR THE PUSH RELAY, NEVER ANSWERS FAILS AFTER ABOUT 30
 * SECONDS.
 *
 * Expo's client takes no timeout, and the request to the push relay was
 * sent without one: a request that hung held its push - and a page's
 * notification, Sending - until the stuck check, 15 minutes on. Each send to
 * Expo now gives up after EXPO_PUSH_SEND_TIMEOUT_MS - this server's own, in
 * a batch or alone, and the relay's for another server - and the request to
 * the relay after PUSH_RELAY_SEND_TIMEOUT_MS. A push given up fails as the
 * server's, as one whose relay cannot be reached does.
 *
 * The clock is jest's: Expo's client is a stand-in that never answers, and
 * the test moves time on to the moment the send gives up.
 */

jest.mock("../../../Server/Utils/Telemetry/AppMetrics", () => {
  return {
    __esModule: true,
    default: {
      getNotificationCounter: () => {
        return { add: (): void => {} };
      },
      getNotificationDuration: () => {
        return { record: (): void => {} };
      },
    },
  };
});

const TOKEN: string = "ExponentPushToken[send-timeout-1]";
const OTHER_TOKEN: string = "ExponentPushToken[send-timeout-2]";

const MESSAGE: PushNotificationMessage = {
  title: "Incident #42 created",
  body: "Checkout is down.",
  data: { url: "/incidents/42" },
};

type ExpoSend = (messages: Array<unknown>) => Promise<Array<unknown>>;

function expoClient(): { sendPushNotificationsAsync: ExpoSend } {
  return PushNotificationService["expoClient"] as unknown as {
    sendPushNotificationsAsync: ExpoSend;
  };
}

// Expo takes the request and never answers it.
function expoNeverAnswers(): ReturnType<typeof jest.spyOn> {
  return jest
    .spyOn(expoClient(), "sendPushNotificationsAsync")
    .mockImplementation((): Promise<Array<unknown>> => {
      return new Promise<Array<unknown>>(() => {
        // Never settles.
      });
    });
}

/*
 * Every promise reaction queued so far run: a send's steps between the
 * moment the clock moves and the moment its failure is read are promises
 * alone. (This suite's environment has no setImmediate.)
 */
async function settle(): Promise<void> {
  for (let reaction: number = 0; reaction < 50; reaction++) {
    await Promise.resolve();
  }
}

// Settles until the request went out.
async function untilAsked(isAsked: () => boolean): Promise<void> {
  for (let reaction: number = 0; reaction < 50 && !isAsked(); reaction++) {
    await Promise.resolve();
  }

  expect(isAsked()).toBe(true);
}

interface Watched {
  isSettled: boolean;
}

function watch(promise: Promise<unknown>): Watched {
  const watched: Watched = { isSettled: false };

  promise.then(
    () => {
      watched.isSettled = true;
    },
    () => {
      watched.isSettled = true;
    },
  );

  return watched;
}

/*
 * Moves the clock to a millisecond before the send gives up - still
 * waiting - and then to the moment it does.
 */
async function waitOutTheTimeout(
  sending: Promise<unknown>,
  timeoutInMs: number,
): Promise<void> {
  const watched: Watched = watch(sending);

  jest.advanceTimersByTime(timeoutInMs - 1);
  await settle();

  expect(watched.isSettled).toBe(false);

  jest.advanceTimersByTime(1);
  await settle();
}

beforeEach(() => {
  // Jest's clock for the timeouts; queued callbacks still run as they would.
  jest.useFakeTimers({
    doNotFake: ["nextTick", "queueMicrotask"],
  });
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("how long a push may take", () => {
  test("30 seconds to Expo; a little longer to the relay, which waits that long for Expo itself", () => {
    expect(EXPO_PUSH_SEND_TIMEOUT_MS).toBe(30 * 1000);
    expect(PUSH_RELAY_SEND_TIMEOUT_MS).toBe(35 * 1000);
    expect(EXPO_PUSH_SEND_TIMEOUT_MESSAGE).toBe(
      "Expo did not answer the push within 30 seconds.",
    );
  });
});

describe("a push sent with this server's Expo access token", () => {
  beforeEach(() => {
    jest
      .spyOn(PushNotificationService, "hasExpoAccessToken")
      .mockReturnValue(true);
  });

  test("in a batch: every device's push fails as the server's when Expo has not answered in 30 seconds", async () => {
    const expoSend: ReturnType<typeof jest.spyOn> = expoNeverAnswers();

    const sending: Promise<Array<PromiseSettledResult<unknown>>> =
      PushNotificationService["sendExpoPushBatch"](
        [{ token: TOKEN }, { token: OTHER_TOKEN }],
        MESSAGE,
        PushDeviceType.iOS,
        {},
      );

    await untilAsked(() => {
      return expoSend.mock.calls.length > 0;
    });

    await waitOutTheTimeout(sending, EXPO_PUSH_SEND_TIMEOUT_MS);

    const results: Array<PromiseSettledResult<unknown>> = await sending;

    expect(results).toHaveLength(2);

    for (const result of results) {
      expect(result.status).toBe("rejected");

      const reason: unknown = (result as PromiseRejectedResult).reason;

      expect(reason).toBeInstanceOf(PushSendFailure);
      expect((reason as PushSendFailure).message).toBe(
        EXPO_PUSH_SEND_TIMEOUT_MESSAGE,
      );
      expect((reason as PushSendFailure).owner).toBe(PushFailureOwner.Server);
    }
  });

  test("alone: fails as the server's when Expo has not answered in 30 seconds", async () => {
    const expoSend: ReturnType<typeof jest.spyOn> = expoNeverAnswers();

    const sending: Promise<unknown> = PushNotificationService[
      "sendExpoPushNotification"
    ](TOKEN, MESSAGE, PushDeviceType.Android, {});

    const failure: Promise<unknown> = sending.catch((error: unknown) => {
      return error;
    });

    await untilAsked(() => {
      return expoSend.mock.calls.length > 0;
    });

    await waitOutTheTimeout(sending, EXPO_PUSH_SEND_TIMEOUT_MS);

    const error: unknown = await failure;

    expect(error).toBeInstanceOf(PushSendFailure);
    expect((error as PushSendFailure).message).toBe(
      EXPO_PUSH_SEND_TIMEOUT_MESSAGE,
    );
    expect((error as PushSendFailure).owner).toBe(PushFailureOwner.Server);
  });

  test("Expo answering in time is the push's result, and leaves no timer behind", async () => {
    jest
      .spyOn(expoClient(), "sendPushNotificationsAsync")
      .mockResolvedValue([{ status: "ok", id: "receipt-1" }]);

    const accepted: unknown = await PushNotificationService[
      "sendExpoPushNotification"
    ](TOKEN, MESSAGE, PushDeviceType.iOS, {});

    expect(accepted).toMatchObject({ receiptId: "receipt-1", via: "expo" });
    expect(jest.getTimerCount()).toBe(0);
  });
});

describe("the push relay, sending for another server", () => {
  beforeEach(() => {
    jest
      .spyOn(PushNotificationService, "hasExpoAccessToken")
      .mockReturnValue(true);
  });

  test("gives up on Expo after 30 seconds, so the server that relayed it hears why", async () => {
    const expoSend: ReturnType<typeof jest.spyOn> = expoNeverAnswers();

    const sending: Promise<string | undefined> =
      PushNotificationService.sendRelayPushNotification({
        to: TOKEN,
        title: MESSAGE.title,
        body: MESSAGE.body,
      });

    const failure: Promise<unknown> = sending.catch((error: unknown) => {
      return error;
    });

    await untilAsked(() => {
      return expoSend.mock.calls.length > 0;
    });

    await waitOutTheTimeout(sending, EXPO_PUSH_SEND_TIMEOUT_MS);

    expect(((await failure) as Error).message).toBe(
      EXPO_PUSH_SEND_TIMEOUT_MESSAGE,
    );
  });

  test("Expo answering in time leaves no timer behind", async () => {
    jest
      .spyOn(expoClient(), "sendPushNotificationsAsync")
      .mockResolvedValue([{ status: "ok", id: "receipt-2" }]);

    await expect(
      PushNotificationService.sendRelayPushNotification({
        to: TOKEN,
        title: MESSAGE.title,
        body: MESSAGE.body,
      }),
    ).resolves.toBe("receipt-2");

    expect(jest.getTimerCount()).toBe(0);
  });
});

describe("a push sent through the push relay", () => {
  beforeEach(() => {
    jest
      .spyOn(PushNotificationService, "hasExpoAccessToken")
      .mockReturnValue(false);
  });

  test("is sent to the relay with a timeout", async () => {
    const post: ReturnType<typeof jest.spyOn> = jest
      .spyOn(API, "post")
      .mockResolvedValue(
        new HTTPResponse<JSONObject>(200, { success: true }, {}) as never,
      );

    await PushNotificationService["sendExpoPushNotification"](
      TOKEN,
      MESSAGE,
      PushDeviceType.iOS,
      {},
    );

    expect(post).toHaveBeenCalledTimes(1);

    const request: APIRequestOptions = post.mock
      .calls[0]![0] as APIRequestOptions;

    expect(request.url.toString()).toBe(PushNotificationRelayUrl);
    expect(request.options).toEqual({ timeout: PUSH_RELAY_SEND_TIMEOUT_MS });
  });

  test("a relay that did not answer in time fails the push as the server's", async () => {
    jest
      .spyOn(API, "post")
      .mockRejectedValue(
        new APIException(
          `Request failed to ${PushNotificationRelayUrl}. timeout of ${PUSH_RELAY_SEND_TIMEOUT_MS}ms exceeded`,
        ) as never,
      );

    const error: unknown = await PushNotificationService[
      "sendExpoPushNotification"
    ](TOKEN, MESSAGE, PushDeviceType.iOS, {}).catch((thrown: unknown) => {
      return thrown;
    });

    expect(error).toBeInstanceOf(PushSendFailure);
    expect((error as PushSendFailure).owner).toBe(PushFailureOwner.Server);
    expect((error as PushSendFailure).message).toContain(
      `timeout of ${PUSH_RELAY_SEND_TIMEOUT_MS}ms exceeded`,
    );
  });
});
