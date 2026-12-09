/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Job, Worker } from "bullmq";

/*
 * A QUEUE'S FAILED JOBS, RETRIED OR DISCARDED FROM ONEUPTIME HEALTH (#12933),
 * against a real Valkey and real BullMQ: what goes back to wait, and what is
 * removed, is Valkey's to say.
 *
 *   - A retry puts each failed job back to wait, its data as it was, and
 *     it runs once more: one that fails again is kept again.
 *   - A discard removes each, with its data.
 *   - Either takes every failed job of the queue, or those of one job, by
 *     the name its failures are counted under ("RunWorkflow:<id>").
 *   - The startup sweep leaves the audit log's failed jobs, however old,
 *     and removes another queue's a day old, as before.
 *
 * The jobs are failed by hand (Worker.getNextJob, Job.moveToFailed), as a
 * worker fails them, so the time they failed at can be set. The queues are
 * renamed, so parallel Jest workers sharing one Valkey cannot touch each
 * other's jobs; Queue reads which queue is the audit log's when it sweeps,
 * so the renamed one is.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite hands Queue the real one, from its CommonJS build, and
 * resolves packages as Node does (the options above), as
 * WorkflowQueueRetentionValkey.test.ts does.
 *
 * It needs Valkey: CI's test-setup.sh starts one, and `npm test` exports its
 * settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16918:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16918 \
 *     npx jest Tests/Server/Infrastructure/QueueFailedJobsValkey.test.ts
 */

jest.mock("bullmq", () => {
  return jest.requireActual("bullmq/dist/cjs/index.js");
});

jest.mock("../../../Server/Utils/Logger");

