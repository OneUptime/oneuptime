import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import RunnerJobStatus from "Common/Types/Runbook/RunnerJobStatus";
import { BashStepConfig, RunbookStep } from "Common/Types/Runbook/RunbookStep";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunnerJobService from "Common/Server/Services/RunnerJobService";
import RunnerService from "Common/Server/Services/RunnerService";
import ProjectService from "Common/Server/Services/ProjectService";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import RunnerJob from "Common/Models/DatabaseModels/RunnerJob";
import Runner from "Common/Models/DatabaseModels/Runner";
import Project from "Common/Models/DatabaseModels/Project";
import logger from "Common/Server/Utils/Logger";
import {
  getRunbookExecutionDeduplicationId,
  getRunbookExecutionJobOptions,
} from "Common/Server/Utils/Runbook/RunbookExecutionJob";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A RUN PARKS WHILE ITS STEP'S JOB WAITS ON A RUNNER (#12161).
 *
 * A run held its queue job - one of a pod's 25 runbook slots - for as long
 * as a Runner took: an hour to be claimed and an hour to run, at most. Now
 * a Bash, JavaScript, SSH or Kubernetes step waits ten seconds for its job
 * at most, and the run parks: the step stays Running, the run queues its
 * next look, and gives its queue job back. The job's result queues the run
 * again; the next look finds what no result says (a claim window or a
 * Runner's lease run out).
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      getQueue: jest.fn().mockReturnValue({
        add: jest.fn().mockResolvedValue(undefined),
      }),
    },
    QueueName: {
      Runbook: "Runbook",
    },
  };
});

// Import AFTER the jest.mock call above (it is hoisted by jest).
import RunRunbook from "../../FeatureSet/Runbook/Services/RunRunbook";
import QueueRunbook from "../../FeatureSet/Runbook/Services/QueueRunbook";
import {
  RUNNER_STEP_WAIT_BEFORE_PARKING_MS,
  StepExecutionContext,
  StepRunResult,
  runBashStep,
} from "../../FeatureSet/Runbook/Services/StepExecutors";

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;

const EXECUTION_ID: string = "e1c10000-0000-4000-8000-000000000001";
const AGENT_ID: string = "e1c10000-0000-4000-8000-0000000000a1";
const JOB_ID: string = "e1c10000-0000-4000-8000-0000000000b1";

function bashStep(id: string): RunbookStep {
  return {
    id,
    order: 0,
    type: RunbookStepType.Bash,
    title: `Restore ${id}`,
    config: {
      script: "pg_restore --clean backup.dump",
      agentId: AGENT_ID,
      timeoutInMs: 30 * MINUTE,
      claimTimeoutInMs: 10 * MINUTE,
    } as unknown as BashStepConfig,
  };
}

function makeCtx(): StepExecutionContext {
  return {
    projectId: new ObjectID("proj1"),
    runbookExecutionId: new ObjectID(EXECUTION_ID),
  };
}

function job(data: Record<string, unknown>): RunnerJob {
  return { _id: JOB_ID, ...data } as unknown as RunnerJob;
}

let pollSpy: jest.SpyInstance;
let latestJob: RunnerJob | null;

