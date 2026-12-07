import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * A Synthetic monitor's check queued with its screenshots beside its job
 * (#12681), from the ingest API to the worker. The job on MonitorIngest
 * carries the check without them, and the job-body store holds their
 * images, as bytes. The worker puts them back before anything reads the
 * check, so a monitor, every check of a batch and a Test Monitor run get
 * the check as the probe sent it, and the body is deleted once the job
 * succeeds or fails for good. A job a release before this one queued, its
 * screenshots in it, is processed as it always was; a worker of that
 * release hands a staged job back, its body kept.
 *
 * The queue and the body store are in memory: the job's data is kept as
 * Redis keeps it (JSON), the body as Valkey keeps it (bytes). What reads a
 * check is mocked where it reaches Postgres: the monitor (MonitorResource)
 * and the test (MonitorTestService). ProbeScreenshotsValkey.test.ts runs
 * the same on a real Valkey and BullMQ, and measures them.
 */

interface MockQueuedJob {
  queueName: string;
  id: string;
  name: string;
  data: Record<string, unknown>;
  // The job's data as BullMQ writes it into the job's hash.
  dataBytes: number;
}

const mockQueuedJobs: Array<MockQueuedJob> = [];
const mockBodies: Map<string, Buffer> = new Map<string, Buffer>();
// What the queue refuses the next job with, if anything.
const mockQueue: { refusal: Error | null } = { refusal: null };
let mockKeyCounter: number = 0;

const mockStoreBody: (buffer: Buffer) => Promise<string> = async (
  buffer: Buffer,
): Promise<string> => {
  mockKeyCounter++;
  const key: string = `telemetry:body:screenshots-${mockKeyCounter}`;
  // A copy: Valkey keeps the bytes, not the caller's buffer.
  mockBodies.set(key, Buffer.from(buffer));
  return key;
};

const mockReadBody: (key: string) => Promise<Buffer | null> = async (
  key: string,
): Promise<Buffer | null> => {
  return mockBodies.get(key) ?? null;
};

const mockDeleteBody: (key: string) => Promise<void> = async (
  key: string,
): Promise<void> => {
  mockBodies.delete(key);
};

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: { getWorker: jest.fn() },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(
        async (
          queueName: string,
          jobId: string,
          name: string,
          data: Record<string, unknown>,
        ): Promise<void> => {
          if (mockQueue.refusal) {
            throw mockQueue.refusal;
          }

          const json: string = JSON.stringify(data);

          mockQueuedJobs.push({
            queueName: queueName,
            id: jobId,
            name: name,
            data: JSON.parse(json) as Record<string, unknown>,
            dataBytes: Buffer.byteLength(json, "utf8"),
          });
        },
      ),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
      TelemetryMonitorEvaluation: "TelemetryMonitorEvaluation",
      SessionReplay: "SessionReplay",
      Runbook: "Runbook",
      MarketingEvent: "MarketingEvent",
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      storeBody: jest.fn(mockStoreBody),
      readBody: jest.fn(mockReadBody),
      deleteBody: jest.fn(mockDeleteBody),
      refreshTtl: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: { monitorResource: jest.fn(), listNotEvaluated: jest.fn() },
  };
});

jest.mock("Common/Server/Services/MonitorTestService", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Services/MonitorTestService",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    MONITOR_TEST_NOT_HANDED_TO_PROBE_MESSAGE:
      actual["MONITOR_TEST_NOT_HANDED_TO_PROBE_MESSAGE"],
    default: {
      findOneById: jest.fn(),
      mergeStepProbeResponse: jest.fn(),
    },
  };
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

