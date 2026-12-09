import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * #12929: EACH RUN OF A SCHEDULED JOB LEAVES ITS RECORD.
 *
 * OneUptime Health says when a scheduled job stops running or keeps
 * failing from a record each run leaves in Valkey (ScheduledJobRuns), with
 * or without an OpenTelemetry exporter: how the run ended - it succeeded,
 * failed, ran past its time limit, or was skipped because its previous run
 * was still going. And every process that loads the jobs lists them, with
 * their schedule, queue, and the dispatcher of those that have one.
 */

// Valkey's leases: key -> holder and when the lease lapses (fake time).
const mockLeases: Map<string, { holder: string; expiresAt: number }> =
  new Map();
let mockNextHolder: number = 0;

class MockLockTimeoutError extends Error {}

jest.mock("Common/Server/Infrastructure/Semaphore", () => {
  type Held = { key: string; identifier: string; lockTimeout: number };

  const isHeldBy: (held: Held) => boolean = (held: Held): boolean => {
    const lease: { holder: string; expiresAt: number } | undefined =
      mockLeases.get(held.key);
    return Boolean(
      lease && lease.holder === held.identifier && lease.expiresAt > Date.now(),
    );
  };

  return {
    __esModule: true,
    SemaphoreLockTimeoutError: MockLockTimeoutError,
    default: {
      lock: jest.fn(
        async (data: {
          key: string;
          namespace: string;
          lockTimeout: number;
        }): Promise<Held> => {
          const key: string = `${data.namespace}-${data.key}`;
          const lease: { holder: string; expiresAt: number } | undefined =
            mockLeases.get(key);

          if (lease && lease.expiresAt > Date.now()) {
            throw new MockLockTimeoutError(`Acquire mutex ${key} timeout`);
          }

          const identifier: string = `run-${++mockNextHolder}`;
          mockLeases.set(key, {
            holder: identifier,
            expiresAt: Date.now() + data.lockTimeout,
          });

          return { key, identifier, lockTimeout: data.lockTimeout };
        },
      ),
      keepLock: jest.fn(async (held: Held): Promise<boolean> => {
        if (!isHeldBy(held)) {
          return false;
        }

        mockLeases.set(held.key, {
          holder: held.identifier,
          expiresAt: Date.now() + held.lockTimeout,
        });
        return true;
      }),
      release: jest.fn(async (held: Held): Promise<void> => {
        if (isHeldBy(held)) {
          mockLeases.delete(held.key);
        }
      }),
    },
  };
});

// This process is connected to Valkey (CronLock takes no lock without it).
jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(() => {
        return { status: "ready" };
      }),
      getRedisOptions: jest.fn(() => {
        return {};
      }),
    },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Worker: "Worker",
      WorkerCritical: "WorkerCritical",
      WorkerNotifications: "WorkerNotifications",
    },
    default: {
      addJob: jest.fn(async () => {}),
      removeRepeatableByName: jest.fn(async () => {}),
    },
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

jest.mock("Common/Server/Utils/InstanceHealth/ScheduledJobRuns", () => {
  return {
    __esModule: true,
    default: { record: jest.fn(async () => {}) },
  };
});

import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import ScheduledJobRuns, {
  ScheduledJobRun,
} from "Common/Server/Utils/InstanceHealth/ScheduledJobRuns";
import TimeoutException from "Common/Types/Exception/TimeoutException";
import { ScheduledJobOutcome } from "Common/Types/InstallationHealth/ScheduledJobsHealth";
import { EVERY_FIVE_MINUTE, EVERY_MINUTE } from "Common/Utils/CronTime";
import RunCron, {
  buildCronJobFunction,
  getScheduledJobOutcome,
} from "../../../FeatureSet/Workers/Utils/Cron";
import CronRunReport from "../../../FeatureSet/Workers/Utils/CronRunReport";
import JobDictionary, {
  ScheduledJobRegistration,
  WorkerJobFunction,
} from "../../../FeatureSet/Workers/Utils/JobDictionary";

type AnyMock = jest.Mock;

const JOB_NAME: string = "Certificates:Renew";
const FIVE_MINUTES: number = 5 * 60 * 1000;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

async function settle(): Promise<void> {
  for (let tick: number = 0; tick < 20; tick++) {
    await Promise.resolve();
  }
}

// Moves fake time on in steps, letting each step's promises settle.
async function advance(ms: number, stepMs: number = 1000): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));
    await settle();
  }
}

// The job as the Worker queue runs it: with its time limit (RunWorkerJob).
function runAsQueueJob(job: WorkerJobFunction): Promise<void> {
  return QueueWorker.runJobWithTimeout(
    FIVE_MINUTES,
    (deadline: JobDeadline) => {
      return job(undefined, deadline);
    },
  );
}

