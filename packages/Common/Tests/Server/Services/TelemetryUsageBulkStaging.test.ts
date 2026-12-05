jest.mock("../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import MetricService from "../../../Server/Services/MetricService";
import PayAsYouGoBillingService from "../../../Server/Services/PayAsYouGoBillingService";
import SecurityEventService from "../../../Server/Services/SecurityEventService";
import TelemetryUsageBillingService, {
  STAGED_RESOURCES_OF_DAY_STATEMENT,
  getTelemetryUsageStagingLockName,
} from "../../../Server/Services/TelemetryUsageBillingService";
import ProjectLimitLock from "../../../Server/Utils/Database/ProjectLimitLock";
import TelemetryUsageBilling from "../../../Models/DatabaseModels/TelemetryUsageBilling";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";
import {
  StagedDayKey,
  UsageStagingFakes,
  installUsageStagingFakes,
} from "./TelemetryUsageStagingFakes";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { DataSource, EntityManager } from "typeorm";

/*
 * A DAY OF USAGE, WRITTEN TOGETHER (#12373).
 *
 * Staging used to write a day's usage one resource at a time: a read of the
 * resource's row for the day, then a create - some 1,000 round trips a
 * product a day for a project with 500 services, and as many again for each
 * product. And two stagers of the same day (the daily usage report, and a
 * plan change, which reports every plan at once) each read the day's rows
 * before either wrote, so both wrote every resource's row and the day was
 * billed twice.
 *
 * Now the day's rows are built in memory and written with one multi-row
 * INSERT for every few hundred, in one transaction holding the project's
 * staging lock for the product, which reads first what the day already has.
 * These run the real staging code over the ClickHouse scans' answers and
 * show:
 *
 *   - a day of 500 resources is one lock, one read and one createMany, and
 *     no read or create per resource;
 *   - the lock is the project's, for the product - other products and
 *     projects never wait for it;
 *   - a resource the day already has a row for is never written again,
 *     however ClickHouse spells its id;
 *   - two stagers of the same day at once write each resource once;
 *   - with the real ProjectLimitLock, the lock is taken first in the
 *     transaction, and the read and the INSERT run in it.
 *
 * TelemetryUsageClaimPostgres.test.ts runs the same staging against
 * Postgres.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12373000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12373000-0000-4000-8000-000000000002",
);
const USAGE_DATE: Date = new Date("2026-10-22T12:00:00.000Z");
const USAGE_DAY: string = "Oct 22, 2026";
const GB: number = 1024 * 1024 * 1024;

interface ScanRow {
  primaryEntityId: string;
  primaryEntityType: string;
  rowCount: number;
  estimatedBytes: number;
}

function resourceId(index: number): string {
  return `12373aaa-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

function scanOf(ids: Array<string>): Array<ScanRow> {
  return ids.map((id: string): ScanRow => {
    return {
      primaryEntityId: id,
      primaryEntityType: ServiceType.OpenTelemetry,
      rowCount: 1000,
      estimatedBytes: 2 * GB,
    };
  });
}

let stored: Array<TelemetryUsageBilling>;
let metricScan: jest.SpyInstance;
let securityEventScan: jest.SpyInstance;
let perRowReadsAndWrites: Array<jest.SpyInstance>;

function stagedRowsOf(key: StagedDayKey): Array<TelemetryUsageBilling> {
  return stored.filter((row: TelemetryUsageBilling): boolean => {
    return (
      row.projectId!.toString() === key.projectId &&
      row.productType === key.productType &&
      row.day === key.day
    );
  });
}

function installStore(): UsageStagingFakes {
  return installUsageStagingFakes({
    stagedResourceIdsOf: (key: StagedDayKey): Array<string> => {
      return stagedRowsOf(key).map((row: TelemetryUsageBilling): string => {
        // As Postgres writes a uuid: in lower case.
        return row.primaryEntityId!.toString().toLowerCase();
      });
    },
    addRows: (rows: Array<TelemetryUsageBilling>): void => {
      stored.push(...rows);
    },
  });
}

async function stageMetrics(projectId?: ObjectID): Promise<void> {
  await TelemetryUsageBillingService.stageTelemetryUsageForProject({
    projectId: projectId || PROJECT_ID,
    productType: ProductType.Metrics,
    usageDate: USAGE_DATE,
  });
}

beforeEach(() => {
  stored = [];
  setTestBillingEnabled(true);

  jest
    .spyOn(PayAsYouGoBillingService, "canUsePayAsYouGo")
    .mockResolvedValue(true);
  jest
    .spyOn(PayAsYouGoBillingService, "getTelemetryBillingStartDate")
    .mockResolvedValue(undefined as never);

  metricScan = jest
    .spyOn(MetricService, "groupTelemetryUsageByService")
    .mockResolvedValue([] as never);
  securityEventScan = jest
    .spyOn(SecurityEventService, "groupTelemetryUsageByService")
    .mockResolvedValue([] as never);

  jest
    .spyOn(
      TelemetryUsageBillingService as unknown as {
        buildTelemetryRetentionMap: () => Promise<Map<string, number>>;
      },
      "buildTelemetryRetentionMap",
    )
    .mockResolvedValue(new Map<string, number>());
  jest
    .spyOn(
      TelemetryUsageBillingService as unknown as {
        getProjectDefaultRetentionInDays: () => Promise<number>;
      },
      "getProjectDefaultRetentionInDays",
    )
    .mockResolvedValue(15);

  // What staging did a resource at a time: none of it is done any more.
  perRowReadsAndWrites = (
    ["findOneBy", "findBy", "create", "updateOneById"] as const
  ).map((method: "findOneBy" | "findBy" | "create" | "updateOneById") => {
    return jest
      .spyOn(TelemetryUsageBillingService, method)
      .mockRejectedValue(
        new Error(`staging should not call ${method}`) as never,
      );
  });
});

afterEach(() => {
  setTestBillingEnabled(false);
  jest.restoreAllMocks();
});

describe("staging writes a day's rows together", () => {
  test("a day of 500 resources is one lock, one read of what is staged, and one createMany", async () => {
    const fakes: UsageStagingFakes = installStore();
    const ids: Array<string> = Array.from(
      { length: 500 },
      (_value: unknown, index: number): string => {
        return resourceId(index);
      },
    );
    metricScan.mockResolvedValue(scanOf(ids) as never);

    await stageMetrics();

    expect(fakes.lock).toHaveBeenCalledTimes(1);
    expect(fakes.stagedReads).toEqual([
      {
        projectId: PROJECT_ID.toString(),
        productType: ProductType.Metrics,
        day: USAGE_DAY,
      },
    ]);
    expect(fakes.createMany).toHaveBeenCalledTimes(1);

    const written: Array<TelemetryUsageBilling> =
      fakes.createMany.mock.calls[0]![0].items;
    expect(written).toHaveLength(500);
    expect(
      new Set(
        written.map((row: TelemetryUsageBilling): string => {
          return row.primaryEntityId!.toString();
        }),
      ).size,
    ).toBe(500);
    // As root, in the lock's transaction.
    expect(fakes.createMany.mock.calls[0]![0].props).toEqual({ isRoot: true });
    expect(fakes.createMany.mock.calls[0]![0].manager).toBeDefined();

    for (const method of perRowReadsAndWrites) {
      expect(method).not.toHaveBeenCalled();
    }
  });

  test("each row is the resource's usage of the day, billed, and not reported", async () => {
    installStore();
    metricScan.mockResolvedValue(scanOf([resourceId(1)]) as never);

    await stageMetrics();

    expect(stored).toHaveLength(1);
    const row: TelemetryUsageBilling = stored[0]!;
    expect(row.projectId!.toString()).toBe(PROJECT_ID.toString());
    expect(row.productType).toBe(ProductType.Metrics);
    expect(row.day).toBe(USAGE_DAY);
    expect(row.primaryEntityId!.toString()).toBe(resourceId(1));
    expect(row.primaryEntityType).toBe(ServiceType.OpenTelemetry);
    expect(row.dataIngestedInGB!.value).toBe(2);
    expect(row.retainTelemetryDataForDays).toBe(15);
    expect(row.totalCostInUSD!.value).toBeGreaterThan(0);
    expect(row.isReportedToBillingProvider).toBe(false);
  });

  test("the lock is the project's for the product: other products and projects take their own", async () => {
    const fakes: UsageStagingFakes = installStore();
    metricScan.mockResolvedValue(scanOf([resourceId(1)]) as never);
    securityEventScan.mockResolvedValue(scanOf([resourceId(1)]) as never);

    await stageMetrics();
    await stageMetrics(OTHER_PROJECT_ID);
    await TelemetryUsageBillingService.stageTelemetryUsageForProject({
      projectId: PROJECT_ID,
      productType: ProductType.SecurityEvents,
      usageDate: USAGE_DATE,
    });

    expect(fakes.locksTaken).toEqual([
      {
        limitName: "telemetry-usage-staging-Metrics",
        projectId: PROJECT_ID.toString(),
      },
      {
        limitName: "telemetry-usage-staging-Metrics",
        projectId: OTHER_PROJECT_ID.toString(),
      },
      {
        limitName: `telemetry-usage-staging-${ProductType.SecurityEvents}`,
        projectId: PROJECT_ID.toString(),
      },
    ]);
    expect(stored).toHaveLength(3);
  });

  test("names the lock by the product, apart from every other project limit", () => {
    expect(getTelemetryUsageStagingLockName(ProductType.Logs)).toBe(
      "telemetry-usage-staging-Logs",
    );
    expect(
      ProjectLimitLock.getLockKey({
        limitName: getTelemetryUsageStagingLockName(ProductType.Traces),
        projectId: new ObjectID("12373000-0000-4000-8000-0000000000AB"),
      }),
    ).toBe(
      "project-limit:telemetry-usage-staging-Traces:12373000-0000-4000-8000-0000000000ab",
    );
  });

  test("never writes again a resource the day already has a row for, however ClickHouse spells its id", async () => {
    const fakes: UsageStagingFakes = installStore();
    // Staged earlier, as Postgres keeps it.
    metricScan.mockResolvedValue(scanOf([resourceId(1)]) as never);
    await stageMetrics();
    expect(stored).toHaveLength(1);

    // The same resource in upper case, and a new one.
    metricScan.mockResolvedValue(
      scanOf([resourceId(1).toUpperCase(), resourceId(2)]) as never,
    );
    await stageMetrics();

    expect(stored).toHaveLength(2);
    expect(fakes.createMany).toHaveBeenCalledTimes(2);
    expect(fakes.createMany.mock.calls[1]![0].items).toHaveLength(1);
    expect(
      fakes.createMany.mock.calls[1]![0].items[0].primaryEntityId.toString(),
    ).toBe(resourceId(2));
  });

  test("writes nothing when the day has every resource already", async () => {
    const fakes: UsageStagingFakes = installStore();
    metricScan.mockResolvedValue(
      scanOf([resourceId(1), resourceId(2)]) as never,
    );
    await stageMetrics();
    await stageMetrics();

    expect(stored).toHaveLength(2);
    expect(fakes.lock).toHaveBeenCalledTimes(2);
    expect(fakes.createMany).toHaveBeenCalledTimes(1);
  });

  test("takes no lock when the day has no usage to write", async () => {
    const fakes: UsageStagingFakes = installStore();

    // Nothing sent at all.
    await stageMetrics();

    // Rows, but no bytes.
    metricScan.mockResolvedValue([
      {
        primaryEntityId: resourceId(1),
        primaryEntityType: ServiceType.OpenTelemetry,
        rowCount: 0,
        estimatedBytes: 0,
      },
    ] as never);
    await stageMetrics();

    expect(fakes.lock).not.toHaveBeenCalled();
    expect(fakes.createMany).not.toHaveBeenCalled();
  });

  test("two stagers of the same day at once write each resource once", async () => {
    const fakes: UsageStagingFakes = installStore();
    const ids: Array<string> = Array.from(
      { length: 50 },
      (_value: unknown, index: number): string => {
        return resourceId(index);
      },
    );
    metricScan.mockResolvedValue(scanOf(ids) as never);

    // The daily report, and a plan change reporting every plan at once.
    await Promise.all([stageMetrics(), stageMetrics()]);

    expect(stored).toHaveLength(50);
    expect(fakes.lock).toHaveBeenCalledTimes(2);
    // The second read what the first wrote, and wrote nothing.
    expect(fakes.createMany).toHaveBeenCalledTimes(1);
  });

  test("a write that fails fails the day, for the catch-up to stage again", async () => {
    const fakes: UsageStagingFakes = installStore();
    metricScan.mockResolvedValue(scanOf([resourceId(1)]) as never);
    fakes.createMany.mockRejectedValueOnce(
      new Error("Connection terminated") as never,
    );

    await expect(stageMetrics()).rejects.toThrow("Connection terminated");
    expect(stored).toHaveLength(0);

    // The lock went with the failed work: the next staging takes it.
    await stageMetrics();
    expect(stored).toHaveLength(1);
  });

  test("metering, where billing is off, writes the same way, at no cost", async () => {
    setTestBillingEnabled(false);
    const fakes: UsageStagingFakes = installStore();
    metricScan.mockResolvedValue(
      scanOf([resourceId(1), resourceId(2)]) as never,
    );

    await TelemetryUsageBillingService.meterTelemetryUsageForProject({
      projectId: PROJECT_ID,
      productType: ProductType.Metrics,
      usageDate: USAGE_DATE,
    });

    expect(fakes.lock).toHaveBeenCalledTimes(1);
    expect(fakes.createMany).toHaveBeenCalledTimes(1);
    expect(
      stored.map((row: TelemetryUsageBilling): number => {
        return row.totalCostInUSD!.value;
      }),
    ).toEqual([0, 0]);
  });
});

describe("with the real ProjectLimitLock", () => {
  test("the lock is taken first in the transaction, and the read and the INSERT run in it", async () => {
    const statements: Array<{ sql: string; params: Array<unknown> }> = [];
    const manager: { query: jest.Mock } = {
      query: jest.fn(async (sql: string, params: Array<unknown>) => {
        statements.push({ sql, params });

        if (sql === STAGED_RESOURCES_OF_DAY_STATEMENT) {
          // The day has the first resource already, in upper case.
          return [{ primaryEntityId: resourceId(1).toUpperCase() }];
        }

        return [];
      }),
    };
    const transaction: jest.Mock = jest.fn(
      async (work: (manager: EntityManager) => Promise<unknown>) => {
        return await work(manager as unknown as EntityManager);
      },
    );

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      transaction: transaction,
    } as unknown as DataSource);

    const createMany: jest.SpyInstance = jest
      .spyOn(TelemetryUsageBillingService, "createMany")
      .mockImplementation((async (args: {
        items: Array<TelemetryUsageBilling>;
      }): Promise<Array<TelemetryUsageBilling>> => {
        return args.items;
      }) as never);

    metricScan.mockResolvedValue(
      scanOf([resourceId(1), resourceId(2), resourceId(3)]) as never,
    );

    await stageMetrics();

    expect(transaction).toHaveBeenCalledTimes(1);
    expect(statements).toEqual([
      {
        sql: ProjectLimitLock.LOCK_STATEMENT,
        params: [
          `project-limit:telemetry-usage-staging-Metrics:${PROJECT_ID.toString()}`,
        ],
      },
      {
        sql: STAGED_RESOURCES_OF_DAY_STATEMENT,
        params: [PROJECT_ID.toString(), ProductType.Metrics, USAGE_DAY],
      },
    ]);

    expect(createMany).toHaveBeenCalledTimes(1);
    expect(createMany.mock.calls[0]![0].manager).toBe(manager);
    expect(
      createMany.mock.calls[0]![0].items.map(
        (row: TelemetryUsageBilling): string => {
          return row.primaryEntityId!.toString();
        },
      ),
    ).toEqual([resourceId(2), resourceId(3)]);
  });

  test("reads the day's live rows of the project and product only", () => {
    expect(STAGED_RESOURCES_OF_DAY_STATEMENT).toBe(
      'SELECT DISTINCT "primaryEntityId" FROM "TelemetryUsageBilling" WHERE "projectId" = $1 AND "productType" = $2 AND "day" = $3 AND "deletedAt" IS NULL',
    );
  });
});