import { QueueJob, QueueName } from "Common/Server/Infrastructure/Queue";
import UnknownQueueJob from "Common/Server/Infrastructure/UnknownQueueJob";
import MonitorTestService from "Common/Server/Services/MonitorTestService";
import logger from "Common/Server/Utils/Logger";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import {
  LARGEST_LIMIT,
  SeededRandom,
  seededRandom,
} from "Common/Tests/Helpers/SeededRandom";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import {
  createTelemetryJobHandler,
  describeUnknownTelemetryJob,
} from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import TelemetryQueueService, {
  isKnownProbeIngestJobType,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import {
  STAGED_SCREENSHOTS_JOB_TYPE,
  StagedScreenshotsOfJob,
} from "../../FeatureSet/Telemetry/Utils/ProbeIngestScreenshots";
import TelemetryBodyStore, {
  DEFAULT_BODY_TTL_SECONDS,
} from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";

const MIB: number = 1024 * 1024;
const SENDER: string = "0e9d8c7b-6a5f-4e3d-8c2b-1a0f9e8d7c6b";
const MONITOR_A: string = "6a1d2f9e-0c3b-4e7a-9b8d-1f2e3d4c5b6a";
const MONITOR_B: string = "3c4d5e6f-7a8b-4c9d-8e0f-1a2b3c4d5e6f";
const HTTP_MONITOR: string = "1f2e3d4c-5b6a-4978-8695-a4b3c2d1e0f9";
const STEP_ID: string = "9d8c7b6a-5f4e-4d3c-9b2a-1f0e9d8c7b6a";
const TEST_ID: string = "5e6f7a8b-9c0d-4e1f-a2b3-c4d5e6f7a8b9";
const RECEIVED_AT: Date = new Date("2026-12-04T02:00:00.000Z");
const TRANSIENT: string = "The database is restarting.";

type Handler = (job: QueueJob, token?: string) => Promise<void>;

const handler: Handler = createTelemetryJobHandler(QueueName.MonitorIngest);

const monitorResource: jest.Mock =
  MonitorResourceUtil.monitorResource as unknown as jest.Mock;
const findTest: jest.Mock =
  MonitorTestService.findOneById as unknown as jest.Mock;
const mergeStepProbeResponse: jest.Mock =
  MonitorTestService.mergeStepProbeResponse as unknown as jest.Mock;
const storeBody: jest.Mock =
  TelemetryBodyStore.storeBody as unknown as jest.Mock;
const readBody: jest.Mock = TelemetryBodyStore.readBody as unknown as jest.Mock;
const deleteBody: jest.Mock =
  TelemetryBodyStore.deleteBody as unknown as jest.Mock;
const warn: jest.Mock = logger.warn as unknown as jest.Mock;

const random: SeededRandom = seededRandom(12681);
const PNG_SIGNATURE: Buffer = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);

// An image of so many bytes: a PNG's signature, then bytes no codec shrinks.
const image: (bytes: number) => Buffer = (bytes: number): Buffer => {
  const buffer: Buffer = Buffer.alloc(bytes);
  let at: number = 0;

  for (; at + 4 <= bytes; at += 4) {
    buffer.writeUInt32LE(random(LARGEST_LIMIT), at);
  }

  for (; at < bytes; at++) {
    buffer[at] = random(256);
  }

  PNG_SIGNATURE.copy(buffer, 0, 0, Math.min(bytes, PNG_SIGNATURE.length));

  return buffer;
};

// A screenshot as a probe sends it: base64 text.
const screenshot: (bytes: number) => string = (bytes: number): string => {
  return image(bytes).toString("base64");
};

const SCREEN_SIZES: Array<string> = ["Desktop", "Mobile", "Tablet"];

/*
 * A Synthetic monitor's check as the probe puts it on the wire: a run for
 * each screen size, with the screenshots given for it, if any.
 */
const syntheticCheck: (data: {
  monitorId: string;
  runs: Array<JSONObject | undefined>;
}) => JSONObject = (data: {
  monitorId: string;
  runs: Array<JSONObject | undefined>;
}): JSONObject => {
  return {
    monitorId: { _type: "ObjectID", value: data.monitorId },
    probeId: { _type: "ObjectID", value: SENDER },
    monitorStepId: { _type: "ObjectID", value: STEP_ID },
    isOnline: true,
    monitoredAt: { _type: "DateTime", value: "2026-12-04T01:59:58.000Z" },
    syntheticMonitorResponse: data.runs.map(
      (screenshots: JSONObject | undefined, index: number) => {
        return {
          browserType: "Chromium",
          screenSizeType: SCREEN_SIZES[index % SCREEN_SIZES.length]!,
          logMessages: [`Opened the sign-in page (${index + 1})`],
          result: { signedIn: true },
          executionTimeInMS: 1800 + index,
          ...(screenshots ? { screenshots: screenshots } : {}),
        };
      },
    ),
  };
};

const HTTP_CHECK: JSONObject = {
  monitorId: { _type: "ObjectID", value: HTTP_MONITOR },
  probeId: { _type: "ObjectID", value: SENDER },
  monitorStepId: { _type: "ObjectID", value: STEP_ID },
  isOnline: true,
  responseCode: 200,
  responseTimeInMs: 84,
  monitoredAt: { _type: "DateTime", value: "2026-12-04T01:59:59.000Z" },
};

