import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import zlib from "zlib";
import Queue from "Common/Server/Infrastructure/Queue";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import TelemetryQueueService, {
  TelemetryIngestJobData,
  TelemetryType,
  readDecodeSizeHint,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import OtelPayloadDecoder, {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  OtelPayloadFormat,
  TelemetryBodyLargerThanDeclaredError,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import {
  DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES,
  DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES,
  PROTOBUF_DECODED_BYTES_PER_BODY_BYTE,
  estimateInitialDecodeBytes,
  getDeclaredDecodeLimit,
} from "../../FeatureSet/Telemetry/Utils/TelemetryDecodeByteBudget";

/*
 * THE SIZE A BODY DECLARES, READ AT ENQUEUE AND HELD TO IN THE WORKER (#12284).
 *
 * gzip writes a body's decompressed size in its last four bytes (ISIZE),
 * and a zstd frame may write it in its header. The queue reads it off the
 * raw body - never decompressing - and the worker reserves its decode
 * bytes from it and inflates the body no further, in place of a flat
 * 64 MiB for every compressed export.
 */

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
    },
  };
});

const mockStoredBodies: Map<string, Buffer> = new Map<string, Buffer>();

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  let keyCounter: number = 0;

  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(async (body: unknown): Promise<string> => {
        keyCounter++;
        const key: string = `telemetry:body:hint-${keyCounter}`;
        mockStoredBodies.set(key, body as Buffer);
        return key;
      }),
      readBody: jest.fn(async (key: unknown): Promise<Buffer | null> => {
        return mockStoredBodies.get(key as string) ?? null;
      }),
      deleteBody: jest.fn(),
    },
  };
});

const MIB: number = 1024 * 1024;
const addJobMock: jest.Mock = Queue.addJob as unknown as jest.Mock;

function logsText(records: number): string {
  const logRecords: Array<JSONObject> = [];

  for (let index: number = 0; index < records; index++) {
    logRecords.push({
      timeUnixNano: `${1795000000000 + index}000000`,
      severityText: index % 5 === 0 ? "WARN" : "INFO",
      body: { stringValue: `job ${index} finished in ${index % 89} ms` },
      attributes: [{ key: "queue", value: { stringValue: `q-${index % 7}` } }],
    });
  }

  return JSON.stringify({
    resourceLogs: [{ scopeLogs: [{ logRecords: logRecords }] }],
  });
}

function gzip(text: string): Buffer {
  return zlib.gzipSync(Buffer.from(text, "utf8") as unknown as Uint8Array);
}

function zstd(text: string, params?: Record<number, number>): Buffer {
  return zlib.zstdCompressSync(
    Buffer.from(text, "utf8") as unknown as Uint8Array,
    params ? { params: params } : undefined,
  );
}

const hasZstd: boolean = typeof zlib.zstdCompressSync === "function";

function rawRequest(data: {
  body: Buffer;
  contentEncoding?: string | undefined;
  contentType?: string | undefined;
  ingestBytes?: number | undefined;
}): TelemetryRequest {
  return {
    projectId: ObjectID.generate(),
    headers: {
      "content-type": data.contentType ?? "application/x-protobuf",
      ...(data.contentEncoding
        ? { "content-encoding": data.contentEncoding }
        : {}),
    },
    body: data.body,
    productType: ProductType.Traces,
    ...(data.ingestBytes !== undefined
      ? { telemetryIngestBytes: data.ingestBytes }
      : {}),
  } as unknown as TelemetryRequest;
}

async function enqueued(
  req: TelemetryRequest,
  type: TelemetryType = TelemetryType.Traces,
): Promise<TelemetryIngestJobData> {
  addJobMock.mockClear();
  await TelemetryQueueService.addTelemetryIngestJob(req, type);
  expect(addJobMock).toHaveBeenCalledTimes(1);
  return addJobMock.mock.calls[0]![3] as TelemetryIngestJobData;
}

