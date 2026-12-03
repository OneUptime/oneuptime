import DatabaseService from "./DatabaseService";
import MarketplaceSubscriptionService from "./MarketplaceSubscriptionService";
import MarketplaceCharge from "../../Models/DatabaseModels/MarketplaceCharge";
import MarketplaceSubscription from "../../Models/DatabaseModels/MarketplaceSubscription";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import ProjectBalanceType from "../../Types/Billing/ProjectBalanceType";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import OneUptimeDate from "../../Types/Date";
import Decimal from "../../Types/Decimal";
import BadDataException from "../../Types/Exception/BadDataException";
import CloudMarketplace, {
  CloudMarketplaceUtil,
} from "../../Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus from "../../Types/Marketplace/MarketplaceSubscriptionStatus";
import ObjectID from "../../Types/ObjectID";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { EntityManager } from "typeorm";

// A top-up a usage report claimed (claimUnbilled), as it is billed.
export interface ClaimedMarketplaceCharge {
  id: ObjectID;
  balanceType: ProjectBalanceType;
  amountInUSD: number;
}

/*
 * Claims a usage report's top-ups: of $3, the live charges of purchase $4
 * that no report has taken are given report $1's id, and answered as they
 * are billed. The check and the write are one statement, so two reports
 * never claim the same charge. The UPDATE sits in a CTE so the statement
 * reads as the rows it wrote, as the telemetry claim does
 * (CLAIM_UNREPORTED_USAGE_STATEMENT).
 */
export const CLAIM_UNBILLED_CHARGES_STATEMENT: string =
  'WITH "claimed" AS (UPDATE "MarketplaceCharge" SET "marketplaceUsageReportId" = $1, "updatedAt" = $2, "version" = "version" + 1 WHERE "_id" = ANY($3::uuid[]) AND "marketplaceSubscriptionId" = $4 AND "marketplaceUsageReportId" IS NULL AND "deletedAt" IS NULL RETURNING "_id", "balanceType", "amountInUSD") SELECT "_id"::text AS "_id", "balanceType", "amountInUSD"::text AS "amountInUSD" FROM "claimed"';

/*
 * Top-ups of a marketplace-billed project's balances (SMS, calls, WhatsApp
 * and Telegram; AI credits), which a card pays for everywhere else.
 *
 * The balance services (NotificationService, AIBillingService) record one
 * here instead of charging a card, and credit the balance as they always
 * do. The next hourly usage report bills it (MarketplaceUsageReporter).
 */
export class Service extends DatabaseService<MarketplaceCharge> {
  public constructor() {
    super(MarketplaceCharge);
  }

  /*
   * Record a top-up, to be billed through the marketplace - only while the
   * purchase that pays for the project is active there. Otherwise nothing is
   * recorded, and the refusal says where to put it right.
   */
  @CaptureSpan()
  public async recordBalanceRecharge(data: {
    projectId: ObjectID;
    balanceType: ProjectBalanceType;
    amountInUSD: number;
    isAutomatic: boolean;
  }): Promise<MarketplaceCharge> {
    if (!Number.isFinite(data.amountInUSD) || data.amountInUSD <= 0) {
      throw new BadDataException("Invalid amount");
    }

    const purchase: MarketplaceSubscription | null =
      await MarketplaceSubscriptionService.findPurchaseForProject(
        data.projectId,
      );

    if (
      !purchase ||
      !purchase.projectId ||
      purchase.status !== MarketplaceSubscriptionStatus.Active
    ) {
      throw new BadDataException(
        Service.getInactivePurchaseMessage(purchase?.marketplace),
      );
    }

    const charge: MarketplaceCharge = new MarketplaceCharge();
    charge.marketplaceSubscriptionId = purchase.id!;
    charge.projectId = data.projectId;
    charge.marketplace = purchase.marketplace!;
    charge.balanceType = data.balanceType;
    charge.amountInUSD = new Decimal(data.amountInUSD);
    charge.isAutomatic = data.isAutomatic;

    return await this.create({
      data: charge,
      props: { isRoot: true },
    });
  }

  // Why a marketplace-billed project cannot be charged right now.
  public static getInactivePurchaseMessage(
    marketplace: CloudMarketplace | undefined,
  ): string {
    const name: string = marketplace
      ? CloudMarketplaceUtil.getDisplayName(marketplace)
      : "its cloud marketplace";

    return `This project is billed through ${name}, and its subscription there is not active. Resolve it on ${name}, then try again.`;
  }

  // The purchase's charges no usage report has billed yet, oldest first.
  @CaptureSpan()
  public async findUnbilled(
    marketplaceSubscriptionId: ObjectID,
  ): Promise<Array<MarketplaceCharge>> {
    return await this.findBy({
      query: {
        marketplaceSubscriptionId: marketplaceSubscriptionId,
        marketplaceUsageReportId: QueryHelper.isNull(),
      },
      select: {
        _id: true,
        balanceType: true,
        amountInUSD: true,
        isAutomatic: true,
      },
      sort: { createdAt: SortOrder.Ascending },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
  }

  /*
   * Claims a usage report's top-ups (#12575). Of `ids`, the purchase's
   * charges no report has billed are given `marketplaceUsageReportId`, in
   * one statement however many there are, and answered with what each
   * bills. A charge another report took meanwhile is not in the answer, so
   * it is billed once, by that report. The usage report runs it in the
   * transaction that writes the report (`manager`), so a report that is
   * never written claims nothing.
   */
  @CaptureSpan()
  public async claimUnbilled(data: {
    marketplaceSubscriptionId: ObjectID;
    ids: Array<ObjectID>;
    marketplaceUsageReportId: ObjectID;
    manager?: EntityManager | undefined;
  }): Promise<Array<ClaimedMarketplaceCharge>> {
    if (data.ids.length === 0) {
      return [];
    }

    const manager: EntityManager = data.manager || this.getRepository().manager;

    const rows: unknown = await manager.query(
      CLAIM_UNBILLED_CHARGES_STATEMENT,
      [
        data.marketplaceUsageReportId.toString(),
        OneUptimeDate.getCurrentDate(),
        data.ids.map((id: ObjectID): string => {
          return id.toString();
        }),
        data.marketplaceSubscriptionId.toString(),
      ],
    );

    return (Array.isArray(rows) ? rows : []).map(
      (row: {
        _id?: unknown;
        balanceType?: unknown;
        amountInUSD?: unknown;
      }): ClaimedMarketplaceCharge => {
        const amountInUSD: number = Number(row?.amountInUSD);

        return {
          id: new ObjectID(String(row?._id)),
          balanceType: row?.balanceType as ProjectBalanceType,
          amountInUSD: Number.isFinite(amountInUSD) ? amountInUSD : 0,
        };
      },
    );
  }
}

export default new Service();
