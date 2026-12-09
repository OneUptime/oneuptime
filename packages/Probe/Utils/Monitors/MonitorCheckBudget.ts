import MonitorCheckScheduleUtil from "Common/Utils/Monitor/MonitorCheckScheduleUtil";
import { AsyncLocalStorage } from "async_hooks";

/*
 * A CHECK OF A MONITOR ENDS WITHIN ITS INTERVAL (OneUptime issue #12298).
 *
 * Every step of a monitor defaults to a 60-second timeout per attempt and 3
 * retries, each after a 1-second pause, so a check of a target that does not
 * answer took about 4 x 60 + 3 = 243 seconds, then a 20-second traceroute.
 * The server hands a 1-minute monitor out again every minute whether or not
 * its last check has ended, so 4 or 5 checks of one dead target ran at once,
 * each holding a slot - and a dozen dead monitors held every slot of a
 * probe, and checked every other monitor on it late.
 *
 * A check now has a time budget: 90% of its monitor's interval, at most the
 * probe's deadline for a check (PROBE_MONITOR_CHECK_TIMEOUT_IN_MS). Within
 * it:
 *
 * - An attempt gets its step's full timeout, or what is left of the budget
 *   when that is less. A 1-minute monitor's first attempt is not cut to a
 *   share of its minute: a healthy target that answers in 40 seconds is
 *   still online.
 * - A failed attempt is retried only when there is time left, after the
 *   pause, for an attempt as long as the one that failed. A connection
 *   refused, or an error answered at once, is retried as before; an attempt
 *   that timed out after using the budget is not, and one slow failure is
 *   not followed by another that would be cut short and reported as a
 *   timeout it was not.
 * - A check of more than one step gives each step at least its share of the
 *   budget, so a dead first step never leaves the next one no time at all.
 * - Ping, IP, Port and NTP steps keep a part of their time, up to the 20
 *   seconds it takes, for the traceroute that says where the path broke.
 *
 * The budget lives in the check's async context, so every attempt and
 * retry of the check reads it without being handed it; outside a check of
 * a monitor - a Test Monitor run from the dashboard, the probe's own online
 * checks, background polls - there is none, and nothing changes.
 */

// The share of its monitor's interval a check may take.
export const MONITOR_CHECK_BUDGET_SHARE_OF_INTERVAL: number = 0.9;

// The pause every monitor type takes before a retry.
export const MONITOR_RETRY_PAUSE_IN_MS: number = 1000;

/*
 * The least an attempt is given, whatever is left of the budget: one with
 * less would be a timeout before it began. Never more than its own timeout.
 */
export const MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS: number = 1000;

// What a traceroute after a failed network check takes at most.
export const MONITOR_PATH_TRACE_TIMEOUT_IN_MS: number = 20000;

/*
 * A traceroute is not started with less time than this left: it would not
 * reach the first hops.
 */
export const MIN_MONITOR_PATH_TRACE_TIMEOUT_IN_MS: number = 2000;

// The most of a step's time kept for its traceroute: a quarter of the budget.
export const MONITOR_PATH_TRACE_SHARE_OF_BUDGET: number = 0.25;

interface MonitorCheckBudgetState {
  budgetInMs: number;
  // When the check must have ended.
  deadlineAtMs: number;
  // When the step now running must have ended.
  stepDeadlineAtMs: number;
  // When its attempts must have ended: before the time kept for a traceroute.
  attemptsDeadlineAtMs: number;
  // When the attempt now running started.
  attemptStartedAtMs: number;
}

const checkBudget: AsyncLocalStorage<MonitorCheckBudgetState> =
  new AsyncLocalStorage<MonitorCheckBudgetState>();

