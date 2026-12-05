import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { TelemetryIngestBodySize } from "Common/Server/Utils/Telemetry/TelemetryIngestBodySize";
import TelemetryIngestionBudget, {
  TelemetryIngestionBudgetAdmission,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import { CLOUD_STREAM_PUBSUB_LOGS_PATH } from "Common/Types/CloudConnection/CloudStream";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import LogsQueueService from "../../FeatureSet/Telemetry/Services/Queue/LogsQueueService";
import {
  buildCloudLoggingResourceLogs,
  readCloudLoggingEntry,
} from "../../FeatureSet/Telemetry/Utils/GcpPubSub/CloudLoggingEntries";
import PubSubLogBatcher, {
  PUBSUB_BATCH_MAX_BYTES,
  PUBSUB_BATCH_MAX_PENDING,
  PUBSUB_BATCH_MAX_RECORDS,
  PUBSUB_PUSH_OVERHEAD_BYTES,
  PubSubBatchFull,
} from "../../FeatureSet/Telemetry/Utils/GcpPubSub/PubSubLogBatcher";
import OtelPayloadDecoder, {
  OtelPayloadFormat,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import { OtelPayloadEncoding } from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecompression";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import {
  auditLogEntry,
  cloudFunctionEntry,
  cloudRunRequestEntry,
  computeSyslogEntry,
  gkeContainerEntry,
} from "./Helpers/FakePubSub";

/*
 * Pub/Sub's one-entry pushes, queued a batch at a time: a project's pushes
 * of a moment become one job, every push is answered only once its job is
 * queued - or refused with it - two projects never share a job, and what
 * waits in a process never grows past its bound.
 */

const PROJECT_A: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_B: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

let queued: Array<{
  projectId: string;
  resourceLogs: Array<JSONObject>;
  body: Buffer;
  records: number;
}>;
let releases: Array<() => void>;
let fails: boolean;
let holds: boolean;

function releaseAll(): void {
  for (const release of releases.splice(0)) {
    release();
  }
}

function resource(name: string): JSONObject {
  return { resource: { attributes: [] }, name };
}

beforeEach(() => {
  PubSubLogBatcher.reset();
  PubSubLogBatcher.maxWaitMs = 20;
  queued = [];
  releases = [];
  fails = false;
  holds = false;
  PubSubLogBatcher.queue = async (data: {
    projectId: ObjectID;
    body: Buffer;
    records: number;
  }): Promise<void> => {
    if (holds) {
      await new Promise<void>((resolve: () => void) => {
        releases.push(resolve);
      });
    }

    if (fails) {
      throw new Error("Redis is away");
    }

    // The job's body, read as the worker reads an OTLP/JSON export.
    queued.push({
      projectId: data.projectId.toString(),
      resourceLogs: (JSON.parse(data.body.toString("utf8")) as JSONObject)[
        "resourceLogs"
      ] as Array<JSONObject>,
      body: data.body,
      records: data.records,
    });
  };
});

afterEach(() => {
  PubSubLogBatcher.reset();
});

describe("a project's pushes of a moment", () => {
  test("are one job, queued after the wait", async () => {
    await Promise.all([
      PubSubLogBatcher.add({
        projectId: PROJECT_A,
        resource: resource("1"),
        records: 1,
      }),
      PubSubLogBatcher.add({
        projectId: PROJECT_A,
        resource: resource("2"),
        records: 1,
      }),
      PubSubLogBatcher.add({
        projectId: PROJECT_A,
        resource: resource("3"),
        records: 1,
      }),
    ]);

    expect(queued).toMatchObject([
      {
        projectId: PROJECT_A.toString(),
        resourceLogs: [resource("1"), resource("2"), resource("3")],
        records: 3,
      },
    ]);
    expect(PubSubLogBatcher.getPending(PROJECT_A)).toBe(0);
  });

  test("are queued at once when a batch is full, without the wait", async () => {
    PubSubLogBatcher.maxWaitMs = 60_000;

    await Promise.all(
      Array.from(
        { length: PUBSUB_BATCH_MAX_RECORDS },
        (_value: unknown, index: number) => {
          return PubSubLogBatcher.add({
            projectId: PROJECT_A,
            resource: resource(String(index)),
            records: 1,
          });
        },
      ),
    );

    expect(queued).toHaveLength(1);
    expect(queued[0]!.resourceLogs).toHaveLength(PUBSUB_BATCH_MAX_RECORDS);
  });

  test("two projects' pushes are two jobs", async () => {
    await Promise.all([
      PubSubLogBatcher.add({
        projectId: PROJECT_A,
        resource: resource("a"),
        records: 1,
      }),
      PubSubLogBatcher.add({
        projectId: PROJECT_B,
        resource: resource("b"),
        records: 1,
      }),
    ]);

    expect(
      queued
        .map((job: { projectId: string }) => {
          return job.projectId;
        })
        .sort(),
    ).toEqual([PROJECT_A.toString(), PROJECT_B.toString()].sort());
  });
});

describe("each push", () => {
  test("is answered only once its job is queued", async () => {
    holds = true;
    let isAnswered: boolean = false;

    const adding: Promise<void> = PubSubLogBatcher.add({
      projectId: PROJECT_A,
      resource: resource("1"),
      records: 1,
    }).then(() => {
      isAnswered = true;
    });

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 60);
    });
    expect(isAnswered).toBe(false);
    expect(PubSubLogBatcher.getPending(PROJECT_A)).toBe(1);

    releaseAll();
    await adding;
    expect(isAnswered).toBe(true);
  });

  test("is refused with its job when the queue cannot take it", async () => {
    fails = true;

    const results: Array<PromiseSettledResult<void>> = await Promise.allSettled(
      [
        PubSubLogBatcher.add({
          projectId: PROJECT_A,
          resource: resource("1"),
          records: 1,
        }),
        PubSubLogBatcher.add({
          projectId: PROJECT_A,
          resource: resource("2"),
          records: 1,
        }),
      ],
    );

    expect(
      results.map((result: PromiseSettledResult<void>) => {
        return result.status;
      }),
    ).toEqual(["rejected", "rejected"]);
    expect(PubSubLogBatcher.getPending(PROJECT_A)).toBe(0);
  });

  test("is refused at once while the project's pushes waiting to be queued are at their bound", async () => {
    holds = true;
    PubSubLogBatcher.maxWaitMs = 0;

    const first: Promise<void> = PubSubLogBatcher.add({
      projectId: PROJECT_A,
      resource: resource("big"),
      records: PUBSUB_BATCH_MAX_PENDING,
    });

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });

    await expect(
      PubSubLogBatcher.add({
        projectId: PROJECT_A,
        resource: resource("one more"),
        records: 1,
      }),
    ).rejects.toBeInstanceOf(PubSubBatchFull);
    // Another project is not held up by it.
    const other: Promise<void> = PubSubLogBatcher.add({
      projectId: PROJECT_B,
      resource: resource("b"),
      records: 1,
    });

    holds = false;
    releaseAll();
    await first;
    await other;
    expect(PubSubLogBatcher.getPending(PROJECT_A)).toBe(0);
  });
});

