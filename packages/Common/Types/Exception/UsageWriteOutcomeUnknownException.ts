import ServiceUnavailableException from "./ServiceUnavailableException";

/*
 * A usage write to the payment provider whose outcome is not known: the
 * provider may have counted it, or not. The request left, and then the
 * connection failed before an answer came back, the provider answered with
 * a 5xx, or another request with the same idempotency key was still being
 * worked on (409).
 *
 * The usage it was written for must then be neither charged again nor
 * given back to be charged by the next report - either could charge it
 * twice. TelemetryMeteredPlan keeps such a report's rows claimed under its
 * id, which is also the usage record's idempotency key, so the record can
 * be found at the provider. Any other failure of a usage write is a
 * refusal: nothing was counted, and the rows go back to be reported again.
 *
 * Told apart by isOutcomeUnknown, by a mark the error carries as well as by
 * its class: the exception can be made by a copy of this module other than
 * the one the caller imported, as a Stripe error can (see
 * StripeBillingProvider.isResourceMissingError).
 */
export default class UsageWriteOutcomeUnknownException extends ServiceUnavailableException {
  public readonly isUsageWriteOutcomeUnknown: boolean = true;

  public constructor(message: string) {
    super(message);
  }

  public static isOutcomeUnknown(error: unknown): boolean {
    if (error instanceof UsageWriteOutcomeUnknownException) {
      return true;
    }

    return (
      typeof error === "object" &&
      error !== null &&
      (error as { isUsageWriteOutcomeUnknown?: unknown })
        .isUsageWriteOutcomeUnknown === true
    );
  }
}
