import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import OutboundProxyAgents from "Common/Server/Utils/OutboundProxyAgents";
import {
  NEVER_REACHED_MAX_RETRIES,
  NEVER_REACHED_RETRY_BUDGET_IN_MS,
} from "Common/Server/Utils/Notification/NeverReachedRequest";
import { clearOutboundProxyEnvironmentForEachTest } from "Common/Tests/Server/TestingUtils/OutboundProxyFixture";
import { socketError } from "Common/Tests/Server/TestingUtils/NotificationRequestErrors";
import Sleep from "Common/Types/Sleep";
import { AxiosError, AxiosResponse, InternalAxiosRequestConfig } from "axios";
import Twilio from "twilio";
import RequestClient from "twilio/lib/base/RequestClient";
import TwilioHttpClient, {
  TWILIO_MAX_RETRIES_ON_TOO_MANY_REQUESTS,
  TWILIO_MAX_RETRY_DELAY_IN_MS,
} from "../../FeatureSet/Notification/Utils/TwilioHttpClient";
import TwilioRequestTries from "../../FeatureSet/Notification/Utils/TwilioRequestTries";

/*
 * TWILIO'S 429 IS SENT AGAIN, AND SO IS A REQUEST THAT NEVER REACHED
 * TWILIO - NOTHING ELSE IS.
 *
 * Twilio answers 429 when an account sends more requests at once than it
 * may, before it creates anything. Twilio's client sends such a request
 * again when it is made with autoRetry - off unless asked for - so every
 * Twilio client OneUptime makes (TwilioHttpClient.create) asks for it, with
 * a bound. A request that never reached Twilio - api.twilio.com did not
 * resolve, or its connection was refused - sent nothing either, and
 * TwilioHttpClient sends it again, twice at most (#12947). Any other
 * answer, or a request that failed once it may have gone out, is the
 * send's result as it was: no SMS or call goes out twice.
 *
 * Each request is answered here, in place of Twilio, by the client's axios
 * adapter: what was sent, and how often, is read from it, and nothing
 * leaves this machine. Twilio's waits are made instant (Math.random), or
 * read from setTimeout; TwilioHttpClient's from Sleep.
 */

clearOutboundProxyEnvironmentForEachTest();

// Twilio checks only that an account SID starts with "AC".
const ACCOUNT_SID: string = "AC-test-account";

const MESSAGES_URI: string = `https://api.twilio.com/2010-04-01/Accounts/${ACCOUNT_SID}/Messages.json`;

/*
 * An answer Twilio gives, or a request that failed - as it is thrown, or
 * made from the request, as axios's http adapter makes its errors.
 */
