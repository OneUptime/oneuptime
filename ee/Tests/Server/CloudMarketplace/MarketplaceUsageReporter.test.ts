import MarketplaceCharge from "Common/Models/DatabaseModels/MarketplaceCharge";
import MarketplaceSubscription from "Common/Models/DatabaseModels/MarketplaceSubscription";
import MarketplaceUsageReport from "Common/Models/DatabaseModels/MarketplaceUsageReport";
import Project from "Common/Models/DatabaseModels/Project";
import TelemetryUsageBilling from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import ProjectBalanceType from "Common/Types/Billing/ProjectBalanceType";
import OneUptimeDate from "Common/Types/Date";
import Decimal from "Common/Types/Decimal";
import CloudMarketplace from "Common/Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus from "Common/Types/Marketplace/MarketplaceSubscriptionStatus";
import MarketplaceUsageReportStatus from "Common/Types/Marketplace/MarketplaceUsageReportStatus";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import RecordActorType from "Common/Types/Database/RecordActor";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import Semaphore, {
  SemaphoreLockTimeoutError,
} from "Common/Server/Infrastructure/Semaphore";
import MarketplaceChargeService, {
  ClaimedMarketplaceCharge,
} from "Common/Server/Services/MarketplaceChargeService";
import MarketplaceSubscriptionService from "Common/Server/Services/MarketplaceSubscriptionService";
import MarketplacePurchases from "../../../Server/CloudMarketplace/MarketplacePurchases";
import MarketplaceUsageReportService from "Common/Server/Services/MarketplaceUsageReportService";
import ProjectService from "Common/Server/Services/ProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
} from "Common/Server/Services/TelemetryUsageBillingService";
import AwsMarketplaceAdapter from "../../../Server/CloudMarketplace/AWS/AwsMarketplaceAdapter";
import AwsMarketplaceAPI from "../../../Server/CloudMarketplace/AWS/AwsMarketplaceAPI";
import AzureMarketplaceAdapter from "../../../Server/CloudMarketplace/Azure/AzureMarketplaceAdapter";
import AzureMarketplaceAPI, {
  AzureUsageEvent,
  AzureUsageEventResult,
} from "../../../Server/CloudMarketplace/Azure/AzureMarketplaceAPI";
import MarketplaceAdapter, {
  MarketplaceUsageRecord,
} from "../../../Server/CloudMarketplace/MarketplaceAdapter";
import MarketplaceAdapters from "../../../Server/CloudMarketplace/MarketplaceAdapters";
import MarketplaceUsageCalculator from "../../../Server/CloudMarketplace/MarketplaceUsageCalculator";
import MarketplaceUsageReporter, {
  MarketplaceUsageRunResult,
} from "../../../Server/CloudMarketplace/MarketplaceUsageReporter";
import RunLockUnavailableError from "App/FeatureSet/Workers/Utils/RunLockUnavailableError";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { JOB_ROTATION_CURSOR_NAMESPACE } from "Common/Server/Utils/JobRotation";
import logger from "Common/Server/Utils/Logger";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import { EntityManager } from "Common/Server/Services/DatabaseService";

/*
 * The hourly usage report: each linked, active purchase's last whole hour
 * is priced, written down as a report, and only then sent - so a send that
 * fails is sent again as exactly the same record, and the marketplace counts
 * it once. A report the marketplace will not take any more is marked Failed:
 * revenue someone has to look at.
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    ...jest.requireActual("Common/Server/EnvironmentConfig"),
    getAllEnvVars: (): Record<string, string> => {
      return {
        SUBSCRIPTION_PLAN_FREE: "Free,free_monthly,free_yearly,0,0,1,0",
        SUBSCRIPTION_PLAN_GROWTH:
          "Growth,growth_monthly,growth_yearly,22,240,2,14",
        SUBSCRIPTION_PLAN_ENTERPRISE:
          "Enterprise,enterprise_monthly,enterprise_yearly,-1,-1,4,0",
      };
    },
  };
});

jest.mock("Common/Server/Infrastructure/Semaphore", () => {
  return {
    __esModule: true,
    default: { lock: jest.fn(), release: jest.fn() },
    SemaphoreLockTimeoutError: class extends Error {},
  };
});

jest.mock("Common/Server/Services/MarketplaceSubscriptionService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findPurchaseById: jest.fn(),
      updateOneById: jest.fn(),
      moveUsageReportedUntil: jest.fn(),
      getPurchaseSelect: jest.fn().mockReturnValue({ _id: true }),
    },
  };
});

jest.mock("../../../Server/CloudMarketplace/MarketplacePurchases", () => {
  return {
    __esModule: true,
    default: {
      updatePurchase: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MarketplaceChargeService", () => {
  return {
    __esModule: true,
    default: {
      findUnbilled: jest.fn(),
      claimUnbilled: jest.fn(),
      updateOneById: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MarketplaceUsageReportService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      createMany: jest.fn(),
      executeTransaction: jest.fn(),
      updateOneById: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneById: jest.fn() },
  };
});

jest.mock("Common/Server/Services/TeamMemberService", () => {
  return {
    __esModule: true,
    default: { getUniqueTeamMemberCountInProject: jest.fn() },
  };
});

jest.mock("Common/Server/Services/TelemetryUsageBillingService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      claimUnreportedUsageBilling: jest.fn(),
      updateOneById: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Billing/ActiveMonitorLimit", () => {
  return {
    __esModule: true,
    default: { refreshCount: jest.fn() },
  };
});

const mocked: (fn: unknown) => jest.Mock = (fn: unknown): jest.Mock => {
  return fn as jest.Mock;
};

// 10:05 on 16 October 2026: the 09:00-10:00 hour is the one to report.
const NOW: Date = new Date("2026-10-16T10:05:00.000Z");
const HOUR_START: Date = new Date("2026-10-16T10:00:00.000Z");
const LAST_REPORTED: Date = new Date("2026-10-16T09:00:00.000Z");
const PROJECT_ID: ObjectID = ObjectID.generate();

// Partial<T> under exactOptionalPropertyTypes forbids an explicit undefined.
type SubscriptionOverrides = {
  [K in keyof MarketplaceSubscription]?: MarketplaceSubscription[K] | undefined;
};

const purchaseRow: (
  overrides?: SubscriptionOverrides,
) => MarketplaceSubscription = (
  overrides?: SubscriptionOverrides,
): MarketplaceSubscription => {
  return Object.assign(new MarketplaceSubscription(), {
    _id: ObjectID.generate().toString(),
    marketplace: CloudMarketplace.GoogleCloud,
    externalSubscriptionId: "acct-1",
    status: MarketplaceSubscriptionStatus.Active,
    projectId: PROJECT_ID,
    isUsageMetered: true,
    linkedAt: new Date("2026-10-01T00:00:00.000Z"),
    usageReportedUntil: LAST_REPORTED,
    unreportedUsageInUSD: new Decimal(0.004),
    ...overrides,
  });
};

/*
 * What the database holds of each telemetry row and top-up a test makes, by
 * id: what a claim of it answers.
 */
const costOfRow: Map<string, number> = new Map();
const chargeById: Map<string, ClaimedMarketplaceCharge> = new Map();

// The transaction the report is claimed and written in.
const TRANSACTION: EntityManager = {
  name: "the report's transaction",
} as unknown as EntityManager;

