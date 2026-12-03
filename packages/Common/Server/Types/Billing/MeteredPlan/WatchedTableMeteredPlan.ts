import Project from "../../../../Models/DatabaseModels/Project";
import { getWatchedTablesCostInCents } from "../../../../Types/Billing/PayAsYouGoPricing";
import DataAssetKind from "../../../../Types/DataObservability/DataAssetKind";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../../Types/ObjectID";
import PostgresAppInstance from "../../../Infrastructure/PostgresDatabase";
import BillingService from "../../../Services/BillingService";
import PayAsYouGoBillingService, {
  LiveUsageAuthorization,
} from "../../../Services/PayAsYouGoBillingService";
import ProjectService from "../../../Services/ProjectService";
import { WatchedTablePricingConfig } from "../../../EnvironmentConfig";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import type {
  MeteredPlanReportOptions,
  SubscriptionItem,
} from "../BillingProvider";
import ServerMeteredPlan from "./ServerMeteredPlan";
import { DataSource, EntityManager } from "typeorm";

/*
 * THE TABLES DATA OBSERVABILITY WATCHES, ON THE BILL.
 *
 * Every table of a database being watched, whatever else is decided, so what a
 * price would cost can be read before there is one. A view is free, and so are
 * the tables of a database someone stopped watching.
 *
 * What is reported is the month's cost in cents, not the count, so the rates the
 * install sets (WatchedTablePricingConfig) are the only copy of what a table
 * costs. The Stripe price it names (WatchedTableStripePriceId) is therefore
 * metered, one cent a unit, and keeps the last usage of the period, so a project
 * that drops tables pays for what it has now. With no price named nothing reaches
 * the payment provider.
 *
 * The count of the last report that went through is kept on the project
 * (Project.currentWatchedTablesCount), and written only once the report did:
 * a project with no tables now and none then has nothing to report, and is
 * not even visited by the daily count (getProjectIdsToCount, #12370); one
 * whose report failed keeps the count it had, so it is visited, and its
 * report tried, again.
 */

/*
 * The project's watched tables: its tables, not its views, that were not
 * dropped, in its databases being watched (table health on, not archived).
 * One statement.
 */
export const WATCHED_TABLES_STATEMENT: string = `SELECT COUNT(*)::int AS "count"
  FROM "DataAsset" asset
  JOIN "DataStore" store ON store."_id" = asset."dataStoreId"
 WHERE asset."projectId" = $1
   AND asset."isDropped" = false
   AND asset."assetKind" <> $2
   AND asset."deletedAt" IS NULL
   AND store."projectId" = $1
   AND store."isTableHealthEnabled" = true
   AND store."isArchived" = false
   AND store."deletedAt" IS NULL`;

/*
 * The projects the daily count visits: each with a watched table now, and
 * each whose last report had some, so that it reports it has none once.
 * Read from the watched tables themselves, so the stores Data Security
 * keeps for every service's telemetry - most rows of DataStore, with no
 * tables - are never read.
 */
export const PROJECTS_TO_COUNT_STATEMENT: string = `SELECT asset."projectId" AS "projectId"
  FROM "DataAsset" asset
  JOIN "DataStore" store ON store."_id" = asset."dataStoreId"
  JOIN "Project" project ON project."_id" = asset."projectId"
 WHERE asset."isDropped" = false
   AND asset."assetKind" <> $1
   AND asset."deletedAt" IS NULL
   AND store."isTableHealthEnabled" = true
   AND store."isArchived" = false
   AND store."deletedAt" IS NULL
   AND project."deletedAt" IS NULL
UNION
SELECT project."_id" AS "projectId"
  FROM "Project" project
 WHERE project."currentWatchedTablesCount" > 0
   AND project."deletedAt" IS NULL`;

export default class WatchedTableMeteredPlan extends ServerMeteredPlan {
  @CaptureSpan()
  public override getProductType(): ProductType {
    return ProductType.WatchedTables;
  }

  @CaptureSpan()
  public static async countWatchedTables(projectId: ObjectID): Promise<number> {
    const rows: Array<{ count: number | string }> =
      await this.getManager().query(WATCHED_TABLES_STATEMENT, [
        projectId.toString(),
        DataAssetKind.View,
      ]);

    return Number(rows[0]?.count || 0);
  }

