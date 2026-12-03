/*
 * The queue hand-over against a real Valkey and real BullMQ: the cache
 * Valkey is the suite's database, the queue Valkey another database of the
 * same server (VALKEY_QUEUE_DB, which splits the queues off just as another
 * host does). What the in-memory stand-ins of QueueHandover.test.ts (Common)
 * take on trust is held here: DUMP, RESTORE and BUSYKEY; BullMQ refusing to
 * remove a job a worker holds the lock of; a job's options, deduplication id
 * and delay surviving the move; a scheduler's runs left behind; a BullMQ
 * worker connected to the cache Valkey, seen through CLIENT LIST, holding
 * every pass up until it closes; an active job an old pod left moved once
 * its lock is gone.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310 and `npm
 * test` exports its settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16379:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16379 \
 *     npx jest Tests/Workers/QueueHandoverValkey.test.ts
 *
 * Only a queue and a key prefix of this suite's own are touched (and the
 * hand-over's lock, on the other database), and they are removed afterwards.
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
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

import type { ClientType } from "Common/Server/Infrastructure/Redis";
import type {
  QueueHandoverEnvironment,
  QueueHandoverPassResult,
} from "Common/Server/Infrastructure/QueueHandover";
import type { QueueName } from "Common/Server/Infrastructure/Queue";
import type { TestBullMqWorker } from "Common/Tests/Server/TestingUtils/Queue/TestBullMqWorker";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";

type RedisModule = typeof import("Common/Server/Infrastructure/Redis");
type QueueModule = typeof import("Common/Server/Infrastructure/Queue");
type QueueHandoverModule =
  typeof import("Common/Server/Infrastructure/QueueHandover");
type TestBullMqWorkerModule =
  typeof import("Common/Tests/Server/TestingUtils/Queue/TestBullMqWorker");

interface TestJob {
  id?: string | undefined;
  name: string;
  data: Record<string, unknown>;
  opts: Record<string, unknown>;
  priority: number;
  getState: () => Promise<string>;
}

interface TestBullQueue {
  add: (
    name: string,
    data: Record<string, unknown>,
    opts?: Record<string, unknown>,
  ) => Promise<TestJob>;
  getJob: (jobId: string) => Promise<TestJob | undefined>;
  getWorkers: () => Promise<Array<Record<string, string>>>;
  obliterate: (opts: { force: boolean }) => Promise<void>;
  close: () => Promise<void>;
}

const SUFFIX: string = `${process.pid}-${Date.now()}`;
const QUEUE: QueueName = `QueueHandoverTest-${SUFFIX}` as QueueName;
const PREFIX: string = `queue-handover-test-${SUFFIX}:body:`;
const DELAYED_SCORE_MULTIPLIER: number = 0x1000;

let Redis: RedisModule["default"];
let Queue: QueueModule["default"];
let QueueHandover: QueueHandoverModule["default"];
let lockKey: string;
let environment: QueueHandoverEnvironment;
let cache: ClientType;
let queueValkey: ClientType;
let sourceQueue: TestBullQueue;
let targetQueue: TestBullQueue;

// Put back afterwards: a later suite in this worker must see the queues unsplit.
const queueDbBefore: string | undefined = process.env["VALKEY_QUEUE_DB"];

/*
 * The modules are loaded in beforeAll, after the queue database is set, so
 * their loading counts against the hook: generous, for a busy machine.
 */
const SETUP_TIMEOUT_MS: number = 10 * 60 * 1000;
const TEST_TIMEOUT_MS: number = 2 * 60 * 1000;

async function waitFor(condition: () => boolean): Promise<void> {
  const deadline: number = Date.now() + 60_000;

  while (!condition()) {
    if (Date.now() > deadline) {
      throw new Error("Timed out waiting for the queue Valkey to connect.");
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 50);
    });
  }
}

