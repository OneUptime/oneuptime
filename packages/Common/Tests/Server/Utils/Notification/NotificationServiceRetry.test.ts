import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import OnCallTimelineRows, {
  StoredOnCallNotification,
} from "../../TestingUtils/OnCallTimelineRows";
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
import CallService from "../../../../Server/Services/CallService";
import MailService from "../../../../Server/Services/MailService";
import SmsService from "../../../../Server/Services/SmsService";
import TelegramService from "../../../../Server/Services/TelegramService";
import UserOnCallLogTimelineService from "../../../../Server/Services/UserOnCallLogTimelineService";
import WebhookService from "../../../../Server/Services/WebhookService";
import WhatsAppService from "../../../../Server/Services/WhatsAppService";
import BlockedProjectNotifications from "../../../../Server/Utils/Notification/BlockedProjectNotifications";
import {
  getNotificationServiceRetryOptions,
  isNotTakenByNotificationService,
  NOTIFICATION_SERVICE_MAX_BACKOFF_IN_MS,
  NOTIFICATION_SERVICE_MAX_RETRIES,
  NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS,
} from "../../../../Server/Utils/Notification/NotificationServiceRetry";
import {
  classifyNotificationRequestFailure,
  getNotReachedStatusMessage,
  NotificationRequestFailureKind,
} from "../../../../Server/Utils/OnCall/NotificationRequestFailure";
import {
  getAnsweredFailureStatusMessage,
  whenNotificationRequestAnswers,
  whenNotificationRequestFails,
} from "../../../../Server/Utils/OnCall/OnCallSendFailure";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import Email from "../../../../Types/Email";
import APIException from "../../../../Types/Exception/ApiException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import Phone from "../../../../Types/Phone";
import Sleep from "../../../../Types/Sleep";
import UserNotificationStatus from "../../../../Types/UserNotification/UserNotificationStatus";
import axios, {
  AxiosError,
  AxiosHeaders,
  AxiosRequestConfig,
  AxiosResponse,
  InternalAxiosRequestConfig,
} from "axios";

/*
 * A REQUEST TO THE NOTIFICATION SERVICE IS SENT AGAIN ONLY WHEN NOTHING CAN
 * HAVE BEEN SENT (NotificationServiceRetry).
 *
 * Each sender - an email, an SMS, a call, a WhatsApp or Telegram message, a
 * webhook - goes through Common's API.post to a transport that is a stand-in
 * here (axios, its callable alone), throwing what a real request throws
 * (NotificationRequestErrors, which NotificationRequestFailure.test.ts holds
 * to real requests). The wall clock is simulated: the transport and each
 * backoff move it on, so the budget is exact.
 *
 *  - Sent again: never reached the service (refused, a name that did not
 *    resolve), or answered 503 or 429.
 *  - Never sent again: a timeout, a reset or a hang-up once the request may
 *    have gone out, and every other answer.
 *  - Tried for about 30 seconds, waits included, no wait longer than
 *    NOTIFICATION_SERVICE_MAX_BACKOFF_IN_MS.
 *  - What a page's notification says after the last try is what it said of
 *    that failure before (OnCallSendFailure).
 */

jest.mock("axios", () => {
  // Keep the real helpers (axios.isAxiosError, AxiosError) and mock only the callable.
  return Object.assign(jest.fn(), jest.requireActual("axios"));
});

jest.mock("../../../../Server/Services/UserOnCallLogTimelineService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneBy: jest.fn() },
  };
});

// axios's callable, as Common's API calls it with a request: all the stand-ins answer for.
type AxiosCall = (config: AxiosRequestConfig) => Promise<AxiosResponse>;

const mockedAxios: jest.Mock<AxiosCall> =
  axios as unknown as jest.Mock<AxiosCall>;

const NOTIFICATION_ID: ObjectID = new ObjectID(
  "0c0c0000-0000-4000-8000-0000000000c7",
);