  // The projects the daily count visits (PROJECTS_TO_COUNT_STATEMENT).
  @CaptureSpan()
  public static async getProjectIdsToCount(): Promise<Array<ObjectID>> {
    const rows: Array<{ projectId: unknown }> = await this.getManager().query(
      PROJECTS_TO_COUNT_STATEMENT,
      [DataAssetKind.View],
    );

    const projectIds: Array<ObjectID> = [];

    for (const row of rows) {
      if (typeof row.projectId === "string" && row.projectId) {
        projectIds.push(new ObjectID(row.projectId));
      }
    }

    return projectIds;
  }

  @CaptureSpan()
  public override async reportQuantityToBillingProvider(
    projectId: ObjectID,
    options?: MeteredPlanReportOptions,
  ): Promise<void> {
    const count: number =
      await WatchedTableMeteredPlan.countWatchedTables(projectId);

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        paymentProviderMeteredSubscriptionId: true,
        paymentProviderPlanId: true,
        currentWatchedTablesCount: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      return;
    }

    // What the last report that went through counted.
    const reported: number = project.currentWatchedTablesCount || 0;

    // No tables now, and none then: nothing to write, nothing to tell.
    if (count === 0 && reported === 0) {
      return;
    }

    if (this.hasPriceId()) {
      await this.reportCost({
        projectId: projectId,
        project: project,
        count: count,
        reported: reported,
        options: options,
      });
    }

    // Kept once the report went through; a failed one throws before this.
    if (project.currentWatchedTablesCount !== count) {
      await ProjectService.updateColumnsByIdWithoutHooks({
        id: projectId,
        data: { currentWatchedTablesCount: count } as never,
      });
    }
  }

  private async reportCost(data: {
    projectId: ObjectID;
    project: Project;
    count: number;
    reported: number;
    options?: MeteredPlanReportOptions | undefined;
  }): Promise<void> {
    const options: MeteredPlanReportOptions | undefined = data.options;
    const subscriptionId: string | undefined =
      options?.meteredPlanSubscriptionId ||
      data.project.paymentProviderMeteredSubscriptionId;

    if (!subscriptionId || !data.project.paymentProviderPlanId) {
      return;
    }

    const costInCents: number = getWatchedTablesCostInCents(
      data.count,
      WatchedTablePricingConfig,
    );

    /*
     * Nothing owed needs no way to pay, and no line on the invoice. Only a report
     * from earlier this month has to be replaced, or it would still be billed -
     * and there is none when the last report owed nothing either.
     */
    if (costInCents === 0) {
      if (
        getWatchedTablesCostInCents(
          data.reported,
          WatchedTablePricingConfig,
        ) === 0
      ) {
        return;
      }

      const items: Array<SubscriptionItem> =
        await BillingService.getSubscriptionItems(subscriptionId);
      const isOnSubscription: boolean = items.some(
        (item: SubscriptionItem): boolean => {
          return item.price?.id === this.getPriceId();
        },
      );

      if (isOnSubscription) {
        await BillingService.addOrUpdateMeteredPricingOnSubscription(
          subscriptionId,
          this,
          0,
          { beforeUsageWrite: options?.beforeUsageWrite },
        );
      }

      return;
    }

    const liveAuthorization: LiveUsageAuthorization | null =
      await PayAsYouGoBillingService.authorizeUsageForReport(
        data.projectId,
        options?.authorization,
      );

    if (!liveAuthorization) {
      return;
    }

    await BillingService.addOrUpdateMeteredPricingOnSubscription(
      subscriptionId,
      this,
      costInCents,
      { liveAuthorization, beforeUsageWrite: options?.beforeUsageWrite },
    );
  }

  private static getManager(): EntityManager {
    const dataSource: DataSource | null = PostgresAppInstance.isConnected()
      ? PostgresAppInstance.getDataSource()
      : null;

    if (!dataSource) {
      throw new DatabaseNotConnectedException();
    }

    return dataSource.manager;
  }
}

/*
 * The watched tables plan: AllMeteredPlans' WatchedTableMeteredPlan. Made
 * here, where its class is, and not where AllMeteredPlans lists it: this
 * module imported first, for its class, left AllMeteredPlans to load while
 * it was still loading, through the services it reads, and `new` of a class
 * still loading threw ("is not a constructor") (#11566).
 */
export const WATCHED_TABLE_METERED_PLAN: WatchedTableMeteredPlan =
  new WatchedTableMeteredPlan();
