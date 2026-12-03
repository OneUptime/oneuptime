/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import Queue, { QueueJob } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AlertStateTimelineService from "../../../../Server/Services/AlertStateTimelineService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import MonitorStatusChangeFollowUp from "../../../../Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import { CreatedRecordType } from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import RecordStateChangeFollowUp from "../../../../Server/Utils/RecordCreatedFollowUp/RecordStateChangeFollowUp";
import { JSONObject } from "../../../../Types/JSON";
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
 * A RECORD'S STATE-CHANGE FOLLOW-UP ON A REAL VALKEY AND BULLMQ (#12321).
 *
 * RecordStateChangeFollowUp.test.ts checks the line and its job against
 * stand-ins; only Valkey and BullMQ answer the rest: that the line keeps
 * its order, that the record's job posts it on the follow-up queue's
 * worker (RecordCreatedFollowUpRun, as the Workers feature set runs it),
 * and that BullMQ's deduplication runs one job at a time per record, with
 * one kept to run after it for what arrives while it runs - with the
 * project's priority set on each.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite loads the real one from its CommonJS build.
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16323:6379 valkey/valkey:9.1-alpine
 *   RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL=redis://localhost:16323 \
 *     npx jest Tests/Server/Utils/RecordCreatedFollowUp/RecordStateChangeFollowUpValkey.test.ts
 */

const redisUrl: string | undefined =
  process.env["RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL"];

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

let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let client: TestRedisClient;
let workers: Array<BullMQ.Worker> = [];
let isReady: boolean = false;
const lineKeys: Array<string> = [];
const projects: Array<ObjectID> = [];

const EARLIER: Date = new Date("2026-12-03T10:00:00.000Z");

function startWorker(concurrency: number): BullMQ.Worker {
  const worker: BullMQ.Worker = new bullmq.Worker(
    queue.name,
    async (job: BullMQ.Job): Promise<void> => {
      await RecordCreatedFollowUpRun.run(job as unknown as QueueJob);
    },
    { connection: connection(), concurrency: concurrency },
  );
  workers.push(worker);
  return worker;
}

async function waitUntil(
  isDone: () => boolean,
  timeoutMs: number,
): Promise<void> {
  const until: number = Date.now() + timeoutMs;

  while (!isDone() && Date.now() < until) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 25);
    });
  }
}

function project(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  return projectId;
}

function record(recordType: CreatedRecordType): ObjectID {
  const recordId: ObjectID = ObjectID.generate();
  lineKeys.push(RecordStateChangeFollowUp.getLineKey(recordType, recordId));
  return recordId;
}

// A state change made in a monitor's evaluation, as its state timeline queues it.
function madeInEvaluation(data: {
  recordType: CreatedRecordType;
  recordId: ObjectID;
  projectId: ObjectID;
  name: string;
  startsAt: Date;
}): Promise<boolean> {
  return MonitorStatusChangeFollowUp.runInEvaluation(() => {
    return RecordStateChangeFollowUp.queue({
      recordType: data.recordType,
      recordId: data.recordId,
      projectId: data.projectId,
      stateChangeId: ObjectID.generate(),
      startsAt: data.startsAt,
      postsToWorkspace: true,
      post: { feedInfoInMarkdown: data.name },
    });
  });
}

beforeAll(async () => {
  // First, as it gives up at once: without a Valkey the suite fails now.
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(
    `record-state-change-follow-up-${ObjectID.generate().toString()}`,
    { connection: connection(), skipVersionCheck: true },
  );
  await queue.waitUntilReady();
  isReady = true;
});

beforeEach(() => {
  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);
  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
});

afterEach(async () => {
  for (const worker of workers) {
    await worker.close();
  }
  workers = [];

  jest.restoreAllMocks();

  if (!isReady) {
    return;
  }

  await queue.obliterate({ force: true });

  for (const key of lineKeys.splice(0)) {
    await client.del(key);
  }

  for (const projectId of projects.splice(0)) {
    await client.del(
      `record-created-follow-up:project-count:${projectId.toString()}`,
    );
  }
});