beforeEach(() => {
  mockStoredBodies.clear();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("readDecodeSizeHint: the size a raw body declares, without decompressing it", () => {
  test("a gzip body: its ISIZE, the exact size of a body of one member", () => {
    const text: string = logsText(5_000);

    expect(readDecodeSizeHint(gzip(text), "gzip")).toBe(
      Buffer.byteLength(text),
    );
  });

  test("a gzip body of several members: only its last member's size", () => {
    const body: Buffer = Buffer.concat([
      gzip("a".repeat(5_000)),
      gzip("b".repeat(3_000)),
    ] as unknown as Array<Uint8Array>);

    expect(readDecodeSizeHint(body, "gzip")).toBe(3_000);
  });

  test("bytes sent as gzip that are not gzip: nothing", () => {
    expect(
      readDecodeSizeHint(Buffer.from(logsText(10), "utf8"), "gzip"),
    ).toBeNull();
  });

  test("a zstd frame with its content size: that size; without one: nothing", () => {
    if (!hasZstd) {
      return;
    }

    const text: string = logsText(5_000);

    expect(readDecodeSizeHint(zstd(text), "zstd")).toBe(
      Buffer.byteLength(text),
    );
    expect(
      readDecodeSizeHint(
        zstd(text, { [zlib.constants.ZSTD_c_contentSizeFlag]: 0 }),
        "zstd",
      ),
    ).toBeNull();
  });

  test("deflate declares nothing", () => {
    expect(
      readDecodeSizeHint(
        zlib.deflateSync(Buffer.from(logsText(100)) as unknown as Uint8Array),
        "deflate",
      ),
    ).toBeNull();
  });

  test("an uncompressed body: its own length", () => {
    expect(readDecodeSizeHint(Buffer.alloc(12_345), "none")).toBe(12_345);
  });
});

describe("the queue carries the declared size on the job (#12284)", () => {
  test("a gzipped OTLP/HTTP export: its ISIZE, and its bytes stored as they came", async () => {
    const text: string = logsText(20_000);
    const sent: Buffer = gzip(text);

    const job: TelemetryIngestJobData = await enqueued(
      rawRequest({ body: sent, contentEncoding: "gzip" }),
    );

    expect(job.decodeSizeHint).toBe(Buffer.byteLength(text));
    expect(job.bodyEncoding).toBe("gzip");
    expect(job.bodyFormat).toBe(OtelPayloadFormat.Protobuf);
    expect(job.ingestBytes).toBeUndefined();
    expect(mockStoredBodies.get(job.bodyKey!)!.equals(sent)).toBe(true);
  });

  test("a zstd export: its frame's content size, or nothing when the frame has none", async () => {
    if (!hasZstd) {
      return;
    }

    const text: string = logsText(8_000);

    const withSize: TelemetryIngestJobData = await enqueued(
      rawRequest({ body: zstd(text), contentEncoding: "zstd" }),
    );
    expect(withSize.decodeSizeHint).toBe(Buffer.byteLength(text));

    const streamed: TelemetryIngestJobData = await enqueued(
      rawRequest({
        body: zstd(text, { [zlib.constants.ZSTD_c_contentSizeFlag]: 0 }),
        contentEncoding: "zstd",
      }),
    );
    expect("decodeSizeHint" in streamed).toBe(false);
  });

  test("a deflate export: nothing", async () => {
    const job: TelemetryIngestJobData = await enqueued(
      rawRequest({
        body: zlib.deflateSync(
          Buffer.from(logsText(500)) as unknown as Uint8Array,
        ),
        contentEncoding: "deflate",
      }),
    );

    expect("decodeSizeHint" in job).toBe(false);
    expect(job.bodyEncoding).toBe("deflate");
  });

  test("an uncompressed export: its length", async () => {
    const sent: Buffer = Buffer.from(logsText(300), "utf8");

    const job: TelemetryIngestJobData = await enqueued(
      rawRequest({ body: sent, contentType: "application/json" }),
      TelemetryType.Logs,
    );

    expect(job.decodeSizeHint).toBe(sent.length);
    expect(job.bodyEncoding).toBe("none");
  });

  test("an OTLP/gRPC export: its protobuf's length, beside the ingestBytes a budget counts", async () => {
    const sent: Buffer = Buffer.alloc(40_000, 0x0a);

    const job: TelemetryIngestJobData = await enqueued(
      rawRequest({ body: sent, ingestBytes: sent.length }),
    );

    expect(job.decodeSizeHint).toBe(40_000);
    expect(job.ingestBytes).toBe(40_000);
  });

  test("a body its producer built as OTLP JSON: the length it is stored at", async () => {
    const body: JSONObject = JSON.parse(logsText(200)) as JSONObject;

    const job: TelemetryIngestJobData = await enqueued(
      {
        projectId: ObjectID.generate(),
        headers: {},
        body: body,
        bodyIsPlainJson: true,
      } as unknown as TelemetryRequest,
      TelemetryType.Logs,
    );

    expect(job.decodeSizeHint).toBe(mockStoredBodies.get(job.bodyKey!)!.length);
    expect(job.decodeSizeHint).toBe(Buffer.byteLength(JSON.stringify(body)));
    expect(job.bodyEncoding).toBe("none");
  });
});

describe("estimateInitialDecodeBytes: what a job reserves before its body is read", () => {
  test("a gzipped JSON export declaring 2 MiB reserves 2 MiB; a deflate one still the ceiling", () => {
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "gzip",
        bodyFormat: OtelPayloadFormat.Json,
        decodeSizeHint: 2 * MIB,
      }),
    ).toBe(2 * MIB);

    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "deflate",
        bodyFormat: OtelPayloadFormat.Json,
      }),
    ).toBe(DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES);
  });

  test("a protobuf export reserves three times what it declared, for its decoded tree", () => {
    expect(PROTOBUF_DECODED_BYTES_PER_BODY_BYTE).toBe(3);
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "gzip",
        bodyFormat: OtelPayloadFormat.Protobuf,
        decodeSizeHint: 2 * MIB,
      }),
    ).toBe(6 * MIB);
  });

  test("never more than the ceiling", () => {
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "gzip",
        bodyFormat: OtelPayloadFormat.Protobuf,
        decodeSizeHint: 30 * MIB,
      }),
    ).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "zstd",
        decodeSizeHint: 4_000_000_000,
      }),
    ).toBe(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
  });

  test("an uncompressed export reserves its length, not a flat 4 MiB", () => {
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "none",
        bodyFormat: OtelPayloadFormat.Json,
        decodeSizeHint: 2_048,
      }),
    ).toBe(2_048);
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "none",
        bodyFormat: OtelPayloadFormat.Json,
        decodeSizeHint: 0,
      }),
    ).toBe(0);
  });

  test("the declared size comes before ingestBytes and a budget's count; a staged body's exact size before it", () => {
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "zstd",
        bodyFormat: OtelPayloadFormat.Json,
        decodeSizeHint: 900_000,
        ingestBytes: 120_000,
        ingestionBudgetCharge: { countedBytes: 50_000 } as never,
      }),
    ).toBe(900_000);
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "zstd",
        stagedBodyBytes: 70 * MIB,
        decodeSizeHint: 1_000,
      }),
    ).toBe(70 * MIB);
  });

  test("a job queued before #12284 reserves what it always did", () => {
    expect(
      estimateInitialDecodeBytes({ bodyEncoding: "gzip", ingestBytes: 5_000 }),
    ).toBe(5_000);
    expect(
      estimateInitialDecodeBytes({
        bodyEncoding: "gzip",
        ingestionBudgetCharge: { countedBytes: 7_000 } as never,
      }),
    ).toBe(7_000);
    expect(estimateInitialDecodeBytes({ bodyEncoding: "gzip" })).toBe(
      DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES,
    );
    expect(estimateInitialDecodeBytes({ bodyEncoding: "none" })).toBe(
      DEFAULT_UNCOMPRESSED_DECODE_ESTIMATE_BYTES,
    );
  });

  test("a declared size that is not a size is not used", () => {
    for (const declared of [-1, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(
        estimateInitialDecodeBytes({
          bodyEncoding: "gzip",
          decodeSizeHint: declared,
        }),
      ).toBe(DEFAULT_COMPRESSED_DECODE_ESTIMATE_BYTES);
    }
  });
});