beforeAll(async () => {
  const cacheDb: number = Number(
    process.env["VALKEY_DB"] || process.env["REDIS_DB"] || 0,
  );

  // Another database of the same server: the queues are split off.
  process.env["VALKEY_QUEUE_DB"] = String(cacheDb === 15 ? 14 : 15);
  jest.resetModules();

  Redis = ((await import("Common/Server/Infrastructure/Redis")) as RedisModule)
    .default;
  Queue = ((await import("Common/Server/Infrastructure/Queue")) as QueueModule)
    .default;
  const handover: QueueHandoverModule = (await import(
    "Common/Server/Infrastructure/QueueHandover"
  )) as QueueHandoverModule;
  QueueHandover = handover.default;
  lockKey = handover.QUEUE_HANDOVER_LOCK_KEY;

  expect(Redis.isQueueValkeySeparate()).toBe(true);

  await Redis.connect();
  await waitFor(() => {
    return Redis.isJobDataConnected();
  });

  cache = Redis.getClient()!;
  queueValkey = Redis.getJobDataClient()!;

  environment = {
    ...QueueHandover.getDefaultEnvironment(),
    queueNames: [QUEUE],
    keyPrefixes: [PREFIX],
  };

  // The old pods' queue, on the cache Valkey, and the new one.
  sourceQueue = environment.getSourceQueue(QUEUE) as unknown as TestBullQueue;
  targetQueue = Queue.getQueue(QUEUE) as unknown as TestBullQueue;
}, SETUP_TIMEOUT_MS);

afterAll(async () => {
  await sourceQueue?.obliterate({ force: true }).catch(() => {});
  await targetQueue?.obliterate({ force: true }).catch(() => {});
  await targetQueue?.close().catch(() => {});

  for (const client of [cache, queueValkey]) {
    if (!client) {
      continue;
    }

    const [, keys]: [string, Array<string>] = await client.scan(
      "0",
      "MATCH",
      `${PREFIX}*`,
      "COUNT",
      10_000,
    );

    if (keys.length > 0) {
      await client.del(...keys);
    }
  }

  await queueValkey?.del(lockKey);
  await QueueHandover?.stop();
  await Redis?.disconnect();

  if (queueDbBefore === undefined) {
    delete process.env["VALKEY_QUEUE_DB"];
  } else {
    process.env["VALKEY_QUEUE_DB"] = queueDbBefore;
  }
}, TEST_TIMEOUT_MS);

