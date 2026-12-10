import MonitorCheckBudget, {
  MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
  MIN_MONITOR_PATH_TRACE_TIMEOUT_IN_MS,
  MONITOR_PATH_TRACE_TIMEOUT_IN_MS,
  MONITOR_RETRY_PAUSE_IN_MS,
} from "../../../Utils/Monitors/MonitorCheckBudget";
import MonitorRetry from "../../../Utils/Monitors/MonitorRetry";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A CHECK OF A MONITOR ENDS WITHIN ITS INTERVAL (OneUptime issue #12298).
 *
 * A check's time budget is 90% of its monitor's interval, at most the
 * probe's deadline for a check. Its attempts take their step's timeout, or
 * what is left of the budget when that is less; a failed one is retried
 * only when an attempt as long still fits after the pause.
 */

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const FIFTEEN_MINUTES: number = 15 * MINUTE;
const START: number = Date.UTC(2026, 11, 3, 10, 0, 0);

let nowMs: number = START;

beforeEach(() => {
  nowMs = START;
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return nowMs;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

// Runs `check` within a budget, on the test's clock.
function inCheck<T>(budgetInMs: number | null, check: () => T): Promise<T> {
  return MonitorCheckBudget.run(budgetInMs, async (): Promise<T> => {
    return check();
  });
}

describe("a check's budget: 90% of its monitor's interval, at most the probe's deadline", () => {
  test.each([
    ["* * * * *", 54 * SECOND],
    ["*/2 * * * *", 108 * SECOND],
    ["*/5 * * * *", 270 * SECOND],
    ["*/10 * * * *", 540 * SECOND],
    // 27 minutes: past the probe's deadline for a check.
    ["*/30 * * * *", FIFTEEN_MINUTES],
    ["0 * * * *", FIFTEEN_MINUTES],
  ])("%s: %i ms", (monitoringInterval: string, budgetInMs: number) => {
    expect(
      MonitorCheckBudget.getBudgetInMs({
        monitoringInterval,
        maxInMs: FIFTEEN_MINUTES,
        nowMs: START,
      }),
    ).toBe(budgetInMs);
  });

  test("an interval that cannot be read gives no budget: the check runs as it always did", () => {
    for (const monitoringInterval of [undefined, null, "", "not a cron"]) {
      expect(
        MonitorCheckBudget.getBudgetInMs({
          monitoringInterval,
          maxInMs: FIFTEEN_MINUTES,
          nowMs: START,
        }),
      ).toBeNull();
    }
  });

  test("a deadline shorter than the interval bounds it", () => {
    expect(
      MonitorCheckBudget.getBudgetInMs({
        monitoringInterval: "*/5 * * * *",
        maxInMs: 30 * SECOND,
        nowMs: START,
      }),
    ).toBe(30 * SECOND);
  });
});

describe("outside a check - a Test Monitor, the probe's own checks - nothing changes", () => {
  test("an attempt keeps its timeout, a retry is always in time, a traceroute gets its 20 seconds", async () => {
    expect(MonitorCheckBudget.isInCheck()).toBe(false);
    expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
      60 * SECOND,
    );
    nowMs += 10 * MINUTE;
    expect(MonitorCheckBudget.hasTimeForRetry()).toBe(true);
    expect(MonitorCheckBudget.getPathTraceTimeoutInMs()).toBe(
      MONITOR_PATH_TRACE_TIMEOUT_IN_MS,
    );
    expect(MonitorCheckBudget.getRemainingInMs()).toBeNull();

    // Starting a step outside a check does nothing either.
    MonitorCheckBudget.startStep({ stepCount: 3, keepTimeForPathTrace: true });
    expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
      60 * SECOND,
    );
  });

  test("a check with no budget runs as it is", async () => {
    await inCheck(null, () => {
      expect(MonitorCheckBudget.isInCheck()).toBe(false);
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        60 * SECOND,
      );
    });
  });

  test("the retry rule outside a check is the count alone", () => {
    nowMs += 10 * MINUTE;
    expect(
      MonitorRetry.canRetry({
        attemptNumber: 3,
        retries: 3,
        defaultRetries: 3,
      }),
    ).toBe(true);
    expect(
      MonitorRetry.canRetry({
        attemptNumber: 4,
        retries: 3,
        defaultRetries: 3,
      }),
    ).toBe(false);
  });
});