/*
 * Issue #12516: what waits is bounded in bytes too. A push may carry up to
 * 512 KiB decoded, so 500 of them were a 250 MiB job, and a project's
 * 20,000 waiting records many GiB - over every project, with no bound at
 * all. A batch is queued once it holds PUBSUB_BATCH_MAX_BYTES, and what
 * waits in the whole process is held to maxPendingBytes.
 */

// A resourceLogs entry of about `bytes` bytes of JSON.
function resourceOfBytes(name: string, bytes: number): JSONObject {
  return { ...resource(name), message: "m".repeat(bytes) };
}

function jsonBytes(value: JSONObject): number {
  return Buffer.byteLength(JSON.stringify(value), "utf8");
}

describe("a batch's body", () => {
  test("is byte for byte the JSON the queue wrote from the batch before, as the worker reads it", async () => {
    const entries: Array<JSONObject> = [
      resource("plain"),
      {
        ...resource("unicode"),
        message: 'naïve café ☕ 日本語 \u2028 "quoted"',
      },
      {
        ...resource("nested"),
        attributes: [{ key: "a", value: { intValue: "12" } }],
      },
    ];

    await Promise.all(
      entries.map((entry: JSONObject) => {
        return PubSubLogBatcher.add({
          projectId: PROJECT_A,
          resource: entry,
          records: 1,
        });
      }),
    );

    expect(queued).toHaveLength(1);
    expect(
      queued[0]!.body.equals(
        Buffer.from(JSON.stringify({ resourceLogs: entries }), "utf8"),
      ),
    ).toBe(true);
  });
});