const FALLBACK: string = "Error sending SMS.";

// How long each request takes on the simulated clock.
const REQUEST_TAKES_IN_MS: number = 10;

let nowInMs: number = 0;

// Milliseconds passed to every Sleep.sleep call, in order.
let sleptForInMs: Array<number> = [];

let timeline: OnCallTimelineRows;

function notification(): StoredOnCallNotification {
  return timeline.get(NOTIFICATION_ID)!;
}

// The AxiosError the transport throws, which API.post wraps in an APIException.
function thrownByTheTransport(error: APIException): AxiosError {
  return error.error as AxiosError;
}

// A socket error raised by `syscall`, as the transport throws it.
function failedAt(code: string, syscall: string): AxiosError {
  return thrownByTheTransport(
    requestFailedWith(
      socketError({
        message: `${syscall} ${code} 10.0.0.5:3002`,
        code: code,
        syscall: syscall,
      }),
    ),
  );
}

const ANSWER_BODY: JSONObject = { error: "The Notification service said no." };

// An error answer, as axios rejects with one.
function answeredWith(
  status: number,
  headers: Record<string, string> = {},
): AxiosError {
  const config: InternalAxiosRequestConfig = {
    url: NOTIFICATION_SERVICE_URL,
    method: "post",
    headers: new AxiosHeaders(),
  } as unknown as InternalAxiosRequestConfig;

  return new AxiosError(
    `Request failed with status code ${status}`,
    status >= 500 ? "ERR_BAD_RESPONSE" : "ERR_BAD_REQUEST",
    config,
    {},
    {
      status: status,
      statusText: "",
      headers: headers,
      data: ANSWER_BODY,
      config: config,
    } as unknown as AxiosResponse,
  );
}

// The service took the request.
function taken(): AxiosResponse {
  return {
    data: {},
    status: 200,
    statusText: "OK",
    headers: {},
    config: { headers: new AxiosHeaders() },
  } as unknown as AxiosResponse;
}

// A try that takes REQUEST_TAKES_IN_MS of the clock and fails with `error`.
function failingTry(error: unknown): () => Promise<never> {
  return async (): Promise<never> => {
    nowInMs += REQUEST_TAKES_IN_MS;
    throw error;
  };
}

// Every try fails with `error`.
function alwaysFailWith(error: unknown): void {
  mockedAxios.mockImplementation(failingTry(error));
}

// Each try in turn fails with the next of `errors`, and the one after them is taken.
function failWithThenTake(...errors: Array<unknown>): void {
  for (const error of errors) {
    mockedAxios.mockImplementationOnce(failingTry(error));
  }

  mockedAxios.mockImplementationOnce(async () => {
    nowInMs += REQUEST_TAKES_IN_MS;
    return taken();
  });
}

function sms(): Promise<unknown> {
  return SmsService.sendSms(
    {
      to: new Phone("+14155550100"),
      message: "Incident #42: Checkout is down.",
    },
    { userOnCallLogTimelineId: NOTIFICATION_ID },
  );
}

// Every request to the Notification service, as its sender makes it.
const SENDERS: Array<[string, () => Promise<unknown>]> = [
  [
    "an email",
    (): Promise<unknown> => {
      return MailService.sendMail({
        toEmail: new Email("oncall@example.com"),
        subject: "Incident #42",
        body: "Checkout is down.",
        vars: {},
      });
    },
  ],
  ["an SMS", sms],
  [
    "a call",
    (): Promise<unknown> => {
      return CallService.makeCall(
        {
          to: new Phone("+14155550100"),
          data: [{ sayMessage: "Incident #42: Checkout is down." }],
        },
        {},
      );
    },
  ],
  [
    "a WhatsApp message",
    (): Promise<unknown> => {
      return WhatsAppService.sendWhatsAppMessage({
        to: new Phone("+14155550100"),
        body: "Incident #42: Checkout is down.",
      });
    },
  ],
  [
    "a Telegram message",
    (): Promise<unknown> => {
      return TelegramService.sendTelegramMessage({
        to: "12345",
        body: "Incident #42: Checkout is down.",
      });
    },
  ],
  [
    "a webhook",
    (): Promise<unknown> => {
      return WebhookService.sendWebhook({
        url: "https://hooks.example.com/on-call",
        eventType: "incident.created",
        payload: { id: "42" },
      });
    },
  ],
];