afterAll(async () => {
  if (isReady) {
    await queue.close();
  }

  if (client) {
    await client.quit();
  }
});

describe("a record's state-change follow-up on Valkey and BullMQ", () => {
  test("the line keeps what each change posts, earliest first, re-armed for a day - and is gone once posted", async () => {
    const projectId: ObjectID = project();
    const incidentId: ObjectID = record(CreatedRecordType.Incident);
    const lineKey: string = RecordStateChangeFollowUp.getLineKey(
      CreatedRecordType.Incident,
      incidentId,
    );

    for (const [name, offsetMs] of [
      ["Resolved", 2000],
      ["Acknowledged", 1000],
    ] as Array<[string, number]>) {
      expect(
        await madeInEvaluation({
          recordType: CreatedRecordType.Incident,
          recordId: incidentId,
          projectId: projectId,
          name: name,
          startsAt: new Date(EARLIER.getTime() + offsetMs),
        }),
      ).toBe(true);
    }

    expect(
      (
        await RecordStateChangeFollowUp.getFirstInLine(
          CreatedRecordType.Incident,
          incidentId,
          5,
        )
      ).map((waiting: { post: JSONObject | null }) => {
        return waiting.post?.["feedInfoInMarkdown"];
      }),
    ).toEqual(["Acknowledged", "Resolved"]);

    const ttl: number = await client.ttl(lineKey);
    expect(ttl).toBeGreaterThan(
      RecordStateChangeFollowUp.LINE_TTL_SECONDS - 60,
    );
    expect(ttl).toBeLessThanOrEqual(RecordStateChangeFollowUp.LINE_TTL_SECONDS);

    const posted: Array<string> = [];
    await RecordStateChangeFollowUp.postWaiting({
      recordType: CreatedRecordType.Incident,
      recordId: incidentId,
      isFinalAttempt: false,
      post: async (waiting: { post: JSONObject }): Promise<void> => {
        posted.push(waiting.post["feedInfoInMarkdown"] as string);
      },
    });

    expect(posted).toEqual(["Acknowledged", "Resolved"]);
    expect(await client.exists(lineKey)).toBe(0);
  });

  test("the follow-up queue's worker posts each record's changes in order, through its state timeline, and each record's line empties", async () => {
    const posted: Array<string> = [];
    jest
      .spyOn(IncidentStateTimelineService, "postWaitingStateChange")
      .mockImplementation(
        async (data: { incidentId: ObjectID; post: JSONObject }) => {
          posted.push(
            `incident ${data.incidentId.toString()}: ${data.post["feedInfoInMarkdown"] as string}`,
          );
        },
      );
    jest
      .spyOn(AlertStateTimelineService, "postWaitingStateChange")
      .mockImplementation(
        async (data: { alertId: ObjectID; post: JSONObject }) => {
          posted.push(
            `alert ${data.alertId.toString()}: ${data.post["feedInfoInMarkdown"] as string}`,
          );
        },
      );

    const projectId: ObjectID = project();
    const incidentId: ObjectID = record(CreatedRecordType.Incident);
    const alertId: ObjectID = record(CreatedRecordType.Alert);

    await madeInEvaluation({
      recordType: CreatedRecordType.Incident,
      recordId: incidentId,
      projectId: projectId,
      name: "Acknowledged",
      startsAt: EARLIER,
    });
    await madeInEvaluation({
      recordType: CreatedRecordType.Alert,
      recordId: alertId,
      projectId: projectId,
      name: "Resolved",
      startsAt: EARLIER,
    });
    await madeInEvaluation({
      recordType: CreatedRecordType.Incident,
      recordId: incidentId,
      projectId: projectId,
      name: "Resolved",
      startsAt: new Date(EARLIER.getTime() + 1000),
    });

    startWorker(4);
    await waitUntil(() => {
      return posted.length === 3;
    }, 10_000);

    expect(
      posted.filter((each: string) => {
        return each.startsWith("incident");
      }),
    ).toEqual([
      `incident ${incidentId.toString()}: Acknowledged`,
      `incident ${incidentId.toString()}: Resolved`,
    ]);
    expect(posted).toContain(`alert ${alertId.toString()}: Resolved`);

    for (const recordType of [
      CreatedRecordType.Incident,
      CreatedRecordType.Alert,
    ]) {
      expect(
        await RecordStateChangeFollowUp.hasWaiting(
          recordType,
          recordType === CreatedRecordType.Incident ? incidentId : alertId,
        ),
      ).toBe(false);
    }
  });

  test("REGRESSION: one job at a time per record - what arrives while its job runs is posted by exactly one job after it, in order", async () => {
    const posted: Array<string> = [];
    let running: number = 0;
    let mostAtOnce: number = 0;
    let letFirstFinish: () => void = () => {};
    const firstMayFinish: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        letFirstFinish = resolve;
      },
    );

    jest
      .spyOn(IncidentStateTimelineService, "postWaitingStateChange")
      .mockImplementation(async (data: { post: JSONObject }) => {
        running++;
        mostAtOnce = Math.max(mostAtOnce, running);

        if (posted.length === 0) {
          // Slack is slow on the first: the record's job stays active.
          await firstMayFinish;
        }

        posted.push(data.post["feedInfoInMarkdown"] as string);
        running--;
      });

    const projectId: ObjectID = project();
    const incidentId: ObjectID = record(CreatedRecordType.Incident);

    await madeInEvaluation({
      recordType: CreatedRecordType.Incident,
      recordId: incidentId,
      projectId: projectId,
      name: "Acknowledged",
      startsAt: EARLIER,
    });

    startWorker(4);
    await waitUntil(() => {
      return running === 1;
    }, 10_000);
    expect(running).toBe(1);

    // Made while the record's job is active: each queues a job of its own.
    for (const [name, offsetMs] of [
      ["Resolved", 1000],
      ["Investigating", 2000],
      ["Resolved again", 3000],
    ] as Array<[string, number]>) {
      await madeInEvaluation({
        recordType: CreatedRecordType.Incident,
        recordId: incidentId,
        projectId: projectId,
        name: name,
        startsAt: new Date(EARLIER.getTime() + offsetMs),
      });
    }

    // BullMQ keeps one to run after the active one, not three.
    const waitingJobs: number =
      (await queue.getWaitingCount()) +
      (await queue.getPrioritizedCount()) +
      (await queue.getDelayedCount());
    expect(waitingJobs).toBeLessThanOrEqual(1);

    letFirstFinish();
    await waitUntil(() => {
      return posted.length === 4;
    }, 10_000);

    expect(posted).toEqual([
      "Acknowledged",
      "Resolved",
      "Investigating",
      "Resolved again",
    ]);
    expect(mostAtOnce).toBe(1);
    expect(
      await RecordStateChangeFollowUp.hasWaiting(
        CreatedRecordType.Incident,
        incidentId,
      ),
    ).toBe(false);
  });

  test("each job is numbered in its project's place, as a new record's follow-up is: a storm's records wait behind a quiet project's", async () => {
    const stormProject: ObjectID = project();
    const quietProject: ObjectID = project();

    for (let i: number = 0; i < 5; i++) {
      await madeInEvaluation({
        recordType: CreatedRecordType.Alert,
        recordId: record(CreatedRecordType.Alert),
        projectId: stormProject,
        name: "Resolved",
        startsAt: EARLIER,
      });
    }

    await madeInEvaluation({
      recordType: CreatedRecordType.Alert,
      recordId: record(CreatedRecordType.Alert),
      projectId: quietProject,
      name: "Resolved",
      startsAt: EARLIER,
    });

    const jobs: Array<BullMQ.Job> = await queue.getJobs([
      "prioritized",
      "waiting",
    ]);
    const priorities: Map<string, Array<number>> = new Map();

    for (const job of jobs) {
      const projectId: string = String(job.data["projectId"]);
      priorities.set(projectId, [
        ...(priorities.get(projectId) || []),
        job.opts.priority || 0,
      ]);
    }

    expect(priorities.get(quietProject.toString())).toEqual([1]);
    expect(Math.max(...(priorities.get(stormProject.toString()) || []))).toBe(
      5,
    );
  });
});
