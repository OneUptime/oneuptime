import MarketplaceSubscription from "Common/Models/DatabaseModels/MarketplaceSubscription";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import MarketplaceSubscriptionStatus from "Common/Types/Marketplace/MarketplaceSubscriptionStatus";
import Sleep from "Common/Types/Sleep";
import MarketplaceSubscriptionService from "Common/Server/Services/MarketplaceSubscriptionService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobRotation, { JobRun } from "Common/Server/Utils/JobRotation";
import logger from "Common/Server/Utils/Logger";
import MarketplaceAdapter, { MarketplaceStatus } from "./MarketplaceAdapter";
import MarketplaceAdapters from "./MarketplaceAdapters";
import MarketplaceUsageReporter from "./MarketplaceUsageReporter";
import MarketplacePurchases from "./MarketplacePurchases";

/*
 * Reads every purchase that has not ended back from its marketplace and
 * records where it stands (Workers: Marketplace:SyncPurchases, daily).
 *
 * Webhooks, events and Pub/Sub deliveries are how a marketplace normally
 * tells OneUptime a purchase changed, and each of them is retried for hours.
 * This is for the one that still never arrived - an endpoint down for longer
 * than the retries, an EventBridge rule misconfigured - so a cancelled
 * purchase stops being served, and a reinstated one starts again, within a
 * day at the latest.
 *
 * The job's run starts no purchase once its deadline has passed, and its
 * next run starts with the purchases this one did not reach (JobRotation,
 * #12556), so every purchase is read within two runs at the latest. Called
 * without a job's run (by a test, say), it reads every purchase in the
 * order read, and keeps no place.
 */
export default class MarketplacePurchaseSync {
  public static async syncAll(jobRun?: JobRun | undefined): Promise<void> {
    const purchases: Array<MarketplaceSubscription> =
      await MarketplaceSubscriptionService.findBy({
        query: {
          status: QueryHelper.any([
            MarketplaceSubscriptionStatus.Pending,
            MarketplaceSubscriptionStatus.Active,
            MarketplaceSubscriptionStatus.Suspended,
          ]),
        },
        select: MarketplaceSubscriptionService.getPurchaseSelect(),
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    await JobRotation.forEach({
      jobName: jobRun?.jobName || "MarketplacePurchaseSync",
      keepPlace: Boolean(jobRun),
      deadline: jobRun?.deadline,
      items: purchases,
      getKey: (purchase: MarketplaceSubscription): string | undefined => {
        return purchase.id?.toString();
      },
      work: async (purchase: MarketplaceSubscription): Promise<void> => {
        try {
          await MarketplacePurchaseSync.syncPurchase(purchase);
        } finally {
          // Every marketplace API rate-limits; a daily sweep has no hurry.
          await Sleep.sleep(250);
        }
      },
      onError: (purchase: MarketplaceSubscription, err: unknown): void => {
        logger.error(
          `Could not read marketplace purchase ${purchase.id?.toString()} (${purchase.marketplace}) back from the marketplace.`,
        );
        logger.error(err);
      },
    });
  }

  public static async syncPurchase(
    purchase: MarketplaceSubscription,
  ): Promise<void> {
    const adapter: MarketplaceAdapter = MarketplaceAdapters.get(
      purchase.marketplace!,
    );

    if (!adapter.isConfigured()) {
      return;
    }

    const status: MarketplaceStatus | null =
      await adapter.fetchStatus(purchase);

    if (!status) {
      return;
    }

    if (
      status.status === MarketplaceSubscriptionStatus.Cancelled &&
      purchase.status === MarketplaceSubscriptionStatus.Active
    ) {
      await MarketplaceUsageReporter.reportFinalUsage(purchase);
    }

    await MarketplacePurchases.updatePurchase(purchase, status);
  }
}