// The failures that say nothing can have been sent.
const NOT_TAKEN: Array<[string, () => unknown]> = [
  [
    "refused",
    (): unknown => {
      return thrownByTheTransport(refusedRequestError());
    },
  ],
  [
    "refused on every address of the name",
    (): unknown => {
      return thrownByTheTransport(refusedOnEveryAddressRequestError());
    },
  ],
  [
    "a name not found",
    (): unknown => {
      return thrownByTheTransport(unresolvedNameRequestError("ENOTFOUND"));
    },
  ],
  [
    "a name not resolved yet",
    (): unknown => {
      return thrownByTheTransport(unresolvedNameRequestError("EAI_AGAIN"));
    },
  ],
  [
    "a host unreachable, raised by connect()",
    (): unknown => {
      return failedAt("EHOSTUNREACH", "connect");
    },
  ],
  [
    "a connection not opened in time, raised by connect()",
    (): unknown => {
      return failedAt("ETIMEDOUT", "connect");
    },
  ],
  [
    "503, not ready yet",
    (): unknown => {
      return answeredWith(503, { "retry-after": "5" });
    },
  ],
  [
    "429, too many requests",
    (): unknown => {
      return answeredWith(429);
    },
  ],
];

// The failures that may come after the service sent the message.
const MAY_HAVE_BEEN_SENT: Array<[string, () => unknown]> = [
  [
    "timed out",
    (): unknown => {
      return thrownByTheTransport(timedOutRequestError());
    },
  ],
  [
    "reset",
    (): unknown => {
      return thrownByTheTransport(resetRequestError());
    },
  ],
  [
    "hung up",
    (): unknown => {
      return thrownByTheTransport(hungUpRequestError());
    },
  ],
  [
    "a broken pipe while writing the request",
    (): unknown => {
      return failedAt("EPIPE", "write");
    },
  ],
  [
    "a timeout on a connection already open",
    (): unknown => {
      return failedAt("ETIMEDOUT", "read");
    },
  ],
  [
    "cancelled",
    (): unknown => {
      return new AxiosError("canceled", "ERR_CANCELED");
    },
  ],
  ...[500, 502, 504, 400, 401, 403, 404, 408, 413, 422, 425].map(
    (status: number): [string, () => unknown] => {
      return [
        `answered ${status}`,
        (): unknown => {
          return answeredWith(status);
        },
      ];
    },
  ),
];

beforeEach(() => {
  jest.clearAllMocks();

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

  jest.spyOn(BlockedProjectNotifications, "getRefusal").mockResolvedValue(null);

  timeline = new OnCallTimelineRows();
  timeline.add(NOTIFICATION_ID, UserNotificationStatus.Sending);
  timeline.standIn(UserOnCallLogTimelineService);
});

afterEach(() => {
  mockedAxios.mockReset();
  jest.restoreAllMocks();
});