// Screenshots named step-1, step-2 ..., of 1 MiB each.
const mebibyteShots: (count: number) => JSONObject = (
  count: number,
): JSONObject => {
  const shots: JSONObject = {};

  for (let n: number = 1; n <= count; n++) {
    shots[`step-${n}`] = screenshot(MIB);
  }

  return shots;
};

// The most screenshots a check carries (#12310): 8 MiB, at three screen sizes.
const EIGHT_MIB_CHECK: JSONObject = syntheticCheck({
  monitorId: MONITOR_A,
  runs: [mebibyteShots(4), mebibyteShots(2), mebibyteShots(2)],
});

// The check without its screenshots.
const withoutScreenshots: (check: JSONObject) => JSONObject = (
  check: JSONObject,
): JSONObject => {
  const copy: JSONObject = JSON.parse(JSON.stringify(check)) as JSONObject;

  for (const run of copy["syntheticMonitorResponse"] as Array<JSONObject>) {
    delete run["screenshots"];
  }

  return copy;
};

// A check's screenshots, run by run: a wire check's, or one a worker read.
const screenshotsOf: (check: unknown) => Array<unknown> = (
  check: unknown,
): Array<unknown> => {
  return (
    (check as JSONObject)["syntheticMonitorResponse"] as Array<JSONObject>
  ).map((run: JSONObject) => {
    return run["screenshots"];
  });
};

// Every screenshot's image of the checks, one after another.
const imagesOf: (checks: Array<JSONObject>) => Buffer = (
  checks: Array<JSONObject>,
): Buffer => {
  const images: Array<Buffer> = [];

  for (const check of checks) {
    for (const shots of screenshotsOf(check)) {
      for (const text of Object.values((shots || {}) as JSONObject)) {
        images.push(Buffer.from(text as string, "base64"));
      }
    }
  }

  return Buffer.concat(images);
};

/*
 * A job as the release before this one queued it: the checks, screenshots
 * and all, in its data, as Redis returned it.
 */
const legacyJob: (probeIngest: JSONObject) => Record<string, unknown> = (
  probeIngest: JSONObject,
): Record<string, unknown> => {
  return JSON.parse(
    JSON.stringify({
      type: TelemetryType.ProbeIngest,
      ingestionTimestamp: RECEIVED_AT.toISOString(),
      probeIngest: probeIngest,
    }),
  ) as Record<string, unknown>;
};

const legacyCheckJob: (
  check: JSONObject,
  jobType?: "probe-response" | "monitor-test",
) => Record<string, unknown> = (
  check: JSONObject,
  jobType: "probe-response" | "monitor-test" = "probe-response",
): Record<string, unknown> => {
  return legacyJob({
    probeMonitorResponse: { probeId: SENDER, probeMonitorResponse: check },
    jobType: jobType,
    ...(jobType === "monitor-test" ? { testId: TEST_ID } : {}),
    ingestionTimestamp: RECEIVED_AT.toISOString(),
  });
};

const legacyBatchJob: (checks: Array<JSONObject>) => Record<string, unknown> = (
  checks: Array<JSONObject>,
): Record<string, unknown> => {
  return legacyJob({
    jobType: "probe-response-batch",
    ingestionTimestamp: RECEIVED_AT.toISOString(),
    probeMonitorResponses: { probeId: SENDER, probeMonitorResponses: checks },
  });
};

const lastQueuedJob: () => MockQueuedJob = (): MockQueuedJob => {
  expect(mockQueuedJobs.length).toBeGreaterThan(0);
  return mockQueuedJobs[mockQueuedJobs.length - 1]!;
};

// A probe's check through the ingest API's queueing, as its routes queue it.
const queueCheck: (
  check: JSONObject,
  jobType?: "probe-response" | "monitor-test",
) => Promise<MockQueuedJob> = async (
  check: JSONObject,
  jobType: "probe-response" | "monitor-test" = "probe-response",
): Promise<MockQueuedJob> => {
  await TelemetryQueueService.addProbeIngestJob({
    probeId: new ObjectID(SENDER),
    probeMonitorResponse: check,
    jobType: jobType,
    ...(jobType === "monitor-test" ? { testId: TEST_ID } : {}),
    receivedAt: RECEIVED_AT,
  });

  return lastQueuedJob();
};

