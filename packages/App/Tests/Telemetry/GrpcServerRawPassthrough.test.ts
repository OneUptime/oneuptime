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
import * as grpc from "@grpc/grpc-js";
import * as protoLoader from "@grpc/proto-loader";
import http2 from "http2";
import path from "path";
import zlib from "zlib";
import ObjectID from "Common/Types/ObjectID";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import { TelemetryIngestRefusalReason } from "Common/Types/Telemetry/TelemetryIngestRefusal";
import {
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import Queue from "Common/Server/Infrastructure/Queue";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import TelemetryIngestionKeyRateLimiter, {
  TelemetryIngestionKeyLimitOutcome,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestShedding from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import TelemetryIngestionKeyLastUsed from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyLastUsed";
import { RETRY_INFO_TYPE_URL } from "Common/Server/Utils/Telemetry/GoogleRpcStatus";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import OtelPayloadDecoder, {
  OtelPayloadFormat,
} from "../../FeatureSet/Telemetry/Utils/OtelPayloadDecoder";
import {
  TelemetryIngestJobData,
  binaryToBase64Replacer,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import {
  OTLP_PROTO_LOADER_OPTIONS,
  RATE_LIMITED_INGESTION_KEY_MESSAGE,
  getExportMessageSize,
  startGrpcServer,
  useRawProtobufRequestDeserialize,
} from "../../FeatureSet/Telemetry/GrpcServer";

jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
    },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
    },
  };
});

jest.mock("Common/Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      markUsed: jest.fn(),
    },
  };
});

jest.mock(
  "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter",
    ) as Record<string, unknown>;

    return {
      __esModule: true,
      ...actual,
      default: {
        consume: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestionBudget", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestionBudget",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      admit: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestShedding", () => {
  return {
    __esModule: true,
    default: {
      getRefusal: jest.fn(),
    },
  };
});

jest.mock(
  "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder",
  () => {
    return {
      __esModule: true,
      default: {
        record: jest.fn(),
      },
      recordTelemetryIngestBillingRefusal: jest.fn(),
    };
  },
);

jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestionKeyLastUsed", () => {
  return {
    __esModule: true,
    default: {
      stamp: jest.fn(),
    },
  };
});

jest.mock(
  "Common/Server/Utils/Telemetry/TelemetryIngestUnknownKeyRefusals",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "Common/Server/Utils/Telemetry/TelemetryIngestUnknownKeyRefusals",
    ) as Record<string, unknown>;

    return {
      __esModule: true,
      ...actual,
      default: {
        record: jest.fn(),
      },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Utils/TelemetryBodyStore", () => {
  return {
    __esModule: true,
    default: {
      storeBody: jest.fn(),
      readBody: jest.fn(),
      deleteBody: jest.fn(),
    },
  };
});

type MockFn = ReturnType<typeof jest.fn>;

const PROTO_DIR: string = path.resolve(
  __dirname,
  "../../FeatureSet/Telemetry/ProtoFiles/OTel/v1",
);

interface RawGrpcReply {
  status: string | undefined;
  message: string | undefined;
  statusDetailsBin: Buffer | undefined;
  body: Buffer;
}

interface SignalFixture {
  name: string;
  path: string;
  productType: ProductType;
  protoFile: string;
  packagePath: Array<string>;
  payload: Record<string, unknown>;
  verifyDecoded: (decoded: JSONObject) => void;
}

const TRACE_ID: Buffer = Buffer.from("0af7651916cd43dd8448eb211c80319c", "hex");
const SPAN_ID: Buffer = Buffer.from("b7ad6b7169203331", "hex");
const PROFILE_ID: Buffer = Buffer.from(
  "5c1b1f9a6e3d4c0b8e2f7a9d1c3b5e7f",
  "hex",
);
const TIME_UNIX_NANO: string = "1758800000123456789";