describe("an attempt's timeout within a check", () => {
  test("the first attempt keeps its step's full timeout when the budget allows it", async () => {
    await inCheck(270 * SECOND, () => {
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        60 * SECOND,
      );
    });
  });

  test("a 1-minute monitor's attempt gets what is left of its 54 seconds, not a share of them", async () => {
    await inCheck(54 * SECOND, () => {
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        54 * SECOND,
      );

      nowMs += 20 * SECOND;
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        34 * SECOND,
      );
      expect(MonitorCheckBudget.getRemainingInMs()).toBe(34 * SECOND);
    });
  });

  test("never less than a second, nor more than its own timeout", async () => {
    await inCheck(54 * SECOND, () => {
      nowMs += 54 * SECOND + 500;
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
      );
      // A step's own half-second timeout is not raised to the floor.
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(500)).toBe(500);
    });
  });

  test("time the attempt takes on top of its timeout - a ping's packet spacing - is kept for it", async () => {
    await inCheck(54 * SECOND, () => {
      expect(
        MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND, {
          reserveMs: 4 * SECOND,
        }),
      ).toBe(50 * SECOND);
    });
  });
});

/*
 * A wait that may be skipped - an SSL check's post-quantum probe, after the
 * attempt whose result its check keeps - decides on the time left as it is
 * (#13482). capToTimeLeftInMs raises it to a second, for a wait the attempt
 * needs, so a skip below a second decided on that never happened.
 */
describe("the time left for a step's attempts, as it is: under a second too", () => {
  test("outside a check, no limit: a wait bounded by it keeps its own timeout", () => {
    expect(MonitorCheckBudget.timeLeftInMs()).toBe(Number.POSITIVE_INFINITY);

    nowMs += 10 * MINUTE;
    expect(MonitorCheckBudget.timeLeftInMs()).toBe(Number.POSITIVE_INFINITY);
    expect(Math.min(2 * SECOND, MonitorCheckBudget.timeLeftInMs())).toBe(
      2 * SECOND,
    );
  });

  test("a check with no budget has no limit either", async () => {
    await inCheck(null, () => {
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(Number.POSITIVE_INFINITY);
    });
  });

  test("within a check, what is left, where capToTimeLeftInMs gives at least a second", async () => {
    await inCheck(54 * SECOND, () => {
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(54 * SECOND);

      nowMs += 20 * SECOND;
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(34 * SECOND);
      expect(MonitorCheckBudget.capToTimeLeftInMs(60 * SECOND)).toBe(
        34 * SECOND,
      );

      nowMs += 34 * SECOND - 150;
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(150);
      expect(MonitorCheckBudget.capToTimeLeftInMs(60 * SECOND)).toBe(
        MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
      );
    });
  });

  test("past the deadline, none, however far past", async () => {
    await inCheck(54 * SECOND, () => {
      nowMs += 54 * SECOND;
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(0);

      nowMs += 5 * SECOND;
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(0);
      expect(MonitorCheckBudget.capToTimeLeftInMs(60 * SECOND)).toBe(
        MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
      );
    });
  });

  test("it is the step's time for its attempts: before the time kept for a traceroute, and a step's share past the check's deadline", async () => {
    await inCheck(54 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 1,
        keepTimeForPathTrace: true,
      });
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(54 * SECOND - 13_500);
    });

    nowMs = START;

    await inCheck(54 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 2,
        keepTimeForPathTrace: false,
      });
      nowMs += 54 * SECOND;

      // The second step still has its share, though the check's time is up.
      MonitorCheckBudget.startStep({
        stepCount: 2,
        keepTimeForPathTrace: false,
      });
      expect(MonitorCheckBudget.timeLeftInMs()).toBe(27 * SECOND);
    });
  });
});

