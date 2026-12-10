import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  hungUpRequestError,
  NOTIFICATION_SERVICE_URL,
  refusedOnEveryAddressRequestError,
  refusedRequestError,
  requestFailedWith,
  resetRequestError,
  socketError,
  timedOutRequestError,
  unresolvedNameRequestError,
} from "../../TestingUtils/NotificationRequestErrors";
import {
  getNeverReachedCode,
  getNeverReachedRetryOptions,
  getNeverReachedWaitInMs,
  isNeverReached,
  NEVER_REACHED_MAX_RETRIES,
  NEVER_REACHED_MAX_WAIT_IN_MS,
  NEVER_REACHED_RETRY_BUDGET_IN_MS,
} from "../../../../Server/Utils/Notification/NeverReachedRequest";
import {
  classifyNotificationRequestFailure,
  NotificationRequestFailureKind,
} from "../../../../Server/Utils/OnCall/NotificationRequestFailure";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import Protocol from "../../../../Types/API/Protocol";
import Route from "../../../../Types/API/Route";
import URL from "../../../../Types/API/URL";
import APIException from "../../../../Types/Exception/ApiException";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import Sleep from "../../../../Types/Sleep";
import API, { RequestOutcome } from "../../../../Utils/API";
import axios, {
  AxiosError,
  AxiosHeaders,
  AxiosRequestConfig,
  AxiosResponse,
  InternalAxiosRequestConfig,
} from "axios";

/*
 * A REQUEST THAT NEVER REACHED A PROVIDER IS SENT AGAIN, AND NOTHING ELSE
 * IS (#12947).
 *
 * Twilio, Telegram, WhatsApp and a webhook's receiver are each one request
 * from the Notification service. One that never reached the provider - its
 * name did not resolve, its connection was refused - sent nothing, so it
 * is tried again: a second's DNS hiccup at 03:00 no longer turns an
 * on-call page into an Error. A reset, a hang-up or a timeout may come
 * after the message went out, and is never tried again: a message is
 * never sent twice.
 *
 * Read from what a real request throws (NotificationRequestErrors, which
 * NotificationRequestFailure.test.ts holds to real requests), and through
 * Common's API with a stand-in transport (axios, its callable alone) and a
 * simulated clock.
 */

jest.mock("axios", () => {
  // Keep the real helpers (axios.isAxiosError, AxiosError) and mock only the callable.
  return Object.assign(jest.fn(), jest.requireActual("axios"));
});

// axios's callable, as Common's API calls it with a request: all the stand-ins answer for.
type AxiosCall = (config: AxiosRequestConfig) => Promise<AxiosResponse>;

const mockedAxios: jest.Mock<AxiosCall> =
  axios as unknown as jest.Mock<AxiosCall>;

const PROVIDER_URL: URL = new URL(
  Protocol.HTTPS,
  "api.telegram.org",
  new Route("/bot-token/sendMessage"),
);

// How long each request takes on the simulated clock.
const REQUEST_TAKES_IN_MS: number = 10;

let nowInMs: number = 0;

// Milliseconds passed to every Sleep.sleep call, in order.
let sleptForInMs: Array<number> = [];

// The AxiosError the transport throws, which API.post wraps in an APIException.
function thrownByTheTransport(error: APIException): AxiosError {
  return error.error as AxiosError;
}

// A socket error raised by `syscall`, as the transport throws it.
function failedAt(code: string, syscall?: string): AxiosError {
  return thrownByTheTransport(
    requestFailedWith(
      socketError({
        message: `${syscall || "socket"} ${code} 149.154.167.220:443`,
        code: code,
        syscall: syscall,
      }),
    ),
  );
}

// An error answer, as axios rejects with one.
function answeredWith(status: number): AxiosError {
  const config: InternalAxiosRequestConfig = {
    url: NOTIFICATION_SERVICE_URL,
    method: "post",
    headers: new AxiosHeaders(),
  } as unknown as InternalAxiosRequestConfig;

  return new AxiosError(
    `Request failed with status code ${status}`,
    "ERR_BAD_RESPONSE",
    config,
    {},
    {
      status: status,
      statusText: "",
      headers: {},
      data: {},
      config: config,
    } as unknown as AxiosResponse,
  );
}

function taken(): AxiosResponse {
  return {
    data: { ok: true },
    status: 200,
    statusText: "OK",
    headers: {},
    config: { headers: new AxiosHeaders() },
  } as unknown as AxiosResponse;
}

// A try that takes REQUEST_TAKES_IN_MS of the clock, then fails with `error`.
function failingTry(error: unknown): () => Promise<never> {
  return async (): Promise<never> => {
    nowInMs += REQUEST_TAKES_IN_MS;
    throw error;
  };
}

// Each try in turn fails with the next of `errors`, and the one after them is taken.
function failWithThenTake(...errors: Array<unknown>): void {
  for (const error of errors) {
    mockedAxios.mockImplementationOnce(failingTry(error));
  }

  mockedAxios.mockImplementationOnce(async (): Promise<AxiosResponse> => {
    nowInMs += REQUEST_TAKES_IN_MS;
    return taken();
  });
}

