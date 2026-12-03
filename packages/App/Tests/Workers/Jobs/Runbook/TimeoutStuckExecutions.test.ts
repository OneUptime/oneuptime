import ObjectID from "Common/Types/ObjectID";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { JSONArray } from "Common/Types/JSON";
import { RunbookStep } from "Common/Types/Runbook/RunbookStep";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import { STUCK_EXECUTION_GRACE_IN_MS } from "Common/Types/Runbook/RunbookExecutionDeadline";
import { describe, expect, test, beforeEach } from "@jest/globals";
import { type FindOperator } from "Common/Server/Types/Database/QueryHelper";

/*
 * A runbook execution runs inside one queue job, so a Worker that dies mid-run
 * and never gets the job redelivered leaves the row Running with nobody
 * advancing it — the person who ran the runbook during an incident watches a
 * spinner forever. This suite drives the sweep that ends that state, and pins
 * the thing that makes it safe: it must not touch an execution that is still
 * inside the window its own steps were configured for.
 *
 * It reads only the executions whose time has come (#12157): every write
 * that leaves an execution Running gives it its deadline (stuckAfter), and
 * the sweep asks for the ones past it, the one stuck longest first - then,
 * with what is left of its bound, for the ones Running since before that
 * was written, which it gives their deadline.
 *
 * The job registers itself via RunCron at import time and exports nothing, so
 * the Cron util is mocked to capture the handler (same recorder the other
 * App/Tests/Workers/Jobs suites use) and each test drives one full tick.
 */

type CronHandler = () => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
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

jest.mock("Common/Server/Services/RunbookExecutionService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      updateOneById: jest.fn(),
      updateColumnsByIdWithoutHooks: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/RunnerJobService", () => {
  return {
    __esModule: true,
    default: {
      cancelJobsForExecution: jest.fn(),
    },
  };
});

// Imported AFTER the mocks above (jest hoists them) so the job registers into the recorder.
import "../../../../FeatureSet/Workers/Jobs/Runbook/TimeoutStuckExecutions";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunnerJobService from "Common/Server/Services/RunnerJobService";

const findBy: jest.Mock =
  RunbookExecutionService.findBy as unknown as jest.Mock;
const updateOneById: jest.Mock =
  RunbookExecutionService.updateOneById as unknown as jest.Mock;
const updateColumnsByIdWithoutHooks: jest.Mock =
  RunbookExecutionService.updateColumnsByIdWithoutHooks as unknown as jest.Mock;
const cancelJobsForExecution: jest.Mock =
  RunnerJobService.cancelJobsForExecution as unknown as jest.Mock;

const JOB_NAME: string = "Runbook:TimeoutStuckExecutions";

const MAX_EXECUTIONS_PER_RUN: number = 100;

function runTick(): Promise<void> {
  return mockCapturedJobs[JOB_NAME]!();
}

function makeStep(
  type: RunbookStepType,
  config: Record<string, unknown> = {},
): RunbookStep {
  return {
    id: "step-1",
    order: 1,
    type,
    title: "Restore the database",
    config: config as never,
  };
}

function minutesAgo(minutes: number): Date {
  return new Date(Date.now() - minutes * 60_000);
}

function makeExecution(
  stepExecutions: Array<RunbookStepExecutionState>,
  updatedAt: Date,
  stuckAfter?: Date | undefined,
): RunbookExecution {
  const execution: RunbookExecution = new RunbookExecution();
  execution._id = "exec-1";
  execution.projectId = new ObjectID("proj-1");
  execution.runbookNameSnapshot = "Restore runbook";
  execution.stepExecutions = stepExecutions as unknown as JSONArray;
  execution.updatedAt = updatedAt;
  if (stuckAfter) {
    execution.stuckAfter = stuckAfter;
  }
  return execution;
}