describe("a batch's size", () => {
  test("is queued once it holds PUBSUB_BATCH_MAX_BYTES, and a push that would take it past that starts the next one", async () => {
    PubSubLogBatcher.maxWaitMs = 20;
    const megabyte: number = 1024 * 1024;
    const entries: Array<JSONObject> = Array.from(
      { length: 9 },
      (_value: unknown, index: number) => {
        return resourceOfBytes(String(index), megabyte);
      },
    );

    await Promise.all(
      entries.map((entry: JSONObject) => {
        return PubSubLogBatcher.add({
          projectId: PROJECT_A,
          resource: entry,
          records: 1,
        });
      }),
    );

    // Three of a megabyte each fit; the fourth starts the next batch.
    expect(
      queued.map((job: { records: number }) => {
        return job.records;
      }),
    ).toEqual([3, 3, 3]);

    for (const job of queued) {
      expect(job.body.length).toBeLessThanOrEqual(PUBSUB_BATCH_MAX_BYTES);
    }

    // Every push, once, in the order it came.
    expect(
      queued.flatMap((job: { resourceLogs: Array<JSONObject> }) => {
        return job.resourceLogs;
      }),
    ).toEqual(entries);
    expect(PubSubLogBatcher.getPendingBytes()).toBe(0);
  });

  test("a push larger than a batch may be is a job of its own, queued at once", async () => {
    PubSubLogBatcher.maxWaitMs = 60_000;
    const small: JSONObject = resource("small");
    const large: JSONObject = resourceOfBytes(
      "large",
      PUBSUB_BATCH_MAX_BYTES + 1,
    );

    const first: Promise<void> = PubSubLogBatcher.add({
      projectId: PROJECT_A,
      resource: small,
      records: 1,
    });

    await PubSubLogBatcher.add({
      projectId: PROJECT_A,
      resource: large,
      records: 1,
    });
    await first;

    expect(
      queued.map((job: { resourceLogs: Array<JSONObject> }) => {
        return job.resourceLogs;
      }),
    ).toEqual([[small], [large]]);
  });
});

describe("what waits in this process", () => {
  test("is held to maxPendingBytes over every project: past it, a push is refused at once, and taken again once the queue catches up", async () => {
    holds = true;
    PubSubLogBatcher.maxWaitMs = 0;
    PubSubLogBatcher.maxPendingBytes = 64 * 1024;
    const pushA: JSONObject = resourceOfBytes("a", 40 * 1024);
    const pushB: JSONObject = resourceOfBytes("b", 40 * 1024);

    const first: Promise<void> = PubSubLogBatcher.add({
      projectId: PROJECT_A,
      resource: pushA,
      records: 1,
    });

    expect(PubSubLogBatcher.getPendingBytes()).toBe(
      jsonBytes(pushA) + PUBSUB_PUSH_OVERHEAD_BYTES,
    );

    // Another project's push: the bound is the process's, not the project's.
    await expect(
      PubSubLogBatcher.add({
        projectId: PROJECT_B,
        resource: pushB,
        records: 1,
      }),
    ).rejects.toBeInstanceOf(PubSubBatchFull);

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 10);
    });
    holds = false;
    releaseAll();
    await first;
    expect(PubSubLogBatcher.getPendingBytes()).toBe(0);

    await PubSubLogBatcher.add({
      projectId: PROJECT_B,
      resource: pushB,
      records: 1,
    });

    expect(
      queued.map((job: { projectId: string }) => {
        return job.projectId;
      }),
    ).toEqual([PROJECT_A.toString(), PROJECT_B.toString()]);
  });

  test("a push larger than the bound on its own is still taken when nothing else waits", async () => {
    PubSubLogBatcher.maxPendingBytes = 16 * 1024;

    await PubSubLogBatcher.add({
      projectId: PROJECT_A,
      resource: resourceOfBytes("alone", 64 * 1024),
      records: 1,
    });

    expect(queued).toHaveLength(1);
    expect(PubSubLogBatcher.getPendingBytes()).toBe(0);
  });

  test("is given back when the queue refuses a batch", async () => {
    fails = true;

    await expect(
      PubSubLogBatcher.add({
        projectId: PROJECT_A,
        resource: resourceOfBytes("refused", 8 * 1024),
        records: 1,
      }),
    ).rejects.toThrow("Redis is away");

    expect(PubSubLogBatcher.getPendingBytes()).toBe(0);
    expect(PubSubLogBatcher.getPending(PROJECT_A)).toBe(0);
  });
});

/*
 * A batch's job, through the real queue producer (#12516). The batch now
 * hands the queue its pushes' OTLP JSON as bytes, serialized as each push
 * joined, where it handed over their resources as an object for the queue
 * to write (bodyIsPlainJson). The job is the very job the queue made of
 * them then: the same stored bytes, coding, decode size, headers and
 * budget count. So the worker reads the same body, and writes the same
 * rows.
 */

const QUEUE_AS_SHIPPED: typeof PubSubLogBatcher.queue = PubSubLogBatcher.queue;

