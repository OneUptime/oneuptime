import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Project from "../../../../Models/DatabaseModels/Project";
import { WatchedTablePricingConfig } from "../../../../Server/EnvironmentConfig";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import BillingService from "../../../../Server/Services/BillingService";
import PayAsYouGoBillingService, {
  LiveUsageAuthorization,
} from "../../../../Server/Services/PayAsYouGoBillingService";
import ProjectService from "../../../../Server/Services/ProjectService";
import { WatchedTableMeteredPlan } from "../../../../Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import WatchedTableMeteredPlanType, {
  PROJECTS_TO_COUNT_STATEMENT,
  WATCHED_TABLES_STATEMENT,
} from "../../../../Server/Types/Billing/MeteredPlan/WatchedTableMeteredPlan";
import DataAssetKind from "../../../../Types/DataObservability/DataAssetKind";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../../Types/ObjectID";
import { DataSource } from "typeorm";

/*
 * What reaches the payment provider for a project's watched tables: the month's
 * cost in cents, nothing at all while no price is named, and nothing a project
 * with no way to pay could not pay. The count of the last report that went
 * through is kept on the project, and a project with no tables now and none
 * then reports nothing at all (#12370). What the statements find against
 * Postgres is WatchedTablesPostgres.test.ts.
 */

const PROJECT_ID: ObjectID = ObjectID.generate();
const PRICE_ID: string = "price_watched_tables";
const AUTHORIZATION: LiveUsageAuthorization =
  {} as unknown as LiveUsageAuthorization;

function stub(data: {
  tableCount: number;
  // The count the last report that went through kept on the project.
  reported?: number | null;
  hasPrice?: boolean;
  canPay?: boolean;
  subscriptionItems?: Array<string>;
}): {
  report: ReturnType<typeof jest.fn>;
  saved: ReturnType<typeof jest.fn>;
  items: ReturnType<typeof jest.fn>;
} {
  jest
    .spyOn(WatchedTableMeteredPlanType, "countWatchedTables")
    .mockResolvedValue(data.tableCount);
  const saved: ReturnType<typeof jest.fn> = jest
    .spyOn(ProjectService, "updateColumnsByIdWithoutHooks")
    .mockResolvedValue(undefined as never) as unknown as ReturnType<
    typeof jest.fn
  >;
  const project: Project = new Project();
  project.paymentProviderMeteredSubscriptionId = "sub_metered";
  project.paymentProviderPlanId = "plan";
  if (data.reported !== undefined) {
    project.currentWatchedTablesCount = data.reported as number;
  }
  jest.spyOn(ProjectService, "findOneById").mockResolvedValue(project);
  jest
    .spyOn(BillingService, "hasMeteredPlanPriceId")
    .mockReturnValue(data.hasPrice !== false);
  jest.spyOn(BillingService, "getMeteredPlanPriceId").mockReturnValue(PRICE_ID);
  jest
    .spyOn(PayAsYouGoBillingService, "authorizeUsageNow")
    .mockResolvedValue(data.canPay === false ? null : AUTHORIZATION);
  const items: ReturnType<typeof jest.fn> = jest
    .spyOn(BillingService, "getSubscriptionItems")
    .mockResolvedValue(
      (data.subscriptionItems || []).map((id: string) => {
        return { price: { id } };
      }) as never,
    ) as unknown as ReturnType<typeof jest.fn>;
  const report: ReturnType<typeof jest.fn> = jest
    .spyOn(BillingService, "addOrUpdateMeteredPricingOnSubscription")
    .mockResolvedValue(undefined) as unknown as ReturnType<typeof jest.fn>;

  return { report, saved, items };
}

// A connected database whose statements answer with `rows`.
function databaseAnswering(rows: Array<unknown>): ReturnType<typeof jest.fn> {
  const query: ReturnType<typeof jest.fn> = jest.fn(async () => {
    return rows;
  });

  jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
  jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
    manager: { query },
  } as unknown as DataSource);

  return query;
}

