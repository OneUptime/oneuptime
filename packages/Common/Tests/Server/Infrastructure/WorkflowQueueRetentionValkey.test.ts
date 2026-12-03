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
 * THE WORKFLOW QUEUE KEEPS 100 FINISHED RUNS, FOR AN HOUR (#12155), against
 * a real Valkey and real BullMQ: BullMQ trims a queue's finished jobs as each
 * job finishes, by the job's own options, so what is kept is Valkey's to say.
 *
 * A run's job carried what its trigger started with, and the queue kept 500
 * completed and 100 failed runs with no age limit: up to 600 payloads, in a
 * Valkey that refuses every write once it is full. Its WorkflowLog row is
 * the run's record. Now it keeps 100 completed runs for an hour and 100
 * failed ones for a day.
 *
 * The runs are finished by hand (Worker.getNextJob, Job.moveToCompleted), as
 * a worker finishes them, so the time they finished at can be set. The queue
 * is renamed, so parallel Jest workers sharing one Valkey cannot touch each
 * other's jobs.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite hands Queue the real one, from its CommonJS build, and
 * resolves packages as Node does (the options above), as
 * NetworkSiteRollupQueueValkey.test.ts does: by the browser's condition,
 * msgpackr, which BullMQ reads, is its ES module build.
 *
 * It needs Valkey: CI's test-setup.sh starts one, and `npm test` exports its
 * settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16918:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16918 \
 *     npx jest Tests/Server/Infrastructure/WorkflowQueueRetentionValkey.test.ts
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
  actual.QueueName["Workflow"] =
    `WorkflowRetentionTest-${process.pid}-${Date.now()}`;
  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import type { SpyInstance } from "jest-mock";

jest.setTimeout(300_000);

const RUNS: number = 10_000;
const HOUR_MS: number = 60 * 60 * 1000;
const TOKEN: string = "workflow-retention-test";

let worker: Worker | null = null;

function client(): ClientType {
  return Redis.getClient()!;
}

function runId(index: number): string {
  return `run-${index}`;
}

// Queued as QueueWorkflow queues a run: through Queue, with its options.
async function queueRuns(from: number, count: number): Promise<void> {
  for (let start: number = from; start < from + count; start += 1000) {
    const jobs: Array<QueueBulkJobInput> = [];
    for (
      let index: number = start;
      index < Math.min(start + 1000, from + count);
      index++
    ) {
      jobs.push({ jobId: runId(index), jobName: runId(index), data: {} });
    }
    await Queue.addJobs(QueueName.Workflow, jobs);
  }
}

// Each queued run taken and finished, as a worker does, `msAgo` back.
async function finishRuns(
  how: "completed" | "failed",
  msAgo: number = 0,
): Promise<number> {
  const realNow: () => number = Date.now;
  const now: SpyInstance<typeof Date.now> | null =
    msAgo > 0
      ? jest.spyOn(Date, "now").mockImplementation((): number => {
          return realNow() - msAgo;
        })
      : null;

  let finished: number = 0;

  try {
    for (;;) {
      const job: Job | undefined = await worker!.getNextJob(TOKEN, {
        block: false,
      });

      if (!job) {
        break;
      }

      if (how === "completed") {
        await job.moveToCompleted("done", TOKEN, false);
      } else {
        await job.moveToFailed(new Error("The run timed out."), TOKEN, false);
      }

      finished++;
    }
  } finally {
    now?.mockRestore();
  }

  return finished;
}

// How many of runs [from, from + count) still have a hash in Valkey.
async function hashesLeft(from: number, count: number): Promise<number> {
  let left: number = 0;

  for (let start: number = from; start < from + count; start += 1000) {
    const pipeline: ReturnType<ClientType["pipeline"]> = client().pipeline();
    for (
      let index: number = start;
      index < Math.min(start + 1000, from + count);
      index++
    ) {
      pipeline.exists(`bull:${QueueName.Workflow}:${runId(index)}`);
    }
    const results: Array<[Error | null, unknown]> =
      ((await pipeline.exec()) as Array<[Error | null, unknown]>) || [];
    left += results.filter(([, exists]: [Error | null, unknown]) => {
      return exists === 1;
    }).length;
  }

  return left;
}

describe("the Workflow queue's finished runs (real Valkey)", () => {
  beforeAll(async () => {
    await Redis.connect();
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
    worker = new Worker(QueueName.Workflow, null, {
      connection: Redis.getRedisOptions(),
      autorun: false,
    });
  });

  afterEach(async () => {
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
  });

  afterAll(async () => {
    // Open connections would keep the Jest worker from exiting.
    await worker?.close();
    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });
    await Queue.getQueue(QueueName.Workflow).close();
    await Redis.disconnect();
  });

  test("each run's job is queued to be kept as the Workflow queue keeps them", async () => {
    await queueRuns(0, 1);

    const job: Job | undefined = await Queue.getQueue(
      QueueName.Workflow,
    ).getJob(runId(0));

    expect(job!.opts.removeOnComplete).toEqual({ age: 60 * 60, count: 100 });
    expect(job!.opts.removeOnFail).toEqual({ age: 24 * 60 * 60, count: 100 });
  });

  test(`after ${RUNS} runs, 100 completed runs are left, and no other run's hash`, async () => {
    await queueRuns(0, RUNS);

    expect(await finishRuns("completed")).toBe(RUNS);

    expect(await Queue.getQueue(QueueName.Workflow).getCompletedCount()).toBe(
      100,
    );
    // The last 100 runs, and nothing of the 9,900 before them.
    expect(await hashesLeft(0, RUNS - 100)).toBe(0);
    expect(await hashesLeft(RUNS - 100, 100)).toBe(100);
  });

  test("a run that completed over an hour ago is gone once another completes", async () => {
    await queueRuns(0, 30);
    expect(await finishRuns("completed", 2 * HOUR_MS)).toBe(30);
    expect(await Queue.getQueue(QueueName.Workflow).getCompletedCount()).toBe(
      30,
    );

    await queueRuns(30, 5);
    await finishRuns("completed");

    expect(await Queue.getQueue(QueueName.Workflow).getCompletedCount()).toBe(
      5,
    );
    expect(await hashesLeft(0, 30)).toBe(0);
    expect(await hashesLeft(30, 5)).toBe(5);
  });

  test("100 failed runs are kept, and none over a day old", async () => {
    await queueRuns(0, 150);
    await finishRuns("failed");

    expect(await Queue.getQueue(QueueName.Workflow).getFailedCount()).toBe(100);
    expect(await hashesLeft(0, 50)).toBe(0);

    await Queue.getQueue(QueueName.Workflow).obliterate({ force: true });

    await queueRuns(0, 20);
    await finishRuns("failed", 25 * HOUR_MS);
    await queueRuns(20, 1);
    await finishRuns("failed");

    expect(await Queue.getQueue(QueueName.Workflow).getFailedCount()).toBe(1);
    expect(await hashesLeft(0, 20)).toBe(0);
  });

  test("a failure an hour old is kept, unlike a completed run", async () => {
    await queueRuns(0, 10);
    await finishRuns("failed", 2 * HOUR_MS);
    await queueRuns(10, 1);
    await finishRuns("failed");

    expect(await Queue.getQueue(QueueName.Workflow).getFailedCount()).toBe(11);
  });
});