const queueBatch: (
  checks: Array<JSONObject>,
) => Promise<MockQueuedJob> = async (
  checks: Array<JSONObject>,
): Promise<MockQueuedJob> => {
  await TelemetryQueueService.addProbeIngestBatchJob({
    probeId: new ObjectID(SENDER),
    probeMonitorResponses: checks,
    receivedAt: RECEIVED_AT,
  });

  return lastQueuedJob();
};

const probeIngestOf: (queued: MockQueuedJob) => JSONObject = (
  queued: MockQueuedJob,
): JSONObject => {
  return queued.data["probeIngest"] as JSONObject;
};

const stagedScreenshotsOf: (queued: MockQueuedJob) => StagedScreenshotsOfJob = (
  queued: MockQueuedJob,
): StagedScreenshotsOfJob => {
  return probeIngestOf(queued)[
    "stagedScreenshots"
  ] as unknown as StagedScreenshotsOfJob;
};

const bodyKeyOf: (queued: MockQueuedJob) => string = (
  queued: MockQueuedJob,
): string => {
  const bodyKey: unknown = queued.data["bodyKey"];

  expect(typeof bodyKey).toBe("string");

  return bodyKey as string;
};

interface FakeJob {
  id: string;
  name: string;
  data: Record<string, unknown>;
  attemptsMade: number;
  opts: { attempts: number };
  timestamp: number;
  moveToDelayed: jest.Mock;
}

let jobCounter: number = 0;

const asJob: (
  data: Record<string, unknown>,
  options?: { attemptsMade?: number; queuedAt?: number },
) => FakeJob = (
  data: Record<string, unknown>,
  options?: { attemptsMade?: number; queuedAt?: number },
): FakeJob => {
  jobCounter++;

  return {
    id: `probe-job-${jobCounter}`,
    name: "ProcessTelemetry",
    data: data,
    attemptsMade: options?.attemptsMade ?? 0,
    // MonitorIngest's: three attempts (Queue.buildJobOptions).
    opts: { attempts: 3 },
    timestamp: options?.queuedAt ?? Date.now(),
    moveToDelayed: jest.fn(async (): Promise<void> => {}),
  };
};

// A worker's turn at a queued job: its first attempt, or a later one.
const work: (
  queued: MockQueuedJob | Record<string, unknown>,
  attemptsMade?: number,
) => Promise<void> = async (
  queued: MockQueuedJob | Record<string, unknown>,
  attemptsMade: number = 0,
): Promise<void> => {
  const data: Record<string, unknown> =
    "dataBytes" in queued
      ? (queued as MockQueuedJob).data
      : (queued as Record<string, unknown>);

  await handler(
    asJob(data, { attemptsMade: attemptsMade }) as unknown as QueueJob,
    "lock",
  );
};

const rejectionOf: (promise: Promise<unknown>) => Promise<Error> = async (
  promise: Promise<unknown>,
): Promise<Error> => {
  try {
    await promise;
  } catch (error) {
    return error as Error;
  }

  throw new Error("The job was expected to fail, and it did not.");
};

// Each check MonitorResource was handed, without the moment it was read.
const checksReachingMonitors: () => Array<JSONObject> =
  (): Array<JSONObject> => {
    return monitorResource.mock.calls.map((call: Array<unknown>) => {
      const check: JSONObject = { ...(call[0] as JSONObject) };
      delete check["ingestedAt"];
      return check;
    });
  };

const byMonitor: (checks: Array<JSONObject>) => Array<JSONObject> = (
  checks: Array<JSONObject>,
): Array<JSONObject> => {
  const monitorOf: (check: JSONObject) => string = (
    check: JSONObject,
  ): string => {
    return String((check as unknown as ProbeMonitorResponse).monitorId);
  };

  return checks.slice().sort((a: JSONObject, b: JSONObject) => {
    return monitorOf(a).localeCompare(monitorOf(b));
  });
};

// The step result a Test Monitor run kept, from MonitorTestService's call.
const keptTestResult: (call: number) => JSONObject = (
  call: number,
): JSONObject => {
  const input: { monitorStepProbeResponse: Record<string, JSONObject> } =
    mergeStepProbeResponse.mock.calls[call]![0] as {
      monitorStepProbeResponse: Record<string, JSONObject>;
    };

  return input.monitorStepProbeResponse[STEP_ID]!;
};

