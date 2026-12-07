/*
 * A Synthetic monitor's check with 8 MiB of screenshots (#12681), on a real
 * Valkey with a real BullMQ queue and worker. Queued as the release before
 * this one queued it, the job's hash holds the screenshots as base64 text -
 * over 11 MB - while the job waits, and after it is done, in the completed
 * jobs BullMQ keeps. Queued now, the job's hash holds the check without
 * them - under 4 KiB - and their images wait beside it in the job-body
 * store, as bytes, with a time to live. The worker puts them back before
 * anything reads the check, and once it is done the body is gone: the
 * completed job BullMQ keeps holds no screenshot.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16681:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16681 \
 *     npx jest Tests/Telemetry/ProbeScreenshotsValkey.test.ts
 *
 * The queue has a name of its own, removed afterwards; the body is the one
 * this suite stores, deleted by the worker that read it.
 */

const mockWorkers: Array<{ close: () => Promise<void> }> = [];
let mockBuildWorker: ((...args: Array<unknown>) => unknown) | null = null;

jest.mock("Common/Server/Infrastructure/Queue", () => {
  type QueueModule = {
    default: unknown;
    QueueName: Record<string, string>;
  };

  const actual: QueueModule = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as QueueModule;

  const suffix: string = `${process.pid}-${Date.now()}`;

  for (const name of [
    "Telemetry",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "SessionReplay",
  ]) {
    actual.QueueName[name] = `ProbeScreenshots${name}Test-${suffix}`;
  }

  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

/*
 * ProcessTelemetry builds its workers as it is imported, before Valkey is
 * connected: none of those is built. The suite builds the one it runs, the
 * MonitorIngest queue's, with the handler ProcessTelemetry gives it.
 */
jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  type QueueWorkerModule = {
    default: { getWorker: (...args: Array<unknown>) => unknown };
  };

  const actual: QueueWorkerModule = jest.requireActual(
    "Common/Server/Infrastructure/QueueWorker",
  ) as QueueWorkerModule;

  const getWorker: (...args: Array<unknown>) => unknown =
    actual.default.getWorker.bind(actual.default);

  mockBuildWorker = (...args: Array<unknown>): unknown => {
    const worker: unknown = getWorker(...args);
    mockWorkers.push(worker as { close: () => Promise<void> });
    return worker;
  };

  actual.default.getWorker = (): unknown => {
    return {};
  };

  return actual;
});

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
    getLogAttributesFromRequest: jest.fn(),
  };
});

// Where a check is judged against its monitor, in Postgres.
jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: {
      monitorResource: jest.fn(async (): Promise<Record<string, unknown>> => {
        return {};
      }),
    },
  };
});

jest.mock(
  "isolated-vm",
  () => {
    return {
      __esModule: true,
      default: {},
      Isolate: jest.fn(),
      Reference: jest.fn(),
      Callback: jest.fn(),
      ExternalCopy: jest.fn(),
    };
  },
  { virtual: true },
);

import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import {
  LARGEST_LIMIT,
  SeededRandom,
  seededRandom,
} from "Common/Tests/Helpers/SeededRandom";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { createTelemetryJobHandler } from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import TelemetryQueueService, {
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { STAGED_SCREENSHOTS_JOB_TYPE } from "../../FeatureSet/Telemetry/Utils/ProbeIngestScreenshots";
import { readBodyTtlSecondsFromEnv } from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";

type BullQueue = ReturnType<typeof Queue.getQueue>;
type BullJob = Awaited<ReturnType<BullQueue["getJob"]>>;

const MIB: number = 1024 * 1024;
const SENDER: string = "0e9d8c7b-6a5f-4e3d-8c2b-1a0f9e8d7c6b";
const MONITOR_ID: string = "6a1d2f9e-0c3b-4e7a-9b8d-1f2e3d4c5b6a";
const STEP_ID: string = "9d8c7b6a-5f4e-4d3c-9b2a-1f0e9d8c7b6a";
const RECEIVED_AT: Date = new Date("2026-12-04T02:00:00.000Z");
const LEGACY_JOB_ID: string =
  "probe-probe-response-general-queued-before-12681";

const random: SeededRandom = seededRandom(12681);

/*
 * An image of so many bytes, a multiple of 4: a PNG's signature, then bytes
 * no codec shrinks.
 */
const image: (bytes: number) => Buffer = (bytes: number): Buffer => {
  const buffer: Buffer = Buffer.alloc(bytes);

  for (let at: number = 0; at + 4 <= bytes; at += 4) {
    buffer.writeUInt32LE(random(LARGEST_LIMIT), at);
  }

  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]).copy(buffer, 0);

  return buffer;
};

