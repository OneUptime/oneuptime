import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import OutboundProxyAgents from "Common/Server/Utils/OutboundProxyAgents";
import { clearOutboundProxyEnvironmentForEachTest } from "Common/Tests/Server/TestingUtils/OutboundProxyFixture";
import type { AxiosResponse, InternalAxiosRequestConfig } from "axios";
import Twilio from "twilio";
import RequestClient from "twilio/lib/base/RequestClient";
import TwilioHttpClient, {
  TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS,
  TWILIO_MAX_RETRY_DELAY_IN_MS,
} from "../../FeatureSet/Notification/Utils/TwilioHttpClient";

/*
 * TWILIO'S 429 IS SENT AGAIN, AND NOTHING ELSE IS.
 *
 * Twilio answers 429 when an account sends more requests at once than it
 * may, before it creates anything. Twilio's client sends such a request
 * again when it is made with autoRetry - off unless asked for - so every
 * Twilio client OneUptime makes (TwilioHttpClient.create) asks for it, with
 * a bound. Twilio's client retries nothing else: any other answer, or a
 * request that failed, is the send's result as it was.
 *
 * Each request is answered here, in place of Twilio, by the client's axios
 * adapter: what was sent, and how often, is read from it, and nothing
 * leaves this machine. Twilio's waits are made instant (Math.random), or
 * read from setTimeout.
 */

clearOutboundProxyEnvironmentForEachTest();

// Twilio checks only that an account SID starts with "AC".
const ACCOUNT_SID: string = "AC-test-account";

const MESSAGES_URI: string = `https://api.twilio.com/2010-04-01/Accounts/${ACCOUNT_SID}/Messages.json`;

// An answer Twilio gives, or a request that failed.
type TwilioAnswer = { status: number; body?: unknown } | Error;

const TOO_MANY_REQUESTS: TwilioAnswer = {
  status: 429,
  body: {
    code: 20429,
    message: "Too Many Requests",
    status: 429,
  },
};

const MESSAGE_QUEUED: TwilioAnswer = {
  status: 201,
  body: {
    sid: "SM00000000000000000000000000000001",
    status: "queued",
    account_sid: ACCOUNT_SID,
  },
};

// What each request was sent with, in order.
let sent: Array<InternalAxiosRequestConfig> = [];

/*
 * A Twilio http client whose requests are answered by `answers`, in turn -
 * the last one again once they run out.
 */
function httpClientAnswering(...answers: Array<TwilioAnswer>): RequestClient {
  const httpClient: RequestClient = TwilioHttpClient.create();
  let next: number = 0;

  httpClient.axios.defaults.adapter = async (
    config: InternalAxiosRequestConfig,
  ): Promise<AxiosResponse> => {
    sent.push(config);

    const answer: TwilioAnswer = answers[Math.min(next, answers.length - 1)]!;
    next++;

    if (answer instanceof Error) {
      throw answer;
    }

    return {
      status: answer.status,
      statusText: "",
      headers: {},
      data: answer.body ?? {},
      config: config,
    } as AxiosResponse;
  };

  return httpClient;
}

// An SMS, as the Notification service's SmsService sends one.
async function sendSms(httpClient: RequestClient): Promise<{ sid: string }> {
  return await Twilio(ACCOUNT_SID, "twilio-auth-token", {
    httpClient: httpClient,
  }).messages.create({
    to: "+14155550100",
    from: "+14155550101",
    body: "Incident #12: Checkout is down.",
  });
}

async function failureOf(sending: Promise<unknown>): Promise<Error> {
  try {
    await sending;
  } catch (error) {
    return error as Error;
  }

  throw new Error("The send went through.");
}

beforeEach(() => {
  sent = [];

  // Twilio waits a random share of each backoff: none, here.
  jest.spyOn(Math, "random").mockReturnValue(0);
});

afterEach(() => {
  jest.restoreAllMocks();
  TwilioHttpClient.destroyPooledClientsAndAgents();
  OutboundProxyAgents.destroySharedAgents();
});