const SIGNAL_FIXTURES: Array<SignalFixture> = [
  {
    name: "traces",
    path: "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
    productType: ProductType.Traces,
    protoFile: "trace_service.proto",
    packagePath: [
      "opentelemetry",
      "proto",
      "collector",
      "trace",
      "v1",
      "TraceService",
    ],
    payload: {
      resourceSpans: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: "checkout-api" } },
            ],
          },
          scopeSpans: [
            {
              spans: [
                {
                  traceId: TRACE_ID,
                  spanId: SPAN_ID,
                  name: "POST /orders",
                  kind: "SPAN_KIND_SERVER",
                  startTimeUnixNano: TIME_UNIX_NANO,
                  endTimeUnixNano: "1758800000623456789",
                },
              ],
            },
          ],
        },
      ],
    },
    verifyDecoded: (decoded: JSONObject): void => {
      const resourceSpans: Array<JSONObject> = decoded[
        "resourceSpans"
      ] as Array<JSONObject>;
      expect(resourceSpans).toHaveLength(1);
      const scopeSpans: Array<JSONObject> = resourceSpans[0]![
        "scopeSpans"
      ] as Array<JSONObject>;
      const span: JSONObject = (
        scopeSpans[0]!["spans"] as Array<JSONObject>
      )[0]!;
      expect(span["name"]).toBe("POST /orders");
      expect(span["startTimeUnixNano"]).toBe(TIME_UNIX_NANO);
      expect(span["traceId"]).toBe(TRACE_ID.toString("base64"));
    },
  },
  {
    name: "logs",
    path: "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
    productType: ProductType.Logs,
    protoFile: "logs_service.proto",
    packagePath: [
      "opentelemetry",
      "proto",
      "collector",
      "logs",
      "v1",
      "LogsService",
    ],
    payload: {
      resourceLogs: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: "billing-worker" } },
            ],
          },
          scopeLogs: [
            {
              logRecords: [
                {
                  timeUnixNano: TIME_UNIX_NANO,
                  severityNumber: "SEVERITY_NUMBER_ERROR",
                  severityText: "ERROR",
                  body: { stringValue: "stripe timeout" },
                },
              ],
            },
          ],
        },
      ],
    },
    verifyDecoded: (decoded: JSONObject): void => {
      const resourceLogs: Array<JSONObject> = decoded[
        "resourceLogs"
      ] as Array<JSONObject>;
      expect(resourceLogs).toHaveLength(1);
      const scopeLogs: Array<JSONObject> = resourceLogs[0]![
        "scopeLogs"
      ] as Array<JSONObject>;
      const record: JSONObject = (
        scopeLogs[0]!["logRecords"] as Array<JSONObject>
      )[0]!;
      expect(record["timeUnixNano"]).toBe(TIME_UNIX_NANO);
      expect((record["body"] as JSONObject)["stringValue"]).toBe(
        "stripe timeout",
      );
    },
  },
  {
    name: "metrics",
    path: "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export",
    productType: ProductType.Metrics,
    protoFile: "metrics_service.proto",
    packagePath: [
      "opentelemetry",
      "proto",
      "collector",
      "metrics",
      "v1",
      "MetricsService",
    ],
    payload: {
      resourceMetrics: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: "edge-proxy" } },
            ],
          },
          scopeMetrics: [
            {
              metrics: [
                {
                  name: "http.requests.total",
                  sum: {
                    aggregationTemporality:
                      "AGGREGATION_TEMPORALITY_CUMULATIVE",
                    isMonotonic: true,
                    dataPoints: [{ timeUnixNano: TIME_UNIX_NANO, asInt: "99" }],
                  },
                },
              ],
            },
          ],
        },
      ],
    },
    verifyDecoded: (decoded: JSONObject): void => {
      const resourceMetrics: Array<JSONObject> = decoded[
        "resourceMetrics"
      ] as Array<JSONObject>;
      expect(resourceMetrics).toHaveLength(1);
      const scopeMetrics: Array<JSONObject> = resourceMetrics[0]![
        "scopeMetrics"
      ] as Array<JSONObject>;
      const metric: JSONObject = (
        scopeMetrics[0]!["metrics"] as Array<JSONObject>
      )[0]!;
      expect(metric["name"]).toBe("http.requests.total");
      const dp: JSONObject = (
        (metric["sum"] as JSONObject)["dataPoints"] as Array<JSONObject>
      )[0]!;
      expect(dp["asInt"]).toBe("99");
      expect(dp["timeUnixNano"]).toBe(TIME_UNIX_NANO);
    },
  },
  {
    name: "profiles",
    path: "/opentelemetry.proto.collector.profiles.v1development.ProfilesService/Export",
    productType: ProductType.Profiles,
    protoFile: "profiles_service.proto",
    packagePath: [
      "opentelemetry",
      "proto",
      "collector",
      "profiles",
      "v1development",
      "ProfilesService",
    ],
    payload: {
      resourceProfiles: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: "profiler-svc" } },
            ],
          },
          scopeProfiles: [
            {
              profiles: [
                {
                  profileId: PROFILE_ID,
                  timeUnixNano: TIME_UNIX_NANO,
                  durationNano: "1000000000",
                },
              ],
            },
          ],
        },
      ],
      dictionary: {
        stringTable: ["", "cpu", "nanoseconds"],
      },
    },
    verifyDecoded: (decoded: JSONObject): void => {
      const resourceProfiles: Array<JSONObject> = decoded[
        "resourceProfiles"
      ] as Array<JSONObject>;
      expect(resourceProfiles).toHaveLength(1);
      const scopeProfiles: Array<JSONObject> = resourceProfiles[0]![
        "scopeProfiles"
      ] as Array<JSONObject>;
      const profile: JSONObject = (
        scopeProfiles[0]!["profiles"] as Array<JSONObject>
      )[0]!;
      expect(profile["profileId"]).toBe(PROFILE_ID.toString("base64"));
      expect(profile["timeUnixNano"]).toBe(TIME_UNIX_NANO);
      expect(profile["durationNano"]).toBe("1000000000");
      const dict: JSONObject = decoded["dictionary"] as JSONObject;
      expect(dict["stringTable"]).toEqual(["", "cpu", "nanoseconds"]);
    },
  },
];

