import CronRunReport from "../../../../FeatureSet/Workers/Utils/CronRunReport";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The Worker job that queues again a runbook run whose queue job was lost
 * (#12934): it registers every five minutes and hands each pass to
 * RunbookLostRuns (in Common's suites, and against a real Valkey in
 * RequeueLostScheduledRunsValkey), queuing each run as every run is queued
 * (QueueRunbook). A pass that queued or failed runs says so whatever
 * LOG_LEVEL is; one that could not look at a run ends as failed, once it
 * looked at every other (CronRunReport, #12930). The job exports nothing,
 * so the Cron util is mocked to capture what it registers.
 */

type CronHandler = (
  deadline?: JobDeadline,
  report?: CronRunReport,
) => Promise<void>;

const mockCapturedJobs: Record<
  string,
  { options: { schedule: string; runOnStartup: boolean }; run: CronHandler }
> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (
        jobName: string,
        options: { schedule: string; runOnStartup: boolean },
        runFunction: CronHandler,
      ): void => {
        mockCapturedJobs[jobName] = { options, run: runFunction };
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    OPERATOR_NOTICE: { "oneuptime.log.notice": true },
  };
});

jest.mock("Common/Server/Utils/Runbook/RunbookLostRuns", () => {
  return {
    __esModule: true,
    RUNBOOK_LOST_RUN_MAX_REQUEUES: 3,
    default: {
      requeueOrFailLostRuns: jest.fn(),
    },
  };
});

jest.mock("../../../../FeatureSet/Runbook/Services/QueueRunbook", () => {
  return {
    __esModule: true,
    default: {
      addExecutionToQueue: jest.fn(),
    },
  };
});

// Imported AFTER the mocks above (jest hoists them) so the job registers into the recorder.
import "../../../../FeatureSet/Workers/Jobs/Runbook/RequeueLostScheduledRuns";
import QueueRunbook from "../../../../FeatureSet/Runbook/Services/QueueRunbook";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import RunbookLostRuns, {
  RunbookLostRunsSummary,
} from "Common/Server/Utils/Runbook/RunbookLostRuns";

const JOB_NAME: string = "Runbook:RequeueLostScheduledRuns";

const requeueOrFailLostRuns: jest.Mock =
  RunbookLostRuns.requeueOrFailLostRuns as unknown as jest.Mock;
const addExecutionToQueue: jest.Mock =
  QueueRunbook.addExecutionToQueue as unknown as jest.Mock;
const warn: jest.Mock = logger.warn as unknown as jest.Mock;

function summary(
  overrides: Partial<RunbookLostRunsSummary> = {},
): RunbookLostRunsSummary {
  return {
    checked: 0,
    stillQueued: 0,
    requeued: 0,
    failed: 0,
    movedOn: 0,
    errors: 0,
    firstError: undefined,
    isCutShort: false,
    ...overrides,
  };
}

async function runPass(): Promise<CronRunReport> {
  const report: CronRunReport = new CronRunReport();
  await mockCapturedJobs[JOB_NAME]!.run(JobDeadline.none(), report);
  return report;
}

describe("Runbook:RequeueLostScheduledRuns", () => {
  beforeEach(() => {
    requeueOrFailLostRuns.mockReset().mockResolvedValue(summary());
    addExecutionToQueue.mockReset().mockResolvedValue(undefined);
    warn.mockReset();
  });

  test("runs every five minutes, not on startup", () => {
    expect(mockCapturedJobs[JOB_NAME]!.options).toEqual({
      schedule: EVERY_FIVE_MINUTE,
      runOnStartup: false,
    });
  });

  test("queues a lost run again as every run is queued, and hands the pass its deadline", async () => {
    const deadline: JobDeadline = JobDeadline.none();
    const runbookExecutionId: ObjectID = ObjectID.generate();

    requeueOrFailLostRuns.mockImplementation(
      async (data: {
        enqueue: (id: ObjectID) => Promise<void>;
        deadline: JobDeadline;
      }): Promise<RunbookLostRunsSummary> => {
        expect(data.deadline).toBe(deadline);
        await data.enqueue(runbookExecutionId);
        return summary({ checked: 1, requeued: 1 });
      },
    );

    await mockCapturedJobs[JOB_NAME]!.run(deadline, new CronRunReport());

    expect(addExecutionToQueue).toHaveBeenCalledWith({
      runbookExecutionId: runbookExecutionId,
    });
  });

  test("says what it queued again and failed whatever LOG_LEVEL is, and nothing when there was none", async () => {
    await runPass();
    expect(warn).not.toHaveBeenCalled();

    requeueOrFailLostRuns.mockResolvedValue(
      summary({ checked: 5, stillQueued: 2, requeued: 2, failed: 1 }),
    );

    const report: CronRunReport = await runPass();

    expect(warn).toHaveBeenCalledTimes(1);
    expect(warn.mock.calls[0]![0]).toContain(
      "2 runbook run(s) were Scheduled with their job lost from the Runbook queue, and were queued again; 1 were failed",
    );
    expect(warn.mock.calls[0]![1]).toBe(OPERATOR_NOTICE);
    expect(report.hasFailed()).toBe(false);
  });

  test("ends as failed when a run could not be looked at, once it looked at every other", async () => {
    requeueOrFailLostRuns.mockResolvedValue(
      summary({
        checked: 3,
        stillQueued: 2,
        errors: 1,
        firstError: new Error("Connection is closed."),
      }),
    );

    const report: CronRunReport = await runPass();

    expect(report.getFailure()?.message).toBe(
      "1 of 3 runbook runs failed, the first: Connection is closed.",
    );
  });
});
