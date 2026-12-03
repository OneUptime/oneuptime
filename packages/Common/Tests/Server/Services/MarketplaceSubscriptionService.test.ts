import MarketplaceSubscriptionService, {
  MOVE_USAGE_REPORTED_UNTIL_STATEMENT,
} from "../../../Server/Services/MarketplaceSubscriptionService";
import OneUptimeDate from "../../../Types/Date";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import { EntityManager } from "typeorm";

/*
 * A marketplace usage report moves its purchase's billed period on in the
 * transaction that writes the report (#12575), so the report and the
 * period it bills commit together, or neither does. Here: what the
 * statement writes, what it is run with, and that a purchase that is gone
 * fails the report. It runs against Postgres in
 * ee/Tests/Server/CloudMarketplace/MarketplaceUsageReportClaimPostgres.test.ts.
 */
describe("MarketplaceSubscriptionService.moveUsageReportedUntil", () => {
  const PURCHASE_ID: ObjectID = new ObjectID(
    "12575000-0000-4000-8000-0000000000b1",
  );
  const NOW: Date = new Date("2026-10-16T10:01:00.000Z");
  const HOUR_START: Date = new Date("2026-10-16T10:00:00.000Z");

  let transactionQuery: jest.Mock;
  let poolQuery: jest.Mock;
  let transaction: EntityManager;

  beforeEach(() => {
    transactionQuery = jest.fn();
    poolQuery = jest.fn();
    transaction = { query: transactionQuery } as unknown as EntityManager;
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
    getJestSpyOn(
      MarketplaceSubscriptionService,
      "getRepository",
    ).mockReturnValue({ manager: { query: poolQuery } } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("moves the period and the carried fraction on, with the row's version and time, of a purchase that is not deleted", () => {
    const statement: string = MOVE_USAGE_REPORTED_UNTIL_STATEMENT;

    expect(statement).toContain('"usageReportedUntil" = $1');
    expect(statement).toContain('"unreportedUsageInUSD" = $2');
    expect(statement).toContain('"updatedAt" = $3');
    expect(statement).toContain('"version" = "version" + 1');
    expect(statement).toContain('"_id" = $4');
    expect(statement).toContain('"deletedAt" IS NULL');
    // Answered as the row it moved, and nothing else.
    expect(statement).toMatch(
      /^WITH "moved" AS \(UPDATE "MarketplaceSubscription" SET .* RETURNING "_id"\) SELECT "_id"::text AS "_id" FROM "moved"$/,
    );
  });

  it("runs once, in the report's transaction, with the period's end, the fraction as the column's transformer writes it, the time and the purchase", async () => {
    transactionQuery.mockResolvedValue([{ _id: PURCHASE_ID.toString() }]);

    await MarketplaceSubscriptionService.moveUsageReportedUntil({
      id: PURCHASE_ID,
      usageReportedUntil: HOUR_START,
      unreportedUsageInUSD: 0.004,
      manager: transaction,
    });

    expect(transactionQuery).toHaveBeenCalledTimes(1);
    expect(transactionQuery).toHaveBeenCalledWith(
      MOVE_USAGE_REPORTED_UNTIL_STATEMENT,
      [HOUR_START, "0.004", NOW, PURCHASE_ID.toString()],
    );
    // Never on the pool, outside the transaction.
    expect(poolQuery).not.toHaveBeenCalled();
  });

  it("writes a fraction of nothing as 0, not as no value", async () => {
    transactionQuery.mockResolvedValue([{ _id: PURCHASE_ID.toString() }]);

    await MarketplaceSubscriptionService.moveUsageReportedUntil({
      id: PURCHASE_ID,
      usageReportedUntil: HOUR_START,
      unreportedUsageInUSD: 0,
      manager: transaction,
    });

    expect((transactionQuery.mock.calls[0]![1] as Array<unknown>)[1]).toBe("0");
  });

  it("fails the report when the purchase is gone, so nothing it claimed is kept", async () => {
    transactionQuery.mockResolvedValue([]);

    await expect(
      MarketplaceSubscriptionService.moveUsageReportedUntil({
        id: PURCHASE_ID,
        usageReportedUntil: HOUR_START,
        unreportedUsageInUSD: 0.004,
        manager: transaction,
      }),
    ).rejects.toThrow(BadDataException);

    transactionQuery.mockResolvedValue(undefined);

    await expect(
      MarketplaceSubscriptionService.moveUsageReportedUntil({
        id: PURCHASE_ID,
        usageReportedUntil: HOUR_START,
        unreportedUsageInUSD: 0.004,
        manager: transaction,
      }),
    ).rejects.toThrow(`Marketplace purchase ${PURCHASE_ID.toString()} is gone`);
  });

  it("lets a failure through, so the report's transaction rolls back", async () => {
    transactionQuery.mockRejectedValue(new Error("Connection terminated"));

    await expect(
      MarketplaceSubscriptionService.moveUsageReportedUntil({
        id: PURCHASE_ID,
        usageReportedUntil: HOUR_START,
        unreportedUsageInUSD: 0.004,
        manager: transaction,
      }),
    ).rejects.toThrow("Connection terminated");
  });
});
