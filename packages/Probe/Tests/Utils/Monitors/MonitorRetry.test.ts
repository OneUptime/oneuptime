import MonitorRetry, {
  SLOW_RESPONSE_RETRY_AFTER_MS,
} from "../../../Utils/Monitors/MonitorRetry";
import { describe, expect, test } from "@jest/globals";

/*
 * Counts how many attempts a check makes when every attempt fails, by driving
 * canRetry the way the monitor utils do: attempt 1 runs, then each failure
 * asks whether another attempt is allowed.
 */
function attemptsOnPersistentFailure(
  retries: number | undefined | null,
  defaultRetries: number,
): number {
  let attemptNumber: number = 1;

  while (
    MonitorRetry.canRetry({
      attemptNumber: attemptNumber,
      retries: retries,
      defaultRetries: defaultRetries,
    })
  ) {
    attemptNumber++;
  }

  return attemptNumber;
}

describe("MonitorRetry", () => {
  test("a retry value counts retries after the first attempt", () => {
    expect(attemptsOnPersistentFailure(0, 4)).toBe(1);
    expect(attemptsOnPersistentFailure(1, 4)).toBe(2);
    expect(attemptsOnPersistentFailure(2, 4)).toBe(3);
    expect(attemptsOnPersistentFailure(3, 4)).toBe(4);
  });

  test("zero retries means exactly one attempt, not the default", () => {
    expect(
      MonitorRetry.canRetry({
        attemptNumber: 1,
        retries: 0,
        defaultRetries: 4,
      }),
    ).toBe(false);
  });

  test("falls back to the default only when no usable value was given", () => {
    expect(attemptsOnPersistentFailure(undefined, 4)).toBe(5);
    expect(attemptsOnPersistentFailure(null, 2)).toBe(3);
    expect(attemptsOnPersistentFailure(NaN, 2)).toBe(3);
    expect(attemptsOnPersistentFailure(-1, 2)).toBe(3);
    expect(attemptsOnPersistentFailure(Infinity, 2)).toBe(3);
  });

  test("an attempt counter that starts at zero still gets no retry from zero", () => {
    /*
     * Every monitor util starts the counter at 1, but several carry a dead
     * "if (!currentRetryCount) currentRetryCount = 0" reset in their catch
     * block. If one of those ever fed 0 in here, a plain attemptNumber <=
     * retries comparison would hand out a second attempt to a check the user
     * asked never to retry.
     */
    expect(
      MonitorRetry.canRetry({
        attemptNumber: 0,
        retries: 0,
        defaultRetries: 4,
      }),
    ).toBe(false);

    expect(
      MonitorRetry.canRetry({
        attemptNumber: 0,
        retries: 1,
        defaultRetries: 4,
      }),
    ).toBe(true);
  });

  test("a fractional retry value is rounded down", () => {
    expect(
      MonitorRetry.resolveRetries({ retries: 2.7, defaultRetries: 4 }),
    ).toBe(2);
    expect(attemptsOnPersistentFailure(2.7, 4)).toBe(3);
  });
});

/*
 * What a Website or API check tries again at all (#12305): an error status
 * its step's criteria do not take as healthy, and an answer slower than ten
 * seconds when a criteria reads the response time. A step without the
 * hints - from an older server - tries every one again, as before.
 */
