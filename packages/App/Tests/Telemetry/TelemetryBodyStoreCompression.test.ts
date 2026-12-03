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
import Queue from "Common/Server/Infrastructure/Queue";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import logger from "Common/Server/Utils/Logger";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";
import TelemetryQueueService, {
  BODY_STORE_COMPRESS_MIN_BYTES,
  TelemetryIngestJobData,
  TelemetryType,
  codeBodyForStore,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import OtelPayloadDecoder, {
  MAX_DECOMPRESSED_OTLP_BODY_BYTES,
  OtelPayloadEncoding,
  OtelPayloadFormat,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import {
  estimateInitialDecodeBytes,
  getDeclaredDecodeLimit,
} from "../../FeatureSet/Telemetry/Utils/TelemetryDecodeByteBudget";
import * as TelemetryJsonStaging from "../../FeatureSet/Telemetry/Utils/TelemetryJsonStaging";

/*
 * AN UNCOMPRESSED OTEL BODY IS ZSTD-CODED BEFORE IT SITS IN VALKEY (#12285).
 *
 * An OTLP/HTTP export from the Collector is stored as it arrived, gzipped.
 * The same export over OTLP/gRPC - the Collector's default exporter - was
 * stored decompressed, because grpc-js undoes the grpc-encoding before the
 * handler sees the bytes; so was the OTLP JSON MQTT, the cloud streams,
 * Pyroscope and the probe collections hand the queue. Bodies can be held
 * for hours while ClickHouse refuses inserts, and Valkey's memory is what
 * the ingest sheds load on. The queue now zstd-codes such a body at the
 * fastest level, in libuv's thread pool, and the worker undoes it as it
 * undoes a zstd export.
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
        const key: string = `telemetry:body:coded-${keyCounter}`;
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

// Loaded exactly as OtelPayloadDecoder loads its schemas.
const PROTO_DIR: string = path.resolve(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Telemetry",
  "ProtoFiles",
  "OTel",
  "v1",
);

const ExportTraceServiceRequestType: protobuf.Type = protobuf
  .loadSync(path.join(PROTO_DIR, "trace_service.proto"))
  .lookupType(
    "opentelemetry.proto.collector.trace.v1.ExportTraceServiceRequest",
  );

// Bytes as random as a tracer's ids, but the same on every run.
const random: SeededRandom = seededRandom(12285);

function randomBytes(length: number): Buffer {
  const bytes: Buffer = Buffer.alloc(length);

  for (let index: number = 0; index < length; index++) {
    bytes[index] = random(256);
  }

  return bytes;
}

const ROUTES: Array<string> = [
  "/api/orders",
  "/api/orders/{id}",
  "/api/cart",
  "/api/users/{id}",
  "/health",
  "/api/search",
];
const SERVICES: Array<string> = ["checkout", "cart", "payments", "inventory"];

// One service's spans: traces of eight spans, each the child of the one before.
function resourceSpansOf(index: number, traces: number): JSONObject {
  const spans: Array<JSONObject> = [];
  let time: bigint =
    BigInt("1795000000000000000") + BigInt(index) * BigInt(1000000000);

  for (let trace: number = 0; trace < traces; trace++) {
    const traceId: Buffer = randomBytes(16);
    let parentSpanId: Buffer = Buffer.alloc(0);

    for (let span: number = 0; span < 8; span++) {
      const spanId: Buffer = randomBytes(8);
      const route: string = ROUTES[(trace + span) % ROUTES.length]!;

      spans.push({
        traceId: traceId,
        spanId: spanId,
        parentSpanId: parentSpanId,
        name: `${span % 2 ? "GET" : "POST"} ${route}`,
        kind: span === 0 ? 2 : 3,
        startTimeUnixNano: time.toString(),
        endTimeUnixNano: (time + BigInt(1000000 + span * 37000)).toString(),
        attributes: [
          {
            key: "http.request.method",
            value: { stringValue: span % 2 ? "GET" : "POST" },
          },
          { key: "http.route", value: { stringValue: route } },
          {
            key: "http.response.status_code",
            value: { intValue: span % 11 === 0 ? 500 : 200 },
          },
          {
            key: "server.address",
            value: {
              stringValue: `${SERVICES[span % 4]}.prod.svc.cluster.local`,
            },
          },
          {
            key: "enduser.id",
            value: { stringValue: `user-${(trace * 7919 + index) % 5000}` },
          },
        ],
        status: { code: span % 11 === 0 ? 2 : 1 },
      });

      parentSpanId = spanId;
      time += BigInt(1234567);
    }
  }

  return {
    resource: {
      attributes: [
        {
          key: "service.name",
          value: { stringValue: SERVICES[index % SERVICES.length]! },
        },
        {
          key: "k8s.pod.name",
          value: {
            stringValue: `${SERVICES[index % SERVICES.length]}-7d9f8b-x2x9k`,
          },
        },
      ],
    },
    scopeSpans: [
      {
        scope: {
          name: "go.opentelemetry.io/contrib/instrumentation/net/http/otelhttp",
          version: "0.49.0",
        },
        spans: spans,
      },
    ],
  };
}

// An OTLP/gRPC traces export of at least `bytes`, as protobuf.
function grpcTracesExport(
  bytes: number,
  tracesPerService: number = 20,
): Buffer {
  const resourceSpans: Array<JSONObject> = [];
  let size: number = 0;

  while (size < bytes) {
    const next: JSONObject = resourceSpansOf(
      resourceSpans.length,
      tracesPerService,
    );
    size += ExportTraceServiceRequestType.encode(
      ExportTraceServiceRequestType.fromObject({ resourceSpans: [next] }),
    ).finish().length;
    resourceSpans.push(next);
  }

  return Buffer.from(
    ExportTraceServiceRequestType.encode(
      ExportTraceServiceRequestType.fromObject({
        resourceSpans: resourceSpans,
      }),
    ).finish(),
  );
}

// The request GrpcServer hands the queue: the message's bytes, grpc-encoding undone.
function grpcRequest(body: Buffer): TelemetryRequest {
  return {
    projectId: ObjectID.generate(),
    headers: { "x-oneuptime-service-name": "checkout" },
    body: body,
    productType: ProductType.Traces,
    telemetryIngestBytes: body.length,
  } as unknown as TelemetryRequest;
}

function httpRequest(data: {
  body: Buffer;
  contentEncoding?: string | undefined;
  contentType?: string | undefined;
  productType?: ProductType | undefined;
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
    productType: data.productType ?? ProductType.Traces,
  } as unknown as TelemetryRequest;
}

// A request a producer hands over as an object: OTLP JSON it built.
function objectRequest(body: JSONObject): TelemetryRequest {
  return {
    projectId: ObjectID.generate(),
    headers: {},
    body: body,
    bodyIsPlainJson: true,
  } as unknown as TelemetryRequest;
}

// OTLP logs JSON of `count` records, as a producer builds it.
function otlpLogsObject(count: number): JSONObject {
  const records: Array<JSONObject> = [];

  for (let index: number = 0; index < count; index++) {
    records.push({
      timeUnixNano: `${1795000000000 + index}000000`,
      severityText: index % 9 === 0 ? "ERROR" : "INFO",
      body: { stringValue: `GET /api/orders/${index} 200` },
      attributes: [
        { key: "http.route", value: { stringValue: "/api/orders/{id}" } },
      ],
    });
  }

  return {
    resourceLogs: [
      {
        resource: {
          attributes: [
            { key: "service.name", value: { stringValue: "checkout" } },
          ],
        },
        scopeLogs: [{ logRecords: records }],
      },
    ],
  };
}

async function enqueued(
  req: TelemetryRequest,
  type: TelemetryType = TelemetryType.Traces,
): Promise<{ job: TelemetryIngestJobData; stored: Buffer }> {
  addJobMock.mockClear();
  await TelemetryQueueService.addTelemetryIngestJob(req, type);
  expect(addJobMock).toHaveBeenCalledTimes(1);

  const job: TelemetryIngestJobData = addJobMock.mock
    .calls[0]![3] as TelemetryIngestJobData;

  return { job: job, stored: mockStoredBodies.get(job.bodyKey!)! };
}

// What the worker decodes a stored job's body to, capped where the worker caps it.
async function workerDecode(job: TelemetryIngestJobData): Promise<JSONObject> {
  const declaredLimit: number | undefined = getDeclaredDecodeLimit(job);

  return await OtelPayloadDecoder.decodeFromQueue({
    productType: job.productType!,
    format: job.bodyFormat!,
    encoding: job.bodyEncoding!,
    bodyKey: job.bodyKey!,
    ...(declaredLimit !== undefined ? { maxDecodedBytes: declaredLimit } : {}),
  });
}

// What the worker decoded the same bytes to when they were stored as they came.
async function decodeAsItCame(data: {
  body: Buffer;
  format: OtelPayloadFormat;
  productType: ProductType;
}): Promise<JSONObject> {
  const key: string = `telemetry:body:as-it-came-${mockStoredBodies.size}`;
  mockStoredBodies.set(key, Buffer.from(data.body));

  return await OtelPayloadDecoder.decodeFromQueue({
    productType: data.productType,
    format: data.format,
    encoding: "none",
    bodyKey: key,
  });
}

let bodyStoreBytes: Array<{ bytes: number; operation: unknown }> = [];

beforeEach(() => {
  mockStoredBodies.clear();
  bodyStoreBytes = [];
  const counter: ReturnType<
    typeof AppMetrics.getTelemetryBodyStoreBytesCounter
  > = AppMetrics.getTelemetryBodyStoreBytesCounter();
  jest
    .spyOn(counter, "add")
    .mockImplementation((bytes: number, attributes?: unknown): void => {
      bodyStoreBytes.push({
        bytes: bytes,
        operation: (attributes as { operation?: unknown } | undefined)
          ?.operation,
      });
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the runtime", () => {
  test("has zstd, which every image's Node gives: what is coded here is coded", () => {
    expect(typeof zlib.zstdCompress).toBe("function");
  });
});

describe("an OTLP/gRPC export (#12285)", () => {
  test("of 5 MiB is stored zstd-coded at under 1.5 MiB, and the worker decodes exactly what it decoded before", async () => {
    const body: Buffer = grpcTracesExport(5 * MIB);
    expect(body.length).toBeGreaterThanOrEqual(5 * MIB);

    const { job, stored } = await enqueued(grpcRequest(Buffer.from(body)));

    expect(job.bodyEncoding).toBe("zstd");
    expect(job.bodyFormat).toBe(OtelPayloadFormat.Protobuf);
    expect(stored.length).toBeLessThanOrEqual(1.5 * MIB);
    // Read back, the very bytes grpc-js handed over.
    expect(
      zlib.zstdDecompressSync(stored as unknown as Uint8Array).equals(body),
    ).toBe(true);

    // The size it decodes to, exact, and the size a budget counts, unchanged.
    expect(job.decodeSizeHint).toBe(body.length);
    expect(job.ingestBytes).toBe(body.length);
    expect(getDeclaredDecodeLimit(job)).toBe(body.length);
    expect(estimateInitialDecodeBytes(job)).toBe(
      Math.min(body.length * 3, MAX_DECOMPRESSED_OTLP_BODY_BYTES),
    );

    // The worker's output: as from the body stored as it came.
    const before: JSONObject = await decodeAsItCame({
      body: body,
      format: OtelPayloadFormat.Protobuf,
      productType: ProductType.Traces,
    });

    expect(JSON.stringify(await workerDecode(job))).toBe(
      JSON.stringify(before),
    );

    // The ratio, on the body store's own counter.
    expect(bodyStoreBytes).toEqual([
      { bytes: body.length, operation: "compress_in" },
      { bytes: stored.length, operation: "compress_out" },
    ]);
  });

  test("of 64 KiB is the smallest coded, and one byte less is stored as it came", async () => {
    const coded: Buffer | null = await codeBodyForStore(
      Buffer.alloc(BODY_STORE_COMPRESS_MIN_BYTES, "a"),
    );
    expect(coded).not.toBeNull();
    expect(
      await codeBodyForStore(
        Buffer.alloc(BODY_STORE_COMPRESS_MIN_BYTES - 1, "a"),
      ),
    ).toBeNull();
  });

  test("under 64 KiB is stored as it came", async () => {
    const body: Buffer = grpcTracesExport(20_000, 4);
    expect(body.length).toBeLessThan(BODY_STORE_COMPRESS_MIN_BYTES);

    const { job, stored } = await enqueued(grpcRequest(body));

    expect(job.bodyEncoding).toBe("none");
    expect(stored.equals(body)).toBe(true);
    expect(job.decodeSizeHint).toBe(body.length);
    expect(bodyStoreBytes).toEqual([]);
  });
});

describe("an OTLP/HTTP export (#12285)", () => {
  /*
   * gzip and deflate in stored blocks: valid bodies zstd could still shrink,
   * so a body coded a second time - which the worker would undo only once -
   * cannot pass for one stored as it came.
   */
  test.each([
    [
      "gzip",
      (bytes: Uint8Array): Buffer => {
        return zlib.gzipSync(bytes, { level: 0 });
      },
      true,
    ],
    [
      "deflate",
      (bytes: Uint8Array): Buffer => {
        return zlib.deflateSync(bytes, { level: 0 });
      },
      true,
    ],
    [
      "zstd",
      (bytes: Uint8Array): Buffer => {
        return zlib.zstdCompressSync(bytes);
      },
      false,
    ],
  ] as Array<[OtelPayloadEncoding, (bytes: Uint8Array) => Buffer, boolean]>)(
    "sent as %s is stored exactly as it came",
    async (
      encoding: OtelPayloadEncoding,
      code: (bytes: Uint8Array) => Buffer,
      isShrinkable: boolean,
    ) => {
      const protobufBody: Buffer = grpcTracesExport(300_000);
      const sent: Buffer = code(protobufBody as unknown as Uint8Array);

      if (isShrinkable) {
        expect(
          zlib.zstdCompressSync(sent as unknown as Uint8Array).length,
        ).toBeLessThan(sent.length / 2);
      }

      const { job, stored } = await enqueued(
        httpRequest({ body: sent, contentEncoding: encoding }),
      );

      expect(job.bodyEncoding).toBe(encoding);
      expect(stored.equals(sent)).toBe(true);
      expect(bodyStoreBytes).toEqual([]);
      expect(JSON.stringify(await workerDecode(job))).toBe(
        JSON.stringify(
          await decodeAsItCame({
            body: protobufBody,
            format: OtelPayloadFormat.Protobuf,
            productType: ProductType.Traces,
          }),
        ),
      );
    },
  );

  test("sent uncompressed is stored zstd-coded, and decodes to what it did", async () => {
    const body: Buffer = grpcTracesExport(200_000);

    const { job, stored } = await enqueued(httpRequest({ body: body }));

    expect(job.bodyEncoding).toBe("zstd");
    expect(stored.length).toBeLessThan(body.length / 4);
    expect(job.decodeSizeHint).toBe(body.length);

    expect(JSON.stringify(await workerDecode(job))).toBe(
      JSON.stringify(
        await decodeAsItCame({
          body: body,
          format: OtelPayloadFormat.Protobuf,
          productType: ProductType.Traces,
        }),
      ),
    );
  });

  test("sent as uncompressed JSON is stored zstd-coded, and parses back to the same JSON", async () => {
    const body: JSONObject = otlpLogsObject(2_000);
    const text: string = JSON.stringify(body);

    const { job, stored } = await enqueued(
      httpRequest({
        body: Buffer.from(text, "utf8"),
        contentType: "application/json",
        productType: ProductType.Logs,
      }),
      TelemetryType.Logs,
    );

    expect(job.bodyEncoding).toBe("zstd");
    expect(job.bodyFormat).toBe(OtelPayloadFormat.Json);
    expect(job.decodeSizeHint).toBe(Buffer.byteLength(text));
    expect(
      zlib.zstdDecompressSync(stored as unknown as Uint8Array).toString("utf8"),
    ).toBe(text);
    expect(await workerDecode(job)).toEqual(body);
  });

  test("of bytes zstd cannot shrink is stored as it came", async () => {
    const body: Buffer = randomBytes(100 * 1024);

    const { job, stored } = await enqueued(httpRequest({ body: body }));

    expect(job.bodyEncoding).toBe("none");
    expect(stored.equals(body)).toBe(true);
    expect(bodyStoreBytes).toEqual([]);
  });
});

