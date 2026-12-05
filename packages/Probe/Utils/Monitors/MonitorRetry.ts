import MonitorCheckBudget from "./MonitorCheckBudget";
import StatusCodeRanges, {
  StatusCodeRange,
} from "Common/Types/Monitor/StatusCodeRanges";

// A Website or API answer slower than this is tried again, to confirm it.
export const SLOW_RESPONSE_RETRY_AFTER_MS: number = 10000;

/*
 * One rule for "should this failed attempt be retried?", shared by every
 * probe monitor type.
 *
 * A retry value counts retries AFTER the first attempt, not total attempts:
 * 0 runs the check once, 2 runs it up to three times. That is what "Retries on
 * Failure" on the monitor step, the per-type "Retries" fields,
 * PROBE_MONITOR_RETRY_LIMIT and the Terraform retry_count all promise.
 *
 * The monitor utils used to compare their 1-based attempt number against the
 * value with `<`, which quietly made it a total-attempt count (0 and 1 both ran
 * once, 3 ran three times), and several read it with `||`, which turned an
 * explicit 0 into three or five attempts.
 *
 * Within a check of a monitor, a retry also has to fit in the check's time
 * budget (MonitorCheckBudget, #12298): there must be time left, after the
 * pause, for an attempt as long as the one that failed. Outside one - a Test
 * Monitor, the probe's own checks - only the count decides.
 *
 * A yes starts the retry's clock - the next answer weighs that retry alone -
 * so a caller asks last, once nothing else in its condition can still say
 * no, and retries when told yes.
 *
 * What a Website or API check tries again at all - an error status, an
 * answer slower than ten seconds - its step's criteria decide, through the
 * hints the server works out from them (MonitorStepRetryHints, #12305):
 * isRetriedStatusCode and isRetriedSlowResponse. A step without them - from
 * an older server - tries every one again, as before.
 */
export default class MonitorRetry {
  /*
   * Whether an answer with this status is tried again: an error status
   * (400-599), unless the step's criteria take it as healthy - the 401 of a
   * page behind a login, the 404 of an address that must stay gone. That
   * answer is what the check is for, and asking again only asks the
   * service again.
   */
  public static isRetriedStatusCode(data: {
    statusCode: number | undefined | null;
    healthyErrorStatusCodes?: ReadonlyArray<StatusCodeRange> | undefined;
  }): boolean {
    return (
      MonitorRetry.isErrorStatusCode(data.statusCode) &&
      !MonitorRetry.isHealthyErrorStatusCode(data)
    );
  }

  /*
   * Whether an answer with this status is an error status (400-599) the
   * step's criteria take as healthy: the answer its check is for.
   */
  public static isHealthyErrorStatusCode(data: {
    statusCode: number | undefined | null;
    healthyErrorStatusCodes?: ReadonlyArray<StatusCodeRange> | undefined;
  }): boolean {
    return (
      MonitorRetry.isErrorStatusCode(data.statusCode) &&
      StatusCodeRanges.includes(data.healthyErrorStatusCodes, data.statusCode)
    );
  }

  /*
   * Whether an answer this slow is tried again: slower than ten seconds,
   * unless the step says no criteria reads the response time - then a
   * second answer could only differ in what nothing reads, or be worse.
   */
  public static isRetriedSlowResponse(data: {
    responseTimeInMs: number;
    retrySlowResponses?: boolean | undefined;
  }): boolean {
    return (
      data.responseTimeInMs > SLOW_RESPONSE_RETRY_AFTER_MS &&
      data.retrySlowResponses !== false
    );
  }

  public static canRetry(data: {
    /*
     * 1-based number of the attempt that just failed. Callers that track it
     * from zero are read as the first attempt, so "0 retries" can never be
     * talked into a second one.
     */
    attemptNumber: number;
    // Retries the caller asked for. undefined means "use defaultRetries".
    retries: number | undefined | null;
    /*
     * Retries when the caller passed none. Callers without a configured value
     * (the probe's own online checks, background polling) pick this so their
     * attempt count is unchanged by the switch to retry semantics.
     */
    defaultRetries: number;
  }): boolean {
    const attemptNumber: number = Number.isFinite(data.attemptNumber)
      ? Math.max(1, Math.floor(data.attemptNumber))
      : 1;

    return (
      attemptNumber <= MonitorRetry.resolveRetries(data) &&
      MonitorCheckBudget.hasTimeForRetry()
    );
  }

  private static isErrorStatusCode(
    statusCode: number | undefined | null,
  ): statusCode is number {
    return (
      typeof statusCode === "number" && statusCode >= 400 && statusCode < 600
    );
  }

  public static resolveRetries(data: {
    retries: number | undefined | null;
    defaultRetries: number;
  }): number {
    const retries: number | undefined | null = data.retries;

    /*
     * ?? semantics, not ||: zero retries is a real answer and must not fall
     * back to the default. Anything that is not a usable count does.
     */
    if (
      retries === undefined ||
      retries === null ||
      !Number.isFinite(retries) ||
      retries < 0
    ) {
      return data.defaultRetries;
    }

    return Math.floor(retries);
  }
}