describe("a retry within a check", () => {
  test("after a failure at once - a connection refused - every retry still fits", async () => {
    await inCheck(54 * SECOND, () => {
      for (let attempt: number = 1; attempt <= 3; attempt++) {
        MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND);
        nowMs += 50;
        expect(
          MonitorRetry.canRetry({
            attemptNumber: attempt,
            retries: 3,
            defaultRetries: 3,
          }),
        ).toBe(true);
        nowMs += MONITOR_RETRY_PAUSE_IN_MS;
      }
    });
  });

  test("after an attempt that used the budget, none: the check ends within its interval", async () => {
    await inCheck(54 * SECOND, () => {
      const timeoutInMs: number = MonitorCheckBudget.capAttemptTimeoutInMs(
        60 * SECOND,
      );
      nowMs += timeoutInMs;

      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(false);
      expect(
        MonitorRetry.canRetry({
          attemptNumber: 1,
          retries: 3,
          defaultRetries: 3,
        }),
      ).toBe(false);
    });
  });

  test("after a slow failure, another only when one as slow still fits after the pause", async () => {
    await inCheck(54 * SECOND, () => {
      // A 503 after 20 s: 33 s left after the pause, room for another.
      MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND);
      nowMs += 20 * SECOND;
      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(true);
      nowMs += MONITOR_RETRY_PAUSE_IN_MS;

      // The retry, 20 s again: 12 s left after the pause, not enough.
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        33 * SECOND,
      );
      nowMs += 20 * SECOND;
      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(false);
    });
  });

  test("a 10-second step on a 1-minute monitor keeps the retries that fit, and stops before the minute", async () => {
    await inCheck(54 * SECOND, () => {
      let attempts: number = 0;

      for (;;) {
        const timeoutInMs: number = MonitorCheckBudget.capAttemptTimeoutInMs(
          10 * SECOND,
        );
        attempts++;
        nowMs += timeoutInMs;

        if (
          !MonitorRetry.canRetry({
            attemptNumber: attempts,
            retries: 3,
            defaultRetries: 3,
          })
        ) {
          break;
        }

        nowMs += MONITOR_RETRY_PAUSE_IN_MS;
      }

      // 10 + 1 + 10 + 1 + 10 + 1 + 10 = 43 s: all four, as before.
      expect(attempts).toBe(4);
      expect(nowMs - START).toBe(43 * SECOND);
    });
  });

  test("a 20-second step on a 1-minute monitor: two attempts, not the four that took 83 seconds", async () => {
    await inCheck(54 * SECOND, () => {
      let attempts: number = 0;

      for (;;) {
        nowMs += MonitorCheckBudget.capAttemptTimeoutInMs(20 * SECOND);
        attempts++;

        if (
          !MonitorRetry.canRetry({
            attemptNumber: attempts,
            retries: 3,
            defaultRetries: 3,
          })
        ) {
          break;
        }

        nowMs += MONITOR_RETRY_PAUSE_IN_MS;
      }

      expect(attempts).toBe(2);
      expect(nowMs - START).toBeLessThanOrEqual(54 * SECOND);
    });
  });

  /*
   * DNS, Domain, NTP, SQL, database, SNMP and external status page checks
   * take the retry rule without capping their attempts, so nothing but the
   * rule marks where each of their attempts starts.
   */
  test("a check that does not cap its attempts: each retry is weighed by its own attempt, not all since the step began", async () => {
    await inCheck(54 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 1,
        keepTimeForPathTrace: false,
      });

      let attempts: number = 0;

      for (;;) {
        // A query that fails after 10 s, its own timeout.
        nowMs += 10 * SECOND;
        attempts++;

        if (
          !MonitorRetry.canRetry({
            attemptNumber: attempts,
            retries: 3,
            defaultRetries: 3,
          })
        ) {
          break;
        }

        nowMs += MONITOR_RETRY_PAUSE_IN_MS;
      }

      /*
       * At 32 s, 32 s of attempts would not fit in the 21 s left, but one
       * more of 10 s does: all four, ending at 43 s.
       */
      expect(attempts).toBe(4);
      expect(nowMs - START).toBe(43 * SECOND);
    });
  });

  test("a no starts no retry's clock: asked again, the answer is the same", async () => {
    await inCheck(54 * SECOND, () => {
      // A 20 s failure, then a 20 s retry: 12 s left after the pause.
      nowMs += 20 * SECOND;
      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(true);
      nowMs += MONITOR_RETRY_PAUSE_IN_MS + 20 * SECOND;

      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(false);
      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(false);
      nowMs += 100;
      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(false);
    });
  });
});