describe("a body its producer handed over as an object (#12285)", () => {
  test("is stored zstd-coded once its JSON passes 64 KiB, and parses back to the same JSON", async () => {
    const body: JSONObject = otlpLogsObject(2_000);

    const { job, stored } = await enqueued(
      objectRequest(body),
      TelemetryType.Logs,
    );

    const json: string = JSON.stringify(body);
    expect(Buffer.byteLength(json)).toBeGreaterThan(
      BODY_STORE_COMPRESS_MIN_BYTES,
    );
    expect(job.bodyEncoding).toBe("zstd");
    expect(job.bodyFormat).toBe(OtelPayloadFormat.Json);
    expect(job.decodeSizeHint).toBe(Buffer.byteLength(json));
    expect(stored.length).toBeLessThan(Buffer.byteLength(json) / 4);
    expect(
      zlib.zstdDecompressSync(stored as unknown as Uint8Array).toString("utf8"),
    ).toBe(json);
    expect(await workerDecode(job)).toEqual(body);
  });

  test("of a few records is stored as it is", async () => {
    const body: JSONObject = otlpLogsObject(1);

    const { job, stored } = await enqueued(
      objectRequest(body),
      TelemetryType.Logs,
    );

    expect(job.bodyEncoding).toBe("none");
    expect(stored.toString("utf8")).toBe(JSON.stringify(body));
    expect(await workerDecode(job)).toEqual(body);
  });
});