// An execution whose one-minute step started ninety minutes ago: long past its deadline.
function makeStuckExecution(id: string = "exec-1"): RunbookExecution {
  const execution: RunbookExecution = makeExecution(
    [
      {
        step: makeStep(RunbookStepType.Bash, {
          timeoutInMs: 60_000,
          claimTimeoutInMs: 60_000,
        }),
        status: RunbookStepExecutionStatus.Running,
        startedAt: minutesAgo(90).toISOString(),
      },
    ],
    minutesAgo(90),
    minutesAgo(83),
  );
  execution._id = id;
  return execution;
}

function lastUpdateData(): Record<string, unknown> {
  const call: Array<unknown> = updateOneById.mock.calls[0]!;
  return (call[0] as { data: Record<string, unknown> }).data;
}

interface Read {
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
}

function reads(): Array<Read> {
  return findBy.mock.calls.map((call: Array<unknown>): Read => {
    return call[0] as Read;
  });
}

function sqlOf(operator: unknown): string {
  return (operator as FindOperator<unknown>).getSql!("column");
}

function valueOf(operator: unknown): unknown {
  return Object.values(
    (operator as FindOperator<unknown>).objectLiteralParameters || {},
  )[0];
}

describe("Runbook:TimeoutStuckExecutions", () => {
  beforeEach(() => {
    // The executions past their deadline, then the ones with none: none of either unless a test says so.
    findBy.mockReset().mockResolvedValue([]);
    updateOneById.mockReset().mockResolvedValue(undefined);
    updateColumnsByIdWithoutHooks.mockReset().mockResolvedValue(undefined);
    cancelJobsForExecution.mockReset().mockResolvedValue(undefined);
  });

  test("only Running executions are swept", async () => {
    /*
     * Scheduled runs are queued but not yet picked up — with steps that may
     * now run for an hour each, a healthy backlog legitimately sits Scheduled.
     * WaitingForManualStep is an intended unbounded wait on a human.
     */
    await runTick();

    expect(reads()).toHaveLength(2);
    for (const read of reads()) {
      expect(read.query["status"]).toBe(RunbookExecutionStatus.Running);
    }
  });

  test("it reads only the executions past their deadline, the one stuck longest first", async () => {
    const before: number = Date.now();

    await runTick();

    const due: Read = reads()[0]!;

    expect(sqlOf(due.query["stuckAfter"])).toMatch(/^\(column < :/);
    expect(
      (valueOf(due.query["stuckAfter"]) as Date).getTime(),
    ).toBeGreaterThanOrEqual(before);
    expect(due.query["updatedAt"]).toBeUndefined();
    expect(due.sort).toEqual({ stuckAfter: SortOrder.Ascending });
    expect(due.limit).toBe(MAX_EXECUTIONS_PER_RUN);
    expect(due.select["stepExecutions"]).toBe(true);
  });

  test("then the ones no write gave a deadline, past the grace period, oldest first, as many as the bound has left", async () => {
    findBy.mockResolvedValueOnce([makeStuckExecution()]);

    const before: number = Date.now();

    await runTick();

    const unstamped: Read = reads()[1]!;

    expect(sqlOf(unstamped.query["stuckAfter"])).toBe("(column IS NULL)");
    expect(sqlOf(unstamped.query["updatedAt"])).toMatch(/^\(column < :/);
    expect(
      (valueOf(unstamped.query["updatedAt"]) as Date).getTime(),
    ).toBeGreaterThanOrEqual(before - STUCK_EXECUTION_GRACE_IN_MS);
    expect(
      (valueOf(unstamped.query["updatedAt"]) as Date).getTime(),
    ).toBeLessThanOrEqual(Date.now() - STUCK_EXECUTION_GRACE_IN_MS);
    expect(unstamped.sort).toEqual({ updatedAt: SortOrder.Ascending });
    expect(unstamped.limit).toBe(MAX_EXECUTIONS_PER_RUN - 1);
  });

  test("a run with its bound full of executions past their deadline leaves the rest to the next run", async () => {
    findBy.mockResolvedValueOnce(
      Array.from(
        { length: MAX_EXECUTIONS_PER_RUN },
        (_: unknown, index: number) => {
          return makeStuckExecution(`exec-${index}`);
        },
      ),
    );

    await runTick();

    expect(reads()).toHaveLength(1);
    expect(updateOneById).toHaveBeenCalledTimes(MAX_EXECUTIONS_PER_RUN);
  });

  test("an execution still inside its step's window is left alone, and is given its deadline", async () => {
    /*
     * The regression that matters most: the docs tell people to raise the
     * timeout for a database restore. Forty minutes into an hour-long step,
     * a Worker is plausibly still on it. One Running since before the
     * deadline was written is read by its age; it is given its deadline,
     * so it is not read again until then.
     */
    const startedAt: Date = minutesAgo(40);

    findBy.mockResolvedValueOnce([]).mockResolvedValueOnce([
      makeExecution(
        [
          {
            step: makeStep(RunbookStepType.Bash, {
              timeoutInMs: 60 * 60_000,
              claimTimeoutInMs: 60_000,
            }),
            status: RunbookStepExecutionStatus.Running,
            startedAt: startedAt.toISOString(),
          },
        ],
        startedAt,
      ),
    ]);

    await runTick();

    expect(updateOneById).not.toHaveBeenCalled();
    expect(cancelJobsForExecution).not.toHaveBeenCalled();
    expect(updateColumnsByIdWithoutHooks).toHaveBeenCalledWith({
      id: new ObjectID("exec-1"),
      data: {
        stuckAfter: new Date(
          startedAt.getTime() + 61 * 60_000 + STUCK_EXECUTION_GRACE_IN_MS,
        ),
      },
      // Unless a Worker wrote it since: its write, and its deadline, stand.
      expectedData: {
        status: RunbookExecutionStatus.Running,
        stuckAfter: null,
      },
      // The deadline of a run between steps is reckoned from updatedAt: left as it is.
      skipUpdateDateColumn: true,
    });
  });

  test("one whose deadline came early - a Worker's clock behind, a write without one - is not failed, and is given its own", async () => {
    const startedAt: Date = minutesAgo(40);
    const writtenEarly: Date = minutesAgo(1);

    findBy.mockResolvedValueOnce([
      makeExecution(
        [
          {
            step: makeStep(RunbookStepType.Bash, {
              timeoutInMs: 60 * 60_000,
              claimTimeoutInMs: 60_000,
            }),
            status: RunbookStepExecutionStatus.Running,
            startedAt: startedAt.toISOString(),
          },
        ],
        startedAt,
        writtenEarly,
      ),
    ]);

    await runTick();

    expect(updateOneById).not.toHaveBeenCalled();
    expect(updateColumnsByIdWithoutHooks.mock.calls[0]![0]).toMatchObject({
      data: {
        stuckAfter: new Date(
          startedAt.getTime() + 61 * 60_000 + STUCK_EXECUTION_GRACE_IN_MS,
        ),
      },
      expectedData: {
        status: RunbookExecutionStatus.Running,
        stuckAfter: writtenEarly,
      },
      skipUpdateDateColumn: true,
    });
  });

  test("one written in the last few minutes is not failed, even with a step still marked Running past its window: as before, the grace period after a write is the Worker's", async () => {
    /*
     * A run picked up again writes itself Running before it marks its step
     * Running again. The sweep asked Postgres only for executions written
     * over five minutes ago; it still never fails one inside that time, and
     * gives it until the five minutes are up.
     */
    const writtenAt: Date = minutesAgo(1);

    findBy.mockResolvedValueOnce([
      makeExecution(
        [
          {
            step: makeStep(RunbookStepType.Bash, {
              timeoutInMs: 60_000,
              claimTimeoutInMs: 60_000,
            }),
            status: RunbookStepExecutionStatus.Running,
            startedAt: minutesAgo(90).toISOString(),
          },
        ],
        writtenAt,
        minutesAgo(83),
      ),
    ]);

    await runTick();

    expect(updateOneById).not.toHaveBeenCalled();
    expect(cancelJobsForExecution).not.toHaveBeenCalled();
    expect(updateColumnsByIdWithoutHooks.mock.calls[0]![0]).toMatchObject({
      data: {
        stuckAfter: new Date(writtenAt.getTime() + STUCK_EXECUTION_GRACE_IN_MS),
      },
      skipUpdateDateColumn: true,
    });
  });

  test("an execution past its step's window is failed with a reason naming the step", async () => {
    findBy.mockResolvedValueOnce([makeStuckExecution()]);

    await runTick();

    const data: Record<string, unknown> = lastUpdateData();
    expect(data["status"]).toBe(RunbookExecutionStatus.Failed);
    expect(data["completedAt"]).toBeInstanceOf(Date);
    expect(String(data["failureReason"])).toContain("Restore the database");
    expect(String(data["failureReason"])).toContain("restarted");
    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
  });

  test("one Running since before the deadline was written, and past it, is failed the same way", async () => {
    const stuck: RunbookExecution = makeStuckExecution();
    delete stuck.stuckAfter;

    findBy.mockResolvedValueOnce([]).mockResolvedValueOnce([stuck]);

    await runTick();

    expect(lastUpdateData()["status"]).toBe(RunbookExecutionStatus.Failed);
  });

  test("the interrupted step is failed too, and warns that it may have partially run", async () => {
    /*
     * Leaving a Running step under a Failed execution would read as "still
     * going" on the timeline. And the operator needs to know the script may
     * have done half its work before the Worker vanished.
     */
    findBy.mockResolvedValueOnce([makeStuckExecution()]);

    await runTick();

    const persisted: Array<RunbookStepExecutionState> = lastUpdateData()[
      "stepExecutions"
    ] as unknown as Array<RunbookStepExecutionState>;

    expect(persisted[0]!.status).toBe(RunbookStepExecutionStatus.Failed);
    expect(persisted[0]!.completedAt).toBeTruthy();
    expect(persisted[0]!.errorMessage).toContain("partially run");
  });

  test("outstanding agent jobs are cancelled so no agent starts work nobody is reading", async () => {
    findBy.mockResolvedValueOnce([makeStuckExecution()]);

    await runTick();

    expect(cancelJobsForExecution).toHaveBeenCalledWith({
      runbookExecutionId: new ObjectID("exec-1"),
    });
  });

  test("an execution whose Worker died between steps is failed on the grace margin alone", async () => {
    // No step is Running, so nothing is in flight and no allowance is owed.
    const updatedAt: Date = new Date(
      Date.now() - STUCK_EXECUTION_GRACE_IN_MS - 60_000,
    );

    findBy.mockResolvedValueOnce([
      makeExecution(
        [
          {
            step: makeStep(RunbookStepType.Bash),
            status: RunbookStepExecutionStatus.Completed,
          },
          {
            step: makeStep(RunbookStepType.Bash),
            status: RunbookStepExecutionStatus.Pending,
          },
        ],
        updatedAt,
        new Date(updatedAt.getTime() + STUCK_EXECUTION_GRACE_IN_MS),
      ),
    ]);

    await runTick();

    const data: Record<string, unknown> = lastUpdateData();
    expect(data["status"]).toBe(RunbookExecutionStatus.Failed);
    expect(String(data["failureReason"])).toContain("stopped making progress");
  });

  test("one execution that blows up does not stop the rest of the sweep", async () => {
    findBy.mockResolvedValueOnce([
      makeStuckExecution("exec-1"),
      makeStuckExecution("exec-2"),
    ]);

    updateOneById
      .mockRejectedValueOnce(new Error("database went away"))
      .mockResolvedValue(undefined);

    await runTick();

    expect(updateOneById).toHaveBeenCalledTimes(2);
  });

  test("a tick with nothing to do issues no writes", async () => {
    await runTick();

    expect(updateOneById).not.toHaveBeenCalled();
    expect(updateColumnsByIdWithoutHooks).not.toHaveBeenCalled();
    expect(cancelJobsForExecution).not.toHaveBeenCalled();
  });
});