describe("The watched table bill", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is a plan of its own", () => {
    expect(WatchedTableMeteredPlan.getProductType()).toBe(
      ProductType.WatchedTables,
    );
  });

  test("with no price named, keeps the count and tells the provider nothing", async () => {
    const { report, saved } = stub({ tableCount: 500, hasPrice: false });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(saved).toHaveBeenCalledWith(
      expect.objectContaining({ data: { currentWatchedTablesCount: 500 } }),
    );
    expect(report).not.toHaveBeenCalled();
  });

  test("reports the month's cost in cents, not the count, and keeps the count once it has", async () => {
    const { report, saved } = stub({ tableCount: 500 });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    // 400 tables past the free 100, at $1.
    expect(WatchedTablePricingConfig.includedTables).toBe(100);
    expect(report).toHaveBeenCalledWith(
      "sub_metered",
      WatchedTableMeteredPlan,
      40000,
      { liveAuthorization: AUTHORIZATION },
    );
    expect(saved).toHaveBeenCalledWith(
      expect.objectContaining({ data: { currentWatchedTablesCount: 500 } }),
    );
  });

  test("charges a project that cannot pay nothing, and keeps the count", async () => {
    const { report, saved } = stub({ tableCount: 500, canPay: false });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(report).not.toHaveBeenCalled();
    expect(saved).toHaveBeenCalledTimes(1);
  });

  test("inside the free tables, adds no line to the invoice and asks for no way to pay", async () => {
    const { report } = stub({ tableCount: 60 });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(report).not.toHaveBeenCalled();
    expect(PayAsYouGoBillingService.authorizeUsageNow).not.toHaveBeenCalled();
  });

  test("back inside the free tables, replaces what it reported earlier this month", async () => {
    const { report } = stub({
      tableCount: 60,
      reported: 500,
      subscriptionItems: [PRICE_ID],
    });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(report).toHaveBeenCalledWith(
      "sub_metered",
      WatchedTableMeteredPlan,
      0,
      {},
    );
  });

  test("hands the caller's write pacing to both of its usage writes", async () => {
    const beforeUsageWrite: () => Promise<void> = async (): Promise<void> => {
      // Paces nothing here: only handed on.
    };

    const { report } = stub({ tableCount: 500 });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID, {
      beforeUsageWrite,
    });

    expect(report).toHaveBeenCalledWith(
      "sub_metered",
      WatchedTableMeteredPlan,
      40000,
      { liveAuthorization: AUTHORIZATION, beforeUsageWrite },
    );

    report.mockClear();
    jest.restoreAllMocks();

    const { report: zeroReport } = stub({
      tableCount: 60,
      reported: 500,
      subscriptionItems: [PRICE_ID],
    });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID, {
      beforeUsageWrite,
    });

    expect(zeroReport).toHaveBeenCalledWith(
      "sub_metered",
      WatchedTableMeteredPlan,
      0,
      { beforeUsageWrite },
    );
  });
});