describe("which failures say nothing can have been sent (isNotTakenByNotificationService)", () => {
  test.each(NOT_TAKEN)(
    "%s: sent again",
    (_name: string, error: () => unknown) => {
      expect(isNotTakenByNotificationService(error())).toBe(true);
    },
  );

  test.each(MAY_HAVE_BEEN_SENT)(
    "%s: never sent again",
    (_name: string, error: () => unknown) => {
      expect(isNotTakenByNotificationService(error())).toBe(false);
    },
  );

  test("read through the APIException API.post wraps a request's error in", () => {
    expect(isNotTakenByNotificationService(refusedRequestError())).toBe(true);
    expect(isNotTakenByNotificationService(timedOutRequestError())).toBe(false);
  });

  test("what is no request's failure at all is never sent again", () => {
    expect(isNotTakenByNotificationService(new Error("boom"))).toBe(false);
    expect(isNotTakenByNotificationService("boom")).toBe(false);
    expect(isNotTakenByNotificationService(null)).toBe(false);
    expect(isNotTakenByNotificationService(undefined)).toBe(false);
    expect(
      isNotTakenByNotificationService(
        new HTTPErrorResponse(503, ANSWER_BODY, {}),
      ),
    ).toBe(false);
  });
});

describe("how a request to the Notification service is tried", () => {
  test("for about 30 seconds, no wait longer than 8, by the rule above", () => {
    expect(NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS).toBe(30 * 1000);
    expect(NOTIFICATION_SERVICE_MAX_BACKOFF_IN_MS).toBe(8 * 1000);
    expect(getNotificationServiceRetryOptions()).toEqual({
      retries: NOTIFICATION_SERVICE_MAX_RETRIES,
      exponentialBackoff: true,
      maxBackoffInMs: NOTIFICATION_SERVICE_MAX_BACKOFF_IN_MS,
      totalTimeoutInMs: NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS,
      retryOnlyWhen: isNotTakenByNotificationService,
    });
  });
});

describe("every sender to the Notification service", () => {
  test.each(SENDERS)(
    "%s: a request that never reached the service is sent again, and goes through",
    async (_name: string, send: () => Promise<unknown>) => {
      failWithThenTake(thrownByTheTransport(refusedRequestError()));

      const answer: unknown = await send();

      expect(mockedAxios).toHaveBeenCalledTimes(2);
      expect(answer).toBeInstanceOf(HTTPResponse);
      expect(sleptForInMs).toEqual([1500]);
    },
  );

  test.each(SENDERS)(
    "%s: a name that did not resolve yet is sent again, and goes through",
    async (_name: string, send: () => Promise<unknown>) => {
      failWithThenTake(
        thrownByTheTransport(unresolvedNameRequestError("EAI_AGAIN")),
        thrownByTheTransport(unresolvedNameRequestError("EAI_AGAIN")),
      );

      const answer: unknown = await send();

      expect(mockedAxios).toHaveBeenCalledTimes(3);
      expect(answer).toBeInstanceOf(HTTPResponse);
    },
  );

  test.each(SENDERS)(
    "%s: a 503 is sent again once its Retry-After is waited out",
    async (_name: string, send: () => Promise<unknown>) => {
      failWithThenTake(answeredWith(503, { "retry-after": "5" }));

      const answer: unknown = await send();

      expect(mockedAxios).toHaveBeenCalledTimes(2);
      expect(answer).toBeInstanceOf(HTTPResponse);
      expect(sleptForInMs).toEqual([5000]);
    },
  );

  test.each(SENDERS)(
    "%s: a 429 is sent again",
    async (_name: string, send: () => Promise<unknown>) => {
      failWithThenTake(answeredWith(429));

      const answer: unknown = await send();

      expect(mockedAxios).toHaveBeenCalledTimes(2);
      expect(answer).toBeInstanceOf(HTTPResponse);
    },
  );

  test.each(SENDERS)(
    "%s: a 500 is not sent again - the service may have sent it",
    async (_name: string, send: () => Promise<unknown>) => {
      alwaysFailWith(answeredWith(500));

      const answer: unknown = await send();

      expect(mockedAxios).toHaveBeenCalledTimes(1);
      expect(sleptForInMs).toEqual([]);
      expect(answer).toBeInstanceOf(HTTPErrorResponse);
      expect((answer as HTTPErrorResponse).statusCode).toBe(500);
    },
  );

  test.each(SENDERS)(
    "%s: a timeout once the request went out is not sent again",
    async (_name: string, send: () => Promise<unknown>) => {
      alwaysFailWith(thrownByTheTransport(timedOutRequestError()));

      await expect(send()).rejects.toThrow(APIException);

      expect(mockedAxios).toHaveBeenCalledTimes(1);
      expect(sleptForInMs).toEqual([]);
    },
  );
});

