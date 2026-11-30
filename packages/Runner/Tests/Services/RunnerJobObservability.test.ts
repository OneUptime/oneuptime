import Executor from "../../Services/RunbookExecutor";
import AgentClient, { ClaimedJob } from "../../Services/RunnerClient";
import { executeTask, PendingTask } from "../../Jobs/PollCodeFixWork";
import { getTaskHandlerRegistry, TaskResult } from "../../TaskHandlers/Index";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import AIAgentTaskStatus from "Common/Types/AI/AIAgentTaskStatus";
import CodeFixTaskType from "Common/Types/AI/CodeFixTaskType";
import ObjectID from "Common/Types/ObjectID";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import logger from "Common/Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

interface MetricRecord {
  value: number;
  attributes?: Record<string, unknown> | undefined;
}

describe("Runner Job Self-Observability Metrics", () => {
  let activeDeltaCalls: Array<MetricRecord>;
  let jobCounterCalls: Array<MetricRecord>;
  let jobDurationCalls: Array<MetricRecord>;

  beforeEach(() => {
    activeDeltaCalls = [];
    jobCounterCalls = [];
    jobDurationCalls = [];

    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(logger, "debug").mockImplementation(() => {
      return undefined;
    });

    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);

    jest.spyOn(AppMetrics, "getRunnerJobsActive").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        activeDeltaCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getRunnerJobsActive>);

    jest.spyOn(AppMetrics, "getRunnerJobCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        jobCounterCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getRunnerJobCounter>);

    jest.spyOn(AppMetrics, "getRunnerJobDuration").mockReturnValue({
      record: (value: number, attributes?: Record<string, unknown>): void => {
        jobDurationCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getRunnerJobDuration>);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("RunbookExecutor.executeAndReport tracks active gauge, counter, and duration", async () => {
    jest.spyOn(AgentClient, "jobHeartbeat").mockResolvedValue(true);
    jest
      .spyOn(AgentClient, "submitJobResult")
      .mockResolvedValue({ accepted: true } as unknown as Awaited<
        ReturnType<typeof AgentClient.submitJobResult>
      >);

    // Kubectl job with missing instructions fails cleanly before executing any external binary.
    const job: ClaimedJob = {
      jobId: ObjectID.generate().toString(),
      stepId: "step-1",
      stepType: RunbookStepType.Kubectl,
      script: "",
      timeoutInMs: 5_000,
      payload: {},
    };

    await Executor.executeAndReport(job);

    expect(activeDeltaCalls).toEqual([
      { value: 1, attributes: { "job.kind": "runbook" } },
      { value: -1, attributes: { "job.kind": "runbook" } },
    ]);
    expect(jobCounterCalls).toEqual([
      {
        value: 1,
        attributes: {
          "job.kind": "runbook",
          "job.subtype": RunbookStepType.Kubectl,
          outcome: "failed",
        },
      },
    ]);
    expect(jobDurationCalls).toHaveLength(1);
    expect(jobDurationCalls[0]!.value).toBeGreaterThanOrEqual(0);
  });

  test("PollCodeFixWork.executeTask emits runner job metrics across success, no_fix_found, and error", async () => {
    const fakeTask: PendingTask = {
      id: ObjectID.generate().toString(),
      projectId: ObjectID.generate().toString(),
      taskType: CodeFixTaskType.FixException,
    };

    const queuedResponses: Array<() => Promise<TaskResult>> = [
      async (): Promise<TaskResult> => {
        return {
          success: true,
          message: "Opened PR",
        };
      },
      async (): Promise<TaskResult> => {
        return {
          success: false,
          message: "Not reproducible",
          data: { noFixFound: true },
        };
      },
      async (): Promise<TaskResult> => {
        throw new Error("git clone failed");
      },
    ];
    let nextCall: number = 0;
    const executeFn: () => Promise<TaskResult> = (): Promise<TaskResult> => {
      const fn: (() => Promise<TaskResult>) | undefined =
        queuedResponses[nextCall++];
      if (!fn) {
        throw new Error("Unexpected extra handler.execute call");
      }
      return fn();
    };
    jest.spyOn(getTaskHandlerRegistry(), "getHandler").mockReturnValue({
      name: "TestFixHandler",
      taskType: CodeFixTaskType.FixException,
      execute: executeFn,
    } as unknown as ReturnType<
      ReturnType<typeof getTaskHandlerRegistry>["getHandler"]
    >);

    // 1. Success
    const okOutcome: Awaited<ReturnType<typeof executeTask>> =
      await executeTask(fakeTask);
    expect(okOutcome.status).toBe(AIAgentTaskStatus.Completed);

    // 2. No fix found
    const noFixOutcome: Awaited<ReturnType<typeof executeTask>> =
      await executeTask(fakeTask);
    expect(noFixOutcome.status).toBe(AIAgentTaskStatus.NoFixFound);

    // 3. Error
    await expect(executeTask(fakeTask)).rejects.toThrow("git clone failed");

    // Active gauge always balanced (+1 / -1 for each of the 3 runs).
    expect(activeDeltaCalls).toEqual([
      { value: 1, attributes: { "job.kind": "code_fix" } },
      { value: -1, attributes: { "job.kind": "code_fix" } },
      { value: 1, attributes: { "job.kind": "code_fix" } },
      { value: -1, attributes: { "job.kind": "code_fix" } },
      { value: 1, attributes: { "job.kind": "code_fix" } },
      { value: -1, attributes: { "job.kind": "code_fix" } },
    ]);

    expect(jobCounterCalls).toEqual([
      {
        value: 1,
        attributes: {
          "job.kind": "code_fix",
          "job.subtype": CodeFixTaskType.FixException,
          outcome: "success",
        },
      },
      {
        value: 1,
        attributes: {
          "job.kind": "code_fix",
          "job.subtype": CodeFixTaskType.FixException,
          outcome: "no_fix_found",
        },
      },
      {
        value: 1,
        attributes: {
          "job.kind": "code_fix",
          "job.subtype": CodeFixTaskType.FixException,
          outcome: "error",
        },
      },
    ]);
    expect(jobDurationCalls).toHaveLength(3);
  });
});