describe("a project with nothing to report reports nothing (#12370)", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    ["never reported", null],
    ["last reported none", 0],
  ])(
    "no tables now, %s: no Project write, no provider call, not even a read of the subscription",
    async (_case: string, reported: number | null) => {
      const { report, saved, items } = stub({ tableCount: 0, reported });

      await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

      expect(saved).not.toHaveBeenCalled();
      expect(items).not.toHaveBeenCalled();
      expect(report).not.toHaveBeenCalled();
      expect(PayAsYouGoBillingService.authorizeUsageNow).not.toHaveBeenCalled();
    },
  );

  test("a project that stopped watching reports that it owes nothing once, then nothing more", async () => {
    const { report, saved } = stub({
      tableCount: 0,
      reported: 500,
      subscriptionItems: [PRICE_ID],
    });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(report).toHaveBeenCalledWith(
      "sub_metered",
      WatchedTableMeteredPlan,
      0,
      {},
    );
    expect(saved).toHaveBeenCalledWith(
      expect.objectContaining({ data: { currentWatchedTablesCount: 0 } }),
    );

    // The next day: none now, none reported.
    jest.restoreAllMocks();
    const next: ReturnType<typeof stub> = stub({
      tableCount: 0,
      reported: 0,
      subscriptionItems: [PRICE_ID],
    });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(next.report).not.toHaveBeenCalled();
    expect(next.items).not.toHaveBeenCalled();
    expect(next.saved).not.toHaveBeenCalled();
  });

  test("a count that did not change is not written again", async () => {
    const { report, saved } = stub({ tableCount: 500, reported: 500 });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    // The month's cost is still reported: a new period starts with none.
    expect(report).toHaveBeenCalledTimes(1);
    expect(saved).not.toHaveBeenCalled();
  });

  test("inside the free tables then and now: no read of the subscription's items", async () => {
    const { report, items } = stub({
      tableCount: 60,
      reported: 80,
      subscriptionItems: [PRICE_ID],
    });

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(items).not.toHaveBeenCalled();
    expect(report).not.toHaveBeenCalled();
  });

  test("a report the provider refuses keeps the count it had, so the next day's count tries again", async () => {
    const { report, saved } = stub({ tableCount: 500, reported: 300 });
    const failure: Error = new Error("Too many requests");
    report.mockRejectedValue(failure as never);

    await expect(
      WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID),
    ).rejects.toBe(failure);

    expect(saved).not.toHaveBeenCalled();
  });

  test("a project that is gone reports nothing", async () => {
    const { report, saved } = stub({ tableCount: 5 });
    jest.spyOn(ProjectService, "findOneById").mockResolvedValue(null);

    await WatchedTableMeteredPlan.reportQuantityToBillingProvider(PROJECT_ID);

    expect(report).not.toHaveBeenCalled();
    expect(saved).not.toHaveBeenCalled();
  });
});

describe("the watched tables, counted in one statement", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("counts tables, and not views, of the databases being watched: one statement", async () => {
    const query: ReturnType<typeof jest.fn> = databaseAnswering([
      { count: "7" },
    ]);

    await expect(
      WatchedTableMeteredPlanType.countWatchedTables(PROJECT_ID),
    ).resolves.toBe(7);

    expect(query).toHaveBeenCalledTimes(1);
    expect(query).toHaveBeenCalledWith(WATCHED_TABLES_STATEMENT, [
      PROJECT_ID.toString(),
      DataAssetKind.View,
    ]);
    expect(WATCHED_TABLES_STATEMENT).toContain('asset."isDropped" = false');
    expect(WATCHED_TABLES_STATEMENT).toContain('asset."assetKind" <> $2');
    expect(WATCHED_TABLES_STATEMENT).toContain(
      'store."isTableHealthEnabled" = true',
    );
    expect(WATCHED_TABLES_STATEMENT).toContain('store."isArchived" = false');
  });

  test("a project with no watched table counts none", async () => {
    databaseAnswering([{ count: 0 }]);

    await expect(
      WatchedTableMeteredPlanType.countWatchedTables(PROJECT_ID),
    ).resolves.toBe(0);
  });

  test("without a database, says so", async () => {
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);

    await expect(
      WatchedTableMeteredPlanType.countWatchedTables(PROJECT_ID),
    ).rejects.toBeInstanceOf(DatabaseNotConnectedException);
  });

  test("the projects the daily count visits: one statement, each project once", async () => {
    const first: ObjectID = ObjectID.generate();
    const second: ObjectID = ObjectID.generate();
    const query: ReturnType<typeof jest.fn> = databaseAnswering([
      { projectId: first.toString() },
      { projectId: second.toString() },
      { projectId: null },
    ]);

    const projectIds: Array<ObjectID> =
      await WatchedTableMeteredPlanType.getProjectIdsToCount();

    expect(
      projectIds.map((projectId: ObjectID): string => {
        return projectId.toString();
      }),
    ).toEqual([first.toString(), second.toString()]);
    expect(query).toHaveBeenCalledWith(PROJECTS_TO_COUNT_STATEMENT, [
      DataAssetKind.View,
    ]);
    // Watched tables now, and a count left from the last report.
    expect(PROJECTS_TO_COUNT_STATEMENT).toContain('FROM "DataAsset" asset');
    expect(PROJECTS_TO_COUNT_STATEMENT).toContain(
      'project."currentWatchedTablesCount" > 0',
    );
    expect(PROJECTS_TO_COUNT_STATEMENT).toContain("UNION");
  });
});