function jobOf(
  runFunction: (deadline: JobDeadline, report: CronRunReport) => Promise<void>,
): WorkerJobFunction {
  return buildCronJobFunction({
    jobName: JOB_NAME,
    options: {},
    runFunction: runFunction as never,
  });
}

// The records written, in order.
function records(): Array<ScheduledJobRun> {
  return (ScheduledJobRuns.record as unknown as AnyMock).mock.calls.map(
    (call: Array<unknown>): ScheduledJobRun => {
      return call[0] as ScheduledJobRun;
    },
  );
}

function outcomes(): Array<ScheduledJobOutcome> {
  return records().map((run: ScheduledJobRun): ScheduledJobOutcome => {
    return run.outcome;
  });
}

beforeEach(() => {
  // Node's performance and hrtime are read-only: Jest 28 cannot fake them.
  jest.useFakeTimers({ doNotFake: ["performance", "hrtime"] });
  jest.setSystemTime(NOW);
  mockLeases.clear();
  (ScheduledJobRuns.record as unknown as AnyMock).mockReset();
  (ScheduledJobRuns.record as unknown as AnyMock).mockResolvedValue(undefined);
});

afterEach(() => {
  jest.clearAllTimers();
  jest.useRealTimers();
});

describe("a run's record", () => {
  test("says the run succeeded, when it started, and when it finished", async () => {
    await runAsQueueJob(
      jobOf(async (): Promise<void> => {
        jest.setSystemTime(new Date(NOW.getTime() + 2500));
      }),
    );

    expect(records()).toEqual([
      {
        jobName: JOB_NAME,
        outcome: ScheduledJobOutcome.Success,
        startedAt: NOW,
        finishedAt: new Date(NOW.getTime() + 2500),
        error: undefined,
      },
    ]);
  });

  test("of a run that threw says it failed, with the error, and the job still fails", async () => {
    const failure: Error = new Error("ACME account not found");

    await expect(
      runAsQueueJob(
        jobOf(async (): Promise<void> => {
          throw failure;
        }),
      ),
    ).rejects.toBe(failure);

    expect(records()[0]).toMatchObject({
      outcome: ScheduledJobOutcome.Failed,
      error: failure,
    });
  });

  test("of a run that reported a failure and went on says it failed, with the error it reported (#12930)", async () => {
    const failure: Error = new Error("3 of 40 certificates failed");

    await expect(
      runAsQueueJob(
        jobOf(
          async (
            _deadline: JobDeadline,
            report: CronRunReport,
          ): Promise<void> => {
            report.failed(failure);
          },
        ),
      ),
    ).rejects.toBe(failure);

    expect(records()[0]).toMatchObject({
      outcome: ScheduledJobOutcome.Failed,
      error: failure,
    });
  });

  test("of a run skipped while the previous one was still going says it was skipped", async () => {
    let finishFirst!: () => void;
    const job: WorkerJobFunction = jobOf(async (): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        finishFirst = resolve;
      });
    });

    const first: Promise<void> = runAsQueueJob(job);
    await settle();
    await runAsQueueJob(job);

    expect(outcomes()).toEqual([ScheduledJobOutcome.Skipped]);

    finishFirst();
    await first;

    expect(outcomes()).toEqual([
      ScheduledJobOutcome.Skipped,
      ScheduledJobOutcome.Success,
    ]);
  });

  test("of a run that threw for its time limit says it timed out", async () => {
    const run: Promise<void> = runAsQueueJob(
      jobOf(async (deadline: JobDeadline): Promise<void> => {
        await new Promise<void>((resolve: () => void) => {
          deadline.onPassed(() => {
            resolve();
          });
        });
        deadline.throwIfPassed();
      }),
    );
    const failed: Promise<unknown> = run.catch((err: unknown) => {
      return err;
    });

    await advance(FIVE_MINUTES + 1000);

    expect(await failed).toBeInstanceOf(TimeoutException);
    expect(outcomes()).toEqual([ScheduledJobOutcome.TimedOut]);
  });

  test("of a run still going past its time limit and grace says it timed out, when it ends", async () => {
    let finish!: () => void;
    const run: Promise<void> = runAsQueueJob(
      jobOf(async (): Promise<void> => {
        await new Promise<void>((resolve: () => void) => {
          finish = resolve;
        });
      }),
    );
    const failed: Promise<unknown> = run.catch((err: unknown) => {
      return err;
    });

    await advance(FIVE_MINUTES + JOB_DEADLINE_GRACE_MS + 5000, 5000);
    expect(await failed).toBeInstanceOf(TimeoutException);

    finish();
    await settle();

    expect(records()[0]).toMatchObject({
      outcome: ScheduledJobOutcome.TimedOut,
    });
    expect((records()[0]!.error as Error).message).toBe(
      `${JOB_NAME} was still running past its time limit.`,
    );
  });

  test("of a run that stopped at its time limit and returned says it succeeded: its next run carries on", async () => {
    const run: Promise<void> = runAsQueueJob(
      jobOf(async (deadline: JobDeadline): Promise<void> => {
        await new Promise<void>((resolve: () => void) => {
          deadline.onPassed(() => {
            resolve();
          });
        });
      }),
    );

    await advance(FIVE_MINUTES + 1000);
    await run;

    expect(outcomes()).toEqual([ScheduledJobOutcome.Success]);
  });

  test("that Valkey does not take never fails the run", async () => {
    (ScheduledJobRuns.record as unknown as AnyMock).mockRejectedValue(
      new Error("Cache is not connected"),
    );

    await expect(
      runAsQueueJob(jobOf(async (): Promise<void> => {})),
    ).resolves.toBeUndefined();
  });
});

