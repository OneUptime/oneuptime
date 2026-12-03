// The plans first: TelemetryMeteredPlan's module is part of their import cycle.
import { LogDataIngestMeteredPlan } from "../../../../Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import TelemetryMeteredPlan from "../../../../Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan";
import BillingService from "../../../../Server/Services/BillingService";
import PayAsYouGoBillingService from "../../../../Server/Services/PayAsYouGoBillingService";
import ProjectService from "../../../../Server/Services/ProjectService";
import TelemetryUsageBillingService from "../../../../Server/Services/TelemetryUsageBillingService";
import { MeteredReportAuthorization } from "../../../../Server/Types/Billing/MeteredReportAuthorization";
import logger from "../../../../Server/Utils/Logger";
import Project from "../../../../Models/DatabaseModels/Project";
import TelemetryUsageBilling from "../../../../Models/DatabaseModels/TelemetryUsageBilling";
import Decimal from "../../../../Types/Decimal";
import UsageWriteOutcomeUnknownException from "../../../../Types/Exception/UsageWriteOutcomeUnknownException";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../../Types/ObjectID";
import {
  ClaimableUsageRow,
  UsageClaimFakes,
  installUsageClaimFakes,
} from "../../Services/TelemetryUsageStagingFakes";
import { getJestSpyOn } from "../../../Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

jest.mock("../../../../Server/Services/BillingService", () => {
  return {
    __esModule: true,
    default: {
      addOrUpdateMeteredPricingOnSubscription: jest.fn(),
      getMeteredPlanPriceId: jest.fn(),
      hasMeteredPlanPriceId: jest.fn(),
    },
  };
});
jest.mock("../../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneById: jest.fn() },
  };
});

