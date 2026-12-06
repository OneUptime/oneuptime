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
import { Job, Queue as BullQueue, Worker } from "bullmq";

/*
 * A DEDUPLICATED ADD IS ONE CALL TO VALKEY, AND A SCHEDULE'S FAN-OUT ONE
 * PIPELINE A THOUSAND (#12156), against a real Valkey and real BullMQ.
 *
 * Queue.addJob looked for a stored job with the job's id before every add,
 * and removed it: a call to Valkey for each job (an HGETALL), two when it
 * found one. A deduplicated job's id is nearly always fresh, so it found
 * nothing, and the deduplication id keeps a second job from waiting anyway.
 * Now a deduplicated job looks no more unless it asks to replace a stored
 * job (replaceExisting), as "Read now" does, and the schedules of Data
 * Security and Data Observability queue all their jobs together
 * (Queue.addJobs).
 *
 * Valkey's own command counts (INFO commandstats) say what each add cost.
 * Jobs are finished by hand (Worker.getNextJob, Job.moveToCompleted), as a
 * worker finishes them. The Worker queue is renamed, so parallel Jest
 * workers sharing one Valkey cannot touch each other's jobs.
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
 *     npx jest Tests/Server/Infrastructure/QueueDeduplicatedAddsValkey.test.ts
 */

jest.mock("bullmq", () => {
  return jest.requireActual("bullmq/dist/cjs/index.js");
});

jest.mock("../../../Server/Utils/Logger");

jest.mock("../../../Server/Infrastructure/Queue", () => {
  const actual: Record<string, unknown> & {
    QueueName: Record<string, string>;
  } = jest.requireActual("../../../Server/Infrastructure/Queue") as Record<
    string,
    unknown
  > & { QueueName: Record<string, string> };
  actual.QueueName["Worker"] =
    `DeduplicatedAddsTest-${process.pid}-${Date.now()}`;
  return { ...actual, __esModule: true };
});

import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import CloudConnectionScheduler from "../../../Server/Utils/CloudConnection/CloudConnectionScheduler";
import { queueDataSecurityDiscoveryForEach } from "../../../Server/Utils/DataSecurity/DataSecurityJobs";
import ObjectID from "../../../Types/ObjectID";
import type { SpyInstance } from "jest-mock";

jest.setTimeout(300_000);

const TOKEN: string = "deduplicated-adds-test";
const ADDS: number = 1000;

let worker: Worker | null = null;

function client(): ClientType {
  return Redis.getClient()!;
}

function queue(): ReturnType<typeof Queue.getQueue> {
  return Queue.getQueue(QueueName.Worker);
}

// Valkey's count of each command since the last reset.
async function commandCounts(): Promise<Record<string, number>> {
  const info: string = (await client().info("commandstats")) as string;
  const counts: Record<string, number> = {};

  for (const line of info.split("\n")) {
    const match: RegExpMatchArray | null = line.match(
      /^cmdstat_([^:]+):calls=(\d+)/,
    );

    if (match) {
      counts[match[1]!] = Number(match[2]);
    }
  }

  return counts;
}

async function resetCommandCounts(): Promise<void> {
  await client().config("RESETSTAT");
}

// A job a worker takes, then finishes.
async function takeNext(): Promise<Job> {
  const job: Job | undefined = await worker!.getNextJob(TOKEN, {
    block: false,
  });

  expect(job).toBeDefined();

  return job!;
}

