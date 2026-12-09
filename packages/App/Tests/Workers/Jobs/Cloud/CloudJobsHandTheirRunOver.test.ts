import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import { JobRun } from "Common/Server/Utils/JobRotation";
import { EVERY_DAY, EVERY_HOUR } from "Common/Utils/CronTime";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE CLOUD AND VIDEO CALL JOBS THAT GO THROUGH EVERY TENANT HAND THEIR RUN
 * OVER (#12154).
 *
 * Cloud:EvaluateCloudBudgets, Cloud:EvaluateCloudCommitments and
 * Cloud:MakeCloudCostGroups run every hour, VideoCall:KeepVideoCallSignInsAlive
 * every day, each through every budget, project, view or sign-in there is.
 * Each had the 5-minute default limit, which marked a longer run failed and
 * gave its lock back while it went on: the next run could start beside it.
 * Now each has a limit of its own, ending well before its next run, and
 * hands its run - its name, where it keeps its place, and its deadline - to
 * the loop, which starts nothing once the deadline has passed
 * (JobRotation; the loops' own tests are in Common).
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

interface CronOptions {
  schedule: string;
  runOnStartup: boolean;
  timeoutInMS?: number;
}

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCapturedOptions: Record<string, CronOptions> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCapturedOptions[jobName] = options as CronOptions;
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
  };
});

jest.mock("Common/Server/Utils/CloudConnection/CloudBudgetEvaluator", () => {
  return { __esModule: true, default: { evaluateAll: jest.fn() } };
});

jest.mock(
  "Common/Server/Utils/CloudConnection/CloudCommitmentAlertEvaluator",
  () => {
    return { __esModule: true, default: { evaluateAll: jest.fn() } };
  },
);

jest.mock("Common/Server/Utils/CloudCost/CloudCostViewSync", () => {
  return { __esModule: true, default: { makeGroupsForAllViews: jest.fn() } };
});

jest.mock(
  "Common/Server/Utils/VideoCall/OAuth/VideoCallOAuthTokenStore",
  () => {
    return { __esModule: true, default: { keepAllAlive: jest.fn() } };
  },
);