/*
 * A DAY'S USAGE, CHARGED ONCE (#12373).
 *
 * The daily report used to write the usage record to the payment provider
 * first, and only then mark each row reported - a read, a permission check
 * and an UPDATE a row. A crash, a deploy or a lost connection part way
 * through left rows unmarked that the provider had already counted, and
 * the next report charged them again.
 *
 * Now a report claims its rows in one statement before it writes, under a
 * new report id that is also the usage record's idempotency key. These run
 * the real report over rows kept in memory, claimed and given back as the
 * two statements do (the statements themselves run against Postgres in
 * TelemetryUsageClaimPostgres.test.ts), and show that every row is charged
 * once:
 *
 *   - a report charges its rows under one key, and the next charges none;
 *   - a report whose claim fails writes nothing, and the rows wait for the
 *     next one;
 *   - a write the provider may have counted keeps its rows claimed, under
 *     the key that finds the record there;
 *   - a write the provider refused gives the rows back, and the next report
 *     charges them, under a key of its own;
 *   - a give-back that fails leaves the rows claimed, never charged twice;
 *   - two reports at once charge each row once.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12373000-0000-4000-8000-0000000000c1",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12373000-0000-4000-8000-0000000000c2",
);

interface UsageRow extends ClaimableUsageRow {
  productType: ProductType;
}

let rows: Array<UsageRow>;
let write: jest.SpyInstance;
let claimFakes: UsageClaimFakes;
let loggedErrors: Array<string>;
let nextRowNumber: number;

function addRow(data: {
  costInUSD: number;
  projectId?: ObjectID;
  productType?: ProductType;
  isReported?: boolean;
}): UsageRow {
  const row: UsageRow = {
    _id: `12373bbb-0000-4000-8000-${String(++nextRowNumber).padStart(12, "0")}`,
    projectId: (data.projectId || PROJECT_ID).toString(),
    productType: data.productType || ProductType.Logs,
    isReportedToBillingProvider: Boolean(data.isReported),
    totalCostInUSD: data.costInUSD,
  };

  rows.push(row);

  return row;
}

function authorizationFor(projectId: ObjectID): MeteredReportAuthorization {
  const decidedAt: number = Date.now();

  return {
    projectId: projectId.toString(),
    decidedAt: decidedAt,
    liveAuthorization: {
      projectId: projectId.toString(),
      decidedAt: decidedAt,
    } as MeteredReportAuthorization["liveAuthorization"],
    telemetryBillingStartsAt: undefined,
  };
}

// The cents each write charged, and the idempotency key it was written under.
function writes(): Array<{ cents: number; key: string }> {
  return write.mock.calls.map((call: Array<unknown>) => {
    return {
      cents: call[2] as number,
      key: (call[3] as { idempotencyKey: string }).idempotencyKey,
    };
  });
}

async function report(projectId?: ObjectID): Promise<void> {
  await (
    LogDataIngestMeteredPlan as TelemetryMeteredPlan
  ).reportQuantityToBillingProvider(projectId || PROJECT_ID, {});
}

beforeEach(() => {
  jest.clearAllMocks();
  rows = [];
  nextRowNumber = 0;
  loggedErrors = [];

  getJestSpyOn(
    PayAsYouGoBillingService,
    "authorizeMeteredReport",
  ).mockImplementation((async (
    projectId: ObjectID,
  ): Promise<MeteredReportAuthorization> => {
    return authorizationFor(projectId);
  }) as never);
  getJestSpyOn(BillingService, "hasMeteredPlanPriceId").mockReturnValue(true);
  write = getJestSpyOn(
    BillingService,
    "addOrUpdateMeteredPricingOnSubscription",
  ).mockResolvedValue(undefined);
  getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
    Object.assign(new Project(), {
      paymentProviderMeteredSubscriptionId: "sub_metered",
      paymentProviderPlanId: "plan_growth",
    }),
  );

  // Staging is not what this is about: the rows are there already.
  getJestSpyOn(
    TelemetryUsageBillingService,
    "stageUnstagedTelemetryUsageForProject",
  ).mockResolvedValue(undefined);
  getJestSpyOn(
    TelemetryUsageBillingService,
    "waiveUnreportedUsageBilling",
  ).mockResolvedValue(undefined);

  // What the report reads: the project's unreported rows of the product that cost something.
  getJestSpyOn(
    TelemetryUsageBillingService,
    "getUnreportedUsageBilling",
  ).mockImplementation((async (data: {
    projectId: ObjectID;
    productType: ProductType;
  }): Promise<Array<TelemetryUsageBilling>> => {
    return rows
      .filter((row: UsageRow): boolean => {
        return (
          row.projectId.toString() === data.projectId.toString() &&
          row.productType === data.productType &&
          !row.isReportedToBillingProvider &&
          Number(row.totalCostInUSD) > 0
        );
      })
      .map((row: UsageRow): TelemetryUsageBilling => {
        return Object.assign(new TelemetryUsageBilling(), {
          id: new ObjectID(row._id),
          totalCostInUSD: new Decimal(Number(row.totalCostInUSD)),
        });
      });
  }) as never);

  claimFakes = installUsageClaimFakes((): Array<ClaimableUsageRow> => {
    return rows;
  });

  jest.spyOn(logger, "error").mockImplementation(((message: unknown) => {
    loggedErrors.push(String(message));
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a usage report claims its rows before it writes", () => {
  it("charges the rows once, under the report's id as the record's idempotency key", async () => {
    const first: UsageRow = addRow({ costInUSD: 1.25 });
    const second: UsageRow = addRow({ costInUSD: 2.5 });

    await report();

    expect(writes()).toEqual([{ cents: 375, key: expect.any(String) }]);
    const key: string = writes()[0]!.key;

    // Claimed before the write: the key is the report the rows hold.
    expect(claimFakes.claim.mock.invocationCallOrder[0]).toBeLessThan(
      write.mock.invocationCallOrder[0]!,
    );
    for (const row of [first, second]) {
      expect(row.isReportedToBillingProvider).toBe(true);
      expect(row.billingReportId).toBe(key);
      expect(row.reportedToBillingProviderAt).toBeInstanceOf(Date);
    }

    // The next day's report finds nothing left to charge.
    await report();
    expect(write).toHaveBeenCalledTimes(1);
  });

  /*
   * The issue's crash: the usage record reaches the provider, which counts
   * it, and the process dies - a deploy, an OOM kill - before anything after
   * the write runs. The dead run is one whose write never settles. Charged
   * first and marked after, its rows were still unreported, and the next
   * run charged them again.
   */
  it("a run that dies once the provider counted its record leaves nothing for the next run to charge", async () => {
    const row: UsageRow = addRow({ costInUSD: 2 });
    let reachedTheProvider: () => void = (): void => {};
    const reached: Promise<void> = new Promise<void>((resolve: () => void) => {
      reachedTheProvider = resolve;
    });

    write.mockImplementationOnce((): Promise<never> => {
      reachedTheProvider();
      // The process died here: nothing after the write ever runs.
      return new Promise<never>((): void => {});
    });

    void report();
    await reached;

    // The server comes back, and the next run reports.
    await report();

    expect(write).toHaveBeenCalledTimes(1);
    expect(row.isReportedToBillingProvider).toBe(true);
    expect(row.billingReportId).toBe(writes()[0]!.key);
  });

  it("claims only the project's unreported rows of the product that cost something", async () => {
    const owed: UsageRow = addRow({ costInUSD: 3 });
    const free: UsageRow = addRow({ costInUSD: 0 });
    const reported: UsageRow = addRow({ costInUSD: 4, isReported: true });
    const otherProduct: UsageRow = addRow({
      costInUSD: 5,
      productType: ProductType.Traces,
    });
    const otherProject: UsageRow = addRow({
      costInUSD: 6,
      projectId: OTHER_PROJECT_ID,
    });

    await report();

    expect(writes()).toEqual([{ cents: 300, key: expect.any(String) }]);
    expect(owed.billingReportId).toBe(writes()[0]!.key);
    for (const row of [free, otherProduct, otherProject]) {
      expect(row.isReportedToBillingProvider).toBe(false);
      expect(row.billingReportId).toBeUndefined();
    }
    expect(reported.billingReportId).toBeUndefined();
  });

  it("leaves usage under a dollar for a later report, unclaimed", async () => {
    const row: UsageRow = addRow({ costInUSD: 0.99 });

    await report();

    expect(write).not.toHaveBeenCalled();
    expect(claimFakes.claim).not.toHaveBeenCalled();
    expect(row.isReportedToBillingProvider).toBe(false);
  });

  it("writes nothing when its claim fails, and the next report charges the rows once", async () => {
    const row: UsageRow = addRow({ costInUSD: 2 });
    claimFakes.claim.mockRejectedValueOnce(
      new Error("Connection terminated unexpectedly") as never,
    );

    await expect(report()).rejects.toThrow(
      "Connection terminated unexpectedly",
    );
    expect(write).not.toHaveBeenCalled();
    expect(row.isReportedToBillingProvider).toBe(false);

    await report();
    expect(writes()).toEqual([{ cents: 200, key: expect.any(String) }]);
    expect(row.billingReportId).toBe(writes()[0]!.key);
  });

  it("keeps the rows claimed when the provider may have counted the write, and never charges them again", async () => {
    const row: UsageRow = addRow({ costInUSD: 2 });
    write.mockRejectedValueOnce(
      new UsageWriteOutcomeUnknownException("socket hang up"),
    );

    await expect(report()).rejects.toThrow("socket hang up");

    const key: string = writes()[0]!.key;
    expect(row.isReportedToBillingProvider).toBe(true);
    expect(row.billingReportId).toBe(key);
    expect(claimFakes.release).not.toHaveBeenCalled();
    // Said where to look: the report id is the record's idempotency key.
    expect(
      loggedErrors.some((message: string): boolean => {
        return message.includes(key) && message.includes("200 cents");
      }),
    ).toBe(true);

    // The next report: nothing to charge.
    await report();
    expect(write).toHaveBeenCalledTimes(1);
  });

  it("tells an outcome not known by its mark, as another copy of the module makes it", async () => {
    const row: UsageRow = addRow({ costInUSD: 2 });
    write.mockRejectedValueOnce(
      Object.assign(new Error("Request timed out"), {
        isUsageWriteOutcomeUnknown: true,
      }),
    );

    await expect(report()).rejects.toThrow("Request timed out");
    expect(row.isReportedToBillingProvider).toBe(true);
    expect(claimFakes.release).not.toHaveBeenCalled();
  });

  it("gives the rows back when the provider refused the write, and the next report charges them under a key of its own", async () => {
    const row: UsageRow = addRow({ costInUSD: 2 });
    write.mockRejectedValueOnce(
      Object.assign(new Error("Your card was declined."), { statusCode: 402 }),
    );

    await expect(report()).rejects.toThrow("Your card was declined.");
    expect(claimFakes.release).toHaveBeenCalledTimes(1);
    expect(row.isReportedToBillingProvider).toBe(false);
    expect(row.billingReportId).toBeUndefined();
    expect(row.reportedToBillingProviderAt).toBeUndefined();

    await report();

    expect(write).toHaveBeenCalledTimes(2);
    const [refused, charged] = writes();
    expect(charged!.cents).toBe(200);
    expect(charged!.key).not.toBe(refused!.key);
    expect(row.isReportedToBillingProvider).toBe(true);
    expect(row.billingReportId).toBe(charged!.key);
  });

  it("leaves the rows claimed, uncharged, when giving them back fails, and reports the provider's refusal", async () => {
    const row: UsageRow = addRow({ costInUSD: 2 });
    write.mockRejectedValueOnce(new Error("No such subscription"));
    claimFakes.release.mockRejectedValueOnce(
      new Error("Connection terminated") as never,
    );

    await expect(report()).rejects.toThrow("No such subscription");

    const key: string = writes()[0]!.key;
    expect(row.isReportedToBillingProvider).toBe(true);
    expect(row.billingReportId).toBe(key);
    expect(
      loggedErrors.some((message: string): boolean => {
        return message.includes(key) && message.includes("given back by hand");
      }),
    ).toBe(true);
  });

  it("charges each row once when two reports run at once", async () => {
    for (let index: number = 0; index < 20; index++) {
      addRow({ costInUSD: 0.5 });
    }

    // The daily report, and a plan change, which reports every plan at once.
    await Promise.all([report(), report()]);

    expect(
      writes().reduce((total: number, each: { cents: number }): number => {
        return total + each.cents;
      }, 0),
    ).toBe(1000);
    expect(write).toHaveBeenCalledTimes(1);
    expect(
      new Set(
        rows.map((row: UsageRow): string | undefined => {
          return row.billingReportId;
        }),
      ),
    ).toEqual(new Set([writes()[0]!.key]));
  });

  it("charges only what it claimed when another report took some of the rows first", async () => {
    const takenFirst: UsageRow = addRow({ costInUSD: 4 });
    const left: UsageRow = addRow({ costInUSD: 1.5 });

    // Between this report's read and its claim, another claims the first row.
    claimFakes.claim.mockImplementationOnce((async (data: {
      projectId: ObjectID;
      ids: Array<ObjectID>;
      billingReportId: ObjectID;
    }) => {
      takenFirst.isReportedToBillingProvider = true;
      takenFirst.billingReportId = "another-report";
      left.isReportedToBillingProvider = true;
      left.billingReportId = data.billingReportId.toString();

      return [{ id: new ObjectID(left._id), totalCostInUSD: 1.5 }];
    }) as never);

    await report();

    expect(writes()).toEqual([{ cents: 150, key: expect.any(String) }]);
    expect(takenFirst.billingReportId).toBe("another-report");
  });
});
