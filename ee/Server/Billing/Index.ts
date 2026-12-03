import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import type BillingProvider from "Common/Server/Types/Billing/BillingProvider";
import EnterpriseArea from "../Types/EnterpriseArea";
import StripeBillingProvider from "./StripeBillingProvider";

/*
 * OneUptime Cloud's card billing: the Stripe client core's BillingService
 * hands every payment-provider call to (EnterpriseEdition.getBillingProvider),
 * and the jobs that keep projects' subscriptions and metered usage in step
 * with Stripe.
 *
 * It runs only on the hosted oneuptime.com, where billing is enabled. With
 * billing off there is no provider, no Stripe client is ever built, no job is
 * registered, and BillingService answers as a server without billing does.
 *
 * IsBillingEnabled is read when the provider or the jobs are asked for, never
 * at import, so the decision follows the process's configuration (and a
 * test's pin).
 *
 *   getBillingProvider()   the Stripe client (StripeBillingProvider.ts)
 *   registerWorkerJobs()   the metered plan usage report and the
 *                          subscription jobs (Jobs/), the seat sync a
 *                          membership change queues (SyncTeamMemberSeats),
 *                          and the usage report a monitor create or delete
 *                          queues (ReportActiveMonitorUsage)
 */

// The cron jobs registerWorkerJobs() registers (their RunCron names).
export const BILLING_JOB_NAMES: ReadonlyArray<string> = [
  "MeteredPlan:ReportTelemetryMeteredPlan",
  "PaymentProvider:CheckSubscriptionStatus",
  "PaymentProvider:PopulatePlanNameInProject",
  "PaymentProvider:UpdateTeamMembersIfNull",
  "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue",
];

let stripeBillingProvider: StripeBillingProvider | null = null;

/*
 * The one Stripe billing provider of this process, built on first use (the
 * Stripe client is built with it), or null with billing off.
 */
export const getBillingProvider: () => BillingProvider | null =
  (): BillingProvider | null => {
    if (!IsBillingEnabled) {
      return null;
    }

    if (!stripeBillingProvider) {
      stripeBillingProvider = new StripeBillingProvider();
    }

    return stripeBillingProvider;
  };

/*
 * The same provider as Stripe's own class, for the billing jobs that read
 * what only Stripe answers - a page of the account's subscriptions
 * (PaymentProvider:CheckSubscriptionStatus). Null with billing off.
 */
export const getStripeBillingProvider: () => StripeBillingProvider | null =
  (): StripeBillingProvider | null => {
    return getBillingProvider() ? stripeBillingProvider : null;
  };

/*
 * Each job module registers itself with RunCron as it is evaluated, so
 * requiring it IS the registration - and only a billing-enabled process
 * requires them. A second call is a no-op (the module cache).
 */
export const registerBillingWorkerJobs: () => Promise<void> =
  async (): Promise<void> => {
    if (!IsBillingEnabled) {
      return;
    }

    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require("./Jobs/ReportTelemetryMeteredPlan");
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require("./Jobs/CheckSubscriptionStatus");
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require("./Jobs/PopulatePlanNameInProject");
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require("./Jobs/UpdateTeamMembersIfNull");
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require("./Jobs/SendDailyEmailsToOwnersIfSubscriptionIsOverdue");
    /*
     * Not a cron: a membership change queues it (TeamMemberSeatSyncJob,
     * #12354), so it is not one of BILLING_JOB_NAMES.
     */
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require("./Jobs/SyncTeamMemberSeats");
    /*
     * Not a cron either: a monitor create or delete queues it
     * (ActiveMonitorUsageReportJob, #12372).
     */
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
    require("./Jobs/ReportActiveMonitorUsage");
  };

const BillingArea: EnterpriseArea = {
  name: "Billing",
  registerWorkerJobs: registerBillingWorkerJobs,
};

export default BillingArea;