describe("how a run ended", () => {
  const deadlineEndingAt: (endsAt: Date) => JobDeadline = (
    endsAt: Date,
  ): JobDeadline => {
    return new JobDeadline({ endsAt });
  };

  test("is skipped, whatever else holds, for a run that did not start", () => {
    expect(
      getScheduledJobOutcome({
        outcome: "skipped",
        error: undefined,
        deadline: JobDeadline.none(),
        finishedAt: NOW,
      }),
    ).toBe(ScheduledJobOutcome.Skipped);
  });

  test("is failed for an error before the time limit, even a timeout of the run's own", () => {
    expect(
      getScheduledJobOutcome({
        outcome: "error",
        error: new TimeoutException("Postgres query timed out"),
        deadline: deadlineEndingAt(new Date(NOW.getTime() + 60 * 1000)),
        finishedAt: NOW,
      }),
    ).toBe(ScheduledJobOutcome.Failed);
  });

  test("is success for a run with no time limit that returned", () => {
    expect(
      getScheduledJobOutcome({
        outcome: "success",
        error: undefined,
        deadline: JobDeadline.none(),
        finishedAt: NOW,
      }),
    ).toBe(ScheduledJobOutcome.Success);
  });
});

describe("the scheduled jobs a process lists", () => {
  const registered: (jobName: string) => ScheduledJobRegistration = (
    jobName: string,
  ): ScheduledJobRegistration => {
    const registration: ScheduledJobRegistration | undefined =
      JobDictionary.getScheduledJobs().find(
        (entry: ScheduledJobRegistration): boolean => {
          return entry.jobName === jobName;
        },
      );

    expect(registration).toBeDefined();

    return registration!;
  };

  test("are every job RunCron registers, with its schedule and queue", () => {
    RunCron(
      "Records:Plain",
      { schedule: EVERY_FIVE_MINUTE, runOnStartup: false },
      async (): Promise<void> => {},
    );

    expect(registered("Records:Plain")).toEqual({
      jobName: "Records:Plain",
      schedule: EVERY_FIVE_MINUTE,
      queueName: "Worker",
      isCritical: false,
      dispatchedBy: null,
    });
  });

  test("say which jobs page, escalate or check heartbeats", () => {
    RunCron(
      "IncomingRequestMonitor:CheckHeartbeat",
      { schedule: EVERY_MINUTE, runOnStartup: false },
      async (): Promise<void> => {},
    );

    expect(registered("IncomingRequestMonitor:CheckHeartbeat")).toMatchObject({
      queueName: "WorkerCritical",
      isCritical: true,
    });
  });

  test("name the dispatcher of a job that has no schedule of its own", () => {
    RunCron(
      "Records:Dispatched",
      {
        schedule: EVERY_MINUTE,
        runOnStartup: false,
        dispatchedBy: { jobName: "Records:Dispatcher", add: (): void => {} },
      },
      async (): Promise<void> => {},
    );

    expect(registered("Records:Dispatched").dispatchedBy).toBe(
      "Records:Dispatcher",
    );
  });

  test("judge a job its dispatcher could not take on by its own schedule", () => {
    RunCron(
      "Records:Refused",
      {
        schedule: EVERY_MINUTE,
        runOnStartup: false,
        dispatchedBy: {
          jobName: "Records:Dispatcher",
          add: (): void => {
            throw new Error("refused");
          },
        },
      },
      async (): Promise<void> => {},
    );

    expect(registered("Records:Refused").dispatchedBy).toBeNull();
  });

  test("are copies: what a reader does with them does not change the list", () => {
    RunCron(
      "Records:Copied",
      { schedule: EVERY_MINUTE, runOnStartup: false },
      async (): Promise<void> => {},
    );

    registered("Records:Copied").schedule = "changed";

    expect(registered("Records:Copied").schedule).toBe(EVERY_MINUTE);
  });
});
