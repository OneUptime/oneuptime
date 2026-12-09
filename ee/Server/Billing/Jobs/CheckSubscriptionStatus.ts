import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import CronRunReport from "App/FeatureSet/Workers/Utils/CronRunReport";
import { EVERY_FIVE_MINUTE, EVERY_HOUR } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import { getStripeBillingProvider } from "../Index";
import type StripeBillingProvider from "../StripeBillingProvider";
import SubscriptionStatusReconciliation, {
  SUBSCRIPTION_STATUS_JOB_NAME,
  SUBSCRIPTION_STATUS_JOB_TIMEOUT_MS,
  SubscriptionStatusPassRunSummary,
  ValkeySubscriptionStatusPassStore,
} from "../SubscriptionStatusReconciliation";

/*
 * Reconciles every project's subscription statuses with Stripe: a daily pass
 * over every subscription of the account, a hundred to a page, which this
 * job's hourly runs carry on until it is done. Stripe's webhook brings the
 * changes as they happen (SubscriptionStatusSync); the pass writes what it
 * missed, and nothing else (SubscriptionStatusReconciliation says how).
 *
 * RunCron runs one at a time (CronLock), and the run's deadline passes at
 * its time limit or when that lock is lost: the pass stops before its next
 * page, and the next run carries on from it.
 */
RunCron(
  SUBSCRIPTION_STATUS_JOB_NAME,
  {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: SUBSCRIPTION_STATUS_JOB_TIMEOUT_MS,
  },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    if (!IsBillingEnabled) {
      return;
    }

    const provider: StripeBillingProvider | null = getStripeBillingProvider();

    if (!provider) {
      return;
    }

    try {
      const summary: SubscriptionStatusPassRunSummary =
        await SubscriptionStatusReconciliation.run({
          source: provider,
          store: ValkeySubscriptionStatusPassStore,
          mustStop: (): boolean => {
            return deadline.hasPassed();
          },
          startPassWhenDone: IsDevelopment,
        });

      logger.debug(
        `${SUBSCRIPTION_STATUS_JOB_NAME}: ${summary.outcome}, ${summary.subscriptionsRead} subscription(s) read, ${summary.statusesWritten} status(es) written, ${summary.failed} failed.`,
      );

      /*
       * A subscription whose status could not be read or written is left for
       * the next pass, and the run ends as failed (#13052): each is logged
       * where it failed.
       */
      report.partial({
        failed: summary.failed,
        done: summary.subscriptionsRead - summary.failed,
        what: "subscriptions",
      });
    } catch (err) {
      logger.error(
        `${SUBSCRIPTION_STATUS_JOB_NAME}: the run failed; the next run carries the pass on from its last page.`,
      );
      throw err;
    }
  },
);