describe("the steps of a check", () => {
  test("one step may use the whole budget", async () => {
    await inCheck(54 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 1,
        keepTimeForPathTrace: false,
      });
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        54 * SECOND,
      );
    });
  });

  test("a step after one that used the budget still gets its share", async () => {
    await inCheck(54 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 2,
        keepTimeForPathTrace: false,
      });
      nowMs += MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND);
      expect(nowMs - START).toBe(54 * SECOND);

      MonitorCheckBudget.startStep({
        stepCount: 2,
        keepTimeForPathTrace: false,
      });
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        27 * SECOND,
      );
    });
  });

  test("time a step does not use flows to the next", async () => {
    await inCheck(54 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 2,
        keepTimeForPathTrace: false,
      });
      MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND);
      nowMs += 2 * SECOND;

      MonitorCheckBudget.startStep({
        stepCount: 2,
        keepTimeForPathTrace: false,
      });
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        52 * SECOND,
      );
    });
  });

  test("a network step keeps time for its traceroute: a quarter of its share, up to 20 seconds", async () => {
    await inCheck(54 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 1,
        keepTimeForPathTrace: true,
      });

      const timeoutInMs: number = MonitorCheckBudget.capAttemptTimeoutInMs(
        60 * SECOND,
      );
      expect(timeoutInMs).toBe(54 * SECOND - 13_500);

      nowMs += timeoutInMs;
      // No retry fits; the traceroute gets the time kept for it.
      expect(MonitorCheckBudget.hasTimeForRetry()).toBe(false);
      expect(MonitorCheckBudget.getPathTraceTimeoutInMs()).toBe(13_500);
    });

    nowMs = START;

    await inCheck(270 * SECOND, () => {
      MonitorCheckBudget.startStep({
        stepCount: 1,
        keepTimeForPathTrace: true,
      });
      expect(MonitorCheckBudget.capAttemptTimeoutInMs(60 * SECOND)).toBe(
        60 * SECOND,
      );
      expect(MonitorCheckBudget.getPathTraceTimeoutInMs()).toBe(
        MONITOR_PATH_TRACE_TIMEOUT_IN_MS,
      );
    });
  });

  test("a traceroute gets what is left of the step's time, and none when too little is left", async () => {
    await inCheck(54 * SECOND, () => {
      nowMs += 45 * SECOND;
      expect(MonitorCheckBudget.getPathTraceTimeoutInMs()).toBe(9 * SECOND);

      nowMs += 9 * SECOND - MIN_MONITOR_PATH_TRACE_TIMEOUT_IN_MS + 1;
      expect(MonitorCheckBudget.getPathTraceTimeoutInMs()).toBeNull();
    });
  });
});

describe("a check's budget is its own", () => {
  test("two checks at once each read their own budget", async () => {
    let releaseFirst: () => void = (): void => {};
    const firstWaits: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        releaseFirst = resolve;
      },
    );

    const first: Promise<number> = MonitorCheckBudget.run(
      54 * SECOND,
      async (): Promise<number> => {
        await firstWaits;
        return MonitorCheckBudget.capAttemptTimeoutInMs(10 * MINUTE);
      },
    );

    const second: number = await MonitorCheckBudget.run(
      270 * SECOND,
      async (): Promise<number> => {
        return MonitorCheckBudget.capAttemptTimeoutInMs(10 * MINUTE);
      },
    );

    releaseFirst();

    expect(second).toBe(270 * SECOND);
    expect(await first).toBe(54 * SECOND);
    expect(MonitorCheckBudget.isInCheck()).toBe(false);
  });
});