type TwilioAnswer =
  | { status: number; body?: unknown }
  | Error
  | ((config: InternalAxiosRequestConfig) => Error);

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

    if (typeof answer === "function") {
      throw answer(config);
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

/*
 * A socket error raised by `syscall`, as axios's http adapter hands it on
 * (AxiosError.from), with the request it was for: one that never left
 * (ENOTFOUND from getaddrinfo, ECONNREFUSED from connect), or one that may
 * have (ECONNRESET from a read).
 */
function failedAt(
  code: string,
  syscall: string,
): (config: InternalAxiosRequestConfig) => Error {
  return (config: InternalAxiosRequestConfig): Error => {
    return AxiosError.from(
      socketError({
        message: `${syscall} ${code} api.twilio.com`,
        code: code,
        syscall: syscall,
      }),
      code,
      config,
    );
  };
}

// TwilioHttpClient's waits before each try again, in order.
let waitedInMs: Array<number> = [];

beforeEach(() => {
  sent = [];
  waitedInMs = [];

  // Twilio waits a random share of each backoff: none, here.
  jest.spyOn(Math, "random").mockReturnValue(0);

  // TwilioHttpClient's waits are not waited out.
  jest.spyOn(Sleep, "sleep").mockImplementation(async (ms: number) => {
    waitedInMs.push(ms);
  });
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

  test.each([
    // The socket errors of a request that may have gone out.
    ["reset once it went out", failedAt("ECONNRESET", "read")],
    ["timed out on a connection already open", failedAt("ETIMEDOUT", "read")],
    [
      "timed out by axios",
      (config: InternalAxiosRequestConfig): Error => {
        return new AxiosError(
          "timeout of 30000ms exceeded",
          AxiosError.ECONNABORTED,
          config,
        );
      },
    ],
  ])(
    "a request %s, as axios throws it, is not sent again",
    async (
      _name: string,
      answer: (config: InternalAxiosRequestConfig) => Error,
    ) => {
      await failureOf(sendSms(httpClientAnswering(answer)));

      expect(sent).toHaveLength(1);
      expect(waitedInMs).toEqual([]);
    },
  );
});

describe("a request that never reached Twilio is sent again (#12947)", () => {
  test.each([
    ["api.twilio.com did not resolve", "ENOTFOUND", "getaddrinfo"],
    ["a DNS hiccup", "EAI_AGAIN", "getaddrinfo"],
    ["its connection was refused", "ECONNREFUSED", "connect"],
  ])(
    "%s once, then Twilio takes the SMS: it is sent once more, after a second",
    async (_name: string, code: string, syscall: string) => {
      const message: { sid: string } = await sendSms(
        httpClientAnswering(failedAt(code, syscall), MESSAGE_QUEUED),
      );

      expect(message.sid).toBe("SM00000000000000000000000000000001");
      expect(sent).toHaveLength(2);
      // The same request, both times, through the same route.
      expect(sent[1]!.url).toBe(sent[0]!.url);
      expect(sent[1]!.data).toBe(sent[0]!.data);
      expect(sent[1]!.httpsAgent).toBe(sent[0]!.httpsAgent);
      expect(waitedInMs).toEqual([1000]);
    },
  );

  test("never reached every time: tried 3 times in all, then the send fails as it did", async () => {
    const failure: Error = await failureOf(
      sendSms(httpClientAnswering(failedAt("ECONNREFUSED", "connect"))),
    );

    expect(sent).toHaveLength(1 + NEVER_REACHED_MAX_RETRIES);
    expect(waitedInMs).toEqual([1000, 2000]);
    expect((failure as AxiosError).code).toBe("ECONNREFUSED");
  });

  test("a try that would start more than 10 seconds after the first is not made", async () => {
    let nowInMs: number = 1_700_000_000_000;

    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowInMs;
    });
    jest.spyOn(Sleep, "sleep").mockImplementation(async (ms: number) => {
      waitedInMs.push(ms);
      nowInMs += ms;
    });

    const httpClient: RequestClient = httpClientAnswering(
      failedAt("EAI_AGAIN", "getaddrinfo"),
    );
    const answer: (
      config: InternalAxiosRequestConfig,
    ) => Promise<AxiosResponse> = httpClient.axios.defaults.adapter as (
      config: InternalAxiosRequestConfig,
    ) => Promise<AxiosResponse>;

    // The resolver takes 5 seconds to give up, each time.
    httpClient.axios.defaults.adapter = async (
      config: InternalAxiosRequestConfig,
    ): Promise<AxiosResponse> => {
      nowInMs += 5000;
      return await answer(config);
    };

    await failureOf(sendSms(httpClient));

    // At 0 and 6 seconds; the next would start at 13.
    expect(sent).toHaveLength(2);
    expect(waitedInMs).toEqual([1000]);
    expect(NEVER_REACHED_RETRY_BUDGET_IN_MS).toBe(10_000);
  });
});

describe("each send counts the requests it made to Twilio, for its log (#12947)", () => {
  test("one Twilio took at once: 1", async () => {
    const tries: TwilioRequestTries = new TwilioRequestTries();

    await tries.run(() => {
      return sendSms(httpClientAnswering(MESSAGE_QUEUED));
    });

    expect(tries.count).toBe(1);
  });

  test("one that never reached Twilio, then one Twilio took: 2", async () => {
    const tries: TwilioRequestTries = new TwilioRequestTries();

    await tries.run(() => {
      return sendSms(
        httpClientAnswering(
          failedAt("ENOTFOUND", "getaddrinfo"),
          MESSAGE_QUEUED,
        ),
      );
    });

    expect(tries.count).toBe(2);
  });

  test("a 429, then one Twilio took: 2", async () => {
    const tries: TwilioRequestTries = new TwilioRequestTries();

    await tries.run(() => {
      return sendSms(httpClientAnswering(TOO_MANY_REQUESTS, MESSAGE_QUEUED));
    });

    expect(tries.count).toBe(2);
  });

  test("two sends at once on one client never count each other's", async () => {
    const httpClient: RequestClient = httpClientAnswering(
      failedAt("ECONNREFUSED", "connect"),
      MESSAGE_QUEUED,
    );
    const first: TwilioRequestTries = new TwilioRequestTries();
    const second: TwilioRequestTries = new TwilioRequestTries();

    await Promise.all([
      first.run(() => {
        return sendSms(httpClient);
      }),
      second.run(() => {
        return sendSms(httpClient);
      }),
    ]);

    expect(sent).toHaveLength(3);
    expect(first.count).toBe(2);
    expect(second.count).toBe(1);
  });
});
