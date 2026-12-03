import DataStoreService from "Common/Server/Services/DataStoreService";
import { WatchedTableMeteredPlan } from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import WatchedTableMeteredPlanType from "Common/Server/Types/Billing/MeteredPlan/WatchedTableMeteredPlan";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_DAY } from "Common/Utils/CronTime";

/*
 * DataObservability:CountWatchedTables - once a day, on hosted billing, the
 * tables each project has under watch, counted for the bill (#12370).
 *
 * A run read every row of DataStore - the stores Data Security keeps for
 * every service's telemetry included, most of the table - in pages of
 * 10,000, to visit every project with a store. Now it visits only the
 * projects WatchedTableMeteredPlan.getProjectIdsToCount finds in one
 * statement: those with a watched table, and those whose last report had
 * some (WatchedTableMeteredPlan.test.ts and WatchedTablesPostgres.test.ts
 * pin what it finds), one after another until the run's deadline.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCronOptions: Record<string, unknown> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCronOptions[jobName] = options;
      },
    ),
  };
});

jest.mock(
  "Common/Server/Utils/DataObservability/DataObservabilityRunner",
  () => {
    return {
      __esModule: true,
      default: {
        claimAndQueueDueStores: jest.fn(),
        claimDueStores: jest.fn(),
        collectStore: jest.fn(),
      },
    };
  },
);

/*
 * Billing per test, through the shared live flag: a service reads
 * IsBillingEnabled as it is imported, before this file's own names exist.
 */
jest.mock("Common/Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("Common/Tests/Server/Enterprise/TestBillingFlag") =
    jest.requireActual(
      "Common/Tests/Server/Enterprise/TestBillingFlag",
    ) as typeof import("Common/Tests/Server/Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("Common/Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

import "../../../../FeatureSet/Workers/Jobs/DataObservability/DataObservabilityJobs";
import { setTestBillingEnabled } from "Common/Tests/Server/Enterprise/TestBillingFlag";

const JOB_NAME: string = "DataObservability:CountWatchedTables";

describe("DataObservability:CountWatchedTables (#12370)", () => {
  let report: jest.SpiedFunction<
    typeof WatchedTableMeteredPlan.reportQuantityToBillingProvider
  >;
  let projectsToCount: jest.SpiedFunction<
    typeof WatchedTableMeteredPlanType.getProjectIdsToCount
  >;
  let everyStore: jest.SpiedFunction<typeof DataStoreService.findAllBy>;

  const run: (deadline?: JobDeadline) => Promise<void> = async (
    deadline?: JobDeadline,
  ): Promise<void> => {
    await mockCapturedJobs[JOB_NAME]!(deadline || new JobDeadline());
  };

  const reported: () => Array<string> = (): Array<string> => {
    return report.mock.calls.map((call: Array<unknown>): string => {
      return String(call[0]);
    });
  };

  beforeEach(() => {
    setTestBillingEnabled(true);
    report = jest
      .spyOn(WatchedTableMeteredPlan, "reportQuantityToBillingProvider")
      .mockResolvedValue(undefined);
    projectsToCount = jest
      .spyOn(WatchedTableMeteredPlanType, "getProjectIdsToCount")
      .mockResolvedValue([]);
    everyStore = jest
      .spyOn(DataStoreService, "findAllBy")
      .mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("runs once a day, within 30 minutes", () => {
    expect(mockCronOptions[JOB_NAME]).toEqual({
      schedule: EVERY_DAY,
      runOnStartup: false,
      timeoutInMS: 30 * 60 * 1000,
    });
  });

  test("visits the projects the one statement finds, each once, and reads no data store", async () => {
    const projects: Array<ObjectID> = [
      ObjectID.generate(),
      ObjectID.generate(),
      ObjectID.generate(),
    ];
    projectsToCount.mockResolvedValue(projects);

    await run();

    expect(projectsToCount).toHaveBeenCalledTimes(1);
    expect(reported()).toEqual(
      projects.map((projectId: ObjectID): string => {
        return projectId.toString();
      }),
    );
    expect(everyStore).not.toHaveBeenCalled();
  });

  test("with no project to count, reports nothing", async () => {
    await run();

    expect(projectsToCount).toHaveBeenCalledTimes(1);
    expect(report).not.toHaveBeenCalled();
  });

  test("a project whose count fails does not keep the others from theirs", async () => {
    const projects: Array<ObjectID> = [
      ObjectID.generate(),
      ObjectID.generate(),
      ObjectID.generate(),
    ];
    projectsToCount.mockResolvedValue(projects);
    report.mockRejectedValueOnce(new Error("Too many requests"));

    await run();

    expect(report).toHaveBeenCalledTimes(3);
  });

  test("starts no project once its deadline has passed", async () => {
    const projects: Array<ObjectID> = [
      ObjectID.generate(),
      ObjectID.generate(),
      ObjectID.generate(),
    ];
    projectsToCount.mockResolvedValue(projects);
    const deadline: JobDeadline = new JobDeadline();
    report.mockImplementationOnce(async (): Promise<void> => {
      deadline.end();
    });

    await run(deadline);

    expect(reported()).toEqual([projects[0]!.toString()]);
  });

  test("off hosted billing, counts nothing", async () => {
    setTestBillingEnabled(false);
    projectsToCount.mockResolvedValue([ObjectID.generate()]);

    await run();

    expect(projectsToCount).not.toHaveBeenCalled();
    expect(report).not.toHaveBeenCalled();
  });
});
