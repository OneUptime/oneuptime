import type { LiveUsageAuthorization } from "./LiveUsageAuthorization";

/*
 * One live check of a project's payment setup, made by the daily metered
 * usage report for all of the project's plans
 * (PayAsYouGoBillingService.authorizeMeteredReport).
 *
 * Each of the seven plans used to check on its own: a card-less Free project
 * cost 7 live checks of up to 4 payment-method reads each, 28 Stripe reads to
 * learn it has no card, and a paying one six reads of its write-once billing
 * cutoff, plus one more for every day it staged (#12351). The report now
 * decides once, hands this to each plan, and decides again only once it is
 * older than the live check's reuse window.
 *
 * A file of its own, as LiveUsageAuthorization has, so that the billing
 * provider's contract can name it without reading a service (BillingProvider
 * says why that matters).
 */
export interface MeteredReportAuthorization {
  // The project it was decided for: it answers for no other.
  readonly projectId: string;
  // When it was decided, in ms since the epoch.
  readonly decidedAt: number;
  // The live check's token. Null: the project may not incur usage charges.
  readonly liveAuthorization: LiveUsageAuthorization | null;
  /*
   * The project's telemetry billing cutoff
   * (PayAsYouGoBillingService.getTelemetryBillingStartDate), read with the
   * authorization. Undefined for a project billed under an agreement that
   * takes none, and for a project that may not incur usage charges.
   */
  readonly telemetryBillingStartsAt: Date | undefined;
  /*
   * Why the cutoff could not be read, when it could not: the payment
   * provider refused or failed the read (a subscription it no longer has,
   * say). The project's usage is still staged, so the usage pages show what
   * it sent, and none of it is charged until a later report reads the
   * cutoff - which waives every day before it first. Undefined when the
   * cutoff was read, or was not needed.
   */
  readonly telemetryBillingStartError?: unknown;
}