beforeEach(() => {
  mockQueuedJobs.length = 0;
  mockBodies.clear();
  mockQueue.refusal = null;
  jest.clearAllMocks();
  storeBody.mockReset().mockImplementation(mockStoreBody);
  readBody.mockReset().mockImplementation(mockReadBody);
  deleteBody.mockReset().mockImplementation(mockDeleteBody);
  monitorResource.mockReset().mockResolvedValue({});
  findTest.mockReset().mockResolvedValue(null);
  mergeStepProbeResponse.mockReset().mockResolvedValue(true);
});

describe("a probe's check is queued with its screenshots beside its job, as bytes", () => {
  test("its job carries the check without its screenshots, and their body their images, one after another", async () => {
    const shots: Array<JSONObject> = [
      { "sign-in": screenshot(40_000), cart: screenshot(25_000) },
      { "sign-in": screenshot(9_000) },
    ];
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: shots,
    });

    const queued: MockQueuedJob = await queueCheck(check);
    const probeIngest: JSONObject = probeIngestOf(queued);

    expect(queued.queueName).toBe(QueueName.MonitorIngest);
    expect(queued.name).toBe("ProcessTelemetry");
    expect(queued.id.startsWith("probe-probe-response-general-")).toBe(true);
    expect(probeIngest["jobType"]).toBe(STAGED_SCREENSHOTS_JOB_TYPE);
    expect(stagedScreenshotsOf(queued)).toEqual({
      jobType: "probe-response",
      runs: [
        {
          check: 0,
          run: 0,
          screenshots: [
            { name: "sign-in", bytes: 40_000 },
            { name: "cart", bytes: 25_000 },
          ],
        },
        { check: 0, run: 1, screenshots: [{ name: "sign-in", bytes: 9_000 }] },
      ],
    });

    for (const run of shots) {
      for (const text of Object.values(run)) {
        expect(JSON.stringify(queued.data)).not.toContain(text as string);
      }
    }

    // Everything else of the check is in the job, as it was.
    expect(probeIngest["probeMonitorResponse"]).toEqual({
      probeId: SENDER,
      probeMonitorResponse: withoutScreenshots(check),
    });
    expect(probeIngest["ingestionTimestamp"]).toBe(RECEIVED_AT.toISOString());
    expect(mockBodies.get(bodyKeyOf(queued))!.equals(imagesOf([check]))).toBe(
      true,
    );
  });

  test("a check with 8 MiB of screenshots: its job is under 4 KiB, where it was over 11 MB of base64", async () => {
    const queued: MockQueuedJob = await queueCheck(EIGHT_MIB_CHECK);
    const legacyBytes: number = Buffer.byteLength(
      JSON.stringify(legacyCheckJob(EIGHT_MIB_CHECK)),
      "utf8",
    );

    expect(legacyBytes).toBeGreaterThan(11_000_000);
    expect(queued.dataBytes).toBeLessThan(4096);
    expect(mockBodies.get(bodyKeyOf(queued))!.length).toBe(8 * MIB);
  });

  test("a probe's batch: one body holds every check's screenshots, and the job every check without them", async () => {
    const first: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [{ home: screenshot(3_000) }],
    });
    const second: JSONObject = syntheticCheck({
      monitorId: MONITOR_B,
      runs: [undefined, { search: screenshot(5_000) }],
    });

    const queued: MockQueuedJob = await queueBatch([first, HTTP_CHECK, second]);
    const probeIngest: JSONObject = probeIngestOf(queued);

    expect(queued.id.startsWith("probe-probe-response-batch-")).toBe(true);
    expect(probeIngest["jobType"]).toBe(STAGED_SCREENSHOTS_JOB_TYPE);
    expect(stagedScreenshotsOf(queued).jobType).toBe("probe-response-batch");
    expect(probeIngest["probeMonitorResponses"]).toEqual({
      probeId: SENDER,
      probeMonitorResponses: [
        withoutScreenshots(first),
        HTTP_CHECK,
        withoutScreenshots(second),
      ],
    });
    expect(
      mockBodies.get(bodyKeyOf(queued))!.equals(imagesOf([first, second])),
    ).toBe(true);
  });

  test("a Test Monitor run's check keeps the test it answers", async () => {
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [{ "sign-in": screenshot(2_000) }],
    });

    const queued: MockQueuedJob = await queueCheck(check, "monitor-test");

    expect(queued.id.startsWith(`probe-monitor-test-${TEST_ID}-`)).toBe(true);
    expect(probeIngestOf(queued)["testId"]).toBe(TEST_ID);
    expect(probeIngestOf(queued)["jobType"]).toBe(STAGED_SCREENSHOTS_JOB_TYPE);
    expect(stagedScreenshotsOf(queued).jobType).toBe("monitor-test");
  });

  test("a check with no screenshot is queued as it always was, and nothing is stored beside it", async () => {
    for (const check of [
      HTTP_CHECK,
      syntheticCheck({ monitorId: MONITOR_A, runs: [undefined, {}] }),
    ]) {
      const queued: MockQueuedJob = await queueCheck(check);

      expect(queued.data).toEqual({
        ...legacyCheckJob(check),
        // When it was queued: the release before stamped it the same way.
        ingestionTimestamp: queued.data["ingestionTimestamp"],
      });
    }

    expect(storeBody).not.toHaveBeenCalled();
  });

  test("screenshots that cannot be stored on their own ride in the job, as they did", async () => {
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [{ "sign-in": screenshot(4_000) }],
    });
    storeBody.mockRejectedValueOnce(
      new Error("Redis not connected; cannot store telemetry body"),
    );

    const queued: MockQueuedJob = await queueCheck(check);

    expect(queued.data).toEqual({
      ...legacyCheckJob(check),
      ingestionTimestamp: queued.data["ingestionTimestamp"],
    });
    expect(queued.data).not.toHaveProperty("bodyKey");
    expect(warn).toHaveBeenCalledWith(
      expect.stringContaining("could not be stored in Valkey on their own"),
    );
  });

  test("a job the queue refuses leaves no body behind, and the refusal reaches the route", async () => {
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [{ "sign-in": screenshot(4_000) }],
    });
    mockQueue.refusal = new Error(
      "OOM command not allowed when used memory > 'maxmemory'.",
    );

    await expect(
      TelemetryQueueService.addProbeIngestJob({
        probeId: new ObjectID(SENDER),
        probeMonitorResponse: check,
        jobType: "probe-response",
      }),
    ).rejects.toThrow("OOM command not allowed");

    expect(storeBody).toHaveBeenCalledTimes(1);
    expect(deleteBody).toHaveBeenCalledTimes(1);
    expect(mockBodies.size).toBe(0);
  });
});

