import DataObservabilityRunner from "Common/Server/Utils/DataObservability/DataObservabilityRunner";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";

/*
 * DataObservability:CollectDueStores - every five minutes, the stores whose
 * table health is due on a worker (#12367).
 *
 * A run claimed 100 stores for the whole installation, in whatever order
 * Postgres returned them. Now the run is
 * DataObservabilityRunner.claimAndQueueDueStores: every store due, oldest
 * due first, a claim at a time (its own suite, DataObservabilityWorkerClaim,
 * pins how; DataObservabilityStoreLifecyclePostgres runs it against
 * Postgres).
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

import "../../../../FeatureSet/Workers/Jobs/DataObservability/DataObservabilityJobs";

describe("DataObservability:CollectDueStores (#12367)", () => {
  test("runs every five minutes, within four", () => {
    expect(mockCronOptions["DataObservability:CollectDueStores"]).toEqual({
      schedule: EVERY_FIVE_MINUTE,
      runOnStartup: false,
      timeoutInMS: 4 * 60 * 1000,
    });
  });

  test("a run claims and queues every store due, oldest first, until its deadline - not a claim of 100", async () => {
    (
      DataObservabilityRunner.claimAndQueueDueStores as jest.Mock
    ).mockResolvedValue(1_000);
    const deadline: JobDeadline = new JobDeadline();

    await mockCapturedJobs["DataObservability:CollectDueStores"]!(deadline);

    expect(
      DataObservabilityRunner.claimAndQueueDueStores,
    ).toHaveBeenCalledTimes(1);
    expect(DataObservabilityRunner.claimAndQueueDueStores).toHaveBeenCalledWith(
      deadline,
    );
    expect(DataObservabilityRunner.claimDueStores).not.toHaveBeenCalled();
  });
});
