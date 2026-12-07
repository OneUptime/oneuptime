/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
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
import { Job, Queue as BullQueue, Worker } from "bullmq";

/*
 * A SCREEN'S JOBS GO TO THE QUEUE TOGETHER, AND KEEP ONE STILL STORED
 * (#12586), against a real Valkey and real BullMQ.
 *
 * The screens of automatic responses (SecurityAutomaticResponse.screen) and
 * of real-time rules (RealTimeDetections.screen) queued their jobs one at a
 * time, through Queue.addJob, which looked for a stored job with the job's
 * id first and removed it. A decision's id names its policy, its address
 * and the minute. A second detection of the address in that minute, while
 * the first one's decision ran, found that job held by its worker, whose
 * remove throws, and the screen gave up on the rest of its batch. A
 * decision that was done was removed, and decided again.
 *
 * Now each screen queues its batch in one call (Queue.addJobs), which looks
 * for no stored job: BullMQ keeps a job whose id it still has, and adds
 * nothing for it.
 *
 * Valkey's own command counts (INFO commandstats) say what the adds cost.
 * Jobs are taken and finished by hand (Worker.getNextJob,
 * Job.moveToCompleted), as a worker takes and finishes them. The Worker
 * queue is renamed, so parallel Jest workers sharing one Valkey cannot
 * touch each other's jobs. The jest config maps "bullmq" to a stand-in, so
 * this suite hands Queue the real one, as QueueDeduplicatedAddsValkey.test.ts
 * does, and needs Valkey as it does. Locally:
 *
 *   docker run -d --rm -p 16918:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16918 \
 *     npx jest Tests/Server/Utils/SecurityAutomaticResponse/SecurityScreensQueueValkey.test.ts
 */

jest.mock("bullmq", () => {
  return jest.requireActual("bullmq/dist/cjs/index.js");
});

jest.mock("../../../../Server/Utils/Logger");

jest.mock("../../../../Server/Infrastructure/Queue", () => {
  const actual: Record<string, unknown> & {
    QueueName: Record<string, string>;
  } = jest.requireActual("../../../../Server/Infrastructure/Queue") as Record<
    string,
    unknown
  > & { QueueName: Record<string, string> };
  actual.QueueName["Worker"] =
    `SecurityScreensTest-${process.pid}-${Date.now()}`;
  return { ...actual, __esModule: true };
});

import SecurityAutomaticResponsePolicy from "../../../../Models/DatabaseModels/SecurityAutomaticResponsePolicy";
import Queue, { QueueName } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import SecurityAutomaticResponsePolicyService from "../../../../Server/Services/SecurityAutomaticResponsePolicyService";
import SecurityAutomaticResponse, {
  SecurityAutomaticResponseRecordedDetection,
} from "../../../../Server/Utils/SecurityAutomaticResponse/SecurityAutomaticResponse";
import SecurityEventsSwitch from "../../../../Server/Utils/SecurityCase/SecurityEventsSwitch";
import RealTimeJobs, {
  RealTimeJobData,
} from "../../../../Server/Utils/SecurityEvent/RealTime/RealTimeJobs";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import {
  SecurityAutomaticResponseMode,
  SecurityAutomaticResponsePolicyKind,
} from "../../../../Types/SecurityAutomaticResponse/SecurityAutomaticResponsePolicy";
import SecurityDetectionSource from "../../../../Types/SecurityCase/SecurityDetectionSource";
import type { SpyInstance } from "jest-mock";

jest.setTimeout(300_000);

const TOKEN: string = "security-screens-test";
const PROJECT_ID: ObjectID = ObjectID.generate();
const POLICY_ID: ObjectID = ObjectID.generate();
const ADDRESS: string = "35.205.11.131";
const OTHER_ADDRESS: string = "35.205.11.140";
const NOW: Date = new Date("2026-12-03T10:00:20.000Z");

let worker: Worker | null = null;
let now: Date = new Date(NOW);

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

// The next job, as a worker takes it: held until it is finished.
async function takeNext(): Promise<Job> {
  const job: Job | undefined = await worker!.getNextJob(TOKEN, {
    block: false,
  });

  expect(job).toBeDefined();

  return job!;
}

function scanners(): SecurityAutomaticResponsePolicy {
  const made: SecurityAutomaticResponsePolicy =
    new SecurityAutomaticResponsePolicy(POLICY_ID);
  made.projectId = PROJECT_ID;
  made.kind = SecurityAutomaticResponsePolicyKind.Scanners;
  made.mode = SecurityAutomaticResponseMode.On;
  return made;
}

// A scanner's detection, about the address.
function detection(
  address: string,
  detectionId: ObjectID = ObjectID.generate(),
): SecurityAutomaticResponseRecordedDetection {
  return {
    securityCaseId: ObjectID.generate(),
    securityDetectionId: detectionId,
    source: SecurityDetectionSource.DetectionRule,
    mitreTechniques: ["T1190"],
    groupValue: address,
  };
}

async function screen(
  detections: Array<SecurityAutomaticResponseRecordedDetection>,
): Promise<number> {
  return await SecurityAutomaticResponse.screen({
    projectId: PROJECT_ID,
    detections,
  });
}

// The job of the policy's decision about the address, in the minute it is now.
function decisionJobId(address: string): string {
  return `security-automatic-response-${POLICY_ID.toString()}-${address}-${Math.floor(now.getTime() / 60000)}`;
}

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