describe("the worker puts the screenshots back before anything reads the check", () => {
  test("a check reaches its monitor as it did when its screenshots rode in its job, and its body is deleted", async () => {
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [
        { "sign-in": screenshot(20_000) },
        { "sign-in": screenshot(7_000), cart: screenshot(4_000) },
      ],
    });

    await work(legacyCheckJob(check));
    const queued: MockQueuedJob = await queueCheck(check);
    await work(queued);

    const [asBefore, asNow] = checksReachingMonitors();

    expect(asNow).toEqual(asBefore);
    expect(screenshotsOf(asNow)).toEqual(screenshotsOf(check));
    expect(deleteBody).toHaveBeenCalledWith(bodyKeyOf(queued));
    expect(mockBodies.size).toBe(0);
  });

  test("so does a check with 8 MiB of screenshots", async () => {
    const queued: MockQueuedJob = await queueCheck(EIGHT_MIB_CHECK);
    await work(queued);

    const [reached] = checksReachingMonitors();

    expect(screenshotsOf(reached)).toEqual(screenshotsOf(EIGHT_MIB_CHECK));
    expect(mockBodies.size).toBe(0);
  });

  test("every check of a batch reaches its monitor as it did, and the batch's body is deleted", async () => {
    const checks: Array<JSONObject> = [
      syntheticCheck({
        monitorId: MONITOR_A,
        runs: [{ home: screenshot(3_000) }, { home: screenshot(2_000) }],
      }),
      HTTP_CHECK,
      syntheticCheck({
        monitorId: MONITOR_B,
        runs: [undefined, { search: screenshot(5_000) }],
      }),
    ];

    await work(legacyBatchJob(checks));
    const asBefore: Array<JSONObject> = byMonitor(checksReachingMonitors());
    monitorResource.mockClear();

    const queued: MockQueuedJob = await queueBatch(checks);
    await work(queued);

    expect(byMonitor(checksReachingMonitors())).toEqual(asBefore);
    expect(asBefore).toHaveLength(3);
    expect(mockBodies.size).toBe(0);
  });

  test("a Test Monitor run's result keeps its screenshots, as it did", async () => {
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [
        { "sign-in": screenshot(6_000) },
        { "sign-in": screenshot(3_000) },
      ],
    });

    await work(legacyCheckJob(check, "monitor-test"));
    const queued: MockQueuedJob = await queueCheck(check, "monitor-test");
    await work(queued);

    expect(mergeStepProbeResponse).toHaveBeenCalledTimes(2);
    expect(keptTestResult(1)["syntheticMonitorResponse"]).toEqual(
      keptTestResult(0)["syntheticMonitorResponse"],
    );
    expect(screenshotsOf(keptTestResult(1))).toEqual(screenshotsOf(check));
    expect(
      (mergeStepProbeResponse.mock.calls[1]![0] as { testId: ObjectID }).testId,
    ).toEqual(new ObjectID(TEST_ID));
    expect(mockBodies.size).toBe(0);
  });

  test("an attempt that fails keeps the body for the next one, and the last attempt deletes it", async () => {
    const queued: MockQueuedJob = await queueCheck(
      syntheticCheck({
        monitorId: MONITOR_A,
        runs: [{ "sign-in": screenshot(5_000) }],
      }),
    );
    monitorResource.mockRejectedValue(new Error(TRANSIENT));

    await expect(work(queued, 0)).rejects.toThrow(TRANSIENT);
    await expect(work(queued, 1)).rejects.toThrow(TRANSIENT);
    expect(mockBodies.has(bodyKeyOf(queued))).toBe(true);

    await expect(work(queued, 2)).rejects.toThrow(TRANSIENT);
    expect(mockBodies.has(bodyKeyOf(queued))).toBe(false);
  });

  test("Valkey that cannot be reached fails the attempt, and the next one reads the screenshots", async () => {
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [{ "sign-in": screenshot(5_000) }],
    });
    const queued: MockQueuedJob = await queueCheck(check);
    readBody.mockRejectedValueOnce(
      new Error("Redis not connected; cannot read telemetry body"),
    );

    await expect(work(queued, 0)).rejects.toThrow("Redis not connected");
    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockBodies.has(bodyKeyOf(queued))).toBe(true);

    await work(queued, 1);

    expect(screenshotsOf(checksReachingMonitors()[0])).toEqual(
      screenshotsOf(check),
    );
    expect(mockBodies.size).toBe(0);
  });

  test("a body that is gone: the check still reaches its monitor, each run saying it left its screenshots out", async () => {
    const queued: MockQueuedJob = await queueCheck(
      syntheticCheck({
        monitorId: MONITOR_A,
        runs: [{ "sign-in": screenshot(5_000) }, { cart: screenshot(1_000) }],
      }),
    );
    mockBodies.delete(bodyKeyOf(queued));

    await work(queued);

    const runs: Array<JSONObject> = checksReachingMonitors()[0]![
      "syntheticMonitorResponse"
    ] as Array<JSONObject>;

    expect(runs).toHaveLength(2);

    for (const run of runs) {
      expect(run).not.toHaveProperty("screenshots");
      expect(run["areScreenshotsOmitted"]).toBe(true);
      expect(run["logMessages"]).toHaveLength(1);
    }

    expect(warn).toHaveBeenCalledWith(
      expect.stringContaining("were gone, or not what its job says"),
    );
  });

  test("a batch whose check for one monitor fails: only that check is queued again, its screenshots beside it again", async () => {
    const forA: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [{ home: screenshot(6_000) }],
    });
    const forB: JSONObject = syntheticCheck({
      monitorId: MONITOR_B,
      runs: [{ checkout: screenshot(9_000) }],
    });
    monitorResource.mockImplementation(
      async (check: ProbeMonitorResponse): Promise<JSONObject> => {
        if (check.monitorId.toString() === MONITOR_B) {
          throw new Error(TRANSIENT);
        }

        return {};
      },
    );

    const batch: MockQueuedJob = await queueBatch([forA, forB]);
    await work(batch);

    expect(mockBodies.has(bodyKeyOf(batch))).toBe(false);
    expect(mockQueuedJobs).toHaveLength(2);

    const again: MockQueuedJob = lastQueuedJob();

    expect(probeIngestOf(again)["jobType"]).toBe(STAGED_SCREENSHOTS_JOB_TYPE);
    expect(stagedScreenshotsOf(again).jobType).toBe("probe-response");
    expect(mockBodies.get(bodyKeyOf(again))!.equals(imagesOf([forB]))).toBe(
      true,
    );

    monitorResource.mockReset().mockResolvedValue({});
    await work(again);

    const [reached] = checksReachingMonitors();

    expect(String((reached as unknown as ProbeMonitorResponse).monitorId)).toBe(
      MONITOR_B,
    );
    expect(screenshotsOf(reached)).toEqual(screenshotsOf(forB));
    expect(mockBodies.size).toBe(0);
  });

  test("a staged job that does not say what kind of job it is fails, and its last attempt deletes its body", async () => {
    const queued: MockQueuedJob = await queueCheck(
      syntheticCheck({
        monitorId: MONITOR_A,
        runs: [{ "sign-in": screenshot(1_000) }],
      }),
    );
    const data: Record<string, unknown> = JSON.parse(
      JSON.stringify(queued.data),
    ) as Record<string, unknown>;
    delete (data["probeIngest"] as JSONObject)["stagedScreenshots"];

    await expect(work(data, 2)).rejects.toThrow(
      "does not say what kind of job it is without them",
    );
    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockBodies.has(bodyKeyOf(queued))).toBe(false);
  });
});