// Screenshots named step-1, step-2 ..., of 1 MiB each, as base64 text.
const mebibyteShots: (count: number) => JSONObject = (
  count: number,
): JSONObject => {
  const shots: JSONObject = {};

  for (let n: number = 1; n <= count; n++) {
    shots[`step-${n}`] = image(MIB).toString("base64");
  }

  return shots;
};

// The most screenshots a check carries (#12310): 8 MiB, at three screen sizes.
const CHECK: JSONObject = {
  monitorId: { _type: "ObjectID", value: MONITOR_ID },
  probeId: { _type: "ObjectID", value: SENDER },
  monitorStepId: { _type: "ObjectID", value: STEP_ID },
  isOnline: true,
  monitoredAt: { _type: "DateTime", value: "2026-12-04T01:59:58.000Z" },
  syntheticMonitorResponse: [
    mebibyteShots(4),
    mebibyteShots(2),
    mebibyteShots(2),
  ].map((screenshots: JSONObject, index: number) => {
    return {
      browserType: "Chromium",
      screenSizeType: ["Desktop", "Mobile", "Tablet"][index]!,
      logMessages: ["Opened the sign-in page", "Signed in"],
      result: { signedIn: true },
      executionTimeInMS: 1800 + index,
      screenshots: screenshots,
    };
  }),
};

const screenshotsOf: (check: unknown) => Array<unknown> = (
  check: unknown,
): Array<unknown> => {
  return (
    (check as JSONObject)["syntheticMonitorResponse"] as Array<JSONObject>
  ).map((run: JSONObject) => {
    return run["screenshots"];
  });
};

let queue: BullQueue;
let client: ClientType;
let legacyJob: NonNullable<BullJob>;
let stagedJob: NonNullable<BullJob>;
let bodyKey: string;

jest.setTimeout(120_000);

// What Valkey holds for a key, in bytes: every field and value of a hash.
const memoryUsage: (key: string) => Promise<number> = async (
  key: string,
): Promise<number> => {
  return Number(await client.call("MEMORY", "USAGE", key, "SAMPLES", "0"));
};

const jobKey: (job: NonNullable<BullJob>) => string = (
  job: NonNullable<BullJob>,
): string => {
  return `bull:${QueueName.MonitorIngest}:${String(job.id)}`;
};

const waitFor: (
  what: string,
  isDone: () => Promise<boolean>,
) => Promise<void> = async (
  what: string,
  isDone: () => Promise<boolean>,
): Promise<void> => {
  const deadline: number = Date.now() + 60_000;

  while (!(await isDone())) {
    if (Date.now() > deadline) {
      throw new Error(`Timed out waiting for ${what}.`);
    }

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 50);
    });
  }
};