describe("a request that may have reached the service is tried once", () => {
  test.each(MAY_HAVE_BEEN_SENT)(
    "%s: one try, no wait",
    async (_name: string, error: () => unknown) => {
      alwaysFailWith(error());

      await sms().catch(() => {
        // A request that got no answer throws; one answered with an error does not.
      });

      expect(mockedAxios).toHaveBeenCalledTimes(1);
      expect(sleptForInMs).toEqual([]);
    },
  );

  test("refused, then timed out: the timeout is not sent again", async () => {
    mockedAxios
      .mockRejectedValueOnce(thrownByTheTransport(refusedRequestError()))
      .mockRejectedValueOnce(thrownByTheTransport(timedOutRequestError()));

    await expect(sms()).rejects.toThrow(APIException);

    expect(mockedAxios).toHaveBeenCalledTimes(2);
  });
});

describe("how long a request is tried for", () => {
  test("a service that stays unreachable is tried until the next try would start past 30 seconds", async () => {
    const startedAtInMs: number = nowInMs;

    alwaysFailWith(thrownByTheTransport(refusedRequestError()));

    await expect(sms()).rejects.toThrow(APIException);

    /*
     * Tries start at 0, 1.51, 4.52, 10.53, 16.54, 22.55 and 28.56 seconds,
     * each wait doubling from a second and a half, held to 6 seconds (8
     * seconds at most, at the middle of its jitter). The next would start
     * at 34.57 seconds, past the budget.
     */
    expect(mockedAxios).toHaveBeenCalledTimes(7);
    expect(sleptForInMs).toEqual([1500, 3000, 6000, 6000, 6000, 6000]);
    expect(nowInMs - startedAtInMs).toBeLessThan(
      NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS,
    );
  });

  // When each try against a service that stays unreachable started, from the first.
  async function tryStartsWhileUnreachable(): Promise<Array<number>> {
    const startedAtInMs: number = nowInMs;
    const tryStartsInMs: Array<number> = [];

    mockedAxios.mockImplementation(async () => {
      tryStartsInMs.push(nowInMs - startedAtInMs);
      nowInMs += REQUEST_TAKES_IN_MS;
      throw thrownByTheTransport(refusedRequestError());
    });

    await expect(sms()).rejects.toThrow(APIException);

    return tryStartsInMs;
  }

  test("however the jitter falls, no try starts past the budget and no wait is longer than 8 seconds", async () => {
    for (const random of [0, 0.25, 0.5, 0.75, 0.999999]) {
      jest.spyOn(Math, "random").mockReturnValue(random);
      mockedAxios.mockReset();
      sleptForInMs = [];

      const tryStartsInMs: Array<number> = await tryStartsWhileUnreachable();

      expect(tryStartsInMs.length).toBeGreaterThan(1);
      expect(tryStartsInMs.length).toBeLessThanOrEqual(
        NOTIFICATION_SERVICE_MAX_RETRIES + 1,
      );

      for (const startInMs of tryStartsInMs) {
        expect(startInMs).toBeLessThan(NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS);
      }

      for (const waitInMs of sleptForInMs) {
        expect(waitInMs).toBeLessThanOrEqual(
          NOTIFICATION_SERVICE_MAX_BACKOFF_IN_MS,
        );
      }
    }
  });

  test("a service that keeps answering 503 is asked again each Retry-After, and its answer is handed back", async () => {
    alwaysFailWith(answeredWith(503, { "retry-after": "5" }));

    const answer: unknown = await sms();

    // Tries start at 0, 5.01, 10.02, 15.03, 20.04 and 25.05 seconds.
    expect(mockedAxios).toHaveBeenCalledTimes(6);
    expect(sleptForInMs).toEqual([5000, 5000, 5000, 5000, 5000]);
    expect(answer).toBeInstanceOf(HTTPErrorResponse);
    expect((answer as HTTPErrorResponse).statusCode).toBe(503);
  });

  test("a Retry-After longer than 8 seconds is waited 8", async () => {
    alwaysFailWith(answeredWith(429, { "retry-after": "120" }));

    await sms();

    // Tries start at 0, 8.01, 16.02 and 24.03 seconds.
    expect(mockedAxios).toHaveBeenCalledTimes(4);
    expect(sleptForInMs).toEqual([8000, 8000, 8000]);
  });
});

