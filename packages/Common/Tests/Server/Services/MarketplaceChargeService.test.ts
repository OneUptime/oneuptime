import MarketplaceChargeService, {
  CLAIM_UNBILLED_CHARGES_STATEMENT,
  ClaimedMarketplaceCharge,
  Service,
} from "../../../Server/Services/MarketplaceChargeService";
import MarketplaceSubscriptionService from "../../../Server/Services/MarketplaceSubscriptionService";
import MarketplaceCharge from "../../../Models/DatabaseModels/MarketplaceCharge";
import MarketplaceSubscription from "../../../Models/DatabaseModels/MarketplaceSubscription";
import ProjectBalanceType from "../../../Types/Billing/ProjectBalanceType";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import CloudMarketplace from "../../../Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus from "../../../Types/Marketplace/MarketplaceSubscriptionStatus";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import { EntityManager } from "typeorm";

/*
 * A top-up of a marketplace-billed project's balance is recorded here, to be
 * billed with the next hourly usage report - and only while the purchase
 * that pays for the project is active on its marketplace. Otherwise nothing
 * is recorded, and the refusal says where to put it right.
 */

jest.mock("../../../Server/Services/MarketplaceSubscriptionService", () => {
  return {
    __esModule: true,
    default: { findPurchaseForProject: jest.fn() },
  };
});

const PROJECT_ID: ObjectID = ObjectID.generate();

// Partial<T> under exactOptionalPropertyTypes forbids an explicit undefined.
type SubscriptionOverrides = {
  [K in keyof MarketplaceSubscription]?: MarketplaceSubscription[K] | undefined;
};

const purchase: (
  overrides?: SubscriptionOverrides,
) => MarketplaceSubscription = (
  overrides?: SubscriptionOverrides,
): MarketplaceSubscription => {
  return Object.assign(new MarketplaceSubscription(), {
    _id: ObjectID.generate().toString(),
    marketplace: CloudMarketplace.AWS,
    externalSubscriptionId: "arn:aws:license-manager::1:license:l-1",
    status: MarketplaceSubscriptionStatus.Active,
    projectId: PROJECT_ID,
    ...overrides,
  });
};