beforeEach(() => {
  latestJob = null;

  for (const level of ["info", "debug", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((): void => {
      return undefined;
    });
  }

  // The step's Runner is one of its project's own.
  jest.spyOn(RunnerService, "findProjectDefaultRunner").mockResolvedValue(null);
  jest
    .spyOn(RunnerService, "findOneById")
    .mockImplementation(async (args: { id: ObjectID }): Promise<Runner> => {
      return Object.assign(new Runner(), {
        _id: args.id.toString(),
        projectId: makeCtx().projectId,
        isGlobalRunner: false,
      });
    });
  jest
    .spyOn(ProjectService, "findOneById")
    .mockResolvedValue(
      Object.assign(new Project(), { useGlobalRunners: true }) as never,
    );
  jest
    .spyOn(RunnerService, "hasGlobalRunnerForRunbooks")
    .mockResolvedValue(false);

  jest
    .spyOn(RunnerJobService, "findLatestJobForStep")
    .mockImplementation(async (): Promise<RunnerJob | null> => {
      return latestJob;
    });
  jest
    .spyOn(RunnerJobService, "enqueue")
    .mockImplementation(async (): Promise<RunnerJob> => {
      latestJob = job({ status: RunnerJobStatus.Pending });
      return latestJob;
    });
  pollSpy = jest.spyOn(RunnerJobService, "pollUntilTerminal");
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a Runner step waits a little, then parks", () => {
  test("a job it sends is waited on ten seconds at most, and in its whole window", async () => {
    pollSpy.mockResolvedValue(
      job({ status: RunnerJobStatus.Succeeded, output: "restored" }),
    );

    const before: number = Date.now();
    const result: StepRunResult = await runBashStep(bashStep("s1"), makeCtx());

    expect(result).toEqual({ success: true, output: "restored" });
    expect(RUNNER_STEP_WAIT_BEFORE_PARKING_MS).toBe(10 * SECOND);

    const asked: Record<string, unknown> = pollSpy.mock.calls[0]![0];
    expect(asked["parkAfterMs"]).toBe(RUNNER_STEP_WAIT_BEFORE_PARKING_MS);
    expect(asked["claimTimeoutInMs"]).toBe(10 * MINUTE);
    expect(asked["executionTimeoutInMs"]).toBe(30 * MINUTE);
    expect((asked["waitStartedAt"] as Date).getTime()).toBeGreaterThanOrEqual(
      before,
    );
  });

  test("a job no Runner has taken in that time parks the step: it looks again a second past its claim deadline", async () => {
    const claimDeadlineAt: Date = new Date(Date.now() + 2 * MINUTE);
    pollSpy.mockResolvedValue(
      job({ status: RunnerJobStatus.Pending, claimDeadlineAt }),
    );

    const result: StepRunResult = await runBashStep(bashStep("s1"), makeCtx());

    expect(result.success).toBe(false);
    expect(result.errorMessage).toBeUndefined();
    expect(result.waitingOnRunner?.nextLookAt.toISOString()).toBe(
      new Date(claimDeadlineAt.getTime() + SECOND).toISOString(),
    );
  });

  test("a job it finds sent already is looked at once, in the window it was sent with", async () => {
    const createdAt: Date = new Date(Date.now() - 5 * MINUTE);
    latestJob = job({ status: RunnerJobStatus.Running, createdAt });
    pollSpy.mockResolvedValue(
      job({
        status: RunnerJobStatus.Running,
        leaseExpiresAt: new Date(Date.now() + 30 * SECOND),
      }),
    );

    const before: number = Date.now();
    const result: StepRunResult = await runBashStep(bashStep("s1"), makeCtx());

    expect(RunnerJobService.enqueue).not.toHaveBeenCalled();
    const asked: Record<string, unknown> = pollSpy.mock.calls[0]![0];
    expect(asked["parkAfterMs"]).toBe(0);
    expect(asked["waitStartedAt"]).toBe(createdAt);

    // Its Runner has it: a minute on, and a second.
    const nextLookAt: number = result.waitingOnRunner!.nextLookAt.getTime();
    expect(nextLookAt).toBeGreaterThanOrEqual(before + MINUTE + SECOND);
    expect(nextLookAt).toBeLessThanOrEqual(Date.now() + MINUTE + SECOND);
  });

  test("a run that could not queue its next look waits for the Runner here, as steps did", async () => {
    pollSpy.mockResolvedValue(
      job({ status: RunnerJobStatus.Succeeded, output: "restored" }),
    );

    await runBashStep(bashStep("s1"), {
      ...makeCtx(),
      waitForRunnerHere: true,
    });

    expect(pollSpy.mock.calls[0]![0]).not.toHaveProperty("parkAfterMs");
  });
});

describe("a run parks while its step waits on a Runner", () => {
  let writes: Array<JSONObject>;
  let queued: Array<{ runbookExecutionId: ObjectID; delayInMs?: number }>;
  let queueFails: boolean;

  function makeExecution(
    stepExecutions: Array<RunbookStepExecutionState>,
    status: RunbookExecutionStatus = RunbookExecutionStatus.Scheduled,
  ): RunbookExecution {
    return {
      _id: EXECUTION_ID,
      projectId: new ObjectID("proj1"),
      runbookId: new ObjectID("rb1"),
      runbookNameSnapshot: "Restore the database",
      status,
      stepExecutions,
      startedAt:
        status === RunbookExecutionStatus.Scheduled ? undefined : new Date(),
    } as unknown as RunbookExecution;
  }

  async function runExecution(execution: RunbookExecution): Promise<void> {
    jest
      .spyOn(RunbookExecutionService, "findOneById")
      .mockImplementation((async (args: { select?: JSONObject }) => {
        // The terminal-state reads ask for the status alone.
        if (args.select && Object.keys(args.select).length === 1) {
          return { status: RunbookExecutionStatus.Running } as never;
        }
        return execution as never;
      }) as never);

    await new RunRunbook().runExecution({
      runbookExecutionId: new ObjectID(EXECUTION_ID),
    });
  }

  function lastWrite(): JSONObject {
    return writes[writes.length - 1]!;
  }

  beforeEach(() => {
    writes = [];
    queued = [];
    queueFails = false;

    jest
      .spyOn(RunbookExecutionService, "updateOneById")
      .mockImplementation((async (args: { data: JSONObject }) => {
        writes.push(JSON.parse(JSON.stringify(args.data)));
      }) as never);
    jest
      .spyOn(RunbookExecutionService, "updateColumnsByIdWithoutHooks")
      .mockImplementation((async (args: { data: JSONObject }) => {
        writes.push(JSON.parse(JSON.stringify(args.data)));
      }) as never);
    jest
      .spyOn(QueueRunbook, "addExecutionToQueue")
      .mockImplementation(
        async (data: {
          runbookExecutionId: ObjectID;
          delayInMs?: number | undefined;
        }): Promise<void> => {
          if (queueFails) {
            throw new Error("Valkey is not answering");
          }
          queued.push(data as never);
        },
      );
  });

  test("the step stays Running, the run stays Running, and its next look is queued for when the job's claim window runs out", async () => {
    const claimDeadlineAt: Date = new Date(Date.now() + 2 * MINUTE);
    pollSpy.mockResolvedValue(
      job({ status: RunnerJobStatus.Pending, claimDeadlineAt }),
    );

    await runExecution(
      makeExecution([
        { step: bashStep("s1"), status: RunbookStepExecutionStatus.Pending },
      ]),
    );

    expect(queued).toHaveLength(1);
    expect(queued[0]!.runbookExecutionId.toString()).toBe(EXECUTION_ID);
    // A second past the claim deadline, give or take the run's own time.
    expect(queued[0]!.delayInMs).toBeGreaterThan(2 * MINUTE);
    expect(queued[0]!.delayInMs).toBeLessThanOrEqual(2 * MINUTE + SECOND);

    expect(lastWrite()["status"]).toBe(RunbookExecutionStatus.Running);
    const steps: Array<RunbookStepExecutionState> = lastWrite()[
      "stepExecutions"
    ] as unknown as Array<RunbookStepExecutionState>;
    expect(steps[0]!.status).toBe(RunbookStepExecutionStatus.Running);
    expect(
      writes.some((w: JSONObject) => {
        return w["status"] === RunbookExecutionStatus.Failed;
      }),
    ).toBe(false);
  });

  test("taken up again, the Running step keeps its start, writes nothing to begin, and adopts its job's result", async () => {
    const startedAt: string = new Date(Date.now() - 20 * MINUTE).toISOString();
    latestJob = job({
      status: RunnerJobStatus.Succeeded,
      output: "restored",
      createdAt: new Date(startedAt),
    });

    await runExecution(
      makeExecution(
        [
          {
            step: bashStep("s1"),
            status: RunbookStepExecutionStatus.Running,
            startedAt,
          },
        ],
        RunbookExecutionStatus.Running,
      ),
    );

    // The result is adopted: no second job, no wait.
    expect(RunnerJobService.enqueue).not.toHaveBeenCalled();
    expect(pollSpy).not.toHaveBeenCalled();

    // Nothing is written before the step: the first write is its result.
    const firstSteps: Array<RunbookStepExecutionState> = writes[0]![
      "stepExecutions"
    ] as unknown as Array<RunbookStepExecutionState>;
    expect(firstSteps[0]!.status).toBe(RunbookStepExecutionStatus.Completed);

    // And the run's completion keeps the step's start as it was.
    expect(lastWrite()["status"]).toBe(RunbookExecutionStatus.Completed);
    const steps: Array<RunbookStepExecutionState> = lastWrite()[
      "stepExecutions"
    ] as unknown as Array<RunbookStepExecutionState>;
    expect(steps[0]!.status).toBe(RunbookStepExecutionStatus.Completed);
    expect(steps[0]!.startedAt).toBe(startedAt);
    expect(steps[0]!.output).toBe("restored");
  });

  test("a look at a job its Runner still runs writes nothing, reads six times, and parks again a minute on", async () => {
    const startedAt: string = new Date(Date.now() - 20 * MINUTE).toISOString();
    latestJob = job({
      status: RunnerJobStatus.Running,
      createdAt: new Date(startedAt),
      leaseExpiresAt: new Date(Date.now() + 30 * SECOND),
    });
    pollSpy.mockImplementation(async (): Promise<RunnerJob> => {
      return latestJob!;
    });

    await runExecution(
      makeExecution(
        [
          {
            step: bashStep("s1"),
            status: RunbookStepExecutionStatus.Running,
            startedAt,
          },
        ],
        RunbookExecutionStatus.Running,
      ),
    );

    expect(writes).toEqual([]);
    expect(RunnerJobService.enqueue).not.toHaveBeenCalled();

    /*
     * The run, whether it ended before and after the step, the step's job
     * before the look and after the next one is queued, and the look.
     */
    expect(RunbookExecutionService.findOneById).toHaveBeenCalledTimes(3);
    expect(RunnerJobService.findLatestJobForStep).toHaveBeenCalledTimes(2);
    expect(pollSpy).toHaveBeenCalledTimes(1);
    expect(pollSpy.mock.calls[0]![0]["parkAfterMs"]).toBe(0);

    expect(queued).toHaveLength(1);
    expect(queued[0]!.delayInMs).toBeGreaterThan(MINUTE);
    expect(queued[0]!.delayInMs).toBeLessThanOrEqual(MINUTE + SECOND);
  });

  test("a result that came in before the next look was queued is taken in this run", async () => {
    let looks: number = 0;
    pollSpy.mockImplementation(async (): Promise<RunnerJob> => {
      looks++;
      // In flight when the step's wait ends; its result is in by the second look.
      latestJob =
        looks === 1
          ? job({
              status: RunnerJobStatus.Running,
              leaseExpiresAt: new Date(Date.now() + 30 * SECOND),
            })
          : job({ status: RunnerJobStatus.Succeeded, output: "restored" });
      return latestJob;
    });
    jest
      .spyOn(QueueRunbook, "addExecutionToQueue")
      .mockImplementation(
        async (data: {
          runbookExecutionId: ObjectID;
          delayInMs?: number | undefined;
        }): Promise<void> => {
          queued.push(data as never);
          // The Runner's result lands as the look is queued.
          latestJob = job({
            status: RunnerJobStatus.Succeeded,
            output: "restored",
          });
        },
      );

    await runExecution(
      makeExecution([
        { step: bashStep("s1"), status: RunbookStepExecutionStatus.Pending },
      ]),
    );

    expect(queued).toHaveLength(1);
    expect(lastWrite()["status"]).toBe(RunbookExecutionStatus.Completed);
  });

  test("a run that cannot queue its next look waits for the Runner itself, and finishes the step", async () => {
    queueFails = true;
    pollSpy.mockImplementation(
      async (data: { parkAfterMs?: number }): Promise<RunnerJob> => {
        return data.parkAfterMs === undefined
          ? job({ status: RunnerJobStatus.Succeeded, output: "restored" })
          : job({
              status: RunnerJobStatus.Pending,
              claimDeadlineAt: new Date(Date.now() + 2 * MINUTE),
            });
      },
    );

    await runExecution(
      makeExecution([
        { step: bashStep("s1"), status: RunbookStepExecutionStatus.Pending },
      ]),
    );

    expect(pollSpy).toHaveBeenCalledTimes(2);
    expect(pollSpy.mock.calls[1]![0]).not.toHaveProperty("parkAfterMs");
    expect(lastWrite()["status"]).toBe(RunbookExecutionStatus.Completed);
    expect(logger.error).toHaveBeenCalledWith(
      `Could not queue the next look of runbook execution ${EXECUTION_ID}; its step waits for its Runner in this run instead.`,
    );
  });
});

describe("every run of an execution is queued as one of its own", () => {
  test("keyed by the execution, kept after a running one, replacing a parked look", () => {
    expect(
      getRunbookExecutionJobOptions({ runbookExecutionId: EXECUTION_ID }),
    ).toEqual({
      removeOnComplete: { age: 60 * 60 * 24, count: 500 },
      removeOnFail: { age: 60 * 60 * 24 * 7, count: 200 },
      attempts: 1,
      deduplication: {
        id: getRunbookExecutionDeduplicationId(EXECUTION_ID),
        keepLastIfActive: true,
        replace: true,
      },
    });
  });

  test("a next look waits its delay", () => {
    expect(
      getRunbookExecutionJobOptions({
        runbookExecutionId: EXECUTION_ID,
        delayInMs: 61_000.4,
      }).delay,
    ).toBe(61_001);
    expect(
      getRunbookExecutionJobOptions({
        runbookExecutionId: EXECUTION_ID,
        delayInMs: -5,
      }).delay,
    ).toBeUndefined();
  });
});
