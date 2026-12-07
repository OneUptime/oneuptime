import TelemetryUsageBillingService, {
  CLAIM_UNREPORTED_USAGE_STATEMENT,
  ClaimedUsageBilling,
  RELEASE_CLAIMED_USAGE_STATEMENT,
} from "../../../Server/Services/TelemetryUsageBillingService";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { EntityManager } from "typeorm";

/*
 * THE TWO STATEMENTS A USAGE REPORT CLAIMS AND GIVES BACK ITS ROWS WITH
 * (#12373).
 *
 * A report claims its rows in one statement before it writes the usage
 * record to the payment provider, and gives them back in one when the
 * provider refuses it. Here: what each statement checks and writes, the
 * parameters each is run with, and how the answer is read. They run
 * against Postgres in TelemetryUsageClaimPostgres.test.ts.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12373000-0000-4000-8000-0000000000d1",
);
const REPORT_ID: ObjectID = new ObjectID(
  "12373000-0000-4000-8000-0000000000d2",
);
const NOW: Date = new Date("2026-10-23T08:00:00.000Z");
const ROW_IDS: Array<ObjectID> = [
  new ObjectID("12373ccc-0000-4000-8000-000000000001"),
  new ObjectID("12373ccc-0000-4000-8000-000000000002"),
];

let query: jest.Mock;

beforeEach(() => {
  query = jest.fn();
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);
  jest
    .spyOn(TelemetryUsageBillingService, "getRepository")
    .mockReturnValue({ manager: { query: query } } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the claim", () => {
  test("checks and writes in one statement: unreported, costing something, live rows of the project, of the ids named", () => {
    const statement: string = CLAIM_UNREPORTED_USAGE_STATEMENT;

    // What it writes.
    expect(statement).toContain('"isReportedToBillingProvider" = true');
    expect(statement).toContain('"reportedToBillingProviderAt" = $1');
    expect(statement).toContain('"billingReportId" = $2');
    expect(statement).toContain('"updatedAt" = $1');
    // Which rows: none another report holds, none free, none deleted.
    expect(statement).toContain('"_id" = ANY($3::uuid[])');
    expect(statement).toContain('"projectId" = $4');
    expect(statement).toContain('"isReportedToBillingProvider" = false');
    expect(statement).toContain('"totalCostInUSD" > 0');
    expect(statement).toContain('"deletedAt" IS NULL');
    // Answered as the rows it wrote, and nothing else.
    expect(statement).toMatch(
      /^WITH "claimed" AS \(UPDATE "TelemetryUsageBilling" SET .* RETURNING "_id", "totalCostInUSD"\) SELECT "_id"::text AS "_id", "totalCostInUSD"::text AS "totalCostInUSD" FROM "claimed"$/,
    );
  });

  test("is run once, however many rows, with the time, the report, the ids and the project", async () => {
    query.mockResolvedValue([]);

    await TelemetryUsageBillingService.claimUnreportedUsageBilling({
      projectId: PROJECT_ID,
      ids: ROW_IDS,
      billingReportId: REPORT_ID,
    });

    expect(query).toHaveBeenCalledTimes(1);
    expect(query).toHaveBeenCalledWith(CLAIM_UNREPORTED_USAGE_STATEMENT, [
      NOW,
      REPORT_ID.toString(),
      ROW_IDS.map((id: ObjectID): string => {
        return id.toString();
      }),
      PROJECT_ID.toString(),
    ]);
  });

  test("answers each row it claimed with its cost, as a number", async () => {
    query.mockResolvedValue([
      { _id: ROW_IDS[0]!.toString(), totalCostInUSD: "1.2500000000" },
      { _id: ROW_IDS[1]!.toString(), totalCostInUSD: "0.0001" },
    ]);

    const claimed: Array<ClaimedUsageBilling> =
      await TelemetryUsageBillingService.claimUnreportedUsageBilling({
        projectId: PROJECT_ID,
        ids: ROW_IDS,
        billingReportId: REPORT_ID,
      });

    expect(
      claimed.map((row: ClaimedUsageBilling) => {
        return { id: row.id.toString(), cost: row.totalCostInUSD };
      }),
    ).toEqual([
      { id: ROW_IDS[0]!.toString(), cost: 1.25 },
      { id: ROW_IDS[1]!.toString(), cost: 0.0001 },
    ]);
    expect(claimed[0]!.id).toBeInstanceOf(ObjectID);
  });

  test("reads a cost that is no number as nothing to charge", async () => {
    query.mockResolvedValue([
      { _id: ROW_IDS[0]!.toString(), totalCostInUSD: null },
      { _id: ROW_IDS[1]!.toString(), totalCostInUSD: "NaN" },
    ]);

    const claimed: Array<ClaimedUsageBilling> =
      await TelemetryUsageBillingService.claimUnreportedUsageBilling({
        projectId: PROJECT_ID,
        ids: ROW_IDS,
        billingReportId: REPORT_ID,
      });

    expect(
      claimed.map((row: ClaimedUsageBilling): number => {
        return row.totalCostInUSD;
      }),
    ).toEqual([0, 0]);
  });

  /*
   * A marketplace usage report claims its rows in the transaction that
   * writes the report, so the two commit together or not at all (#12575).
   */
  test("runs in the transaction it is given, and not on the pool", async () => {
    const transactionQuery: jest.Mock = jest
      .fn()
      .mockResolvedValue([
        { _id: ROW_IDS[0]!.toString(), totalCostInUSD: "0.5" },
      ]);

    const claimed: Array<ClaimedUsageBilling> =
      await TelemetryUsageBillingService.claimUnreportedUsageBilling({
        projectId: PROJECT_ID,
        ids: ROW_IDS,
        billingReportId: REPORT_ID,
        manager: { query: transactionQuery } as unknown as EntityManager,
      });

    expect(transactionQuery).toHaveBeenCalledTimes(1);
    expect(transactionQuery).toHaveBeenCalledWith(
      CLAIM_UNREPORTED_USAGE_STATEMENT,
      [
        NOW,
        REPORT_ID.toString(),
        ROW_IDS.map((id: ObjectID): string => {
          return id.toString();
        }),
        PROJECT_ID.toString(),
      ],
    );
    expect(query).not.toHaveBeenCalled();
    expect(claimed).toHaveLength(1);
    expect(claimed[0]!.totalCostInUSD).toBe(0.5);
  });

  test("claims nothing, and runs nothing, for no ids", async () => {
    expect(
      await TelemetryUsageBillingService.claimUnreportedUsageBilling({
        projectId: PROJECT_ID,
        ids: [],
        billingReportId: REPORT_ID,
      }),
    ).toEqual([]);
    expect(query).not.toHaveBeenCalled();
  });

  test("reads an answer that is no list as no rows claimed", async () => {
    query.mockResolvedValue(undefined);

    expect(
      await TelemetryUsageBillingService.claimUnreportedUsageBilling({
        projectId: PROJECT_ID,
        ids: ROW_IDS,
        billingReportId: REPORT_ID,
      }),
    ).toEqual([]);
  });

  test("lets a failure through: the report writes nothing then", async () => {
    query.mockRejectedValue(new Error("Connection terminated"));

    await expect(
      TelemetryUsageBillingService.claimUnreportedUsageBilling({
        projectId: PROJECT_ID,
        ids: ROW_IDS,
        billingReportId: REPORT_ID,
      }),
    ).rejects.toThrow("Connection terminated");
  });
});