describe("while servers run different releases", () => {
  // The kinds of probe ingest the release before #12681 knew.
  const EARLIER_RELEASE_KINDS: Array<string> = [
    "probe-response",
    "probe-response-batch",
    "monitor-test",
    "incoming-email",
    "snmp-trap",
    "network-device-walk",
    "network-device-poll",
    "snmp-trap-batch",
    "monitor-sweep-evaluation",
  ];

  test("a job a server of the release before queued, its screenshots in it, is processed as it always was", async () => {
    const check: JSONObject = syntheticCheck({
      monitorId: MONITOR_A,
      runs: [{ "sign-in": screenshot(8_000) }],
    });

    await work(legacyCheckJob(check));

    expect(screenshotsOf(checksReachingMonitors()[0])).toEqual(
      screenshotsOf(check),
    );
    expect(readBody).not.toHaveBeenCalled();
    expect(deleteBody).not.toHaveBeenCalled();
  });

  test("a worker of the release before does not know a staged job's kind, so hands it back rather than read its check without screenshots", async () => {
    const queued: MockQueuedJob = await queueCheck(
      syntheticCheck({
        monitorId: MONITOR_A,
        runs: [{ "sign-in": screenshot(1_000) }],
      }),
    );

    expect(EARLIER_RELEASE_KINDS).not.toContain(
      probeIngestOf(queued)["jobType"],
    );
    expect(describeUnknownTelemetryJob(queued.data as never)).toBeNull();
  });

  test("a job handed back keeps its body, and the body outlives the half hour a job is handed back for", async () => {
    const queued: MockQueuedJob = await queueCheck(
      syntheticCheck({
        monitorId: MONITOR_A,
        runs: [{ "sign-in": screenshot(1_000) }],
      }),
    );
    // As a worker of the release before meets it: of a kind it does not know.
    const data: Record<string, unknown> = JSON.parse(
      JSON.stringify(queued.data),
    ) as Record<string, unknown>;
    (data["probeIngest"] as JSONObject)["jobType"] =
      "screenshots-staged-by-a-later-release";

    const job: FakeJob = asJob(data);
    const handedBack: Error = await rejectionOf(
      handler(job as unknown as QueueJob, "lock"),
    );

    expect(handedBack.name).toBe("DelayedError");
    expect(job.moveToDelayed).toHaveBeenCalledTimes(1);
    expect(readBody).not.toHaveBeenCalled();
    expect(monitorResource).not.toHaveBeenCalled();
    expect(mockBodies.has(bodyKeyOf(queued))).toBe(true);

    // Nobody runs it for half an hour: it fails, its body left to expire.
    const late: FakeJob = asJob(data, {
      queuedAt: Date.now() - UnknownQueueJob.HAND_BACK_FOR_MS - 60_000,
    });
    const failed: Error = await rejectionOf(
      handler(late as unknown as QueueJob, "lock"),
    );

    expect(failed.name).toBe("UnrecoverableError");
    expect(deleteBody).not.toHaveBeenCalled();
    expect(DEFAULT_BODY_TTL_SECONDS * 1000).toBeGreaterThan(
      UnknownQueueJob.HAND_BACK_FOR_MS,
    );
  });

  test("this release processes every kind of probe ingest the release before queued, and the staged kind", () => {
    for (const kind of EARLIER_RELEASE_KINDS) {
      expect(isKnownProbeIngestJobType(kind)).toBe(true);
    }

    expect(isKnownProbeIngestJobType(STAGED_SCREENSHOTS_JOB_TYPE)).toBe(true);
  });
});
