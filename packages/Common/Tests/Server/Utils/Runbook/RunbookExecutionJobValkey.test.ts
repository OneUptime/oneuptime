/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import {
  RUNBOOK_EXECUTION_JOB_NAME,
  getRunbookExecutionDeduplicationId,
  getRunbookExecutionJobOptions,
} from "../../../../Server/Utils/Runbook/RunbookExecutionJob";
import ObjectID from "../../../../Types/ObjectID";
import {
  TestRedisClient,
  connectTestRedis,
} from "../../TestingUtils/Redis/TestRedisClient";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A RUNBOOK EXECUTION'S RUNS, ON BULLMQ AND A REAL VALKEY (#12161).
 *
 * A run used to hold its queue job - one of a pod's 25 runbook slots - for
 * as long as its step's job waited on a Runner. Now it parks: it queues its
 * next look (a delayed job) and gives its job back, and the Runner's result
 * queues it again. Every job of an execution carries the execution as its
 * deduplication id (RunbookExecutionJob), and only BullMQ and Valkey say
 * what that does, so this asks them:
 *
 *   - 50 parked runs hold no slot: a 51st run starts at once on a worker
 *     of 25;
 *   - a run queued while one of the same execution runs starts after it,
 *     never beside it, once however often it was queued;
 *   - a run queued while the execution's next look waits takes its place;
 *   - a look a run queues while it runs is kept, with its delay.
 *
 * Against the Valkey CI starts (localhost:6310), or the one
 * RUNBOOK_EXECUTION_JOB_TEST_REDIS_URL names.
 */

const redisUrl: string | undefined =
  process.env["RUNBOOK_EXECUTION_JOB_TEST_REDIS_URL"];

function connection(): BullMQ.ConnectionOptions {
  if (redisUrl) {
    const url: URL = new URL(redisUrl);

    return {
      host: url.hostname,
      port: Number(url.port || 6379),
      ...(url.username ? { username: decodeURIComponent(url.username) } : {}),
      ...(url.password ? { password: decodeURIComponent(url.password) } : {}),
      maxRetriesPerRequest: null,
    };
  }

  return {
    ...getTestRedisConnectionOptions(),
    lazyConnect: false,
    maxRetriesPerRequest: null,
  };
}

// A pod's runbook slots (RUNBOOK_CONCURRENCY's default).
const SLOTS: number = 25;
const HOUR_MS: number = 60 * 60 * 1000;

let bullmq: typeof BullMQ;
let client: TestRedisClient;
let queue: BullMQ.Queue;
let workers: Array<BullMQ.Worker> = [];
let isReady: boolean = false;

interface Run {
  executionId: string;
  startedAt: number;
  endedAt?: number;
}

async function waitFor(
  isDone: () => boolean,
  timeoutMs: number = 10_000,
): Promise<void> {
  const until: number = Date.now() + timeoutMs;

  while (!isDone() && Date.now() < until) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });
  }
}

// Queues a run of the execution, as QueueRunbook.addExecutionToQueue does.
async function queueRun(
  executionId: string,
  delayInMs?: number,
): Promise<void> {
  await queue.add(
    RUNBOOK_EXECUTION_JOB_NAME,
    { runbookExecutionId: executionId },
    getRunbookExecutionJobOptions({
      runbookExecutionId: executionId,
      delayInMs,
    }),
  );
}

function startWorker(
  concurrency: number,
  run: (executionId: string) => Promise<void>,
): BullMQ.Worker {
  const worker: BullMQ.Worker = new bullmq.Worker(
    queue.name,
    async (job: BullMQ.Job): Promise<void> => {
      await run(String(job.data["runbookExecutionId"]));
    },
    { connection: connection(), concurrency },
  );
  workers.push(worker);
  return worker;
}

beforeAll(async () => {
  // First, as it gives up at once: without a Valkey the suite fails now.
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;
});

beforeEach(async () => {
  queue = new bullmq.Queue(`runbook-${ObjectID.generate().toString()}`, {
    connection: connection(),
    skipVersionCheck: true,
  });
  await queue.waitUntilReady();
  isReady = true;
});

afterEach(async () => {
  for (const worker of workers) {
    await worker.close(true);
  }
  workers = [];

  if (isReady) {
    await queue.obliterate({ force: true });
    await queue.close();
    isReady = false;
  }
});

afterAll(async () => {
  await client?.quit();
});

