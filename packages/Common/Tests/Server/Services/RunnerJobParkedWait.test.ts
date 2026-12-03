import RunnerJobService, {
  RUNNER_JOB_LOOK_WHILE_HELD_AT_SOONEST_MS,
  RUNNER_JOB_LOOK_WHILE_UNCLAIMED_AT_LATEST_MS,
  Service as RunnerJobServiceClass,
  getRunnerJobNextLookAt,
  getRunnerJobWaitDeadline,
} from "../../../Server/Services/RunnerJobService";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import RunnerJob from "../../../Models/DatabaseModels/RunnerJob";
import ObjectID from "../../../Types/ObjectID";
import RunnerJobOrigin from "../../../Types/Runbook/RunnerJobOrigin";
import RunnerJobStatus from "../../../Types/Runbook/RunnerJobStatus";
import logger from "../../../Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * A RUNBOOK STEP'S WAIT ON ITS RUNNER JOB PARKS (#12161).
 *
 * A run held its queue job - one of a pod's 25 runbook slots - for as long
 * as its step's job waited for a Runner and ran on one: up to an hour each.
 * Now the step waits a little (parkAfterMs), and its run parks until the
 * job's result wakes it (submitResult) or its next look is due
 * (getRunnerJobNextLookAt), where the deadlines no result reports - the
 * claim window, the Runner's lease, the whole window - are enforced.
 */

const JOB_ID: ObjectID = new ObjectID("7a1c3e50-0000-4000-8000-0000000000a1");
const AGENT_ID: ObjectID = new ObjectID("7a1c3e50-0000-4000-8000-0000000000a2");
const EXECUTION_ID: string = "7a1c3e50-0000-4000-8000-0000000000a3";

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

function at(msFromNow: number): Date {
  return new Date(NOW.getTime() + msFromNow);
}

describe("getRunnerJobWaitDeadline", () => {
  it("is the claim window and the execution window from the wait's start, and 5 s more", () => {
    expect(
      getRunnerJobWaitDeadline({
        waitStartedAt: NOW,
        claimTimeoutInMs: 2 * MINUTE,
        executionTimeoutInMs: 10 * MINUTE,
      }).toISOString(),
    ).toBe(at(12 * MINUTE + 5 * SECOND).toISOString());
  });
});

describe("getRunnerJobNextLookAt: when a parked step looks at its job again", () => {
  const farDeadline: Date = at(2 * 60 * MINUTE);

  function nextLook(data: {
    status: RunnerJobStatus;
    claimDeadlineAt?: Date | undefined;
    leaseExpiresAt?: Date | undefined;
    waitDeadline?: Date | undefined;
  }): string {
    return getRunnerJobNextLookAt({
      job: {
        status: data.status,
        claimDeadlineAt: data.claimDeadlineAt,
        leaseExpiresAt: data.leaseExpiresAt,
      },
      waitDeadline: data.waitDeadline || farDeadline,
      now: NOW,
    }).toISOString();
  }

  it("a job no Runner took: a second past its claim deadline", () => {
    expect(
      nextLook({
        status: RunnerJobStatus.Pending,
        claimDeadlineAt: at(2 * MINUTE),
      }),
    ).toBe(at(2 * MINUTE + SECOND).toISOString());
  });

  it("a job no Runner took, with an hour to be claimed: five minutes from now, so a lost wake-up costs five minutes at most", () => {
    expect(RUNNER_JOB_LOOK_WHILE_UNCLAIMED_AT_LATEST_MS).toBe(5 * MINUTE);
    expect(
      nextLook({
        status: RunnerJobStatus.Pending,
        claimDeadlineAt: at(60 * MINUTE),
      }),
    ).toBe(at(5 * MINUTE + SECOND).toISOString());
  });

  it.each([RunnerJobStatus.Claimed, RunnerJobStatus.Running])(
    "a job a Runner has (%s), its lease 30 s on: a minute from now - the heartbeat moves the lease every 15 s",
    (status: RunnerJobStatus) => {
      expect(RUNNER_JOB_LOOK_WHILE_HELD_AT_SOONEST_MS).toBe(MINUTE);
      expect(nextLook({ status, leaseExpiresAt: at(30 * SECOND) })).toBe(
        at(MINUTE + SECOND).toISOString(),
      );
    },
  );

  it("a job a Runner has, with a lease longer than a minute: a second past its lease", () => {
    expect(
      nextLook({
        status: RunnerJobStatus.Running,
        leaseExpiresAt: at(3 * MINUTE),
      }),
    ).toBe(at(3 * MINUTE + SECOND).toISOString());
  });

  it("never after the step's whole window", () => {
    expect(
      nextLook({
        status: RunnerJobStatus.Pending,
        claimDeadlineAt: at(2 * MINUTE),
        waitDeadline: at(20 * SECOND),
      }),
    ).toBe(at(21 * SECOND).toISOString());
    expect(
      nextLook({
        status: RunnerJobStatus.Running,
        leaseExpiresAt: at(30 * SECOND),
        waitDeadline: at(20 * SECOND),
      }),
    ).toBe(at(21 * SECOND).toISOString());
  });

  it("a deadline already past: a second from now", () => {
    expect(
      nextLook({
        status: RunnerJobStatus.Pending,
        claimDeadlineAt: at(-MINUTE),
      }),
    ).toBe(at(SECOND).toISOString());
  });
});