const telemetryRow: (cost: number, day?: string) => TelemetryUsageBilling = (
  cost: number,
  day?: string,
): TelemetryUsageBilling => {
  const row: TelemetryUsageBilling = Object.assign(
    new TelemetryUsageBilling(),
    {
      _id: ObjectID.generate().toString(),
      day: day || "Oct 15, 2026",
    },
  );
  costOfRow.set(row.id!.toString(), cost);
  return row;
};

const balanceCharge: (
  balanceType: ProjectBalanceType,
  amountInUSD: number,
) => MarketplaceCharge = (
  balanceType: ProjectBalanceType,
  amountInUSD: number,
): MarketplaceCharge => {
  const charge: MarketplaceCharge = Object.assign(new MarketplaceCharge(), {
    _id: ObjectID.generate().toString(),
    balanceType: balanceType,
    amountInUSD: new Decimal(amountInUSD),
    isAutomatic: false,
  });
  chargeById.set(charge.id!.toString(), {
    id: charge.id!,
    balanceType: balanceType,
    amountInUSD: amountInUSD,
  });
  return charge;
};

// The ids a claim was asked for, as strings.
const idsOf: (call: Array<unknown> | undefined) => Array<string> = (
  call: Array<unknown> | undefined,
): Array<string> => {
  return ((call?.[0] as { ids: Array<ObjectID> }).ids || []).map(
    (id: ObjectID): string => {
      return id.toString();
    },
  );
};

// The report the reporter wrote: the one item of its one insert.
const writtenReport: () => MarketplaceUsageReport =
  (): MarketplaceUsageReport => {
    expect(MarketplaceUsageReportService.createMany).toHaveBeenCalledTimes(1);

    const insert: { items: Array<MarketplaceUsageReport> } = mocked(
      MarketplaceUsageReportService.createMany,
    ).mock.calls[0]![0] as { items: Array<MarketplaceUsageReport> };

    expect(insert.items).toHaveLength(1);

    return insert.items[0]!;
  };

const pendingReport: (
  overrides?: Partial<MarketplaceUsageReport>,
) => MarketplaceUsageReport = (
  overrides?: Partial<MarketplaceUsageReport>,
): MarketplaceUsageReport => {
  return Object.assign(new MarketplaceUsageReport(), {
    _id: ObjectID.generate().toString(),
    projectId: PROJECT_ID,
    periodStart: new Date("2026-10-16T08:00:00.000Z"),
    periodEnd: new Date("2026-10-16T09:00:00.000Z"),
    quantity: 40,
    attempts: 1,
    status: MarketplaceUsageReportStatus.Pending,
    ...overrides,
  });
};

// Every update the reporter made to a report, by report ID.
const reportUpdates: () => Array<{
  id: string;
  data: Record<string, unknown>;
}> = (): Array<{ id: string; data: Record<string, unknown> }> => {
  return mocked(MarketplaceUsageReportService.updateOneById).mock.calls.map(
    (call: Array<unknown>) => {
      const argument: { id: ObjectID; data: Record<string, unknown> } =
        call[0] as { id: ObjectID; data: Record<string, unknown> };
      return { id: argument.id.toString(), data: argument.data };
    },
  );
};