describe("the give-back", () => {
  test("gives back only the rows this report holds, of the ids named, in the project", () => {
    const statement: string = RELEASE_CLAIMED_USAGE_STATEMENT;

    expect(statement).toContain('"isReportedToBillingProvider" = false');
    expect(statement).toContain('"reportedToBillingProviderAt" = NULL');
    expect(statement).toContain('"billingReportId" = NULL');
    expect(statement).toContain('"updatedAt" = $1');
    expect(statement).toContain('"_id" = ANY($3::uuid[])');
    expect(statement).toContain('"projectId" = $4');
    expect(statement).toContain('"billingReportId" = $2');
    expect(statement).toContain('"isReportedToBillingProvider" = true');
    expect(statement).toMatch(
      /^WITH "released" AS \(UPDATE "TelemetryUsageBilling" SET .* RETURNING "_id"\) SELECT "_id"::text AS "_id" FROM "released"$/,
    );
  });

  test("is run once with the time, the report, the ids and the project, and answers how many it gave back", async () => {
    query.mockResolvedValue([
      { _id: ROW_IDS[0]!.toString() },
      { _id: ROW_IDS[1]!.toString() },
    ]);

    expect(
      await TelemetryUsageBillingService.releaseClaimedUsageBilling({
        projectId: PROJECT_ID,
        ids: ROW_IDS,
        billingReportId: REPORT_ID,
      }),
    ).toBe(2);

    expect(query).toHaveBeenCalledTimes(1);
    expect(query).toHaveBeenCalledWith(RELEASE_CLAIMED_USAGE_STATEMENT, [
      NOW,
      REPORT_ID.toString(),
      ROW_IDS.map((id: ObjectID): string => {
        return id.toString();
      }),
      PROJECT_ID.toString(),
    ]);
  });

  test("gives back nothing, and runs nothing, for no ids", async () => {
    expect(
      await TelemetryUsageBillingService.releaseClaimedUsageBilling({
        projectId: PROJECT_ID,
        ids: [],
        billingReportId: REPORT_ID,
      }),
    ).toBe(0);
    expect(query).not.toHaveBeenCalled();
  });
});