export default class MonitorCheckBudget {
  /*
   * The budget of a check of a monitor run on `monitoringInterval`: 90% of
   * the time between two of its runs, at most `maxInMs`. Null when the
   * interval cannot be read - a monitor from a server that does not hand it
   * out - and the check runs as it always did.
   */
  public static getBudgetInMs(data: {
    monitoringInterval: string | null | undefined;
    maxInMs: number;
    nowMs?: number | undefined;
  }): number | null {
    if (!data.monitoringInterval) {
      return null;
    }

    const cadenceSeconds: number | null =
      MonitorCheckScheduleUtil.getCadenceSeconds({
        monitoringInterval: data.monitoringInterval,
        from: new Date(data.nowMs ?? Date.now()),
      });

    if (!cadenceSeconds || !Number.isFinite(cadenceSeconds)) {
      return null;
    }

    return Math.max(
      MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
      Math.min(
        data.maxInMs,
        Math.floor(
          cadenceSeconds * 1000 * MONITOR_CHECK_BUDGET_SHARE_OF_INTERVAL,
        ),
      ),
    );
  }

  // Runs a check within a budget of `budgetInMs`; with none, as it is.
  public static run<T>(
    budgetInMs: number | null,
    check: () => Promise<T>,
  ): Promise<T> {
    if (budgetInMs === null || !Number.isFinite(budgetInMs)) {
      return check();
    }

    const nowMs: number = Date.now();
    const deadlineAtMs: number = nowMs + Math.max(0, budgetInMs);

    return checkBudget.run(
      {
        budgetInMs: Math.max(0, budgetInMs),
        deadlineAtMs: deadlineAtMs,
        stepDeadlineAtMs: deadlineAtMs,
        attemptsDeadlineAtMs: deadlineAtMs,
        attemptStartedAtMs: nowMs,
      },
      check,
    );
  }

  // Whether the code running is part of a check with a budget.
  public static isInCheck(): boolean {
    return checkBudget.getStore() !== undefined;
  }

  /*
   * A step of the check begins. It may take what is left of the check's
   * budget, and at least its share of it - the budget over the steps - so
   * a step that used more than its share never leaves the next one none.
   * A step whose failure is followed by a traceroute keeps a part of its
   * time for it.
   */
  public static startStep(data: {
    stepCount: number;
    keepTimeForPathTrace: boolean;
    nowMs?: number | undefined;
  }): void {
    const state: MonitorCheckBudgetState | undefined = checkBudget.getStore();

    if (!state) {
      return;
    }

    const nowMs: number = data.nowMs ?? Date.now();
    const share: number = state.budgetInMs / Math.max(1, data.stepCount);
    const stepDeadlineAtMs: number =
      data.stepCount > 1
        ? Math.max(state.deadlineAtMs, nowMs + share)
        : state.deadlineAtMs;
    const keptForPathTraceMs: number = data.keepTimeForPathTrace
      ? Math.min(
          MONITOR_PATH_TRACE_TIMEOUT_IN_MS,
          Math.floor(share * MONITOR_PATH_TRACE_SHARE_OF_BUDGET),
        )
      : 0;

    state.stepDeadlineAtMs = stepDeadlineAtMs;
    state.attemptsDeadlineAtMs = stepDeadlineAtMs - keptForPathTraceMs;
    state.attemptStartedAtMs = nowMs;
  }

  /*
   * The timeout of an attempt starting now: its own, or what is left of the
   * time for the step's attempts when that is less - never under
   * MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS, nor over its own. `reserveMs` is
   * time the attempt takes on top of its timeout: a ping's spacing between
   * its packets. Outside a check, the attempt's own timeout.
   */
  public static capAttemptTimeoutInMs(
    timeoutInMs: number,
    options?: { reserveMs?: number | undefined; nowMs?: number | undefined },
  ): number {
    const state: MonitorCheckBudgetState | undefined = checkBudget.getStore();

    if (!state) {
      return timeoutInMs;
    }

    const nowMs: number = options?.nowMs ?? Date.now();
    state.attemptStartedAtMs = nowMs;

    const leftInMs: number = Math.floor(
      state.attemptsDeadlineAtMs - nowMs - Math.max(0, options?.reserveMs || 0),
    );

    return Math.min(
      timeoutInMs,
      Math.max(MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS, leftInMs),
    );
  }