beforeEach(async () => {
  await queue().obliterate({ force: true });
  now = new Date(NOW);
  SecurityAutomaticResponse.clearCache();
  jest.spyOn(SecurityEventsSwitch, "isOff").mockResolvedValue(false);
  jest
    .spyOn(SecurityAutomaticResponsePolicyService, "findActivePolicies")
    .mockResolvedValue([scanners()]);
  jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
    return new Date(now);
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

afterAll(async () => {
  // Open connections would keep the Jest worker from exiting.
  await worker?.close();
  await queue().obliterate({ force: true });
  await queue().close();
  await Redis.disconnect();
});

describe("a batch's decisions, against a real Valkey", () => {
  test("a decision running for an address stops none of the next batch: the other address is decided, the running one left to finish", async () => {
    const first: ObjectID = ObjectID.generate();

    expect(await screen([detection(ADDRESS, first)])).toBe(1);

    const running: Job = await takeNext();

    expect(running.id).toBe(decisionJobId(ADDRESS));

    // The next batch in the minute: the address again, and another.
    expect(await screen([detection(ADDRESS), detection(OTHER_ADDRESS)])).toBe(
      2,
    );

    const stored: Job | undefined = await queue().getJob(running.id!);

    expect(await stored!.getState()).toBe("active");
    expect(stored!.data).toMatchObject({
      securityDetectionId: first.toString(),
    });

    const waiting: Array<Job> = await queue().getWaiting();

    expect(
      waiting.map((job: Job): string => {
        return job.id!;
      }),
    ).toEqual([decisionJobId(OTHER_ADDRESS)]);
  });

  test("a decision done in its minute is not decided again; the next minute's is", async () => {
    const first: ObjectID = ObjectID.generate();

    await screen([detection(ADDRESS, first)]);
    await (await takeNext()).moveToCompleted("done", TOKEN, false);

    await screen([detection(ADDRESS)]);

    const stored: Job | undefined = await queue().getJob(
      decisionJobId(ADDRESS),
    );

    expect(await stored!.getState()).toBe("completed");
    expect(stored!.data).toMatchObject({
      securityDetectionId: first.toString(),
    });
    expect(await queue().getWaitingCount()).toBe(0);

    now = new Date(NOW.getTime() + 60_000);
    await screen([detection(ADDRESS)]);

    expect(await queue().getWaitingCount()).toBe(1);
  });

  test("300 addresses are one pipeline with no look for a stored job, and an address seen twice is decided once", async () => {
    const addresses: Array<string> = Array.from(
      { length: 300 },
      (_value: unknown, index: number): string => {
        return `35.205.${Math.floor(index / 250)}.${(index % 250) + 1}`;
      },
    );
    const addBulk: SpyInstance<ReturnType<typeof Queue.getQueue>["addBulk"]> =
      /*
       * On whichever of the queue's BullMQ queues adds them: one added
       * outside a queue job goes through the fail-fast client's
       * (QueueUnavailable, #12923).
       */
      jest.spyOn(BullQueue.prototype, "addBulk");

    await resetCommandCounts();
    expect(
      await screen([
        ...addresses.map(
          (address: string): SecurityAutomaticResponseRecordedDetection => {
            return detection(address);
          },
        ),
        detection(addresses[0]!),
      ]),
    ).toBe(300);
    const counts: Record<string, number> = await commandCounts();

    expect(
      addBulk.mock.calls.map(
        (call: Parameters<ReturnType<typeof Queue.getQueue>["addBulk"]>) => {
          return call[0].length;
        },
      ),
    ).toEqual([300]);
    // No look for a stored job (HGETALL), and one add script (EVALSHA) a job.
    expect(counts["hgetall"]).toBeUndefined();
    expect(counts["evalsha"]).toBe(300);
    expect(await queue().getWaitingCount()).toBe(300);
  });
});

describe("a write's confirmations, against a real Valkey", () => {
  function confirmation(firstEventId: string): RealTimeJobData {
    return {
      projectId: PROJECT_ID.toString(),
      events: [{ id: firstEventId, time: NOW.toISOString() }],
      rules: [{ ruleId: ObjectID.generate().toString(), events: [0] }],
      attempt: 1,
    };
  }

  test("a write's jobs are one pipeline; the same work queued again while a worker holds it keeps it, and adds nothing", async () => {
    const addBulk: SpyInstance<ReturnType<typeof Queue.getQueue>["addBulk"]> =
      /*
       * On whichever of the queue's BullMQ queues adds them: one added
       * outside a queue job goes through the fail-fast client's
       * (QueueUnavailable, #12923).
       */
      jest.spyOn(BullQueue.prototype, "addBulk");

    await resetCommandCounts();
    await RealTimeJobs.enqueueAll([
      confirmation("event-a"),
      confirmation("event-b"),
      confirmation("event-c"),
    ]);
    const counts: Record<string, number> = await commandCounts();

    expect(addBulk).toHaveBeenCalledTimes(1);
    expect(counts["hgetall"]).toBeUndefined();
    expect(await queue().getDelayedCount()).toBe(3);

    // Its few seconds over, a worker takes the first.
    await (await queue().getJob("real-time-detection-event-a-1-0"))!.promote();
    const running: Job = await takeNext();

    expect(running.id).toBe("real-time-detection-event-a-1-0");

    await expect(
      RealTimeJobs.enqueue(confirmation("event-a")),
    ).resolves.toBeUndefined();

    expect(await (await queue().getJob(running.id!))!.getState()).toBe(
      "active",
    );
    expect(await queue().getDelayedCount()).toBe(2);
    expect(await queue().getWaitingCount()).toBe(0);
  });
});