describe("a runbook execution's runs on BullMQ", () => {
  test("50 runs parked on an offline Runner hold none of a pod's 25 slots: a 51st starts at once", async () => {
    const parked: Array<string> = [];
    const started: Array<string> = [];
    const other: string = ObjectID.generate().toString();

    startWorker(SLOTS, async (executionId: string): Promise<void> => {
      started.push(executionId);

      if (executionId !== other) {
        // Its step's job waits for a Runner: the run queues its next look, an hour on, and parks.
        await queueRun(executionId, HOUR_MS);
        parked.push(executionId);
      }
    });

    const waiting: Array<string> = Array.from({ length: 50 }, (): string => {
      return ObjectID.generate().toString();
    });

    for (const executionId of waiting) {
      await queueRun(executionId);
    }

    await waitFor(() => {
      return parked.length === 50;
    });
    expect(parked).toHaveLength(50);

    const queuedAt: number = Date.now();
    await queueRun(other);
    await waitFor(() => {
      return started.includes(other);
    });

    expect(started).toContain(other);
    expect(Date.now() - queuedAt).toBeLessThan(5_000);

    // Each parked run is one delayed look, and none holds a slot.
    expect(await queue.getDelayedCount()).toBe(50);
    expect(await queue.getActiveCount()).toBe(0);
  });

  test("a run queued while one of the same execution runs starts after it ends, never beside it - once, however often it was queued", async () => {
    const executionId: string = ObjectID.generate().toString();
    const runs: Array<Run> = [];
    let release: () => void = (): void => {
      return undefined;
    };
    const firstRunMayEnd: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        release = resolve;
      },
    );

    startWorker(SLOTS, async (id: string): Promise<void> => {
      const run: Run = { executionId: id, startedAt: Date.now() };
      runs.push(run);

      if (runs.length === 1) {
        await firstRunMayEnd;
      }

      run.endedAt = Date.now();
    });

    await queueRun(executionId);
    await waitFor(() => {
      return runs.length === 1;
    });

    // Three Runner results come in while it runs.
    await queueRun(executionId);
    await queueRun(executionId);
    await queueRun(executionId);

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 500);
    });
    expect(runs).toHaveLength(1);

    release();
    await waitFor(() => {
      return runs.length === 2 && runs[1]!.endedAt !== undefined;
    });
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 300);
    });

    expect(runs).toHaveLength(2);
    expect(runs[1]!.startedAt).toBeGreaterThanOrEqual(runs[0]!.endedAt!);
  });

  test("a run queued while the execution's next look waits takes its place: the result does not wait for the look", async () => {
    const executionId: string = ObjectID.generate().toString();
    const runs: Array<string> = [];

    await queueRun(executionId, HOUR_MS);
    expect(await queue.getDelayedCount()).toBe(1);

    startWorker(SLOTS, async (id: string): Promise<void> => {
      runs.push(id);
    });

    // The Runner's result.
    await queueRun(executionId);

    await waitFor(() => {
      return runs.length === 1;
    });

    expect(runs).toEqual([executionId]);
    expect(await queue.getDelayedCount()).toBe(0);
  });

  test("the look a run queues as it parks is kept, with its delay, and starts no run beside it", async () => {
    const executionId: string = ObjectID.generate().toString();
    let runs: number = 0;

    startWorker(SLOTS, async (): Promise<void> => {
      runs++;

      if (runs === 1) {
        await queueRun(executionId, HOUR_MS);
      }
    });

    await queueRun(executionId);
    await waitFor(() => {
      return runs === 1;
    });

    // Created when the run ends.
    let delayed: Array<BullMQ.Job> = [];
    const until: number = Date.now() + 5_000;
    while (delayed.length === 0 && Date.now() < until) {
      delayed = await queue.getDelayed();

      if (delayed.length === 0) {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 20);
        });
      }
    }

    expect(delayed).toHaveLength(1);
    expect(delayed[0]!.opts.delay).toBe(HOUR_MS);
    expect(delayed[0]!.opts.deduplication?.id).toBe(
      getRunbookExecutionDeduplicationId(executionId),
    );
    expect(runs).toBe(1);
  });

  test("a look queued after a result, while the run runs, takes the result's place: why a parking run reads its step's job once more", async () => {
    const executionId: string = ObjectID.generate().toString();
    let runs: number = 0;

    startWorker(SLOTS, async (): Promise<void> => {
      runs++;

      if (runs === 1) {
        // The Runner's result comes in, then the run queues its look.
        await queueRun(executionId);
        await queueRun(executionId, HOUR_MS);
      }
    });

    await queueRun(executionId);

    let delayed: Array<BullMQ.Job> = [];
    const until: number = Date.now() + 5_000;
    while (delayed.length === 0 && Date.now() < until) {
      delayed = await queue.getDelayed();

      if (delayed.length === 0) {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 20);
        });
      }
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 300);
    });

    // Only the look is left: no run for the result.
    expect(delayed).toHaveLength(1);
    expect(runs).toBe(1);
  });
});