function serializeFixture(fixture: SignalFixture): Buffer {
  const pkgDef: protoLoader.PackageDefinition = protoLoader.loadSync(
    path.join(PROTO_DIR, fixture.protoFile),
    OTLP_PROTO_LOADER_OPTIONS,
  );
  let node: unknown = grpc.loadPackageDefinition(pkgDef);

  for (const segment of fixture.packagePath) {
    node = (node as Record<string, unknown>)[segment];
  }

  const serviceDef: grpc.ServiceDefinition = (
    node as grpc.ServiceClientConstructor
  ).service;

  return serviceDef["Export"]!.requestSerialize(fixture.payload);
}

function buildPolicy(
  overrides?: Partial<TelemetryIngestionKeyPolicy>,
): TelemetryIngestionKeyPolicy {
  return {
    projectId: ObjectID.generate(),
    ingestionKeyId: ObjectID.generate(),
    keyType: TelemetryIngestionKeyType.Server,
    isEnabled: true,
    expiresAt: null,
    allowedOrigins: [],
    requestsPerMinuteLimit: null,
    pinnedServiceName: null,
    dailyIngestionBudgetsInGB: null,
    ingestionRateLimitsInBytesPerSecond: null,
    ...overrides,
  };
}

describe("GrpcServer pre-auth zero-copy OTLP pass-through and per-key rate limiting", () => {
  const storedBodies: Map<string, Buffer> = new Map<string, Buffer>();
  let bodySeq: number = 0;
  let grpcServer: grpc.Server | null = null;
  let grpcPort: number = 0;

  async function sendRawGrpc(options: {
    rpcPath: string;
    bytes: Buffer;
    gzip?: boolean;
    token?: string | null;
  }): Promise<RawGrpcReply> {
    const wirePayload: Buffer = options.gzip
      ? zlib.gzipSync(options.bytes)
      : options.bytes;
    const frame: Buffer = Buffer.alloc(5 + wirePayload.length);
    frame.writeUInt8(options.gzip ? 1 : 0, 0);
    frame.writeUInt32BE(wirePayload.length, 1);
    wirePayload.copy(frame, 5);

    const session: http2.ClientHttp2Session = http2.connect(
      `http://127.0.0.1:${grpcPort}`,
    );

    try {
      return await new Promise<RawGrpcReply>(
        (
          resolve: (reply: RawGrpcReply) => void,
          reject: (error: Error) => void,
        ) => {
          const stream: http2.ClientHttp2Stream = session.request({
            ":method": "POST",
            ":path": options.rpcPath,
            "content-type": "application/grpc",
            te: "trailers",
            ...(options.gzip ? { "grpc-encoding": "gzip" } : {}),
            ...(options.token ? { "x-oneuptime-token": options.token } : {}),
          });

          let headers: http2.IncomingHttpHeaders = {};
          let trailers: http2.IncomingHttpHeaders = {};
          const chunks: Array<Buffer> = [];

          stream.on("response", (received: http2.IncomingHttpHeaders) => {
            headers = received;
          });
          stream.on("trailers", (received: http2.IncomingHttpHeaders) => {
            trailers = received;
          });
          stream.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          stream.on("end", () => {
            const status: unknown =
              trailers["grpc-status"] ?? headers["grpc-status"];
            const statusMessage: unknown =
              trailers["grpc-message"] ?? headers["grpc-message"];
            const detailsRaw: unknown =
              trailers["grpc-status-details-bin"] ??
              headers["grpc-status-details-bin"];

            resolve({
              status: status === undefined ? undefined : String(status),
              message:
                statusMessage === undefined
                  ? undefined
                  : decodeURIComponent(String(statusMessage)),
              statusDetailsBin:
                typeof detailsRaw === "string"
                  ? Buffer.from(detailsRaw, "base64")
                  : undefined,
              body: Buffer.concat(chunks),
            });
          });
          stream.on("error", reject);
          stream.end(frame);
        },
      );
    } finally {
      session.close();
    }
  }

  beforeAll(async () => {
    const originalBindAsync: grpc.Server["bindAsync"] =
      grpc.Server.prototype.bindAsync;
    const started: Promise<{ server: grpc.Server; port: number }> = new Promise(
      (
        resolve: (value: { server: grpc.Server; port: number }) => void,
        reject: (err: Error) => void,
      ) => {
        jest
          .spyOn(grpc.Server.prototype, "bindAsync")
          .mockImplementation(function (
            this: grpc.Server,
            _address: string,
            credentials: grpc.ServerCredentials,
            cb: (err: Error | null, port: number) => void,
          ): void {
            originalBindAsync.call(
              this,
              "127.0.0.1:0",
              credentials,
              (err: Error | null, port: number) => {
                cb(err, port);
                if (err) {
                  reject(err);
                  return;
                }
                resolve({ server: this, port });
              },
            );
          });
      },
    );

    jest.spyOn(logger, "info").mockImplementation(() => {
      return undefined;
    });

    startGrpcServer();
    const bound: { server: grpc.Server; port: number } = await started;
    grpcServer = bound.server;
    grpcPort = bound.port;
    jest.restoreAllMocks();
  });

  afterAll(() => {
    grpcServer?.forceShutdown();
  });

  beforeEach(() => {
    jest.clearAllMocks();
    storedBodies.clear();
    bodySeq = 0;

    (TelemetryBodyStore.storeBody as unknown as MockFn).mockImplementation(
      async (buf: unknown): Promise<string> => {
        const key: string = `body-key-${++bodySeq}`;
        storedBodies.set(key, buf as Buffer);
        return key;
      },
    );
    (TelemetryBodyStore.readBody as unknown as MockFn).mockImplementation(
      async (key: unknown): Promise<Buffer | null> => {
        return storedBodies.get(key as string) ?? null;
      },
    );
    (Queue.addJob as unknown as MockFn).mockResolvedValue(undefined);
    (TelemetryIngestShedding.getRefusal as unknown as MockFn).mockReturnValue(
      null,
    );
    (TelemetryIngestionBudget.admit as unknown as MockFn).mockResolvedValue({
      refusal: null,
      charge: null,
    });
    (
      TelemetryIngestionKeyRateLimiter.consume as unknown as MockFn
    ).mockResolvedValue({
      outcome: TelemetryIngestionKeyLimitOutcome.Allowed,
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("useRawProtobufRequestDeserialize passes raw Buffer through without mutating or invoking protobufjs", () => {
    const spyDeserialize: MockFn = jest.fn(() => {
      throw new Error("protobufjs deserializer must not run on gRPC ingress");
    });

    const originalDef: grpc.ServiceDefinition = {
      Export: {
        path: "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
        requestStream: false,
        responseStream: false,
        requestSerialize: (value: unknown): Buffer => {
          return value as Buffer;
        },
        requestDeserialize:
          spyDeserialize as unknown as grpc.deserialize<unknown>,
        responseSerialize: (): Buffer => {
          return Buffer.alloc(0);
        },
        responseDeserialize: (): Record<string, unknown> => {
          return {};
        },
      },
    };

    const wrapped: grpc.ServiceDefinition =
      useRawProtobufRequestDeserialize(originalDef);
    const input: Buffer = Buffer.from([0x0a, 0x02, 0x01, 0x02]);

    const output: unknown = wrapped["Export"]!.requestDeserialize(input);

    // Exact same Buffer reference (zero copy) and original deserializer untouched.
    expect(output).toBe(input);
    expect(spyDeserialize).not.toHaveBeenCalled();
    expect(originalDef["Export"]!.requestDeserialize).toBe(spyDeserialize);
    expect(getExportMessageSize(input)).toBe(input.byteLength);
    expect(getExportMessageSize(new Uint8Array([1, 2, 3]))).toBe(3);
  });

  test("rejects unauthenticated, disabled, rate-limited, and shed garbage bytes BEFORE any protobuf decode", async () => {
    // Wire-invalid protobuf bytes (truncated varint / illegal wire type 7).
    const malformedProtobuf: Buffer = Buffer.from([
      0xff, 0xff, 0xff, 0xff, 0x80, 0xfe,
    ]);
    const tracePath: string = SIGNAL_FIXTURES[0]!.path;

    // 1. Missing token -> UNAUTHENTICATED, never decodes or enqueues.
    const missingToken: RawGrpcReply = await sendRawGrpc({
      rpcPath: tracePath,
      bytes: malformedProtobuf,
      token: null,
    });
    expect(missingToken.status).toBe(String(grpc.status.UNAUTHENTICATED));
    expect(Queue.addJob).not.toHaveBeenCalled();

    // 2. Disabled key -> PERMISSION_DENIED, never decodes or enqueues.
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
    ).mockResolvedValueOnce(buildPolicy({ isEnabled: false }));
    const disabledKey: RawGrpcReply = await sendRawGrpc({
      rpcPath: tracePath,
      bytes: malformedProtobuf,
      token: "disabled-token",
    });
    expect(disabledKey.status).toBe(String(grpc.status.PERMISSION_DENIED));
    expect(Queue.addJob).not.toHaveBeenCalled();

    // 3. Per-key rate limit exceeded -> RESOURCE_EXHAUSTED with RetryInfo, never decodes.
    const rateLimitedPolicy: TelemetryIngestionKeyPolicy = buildPolicy({
      requestsPerMinuteLimit: 100,
    });
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
    ).mockResolvedValueOnce(rateLimitedPolicy);
    (
      TelemetryIngestionKeyRateLimiter.consume as unknown as MockFn
    ).mockResolvedValueOnce({
      outcome: TelemetryIngestionKeyLimitOutcome.RateLimited,
      retryAfterSeconds: 27,
      isFirstRejectionInWindow: true,
    });
    const rateLimited: RawGrpcReply = await sendRawGrpc({
      rpcPath: tracePath,
      bytes: malformedProtobuf,
      token: "limited-token",
    });
    expect(rateLimited.status).toBe(String(grpc.status.RESOURCE_EXHAUSTED));
    expect(rateLimited.message).toBe(RATE_LIMITED_INGESTION_KEY_MESSAGE);
    expect(rateLimited.statusDetailsBin?.toString("utf8")).toContain(
      RETRY_INFO_TYPE_URL,
    );
    expect(Queue.addJob).not.toHaveBeenCalled();

    // 4. Shedding active -> RESOURCE_EXHAUSTED, never decodes.
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
    ).mockResolvedValueOnce(buildPolicy());
    (
      TelemetryIngestShedding.getRefusal as unknown as MockFn
    ).mockReturnValueOnce({
      kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
      scope: TelemetryIngestionBudgetScope.Project,
      message: "Queue backlogged",
      retryAfterSeconds: 30,
    });
    const shed: RawGrpcReply = await sendRawGrpc({
      rpcPath: tracePath,
      bytes: malformedProtobuf,
      token: "shed-token",
    });
    expect(shed.status).toBe(String(grpc.status.RESOURCE_EXHAUSTED));
    expect(Queue.addJob).not.toHaveBeenCalled();
  });

  test.each(SIGNAL_FIXTURES)(
    "stores raw protobuf $name bytes directly in TelemetryBodyStore and decodes via OtlpWireDecoder",
    async (fixture: SignalFixture) => {
      const policy: TelemetryIngestionKeyPolicy = buildPolicy();
      (
        TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
      ).mockResolvedValue(policy);

      const rawBytes: Buffer = serializeFixture(fixture);
      const stringifySpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        JSON,
        "stringify",
      );

      const reply: RawGrpcReply = await sendRawGrpc({
        rpcPath: fixture.path,
        bytes: rawBytes,
        gzip: true,
        token: "valid-server-token",
      });

      expect(reply.status).toBe(String(grpc.status.OK));
      expect(Queue.addJob).toHaveBeenCalledTimes(1);
      /*
       * Zero payload JSON.stringify / binaryToBase64Replacer calls on the
       * ingest path (neither GrpcServer nor TelemetryQueueService serializes
       * raw protobuf Buffers to JSON).
       */
      for (const call of stringifySpy.mock.calls) {
        expect(call[1]).not.toBe(binaryToBase64Replacer);
        expect(call[0]).not.toBe(rawBytes);
        expect(Buffer.isBuffer(call[0])).toBe(false);
      }

      const jobData: TelemetryIngestJobData = (
        Queue.addJob as unknown as MockFn
      ).mock.calls[0]![3] as TelemetryIngestJobData;

      expect(jobData.bodyFormat).toBe(OtelPayloadFormat.Protobuf);
      expect(jobData.bodyEncoding).toBe("none");
      expect(jobData.ingestBytes).toBe(rawBytes.byteLength);
      expect(jobData.bodyKey).toBeDefined();

      // Stored bytes are the exact wire protobuf payload (no JSON bloat).
      const stored: Buffer | undefined = storedBodies.get(jobData.bodyKey!);
      expect(stored).toBeDefined();
      expect(stored!.equals(rawBytes)).toBe(true);

      // Worker decodes via OtelPayloadDecoder -> OtlpWireDecoder identically to HTTP OTLP.
      const decoded: JSONObject = await OtelPayloadDecoder.decodeFromQueue({
        productType: fixture.productType,
        format: jobData.bodyFormat!,
        encoding: jobData.bodyEncoding!,
        bodyKey: jobData.bodyKey!,
      });

      fixture.verifyDecoded(decoded);
    },
  );

  test("enforces explicit per-key requestsPerMinuteLimit on gRPC, skips null limits, and fails open on CounterUnavailable", async () => {
    const warnSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(logger, "warn")
      .mockImplementation(() => {
        return undefined;
      });

    const fixture: SignalFixture = SIGNAL_FIXTURES[1]!;
    const rawBytes: Buffer = serializeFixture(fixture);

    // 1. Key with null requestsPerMinuteLimit never touches rate limiter.
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
    ).mockResolvedValueOnce(buildPolicy({ requestsPerMinuteLimit: null }));
    const unlimitedReply: RawGrpcReply = await sendRawGrpc({
      rpcPath: fixture.path,
      bytes: rawBytes,
      token: "unlimited-key",
    });
    expect(unlimitedReply.status).toBe(String(grpc.status.OK));
    expect(TelemetryIngestionKeyRateLimiter.consume).not.toHaveBeenCalled();

    // 2. Explicit limit: RateLimited on first & second rejection (warn only once).
    const limitedPolicy: TelemetryIngestionKeyPolicy = buildPolicy({
      requestsPerMinuteLimit: 50,
    });
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
    ).mockResolvedValue(limitedPolicy);

    (
      TelemetryIngestionKeyRateLimiter.consume as unknown as MockFn
    ).mockResolvedValueOnce({
      outcome: TelemetryIngestionKeyLimitOutcome.RateLimited,
      retryAfterSeconds: 42,
      isFirstRejectionInWindow: true,
    });
    const firstRejected: RawGrpcReply = await sendRawGrpc({
      rpcPath: fixture.path,
      bytes: rawBytes,
      token: "limited-key",
    });
    expect(firstRejected.status).toBe(String(grpc.status.RESOURCE_EXHAUSTED));
    expect(TelemetryIngestionKeyRateLimiter.consume).toHaveBeenCalledWith({
      ingestionKeyId: limitedPolicy.ingestionKeyId,
      limitPerMinute: 50,
    });
    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledWith({
      projectId: limitedPolicy.projectId,
      ingestionKeyId: limitedPolicy.ingestionKeyId,
      reason: TelemetryIngestRefusalReason.KeyRequestsPerMinute,
      surface: TelemetryIngestSurface.Grpc,
    });
    expect(warnSpy).toHaveBeenCalledTimes(1);
    expect(TelemetryIngestionKeyLastUsed.stamp).toHaveBeenCalledTimes(1); // Only from unlimitedReply

    (
      TelemetryIngestionKeyRateLimiter.consume as unknown as MockFn
    ).mockResolvedValueOnce({
      outcome: TelemetryIngestionKeyLimitOutcome.RateLimited,
      retryAfterSeconds: 41,
      isFirstRejectionInWindow: false,
    });
    const secondRejected: RawGrpcReply = await sendRawGrpc({
      rpcPath: fixture.path,
      bytes: rawBytes,
      token: "limited-key",
    });
    expect(secondRejected.status).toBe(String(grpc.status.RESOURCE_EXHAUSTED));
    // Still only 1 warn line because isFirstRejectionInWindow is false.
    expect(warnSpy).toHaveBeenCalledTimes(1);

    // 3. CounterUnavailable fails open and admits the raw protobuf export.
    (
      TelemetryIngestionKeyRateLimiter.consume as unknown as MockFn
    ).mockResolvedValueOnce({
      outcome: TelemetryIngestionKeyLimitOutcome.CounterUnavailable,
    });
    const failOpenReply: RawGrpcReply = await sendRawGrpc({
      rpcPath: fixture.path,
      bytes: rawBytes,
      token: "limited-key",
    });
    expect(failOpenReply.status).toBe(String(grpc.status.OK));
    expect(Queue.addJob).toHaveBeenCalledTimes(2);
  });
});