/*
 * What a page's notification says of the failure left after the last try:
 * what OnCallSendFailure said of that failure before there were retries.
 */
describe("a page's notification, after the last try (OnCallSendFailure)", () => {
  async function page(): Promise<void> {
    await sms()
      .then(
        whenNotificationRequestAnswers({
          userOnCallLogTimelineId: NOTIFICATION_ID,
        }),
      )
      .catch(
        whenNotificationRequestFails({
          userOnCallLogTimelineId: NOTIFICATION_ID,
          fallbackStatusMessage: FALLBACK,
        }),
      );
  }

  test("never reached on any try: Error, the service could not be reached", async () => {
    alwaysFailWith(thrownByTheTransport(refusedRequestError()));

    await page();

    expect(mockedAxios).toHaveBeenCalledTimes(7);
    expect(notification()).toMatchObject({
      status: UserNotificationStatus.Error,
      statusMessage: getNotReachedStatusMessage("ECONNREFUSED"),
    });
  });

  test("a name that never resolved: Error, the service could not be reached", async () => {
    alwaysFailWith(
      thrownByTheTransport(unresolvedNameRequestError("ENOTFOUND")),
    );

    await page();

    expect(notification()).toMatchObject({
      status: UserNotificationStatus.Error,
      statusMessage: getNotReachedStatusMessage("ENOTFOUND"),
    });
  });

  test("refused, then timed out: nothing is claimed - the last try may have reached the service", async () => {
    mockedAxios
      .mockRejectedValueOnce(thrownByTheTransport(refusedRequestError()))
      .mockRejectedValueOnce(thrownByTheTransport(timedOutRequestError()));

    await page();

    expect(mockedAxios).toHaveBeenCalledTimes(2);
    expect(notification().status).toBe(UserNotificationStatus.Sending);
    expect(timeline.writes).toEqual([]);
  });

  test("503 on every try: Error, in the service's answer", async () => {
    alwaysFailWith(answeredWith(503, { "retry-after": "5" }));

    await page();

    expect(notification()).toMatchObject({
      status: UserNotificationStatus.Error,
      statusMessage: getAnsweredFailureStatusMessage({
        statusCode: 503,
        message: new HTTPErrorResponse(503, ANSWER_BODY, {}).message,
      }),
    });
  });

  test("refused, then taken: nothing is written - the service writes how it went", async () => {
    failWithThenTake(thrownByTheTransport(refusedRequestError()));

    await page();

    expect(mockedAxios).toHaveBeenCalledTimes(2);
    expect(notification().status).toBe(UserNotificationStatus.Sending);
    expect(timeline.writes).toEqual([]);
  });

  test("the failure handed on is the last try's, read as it always was", async () => {
    alwaysFailWith(thrownByTheTransport(refusedRequestError()));

    let thrown: unknown = null;

    await sms().catch((error: unknown) => {
      thrown = error;
    });

    expect(thrown).toBeInstanceOf(APIException);
    expect(classifyNotificationRequestFailure(thrown)).toEqual({
      kind: NotificationRequestFailureKind.NotReached,
      code: "ECONNREFUSED",
    });
  });
});