// How a batch was queued before #12516: its resources, handed over as an object.
async function queueAsBefore(data: {
  projectId: ObjectID;
  resourceLogs: Array<JSONObject>;
}): Promise<void> {
  const job: Partial<TelemetryRequest> = {
    body: { resourceLogs: data.resourceLogs as unknown as JSONArray },
    headers: {},
    projectId: data.projectId,
    productType: ProductType.Logs,
    path: CLOUD_STREAM_PUBSUB_LOGS_PATH,
    url: CLOUD_STREAM_PUBSUB_LOGS_PATH,
    bodyIsPlainJson: true,
  };

  await LogsQueueService.addLogIngestJob(job as TelemetryRequest);
}

// A push's resource, as the endpoint builds it from Cloud Logging's entry.
function resourceOfEntry(entry: JSONObject): JSONObject {
  return buildCloudLoggingResourceLogs({
    entry: readCloudLoggingEntry(entry)!,
    serviceName: "gcp-acme-prod",
    connectionId: "33333333-3333-4333-8333-333333333333",
    observedAtMs: 1_793_959_142_000,
  }).resourceLogs;
}

// Every kind of entry the endpoint takes, and text no envelope may split.
function resourcesOfEveryKind(): Array<JSONObject> {
  return [
    cloudRunRequestEntry(),
    computeSyslogEntry(),
    cloudFunctionEntry(),
    auditLogEntry(),
    gkeContainerEntry(),
    gkeContainerEntry({
      insertId: "k8s-0002",
      textPayload:
        'naïve café ☕ 日本語 "quoted" \\ ],{"resourceLogs":[ \u2028',
    }),
  ].map(resourceOfEntry);
}

// A job as the worker takes it, but for its body's key and when it was queued.
function comparable(job: JSONObject): JSONObject {
  const copy: JSONObject = { ...job };
  delete copy["bodyKey"];
  delete copy["ingestionTimestamp"];
  return copy;
}