  /*
   * A wait within an attempt that has started - an SSL check's second TLS
   * handshake, or its revocation lookup: `timeoutInMs`, or what is left of
   * the step's time for its attempts when that is less, at least
   * MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS. Unlike capAttemptTimeoutInMs it
   * starts no attempt: a retry still weighs the whole attempt. Outside a
   * check, `timeoutInMs` as it is.
   */
  public static capToTimeLeftInMs(
    timeoutInMs: number,
    nowMs: number = Date.now(),
  ): number {
    return Math.min(
      timeoutInMs,
      Math.max(
        MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
        MonitorCheckBudget.timeLeftInMs(nowMs),
      ),
    );
  }

  /*
   * What is left of the step's time for its attempts, as it is: 0 once it
   * is up, never raised to MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS as
   * capToTimeLeftInMs raises it for a wait the attempt needs. A wait that
   * may be skipped decides on this - an SSL check's post-quantum probe,
   * which is not started with less than it needs (#13482) - and is bounded
   * by it. Outside a check there is no limit: Infinity, to bound a timeout
   * with, never to wait on. Like capToTimeLeftInMs it starts no attempt.
   */
  public static timeLeftInMs(nowMs: number = Date.now()): number {
    const state: MonitorCheckBudgetState | undefined = checkBudget.getStore();

    if (!state) {
      return Number.POSITIVE_INFINITY;
    }

    return Math.max(0, Math.floor(state.attemptsDeadlineAtMs - nowMs));
  }

  /*
   * Whether a failed attempt may be retried: after the pause, there is time
   * left for the step's attempts for one as long as the attempt that just
   * failed, and at least MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS. Always, outside
   * a check.
   *
   * When it may, the retry is counted from the end of the pause, so the
   * next answer weighs that retry alone, not every attempt since the step
   * began: a DNS, Domain, NTP, SQL, database, SNMP or external status page
   * check takes this rule without capping its attempts, and nothing else
   * marks where they start. Every caller retries on a yes (MonitorRetry).
   */
  public static hasTimeForRetry(nowMs: number = Date.now()): boolean {
    const state: MonitorCheckBudgetState | undefined = checkBudget.getStore();

    if (!state) {
      return true;
    }

    const lastAttemptInMs: number = Math.max(
      0,
      nowMs - state.attemptStartedAtMs,
    );
    const leftAfterPauseInMs: number =
      state.attemptsDeadlineAtMs - nowMs - MONITOR_RETRY_PAUSE_IN_MS;
    const hasTime: boolean =
      leftAfterPauseInMs >=
      Math.max(MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS, lastAttemptInMs);

    if (hasTime) {
      state.attemptStartedAtMs = nowMs + MONITOR_RETRY_PAUSE_IN_MS;
    }

    return hasTime;
  }

  /*
   * The timeout of a traceroute after a failed network check: its usual 20
   * seconds, or what is left of the step's time when that is less. Null
   * when there is too little left to start one. Outside a check, the usual.
   */
  public static getPathTraceTimeoutInMs(
    nowMs: number = Date.now(),
  ): number | null {
    const state: MonitorCheckBudgetState | undefined = checkBudget.getStore();

    if (!state) {
      return MONITOR_PATH_TRACE_TIMEOUT_IN_MS;
    }

    const leftInMs: number = Math.floor(state.stepDeadlineAtMs - nowMs);

    if (leftInMs < MIN_MONITOR_PATH_TRACE_TIMEOUT_IN_MS) {
      return null;
    }

    return Math.min(MONITOR_PATH_TRACE_TIMEOUT_IN_MS, leftInMs);
  }

  // What is left of the check's budget, or null outside a check.
  public static getRemainingInMs(nowMs: number = Date.now()): number | null {
    const state: MonitorCheckBudgetState | undefined = checkBudget.getStore();

    if (!state) {
      return null;
    }

    return Math.max(0, state.deadlineAtMs - nowMs);
  }
}