describe("MarketplaceUsageReporter", () => {
  let adapter: {
    marketplace: CloudMarketplace;
    isConfigured: jest.Mock;
    activate: jest.Mock;
    fetchStatus: jest.Mock;
    reportUsage: jest.Mock;
  };
  let purchase: MarketplaceSubscription;

  beforeEach(() => {
    jest.clearAllMocks();
    jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
      return new Date(NOW.getTime());
    });

    adapter = {
      marketplace: CloudMarketplace.GoogleCloud,
      isConfigured: jest.fn().mockReturnValue(true),
      activate: jest.fn(),
      fetchStatus: jest.fn(),
      reportUsage: jest.fn().mockResolvedValue({
        outcome: "accepted",
        externalReportId: "external-1",
      }),
    };
    MarketplaceAdapters.set(
      CloudMarketplace.GoogleCloud,
      adapter as unknown as MarketplaceAdapter,
    );

    purchase = purchaseRow();

    mocked(Semaphore.lock).mockResolvedValue({ key: "lock" });
    mocked(MarketplaceSubscriptionService.findPurchaseById).mockImplementation(
      async (): Promise<MarketplaceSubscription> => {
        return purchase;
      },
    );
    mocked(MarketplaceUsageReportService.findBy).mockResolvedValue([]);
    // The report's claims and its insert run in the transaction given here.
    mocked(MarketplaceUsageReportService.executeTransaction).mockImplementation(
      async (
        run: (manager: EntityManager) => Promise<unknown>,
      ): Promise<unknown> => {
        return await run(TRANSACTION);
      },
    );
    // As the database does: a report keeps the id the reporter gave it.
    mocked(MarketplaceUsageReportService.createMany).mockImplementation(
      async (data: {
        items: Array<MarketplaceUsageReport>;
      }): Promise<Array<MarketplaceUsageReport>> => {
        return data.items;
      },
    );
    // A claim takes every row and top-up it names, nobody else having them.
    mocked(
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
    ).mockImplementation(
      async (data: {
        ids: Array<ObjectID>;
      }): Promise<Array<ClaimedUsageBilling>> => {
        return data.ids.map((id: ObjectID): ClaimedUsageBilling => {
          return { id: id, totalCostInUSD: costOfRow.get(id.toString())! };
        });
      },
    );
    mocked(MarketplaceChargeService.claimUnbilled).mockImplementation(
      async (data: {
        ids: Array<ObjectID>;
      }): Promise<Array<ClaimedMarketplaceCharge>> => {
        return data.ids.map((id: ObjectID): ClaimedMarketplaceCharge => {
          return chargeById.get(id.toString())!;
        });
      },
    );
    mocked(
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    ).mockResolvedValue(undefined);
    mocked(MarketplaceChargeService.findUnbilled).mockResolvedValue([]);
    mocked(ProjectService.findOneById).mockResolvedValue(
      Object.assign(new Project(), {
        _id: PROJECT_ID.toString(),
        paymentProviderPlanId: "growth_monthly",
        trialEndsAt: null,
        currentActiveMonitorsCount: 3,
      }),
    );
    mocked(
      TeamMemberService.getUniqueTeamMemberCountInProject,
    ).mockResolvedValue(10);
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([
      telemetryRow(1.25),
      telemetryRow(0.5),
    ]);
  });

  afterEach(() => {
    MarketplaceAdapters.set(CloudMarketplace.GoogleCloud, null);
    jest.restoreAllMocks();
  });

  it("prices the last whole hour, writes it down, then sends it", async () => {
    await MarketplaceUsageReporter.reportForPurchase(purchase);

    const expected: number = MarketplaceUsageCalculator.calculate({
      periodStart: LAST_REPORTED,
      periodEnd: HOUR_START,
      seats: 10,
      seatPricePerMonthInUSD: 22,
      trialEndsAt: null,
      activeMonitors: 3,
      activeMonitorPricePerMonthInUSD: 1,
      telemetryInUSD: 1.75,
      carriedInUSD: 0.004,
    }).quantity;

    expect(expected).toBeGreaterThan(175);

    const written: MarketplaceUsageReport = writtenReport();

    expect(written).toMatchObject({
      marketplaceSubscriptionId: purchase.id,
      projectId: PROJECT_ID,
      marketplace: CloudMarketplace.GoogleCloud,
      periodStart: LAST_REPORTED,
      periodEnd: HOUR_START,
      quantity: expected,
      status: MarketplaceUsageReportStatus.Pending,
    });

    // Sent after it was written, as the record the marketplace dedupes on.
    const sent: MarketplaceUsageRecord = adapter.reportUsage.mock
      .calls[0]![1] as MarketplaceUsageRecord;
    expect(sent).toEqual({
      reportId: written.id!.toString(),
      quantity: expected,
      periodStart: LAST_REPORTED,
      periodEnd: HOUR_START,
      projectId: PROJECT_ID.toString(),
    });
    expect(
      mocked(MarketplaceUsageReportService.createMany).mock
        .invocationCallOrder[0]!,
    ).toBeLessThan(adapter.reportUsage.mock.invocationCallOrder[0]!);

    expect(reportUpdates()).toEqual([
      {
        id: written.id!.toString(),
        data: expect.objectContaining({
          status: MarketplaceUsageReportStatus.Reported,
          externalReportId: "external-1",
          attempts: 1,
        }),
      },
    ]);
  });

  /*
   * Issue #6356: a Traces row records how much of it was exceptions, for the
   * usage pages to show apart. The hourly report reads each owed row's cost
   * and nothing else, so a Traces row is billed exactly what it cost - its
   * spans and exceptions together - and the exceptions never on their own.
   */
  it("bills a traces row by its cost alone, whatever part of it was exceptions", async () => {
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([
      Object.assign(telemetryRow(1.25), {
        productType: ProductType.Traces,
        dataIngestedInGB: new Decimal(50),
        exceptionDataIngestedInGB: new Decimal(40),
      }),
      Object.assign(telemetryRow(0.5), {
        productType: ProductType.Traces,
        dataIngestedInGB: new Decimal(20),
        exceptionDataIngestedInGB: new Decimal(0),
      }),
    ]);

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    /*
     * What it asks for: every owed row, of any product, and its day. What
     * a row costs is what the claim answers.
     */
    const asked: {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
    } = mocked(TelemetryUsageBillingService.findBy).mock.calls[0]![0] as {
      query: Record<string, unknown>;
      select: Record<string, unknown>;
    };

    expect(asked.select).toEqual({
      _id: true,
      day: true,
    });
    expect(Object.keys(asked.query).sort()).toEqual([
      "isReportedToBillingProvider",
      "projectId",
      "totalCostInUSD",
    ]);

    // The same quantity as the two rows' costs, 1.25 and 0.5, ever were.
    const expected: number = MarketplaceUsageCalculator.calculate({
      periodStart: LAST_REPORTED,
      periodEnd: HOUR_START,
      seats: 10,
      seatPricePerMonthInUSD: 22,
      trialEndsAt: null,
      activeMonitors: 3,
      activeMonitorPricePerMonthInUSD: 1,
      telemetryInUSD: 1.75,
      carriedInUSD: 0.004,
    }).quantity;

    expect(writtenReport().quantity).toBe(expected);

    // Both rows are claimed once, so the day is never billed again.
    expect(
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
    ).toHaveBeenCalledTimes(1);
    expect(TelemetryUsageBillingService.updateOneById).not.toHaveBeenCalled();
  });

  it("never bills the same telemetry twice, and moves the period on with the carried fraction", async () => {
    const rows: Array<TelemetryUsageBilling> = [
      telemetryRow(1.25),
      telemetryRow(0.5),
    ];
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue(rows);

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    // Both rows, claimed for the report that bills them.
    const claim: Record<string, unknown> = mocked(
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
    ).mock.calls[0]![0] as Record<string, unknown>;

    expect(
      idsOf(
        mocked(TelemetryUsageBillingService.claimUnreportedUsageBilling).mock
          .calls[0],
      ),
    ).toEqual(
      rows.map((row: TelemetryUsageBilling): string => {
        return row.id!.toString();
      }),
    );
    expect(String(claim["projectId"])).toBe(PROJECT_ID.toString());
    expect(String(claim["billingReportId"])).toBe(
      writtenReport().id!.toString(),
    );

    const moved: Record<string, unknown> = mocked(
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    ).mock.calls[0]![0] as Record<string, unknown>;

    expect(String(moved["id"])).toBe(purchase.id!.toString());
    expect(moved["usageReportedUntil"]).toEqual(HOUR_START);

    const carried: number = moved["unreportedUsageInUSD"] as number;
    expect(carried).toBeGreaterThanOrEqual(0);
    expect(carried).toBeLessThan(0.01);

    // The Billing page's seat count follows.
    expect(ProjectService.updateOneById).toHaveBeenCalledWith(
      expect.objectContaining({
        id: PROJECT_ID,
        data: { paymentProviderSubscriptionSeats: 10 },
      }),
    );
  });

  it("charges nothing for usage in the plan's trial, as card billing does", async () => {
    // Growth's trial runs until noon on 17 October.
    mocked(ProjectService.findOneById).mockResolvedValue(
      Object.assign(new Project(), {
        _id: PROJECT_ID.toString(),
        paymentProviderPlanId: "growth_monthly",
        trialEndsAt: new Date("2026-10-17T12:00:00.000Z"),
        currentActiveMonitorsCount: 3,
      }),
    );
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([
      telemetryRow(1.25, "Oct 15, 2026"),
      telemetryRow(0.5, "Oct 16, 2026"),
    ]);
    purchase = purchaseRow({ unreportedUsageInUSD: new Decimal(0) });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    // Nothing to bill: no report, but the trial's telemetry is spent all the same.
    expect(MarketplaceUsageReportService.createMany).not.toHaveBeenCalled();
    expect(adapter.reportUsage).not.toHaveBeenCalled();
    expect(
      idsOf(
        mocked(TelemetryUsageBillingService.claimUnreportedUsageBilling).mock
          .calls[0],
      ),
    ).toHaveLength(2);
    expect(
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    ).toHaveBeenCalledTimes(1);
  });

  it("bills the telemetry of the days after the trial", async () => {
    mocked(ProjectService.findOneById).mockResolvedValue(
      Object.assign(new Project(), {
        _id: PROJECT_ID.toString(),
        paymentProviderPlanId: "free_monthly",
        trialEndsAt: new Date("2026-10-14T12:00:00.000Z"),
        currentActiveMonitorsCount: 0,
      }),
    );
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([
      telemetryRow(2, "Oct 14, 2026"),
      telemetryRow(1.25, "Oct 15, 2026"),
    ]);
    purchase = purchaseRow({ unreportedUsageInUSD: new Decimal(0) });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    const written: MarketplaceUsageReport = writtenReport();

    // 15 October only: the 14th is the trial's last day.
    expect(written.quantity).toBe(125);
    expect(written.breakdown).toMatchObject({
      telemetryInUSD: 1.25,
      trialTelemetryWaivedInUSD: 2,
    });
  });

  it("knows which staged days fall in the trial", () => {
    const trialEndsAt: Date = new Date("2026-10-17T12:00:00.000Z");

    // As the telemetry staging writes the day (UTC).
    expect(
      MarketplaceUsageReporter.isTrialDay("Oct 16, 2026", trialEndsAt),
    ).toBe(true);
    // The day the trial ends is still a trial day.
    expect(
      MarketplaceUsageReporter.isTrialDay("Oct 17, 2026", trialEndsAt),
    ).toBe(true);
    expect(
      MarketplaceUsageReporter.isTrialDay("Oct 18, 2026", trialEndsAt),
    ).toBe(false);
    expect(
      MarketplaceUsageReporter.isTrialDay("Dec 31, 2025", trialEndsAt),
    ).toBe(true);

    // As the model's comment describes it.
    expect(MarketplaceUsageReporter.isTrialDay("16-10-2026", trialEndsAt)).toBe(
      true,
    );
    expect(MarketplaceUsageReporter.isTrialDay("18-10-2026", trialEndsAt)).toBe(
      false,
    );

    // No trial, no day, or a day that cannot be read: billed.
    expect(MarketplaceUsageReporter.isTrialDay("Oct 16, 2026", null)).toBe(
      false,
    );
    expect(MarketplaceUsageReporter.isTrialDay(undefined, trialEndsAt)).toBe(
      false,
    );
    for (const unreadable of [
      "2026-10-16",
      "not-a-day",
      "Foo 16, 2026",
      "Oct 32, 2026",
      "31-13-2026",
    ]) {
      expect(MarketplaceUsageReporter.isTrialDay(unreadable, trialEndsAt)).toBe(
        false,
      );
    }
  });

  it("reads the staged day as the start of that day in UTC", () => {
    expect(MarketplaceUsageReporter.readStagedDay("Oct 05, 2026")).toBe(
      Date.UTC(2026, 9, 5),
    );
    expect(MarketplaceUsageReporter.readStagedDay("Feb 1, 2027")).toBe(
      Date.UTC(2027, 1, 1),
    );
    expect(MarketplaceUsageReporter.readStagedDay("05-10-2026")).toBe(
      Date.UTC(2026, 9, 5),
    );
  });

  it("reports nothing twice within the same hour", async () => {
    purchase = purchaseRow({ usageReportedUntil: HOUR_START });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(MarketplaceUsageReportService.createMany).not.toHaveBeenCalled();
    expect(adapter.reportUsage).not.toHaveBeenCalled();
    expect(
      MarketplaceUsageReportService.executeTransaction,
    ).not.toHaveBeenCalled();
    expect(
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    ).not.toHaveBeenCalled();
  });

  it("bills up to this moment when the purchase is ending", async () => {
    await MarketplaceUsageReporter.reportFinalUsage(purchase);

    const written: MarketplaceUsageReport = writtenReport();

    expect(written.periodEnd).toEqual(NOW);
    expect(written.breakdown).toMatchObject({ isFinal: true });
  });

  it("writes no report for a period that costs nothing, but still moves the period on", async () => {
    mocked(ProjectService.findOneById).mockResolvedValue(
      Object.assign(new Project(), {
        _id: PROJECT_ID.toString(),
        paymentProviderPlanId: "free_monthly",
        currentActiveMonitorsCount: 0,
      }),
    );
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([]);
    purchase = purchaseRow({ unreportedUsageInUSD: new Decimal(0) });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(MarketplaceUsageReportService.createMany).not.toHaveBeenCalled();
    expect(adapter.reportUsage).not.toHaveBeenCalled();
    expect(
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    ).toHaveBeenCalledWith(
      expect.objectContaining({
        usageReportedUntil: HOUR_START,
        manager: TRANSACTION,
      }),
    );
  });

  it("bills the balance top-ups made since the last report in the hour's report, and gives them its id", async () => {
    const sms: MarketplaceCharge = balanceCharge(
      ProjectBalanceType.SmsOrCall,
      20,
    );
    const ai: MarketplaceCharge = balanceCharge(ProjectBalanceType.AI, 50);
    mocked(MarketplaceChargeService.findUnbilled).mockResolvedValue([sms, ai]);

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(MarketplaceChargeService.findUnbilled).toHaveBeenCalledWith(
      purchase.id,
    );

    const written: MarketplaceUsageReport = writtenReport();

    const usageOnly: number = MarketplaceUsageCalculator.calculate({
      periodStart: LAST_REPORTED,
      periodEnd: HOUR_START,
      seats: 10,
      seatPricePerMonthInUSD: 22,
      trialEndsAt: null,
      activeMonitors: 3,
      activeMonitorPricePerMonthInUSD: 1,
      telemetryInUSD: 1.75,
      carriedInUSD: 0.004,
    }).totalInUSD;

    // $70 of top-ups is 7,000 more units than the usage alone.
    expect(written.quantity).toBe(Math.floor((usageOnly + 70) * 100 + 1e-9));
    expect(written.breakdown).toMatchObject({
      chargesInUSD: 70,
      smsOrCallBalanceInUSD: 20,
      aiBalanceInUSD: 50,
      charges: 2,
    });

    // Both charges now belong to the report that bills them: one claim.
    expect(MarketplaceChargeService.claimUnbilled).toHaveBeenCalledTimes(1);
    expect(
      idsOf(mocked(MarketplaceChargeService.claimUnbilled).mock.calls[0]),
    ).toEqual([sms.id!.toString(), ai.id!.toString()]);

    const claim: Record<string, unknown> = mocked(
      MarketplaceChargeService.claimUnbilled,
    ).mock.calls[0]![0] as Record<string, unknown>;

    expect(String(claim["marketplaceSubscriptionId"])).toBe(
      purchase.id!.toString(),
    );
    expect(String(claim["marketplaceUsageReportId"])).toBe(
      written.id!.toString(),
    );
    expect(MarketplaceChargeService.updateOneById).not.toHaveBeenCalled();

    // And it is that report the marketplace is sent.
    expect(
      (adapter.reportUsage.mock.calls[0]![1] as MarketplaceUsageRecord)
        .reportId,
    ).toBe(written.id!.toString());
  });

  /*
   * #12575: a report claimed its rows and its top-ups one update at a time,
   * a round trip each, and a crash part way through left some claimed and
   * some not.
   */
  it("claims its telemetry rows in one statement and its top-ups in one more, however many there are", async () => {
    const rows: Array<TelemetryUsageBilling> = [];

    for (let index: number = 0; index < 300; index++) {
      rows.push(telemetryRow(0.01));
    }

    const charges: Array<MarketplaceCharge> = [];

    for (let index: number = 0; index < 40; index++) {
      charges.push(balanceCharge(ProjectBalanceType.SmsOrCall, 1));
    }

    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue(rows);
    mocked(MarketplaceChargeService.findUnbilled).mockResolvedValue(charges);

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
    ).toHaveBeenCalledTimes(1);
    expect(
      idsOf(
        mocked(TelemetryUsageBillingService.claimUnreportedUsageBilling).mock
          .calls[0],
      ),
    ).toHaveLength(300);
    expect(MarketplaceChargeService.claimUnbilled).toHaveBeenCalledTimes(1);
    expect(
      idsOf(mocked(MarketplaceChargeService.claimUnbilled).mock.calls[0]),
    ).toHaveLength(40);

    // Nothing is marked one row at a time any more.
    expect(TelemetryUsageBillingService.updateOneById).not.toHaveBeenCalled();
    expect(MarketplaceChargeService.updateOneById).not.toHaveBeenCalled();
    expect(MarketplaceSubscriptionService.updateOneById).not.toHaveBeenCalled();

    expect(writtenReport().breakdown).toMatchObject({
      telemetryRows: 300,
      charges: 40,
      smsOrCallBalanceInUSD: 40,
    });
  });

  it("claims, moves the period on and writes the report in one transaction", async () => {
    mocked(MarketplaceChargeService.findUnbilled).mockResolvedValue([
      balanceCharge(ProjectBalanceType.AI, 20),
    ]);

    // Each step, and whether the transaction was open when it ran.
    const steps: Array<string> = [];
    let isInTransaction: boolean = false;

    mocked(MarketplaceUsageReportService.executeTransaction).mockImplementation(
      async (
        run: (manager: EntityManager) => Promise<unknown>,
      ): Promise<unknown> => {
        isInTransaction = true;

        try {
          return await run(TRANSACTION);
        } finally {
          isInTransaction = false;
        }
      },
    );

    // Records the step when it runs, then answers as it did.
    const recordStep: (name: string, step: unknown) => void = (
      name: string,
      step: unknown,
    ): void => {
      const answer: ((...args: Array<unknown>) => unknown) | undefined =
        mocked(step).getMockImplementation();

      mocked(step).mockImplementation(
        async (data: { manager?: unknown }): Promise<unknown> => {
          steps.push(
            `${name}${isInTransaction && data.manager === TRANSACTION ? "" : " outside the transaction"}`,
          );
          return answer ? await answer(data) : undefined;
        },
      );
    };

    recordStep(
      "claim telemetry",
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
    );
    recordStep("claim top-ups", MarketplaceChargeService.claimUnbilled);
    recordStep(
      "move period",
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    );
    recordStep("insert report", MarketplaceUsageReportService.createMany);

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(steps).toEqual([
      "claim telemetry",
      "claim top-ups",
      "move period",
      "insert report",
    ]);
    expect(
      MarketplaceUsageReportService.executeTransaction,
    ).toHaveBeenCalledTimes(1);
    // Sent once all of it was committed.
    expect(adapter.reportUsage).toHaveBeenCalledTimes(1);
    expect(
      mocked(MarketplaceUsageReportService.executeTransaction).mock
        .invocationCallOrder[0]!,
    ).toBeLessThan(adapter.reportUsage.mock.invocationCallOrder[0]!);
  });

  it("prices only what its claims took: a row or a top-up another report took meanwhile is billed once, by that report", async () => {
    const mine: TelemetryUsageBilling = telemetryRow(1.25);
    const takenRow: TelemetryUsageBilling = telemetryRow(0.5);
    const myTopUp: MarketplaceCharge = balanceCharge(
      ProjectBalanceType.SmsOrCall,
      20,
    );
    const takenTopUp: MarketplaceCharge = balanceCharge(
      ProjectBalanceType.AI,
      50,
    );

    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([
      mine,
      takenRow,
    ]);
    mocked(MarketplaceChargeService.findUnbilled).mockResolvedValue([
      myTopUp,
      takenTopUp,
    ]);
    // Read as owed; claimed by another report before this one's claim.
    mocked(
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
    ).mockResolvedValue([{ id: mine.id!, totalCostInUSD: 1.25 }]);
    mocked(MarketplaceChargeService.claimUnbilled).mockResolvedValue([
      chargeById.get(myTopUp.id!.toString())!,
    ]);

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    const expected: number = MarketplaceUsageCalculator.calculate({
      periodStart: LAST_REPORTED,
      periodEnd: HOUR_START,
      seats: 10,
      seatPricePerMonthInUSD: 22,
      trialEndsAt: null,
      activeMonitors: 3,
      activeMonitorPricePerMonthInUSD: 1,
      telemetryInUSD: 1.25,
      chargesInUSD: 20,
      carriedInUSD: 0.004,
    }).quantity;

    const written: MarketplaceUsageReport = writtenReport();

    expect(written.quantity).toBe(expected);
    expect(written.breakdown).toMatchObject({
      telemetryInUSD: 1.25,
      telemetryRows: 1,
      smsOrCallBalanceInUSD: 20,
      aiBalanceInUSD: 0,
      charges: 1,
    });
  });

  it("waives the trial's telemetry by the day each claimed row was read with", async () => {
    mocked(ProjectService.findOneById).mockResolvedValue(
      Object.assign(new Project(), {
        _id: PROJECT_ID.toString(),
        paymentProviderPlanId: "growth_monthly",
        trialEndsAt: new Date("2026-10-15T12:00:00.000Z"),
        currentActiveMonitorsCount: 0,
      }),
    );
    const inTrial: TelemetryUsageBilling = telemetryRow(2, "Oct 15, 2026");
    const afterTrial: TelemetryUsageBilling = telemetryRow(
      1.25,
      "Oct 16, 2026",
    );
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([
      inTrial,
      afterTrial,
    ]);
    // The claim answers its rows in its own order, and its ids in capitals.
    mocked(
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
    ).mockResolvedValue([
      {
        id: new ObjectID(afterTrial.id!.toString().toUpperCase()),
        totalCostInUSD: 1.25,
      },
      {
        id: new ObjectID(inTrial.id!.toString().toUpperCase()),
        totalCostInUSD: 2,
      },
    ]);
    purchase = purchaseRow({ unreportedUsageInUSD: new Decimal(0) });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(writtenReport().breakdown).toMatchObject({
      telemetryInUSD: 1.25,
      trialTelemetryWaivedInUSD: 2,
      telemetryRows: 2,
    });
  });

  it("stamps the report as written by OneUptime itself, as its create did", async () => {
    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(writtenReport().createdByActorType).toBe(RecordActorType.System);
    expect(
      mocked(MarketplaceUsageReportService.createMany).mock.calls[0]![0],
    ).toMatchObject({ props: { isRoot: true }, manager: TRANSACTION });
  });

  it("claims nothing for a report it could not write, and says so loudly: the transaction it was claimed in fails", async () => {
    const errorLog: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    let isRolledBack: boolean = false;

    mocked(MarketplaceUsageReportService.executeTransaction).mockImplementation(
      async (
        run: (manager: EntityManager) => Promise<unknown>,
      ): Promise<unknown> => {
        try {
          return await run(TRANSACTION);
        } catch (err) {
          // As Postgres rolls the transaction back, claims and all.
          isRolledBack = true;
          throw err;
        }
      },
    );
    mocked(MarketplaceUsageReportService.createMany).mockRejectedValueOnce(
      new Error("connection lost"),
    );

    await expect(
      MarketplaceUsageReporter.reportForPurchase(purchase),
    ).rejects.toThrow("connection lost");

    // The claims and the period ran in the transaction that failed.
    expect(isRolledBack).toBe(true);
    for (const step of [
      TelemetryUsageBillingService.claimUnreportedUsageBilling,
      MarketplaceChargeService.claimUnbilled,
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    ]) {
      for (const call of mocked(step).mock.calls) {
        expect((call[0] as { manager: unknown }).manager).toBe(TRANSACTION);
      }
    }

    const logged: string | undefined = errorLog.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[0]);
      })
      .find((message: string): boolean => {
        return message.includes("was NOT billed");
      });

    expect(logged).toContain("nothing was claimed for it");
    expect(logged).toContain("The next report bills the period");
    expect(adapter.reportUsage).not.toHaveBeenCalled();
    // The Billing page's seat count waits for a report that is written.
    expect(ProjectService.updateOneById).not.toHaveBeenCalled();
  });

  it("writes no report when the purchase is gone before its period moves on", async () => {
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    mocked(
      MarketplaceSubscriptionService.moveUsageReportedUntil,
    ).mockRejectedValueOnce(new Error("Marketplace purchase is gone"));

    await expect(
      MarketplaceUsageReporter.reportForPurchase(purchase),
    ).rejects.toThrow("is gone");

    expect(MarketplaceUsageReportService.createMany).not.toHaveBeenCalled();
    expect(adapter.reportUsage).not.toHaveBeenCalled();
  });

  it("bills top-ups during the plan's trial: they are bought, not used", async () => {
    mocked(ProjectService.findOneById).mockResolvedValue(
      Object.assign(new Project(), {
        _id: PROJECT_ID.toString(),
        paymentProviderPlanId: "growth_monthly",
        trialEndsAt: new Date("2026-12-01T00:00:00.000Z"),
        currentActiveMonitorsCount: 3,
      }),
    );
    mocked(TelemetryUsageBillingService.findBy).mockResolvedValue([]);
    mocked(MarketplaceChargeService.findUnbilled).mockResolvedValue([
      balanceCharge(ProjectBalanceType.SmsOrCall, 25),
    ]);
    purchase = purchaseRow({ unreportedUsageInUSD: new Decimal(0) });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    const written: MarketplaceUsageReport = writtenReport();

    expect(written.quantity).toBe(2500);
    expect(written.breakdown).toMatchObject({
      seatsInUSD: 0,
      activeMonitorsInUSD: 0,
      smsOrCallBalanceInUSD: 25,
    });
  });

  it("bills the top-ups of a purchase whose usage is not metered, and nothing else", async () => {
    mocked(MarketplaceChargeService.findUnbilled).mockResolvedValue([
      balanceCharge(ProjectBalanceType.AI, 20),
    ]);
    purchase = purchaseRow({
      isUsageMetered: false,
      unreportedUsageInUSD: new Decimal(0),
    });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    const written: MarketplaceUsageReport = writtenReport();

    expect(written.quantity).toBe(2000);
    expect(written.breakdown).toMatchObject({
      seatsInUSD: 0,
      activeMonitorsInUSD: 0,
      telemetryInUSD: 0,
      aiBalanceInUSD: 20,
      isUsageMetered: false,
    });

    // Its usage is the deal's: not counted, not claimed.
    expect(
      TeamMemberService.getUniqueTeamMemberCountInProject,
    ).not.toHaveBeenCalled();
    expect(TelemetryUsageBillingService.findBy).not.toHaveBeenCalled();
    expect(
      idsOf(
        mocked(TelemetryUsageBillingService.claimUnreportedUsageBilling).mock
          .calls[0],
      ),
    ).toEqual([]);
    expect(TelemetryUsageBillingService.updateOneById).not.toHaveBeenCalled();
    expect(ProjectService.updateOneById).not.toHaveBeenCalled();
  });

  it("bills nothing new for a purchase that is not linked, not active, or not metered", async () => {
    for (const row of [
      purchaseRow({ projectId: undefined }),
      purchaseRow({ status: MarketplaceSubscriptionStatus.Suspended }),
      purchaseRow({ status: MarketplaceSubscriptionStatus.Cancelled }),
      purchaseRow({ isUsageMetered: false }),
    ]) {
      purchase = row;
      await MarketplaceUsageReporter.reportForPurchase(row);
    }

    expect(MarketplaceUsageReportService.createMany).not.toHaveBeenCalled();
    expect(adapter.reportUsage).not.toHaveBeenCalled();
  });

  it("sends a report that is still waiting before writing a new one, even for a purchase that has ended", async () => {
    const waiting: MarketplaceUsageReport = pendingReport();
    mocked(MarketplaceUsageReportService.findBy).mockResolvedValue([waiting]);
    purchase = purchaseRow({ status: MarketplaceSubscriptionStatus.Cancelled });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(adapter.reportUsage).toHaveBeenCalledTimes(1);
    expect(
      (adapter.reportUsage.mock.calls[0]![1] as MarketplaceUsageRecord)
        .reportId,
    ).toBe(waiting.id!.toString());
    expect(reportUpdates()[0]).toEqual({
      id: waiting.id!.toString(),
      data: expect.objectContaining({
        status: MarketplaceUsageReportStatus.Reported,
        attempts: 2,
      }),
    });
  });

  it("keeps a report the marketplace could not take now, to send again", async () => {
    adapter.reportUsage.mockResolvedValue({
      outcome: "retry",
      error: "Service Control is unavailable",
    });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(reportUpdates()[0]!.data).toEqual({
      attempts: 1,
      lastError: "Service Control is unavailable",
    });
  });

  it("marks a report the marketplace refused as not billed, and reads the purchase again when it says it is inactive", async () => {
    adapter.reportUsage.mockResolvedValue({
      outcome: "rejected",
      error: "BILLING_DISABLED",
      isPurchaseInactive: true,
    });
    adapter.fetchStatus.mockResolvedValue({
      status: MarketplaceSubscriptionStatus.Suspended,
      externalState: "ENTITLEMENT_SUSPENDED",
    });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(reportUpdates()[0]!.data).toMatchObject({
      status: MarketplaceUsageReportStatus.Failed,
      lastError: "BILLING_DISABLED",
    });
    expect(MarketplacePurchases.updatePurchase).toHaveBeenCalledWith(
      purchase,
      expect.objectContaining({
        status: MarketplaceSubscriptionStatus.Suspended,
      }),
    );
  });

  it("gives up on a report past the marketplaces' one-day deadline without sending it", async () => {
    mocked(MarketplaceUsageReportService.findBy).mockResolvedValue([
      pendingReport({
        periodStart: new Date("2026-10-15T09:00:00.000Z"),
        periodEnd: new Date("2026-10-15T10:00:00.000Z"),
      }),
    ]);
    purchase = purchaseRow({ usageReportedUntil: HOUR_START });

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(adapter.reportUsage).not.toHaveBeenCalled();
    expect(reportUpdates()[0]!.data).toMatchObject({
      status: MarketplaceUsageReportStatus.Failed,
    });
  });

  it("treats a thrown error from the marketplace as worth retrying", async () => {
    adapter.reportUsage.mockRejectedValue(new Error("socket hang up"));

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(reportUpdates()[0]!.data).toEqual({
      attempts: 1,
      lastError: "socket hang up",
    });
  });

  it("leaves a purchase alone while another report for it holds the lock", async () => {
    mocked(Semaphore.lock).mockRejectedValue(
      new SemaphoreLockTimeoutError("lock is held"),
    );

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(
      MarketplaceSubscriptionService.findPurchaseById,
    ).not.toHaveBeenCalled();
    expect(adapter.reportUsage).not.toHaveBeenCalled();
  });

  /*
   * Valkey not reached is not another report holding the lock (#13242): the
   * purchase's usage was not reported, and the run that counts it fails.
   */
  it("fails the purchase's report when Valkey could not be asked for its lock", async () => {
    mocked(Semaphore.lock).mockRejectedValue(
      new Error("Redis client is not connected"),
    );

    const failure: unknown = await MarketplaceUsageReporter.reportForPurchase(
      purchase,
    ).catch((error: unknown) => {
      return error;
    });

    expect(failure).toBeInstanceOf(RunLockUnavailableError);
    expect((failure as Error).message).toBe(
      `could not take the report lock of purchase ${purchase.id!.toString()} in Valkey, so its usage was not reported: Redis client is not connected`,
    );
    expect(
      MarketplaceSubscriptionService.findPurchaseById,
    ).not.toHaveBeenCalled();
    expect(adapter.reportUsage).not.toHaveBeenCalled();
  });

  it("does nothing for a marketplace this server is not set up for", async () => {
    adapter.isConfigured.mockReturnValue(false);

    await MarketplaceUsageReporter.reportForPurchase(purchase);

    expect(Semaphore.lock).not.toHaveBeenCalled();
  });

  it("never lets a failed final report stop the purchase from ending", async () => {
    mocked(ProjectService.findOneById).mockRejectedValue(new Error("db down"));

    await expect(
      MarketplaceUsageReporter.reportFinalUsage(purchase),
    ).resolves.toBeUndefined();
  });

  it("reports every billing purchase once an hour, and each purchase with a report still waiting", async () => {
    const billing: MarketplaceSubscription = purchaseRow();
    const endedWithWaitingReport: MarketplaceSubscription = purchaseRow({
      status: MarketplaceSubscriptionStatus.Cancelled,
    });

    mocked(MarketplaceSubscriptionService.findBy).mockResolvedValue([billing]);
    mocked(MarketplaceUsageReportService.findBy).mockImplementation(
      async (data: {
        query: Record<string, unknown>;
      }): Promise<Array<MarketplaceUsageReport>> => {
        // The hourly job's query for every waiting report.
        if (!data.query["marketplaceSubscriptionId"]) {
          return [
            pendingReport({ marketplaceSubscriptionId: billing.id! }),
            pendingReport({
              marketplaceSubscriptionId: endedWithWaitingReport.id!,
            }),
          ];
        }

        return [];
      },
    );
    mocked(MarketplaceSubscriptionService.findPurchaseById).mockImplementation(
      async (id: ObjectID): Promise<MarketplaceSubscription> => {
        return id.toString() === billing.id!.toString()
          ? billing
          : endedWithWaitingReport;
      },
    );

    const failed: Error = new Error("one purchase failed");
    const reportForPurchase: jest.SpyInstance = jest
      .spyOn(MarketplaceUsageReporter, "reportForPurchase")
      .mockRejectedValueOnce(failed)
      .mockResolvedValue(undefined);

    const run: MarketplaceUsageRunResult =
      await MarketplaceUsageReporter.reportAll();

    expect(
      reportForPurchase.mock.calls.map((call: Array<unknown>) => {
        return (call[0] as MarketplaceSubscription).id!.toString();
      }),
    ).toEqual([billing.id!.toString(), endedWithWaitingReport.id!.toString()]);
    // The run is told of the purchase that failed (#13242).
    expect(run).toEqual({ started: 2, failed: 1, firstError: failed });
  });

  /*
   * A run while Valkey is down reports nothing: every purchase's lock
   * fails. The run is told so, and ends as failed; it used to end as one
   * that went fine (#13242). A lock another report holds is still skipped
   * quietly: that report bills the purchase.
   */
  describe("a run whose purchases' locks could not be taken", () => {
    beforeEach(() => {
      mocked(MarketplaceSubscriptionService.findBy).mockResolvedValue([
        purchase,
      ]);
      jest.spyOn(logger, "error").mockImplementation((): void => {});
    });

    it("counts each purchase as failed when Valkey could not be asked", async () => {
      mocked(Semaphore.lock).mockRejectedValue(
        new Error("Redis client is not connected"),
      );

      const run: MarketplaceUsageRunResult =
        await MarketplaceUsageReporter.reportAll();

      expect(run.started).toBe(1);
      expect(run.failed).toBe(1);
      expect(run.firstError).toBeInstanceOf(RunLockUnavailableError);
      expect(adapter.reportUsage).not.toHaveBeenCalled();
    });

    it("counts nothing as failed while another report holds a purchase's lock", async () => {
      mocked(Semaphore.lock).mockRejectedValue(
        new SemaphoreLockTimeoutError("lock is held"),
      );

      const run: MarketplaceUsageRunResult =
        await MarketplaceUsageReporter.reportAll();

      expect(run).toEqual({ started: 1, failed: 0, firstError: undefined });
      expect(adapter.reportUsage).not.toHaveBeenCalled();
    });
  });

  /*
   * The job's run starts no purchase once its deadline has passed, and its
   * next run starts with the ones it did not reach (#12556). The run's place
   * is kept in memory here, in place of Valkey.
   */
  describe("the job's run stops at its deadline, and the next carries on", () => {
    const JOB: string = "Marketplace:ReportUsage";
    // Purchase ids in the order a run goes through them.
    const ID_1: string = "10000000-0000-4000-8000-000000012556";
    const ID_2: string = "20000000-0000-4000-8000-000000012556";
    const ID_3: string = "30000000-0000-4000-8000-000000012556";

    let cursors: Map<string, string>;

    beforeEach(() => {
      cursors = new Map<string, string>();

      jest
        .spyOn(GlobalCache, "getString")
        .mockImplementation(
          async (namespace: string, key: string): Promise<string | null> => {
            expect(namespace).toBe(JOB_ROTATION_CURSOR_NAMESPACE);
            return cursors.get(key) || null;
          },
        );
      jest
        .spyOn(GlobalCache, "setString")
        .mockImplementation(
          async (
            namespace: string,
            key: string,
            value: string,
          ): Promise<void> => {
            expect(namespace).toBe(JOB_ROTATION_CURSOR_NAMESPACE);
            cursors.set(key, value);
          },
        );
    });

    it("starts no purchase once its deadline has passed, and the next run starts with the purchases it did not reach", async () => {
      mocked(MarketplaceSubscriptionService.findBy).mockResolvedValue([
        purchaseRow({ _id: ID_3 }),
        purchaseRow({ _id: ID_1 }),
        purchaseRow({ _id: ID_2 }),
      ]);

      const stopped: JobDeadline = new JobDeadline();
      const reported: Array<string> = [];

      jest
        .spyOn(MarketplaceUsageReporter, "reportForPurchase")
        .mockImplementation(
          async (each: MarketplaceSubscription): Promise<void> => {
            reported.push(each.id!.toString());
            // The time limit runs out while the first purchase is reported.
            stopped.end();
          },
        );

      await MarketplaceUsageReporter.reportAll({
        jobName: JOB,
        deadline: stopped,
      });

      // By id; the purchase in flight is finished.
      expect(reported).toEqual([ID_1]);

      reported.length = 0;

      await MarketplaceUsageReporter.reportAll({
        jobName: JOB,
        deadline: new JobDeadline(),
      });

      // From the purchase after the one the stopped run started, round to it.
      expect(reported).toEqual([ID_2, ID_3, ID_1]);
    });

    it("bills a purchase the stopped run did not reach in the next run, for all the time since its last report", async () => {
      mocked(MarketplaceSubscriptionService.findBy).mockResolvedValue([
        purchase,
      ]);

      // 10:05: the run's time limit ran out before it reached the purchase.
      const stopped: JobDeadline = new JobDeadline();
      stopped.end();

      await MarketplaceUsageReporter.reportAll({
        jobName: JOB,
        deadline: stopped,
      });

      expect(MarketplaceUsageReportService.createMany).not.toHaveBeenCalled();
      expect(adapter.reportUsage).not.toHaveBeenCalled();

      // 11:05: the next run bills both hours since 09:00, in one report.
      jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
        return new Date("2026-10-16T11:05:00.000Z");
      });

      await MarketplaceUsageReporter.reportAll({
        jobName: JOB,
        deadline: new JobDeadline(),
      });

      const report: MarketplaceUsageReport = writtenReport();

      expect(report.periodStart).toEqual(LAST_REPORTED);
      expect(report.periodEnd).toEqual(new Date("2026-10-16T11:00:00.000Z"));
      expect(
        idsOf(
          mocked(TelemetryUsageBillingService.claimUnreportedUsageBilling).mock
            .calls[0],
        ),
      ).toHaveLength(2);
      expect(adapter.reportUsage).toHaveBeenCalledTimes(1);
    });
  });

  it("prices a seat at the plan's monthly per-user price, and plans without a list price at nothing", () => {
    expect(
      MarketplaceUsageReporter.getSeatPricePerMonth("growth_monthly"),
    ).toBe(22);
    // A project on the yearly plan ID is still billed month to month on a marketplace.
    expect(MarketplaceUsageReporter.getSeatPricePerMonth("growth_yearly")).toBe(
      22,
    );
    expect(MarketplaceUsageReporter.getSeatPricePerMonth("free_monthly")).toBe(
      0,
    );
    expect(
      MarketplaceUsageReporter.getSeatPricePerMonth("enterprise_monthly"),
    ).toBe(0);
    expect(MarketplaceUsageReporter.getSeatPricePerMonth("unknown")).toBe(0);
    expect(MarketplaceUsageReporter.getSeatPricePerMonth(undefined)).toBe(0);
  });

  it("rounds a time down to the start of its hour", () => {
    expect(
      MarketplaceUsageReporter.getStartOfHour(
        new Date("2026-10-16T10:59:59.999Z"),
      ),
    ).toEqual(HOUR_START);
  });

  /*
   * AWS and Microsoft bill the first record of a purchase in an hour. A
   * report that lands in an hour where they already have a different one is
   * lost: it must end Failed and logged as not billed - never counted as
   * sent - while the same report sent again still counts as sent. Run with
   * the real adapters, over fake API clients.
   */
  describe("a marketplace that already billed another record in the report's hour", () => {
    let errorLog: jest.SpyInstance;

    beforeEach(() => {
      errorLog = jest.spyOn(logger, "error").mockImplementation((): void => {});
    });

    afterEach(() => {
      MarketplaceAdapters.set(CloudMarketplace.AWS, null);
      MarketplaceAdapters.set(CloudMarketplace.Azure, null);
    });

    const loggedAsNotBilled: () => boolean = (): boolean => {
      return errorLog.mock.calls.some((call: Array<unknown>) => {
        return String(call[0]).includes("was NOT billed");
      });
    };

    const useAws: (status: string) => jest.Mock = (
      status: string,
    ): jest.Mock => {
      const batchMeterUsage: jest.Mock = jest
        .fn()
        .mockResolvedValue([{ status: status, meteringRecordId: "mr-1" }]);
      MarketplaceAdapters.set(
        CloudMarketplace.AWS,
        new AwsMarketplaceAdapter({
          describeAgreement: jest.fn(),
          batchMeterUsage: batchMeterUsage,
        } as unknown as AwsMarketplaceAPI),
      );
      purchase = purchaseRow({
        marketplace: CloudMarketplace.AWS,
        externalSubscriptionId: "arn:aws:license-manager::1:license:l-1",
        externalCustomerId: "123456789012",
      });
      return batchMeterUsage;
    };

    // Microsoft answers Duplicate, with the event it kept: `keptQuantity` units, or the report's own.
    const useAzure: (keptQuantity?: number | undefined) => jest.Mock = (
      keptQuantity?: number | undefined,
    ): jest.Mock => {
      const reportUsageEvents: jest.Mock = jest
        .fn()
        .mockImplementation(
          async (
            events: Array<AzureUsageEvent>,
          ): Promise<Array<AzureUsageEventResult>> => {
            return [
              {
                status: "Duplicate",
                usageEventId: null,
                errorCode: "Conflict",
                acceptedEvent: {
                  usageEventId: "ue-kept",
                  quantity: keptQuantity ?? events[0]!.quantity,
                },
              },
            ];
          },
        );
      MarketplaceAdapters.set(
        CloudMarketplace.Azure,
        new AzureMarketplaceAdapter({
          reportUsageEvents: reportUsageEvents,
        } as unknown as AzureMarketplaceAPI),
      );
      purchase = purchaseRow({
        marketplace: CloudMarketplace.Azure,
        externalSubscriptionId: "6f1a2b3c-0000-4000-8000-000000000001",
        externalPlanId: "pay-as-you-go",
      });
      return reportUsageEvents;
    };

    it("marks a report AWS answers DuplicateRecord Failed, and logs it as not billed", async () => {
      const batchMeterUsage: jest.Mock = useAws("DuplicateRecord");

      await MarketplaceUsageReporter.reportForPurchase(purchase);

      expect(batchMeterUsage).toHaveBeenCalledTimes(1);
      expect(reportUpdates()).toEqual([
        {
          id: expect.any(String),
          data: expect.objectContaining({
            status: MarketplaceUsageReportStatus.Failed,
            lastError:
              "AWS already billed another record for this license in this hour (DuplicateRecord).",
            attempts: 1,
          }),
        },
      ]);
      expect(loggedAsNotBilled()).toBe(true);
      // The buyer is still subscribed: the purchase is not read back.
      expect(MarketplacePurchases.updatePurchase).not.toHaveBeenCalled();
    });

    it("never sends a report AWS refused as a duplicate again", async () => {
      const batchMeterUsage: jest.Mock = useAws("DuplicateRecord");

      await MarketplaceUsageReporter.reportForPurchase(purchase);

      // The next run looks for Pending reports only; this one is Failed.
      expect(
        mocked(MarketplaceUsageReportService.findBy).mock.calls.every(
          (call: Array<unknown>) => {
            return (
              (call[0] as { query: Record<string, unknown> }).query[
                "status"
              ] === MarketplaceUsageReportStatus.Pending
            );
          },
        ),
      ).toBe(true);
      expect(batchMeterUsage).toHaveBeenCalledTimes(1);
    });

    it("counts a report AWS answers Success as sent", async () => {
      useAws("Success");

      await MarketplaceUsageReporter.reportForPurchase(purchase);

      expect(reportUpdates()[0]!.data).toMatchObject({
        status: MarketplaceUsageReportStatus.Reported,
        externalReportId: "mr-1",
      });
      expect(loggedAsNotBilled()).toBe(false);
    });

    it("marks a report Failed when Microsoft kept another event for its hour", async () => {
      useAzure(640);

      await MarketplaceUsageReporter.reportForPurchase(purchase);

      expect(reportUpdates()[0]!.data).toMatchObject({
        status: MarketplaceUsageReportStatus.Failed,
        lastError:
          "Microsoft already has another usage event for this hour (640 units, event ue-kept).",
      });
      expect(loggedAsNotBilled()).toBe(true);
    });

    it("counts a report sent again as sent when the event Microsoft kept is this one", async () => {
      useAzure();

      await MarketplaceUsageReporter.reportForPurchase(purchase);

      expect(reportUpdates()[0]!.data).toMatchObject({
        status: MarketplaceUsageReportStatus.Reported,
        externalReportId: "ue-kept",
      });
      expect(loggedAsNotBilled()).toBe(false);
    });
  });
});