describe("QueueHandover on Valkey", () => {
  test(
    "moves the waiting jobs and the data they read to the queue Valkey, and leaves what is not its to move",
    async () => {
      // The data: one body to move, one the queue Valkey has a newer copy of.
      await cache.set(`${PREFIX}1`, "otlp-1", "PX", 3_600_000);
      await cache.set(`${PREFIX}2`, "older");
      await queueValkey.set(`${PREFIX}2`, "newer");

      // The jobs an old pod queued on the cache Valkey.
      const queuedAtMs: number = Date.now();

      await sourceQueue.add(
        "ProcessTelemetry",
        { bodyKey: `${PREFIX}1` },
        {
          jobId: "handover-wait",
          attempts: 3,
          backoff: { type: "exponential", delay: 5000 },
          removeOnComplete: true,
          deduplication: { id: "handover-dedup", keepLastIfActive: true },
        },
      );
      await sourceQueue.add(
        "FollowUp",
        { monitorId: "m-1" },
        { jobId: "handover-delayed", delay: 120_000 },
      );
      await sourceQueue.add(
        "ProcessLogs",
        { batch: 1 },
        { jobId: "handover-prioritized", priority: 7 },
      );
      await sourceQueue.add(
        "Cron",
        {},
        { jobId: "handover-cron", repeat: { every: 3_600_000 } },
      );
      await sourceQueue.add("Running", {}, { jobId: "handover-locked" });
      // An old pod's worker took it: it holds the job's lock.
      await cache.set(
        `bull:${QUEUE}:handover-locked:lock`,
        "old-pod-token",
        "PX",
        60_000,
      );

      const result: QueueHandoverPassResult =
        await QueueHandover.runPass(environment);

      // The data, first.
      expect(result.copiedKeys).toBe(1);
      expect(result.keysAlreadyThere).toBe(1);
      expect(await queueValkey.get(`${PREFIX}1`)).toBe("otlp-1");
      expect(await queueValkey.pttl(`${PREFIX}1`)).toBeGreaterThan(3_000_000);
      expect(await cache.exists(`${PREFIX}1`)).toBe(0);
      expect(await queueValkey.get(`${PREFIX}2`)).toBe("newer");
      expect(await cache.get(`${PREFIX}2`)).toBe("older");

      // The jobs.
      expect(result.movedJobs[QUEUE]).toBe(3);
      expect(result.jobsLeftToOldPods).toBe(1);
      expect(result.schedulerJobsSkipped).toBe(1);

      const waiting: TestJob | undefined =
        await targetQueue.getJob("handover-wait");
      expect(waiting?.name).toBe("ProcessTelemetry");
      expect(waiting?.data).toEqual(
        expect.objectContaining({ bodyKey: `${PREFIX}1` }),
      );
      expect(await waiting?.getState()).toBe("waiting");
      expect(waiting?.opts).toEqual(
        expect.objectContaining({
          attempts: 3,
          backoff: { type: "exponential", delay: 5000 },
          removeOnComplete: true,
          deduplication: { id: "handover-dedup", keepLastIfActive: true },
        }),
      );
      // Its deduplication id moved with it.
      expect(await queueValkey.get(`bull:${QUEUE}:de:handover-dedup`)).toBe(
        "handover-wait",
      );
      expect(await cache.exists(`bull:${QUEUE}:de:handover-dedup`)).toBe(0);

      const delayed: TestJob | undefined =
        await targetQueue.getJob("handover-delayed");
      expect(await delayed?.getState()).toBe("delayed");
      const score: string | null = await queueValkey.zscore(
        `bull:${QUEUE}:delayed`,
        "handover-delayed",
      );
      const dueAtMs: number = Math.floor(
        Number(score) / DELAYED_SCORE_MULTIPLIER,
      );
      // Due when it was due on the cache Valkey, give or take the test's own time.
      expect(dueAtMs).toBeGreaterThanOrEqual(queuedAtMs + 120_000 - 1_000);
      expect(dueAtMs).toBeLessThanOrEqual(Date.now() + 120_000 + 1_000);

      const prioritized: TestJob | undefined = await targetQueue.getJob(
        "handover-prioritized",
      );
      expect(await prioritized?.getState()).toBe("prioritized");
      expect(prioritized?.priority).toBe(7);

      // Gone from the cache Valkey, but for the scheduler's run and the running job.
      expect(await sourceQueue.getJob("handover-wait")).toBeUndefined();
      expect(await sourceQueue.getJob("handover-delayed")).toBeUndefined();
      expect(await sourceQueue.getJob("handover-locked")).toBeDefined();
      const sourceDelayed: Array<string> = await cache.zrange(
        `bull:${QUEUE}:delayed`,
        0,
        -1,
      );
      expect(
        sourceDelayed.some((jobId: string) => {
          return jobId.startsWith("repeat:");
        }),
      ).toBe(true);
      const targetDelayed: Array<string> = await queueValkey.zrange(
        `bull:${QUEUE}:delayed`,
        0,
        -1,
      );
      expect(targetDelayed).toEqual(["handover-delayed"]);
      expect(await targetQueue.getJob("handover-locked")).toBeUndefined();

      // The lock is given back.
      expect(await queueValkey.exists(lockKey)).toBe(0);
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "once the old pod lets go of a job, the next pass moves it",
    async () => {
      await cache.del(`bull:${QUEUE}:handover-locked:lock`);

      const result: QueueHandoverPassResult =
        await QueueHandover.runPass(environment);

      expect(result.movedJobs[QUEUE]).toBe(1);
      expect(result.jobsLeftToOldPods).toBe(0);
      expect(await targetQueue.getJob("handover-locked")).toBeDefined();
      expect(await sourceQueue.getJob("handover-locked")).toBeUndefined();
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "while a worker of the old settings is connected to the cache Valkey nothing is handed over; once it closes, everything is",
    async () => {
      const { connectIdleTestWorker } = (await import(
        "Common/Tests/Server/TestingUtils/Queue/TestBullMqWorker"
      )) as TestBullMqWorkerModule;

      // An old pod's worker of this queue, on the cache Valkey's database.
      const worker: TestBullMqWorker = await connectIdleTestWorker(
        QUEUE,
        Redis.getRedisOptions({ allowBlockingCommands: true }),
      );

      try {
        await cache.set(`${PREFIX}blocked`, "otlp-blocked", "PX", 3_600_000);
        await sourceQueue.add(
          "ProcessTelemetry",
          { bodyKey: `${PREFIX}blocked` },
          { jobId: "handover-blocked" },
        );

        const blocked: QueueHandoverPassResult =
          await QueueHandover.runPass(environment);

        expect(blocked.skippedBecause).toBe("old-workers");
        expect(blocked.oldWorkersOn).toBe(QUEUE);
        // Not even the data its jobs read was touched.
        expect(await cache.get(`${PREFIX}blocked`)).toBe("otlp-blocked");
        expect(await queueValkey.exists(`${PREFIX}blocked`)).toBe(0);
        expect(await sourceQueue.getJob("handover-blocked")).toBeDefined();
        expect(await targetQueue.getJob("handover-blocked")).toBeUndefined();
      } finally {
        await worker.close();
      }

      // Its connection leaves CLIENT LIST.
      const cacheDb: string = String(Redis.getRedisOptions().db ?? 0);
      const deadline: number = Date.now() + 30_000;

      while (
        (await sourceQueue.getWorkers()).some(
          (listed: Record<string, string>) => {
            return listed["db"] === cacheDb;
          },
        )
      ) {
        if (Date.now() > deadline) {
          throw new Error("The closed worker is still listed.");
        }

        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 100);
        });
      }

      /*
       * A new pod's worker of the same queue, on the queue Valkey - another
       * database of this server, so CLIENT LIST lists it, under the same
       * name: it is no old pod's, and holds nothing up.
       */
      const newPodWorker: TestBullMqWorker = await connectIdleTestWorker(
        QUEUE,
        Redis.getBullMQOptions(),
      );

      let result: QueueHandoverPassResult;

      try {
        expect(
          (await sourceQueue.getWorkers()).some(
            (listed: Record<string, string>) => {
              return listed["db"] !== cacheDb;
            },
          ),
        ).toBe(true);

        result = await QueueHandover.runPass(environment);
      } finally {
        await newPodWorker.close();
      }

      expect(result.skippedBecause).toBeUndefined();
      expect(result.movedJobs[QUEUE]).toBe(1);
      expect(await queueValkey.get(`${PREFIX}blocked`)).toBe("otlp-blocked");
      expect(await cache.exists(`${PREFIX}blocked`)).toBe(0);
      expect(await targetQueue.getJob("handover-blocked")).toBeDefined();
      expect(await sourceQueue.getJob("handover-blocked")).toBeUndefined();
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "an active job an old pod left is moved once its lock is gone, and not before",
    async () => {
      await sourceQueue.add("Stalled", { n: 1 }, { jobId: "handover-stalled" });
      await sourceQueue.add("Held", { n: 2 }, { jobId: "handover-held" });

      // An old pod's worker took both and stopped; one's lock has not run out.
      for (const jobId of ["handover-stalled", "handover-held"]) {
        await cache.lrem(`bull:${QUEUE}:wait`, 0, jobId);
        await cache.lpush(`bull:${QUEUE}:active`, jobId);
      }

      await cache.set(
        `bull:${QUEUE}:handover-held:lock`,
        "stopped-pod-token",
        "PX",
        60_000,
      );

      const result: QueueHandoverPassResult =
        await QueueHandover.runPass(environment);

      expect(result.movedJobs[QUEUE]).toBe(1);
      expect(result.jobsLeftToOldPods).toBe(1);
      const moved: TestJob | undefined =
        await targetQueue.getJob("handover-stalled");
      expect(moved?.data).toEqual(expect.objectContaining({ n: 1 }));
      expect(await moved?.getState()).toBe("waiting");
      expect(await sourceQueue.getJob("handover-stalled")).toBeUndefined();
      expect(await cache.lrange(`bull:${QUEUE}:active`, 0, -1)).toEqual([
        "handover-held",
      ]);

      // Its lock runs out: the next pass moves it.
      await cache.del(`bull:${QUEUE}:handover-held:lock`);

      const next: QueueHandoverPassResult =
        await QueueHandover.runPass(environment);

      expect(next.movedJobs[QUEUE]).toBe(1);
      expect(await targetQueue.getJob("handover-held")).toBeDefined();
      expect(await cache.llen(`bull:${QUEUE}:active`)).toBe(0);
    },
    TEST_TIMEOUT_MS,
  );

  test(
    "with only a scheduler's runs left on the cache Valkey, a pass has nothing to do",
    async () => {
      const result: QueueHandoverPassResult =
        await QueueHandover.runPass(environment);

      expect(result.skippedBecause).toBe("nothing-to-do");
    },
    TEST_TIMEOUT_MS,
  );
});