describe("getDeclaredDecodeLimit: how far a coded body may inflate on its first read", () => {
  test("a gzip or zstd body: the size it declared", () => {
    expect(
      getDeclaredDecodeLimit({ bodyEncoding: "gzip", decodeSizeHint: 123_456 }),
    ).toBe(123_456);
    expect(
      getDeclaredDecodeLimit({ bodyEncoding: "zstd", decodeSizeHint: 5_000 }),
    ).toBe(5_000);
  });

  test("an empty body declares 0, and zlib takes no cap under 1 byte", () => {
    expect(
      getDeclaredDecodeLimit({ bodyEncoding: "gzip", decodeSizeHint: 0 }),
    ).toBe(1);
  });

  test("the ceiling or more, nothing declared, or no coding to undo: no limit of its own", () => {
    expect(
      getDeclaredDecodeLimit({
        bodyEncoding: "gzip",
        decodeSizeHint: MAX_DECOMPRESSED_OTLP_BODY_BYTES,
      }),
    ).toBeUndefined();
    expect(getDeclaredDecodeLimit({ bodyEncoding: "gzip" })).toBeUndefined();
    expect(
      getDeclaredDecodeLimit({ bodyEncoding: "none", decodeSizeHint: 100 }),
    ).toBeUndefined();
    expect(
      getDeclaredDecodeLimit({ bodyEncoding: "deflate", decodeSizeHint: 100 }),
    ).toBeUndefined();
    expect(
      getDeclaredDecodeLimit({ bodyEncoding: "gzip", decodeSizeHint: -5 }),
    ).toBeUndefined();
  });
});

