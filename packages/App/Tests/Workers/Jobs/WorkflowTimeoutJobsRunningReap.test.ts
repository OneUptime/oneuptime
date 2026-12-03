import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import WorkflowStatus from "Common/Types/Workflow/WorkflowStatus";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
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

const mockWorkflowLogFindAllBy: ReturnType<typeof jest.fn> = jest.fn();
const mockMarkTimedOutWithoutSelectingLogs: ReturnType<typeof jest.fn> =
  jest.fn();

jest.mock("Common/Server/Services/WorkflowLogService", () => {
  return {
    __esModule: true,
    default: {
      findAllBy: (...args: Array<unknown>): unknown => {
        return mockWorkflowLogFindAllBy(...args);
      },
      markTimedOutWithoutSelectingLogs: (...args: Array<unknown>): unknown => {
        return mockMarkTimedOutWithoutSelectingLogs(...args);
      },
    },
  };
});

import {
  getRunningWorkflowStaleThresholdMs,
  MIN_RUNNING_STALE_TIMEOUT_MS,
} from "../../../FeatureSet/Workers/Jobs/Workflow/TimeoutJobs";

describe("Workflow:TimeoutJobs stuck Running zombie reaper (#12031)", () => {
  beforeEach(() => {
    mockWorkflowLogFindAllBy.mockReset();
    mockMarkTimedOutWithoutSelectingLogs.mockReset();
    mockMarkTimedOutWithoutSelectingLogs.mockResolvedValue(undefined);
  });

  test("stale Running threshold enforces 10-minute floor and scales to 2x WorkflowTimeoutInMs", () => {
    expect(MIN_RUNNING_STALE_TIMEOUT_MS).toBe(10 * 60 * 1000);
    expect(getRunningWorkflowStaleThresholdMs(120_000)).toBe(10 * 60 * 1000);
    expect(getRunningWorkflowStaleThresholdMs(600_000)).toBe(1_200_000);
    expect(getRunningWorkflowStaleThresholdMs(0)).toBe(10 * 60 * 1000);
  });

  test("reaps stuck WorkflowStatus.Running rows without selecting logs blobs and records explanation", async () => {
    const zombieId: ObjectID = new ObjectID(
      "00000000-0000-4000-8000-000000000999",
    );
    const zombieLog: WorkflowLog = Object.assign(new WorkflowLog(), {
      _id: zombieId.toString(),
      id: zombieId,
    });

    const queriesSeen: Array<{
      workflowStatus?: WorkflowStatus | undefined;
      updatedAt?: unknown;
      select: Record<string, unknown>;
    }> = [];

    mockWorkflowLogFindAllBy.mockImplementation((...args: Array<unknown>) => {
      const arg: {
        query: { workflowStatus?: WorkflowStatus; updatedAt?: unknown };
        select: Record<string, unknown>;
      } = args[0] as {
        query: { workflowStatus?: WorkflowStatus; updatedAt?: unknown };
        select: Record<string, unknown>;
      };

      queriesSeen.push({
        workflowStatus: arg.query.workflowStatus,
        updatedAt: arg.query.updatedAt,
        select: arg.select,
      });

      expect(arg.select["logs"]).toBeUndefined();

      if (arg.query.workflowStatus === WorkflowStatus.Running) {
        return Promise.resolve([zombieLog]);
      }

      return Promise.resolve([]);
    });

    await mockCapturedJobs["Workflow:TimeoutJobs"]!(JobDeadline.none());

    const runningQuery:
      | {
          workflowStatus?: WorkflowStatus | undefined;
          updatedAt?: unknown;
          select: Record<string, unknown>;
        }
      | undefined = queriesSeen.find(
      (q: { workflowStatus?: WorkflowStatus | undefined }): boolean => {
        return q.workflowStatus === WorkflowStatus.Running;
      },
    );

    expect(runningQuery).toBeDefined();
    expect(runningQuery?.updatedAt).toBeDefined();

    expect(mockMarkTimedOutWithoutSelectingLogs).toHaveBeenCalledTimes(1);
    expect(mockMarkTimedOutWithoutSelectingLogs).toHaveBeenCalledWith(
      expect.objectContaining({
        id: zombieId,
        expectedStatus: WorkflowStatus.Running,
        clearResumeState: true,
        completedAt: expect.any(Date),
        logLine: expect.stringContaining(
          "Workflow execution timed out because the worker stopped before completing it.",
        ),
      }),
    );
  });
});
