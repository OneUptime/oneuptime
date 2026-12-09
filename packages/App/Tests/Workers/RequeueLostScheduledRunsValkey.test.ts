/*
 * A RUNBOOK RUN WHOSE QUEUE JOB WAS LOST, AGAINST A REAL VALKEY AND REAL
 * BULLMQ (#12934).
 *
 * A run is saved Scheduled and its job added to the Runbook queue. When
 * Valkey restarts without keeping its data, or the job fails before the run
 * is marked Running, the job is gone and the run waited Scheduled for good,
 * keeping its runbook's schedule from starting another. Here
 * Runbook:RequeueLostScheduledRuns runs as RunCron hands it its run, with
 * QueueRunbook, RunbookLostRuns and BullMQ's own Lua for real, on a Runbook
 * queue of this suite's own, and the runs in a table stood in for:
 *
 *   - a run whose job was lost with everything Valkey held is queued again,
 *     once, and a worker takes it: five minutes after it was queued, at the
 *     next pass, so within ten;
 *   - a run whose job failed before the run was marked Running is queued
 *     again too;
 *   - a run whose job still waits - for a day, after it was queued again as
 *     often as a run is - or that a worker runs is neither queued again nor
 *     failed;
 *   - a run whose job was lost a day after it was queued is failed, with
 *     why: it no longer keeps its schedule from running.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16934:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16934 \
 *     npx jest Tests/Workers/RequeueLostScheduledRunsValkey.test.ts
 *
 * The queue has a name of its own, and is removed afterwards.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  type QueueModule = {
    default: unknown;
    QueueName: Record<string, string>;
  };

  const actual: QueueModule = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as QueueModule;

  actual.QueueName["Runbook"] =
    `RequeueLostRunsTest-${process.pid}-${Date.now()}`;

  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    ...(jest.requireActual("Common/Server/Utils/Logger") as Record<
      string,
      unknown
    >),
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

// The job's schedule and run, as RunCron is handed them.
const mockCapturedJobs: Record<
  string,
  { options: { schedule: string }; run: () => Promise<void> }
> = {};

jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (
        jobName: string,
        options: { schedule: string },
        run: () => Promise<void>,
      ): void => {
        mockCapturedJobs[jobName] = { options, run };
      },
    ),
  };
});

import "../../FeatureSet/Workers/Jobs/Runbook/RequeueLostScheduledRuns";
import QueueRunbook from "../../FeatureSet/Runbook/Services/QueueRunbook";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import { type FindOperator } from "Common/Server/Types/Database/QueryHelper";
import {
  RUNBOOK_EXECUTION_JOB_NAME,
  getRunbookExecutionDeduplicationId,
} from "Common/Server/Utils/Runbook/RunbookExecutionJob";
import {
  RUNBOOK_LOST_RUN_GRACE_IN_MS,
  RUNBOOK_LOST_RUN_MAX_REQUEUES,
  RUNBOOK_RUN_LOST_TOO_LONG_REASON,
} from "Common/Server/Utils/Runbook/RunbookLostRuns";
import { ACTIVE_RUNBOOK_EXECUTION_STATUSES } from "Common/Server/Utils/Runbook/RunbookScheduler";
import OwnChangeRecorder from "Common/Server/Utils/Telemetry/ChangeDetection/OwnChangeRecorder";
import {
  TestBullMqWorker,
  connectIdleTestWorker,
} from "Common/Tests/Server/TestingUtils/Queue/TestBullMqWorker";
import ObjectID from "Common/Types/ObjectID";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

jest.setTimeout(120_000);

const JOB_NAME: string = "Runbook:RequeueLostScheduledRuns";
const TOKEN: string = "requeue-lost-runs-test";
const MINUTE_MS: number = 60 * 1000;

interface QueueJob {
  id?: string | undefined;
  name: string;
  data: Record<string, unknown>;
  moveToFailed: (
    error: Error,
    token: string,
    fetchNext: boolean,
  ) => Promise<unknown>;
}

// The runs, as the table holds them.
let rows: Map<string, RunbookExecution>;
let worker: TestBullMqWorker;

function queue(): ReturnType<typeof Queue.getQueue> {
  return Queue.getQueue(QueueName.Runbook);
}

function saveScheduledRun(data: {
  minutesScheduled: number;
  requeueCount?: number;
}): string {
  const run: RunbookExecution = new RunbookExecution();
  run._id = ObjectID.generate().toString();
  run.projectId = ObjectID.generate();
  run.runbookId = ObjectID.generate();
  run.runbookNameSnapshot = "Nightly restore drill";
  run.status = RunbookExecutionStatus.Scheduled;
  run.requeueCount = data.requeueCount ?? 0;
  run.updatedAt = new Date(Date.now() - data.minutesScheduled * MINUTE_MS);
  rows.set(run._id, run);
  return run._id;
}

function row(id: string): RunbookExecution {
  return rows.get(id)!;
}

// The job the execution's deduplication id names, as BullMQ keeps it.
async function jobIdOf(executionId: string): Promise<string | null> {
  return await queue().getDeduplicationJobId(
    getRunbookExecutionDeduplicationId(executionId),
  );
}

// Valkey restarts and keeps nothing: every key of the queue is gone.
async function loseEverythingValkeyHeld(): Promise<void> {
  const client: ClientType = (await queue().client) as unknown as ClientType;
  const keys: Array<string> = await client.keys(`bull:${QueueName.Runbook}:*`);

  if (keys.length > 0) {
    await client.del(...keys);
  }
}

async function runPass(): Promise<void> {
  await mockCapturedJobs[JOB_NAME]!.run();
}

beforeAll(async () => {
  await Redis.connect();
  worker = await connectIdleTestWorker(
    QueueName.Runbook,
    Redis.getRedisOptions(),
  );
});

beforeEach(() => {
  rows = new Map<string, RunbookExecution>();

  // The runs Scheduled before the query's time, the one waiting longest first.
  jest
    .spyOn(RunbookExecutionService, "findBy")
    .mockImplementation((async (findBy: {
      query: { status: string; updatedAt: FindOperator<Date> };
      limit: number;
      skip: number;
    }): Promise<Array<RunbookExecution>> => {
      const before: Date = Object.values(
        findBy.query.updatedAt.objectLiteralParameters || {},
      )[0] as Date;

      return Array.from(rows.values())
        .filter((run: RunbookExecution): boolean => {
          return (
            run.status === findBy.query.status &&
            run.updatedAt!.getTime() < before.getTime()
          );
        })
        .sort((a: RunbookExecution, b: RunbookExecution): number => {
          return a.updatedAt!.getTime() - b.updatedAt!.getTime();
        })
        .slice(findBy.skip, findBy.skip + findBy.limit);
    }) as never);

  // A write held to what the row holds, as Postgres holds it.
  jest
    .spyOn(RunbookExecutionService, "compareAndSetColumnsByIdWithoutHooks")
    .mockImplementation((async (input: {
      id: ObjectID;
      data: Record<string, unknown>;
      expectedData: Record<string, unknown>;
    }): Promise<boolean> => {
      const stored: RunbookExecution | undefined = rows.get(
        input.id.toString(),
      );

      if (
        !stored ||
        !Object.entries(input.expectedData).every(
          ([column, value]: [string, unknown]): boolean => {
            return (
              (stored as unknown as Record<string, unknown>)[column] === value
            );
          },
        )
      ) {
        return false;
      }

      Object.assign(stored, input.data);
      return true;
    }) as never);

  jest
    .spyOn(OwnChangeRecorder, "recordRunbookExecutions")
    .mockImplementation((): void => {
      return undefined;
    });
});

afterEach(async () => {
  jest.restoreAllMocks();
  await queue().obliterate({ force: true });
});

afterAll(async () => {
  // Open connections would keep the Jest worker from exiting.
  await worker.close();
  await queue().obliterate({ force: true });
  await queue().close();
  await Redis.disconnect();
});

describe("Runbook:RequeueLostScheduledRuns, on a real Valkey", () => {
  test("looks every five minutes for the job of each run Scheduled five minutes or more: a lost run starts within ten", () => {
    expect(mockCapturedJobs[JOB_NAME]!.options.schedule).toBe(
      EVERY_FIVE_MINUTE,
    );
    expect(RUNBOOK_LOST_RUN_GRACE_IN_MS + 5 * MINUTE_MS).toBeLessThanOrEqual(
      10 * MINUTE_MS,
    );
  });

  test("a Scheduled run whose job was lost when Valkey restarted is queued again, once, and a worker takes it", async () => {
    const lost: string = saveScheduledRun({ minutesScheduled: 6 });
    await QueueRunbook.addExecutionToQueue({
      runbookExecutionId: new ObjectID(lost),
    });
    expect(await jobIdOf(lost)).not.toBeNull();

    await loseEverythingValkeyHeld();
    expect(await jobIdOf(lost)).toBeNull();

    await runPass();

    expect(row(lost).status).toBe(RunbookExecutionStatus.Scheduled);
    expect(row(lost).requeueCount).toBe(1);
    expect(row(lost).lastRequeuedAt).toBeInstanceOf(Date);
    expect(await queue().getWaitingCount()).toBe(1);

    // A pass that comes again finds the job there: nothing more is added.
    await runPass();
    expect(row(lost).requeueCount).toBe(1);
    expect(await queue().getWaitingCount()).toBe(1);

    const taken: QueueJob | undefined = (await worker.getNextJob(TOKEN, {
      block: false,
    })) as QueueJob | undefined;

    expect(taken?.name).toBe(RUNBOOK_EXECUTION_JOB_NAME);
    expect(taken?.data["runbookExecutionId"]).toBe(lost);
  });

  test("a Scheduled run whose job failed before the run was marked Running is queued again", async () => {
    const failed: string = saveScheduledRun({ minutesScheduled: 12 });
    await QueueRunbook.addExecutionToQueue({
      runbookExecutionId: new ObjectID(failed),
    });

    const job: QueueJob = (await worker.getNextJob(TOKEN, {
      block: false,
    })) as QueueJob;
    await job.moveToFailed(new Error("The worker stopped."), TOKEN, false);
    expect(await queue().getFailedCount()).toBe(1);

    await runPass();

    expect(row(failed).requeueCount).toBe(1);
    expect(await queue().getWaitingCount()).toBe(1);
    expect(await jobIdOf(failed)).not.toBe(job.id);
  });

  test("a Scheduled run whose job still waits, or runs, is neither queued again nor failed, however long it has waited", async () => {
    const waiting: string = saveScheduledRun({
      minutesScheduled: 30 * 60,
      requeueCount: RUNBOOK_LOST_RUN_MAX_REQUEUES,
    });
    const running: string = saveScheduledRun({ minutesScheduled: 10 });

    await QueueRunbook.addExecutionToQueue({
      runbookExecutionId: new ObjectID(running),
    });
    // A worker has taken it, and is yet to mark the run Running.
    await worker.getNextJob(TOKEN, { block: false });
    await QueueRunbook.addExecutionToQueue({
      runbookExecutionId: new ObjectID(waiting),
    });

    const waitingJobId: string | null = await jobIdOf(waiting);
    const runningJobId: string | null = await jobIdOf(running);

    await runPass();

    for (const id of [waiting, running]) {
      expect(row(id).status).toBe(RunbookExecutionStatus.Scheduled);
      expect(row(id).lastRequeuedAt).toBeUndefined();
    }
    expect(row(waiting).requeueCount).toBe(RUNBOOK_LOST_RUN_MAX_REQUEUES);
    expect(row(running).requeueCount).toBe(0);
    expect(await jobIdOf(waiting)).toBe(waitingJobId);
    expect(await jobIdOf(running)).toBe(runningJobId);
    expect(await queue().getWaitingCount()).toBe(1);
    expect(await queue().getActiveCount()).toBe(1);
  });

  test("a Scheduled run whose job was lost a day after it was queued is failed, with why, and keeps its schedule from running no more", async () => {
    const stale: string = saveScheduledRun({ minutesScheduled: 25 * 60 });

    await runPass();

    expect(row(stale).status).toBe(RunbookExecutionStatus.Failed);
    expect(row(stale).failureReason).toBe(RUNBOOK_RUN_LOST_TOO_LONG_REASON);
    expect(row(stale).completedAt).toBeInstanceOf(Date);
    expect(ACTIVE_RUNBOOK_EXECUTION_STATUSES).not.toContain(row(stale).status);
    expect(await queue().getWaitingCount()).toBe(0);
  });

  test("a run Scheduled less than five minutes ago is not looked at", async () => {
    const fresh: string = saveScheduledRun({ minutesScheduled: 2 });

    await runPass();

    expect(row(fresh).requeueCount).toBe(0);
    expect(row(fresh).lastRequeuedAt).toBeUndefined();
    expect(await queue().getWaitingCount()).toBe(0);
  });
});
