import QueueWorker from "Common/Server/Infrastructure/QueueWorker";
import Queue from "Common/Server/Infrastructure/Queue";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import {
  getTelemetryDecodeByteBudget,
  setTelemetryDecodeByteBudgetForTesting,
} from "../../FeatureSet/Telemetry/Jobs/TelemetryIngest/ProcessTelemetry";
import OtelLogsIngestService from "../../FeatureSet/Telemetry/Services/OtelLogsIngestService";
import OtelTracesIngestService from "../../FeatureSet/Telemetry/Services/OtelTracesIngestService";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import OtelProfilesIngestService from "../../FeatureSet/Telemetry/Services/OtelProfilesIngestService";
import TelemetryQueueService, {
  TelemetryIngestJobData,
  TelemetryType,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import OtelPayloadDecoder, {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  OtelPayloadEncoding,
  OtelPayloadFormat,
  TelemetryBodyLargerThanDeclaredError,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import { decompressOtelPayload } from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecompression";
import defaultDecodeByteBudget, {
  DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES,
  TelemetryDecodeByteBudget,
} from "../../FeatureSet/Telemetry/Utils/TelemetryDecodeByteBudget";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import path from "path";
import protobuf from "protobufjs";
import zlib from "zlib";

/*
 * THE WORKER HOLDS A BODY TO THE SIZE IT DECLARED (#12284).
 *
 * Every gzipped OTLP/HTTP export - the Collector's otlphttp exporter gzips
 * by default - used to reserve the 64 MiB decompression ceiling of a
 * 256 MiB decode budget while it was fetched, inflated and decoded: at most
 * four could overlap, and one at the head of the FIFO held back every job
 * behind it. The size is in the body's last four bytes (gzip's ISIZE), or
 * in a zstd frame's header. The queue now reads it at enqueue, and the
 * worker reserves that - three times it for protobuf, whose decoded tree
 * runs larger - and inflates the body no further than it said. A body
 * that inflates past what it declared (several gzip members, several zstd
 * frames, or a lying ISIZE) is read again under the ceiling, so it decodes
 * - or fails - as it did before.
 */

jest.mock("Common/Server/Infrastructure/QueueWorker", () => {
  return {
    __esModule: true,
    default: {
      getWorker: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn().mockResolvedValue(undefined as never),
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

jest.mock("../../FeatureSet/Telemetry/Services/OtelLogsIngestService", () => {
  return {
    __esModule: true,
    default: { processLogsFromQueue: jest.fn() },
  };
});

jest.mock("../../FeatureSet/Telemetry/Services/OtelTracesIngestService", () => {
  return {
    __esModule: true,
    default: { processTracesFromQueue: jest.fn() },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService",
  () => {
    return {
      __esModule: true,
      default: { processMetricsFromQueue: jest.fn() },
    };
  },
);

jest.mock(
  "../../FeatureSet/Telemetry/Services/OtelProfilesIngestService",
  () => {
    return {
      __esModule: true,
      default: { processProfilesFromQueue: jest.fn() },
    };
  },
);

// The bodies the queue stored, by key, read back by the worker.
const mockStoredBodies: Map<string, Buffer> = new Map<string, Buffer>();

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  let keyCounter: number = 0;

  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(async (body: unknown): Promise<string> => {
        keyCounter++;
        const key: string = `telemetry:body:declared-${keyCounter}`;
        mockStoredBodies.set(key, body as Buffer);
        return key;
      }),
      readBody: jest.fn(async (key: unknown): Promise<Buffer | null> => {
        return mockStoredBodies.get(key as string) ?? null;
      }),
      deleteBody: jest.fn(async (): Promise<void> => {}),
    },
  };
});

jest.mock(
  "isolated-vm",
  () => {
    const Isolate: ReturnType<typeof jest.fn> = jest.fn();
    const Reference: ReturnType<typeof jest.fn> = jest.fn();
    const Callback: ReturnType<typeof jest.fn> = jest.fn();
    const ExternalCopy: ReturnType<typeof jest.fn> = jest
      .fn()
      .mockImplementation((value: unknown) => {
        return {
          copyInto: jest.fn(() => {
            return value;
          }),
        };
      });

    return {
      __esModule: true,
      default: { Isolate, Reference, Callback, ExternalCopy },
      Isolate,
      Reference,
      Callback,
      ExternalCopy,
    };
  },
  { virtual: true },
);

const MIB: number = 1024 * 1024;
const PROJECT_ID: string = "11111111-1111-4111-8111-111111112284";

type WorkerHandler = (job: unknown) => Promise<void>;

function capturedHandler(): WorkerHandler {
  const getWorkerMock: jest.Mock =
    QueueWorker.getWorker as unknown as jest.Mock;
  expect(getWorkerMock).toHaveBeenCalled();
  return getWorkerMock.mock.calls[0]![1] as WorkerHandler;
}

const processLogsMock: jest.MockedFunction<
  typeof OtelLogsIngestService.processLogsFromQueue
> = jest.mocked(OtelLogsIngestService.processLogsFromQueue);
const processTracesMock: jest.MockedFunction<
  typeof OtelTracesIngestService.processTracesFromQueue
> = jest.mocked(OtelTracesIngestService.processTracesFromQueue);
const processMetricsMock: jest.MockedFunction<
  typeof OtelMetricsIngestService.processMetricsFromQueue
> = jest.mocked(OtelMetricsIngestService.processMetricsFromQueue);
const processProfilesMock: jest.MockedFunction<
  typeof OtelProfilesIngestService.processProfilesFromQueue
> = jest.mocked(OtelProfilesIngestService.processProfilesFromQueue);
const addJobMock: jest.Mock = Queue.addJob as unknown as jest.Mock;

function waitMs(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

// An OTLP/JSON logs export of about `bytes` bytes, as an SDK sends it.
function otlpLogs(bytes: number): JSONObject {
  const logRecords: Array<JSONObject> = [];
  let size: number = 0;
  let index: number = 0;

  while (size < bytes) {
    const record: JSONObject = {
      timeUnixNano: `${1795000000000 + index}000000`,
      severityNumber: 9,
      severityText: "INFO",
      body: {
        stringValue: `GET /api/orders/${index} served in ${index % 97} ms by worker ${index % 13}`,
      },
      attributes: [
        { key: "http.response.status_code", value: { intValue: 200 } },
        { key: "user.id", value: { stringValue: `user-${index % 1009}` } },
      ],
      traceId: (index * 2654435761).toString(16).padStart(32, "0"),
      spanId: (index * 40503).toString(16).padStart(16, "0"),
    };

    size += JSON.stringify(record).length + 1;
    logRecords.push(record);
    index++;
  }

  return {
    resourceLogs: [
      {
        resource: {
          attributes: [
            { key: "service.name", value: { stringValue: "checkout" } },
          ],
        },
        scopeLogs: [{ scope: { name: "zap" }, logRecords: logRecords }],
      },
    ],
  };
}

function gzip(text: string): Buffer {
  return zlib.gzipSync(Buffer.from(text, "utf8") as unknown as Uint8Array);
}

// The request an OTLP/HTTP route hands the queue: the body as it was sent.
function otlpHttpRequest(data: {
  body: Buffer;
  contentEncoding?: string | undefined;
  contentType?: string | undefined;
}): TelemetryRequest {
  return {
    projectId: new ObjectID(PROJECT_ID),
    headers: {
      "content-type": data.contentType ?? "application/json",
      ...(data.contentEncoding
        ? { "content-encoding": data.contentEncoding }
        : {}),
    },
    body: data.body,
    productType: ProductType.Logs,
  } as unknown as TelemetryRequest;
}

// Queues the request as the route does, and gives back the job the worker gets.
async function enqueueLogs(req: TelemetryRequest): Promise<unknown> {
  const before: number = addJobMock.mock.calls.length;

  await TelemetryQueueService.addTelemetryIngestJob(req, TelemetryType.Logs);

  expect(addJobMock.mock.calls.length).toBe(before + 1);

  const data: TelemetryIngestJobData = addJobMock.mock.calls[
    before
  ]![3] as TelemetryIngestJobData;

  return {
    id: `declared-${before}`,
    name: "ProcessTelemetry",
    attemptsMade: 0,
    data: data,
  };
}

function jobDataOf(job: unknown): TelemetryIngestJobData {
  return (job as { data: TelemetryIngestJobData }).data;
}

function otelJob(data: {
  type: TelemetryType;
  id: number;
  bodyEncoding: OtelPayloadEncoding;
  bodyFormat?: "json" | "protobuf" | undefined;
  decodeSizeHint?: number | undefined;
}): unknown {
  const productMap: Record<string, string> = {
    [TelemetryType.Logs]: "Logs",
    [TelemetryType.Traces]: "Traces",
    [TelemetryType.Metrics]: "Metrics",
    [TelemetryType.Profiles]: "Profiles",
  };

  return {
    id: `${data.type}-${data.id}`,
    name: "ProcessTelemetry",
    attemptsMade: 0,
    data: {
      type: data.type,
      projectId: PROJECT_ID,
      bodyKey: `telemetry:body:${data.type}-${data.id}`,
      bodyFormat: data.bodyFormat ?? "json",
      bodyEncoding: data.bodyEncoding,
      productType: productMap[data.type],
      requestHeaders: {},
      ...(data.decodeSizeHint !== undefined
        ? { decodeSizeHint: data.decodeSizeHint }
        : {}),
    },
  };
}

type DecodeInput = Parameters<typeof OtelPayloadDecoder.decodeFromQueue>[0];

interface Inflate {
  // What the inflate was capped at: undefined for the ceiling.
  maxDecodedBytes: number | undefined;
  outcome: string;
  // What the job's lease held while it ran.
  heldBytes: number;
}

let inflateLog: Array<Inflate> = [];

let decompress: SpyInstance<typeof OtelPayloadDecoder.decompress>;

// Each inflate the worker ran: what it was capped at, and how it ended.
function inflates(): Array<{
  maxDecodedBytes: number | undefined;
  outcome: string;
}> {
  return inflateLog.map(
    (
      inflate: Inflate,
    ): { maxDecodedBytes: number | undefined; outcome: string } => {
      return {
        maxDecodedBytes: inflate.maxDecodedBytes,
        outcome: inflate.outcome,
      };
    },
  );
}

beforeEach(() => {
  processLogsMock.mockReset().mockResolvedValue(undefined);
  processTracesMock.mockReset().mockResolvedValue(undefined);
  processMetricsMock.mockReset().mockResolvedValue(undefined);
  processProfilesMock.mockReset().mockResolvedValue(undefined);
  addJobMock.mockClear();
  mockStoredBodies.clear();
  inflateLog = [];

  // The real inflate, watched.
  decompress = jest
    .spyOn(OtelPayloadDecoder, "decompress")
    .mockImplementation(
      async (
        raw: Buffer,
        encoding: OtelPayloadEncoding,
        maxDecodedBytes?: number | undefined,
      ): Promise<Buffer> => {
        const inflate: Inflate = {
          maxDecodedBytes: maxDecodedBytes,
          outcome: "running",
          heldBytes: getTelemetryDecodeByteBudget().inFlightBytes,
        };
        inflateLog.push(inflate);

        try {
          const inflated: Buffer = await decompressOtelPayload(
            raw,
            encoding,
            maxDecodedBytes,
          );
          inflate.outcome = "inflated";
          return inflated;
        } catch (error) {
          inflate.outcome =
            error instanceof TelemetryBodyLargerThanDeclaredError
              ? "past what it declared"
              : `failed: ${(error as Error).message}`;
          throw error;
        }
      },
    );
});

afterEach(() => {
  setTelemetryDecodeByteBudgetForTesting(defaultDecodeByteBudget);
  jest.restoreAllMocks();
});

describe("a burst of gzipped exports (#12284)", () => {
  test("100 exports that each declare 2 MiB decode together under a 256 MiB budget, none waiting", async () => {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    let activeDecodes: number = 0;
    let peakDecodes: number = 0;
    let peakWaiting: number = 0;
    let peakBytes: number = 0;

    jest
      .spyOn(OtelPayloadDecoder, "decodeFromQueue")
      .mockImplementation(async (): Promise<JSONObject> => {
        activeDecodes++;
        peakDecodes = Math.max(peakDecodes, activeDecodes);
        peakWaiting = Math.max(peakWaiting, budget.waitingCount);
        peakBytes = Math.max(peakBytes, budget.inFlightBytes);
        await waitMs(30);
        activeDecodes--;
        return { resourceLogs: [] };
      });

    await Promise.all(
      Array.from({ length: 100 }, (_value: unknown, index: number) => {
        return handler(
          otelJob({
            type: TelemetryType.Logs,
            id: index,
            bodyEncoding: "gzip",
            decodeSizeHint: 2 * MIB,
          }),
        );
      }),
    );

    // Each held what it declared, 2 MiB, not the 64 MiB ceiling: all 100 fit.
    expect(peakDecodes).toBe(100);
    expect(peakWaiting).toBe(0);
    expect(peakBytes).toBe(200 * MIB);
    expect(processLogsMock).toHaveBeenCalledTimes(100);
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });

  test("the same burst from a release that declared nothing still reserves the ceiling: four at a time", async () => {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    let activeDecodes: number = 0;
    let peakDecodes: number = 0;

    jest
      .spyOn(OtelPayloadDecoder, "decodeFromQueue")
      .mockImplementation(async (): Promise<JSONObject> => {
        activeDecodes++;
        peakDecodes = Math.max(peakDecodes, activeDecodes);
        await waitMs(5);
        activeDecodes--;
        return { resourceLogs: [] };
      });

    await Promise.all(
      Array.from({ length: 12 }, (_value: unknown, index: number) => {
        return handler(
          otelJob({
            type: TelemetryType.Logs,
            id: index,
            bodyEncoding: "gzip",
          }),
        );
      }),
    );

    // A job queued before #12284 carries no size: 64 MiB each, as before.
    expect(peakDecodes).toBe(4);
    expect(processLogsMock).toHaveBeenCalledTimes(12);
    expect(budget.inFlightBytes).toBe(0);
  });
});

describe("what a job reserves before its body is read (#12284)", () => {
  async function reservedFor(job: unknown): Promise<{
    reserved: number;
    input: DecodeInput;
  }> {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    let reserved: number = -1;
    let input: DecodeInput | null = null;

    jest
      .spyOn(OtelPayloadDecoder, "decodeFromQueue")
      .mockImplementation(async (decodeInput: DecodeInput) => {
        reserved = budget.inFlightBytes;
        input = decodeInput;
        return { resourceLogs: [] };
      });

    await handler(job);

    expect(budget.inFlightBytes).toBe(0);

    return { reserved: reserved, input: input! };
  }

  test("a gzipped JSON export: what it declared, and it inflates no further", async () => {
    const result: { reserved: number; input: DecodeInput } = await reservedFor(
      otelJob({
        type: TelemetryType.Logs,
        id: 1,
        bodyEncoding: "gzip",
        decodeSizeHint: 2 * MIB,
      }),
    );

    expect(result.reserved).toBe(2 * MIB);
    expect(result.input.maxDecodedBytes).toBe(2 * MIB);
  });

  test("a gzipped protobuf export: three times what it declared, for its decoded tree", async () => {
    const result: { reserved: number; input: DecodeInput } = await reservedFor(
      otelJob({
        type: TelemetryType.Traces,
        id: 2,
        bodyEncoding: "gzip",
        bodyFormat: "protobuf",
        decodeSizeHint: 2 * MIB,
      }),
    );

    expect(result.reserved).toBe(6 * MIB);
    expect(result.input.maxDecodedBytes).toBe(2 * MIB);
  });

  test("a zstd export with a content size: what it declared", async () => {
    const result: { reserved: number; input: DecodeInput } = await reservedFor(
      otelJob({
        type: TelemetryType.Metrics,
        id: 3,
        bodyEncoding: "zstd",
        decodeSizeHint: 700_000,
      }),
    );

    expect(result.reserved).toBe(700_000);
    expect(result.input.maxDecodedBytes).toBe(700_000);
  });

  test("an uncompressed export: its own length, not a flat 4 MiB, and no cap to pass on", async () => {
    const result: { reserved: number; input: DecodeInput } = await reservedFor(
      otelJob({
        type: TelemetryType.Logs,
        id: 4,
        bodyEncoding: "none",
        decodeSizeHint: 3_000,
      }),
    );

    expect(result.reserved).toBe(3_000);
    expect("maxDecodedBytes" in result.input).toBe(false);
  });

  test("a deflate export declares nothing: still the ceiling, uncapped", async () => {
    const result: { reserved: number; input: DecodeInput } = await reservedFor(
      otelJob({ type: TelemetryType.Profiles, id: 5, bodyEncoding: "deflate" }),
    );

    expect(result.reserved).toBe(DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES);
    expect("maxDecodedBytes" in result.input).toBe(false);
  });

  test("a body that declares the ceiling or more reserves the ceiling, uncapped", async () => {
    const result: { reserved: number; input: DecodeInput } = await reservedFor(
      otelJob({
        type: TelemetryType.Logs,
        id: 6,
        bodyEncoding: "gzip",
        decodeSizeHint: 3_000_000_000,
      }),
    );

    expect(result.reserved).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
    expect("maxDecodedBytes" in result.input).toBe(false);
  });
});

describe("a body queued and decoded for real (#12284)", () => {
  test("a gzipped export is stored as it came, reserves its ISIZE, and is ingested whole", async () => {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    const body: JSONObject = otlpLogs(1.5 * MIB);
    const text: string = JSON.stringify(body);
    const sent: Buffer = gzip(text);

    const job: unknown = await enqueueLogs(
      otlpHttpRequest({ body: sent, contentEncoding: "gzip" }),
    );

    expect(jobDataOf(job).decodeSizeHint).toBe(Buffer.byteLength(text));
    expect(mockStoredBodies.get(jobDataOf(job).bodyKey!)!.equals(sent)).toBe(
      true,
    );

    let reserved: number = -1;
    processLogsMock.mockImplementation(async (req: unknown) => {
      reserved = budget.inFlightBytes;
      expect((req as TelemetryRequest).body).toEqual(body);
    });

    await handler(job);

    expect(processLogsMock).toHaveBeenCalledTimes(1);
    expect(inflates()).toEqual([
      { maxDecodedBytes: Buffer.byteLength(text), outcome: "inflated" },
    ]);
    expect(inflateLog[0]!.heldBytes).toBe(Buffer.byteLength(text));
    // Held to the decoded tree's estimate once decoded: about the JSON's size.
    expect(reserved).toBeGreaterThan(Buffer.byteLength(text) * 0.9);
    expect(reserved).toBeLessThan(Buffer.byteLength(text) * 1.5);
    expect(budget.inFlightBytes).toBe(0);
  });

  test("a gzip body of several members inflates past its last member's ISIZE, is read again under the ceiling, and nothing of it is lost", async () => {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    const body: JSONObject = otlpLogs(400_000);
    const text: string = JSON.stringify(body);
    const cut: number = Math.floor(text.length * 0.8);
    // Two members, as a sender that gzips as it streams writes them.
    const sent: Buffer = Buffer.concat([
      gzip(text.slice(0, cut)),
      gzip(text.slice(cut)),
    ] as unknown as Array<Uint8Array>);

    const job: unknown = await enqueueLogs(
      otlpHttpRequest({ body: sent, contentEncoding: "gzip" }),
    );

    // gzip's ISIZE is the last member's: a fifth of the body.
    expect(jobDataOf(job).decodeSizeHint).toBe(text.length - cut);

    let ingested: unknown = null;
    processLogsMock.mockImplementation(async (req: unknown) => {
      ingested = (req as TelemetryRequest).body;
    });

    await handler(job);

    expect(inflates()).toEqual([
      { maxDecodedBytes: text.length - cut, outcome: "past what it declared" },
      { maxDecodedBytes: undefined, outcome: "inflated" },
    ]);
    // Its first read held what it declared; its second, the ceiling.
    expect(
      inflateLog.map((inflate: Inflate): number => {
        return inflate.heldBytes;
      }),
    ).toEqual([text.length - cut, DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES]);
    expect(decompress).toHaveBeenCalledTimes(2);
    expect(processLogsMock).toHaveBeenCalledTimes(1);
    expect(ingested).toEqual(body);
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });

  test("a gzip body whose ISIZE lies is stopped at the size it declared, then fails under the ceiling as it always did", async () => {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    const text: string = JSON.stringify(otlpLogs(MIB));
    const sent: Buffer = gzip(text);
    // A body that says it is 1,000 bytes and holds a mebibyte.
    sent.writeUInt32LE(1_000, sent.length - 4);

    const job: unknown = await enqueueLogs(
      otlpHttpRequest({ body: sent, contentEncoding: "gzip" }),
    );

    expect(jobDataOf(job).decodeSizeHint).toBe(1_000);

    await expect(handler(job)).rejects.toThrow("incorrect length check");

    expect(inflates()).toEqual([
      { maxDecodedBytes: 1_000, outcome: "past what it declared" },
      {
        maxDecodedBytes: undefined,
        outcome: expect.stringContaining("incorrect length check"),
      },
    ]);
    expect(processLogsMock).not.toHaveBeenCalled();
    expect(budget.inFlightBytes).toBe(0);
    expect(budget.waitingCount).toBe(0);
  });

  test("a zstd body of several frames is read again under the ceiling and ingested whole", async () => {
    if (typeof zlib.zstdCompressSync !== "function") {
      return;
    }

    const handler: WorkerHandler = capturedHandler();
    setTelemetryDecodeByteBudgetForTesting(
      new TelemetryDecodeByteBudget(256 * MIB),
    );

    const body: JSONObject = otlpLogs(300_000);
    const text: string = JSON.stringify(body);
    const cut: number = Math.floor(text.length / 3);
    const sent: Buffer = Buffer.concat([
      zlib.zstdCompressSync(Buffer.from(text.slice(0, cut))),
      zlib.zstdCompressSync(Buffer.from(text.slice(cut))),
    ] as unknown as Array<Uint8Array>);

    const job: unknown = await enqueueLogs(
      otlpHttpRequest({ body: sent, contentEncoding: "zstd" }),
    );

    // A zstd frame's content size is the first frame's.
    expect(jobDataOf(job).decodeSizeHint).toBe(cut);

    let ingested: unknown = null;
    processLogsMock.mockImplementation(async (req: unknown) => {
      ingested = (req as TelemetryRequest).body;
    });

    await handler(job);

    expect(inflates()).toEqual([
      { maxDecodedBytes: cut, outcome: "past what it declared" },
      { maxDecodedBytes: undefined, outcome: "inflated" },
    ]);
    expect(ingested).toEqual(body);
    expect(getTelemetryDecodeByteBudget().inFlightBytes).toBe(0);
  });

  test("a body that fails for another reason is not read twice", async () => {
    const handler: WorkerHandler = capturedHandler();
    setTelemetryDecodeByteBudgetForTesting(
      new TelemetryDecodeByteBudget(256 * MIB),
    );

    // gzip framing around bytes that are not deflate.
    const sent: Buffer = gzip(JSON.stringify(otlpLogs(10_000)));
    sent.fill(0xff, 10, 40);

    const job: unknown = await enqueueLogs(
      otlpHttpRequest({ body: sent, contentEncoding: "gzip" }),
    );

    await expect(handler(job)).rejects.toThrow();

    expect(inflates()).toEqual([
      {
        maxDecodedBytes: jobDataOf(job).decodeSizeHint,
        outcome: expect.stringMatching(/^failed: /),
      },
    ]);
    expect(processLogsMock).not.toHaveBeenCalled();
    expect(getTelemetryDecodeByteBudget().inFlightBytes).toBe(0);
  });

  test("an ingest that fails after a body was read again is not read a third time", async () => {
    const handler: WorkerHandler = capturedHandler();
    setTelemetryDecodeByteBudgetForTesting(
      new TelemetryDecodeByteBudget(256 * MIB),
    );

    const text: string = JSON.stringify(otlpLogs(100_000));
    // Its last member, the one its ISIZE is for, is its last 1,000 bytes.
    const sent: Buffer = Buffer.concat([
      gzip(text.slice(0, text.length - 1000)),
      gzip(text.slice(text.length - 1000)),
    ] as unknown as Array<Uint8Array>);

    const job: unknown = await enqueueLogs(
      otlpHttpRequest({ body: sent, contentEncoding: "gzip" }),
    );

    processLogsMock.mockRejectedValue(new Error("ClickHouse down"));

    await expect(handler(job)).rejects.toThrow("ClickHouse down");

    expect(inflates()).toEqual([
      { maxDecodedBytes: 1000, outcome: "past what it declared" },
      { maxDecodedBytes: undefined, outcome: "inflated" },
    ]);
    expect(processLogsMock).toHaveBeenCalledTimes(1);
    expect(getTelemetryDecodeByteBudget().inFlightBytes).toBe(0);
  });
});

// Loaded exactly as OtelPayloadDecoder loads its schemas.
const ExportLogsServiceRequestType: protobuf.Type = protobuf
  .loadSync(
    path.resolve(
      __dirname,
      "..",
      "..",
      "FeatureSet",
      "Telemetry",
      "ProtoFiles",
      "OTel",
      "v1",
      "logs_service.proto",
    ),
  )
  .lookupType("opentelemetry.proto.collector.logs.v1.ExportLogsServiceRequest");

describe("a body the queue zstd-coded before it stored it (#12285)", () => {
  test("an export sent uncompressed is inflated once, to the length it was sent at, and ingested whole", async () => {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    const body: JSONObject = otlpLogs(1.5 * MIB);
    const sent: Buffer = Buffer.from(JSON.stringify(body), "utf8");

    const job: unknown = await enqueueLogs(otlpHttpRequest({ body: sent }));

    // Stored coded, declaring the length it was sent at.
    expect(jobDataOf(job).bodyEncoding).toBe("zstd");
    expect(jobDataOf(job).decodeSizeHint).toBe(sent.length);
    expect(mockStoredBodies.get(jobDataOf(job).bodyKey!)!.length).toBeLessThan(
      sent.length / 4,
    );

    processLogsMock.mockImplementation(async (req: unknown) => {
      expect((req as TelemetryRequest).body).toEqual(body);
    });

    await handler(job);

    expect(processLogsMock).toHaveBeenCalledTimes(1);
    // Once, capped at exactly its length: never read a second time.
    expect(inflates()).toEqual([
      { maxDecodedBytes: sent.length, outcome: "inflated" },
    ]);
    expect(inflateLog[0]!.heldBytes).toBe(sent.length);
    expect(budget.inFlightBytes).toBe(0);
  });

  test("an OTLP/gRPC export is inflated once, under three times its length, and ingested as it was before", async () => {
    const handler: WorkerHandler = capturedHandler();
    const budget: TelemetryDecodeByteBudget = new TelemetryDecodeByteBudget(
      256 * MIB,
    );
    setTelemetryDecodeByteBudgetForTesting(budget);

    // The message's bytes, as grpc-js hands them over: protobuf, no coding.
    const sent: Buffer = Buffer.from(
      ExportLogsServiceRequestType.encode(
        ExportLogsServiceRequestType.fromObject(otlpLogs(MIB)),
      ).finish(),
    );
    expect(sent.length).toBeGreaterThan(256 * 1024);

    // What the worker decoded the same bytes to, stored as they came.
    mockStoredBodies.set("telemetry:body:grpc-as-it-came", Buffer.from(sent));
    const before: JSONObject = await OtelPayloadDecoder.decodeFromQueue({
      productType: ProductType.Logs,
      format: OtelPayloadFormat.Protobuf,
      encoding: "none",
      bodyKey: "telemetry:body:grpc-as-it-came",
    });
    inflateLog = [];

    const job: unknown = await enqueueLogs(
      otlpHttpRequest({
        body: sent,
        contentType: "application/x-protobuf",
      }),
    );

    expect(jobDataOf(job).bodyEncoding).toBe("zstd");
    expect(jobDataOf(job).bodyFormat).toBe(OtelPayloadFormat.Protobuf);
    expect(jobDataOf(job).decodeSizeHint).toBe(sent.length);

    let ingested: string = "";
    processLogsMock.mockImplementation(async (req: unknown) => {
      ingested = JSON.stringify((req as TelemetryRequest).body);
    });

    await handler(job);

    expect(processLogsMock).toHaveBeenCalledTimes(1);
    expect(ingested).toBe(JSON.stringify(before));
    expect(inflates()).toEqual([
      { maxDecodedBytes: sent.length, outcome: "inflated" },
    ]);
    expect(inflateLog[0]!.heldBytes).toBe(sent.length * 3);
    expect(budget.inFlightBytes).toBe(0);
  });
});