describe("MarketplaceChargeService.recordBalanceRecharge", () => {
  let findPurchase: jest.Mock;
  let create: jest.SpyInstance;

  beforeEach(() => {
    findPurchase =
      MarketplaceSubscriptionService.findPurchaseForProject as unknown as jest.Mock;
    findPurchase.mockReset();
    create = getJestSpyOn(
      MarketplaceChargeService,
      "create",
    ).mockImplementation(
      async (data: { data: MarketplaceCharge }): Promise<MarketplaceCharge> => {
        return data.data;
      },
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("records the top-up against the active purchase that pays for the project", async () => {
    const active: MarketplaceSubscription = purchase();
    findPurchase.mockResolvedValue(active);

    await MarketplaceChargeService.recordBalanceRecharge({
      projectId: PROJECT_ID,
      balanceType: ProjectBalanceType.SmsOrCall,
      amountInUSD: 50,
      isAutomatic: true,
    });

    expect(findPurchase).toHaveBeenCalledWith(PROJECT_ID);

    const recorded: MarketplaceCharge = (
      create.mock.calls[0]![0] as { data: MarketplaceCharge }
    ).data;

    expect(recorded.marketplaceSubscriptionId).toEqual(active.id);
    expect(recorded.projectId).toEqual(PROJECT_ID);
    expect(recorded.marketplace).toBe(CloudMarketplace.AWS);
    expect(recorded.balanceType).toBe(ProjectBalanceType.SmsOrCall);
    expect(Number(recorded.amountInUSD!.value)).toBe(50);
    expect(recorded.isAutomatic).toBe(true);
    // Not billed yet: the next hourly report takes it.
    expect(recorded.marketplaceUsageReportId).toBeUndefined();
  });

  it("records nothing while the purchase is suspended, cancelled, unlinked or missing", async () => {
    for (const current of [
      purchase({ status: MarketplaceSubscriptionStatus.Suspended }),
      purchase({ status: MarketplaceSubscriptionStatus.Cancelled }),
      purchase({ status: MarketplaceSubscriptionStatus.Pending }),
      purchase({ projectId: undefined }),
      null,
    ]) {
      findPurchase.mockResolvedValueOnce(current);

      const error: unknown =
        await MarketplaceChargeService.recordBalanceRecharge({
          projectId: PROJECT_ID,
          balanceType: ProjectBalanceType.AI,
          amountInUSD: 20,
          isAutomatic: false,
        }).catch((err: unknown) => {
          return err;
        });

      expect(error).toBeInstanceOf(BadDataException);
    }

    expect(create).not.toHaveBeenCalled();
  });

  it("says where to put a refusal right", async () => {
    findPurchase.mockResolvedValue(
      purchase({
        marketplace: CloudMarketplace.Azure,
        status: MarketplaceSubscriptionStatus.Suspended,
      }),
    );

    await expect(
      MarketplaceChargeService.recordBalanceRecharge({
        projectId: PROJECT_ID,
        balanceType: ProjectBalanceType.AI,
        amountInUSD: 20,
        isAutomatic: false,
      }),
    ).rejects.toThrow(
      "This project is billed through Microsoft Marketplace, and its subscription there is not active. Resolve it on Microsoft Marketplace, then try again.",
    );

    expect(Service.getInactivePurchaseMessage(undefined)).toContain(
      "its cloud marketplace",
    );
  });

  it("refuses an amount that is not a positive number, before looking anything up", async () => {
    for (const amountInUSD of [0, -20, Number.NaN, Number.POSITIVE_INFINITY]) {
      await expect(
        MarketplaceChargeService.recordBalanceRecharge({
          projectId: PROJECT_ID,
          balanceType: ProjectBalanceType.SmsOrCall,
          amountInUSD: amountInUSD,
          isAutomatic: false,
        }),
      ).rejects.toThrow("Invalid amount");
    }

    expect(findPurchase).not.toHaveBeenCalled();
  });
});

describe("MarketplaceChargeService.findUnbilled", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("reads the purchase's charges no report has taken yet, oldest first", async () => {
    const findBy: jest.SpyInstance = getJestSpyOn(
      MarketplaceChargeService,
      "findBy",
    ).mockResolvedValue([]);
    const purchaseId: ObjectID = ObjectID.generate();

    await MarketplaceChargeService.findUnbilled(purchaseId);

    const query: Record<string, unknown> = (
      findBy.mock.calls[0]![0] as { query: Record<string, unknown> }
    ).query;

    expect(query["marketplaceSubscriptionId"]).toEqual(purchaseId);
    // The "is null" condition: a charge with a report id is billed already.
    expect(query["marketplaceUsageReportId"]).toBeDefined();
    expect(
      (findBy.mock.calls[0]![0] as { sort: Record<string, unknown> }).sort,
    ).toEqual({ createdAt: "ASC" });
  });
});

/*
 * A usage report claims its top-ups in one statement, in the transaction
 * that writes the report (#12575): here, what the statement checks and
 * writes, what it is run with, and how its answer is read. It runs against
 * Postgres in ee/Tests/Server/CloudMarketplace/MarketplaceUsageReportClaimPostgres.test.ts.
 */
describe("MarketplaceChargeService.claimUnbilled", () => {
  const PURCHASE_ID: ObjectID = new ObjectID(
    "12575000-0000-4000-8000-0000000000a1",
  );
  const REPORT_ID: ObjectID = new ObjectID(
    "12575000-0000-4000-8000-0000000000a2",
  );
  const CHARGE_IDS: Array<ObjectID> = [
    new ObjectID("12575ccc-0000-4000-8000-000000000001"),
    new ObjectID("12575ccc-0000-4000-8000-000000000002"),
  ];
  const NOW: Date = new Date("2026-10-16T10:01:00.000Z");

  let poolQuery: jest.Mock;

  beforeEach(() => {
    poolQuery = jest.fn();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    getJestSpyOn(MarketplaceChargeService, "getRepository").mockReturnValue({
      manager: { query: poolQuery },
    } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("checks and writes in one statement: the purchase's live charges no report has, of the ids named", () => {
    const statement: string = CLAIM_UNBILLED_CHARGES_STATEMENT;

    // What it writes: the report's id, and the row's version and time.
    expect(statement).toContain('"marketplaceUsageReportId" = $1');
    expect(statement).toContain('"updatedAt" = $2');
    expect(statement).toContain('"version" = "version" + 1');
    // Which rows: none another report holds, none of another purchase, none deleted.
    expect(statement).toContain('"_id" = ANY($3::uuid[])');
    expect(statement).toContain('"marketplaceSubscriptionId" = $4');
    expect(statement).toContain('"marketplaceUsageReportId" IS NULL');
    expect(statement).toContain('"deletedAt" IS NULL');
    // Answered as the rows it wrote, as they are billed, and nothing else.
    expect(statement).toMatch(
      /^WITH "claimed" AS \(UPDATE "MarketplaceCharge" SET .* RETURNING "_id", "balanceType", "amountInUSD"\) SELECT "_id"::text AS "_id", "balanceType", "amountInUSD"::text AS "amountInUSD" FROM "claimed"$/,
    );
  });

  it("is run once, however many charges, with the report, the time, the ids and the purchase", async () => {
    poolQuery.mockResolvedValue([]);

    await MarketplaceChargeService.claimUnbilled({
      marketplaceSubscriptionId: PURCHASE_ID,
      ids: CHARGE_IDS,
      marketplaceUsageReportId: REPORT_ID,
    });

    expect(poolQuery).toHaveBeenCalledTimes(1);
    expect(poolQuery).toHaveBeenCalledWith(CLAIM_UNBILLED_CHARGES_STATEMENT, [
      REPORT_ID.toString(),
      NOW,
      CHARGE_IDS.map((id: ObjectID): string => {
        return id.toString();
      }),
      PURCHASE_ID.toString(),
    ]);
  });

  it("runs in the transaction it is given, and not on the pool", async () => {
    const transactionQuery: jest.Mock = jest.fn().mockResolvedValue([]);

    await MarketplaceChargeService.claimUnbilled({
      marketplaceSubscriptionId: PURCHASE_ID,
      ids: CHARGE_IDS,
      marketplaceUsageReportId: REPORT_ID,
      manager: { query: transactionQuery } as unknown as EntityManager,
    });

    expect(transactionQuery).toHaveBeenCalledTimes(1);
    expect(transactionQuery.mock.calls[0]![0]).toBe(
      CLAIM_UNBILLED_CHARGES_STATEMENT,
    );
    expect(poolQuery).not.toHaveBeenCalled();
  });

  it("answers each charge it claimed with its balance and amount, as a number", async () => {
    poolQuery.mockResolvedValue([
      {
        _id: CHARGE_IDS[0]!.toString(),
        balanceType: ProjectBalanceType.SmsOrCall,
        amountInUSD: "20.0000",
      },
      {
        _id: CHARGE_IDS[1]!.toString(),
        balanceType: ProjectBalanceType.AI,
        amountInUSD: "0.5",
      },
    ]);

    const claimed: Array<ClaimedMarketplaceCharge> =
      await MarketplaceChargeService.claimUnbilled({
        marketplaceSubscriptionId: PURCHASE_ID,
        ids: CHARGE_IDS,
        marketplaceUsageReportId: REPORT_ID,
      });

    expect(
      claimed.map((charge: ClaimedMarketplaceCharge) => {
        return {
          id: charge.id.toString(),
          balanceType: charge.balanceType,
          amountInUSD: charge.amountInUSD,
        };
      }),
    ).toEqual([
      {
        id: CHARGE_IDS[0]!.toString(),
        balanceType: ProjectBalanceType.SmsOrCall,
        amountInUSD: 20,
      },
      {
        id: CHARGE_IDS[1]!.toString(),
        balanceType: ProjectBalanceType.AI,
        amountInUSD: 0.5,
      },
    ]);
    expect(claimed[0]!.id).toBeInstanceOf(ObjectID);
  });

  it("reads an amount that is no number as nothing to bill", async () => {
    poolQuery.mockResolvedValue([
      {
        _id: CHARGE_IDS[0]!.toString(),
        balanceType: ProjectBalanceType.AI,
        amountInUSD: "NaN",
      },
      {
        _id: CHARGE_IDS[1]!.toString(),
        balanceType: ProjectBalanceType.AI,
        amountInUSD: undefined,
      },
    ]);

    const claimed: Array<ClaimedMarketplaceCharge> =
      await MarketplaceChargeService.claimUnbilled({
        marketplaceSubscriptionId: PURCHASE_ID,
        ids: CHARGE_IDS,
        marketplaceUsageReportId: REPORT_ID,
      });

    expect(
      claimed.map((charge: ClaimedMarketplaceCharge): number => {
        return charge.amountInUSD;
      }),
    ).toEqual([0, 0]);
  });

  it("claims nothing, and runs nothing, for no ids", async () => {
    expect(
      await MarketplaceChargeService.claimUnbilled({
        marketplaceSubscriptionId: PURCHASE_ID,
        ids: [],
        marketplaceUsageReportId: REPORT_ID,
      }),
    ).toEqual([]);
    expect(poolQuery).not.toHaveBeenCalled();
  });

  it("reads an answer that is no list as no charges claimed", async () => {
    poolQuery.mockResolvedValue(undefined);

    expect(
      await MarketplaceChargeService.claimUnbilled({
        marketplaceSubscriptionId: PURCHASE_ID,
        ids: CHARGE_IDS,
        marketplaceUsageReportId: REPORT_ID,
      }),
    ).toEqual([]);
  });

  it("lets a failure through, so the report's transaction rolls back", async () => {
    poolQuery.mockRejectedValue(new Error("Connection terminated"));

    await expect(
      MarketplaceChargeService.claimUnbilled({
        marketplaceSubscriptionId: PURCHASE_ID,
        ids: CHARGE_IDS,
        marketplaceUsageReportId: REPORT_ID,
      }),
    ).rejects.toThrow("Connection terminated");
  });
});