describe("RunnerJobService.pollUntilTerminal with parkAfterMs", () => {
  let rows: Array<Record<string, unknown>>;
  let reads: number;
  let timeoutSpy: SpyInstance<typeof RunnerJobService.timeoutJob>;

  beforeEach(() => {
    rows = [];
    reads = 0;
    jest
      .spyOn(RunnerJobServiceClass, "ensureTerminalSubscriber")
      .mockResolvedValue(false);
    jest
      .spyOn(RunnerJobService, "findOneById")
      .mockImplementation(async (): Promise<RunnerJob> => {
        const row: Record<string, unknown> =
          rows[Math.min(reads, rows.length - 1)]!;
        reads++;
        return row as unknown as RunnerJob;
      });
    timeoutSpy = jest
      .spyOn(RunnerJobService, "timeoutJob")
      .mockImplementation(
        async (data: { reason: string }): Promise<RunnerJob> => {
          return {
            status: RunnerJobStatus.TimedOut,
            errorMessage: data.reason,
          } as unknown as RunnerJob;
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function poll(parkAfterMs: number): Promise<RunnerJob> {
    return RunnerJobService.pollUntilTerminal({
      jobId: JOB_ID,
      claimTimeoutInMs: 60 * MINUTE,
      executionTimeoutInMs: 60 * MINUTE,
      parkAfterMs,
    });
  }

  it("0 reads the job once and gives back a job still in flight, not timed out", async () => {
    const claimDeadlineAt: Date = new Date(Date.now() + 10 * MINUTE);
    rows = [{ status: RunnerJobStatus.Pending, claimDeadlineAt }];

    const job: RunnerJob = await poll(0);

    expect(reads).toBe(1);
    expect(job.status).toBe(RunnerJobStatus.Pending);
    expect(job.claimDeadlineAt).toBe(claimDeadlineAt);
    expect(timeoutSpy).not.toHaveBeenCalled();
  });

  it("0 still times out a job no Runner took in its claim window: the look enforces it", async () => {
    rows = [
      {
        status: RunnerJobStatus.Pending,
        origin: RunnerJobOrigin.Runbook,
        claimDeadlineAt: new Date(Date.now() - SECOND),
      },
    ];

    const job: RunnerJob = await poll(0);

    expect(timeoutSpy).toHaveBeenCalledTimes(1);
    expect(job.status).toBe(RunnerJobStatus.TimedOut);
  });

  it("0 still times out a job whose Runner went quiet: its lease ran out", async () => {
    rows = [
      {
        status: RunnerJobStatus.Running,
        origin: RunnerJobOrigin.Runbook,
        leaseExpiresAt: new Date(Date.now() - SECOND),
      },
    ];

    const job: RunnerJob = await poll(0);

    expect(timeoutSpy).toHaveBeenCalledTimes(1);
    expect(job.status).toBe(RunnerJobStatus.TimedOut);
  });

  it("gives back the result that came in while it waited", async () => {
    rows = [
      {
        status: RunnerJobStatus.Running,
        leaseExpiresAt: new Date(Date.now() + 30 * SECOND),
      },
      { status: RunnerJobStatus.Succeeded, output: "restored" },
    ];

    const job: RunnerJob = await poll(5 * SECOND);

    expect(job.status).toBe(RunnerJobStatus.Succeeded);
    expect(reads).toBe(2);
  });

  it("stops waiting after parkAfterMs, the job still running", async () => {
    rows = [
      {
        status: RunnerJobStatus.Running,
        leaseExpiresAt: new Date(Date.now() + 30 * SECOND),
      },
    ];

    const startedAt: number = Date.now();
    const job: RunnerJob = await poll(1200);
    const waitedMs: number = Date.now() - startedAt;

    expect(job.status).toBe(RunnerJobStatus.Running);
    expect(waitedMs).toBeGreaterThanOrEqual(1150);
    expect(waitedMs).toBeLessThan(3000);
    // A read when it began, one each 500 ms, and one when its wait ran out.
    expect(reads).toBeGreaterThanOrEqual(3);
    expect(reads).toBeLessThanOrEqual(5);
    expect(timeoutSpy).not.toHaveBeenCalled();
  });
});

describe("RunnerJobService.submitResult wakes the run its step's job parked", () => {
  let returned: Array<Record<string, unknown>>;
  let sqls: Array<string>;
  let woken: Array<string>;

  beforeEach(() => {
    returned = [];
    sqls = [];
    woken = [];
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue({
      query: jest.fn().mockImplementation(async (sql: unknown) => {
        sqls.push(String(sql));
        return [returned, returned.length];
      }),
    } as never);
    RunnerJobServiceClass.registerRunbookStepJobFinishedListener(
      async (data: { runbookExecutionId: ObjectID }): Promise<void> => {
        woken.push(data.runbookExecutionId.toString());
      },
    );
  });

  afterEach(() => {
    RunnerJobServiceClass.registerRunbookStepJobFinishedListener(null);
    jest.restoreAllMocks();
  });

  async function submit(): Promise<boolean> {
    const accepted: boolean = await RunnerJobService.submitResult({
      jobId: JOB_ID,
      agentId: AGENT_ID,
      success: true,
      output: "restored",
      exitCode: 0,
    });

    // The wake-up is started, not awaited.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });

    return accepted;
  }

  it("reads whose step the job was from the same UPDATE", async () => {
    returned = [
      {
        _id: JOB_ID.toString(),
        origin: RunnerJobOrigin.Runbook,
        runbookExecutionId: EXECUTION_ID,
      },
    ];

    await submit();

    expect(sqls).toHaveLength(1);
    expect(sqls[0]).toContain(
      'RETURNING "_id", "origin", "runsOnGlobalRunner", "runbookExecutionId"',
    );
  });

  it("queues the run of a runbook step's execution", async () => {
    returned = [
      {
        _id: JOB_ID.toString(),
        origin: RunnerJobOrigin.Runbook,
        runbookExecutionId: EXECUTION_ID,
      },
    ];

    await expect(submit()).resolves.toBe(true);

    expect(woken).toEqual([EXECUTION_ID]);
  });

  it("queues nothing for a job of no runbook, nor for a result that was not the Runner's to write", async () => {
    returned = [
      {
        _id: JOB_ID.toString(),
        origin: RunnerJobOrigin.AiInvestigation,
        runbookExecutionId: null,
      },
    ];
    await expect(submit()).resolves.toBe(true);

    returned = [];
    await expect(submit()).resolves.toBe(false);

    expect(woken).toEqual([]);
  });

  it("takes the result even when the run cannot be queued: its next look finds it", async () => {
    RunnerJobServiceClass.registerRunbookStepJobFinishedListener(
      async (): Promise<void> => {
        throw new Error("Valkey is not answering");
      },
    );
    const errorSpy: SpyInstance<typeof logger.error> = jest
      .spyOn(logger, "error")
      .mockImplementation(() => {
        return undefined;
      });
    returned = [
      {
        _id: JOB_ID.toString(),
        origin: RunnerJobOrigin.Runbook,
        runbookExecutionId: EXECUTION_ID,
      },
    ];

    await expect(submit()).resolves.toBe(true);

    expect(
      errorSpy.mock.calls.some((call: Array<unknown>) => {
        return String(call[0]).includes(
          `Could not queue runbook execution ${EXECUTION_ID}`,
        );
      }),
    ).toBe(true);
  });
});