describe("OtelPayloadDecoder.decompress with the size a body declared", () => {
  test("a body that is what it said inflates in full at exactly that size", async () => {
    const text: string = logsText(3_000);

    const inflated: Buffer = await OtelPayloadDecoder.decompress(
      gzip(text),
      "gzip",
      Buffer.byteLength(text),
    );

    expect(inflated.toString("utf8")).toBe(text);
  });

  test("an empty body declaring 0 inflates to nothing", async () => {
    const inflated: Buffer = await OtelPayloadDecoder.decompress(
      gzip(""),
      "gzip",
      0,
    );

    expect(inflated.length).toBe(0);
  });

  test("a gzip body of several members stops at its last member's size; without the limit it inflates whole, as before", async () => {
    const body: Buffer = Buffer.concat([
      gzip("a".repeat(5_000)),
      gzip("b".repeat(3_000)),
    ] as unknown as Array<Uint8Array>);

    const error: unknown = await OtelPayloadDecoder.decompress(
      body,
      "gzip",
      3_000,
    ).catch((caught: unknown) => {
      return caught;
    });

    expect(error).toBeInstanceOf(TelemetryBodyLargerThanDeclaredError);
    expect((error as TelemetryBodyLargerThanDeclaredError).declaredBytes).toBe(
      3_000,
    );

    expect((await OtelPayloadDecoder.decompress(body, "gzip")).length).toBe(
      8_000,
    );
  });

  test("a gzip body whose ISIZE lies stops at the size it declared, not after inflating in full", async () => {
    const body: Buffer = gzip("x".repeat(2 * MIB));
    body.writeUInt32LE(4_096, body.length - 4);

    await expect(
      OtelPayloadDecoder.decompress(body, "gzip", 4_096),
    ).rejects.toBeInstanceOf(TelemetryBodyLargerThanDeclaredError);

    // Uncapped, as before #12284: zlib inflates all of it, then refuses it.
    await expect(OtelPayloadDecoder.decompress(body, "gzip")).rejects.toThrow(
      "incorrect length check",
    );
  });

  test("a zstd body of several frames stops at its first frame's size", async () => {
    if (!hasZstd) {
      return;
    }

    const body: Buffer = Buffer.concat([
      zstd("a".repeat(5_000)),
      zstd("b".repeat(3_000)),
    ] as unknown as Array<Uint8Array>);

    await expect(
      OtelPayloadDecoder.decompress(body, "zstd", 5_000),
    ).rejects.toBeInstanceOf(TelemetryBodyLargerThanDeclaredError);
    expect((await OtelPayloadDecoder.decompress(body, "zstd")).length).toBe(
      8_000,
    );
  });

  test("a limit at the ceiling or above is no limit of its own", async () => {
    const body: Buffer = gzip("y".repeat(10_000));

    expect(
      (
        await OtelPayloadDecoder.decompress(
          body,
          "gzip",
          MAX_DECOMPRESSED_OTLP_BODY_BYTES * 2,
        )
      ).length,
    ).toBe(10_000);
  });

  test("a body that is not what its coding says fails as it always did, not as one past its size", async () => {
    const body: Buffer = gzip(logsText(100));
    body.fill(0xff, 10, 30);

    const error: unknown = await OtelPayloadDecoder.decompress(
      body,
      "gzip",
      1_000_000,
    ).catch((caught: unknown) => {
      return caught;
    });

    // zlib's own error, from outside the test's realm: read by its code.
    expect((error as { code?: unknown }).code).toBe("Z_DATA_ERROR");
    expect(error).not.toBeInstanceOf(TelemetryBodyLargerThanDeclaredError);
  });
});