describe("codeBodyForStore", () => {
  test("codes in libuv's thread pool: the event loop turns while a 5 MiB body is coded", async () => {
    const body: Buffer = grpcTracesExport(5 * MIB);
    let hasLoopTurned: boolean = false;

    setImmediate(() => {
      hasLoopTurned = true;
    });

    const coded: Buffer | null = await codeBodyForStore(body);

    expect(coded).not.toBeNull();
    expect(hasLoopTurned).toBe(true);
  });

  test("leaves a body past the worker's ceiling as it is: the worker inflates no further", async () => {
    const atCeiling: Buffer = Buffer.alloc(MAX_DECOMPRESSED_OTLP_BODY_BYTES);
    const coded: Buffer | null = await codeBodyForStore(atCeiling);

    // At the ceiling: coded, and the worker inflates it to exactly that.
    expect(coded).not.toBeNull();
    expect(zlib.zstdDecompressSync(coded as unknown as Uint8Array).length).toBe(
      MAX_DECOMPRESSED_OTLP_BODY_BYTES,
    );

    expect(
      await codeBodyForStore(
        Buffer.alloc(MAX_DECOMPRESSED_OTLP_BODY_BYTES + 1),
      ),
    ).toBeNull();
  });

  test("stores a body it could not code as it came, and says so once", async () => {
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined;
      });
    jest
      .spyOn(TelemetryJsonStaging, "zstdCodeAtFastestLevel")
      .mockRejectedValue(new Error("the pool is gone"));

    const body: Buffer = grpcTracesExport(200_000);

    const first: { job: TelemetryIngestJobData; stored: Buffer } =
      await enqueued(grpcRequest(body));
    const second: { job: TelemetryIngestJobData; stored: Buffer } =
      await enqueued(grpcRequest(body));

    for (const { job, stored } of [first, second]) {
      expect(job.bodyEncoding).toBe("none");
      expect(stored.equals(body)).toBe(true);
      expect(job.decodeSizeHint).toBe(body.length);
    }

    const codingWarnings: Array<string> = warn.mock.calls
      .map((call: Array<unknown>): string => {
        return String(call[0]);
      })
      .filter((message: string): boolean => {
        return message.includes("could not zstd-code a telemetry body");
      });

    expect(codingWarnings).toHaveLength(1);
    expect(codingWarnings[0]).toContain("the pool is gone");
    expect(bodyStoreBytes).toEqual([]);
  });

  test("on a runtime without zstd leaves every body as it came", async () => {
    jest
      .spyOn(TelemetryJsonStaging, "zstdCodeAtFastestLevel")
      .mockResolvedValue(null);

    expect(await codeBodyForStore(grpcTracesExport(200_000))).toBeNull();
    expect(bodyStoreBytes).toEqual([]);
  });
});

describe("TELEMETRY_BODY_STORE_COMPRESS=false", () => {
  afterEach(() => {
    delete process.env["TELEMETRY_BODY_STORE_COMPRESS"];
  });

  test("leaves every body as it came", async () => {
    process.env["TELEMETRY_BODY_STORE_COMPRESS"] = "false";

    const loaded: {
      queue?: { codeBodyForStore: typeof codeBodyForStore } | undefined;
    } = {};

    // The switch is read once, when the module loads, as the rest of Config is.
    jest.isolateModules(() => {
      loaded.queue = jest.requireActual(
        "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
      ) as { codeBodyForStore: typeof codeBodyForStore };
    });

    expect(
      await loaded.queue!.codeBodyForStore(grpcTracesExport(200_000)),
    ).toBeNull();
    // And on, by default.
    expect(await codeBodyForStore(grpcTracesExport(200_000))).not.toBeNull();
  });
});