describe("every Twilio client OneUptime makes sends a 429 again", () => {
  test("autoRetry is on, at most 5 times, each wait at most 3 seconds", () => {
    const httpClient: RequestClient = TwilioHttpClient.create();

    expect(httpClient.autoRetry).toBe(true);
    expect(httpClient.maxRetries).toBe(TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS);
    expect(httpClient.maxRetryDelay).toBe(TWILIO_MAX_RETRY_DELAY_IN_MS);
    expect(TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS).toBe(5);
    expect(TWILIO_MAX_RETRY_DELAY_IN_MS).toBe(3000);
  });

  test("a 429, then Twilio takes the SMS: it is sent once more, and the send goes through", async () => {
    const message: { sid: string } = await sendSms(
      httpClientAnswering(TOO_MANY_REQUESTS, MESSAGE_QUEUED),
    );

    expect(message.sid).toBe("SM00000000000000000000000000000001");
    expect(sent).toHaveLength(2);
    // The same request, both times.
    expect(sent[1]!.url).toBe(sent[0]!.url);
    expect(sent[1]!.method).toBe(sent[0]!.method);
    expect(sent[1]!.data).toBe(sent[0]!.data);
    expect(new URLSearchParams(String(sent[0]!.data)).get("Body")).toBe(
      "Incident #12: Checkout is down.",
    );
  });

  test("a 429 every time: sent 6 times in all, then the send fails with Twilio's 429", async () => {
    const failure: Error = await failureOf(
      sendSms(httpClientAnswering(TOO_MANY_REQUESTS)),
    );

    expect(sent).toHaveLength(TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS + 1);
    expect((failure as Error & { status?: number }).status).toBe(429);
  });

  test("a request sent again goes the way every request to Twilio goes", async () => {
    await sendSms(httpClientAnswering(TOO_MANY_REQUESTS, MESSAGE_QUEUED));

    expect(sent).toHaveLength(2);

    for (const config of sent) {
      // TwilioHttpClient's route: its own keep-alive agent, axios's proxy off.
      expect(config.httpsAgent).toBeDefined();
      expect(config.proxy).toBe(false);
    }

    expect(sent[1]!.httpsAgent).toBe(sent[0]!.httpsAgent);
  });

  test("Twilio's waits before each try: doubling from 200 ms, none longer than 3 seconds - 6 seconds in all", async () => {
    // The longest wait Twilio's jitter can draw.
    jest.spyOn(Math, "random").mockReturnValue(0.999999);

    const waitsInMs: Array<number> = [];
    const realSetTimeout: typeof setTimeout = global.setTimeout;

    jest.spyOn(global, "setTimeout").mockImplementation(((
      callback: () => void,
      waitInMs?: number,
    ): ReturnType<typeof setTimeout> => {
      waitsInMs.push(waitInMs || 0);
      return realSetTimeout(callback, 0);
    }) as unknown as typeof setTimeout);

    await failureOf(sendSms(httpClientAnswering(TOO_MANY_REQUESTS)));

    expect(waitsInMs).toEqual([199, 399, 799, 1599, 2999]);

    for (const waitInMs of waitsInMs) {
      expect(waitInMs).toBeLessThanOrEqual(TWILIO_MAX_RETRY_DELAY_IN_MS);
    }

    expect(
      waitsInMs.reduce((total: number, waitInMs: number): number => {
        return total + waitInMs;
      }, 0),
    ).toBeLessThanOrEqual(6000);
  });
});

describe("nothing but a 429 is sent again: the SMS or call may have gone out", () => {
  test.each([500, 502, 503, 504, 400, 401, 404])(
    "an answer of %i is the send's result, sent once",
    async (status: number) => {
      const answer: { statusCode: number } = await httpClientAnswering({
        status: status,
        body: { code: 20500, message: "Twilio said no.", status: status },
      }).request({
        method: "post",
        uri: MESSAGES_URI,
        username: ACCOUNT_SID,
        password: "twilio-auth-token",
        data: { To: "+14155550100", From: "+14155550101", Body: "Hi" },
      });

      expect(answer.statusCode).toBe(status);
      expect(sent).toHaveLength(1);
    },
  );

  test("a request that failed - reset once it went out - is not sent again", async () => {
    const reset: Error & { code?: string } = new Error("socket hang up");
    reset.code = "ECONNRESET";

    const failure: Error = await failureOf(sendSms(httpClientAnswering(reset)));

    expect(failure.message).toBe("socket hang up");
    expect(sent).toHaveLength(1);
  });

  test("a request that timed out is not sent again", async () => {
    const timedOut: Error & { code?: string } = new Error(
      "timeout of 30000ms exceeded",
    );
    timedOut.code = "ECONNABORTED";

    await failureOf(sendSms(httpClientAnswering(timedOut)));

    expect(sent).toHaveLength(1);
  });
});