import CloudBudgetEvaluator from "Common/Server/Utils/CloudConnection/CloudBudgetEvaluator";
import CloudCommitmentAlertEvaluator from "Common/Server/Utils/CloudConnection/CloudCommitmentAlertEvaluator";
import CloudCostViewSync from "Common/Server/Utils/CloudCost/CloudCostViewSync";
import VideoCallOAuthTokenStore from "Common/Server/Utils/VideoCall/OAuth/VideoCallOAuthTokenStore";
import logger from "Common/Server/Utils/Logger";
import {
  EVALUATE_CLOUD_BUDGETS_JOB_NAME,
  EVALUATE_CLOUD_BUDGETS_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/Cloud/EvaluateCloudBudgets";
import {
  EVALUATE_CLOUD_COMMITMENTS_JOB_NAME,
  EVALUATE_CLOUD_COMMITMENTS_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/Cloud/EvaluateCloudCommitments";
import {
  MAKE_CLOUD_COST_GROUPS_JOB_NAME,
  MAKE_CLOUD_COST_GROUPS_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/Cloud/MakeCloudCostGroups";
import {
  KEEP_VIDEO_CALL_SIGN_INS_ALIVE_JOB_NAME,
  KEEP_VIDEO_CALL_SIGN_INS_ALIVE_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/VideoCall/KeepVideoCallSignInsAlive";

const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;

const evaluateBudgets: jest.Mock = CloudBudgetEvaluator.evaluateAll as never;
const evaluateCommitments: jest.Mock =
  CloudCommitmentAlertEvaluator.evaluateAll as never;
const makeGroups: jest.Mock = CloudCostViewSync.makeGroupsForAllViews as never;
const keepAllAlive: jest.Mock = VideoCallOAuthTokenStore.keepAllAlive as never;

// The run each job hands its loop.
function runHandedTo(mock: jest.Mock, argument: number): JobRun {
  expect(mock).toHaveBeenCalledTimes(1);
  return (mock.mock.calls[0] as Array<unknown>)[argument] as JobRun;
}

interface Case {
  jobName: string;
  name: string;
  schedule: string;
  periodMs: number;
  timeLimitMs: number;
  loop: () => jest.Mock;
  runArgument: (deadline: JobDeadline) => JobRun;
}

const cases: Array<Case> = [
  {
    name: "Cloud:EvaluateCloudBudgets",
    jobName: EVALUATE_CLOUD_BUDGETS_JOB_NAME,
    schedule: EVERY_HOUR,
    periodMs: HOUR_MS,
    timeLimitMs: EVALUATE_CLOUD_BUDGETS_TIME_LIMIT_MS,
    loop: (): jest.Mock => {
      return evaluateBudgets;
    },
    runArgument: (): JobRun => {
      return runHandedTo(evaluateBudgets, 0);
    },
  },
  {
    name: "Cloud:EvaluateCloudCommitments",
    jobName: EVALUATE_CLOUD_COMMITMENTS_JOB_NAME,
    schedule: EVERY_HOUR,
    periodMs: HOUR_MS,
    timeLimitMs: EVALUATE_CLOUD_COMMITMENTS_TIME_LIMIT_MS,
    loop: (): jest.Mock => {
      return evaluateCommitments;
    },
    runArgument: (): JobRun => {
      return runHandedTo(evaluateCommitments, 0);
    },
  },
  {
    name: "Cloud:MakeCloudCostGroups",
    jobName: MAKE_CLOUD_COST_GROUPS_JOB_NAME,
    schedule: EVERY_HOUR,
    periodMs: HOUR_MS,
    timeLimitMs: MAKE_CLOUD_COST_GROUPS_TIME_LIMIT_MS,
    loop: (): jest.Mock => {
      return makeGroups;
    },
    runArgument: (): JobRun => {
      // Its first argument is the run's time, the job's own clock.
      expect((makeGroups.mock.calls[0] as Array<unknown>)[0]).toBeUndefined();
      return runHandedTo(makeGroups, 1);
    },
  },
  {
    name: "VideoCall:KeepVideoCallSignInsAlive",
    jobName: KEEP_VIDEO_CALL_SIGN_INS_ALIVE_JOB_NAME,
    schedule: EVERY_DAY,
    periodMs: DAY_MS,
    timeLimitMs: KEEP_VIDEO_CALL_SIGN_INS_ALIVE_TIME_LIMIT_MS,
    loop: (): jest.Mock => {
      return keepAllAlive;
    },
    runArgument: (): JobRun => {
      return (runHandedTo(keepAllAlive, 0) as unknown as { jobRun: JobRun })
        .jobRun;
    },
  },
];

beforeEach(() => {
  evaluateBudgets.mockReset();
  evaluateCommitments.mockReset();
  makeGroups.mockReset();
  keepAllAlive.mockReset();
  (logger.error as jest.Mock).mockReset();

  evaluateBudgets.mockResolvedValue(0 as never);
  evaluateCommitments.mockResolvedValue(0 as never);
  makeGroups.mockResolvedValue(0 as never);
  keepAllAlive.mockResolvedValue(undefined as never);
});

describe.each(cases)("$name", (testCase: Case) => {
  test("keeps its name and schedule, not on startup", () => {
    expect(testCase.jobName).toBe(testCase.name);
    expect(mockCapturedJobs[testCase.jobName]).toBeDefined();
    expect(mockCapturedOptions[testCase.jobName]!.schedule).toBe(
      testCase.schedule,
    );
    expect(mockCapturedOptions[testCase.jobName]!.runOnStartup).toBe(false);
  });

  test("has a time limit of its own, past the 5-minute default, whose grace ends well before its next run", () => {
    expect(mockCapturedOptions[testCase.jobName]!.timeoutInMS).toBe(
      testCase.timeLimitMs,
    );
    expect(testCase.timeLimitMs).toBeGreaterThan(5 * 60 * 1000);
    expect(testCase.timeLimitMs + JOB_DEADLINE_GRACE_MS).toBeLessThanOrEqual(
      testCase.periodMs / 2,
    );
  });

  test("hands its loop the run: its name, where its place is kept, and its deadline", async () => {
    const deadline: JobDeadline = new JobDeadline();

    await mockCapturedJobs[testCase.jobName]!(deadline);

    const run: JobRun = testCase.runArgument(deadline);

    expect(run.jobName).toBe(testCase.jobName);
    expect(run.deadline).toBe(deadline);
  });

  test("run without a deadline (as by hand), still hands its loop one that never passes", async () => {
    await mockCapturedJobs[testCase.jobName]!();

    const run: JobRun = testCase.runArgument(new JobDeadline());

    expect(run.jobName).toBe(testCase.jobName);
    expect(run.deadline.hasPassed()).toBe(false);
  });
});

describe("a loop that throws", () => {
  test.each([
    EVALUATE_CLOUD_BUDGETS_JOB_NAME,
    EVALUATE_CLOUD_COMMITMENTS_JOB_NAME,
    MAKE_CLOUD_COST_GROUPS_JOB_NAME,
  ])(
    "%s logs it, and fails the run: its next run comes as usual",
    async (jobName: string) => {
      const failure: Error = new Error("Postgres went away");
      evaluateBudgets.mockRejectedValue(failure as never);
      evaluateCommitments.mockRejectedValue(failure as never);
      makeGroups.mockRejectedValue(failure as never);

      await expect(mockCapturedJobs[jobName]!(new JobDeadline())).rejects.toBe(
        failure,
      );

      expect(logger.error).toHaveBeenCalledWith(
        `${jobName}: Postgres went away`,
      );
    },
  );
});