beforeAll(async () => {
  await Redis.connect();
  client = Redis.getClient()!;
  queue = Queue.getQueue(QueueName.MonitorIngest);
  await queue.waitUntilReady();
  await queue.obliterate({ force: true });

  // Built now, run once both jobs are queued (startProcessingJobs).
  mockBuildWorker!(
    QueueName.MonitorIngest,
    createTelemetryJobHandler(QueueName.MonitorIngest),
    { concurrency: 2 },
  );

  // As the release before queued it: the check, screenshots and all.
  await Queue.addJob(
    QueueName.MonitorIngest,
    LEGACY_JOB_ID,
    "ProcessTelemetry",
    {
      type: TelemetryType.ProbeIngest,
      ingestionTimestamp: RECEIVED_AT.toISOString(),
      probeIngest: {
        probeMonitorResponse: { probeId: SENDER, probeMonitorResponse: CHECK },
        jobType: "probe-response",
        ingestionTimestamp: RECEIVED_AT.toISOString(),
      },
    },
    { skipExistenceCheck: true },
  );

  // As this release queues it.
  await TelemetryQueueService.addProbeIngestJob({
    probeId: new ObjectID(SENDER),
    probeMonitorResponse: CHECK,
    jobType: "probe-response",
    receivedAt: RECEIVED_AT,
  });

  const waiting: Array<NonNullable<BullJob>> =
    (await queue.getWaiting()) as Array<NonNullable<BullJob>>;

  expect(waiting).toHaveLength(2);

  legacyJob = waiting.find((job: NonNullable<BullJob>) => {
    return job.id === LEGACY_JOB_ID;
  })!;
  stagedJob = waiting.find((job: NonNullable<BullJob>) => {
    return job.id !== LEGACY_JOB_ID;
  })!;
  bodyKey = stagedJob.data["bodyKey"] as string;
});

afterAll(async () => {
  for (const worker of mockWorkers) {
    await worker.close();
  }

  if (client && bodyKey) {
    await client.del(bodyKey);
  }

  if (queue) {
    await queue.obliterate({ force: true });
    await queue.close();
  }

  await Redis.disconnect();
});

describe("a check with 8 MiB of screenshots on a real queue", () => {
  test("queued as the release before queued it, its job's hash holds the screenshots' base64: over 11 MB", async () => {
    expect(await memoryUsage(jobKey(legacyJob))).toBeGreaterThan(11_000_000);
  });

  test("queued now, its job's hash is under 4 KiB, and the images wait beside it as 8 MiB of bytes, with a time to live", async () => {
    expect(stagedJob.data["probeIngest"]["jobType"]).toBe(
      STAGED_SCREENSHOTS_JOB_TYPE,
    );
    expect(bodyKey.startsWith("telemetry:body:")).toBe(true);
    expect(await memoryUsage(jobKey(stagedJob))).toBeLessThan(4096);
    expect(await client.strlen(bodyKey)).toBe(8 * MIB);
    expect(await memoryUsage(bodyKey)).toBeLessThan(
      await memoryUsage(jobKey(legacyJob)),
    );

    const ttl: number = await client.ttl(bodyKey);

    expect(ttl).toBeGreaterThan(0);
    expect(ttl).toBeLessThanOrEqual(readBodyTtlSecondsFromEnv());
  });

  test("the worker hands on the check as the probe sent it, and once done only the job the release before queued holds its screenshots", async () => {
    QueueWorker.startProcessingJobs();

    await waitFor("both jobs to complete", async () => {
      return (await queue.getCompletedCount()) === 2;
    });

    expect(await queue.getFailedCount()).toBe(0);

    const monitorResource: jest.Mock =
      MonitorResourceUtil.monitorResource as unknown as jest.Mock;

    expect(monitorResource).toHaveBeenCalledTimes(2);

    for (const call of monitorResource.mock.calls) {
      expect(screenshotsOf(call[0])).toEqual(screenshotsOf(CHECK));
    }

    // Deleted once processed: the DEL is sent as the job completes.
    await waitFor("the body to be deleted", async () => {
      return (await client.exists(bodyKey)) === 0;
    });

    // The completed jobs BullMQ keeps (Queue.getFinishedJobRetention).
    expect(await memoryUsage(jobKey(legacyJob))).toBeGreaterThan(11_000_000);
    expect(await memoryUsage(jobKey(stagedJob))).toBeLessThan(4096);
  });
});