describe("a deduplicated add, against a real Valkey", () => {
  beforeAll(async () => {
    await Redis.connect();
    await queue().obliterate({ force: true });
    worker = new Worker(QueueName.Worker, null, {
      connection: Redis.getRedisOptions(),
      autorun: false,
    });

    // The queue's once-a-process sweep of finished jobs, out of the counts.
    await Queue.addJob(
      QueueName.Worker,
      "warm-up",
      "WarmUp",
      {},
      { deduplication: { id: "warm-up" } },
    );
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 1000);
    });
  });

  afterEach(async () => {
    await queue().obliterate({ force: true });
  });

  afterAll(async () => {
    // Open connections would keep the Jest worker from exiting.
    await worker?.close();
    await queue().obliterate({ force: true });
    await queue().close();
    await Redis.disconnect();
  });

  test("1,000 deduplicated adds are 1,000 calls to Valkey, where they were 2,000", async () => {
    const add: (index: number, replaceExisting: boolean) => Promise<Job> = (
      index: number,
      replaceExisting: boolean,
    ): Promise<Job> => {
      return Queue.addJob(
        QueueName.Worker,
        `data-observability-usage-${index}-${ObjectID.generate().toString()}`,
        "DataObservability:DiscoverTableUsage",
        { projectId: String(index) },
        {
          deduplication: {
            id: `data-observability-usage-${index}`,
            keepLastIfActive: true,
          },
          removeWhenDone: true,
          // As every add did before: look for a stored job first.
          ...(replaceExisting ? { replaceExisting: true } : {}),
        },
      );
    };

    await resetCommandCounts();
    for (let index: number = 0; index < ADDS; index++) {
      await add(index, true);
    }
    const before: Record<string, number> = await commandCounts();

    await queue().obliterate({ force: true });

    await resetCommandCounts();
    for (let index: number = 0; index < ADDS; index++) {
      await add(index, false);
    }
    const after: Record<string, number> = await commandCounts();

    /*
     * The queue's own calls: a look for a stored job (HGETALL), and the add
     * script (EVALSHA), one call whatever it runs inside Valkey.
     */
    expect(before["hgetall"]).toBe(ADDS);
    expect(before["evalsha"]).toBe(ADDS);

    expect(after["hgetall"]).toBeUndefined();
    expect(after["evalsha"]).toBe(ADDS);
    expect(await queue().getWaitingCount()).toBe(ADDS);
  });

  test("a schedule's 2,500 jobs go in three pipelines, with no look for a stored job, and deduplication still holds", async () => {
    const projects: Array<ObjectID> = Array.from(
      { length: 2500 },
      (): ObjectID => {
        return ObjectID.generate();
      },
    );
    const addBulk: SpyInstance<ReturnType<typeof Queue.getQueue>["addBulk"]> =
      /*
       * On whichever of the queue's BullMQ queues adds them: one added
       * outside a queue job goes through the fail-fast client's
       * (QueueUnavailable, #12923).
       */
      jest.spyOn(BullQueue.prototype, "addBulk");

    try {
      await resetCommandCounts();
      expect(await queueDataSecurityDiscoveryForEach(projects)).toBe(2500);
      const counts: Record<string, number> = await commandCounts();

      expect(
        addBulk.mock.calls.map(
          (call: Parameters<ReturnType<typeof Queue.getQueue>["addBulk"]>) => {
            return call[0].length;
          },
        ),
      ).toEqual([1000, 1000, 500]);
      expect(counts["hgetall"]).toBeUndefined();
      expect(await queue().getWaitingCount()).toBe(2500);

      const job: Job | undefined = (await queue().getWaiting(0, 0))[0];

      expect(job!.name).toBe("DataSecurity:DiscoverProject");
      expect(job!.opts.removeOnComplete).toBe(true);
      expect(job!.opts.deduplication?.id).toBe(
        `data-security-discover-${(job!.data as { projectId: string }).projectId}`,
      );

      // The next run while they wait: every one is deduplicated, none added.
      expect(await queueDataSecurityDiscoveryForEach(projects)).toBe(2500);
      expect(await queue().getWaitingCount()).toBe(2500);
    } finally {
      addBulk.mockRestore();
    }
  });

  test("one still running keeps the next run after it, as keepLastIfActive says", async () => {
    const project: ObjectID = ObjectID.generate();

    await queueDataSecurityDiscoveryForEach([project]);

    const running: Job = await takeNext();

    // Asked again while it runs: kept for after it, not waiting beside it.
    await queueDataSecurityDiscoveryForEach([project]);
    expect(await queue().getWaitingCount()).toBe(0);

    await running.moveToCompleted("done", TOKEN, false);

    const next: Job = await takeNext();

    expect(next.id).not.toBe(running.id);
    expect(next.data).toEqual(running.data);
  });

  test("an id still stored is left to BullMQ: the job it has stays, and nothing is added", async () => {
    await Queue.addJob(
      QueueName.Worker,
      "fixed-id",
      "FixedId",
      { run: 1 },
      { deduplication: { id: "fixed" } },
    );
    await (await takeNext()).moveToCompleted("done", TOKEN, false);

    await Queue.addJob(
      QueueName.Worker,
      "fixed-id",
      "FixedId",
      { run: 2 },
      { deduplication: { id: "fixed" } },
    );

    const stored: Job | undefined = await queue().getJob("fixed-id");

    expect(await stored!.getState()).toBe("completed");
    expect(stored!.data).toMatchObject({ run: 1 });
    expect(await queue().getWaitingCount()).toBe(0);
  });

  test("Read now in the minute of a read that is done replaces it, so the connection is read again", async () => {
    const connection: ObjectID = ObjectID.generate();
    const minute: number = Math.floor(Date.now() / 60_000) * 60_000;

    await CloudConnectionScheduler.enqueue(connection, new Date(minute + 1000));
    const read: Job = await takeNext();
    await read.moveToCompleted("done", TOKEN, false);

    await CloudConnectionScheduler.enqueue(
      connection,
      new Date(minute + 30_000),
    );

    const again: Job | undefined = await queue().getJob(read.id!);

    expect(await again!.getState()).toBe("waiting");
    expect(await queue().getWaitingCount()).toBe(1);
  });
});