// Every try fails with `error`, taking `takesInMs` of the clock.
function alwaysFailWith(
  error: unknown,
  takesInMs: number = REQUEST_TAKES_IN_MS,
): void {
  mockedAxios.mockImplementation(async (): Promise<never> => {
    nowInMs += takesInMs;
    throw error;
  });
}

// A provider's request, as Telegram's and WhatsApp's senders make it.
async function sendToProvider(): Promise<{
  result: HTTPResponse<JSONObject> | HTTPErrorResponse | Error;
  attempts: number;
}> {
  let attempts: number = 0;

  try {
    const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.post<JSONObject>({
        url: URL.fromString(PROVIDER_URL.toString()),
        data: { chat_id: "12345", text: "Incident #42: Checkout is down." },
        options: {
          ...getNeverReachedRetryOptions(),
          timeout: 10_000,
          onRequestComplete: (outcome: RequestOutcome): void => {
            attempts = outcome.attempts;
          },
        },
      });

    return { result: result, attempts: attempts };
  } catch (error) {
    return { result: error as Error, attempts: attempts };
  }
}

beforeEach(() => {
  jest.clearAllMocks();
  mockedAxios.mockReset();

  nowInMs = 1_700_000_000_000;
  sleptForInMs = [];

  jest.spyOn(Date, "now").mockImplementation(() => {
    return nowInMs;
  });

  jest.spyOn(Sleep, "sleep").mockImplementation(async (ms: number) => {
    sleptForInMs.push(ms);
    nowInMs += ms;
  });

  // Each wait at the middle of its jitter.
  jest.spyOn(Math, "random").mockReturnValue(0.5);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a request that never reached where it was going", () => {
  test.each([
    ["a refused connection", refusedRequestError(), "ECONNREFUSED"],
    [
      "a name refused on every address",
      refusedOnEveryAddressRequestError(),
      "ECONNREFUSED",
    ],
    ["a name that does not exist", unresolvedNameRequestError(), "ENOTFOUND"],
    ["a DNS hiccup", unresolvedNameRequestError("EAI_AGAIN"), "EAI_AGAIN"],
  ])(
    "%s never reached it",
    (_name: string, error: APIException, code: string) => {
      expect(getNeverReachedCode(error)).toBe(code);
      // The same, from the AxiosError alone, as API's retry rule is handed it.
      expect(getNeverReachedCode(thrownByTheTransport(error))).toBe(code);
      expect(isNeverReached(error)).toBe(true);
    },
  );

  test.each([
    ["EHOSTUNREACH"],
    ["ENETUNREACH"],
    ["EADDRNOTAVAIL"],
    ["ETIMEDOUT"],
  ])(
    "%s from connect() never reached it; from a read, it may have",
    (code: string) => {
      expect(getNeverReachedCode(failedAt(code, "connect"))).toBe(code);
      expect(getNeverReachedCode(failedAt(code, "read"))).toBe(null);
      expect(getNeverReachedCode(failedAt(code))).toBe(null);
    },
  );

  test("the socket error itself, as a client that keeps it unwrapped throws it", () => {
    expect(
      getNeverReachedCode(
        socketError({
          message: "getaddrinfo EAI_AGAIN api.twilio.com",
          code: "EAI_AGAIN",
          syscall: "getaddrinfo",
        }),
      ),
    ).toBe("EAI_AGAIN");
    expect(
      isNeverReached(
        socketError({
          message: "read ECONNRESET",
          code: "ECONNRESET",
          syscall: "read",
        }),
      ),
    ).toBe(false);
  });
});

describe("a request that may have gone out is not one", () => {
  test.each([
    ["a reset once it went out", resetRequestError()],
    ["a hang-up", hungUpRequestError()],
    ["a timeout", timedOutRequestError()],
  ])("%s", (_name: string, error: APIException) => {
    expect(getNeverReachedCode(error)).toBe(null);
    expect(isNeverReached(thrownByTheTransport(error))).toBe(false);
  });

  test("nor is an answer, a refusal of the provider's, or anything else thrown", () => {
    expect(isNeverReached(answeredWith(503))).toBe(false);
    expect(isNeverReached(new BadDataException("Chat not found."))).toBe(false);
    expect(isNeverReached(new Error("connect ECONNREFUSED"))).toBe(false);
    expect(isNeverReached(null)).toBe(false);
    expect(isNeverReached("ECONNREFUSED")).toBe(false);
  });

  test("a name refused on one address and reset on the other may have gone out", () => {
    const aggregate: Error & { errors?: Array<Error>; code?: string } =
      new Error("connect ECONNREFUSED ::1:443; read ECONNRESET");

    aggregate.errors = [
      socketError({
        message: "connect ECONNREFUSED ::1:443",
        code: "ECONNREFUSED",
        syscall: "connect",
      }),
      socketError({
        message: "read ECONNRESET",
        code: "ECONNRESET",
        syscall: "read",
      }),
    ];
    aggregate.code = "ECONNREFUSED";

    expect(isNeverReached(requestFailedWith(aggregate))).toBe(false);
  });
});