describe("a batch's job, through the real queue producer", () => {
  let stored: Map<string, Buffer>;
  let jobs: Array<JSONObject>;
  let measured: Array<TelemetryIngestBodySize>;

  beforeEach(() => {
    PubSubLogBatcher.queue = QUEUE_AS_SHIPPED;
    stored = new Map();
    jobs = [];
    measured = [];

    jest
      .spyOn(TelemetryBodyStore, "storeBody")
      .mockImplementation(async (body: Buffer): Promise<string> => {
        const key: string = `telemetry:body:pubsub-${stored.size + 1}`;
        stored.set(key, Buffer.from(body));
        return key;
      });
    jest
      .spyOn(TelemetryBodyStore, "readBody")
      .mockImplementation(async (key: string): Promise<Buffer | null> => {
        return stored.get(key) ?? null;
      });
    // The budget's count, as the queue measures it: no budget in force.
    jest
      .spyOn(TelemetryIngestionBudget, "admit")
      .mockImplementation(
        async (data: {
          measure: () => TelemetryIngestBodySize;
        }): Promise<TelemetryIngestionBudgetAdmission> => {
          measured.push(data.measure());
          return { refusal: null, charge: null };
        },
      );
    jest
      .spyOn(Queue, "addJob")
      .mockImplementation(
        async (
          queueName: QueueName,
          _jobId: string,
          _jobName: string,
          data: JSONObject,
        ): Promise<Awaited<ReturnType<typeof Queue.addJob>>> => {
          expect(queueName).toBe(QueueName.Telemetry);
          jobs.push(data);
          return undefined as never;
        },
      );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  // What the worker reads back for a job.
  async function readAsTheWorker(job: JSONObject): Promise<JSONObject> {
    return await OtelPayloadDecoder.decodeFromQueue({
      productType: job["productType"] as ProductType,
      format: job["bodyFormat"] as OtelPayloadFormat,
      encoding: job["bodyEncoding"] as OtelPayloadEncoding,
      bodyKey: job["bodyKey"] as string,
    });
  }

  test("is the very job the queue made of the same pushes before: the same stored bytes, coding, sizes, headers and budget count", async () => {
    // Past the size the queue codes a body at (64 KiB), and still one batch.
    const many: Array<JSONObject> = Array.from(
      { length: 300 },
      (_value: unknown, index: number) => {
        return resourceOfEntry(
          cloudFunctionEntry({
            insertId: `fn-${index}`,
            jsonPayload: {
              message: `Payment ${index} failed: card declined`,
              orderId: `o-${index}`,
              attempt: index % 5,
              retryable: index % 2 === 0,
            },
          }),
        );
      },
    );

    for (const resources of [resourcesOfEveryKind(), many]) {
      jobs = [];
      measured = [];

      await queueAsBefore({ projectId: PROJECT_A, resourceLogs: resources });
      await Promise.all(
        resources.map((resource: JSONObject) => {
          return PubSubLogBatcher.add({
            projectId: PROJECT_A,
            resource: resource,
            records: 1,
          });
        }),
      );

      expect(jobs).toHaveLength(2);

      const before: JSONObject = jobs[0]!;
      const now: JSONObject = jobs[1]!;
      const json: number = Buffer.byteLength(
        JSON.stringify({ resourceLogs: resources }),
        "utf8",
      );

      expect(comparable(now)).toEqual(comparable(before));
      expect(
        stored
          .get(now["bodyKey"] as string)!
          .equals(stored.get(before["bodyKey"] as string)!),
      ).toBe(true);
      expect(measured).toEqual([
        { bytes: json, isExact: true },
        { bytes: json, isExact: true },
      ]);

      // And what that job is: OTLP/JSON logs, coded once it is 64 KiB.
      expect(now).toMatchObject({
        type: "logs",
        projectId: PROJECT_A.toString(),
        productType: ProductType.Logs,
        bodyFormat: OtelPayloadFormat.Json,
        bodyEncoding: json >= 64 * 1024 ? "zstd" : "none",
        decodeSizeHint: json,
        requestHeaders: {},
      });
      expect(now["ingestBytes"]).toBeUndefined();
      expect(await readAsTheWorker(now)).toEqual({ resourceLogs: resources });
    }
  });

  test("pushes past a batch's size are jobs of at most that size, which read back are every push the one job held before, in order", async () => {
    // About 60 KiB each: the most body an entry keeps is 64 KiB.
    const resources: Array<JSONObject> = Array.from(
      { length: 160 },
      (_value: unknown, index: number) => {
        return resourceOfEntry(
          gkeContainerEntry({
            insertId: `k8s-big-${index}`,
            textPayload: `${index}: ${"stack frame at handler.go:42 ".repeat(2_100)}`,
          }),
        );
      },
    );

    await queueAsBefore({ projectId: PROJECT_A, resourceLogs: resources });

    const before: JSONObject = jobs[0]!;

    expect(before["decodeSizeHint"] as number).toBeGreaterThan(
      2 * PUBSUB_BATCH_MAX_BYTES,
    );

    await Promise.all(
      resources.map((resource: JSONObject) => {
        return PubSubLogBatcher.add({
          projectId: PROJECT_A,
          resource: resource,
          records: 1,
        });
      }),
    );

    const now: Array<JSONObject> = jobs.slice(1);

    expect(now.length).toBeGreaterThanOrEqual(3);

    /*
     * Each batch is queued as soon as it is cut, without waiting on the one
     * before (as MqttMetricsBatcher's are), and the producer codes and
     * stores a body before it adds the job: zstd on libuv's threadpool, so a
     * later batch's job can be added first. A job holds a run of pushes in
     * the order they came; the jobs are read in the order of the pushes they
     * hold.
     */
    const positionOf: Map<string, number> = new Map(
      resources.map((resource: JSONObject, index: number) => {
        return [JSON.stringify(resource), index];
      }),
    );
    const batches: Array<{ first: number; held: Array<JSONObject> }> = [];

    for (const job of now) {
      expect(comparable(job)).toEqual({
        ...comparable(before),
        decodeSizeHint: job["decodeSizeHint"],
      });
      expect(job["decodeSizeHint"] as number).toBeLessThanOrEqual(
        PUBSUB_BATCH_MAX_BYTES,
      );

      const held: Array<JSONObject> = (await readAsTheWorker(job))[
        "resourceLogs"
      ] as Array<JSONObject>;
      const first: number | undefined = positionOf.get(JSON.stringify(held[0]));

      expect(first).toBeDefined();
      batches.push({ first: first!, held: held });
    }

    const read: Array<JSONObject> = batches
      .sort(
        (
          a: { first: number; held: Array<JSONObject> },
          b: { first: number; held: Array<JSONObject> },
        ) => {
          return a.first - b.first;
        },
      )
      .flatMap((batch: { first: number; held: Array<JSONObject> }) => {
        return batch.held;
      });

    expect(read).toEqual(
      (await readAsTheWorker(before))["resourceLogs"] as Array<JSONObject>,
    );
    expect(read).toEqual(resources);
    expect(PubSubLogBatcher.getPendingBytes()).toBe(0);
  });
});
