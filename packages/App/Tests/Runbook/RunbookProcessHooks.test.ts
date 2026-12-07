import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * HOW A RUNBOOK'S RUN IS QUEUED, IN ANY PROCESS THAT STARTS ONE (#12914).
 *
 * The Runbook feature set handed the rule engine its queue as it started,
 * so a process without it failed every run its jobs started ("No runbook
 * queue is registered in this process"). A critical worker runs the jobs
 * that create incidents and alerts - the probes' results, a record's
 * follow-up - without that feature set: it installs these hooks itself
 * (App/Index.ts, AppRole.needsRunbookHooks), and the feature set installs
 * the same ones.
 */

type Enqueue = (data: { runbookExecutionId: unknown }) => Promise<void>;

const mockAddExecutionToQueue: Mock<Enqueue> = jest.fn(
  async (): Promise<void> => {},
);
const mockRegisterExecutionEnqueuer: Mock<(enqueue: Enqueue) => void> =
  jest.fn();
const mockRegisterStepJobFinishedListener: Mock<
  (listener: Enqueue | null) => void
> = jest.fn();

jest.mock("../../FeatureSet/Runbook/Services/QueueRunbook", () => {
  return {
    __esModule: true,
    default: {
      addExecutionToQueue: (data: { runbookExecutionId: unknown }) => {
        return mockAddExecutionToQueue(data);
      },
    },
  };
});

jest.mock("Common/Server/Services/RunbookRuleEngineService", () => {
  return {
    __esModule: true,
    default: {
      registerExecutionEnqueuer: (enqueue: Enqueue): void => {
        mockRegisterExecutionEnqueuer(enqueue);
      },
    },
  };
});

jest.mock("Common/Server/Services/RunnerJobService", () => {
  return {
    __esModule: true,
    Service: {
      registerRunbookStepJobFinishedListener: (
        listener: Enqueue | null,
      ): void => {
        mockRegisterStepJobFinishedListener(listener);
      },
    },
  };
});

import RunbookProcessHooks from "../../FeatureSet/Runbook/ProcessHooks";
import ObjectID from "Common/Types/ObjectID";

describe("RunbookProcessHooks", () => {
  test("hands the rule engine the Runbook queue, and queues a parked run again when its Runner job finishes", async () => {
    RunbookProcessHooks.start();

    expect(mockRegisterExecutionEnqueuer).toHaveBeenCalledTimes(1);
    expect(mockRegisterStepJobFinishedListener).toHaveBeenCalledTimes(1);

    const executionId: ObjectID = ObjectID.generate();

    await mockRegisterExecutionEnqueuer.mock.calls[0]![0]({
      runbookExecutionId: executionId,
    });
    await mockRegisterStepJobFinishedListener.mock.calls[0]![0]!({
      runbookExecutionId: executionId,
    });

    expect(mockAddExecutionToQueue.mock.calls).toEqual([
      [{ runbookExecutionId: executionId }],
      [{ runbookExecutionId: executionId }],
    ]);
  });
});