describe("the Notification service's own requests read it the same way", () => {
  test("never reached it is NotReached, and what may have gone out is NoAnswer", () => {
    for (const error of [
      refusedRequestError(),
      refusedOnEveryAddressRequestError(),
      unresolvedNameRequestError(),
      unresolvedNameRequestError("EAI_AGAIN"),
    ]) {
      expect(classifyNotificationRequestFailure(error)).toEqual({
        kind: NotificationRequestFailureKind.NotReached,
        code: getNeverReachedCode(error),
      });
    }

    for (const error of [
      resetRequestError(),
      hungUpRequestError(),
      timedOutRequestError(),
    ]) {
      expect(classifyNotificationRequestFailure(error)?.kind).toBe(
        NotificationRequestFailureKind.NoAnswer,
      );
    }
  });
});

describe("a provider's request through Common's API", () => {
  test("tried again at most twice, inside 10 seconds, each wait at most 2 seconds", () => {
    const options: ReturnType<typeof getNeverReachedRetryOptions> =
      getNeverReachedRetryOptions();

    expect(NEVER_REACHED_MAX_RETRIES).toBe(2);
    expect(NEVER_REACHED_RETRY_BUDGET_IN_MS).toBe(10_000);
    expect(options.retries).toBe(NEVER_REACHED_MAX_RETRIES);
    expect(options.totalTimeoutInMs).toBe(NEVER_REACHED_RETRY_BUDGET_IN_MS);
    expect(options.maxBackoffInMs).toBe(NEVER_REACHED_MAX_WAIT_IN_MS);
    expect(options.retryOnlyWhen).toBe(isNeverReached);
    expect([1, 2, 3].map(getNeverReachedWaitInMs)).toEqual([1000, 2000, 2000]);
  });

  test.each([
    ["ECONNREFUSED", failedAt("ECONNREFUSED", "connect")],
    ["ENOTFOUND", failedAt("ENOTFOUND", "getaddrinfo")],
    ["EAI_AGAIN", failedAt("EAI_AGAIN", "getaddrinfo")],
  ])(
    "%s once, then the provider takes it: sent once, in 2 attempts",
    async (_code: string, error: AxiosError) => {
      failWithThenTake(error);

      const sent: Awaited<ReturnType<typeof sendToProvider>> =
        await sendToProvider();

      expect(sent.result).toBeInstanceOf(HTTPResponse);
      expect(sent.attempts).toBe(2);
      expect(mockedAxios).toHaveBeenCalledTimes(2);
      expect(sleptForInMs).toHaveLength(1);
      expect(sleptForInMs[0]!).toBeLessThanOrEqual(
        NEVER_REACHED_MAX_WAIT_IN_MS,
      );
    },
  );

  test("never reached every time: 3 attempts, then the send fails as before", async () => {
    alwaysFailWith(failedAt("EAI_AGAIN", "getaddrinfo"));

    const sent: Awaited<ReturnType<typeof sendToProvider>> =
      await sendToProvider();

    expect(sent.result).toBeInstanceOf(APIException);
    expect(sent.attempts).toBe(1 + NEVER_REACHED_MAX_RETRIES);
    expect(mockedAxios).toHaveBeenCalledTimes(1 + NEVER_REACHED_MAX_RETRIES);
  });

  test("a try that takes long is not followed by another past the budget", async () => {
    // Each refusal takes 6 seconds: a second try would start past 10.
    alwaysFailWith(failedAt("ECONNREFUSED", "connect"), 6_000);

    const sent: Awaited<ReturnType<typeof sendToProvider>> =
      await sendToProvider();

    expect(sent.result).toBeInstanceOf(APIException);
    expect(sent.attempts).toBe(2);
  });

  test.each([
    ["ECONNRESET", failedAt("ECONNRESET", "read")],
    ["a hang-up", thrownByTheTransport(hungUpRequestError())],
    ["a timeout", thrownByTheTransport(timedOutRequestError())],
    ["ETIMEDOUT once connected", failedAt("ETIMEDOUT", "read")],
  ])(
    "%s is not tried again: the message may have gone out",
    async (_name: string, error: AxiosError) => {
      alwaysFailWith(error);

      const sent: Awaited<ReturnType<typeof sendToProvider>> =
        await sendToProvider();

      expect(sent.result).toBeInstanceOf(APIException);
      expect(sent.attempts).toBe(1);
      expect(mockedAxios).toHaveBeenCalledTimes(1);
      expect(sleptForInMs).toEqual([]);
    },
  );

  test.each([500, 502, 503, 429])(
    "an answer of %i is the send's result, sent once",
    async (status: number) => {
      alwaysFailWith(answeredWith(status));

      const sent: Awaited<ReturnType<typeof sendToProvider>> =
        await sendToProvider();

      expect(sent.result).toBeInstanceOf(HTTPErrorResponse);
      expect(sent.attempts).toBe(1);
      expect(mockedAxios).toHaveBeenCalledTimes(1);
    },
  );
});