jest.mock("../../../Server/Infrastructure/Queue", () => {
  const actual: {
    default: unknown;
    QueueName: Record<string, string>;
  } = jest.requireActual("../../../Server/Infrastructure/Queue") as {
    default: unknown;
    QueueName: Record<string, string>;
  };
  actual.QueueName["Worker"] =
    `FailedJobsWorkerTest-${process.pid}-${Date.now()}`;
  actual.QueueName["AuditLogWrite"] =
    `FailedJobsAuditLogWriteTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";
import QueueFailedJobs from "../../../Server/Infrastructure/QueueFailedJobs";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import type { SpyInstance } from "jest-mock";

jest.setTimeout(120_000);

const HOUR_MS: number = 60 * 60 * 1000;
const TOKEN: string = "failed-jobs-test";

// Two runs of one workflow, counted as one job: "RunWorkflow:<id>".
const RUN_A: string = "RunWorkflow:0123456789abcdef01234567";
const RUN_B: string = "RunWorkflow:89abcdef0123456701234567";
const REPORT: string = "Billing:Report";

const workers: Map<string, Worker> = new Map<string, Worker>();

function client(): ClientType {
  return Redis.getClient()!;
}

function workerOf(queueName: QueueName): Worker {
  let worker: Worker | undefined = workers.get(queueName);

  if (!worker) {
    worker = new Worker(queueName, null, {
      connection: Redis.getRedisOptions(),
      autorun: false,
    });
    workers.set(queueName, worker);
  }

  return worker;
}

async function clear(): Promise<void> {
  for (const queueName of [QueueName.Worker, QueueName.AuditLogWrite]) {
    await Queue.getQueue(queueName).obliterate({ force: true });
  }
}

// Each job named queued, as Queue queues it: one try.
async function queueJobs(
  queueName: QueueName,
  names: Array<string>,
): Promise<void> {
  for (const [index, name] of names.entries()) {
    await Queue.addJob(queueName, `job-${index}`, name, { index: index });
  }
}

// Each waiting job taken and failed, as a worker does, `msAgo` back.
async function failJobs(
  queueName: QueueName,
  msAgo: number = 0,
): Promise<number> {
  const realNow: () => number = Date.now;
  const now: SpyInstance<typeof Date.now> | null =
    msAgo > 0
      ? jest.spyOn(Date, "now").mockImplementation((): number => {
          return realNow() - msAgo;
        })
      : null;

  let failed: number = 0;

  try {
    for (;;) {
      const job: Job | undefined = await workerOf(queueName).getNextJob(TOKEN, {
        block: false,
      });

      if (!job) {
        break;
      }

      await job.moveToFailed(new Error("ClickHouse refused it."), TOKEN, false);
      failed++;
    }
  } finally {
    now?.mockRestore();
  }

  return failed;
}

// The names of the jobs waiting, in no order.
async function waitingNames(queueName: QueueName): Promise<Array<string>> {
  const jobs: Array<Job> = await Queue.getQueue(queueName).getWaiting();

  return jobs
    .map((job: Job): string => {
      return job.name;
    })
    .sort();
}

async function failedCount(queueName: QueueName): Promise<number> {
  return await Queue.getQueue(queueName).getFailedCount();
}

describe("a queue's failed jobs, retried or discarded (real Valkey)", () => {
  beforeAll(async () => {
    await Redis.connect();
    await clear();
  });

  afterEach(async () => {
    await clear();
  });

  afterAll(async () => {
    // Open connections would keep the Jest worker from exiting.
    for (const worker of workers.values()) {
      await worker.close();
    }
    await clear();
    await Queue.getQueue(QueueName.Worker).close();
    await Queue.getQueue(QueueName.AuditLogWrite).close();
    await Redis.disconnect();
  });

  test("are counted by the name their failures are counted under", async () => {
    await queueJobs(QueueName.Worker, [RUN_A, RUN_B, REPORT]);
    expect(await failJobs(QueueName.Worker)).toBe(3);

    expect(
      Object.fromEntries(
        await QueueFailedJobs.countKeptByName(QueueName.Worker),
      ),
    ).toEqual({ "RunWorkflow:<id>": 2, [REPORT]: 1 });
    expect(
      await QueueFailedJobs.countKeptByName(QueueName.AuditLogWrite),
    ).toEqual(new Map<string, number>());
  });

  test("a retry puts every failed job back to wait, with its data, and each runs once more", async () => {
    await queueJobs(QueueName.Worker, [RUN_A, RUN_B, REPORT]);
    await failJobs(QueueName.Worker);

    expect(await QueueFailedJobs.retry({ queueName: QueueName.Worker })).toBe(
      3,
    );

    expect(await failedCount(QueueName.Worker)).toBe(0);
    expect(await waitingNames(QueueName.Worker)).toEqual(
      [RUN_A, RUN_B, REPORT].sort(),
    );

    const job: Job | undefined = await Queue.getQueue(QueueName.Worker).getJob(
      "job-2",
    );
    expect(job?.data).toEqual({ index: 2 });
    expect(job?.failedReason).toBeFalsy();

    // Its tries are not given back: one that fails again is kept again.
    expect(await failJobs(QueueName.Worker)).toBe(3);
    expect(await failedCount(QueueName.Worker)).toBe(3);
  });

  test("a retry of one job puts back its failed jobs only", async () => {
    await queueJobs(QueueName.Worker, [RUN_A, RUN_B, REPORT]);
    await failJobs(QueueName.Worker);

    expect(
      await QueueFailedJobs.retry({
        queueName: QueueName.Worker,
        jobName: "RunWorkflow:<id>",
      }),
    ).toBe(2);

    expect(await waitingNames(QueueName.Worker)).toEqual([RUN_A, RUN_B].sort());
    expect(
      Object.fromEntries(
        await QueueFailedJobs.countKeptByName(QueueName.Worker),
      ),
    ).toEqual({ [REPORT]: 1 });
  });

  test("a discard removes every failed job, with its data", async () => {
    await queueJobs(QueueName.Worker, [RUN_A, RUN_B, REPORT]);
    await failJobs(QueueName.Worker, 2 * HOUR_MS);

    expect(await QueueFailedJobs.discard({ queueName: QueueName.Worker })).toBe(
      3,
    );

    expect(await failedCount(QueueName.Worker)).toBe(0);
    expect(await waitingNames(QueueName.Worker)).toEqual([]);
    expect(await client().exists(`bull:${QueueName.Worker}:job-0`)).toBe(0);
  });

  test("a discard of one job removes its failed jobs only", async () => {
    await queueJobs(QueueName.Worker, [RUN_A, RUN_B, REPORT]);
    await failJobs(QueueName.Worker);

    expect(
      await QueueFailedJobs.discard({
        queueName: QueueName.Worker,
        jobName: REPORT,
      }),
    ).toBe(1);

    expect(
      Object.fromEntries(
        await QueueFailedJobs.countKeptByName(QueueName.Worker),
      ),
    ).toEqual({ "RunWorkflow:<id>": 2 });
    expect(await client().exists(`bull:${QueueName.Worker}:job-2`)).toBe(0);
    expect(await client().exists(`bull:${QueueName.Worker}:job-0`)).toBe(1);
  });

  test("a job with no failed job left, or a queue with none, is 0, and nothing changes", async () => {
    await queueJobs(QueueName.Worker, [REPORT]);
    await failJobs(QueueName.Worker);

    expect(
      await QueueFailedJobs.retry({
        queueName: QueueName.Worker,
        jobName: "RunWorkflow:<id>",
      }),
    ).toBe(0);
    expect(
      await QueueFailedJobs.discard({
        queueName: QueueName.Worker,
        jobName: "RunWorkflow:<id>",
      }),
    ).toBe(0);
    expect(
      await QueueFailedJobs.retry({ queueName: QueueName.AuditLogWrite }),
    ).toBe(0);
    expect(await failedCount(QueueName.Worker)).toBe(1);
  });

  test("the startup sweep leaves the audit log's failed jobs a day and more after they failed, and removes another queue's", async () => {
    await queueJobs(QueueName.AuditLogWrite, ["AuditLog:Write"]);
    await queueJobs(QueueName.Worker, [REPORT]);
    await failJobs(QueueName.AuditLogWrite, 25 * HOUR_MS);
    await failJobs(QueueName.Worker, 25 * HOUR_MS);

    // As a process that starts: it sweeps each queue once.
    const internals: {
      cleanedQueueNames: Set<string>;
      cleanQueueOnStartup: (queueName: QueueName) => Promise<void>;
    } = Queue as unknown as {
      cleanedQueueNames: Set<string>;
      cleanQueueOnStartup: (queueName: QueueName) => Promise<void>;
    };

    for (const queueName of [QueueName.AuditLogWrite, QueueName.Worker]) {
      internals.cleanedQueueNames.delete(queueName);
      await internals.cleanQueueOnStartup(queueName);
    }

    expect(await failedCount(QueueName.AuditLogWrite)).toBe(1);
    expect(await failedCount(QueueName.Worker)).toBe(0);

    // And it is retried from OneUptime Health once ClickHouse takes it.
    expect(
      await QueueFailedJobs.retry({ queueName: QueueName.AuditLogWrite }),
    ).toBe(1);
    expect(await waitingNames(QueueName.AuditLogWrite)).toEqual([
      "AuditLog:Write",
    ]);
  });
});
