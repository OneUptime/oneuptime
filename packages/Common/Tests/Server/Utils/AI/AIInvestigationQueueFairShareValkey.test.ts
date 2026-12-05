/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import AIInvestigationQueue, {
  QueuedRunRef,
} from "../../../../Server/Utils/AI/SRE/InvestigationQueue";
import AIRunService from "../../../../Server/Services/AIRunService";
import Queue from "../../../../Server/Infrastructure/Queue";
import AIRunType from "../../../../Types/AI/AIRunType";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * THE AI QUEUE'S JOBS ON A REAL BULLMQ QUEUE (#12350).
 *
 * AIInvestigationQueueFairShare.test.ts checks the numbers the jobs are
 * sent with; only BullMQ answers in which order its workers then take them:
 * a job at 0 before any numbered one, the lowest number first, and jobs of
 * one number in the order they were sent. The jobs go through the queue's
 * own sending (sendToWorkers, Queue.addJob) onto a BullMQ queue of this
 * suite's own, which a worker of two slots then takes them from.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite loads the real one from its CommonJS build, and resolves
 * packages as Node does (the options above): by the browser's condition,
 * msgpackr, which BullMQ reads, is its ES module build.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16395:6379 valkey/valkey:9.1-alpine
 *   GLOBAL_CACHE_TEST_REDIS_URL=redis://localhost:16395 \
 *     npx jest Tests/Server/Utils/AI/AIInvestigationQueueFairShareValkey.test.ts
 */

const redisUrl: string | undefined = process.env["GLOBAL_CACHE_TEST_REDIS_URL"];

function connection(): BullMQ.ConnectionOptions {
  if (redisUrl) {
    const url: URL = new URL(redisUrl);

    return {
      host: url.hostname,
      port: Number(url.port || 6379),
      maxRetriesPerRequest: null,
    };
  }

  return {
    ...getTestRedisConnectionOptions(),
    lazyConnect: false,
    maxRetriesPerRequest: null,
  };
}

// The real BullMQ (see above).
let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let worker: BullMQ.Worker | null = null;

// The runs waiting or running, as AIRun holds them.
const inFlight: Array<{ id: string; projectId: string }> = [];

function run(overrides: Partial<QueuedRunRef>): QueuedRunRef {
  return {
    id: ObjectID.generate(),
    projectId: ObjectID.generate(),
    attemptCount: 0,
    handedBackCount: 0,
    runType: AIRunType.Investigation,
    ...overrides,
  };
}

// Record the run as Queued, as enqueue does, then send it to the workers.
async function send(queued: QueuedRunRef): Promise<string> {
  inFlight.push({
    id: queued.id.toString(),
    projectId: queued.projectId.toString(),
  });
  await AIInvestigationQueue.sendToWorkers(queued);
  return queued.id.toString();
}

// A worker of `slots` slots takes `count` jobs; the runs they name, in the order it took them.
async function takeJobs(data: {
  slots: number;
  count: number;
}): Promise<Array<string>> {
  const taken: Array<string> = [];

  await new Promise<void>((resolve: () => void) => {
    worker = new bullmq.Worker(
      queue.name,
      async (job: BullMQ.Job): Promise<void> => {
        taken.push(String((job.data as Record<string, unknown>)["aiRunId"]));

        if (taken.length >= data.count) {
          resolve();
        }

        // A run takes a while: the other slot takes the next job meanwhile.
        await new Promise((done: (value: unknown) => void) => {
          setTimeout(done, 20);
        });
      },
      { connection: connection(), concurrency: data.slots },
    );
  });

  await worker!.close();
  worker = null;

  return taken.slice(0, data.count);
}

beforeAll(async () => {
  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(
    `ai-investigation-fair-share-${ObjectID.generate()}`,
    {
      connection: connection(),
      skipVersionCheck: true,
    },
  );
  await queue.waitUntilReady();
});

beforeEach(() => {
  inFlight.length = 0;

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue);

  // How many of the run's project's runs are in flight, but itself.
  jest
    .spyOn(AIRunService, "countBy")
    .mockImplementation(async (data: unknown): Promise<PositiveNumber> => {
      const query: Record<string, unknown> = (
        data as { query: Record<string, unknown> }
      ).query;
      const projectId: string = String(query["projectId"]);
      const self: string = JSON.stringify(
        (query["_id"] as { objectLiteralParameters?: unknown })
          .objectLiteralParameters,
      );

      return new PositiveNumber(
        inFlight.filter((entry: { id: string; projectId: string }): boolean => {
          return entry.projectId === projectId && !self.includes(entry.id);
        }).length,
      );
    });
});

afterEach(async () => {
  jest.restoreAllMocks();

  if (worker) {
    await worker.close();
    worker = null;
  }

  await queue.obliterate({ force: true });
});

afterAll(async () => {
  await queue.close();
});

describe("the AI queue's jobs on a real BullMQ queue", () => {
  test("a storm of 500 alerts in one project, then another project's incident: the incident is among the first two runs a worker of two slots starts, not the 501st", async () => {
    const stormProject: ObjectID = ObjectID.generate();
    const storm: Array<string> = [];

    for (let index: number = 0; index < 500; index++) {
      storm.push(
        await send(
          run({
            projectId: stormProject,
            triggeredByAlertId: ObjectID.generate(),
          }),
        ),
      );
    }

    const incident: string = await send(
      run({ triggeredByIncidentId: ObjectID.generate() }),
    );

    expect(await queue.count()).toBe(501);

    const taken: Array<string> = await takeJobs({ slots: 2, count: 6 });

    expect(taken.slice(0, 2).sort()).toEqual([storm[0]!, incident].sort());
    // Then the storm's next alerts, in the order they came.
    expect(taken.slice(2)).toEqual(storm.slice(1, 5));
  });

  test("an alert sent after a project's background work still starts first", async () => {
    const triageProject: ObjectID = ObjectID.generate();

    for (let index: number = 0; index < 3; index++) {
      await send(
        run({
          projectId: triageProject,
          triggeredByAiInsightId: ObjectID.generate(),
        }),
      );
    }

    // Numbered by their own project's alerts ahead of them: 0, 1, 2.
    const alertProject: ObjectID = ObjectID.generate();
    const alerts: Array<string> = [];

    for (let index: number = 0; index < 3; index++) {
      alerts.push(
        await send(
          run({
            projectId: alertProject,
            triggeredByAlertId: ObjectID.generate(),
          }),
        ),
      );
    }

    const taken: Array<string> = await takeJobs({ slots: 1, count: 3 });

    expect(taken).toEqual(alerts);
  });
});
