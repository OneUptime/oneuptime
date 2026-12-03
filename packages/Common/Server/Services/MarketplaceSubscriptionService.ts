import DatabaseService from "./DatabaseService";
import MarketplaceSubscription from "../../Models/DatabaseModels/MarketplaceSubscription";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../Types/Date";
import Decimal from "../../Types/Decimal";
import BadDataException from "../../Types/Exception/BadDataException";
import CloudMarketplace from "../../Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus from "../../Types/Marketplace/MarketplaceSubscriptionStatus";
import ObjectID from "../../Types/ObjectID";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { EntityManager } from "typeorm";

/*
 * The purchases of OneUptime Cloud on a cloud marketplace (AWS, Microsoft,
 * Google Cloud, Vercel), and the lookups every reader of them shares. What
 * records, claims, links and unlinks a purchase is OneUptime Cloud's billing,
 * in the enterprise module (ee/Server/CloudMarketplace/MarketplacePurchases.ts).
 */

/*
 * Moves purchase $4's billed period on to $1, carrying $2 - the fraction of
 * a usage unit its report did not bill - into the next report. Answered as
 * the row it moved: none when the purchase is gone.
 */
export const MOVE_USAGE_REPORTED_UNTIL_STATEMENT: string =
  'WITH "moved" AS (UPDATE "MarketplaceSubscription" SET "usageReportedUntil" = $1, "unreportedUsageInUSD" = $2, "updatedAt" = $3, "version" = "version" + 1 WHERE "_id" = $4 AND "deletedAt" IS NULL RETURNING "_id") SELECT "_id"::text AS "_id" FROM "moved"';

// Everything a caller may need to read off a purchase.
const PURCHASE_SELECT: Record<string, true> = {
  _id: true,
  marketplace: true,
  externalSubscriptionId: true,
  externalCustomerId: true,
  externalEntitlementId: true,
  externalOfferId: true,
  externalPlanId: true,
  quantity: true,
  usageReportingId: true,
  status: true,
  externalState: true,
  projectId: true,
  linkedByUserId: true,
  linkedAt: true,
  purchaserEmail: true,
  isFreeTrial: true,
  isUsageMetered: true,
  claimTokenExpiresAt: true,
  usageReportedUntil: true,
  unreportedUsageInUSD: true,
  lastSyncedAt: true,
  details: true,
};

export class Service extends DatabaseService<MarketplaceSubscription> {
  public constructor() {
    super(MarketplaceSubscription);
  }

  public getPurchaseSelect(): Record<string, true> {
    return { ...PURCHASE_SELECT };
  }

  @CaptureSpan()
  public async findPurchase(data: {
    marketplace: CloudMarketplace;
    externalSubscriptionId: string;
  }): Promise<MarketplaceSubscription | null> {
    return await this.findOneBy({
      query: {
        marketplace: data.marketplace,
        externalSubscriptionId: data.externalSubscriptionId,
      },
      select: this.getPurchaseSelect(),
      props: { isRoot: true },
    });
  }

  @CaptureSpan()
  public async findPurchaseById(
    id: ObjectID,
  ): Promise<MarketplaceSubscription | null> {
    return await this.findOneById({
      id: id,
      select: this.getPurchaseSelect(),
      props: { isRoot: true },
    });
  }

  @CaptureSpan()
  public async findPurchaseByEntitlementId(data: {
    marketplace: CloudMarketplace;
    externalEntitlementId: string;
  }): Promise<MarketplaceSubscription | null> {
    return await this.findOneBy({
      query: {
        marketplace: data.marketplace,
        externalEntitlementId: data.externalEntitlementId,
      },
      select: this.getPurchaseSelect(),
      props: { isRoot: true },
    });
  }

  /*
   * The purchase that bills a project: the one still in force if there is
   * one, else the last one that did.
   */
  @CaptureSpan()
  public async findPurchaseForProject(
    projectId: ObjectID,
  ): Promise<MarketplaceSubscription | null> {
    const inForce: MarketplaceSubscription | null = await this.findOneBy({
      query: {
        projectId: projectId,
        status: QueryHelper.notEquals(MarketplaceSubscriptionStatus.Cancelled),
      },
      select: this.getPurchaseSelect(),
      props: { isRoot: true },
    });

    if (inForce) {
      return inForce;
    }

    return await this.findOneBy({
      query: { projectId: projectId },
      select: this.getPurchaseSelect(),
      sort: { linkedAt: SortOrder.Descending },
      props: { isRoot: true },
    });
  }

  /*
   * Moves the purchase's billed period on to `usageReportedUntil`, carrying
   * `unreportedUsageInUSD` into the next report. The usage report runs it
   * in the transaction that writes the report (MarketplaceUsageReporter,
   * #12575), so the report and the period it bills commit together, or
   * neither does. Throws when the purchase is gone, which rolls the report
   * back with it.
   */
  @CaptureSpan()
  public async moveUsageReportedUntil(data: {
    id: ObjectID;
    usageReportedUntil: Date;
    unreportedUsageInUSD: number;
    manager: EntityManager;
  }): Promise<void> {
    const rows: unknown = await data.manager.query(
      MOVE_USAGE_REPORTED_UNTIL_STATEMENT,
      [
        data.usageReportedUntil,
        // As the column's transformer writes it.
        new Decimal(data.unreportedUsageInUSD).toString(),
        OneUptimeDate.getCurrentDate(),
        data.id.toString(),
      ],
    );

    if (!Array.isArray(rows) || rows.length === 0) {
      throw new BadDataException(
        `Marketplace purchase ${data.id.toString()} is gone, so its billed period was not moved on.`,
      );
    }
  }
}

export default new Service();