describe("MonitorRetry.isRetriedStatusCode", () => {
  const everyStatus: Array<number> = Array.from(
    { length: 500 },
    (_value: unknown, index: number): number => {
      return 100 + index;
    },
  );

  test("without hints, every error status (400-599) is tried again, and nothing else", () => {
    for (const healthyErrorStatusCodes of [undefined, []]) {
      expect(
        everyStatus.filter((statusCode: number): boolean => {
          return MonitorRetry.isRetriedStatusCode({
            statusCode,
            healthyErrorStatusCodes,
          });
        }),
      ).toEqual(
        everyStatus.filter((statusCode: number): boolean => {
          return statusCode >= 400 && statusCode < 600;
        }),
      );
    }
  });

  test("an error status the criteria take as healthy is not tried again; the others still are", () => {
    const retried: Array<number> = everyStatus.filter(
      (statusCode: number): boolean => {
        return MonitorRetry.isRetriedStatusCode({
          statusCode,
          healthyErrorStatusCodes: [
            [401, 401],
            [403, 404],
            [500, 599],
          ],
        });
      },
    );

    expect(retried).not.toContain(401);
    expect(retried).not.toContain(403);
    expect(retried).not.toContain(404);
    expect(retried).not.toContain(503);
    expect(retried).toContain(400);
    expect(retried).toContain(402);
    expect(retried).toContain(405);
    expect(retried).toContain(429);
    expect(retried).toContain(499);
    // Of 400-499 all but its three healthy ones; of 500-599 none.
    expect(retried).toHaveLength(100 - 3);
  });

  test("criteria that take every error status as healthy try none again", () => {
    expect(
      everyStatus.some((statusCode: number): boolean => {
        return MonitorRetry.isRetriedStatusCode({
          statusCode,
          healthyErrorStatusCodes: [[400, 599]],
        });
      }),
    ).toBe(false);
  });

  test("no answer - no status - is never tried again for its status", () => {
    for (const statusCode of [undefined, null]) {
      expect(
        MonitorRetry.isRetriedStatusCode({
          statusCode,
          healthyErrorStatusCodes: undefined,
        }),
      ).toBe(false);
    }
  });
});

describe("MonitorRetry.isHealthyErrorStatusCode", () => {
  test("an error status in the hints is the answer the check is for", () => {
    expect(
      [401, 403, 404, 500].map((statusCode: number): boolean => {
        return MonitorRetry.isHealthyErrorStatusCode({
          statusCode,
          healthyErrorStatusCodes: [
            [401, 401],
            [404, 404],
          ],
        });
      }),
    ).toEqual([true, false, true, false]);
  });

  test("only an error status (400-599) is: a range a step should never carry holds no other", () => {
    for (const statusCode of [200, 302, 399, 600, 999]) {
      expect(
        MonitorRetry.isHealthyErrorStatusCode({
          statusCode,
          healthyErrorStatusCodes: [[100, 999]],
        }),
      ).toBe(false);
    }
  });

  test("without hints, or without a status, none is", () => {
    expect(
      MonitorRetry.isHealthyErrorStatusCode({
        statusCode: 401,
        healthyErrorStatusCodes: undefined,
      }),
    ).toBe(false);
    expect(
      MonitorRetry.isHealthyErrorStatusCode({
        statusCode: 401,
        healthyErrorStatusCodes: [],
      }),
    ).toBe(false);
    expect(
      MonitorRetry.isHealthyErrorStatusCode({
        statusCode: undefined,
        healthyErrorStatusCodes: [[400, 599]],
      }),
    ).toBe(false);
  });
});

describe("MonitorRetry.isRetriedSlowResponse", () => {
  test.each([
    { responseTimeInMs: 10001, retrySlowResponses: undefined, retried: true },
    { responseTimeInMs: 10001, retrySlowResponses: true, retried: true },
    { responseTimeInMs: 10001, retrySlowResponses: false, retried: false },
    { responseTimeInMs: 60000, retrySlowResponses: false, retried: false },
    { responseTimeInMs: 10000, retrySlowResponses: undefined, retried: false },
    { responseTimeInMs: 10000, retrySlowResponses: true, retried: false },
    { responseTimeInMs: 120, retrySlowResponses: true, retried: false },
  ])(
    "an answer of $responseTimeInMs ms, retrySlowResponses $retrySlowResponses: tried again $retried",
    (one: {
      responseTimeInMs: number;
      retrySlowResponses: boolean | undefined;
      retried: boolean;
    }) => {
      expect(
        MonitorRetry.isRetriedSlowResponse({
          responseTimeInMs: one.responseTimeInMs,
          retrySlowResponses: one.retrySlowResponses,
        }),
      ).toBe(one.retried);
    },
  );

  test("the line is ten seconds", () => {
    expect(SLOW_RESPONSE_RETRY_AFTER_MS).toBe(10000);
  });
});
