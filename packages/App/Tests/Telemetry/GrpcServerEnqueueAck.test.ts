import * as grpc from "@grpc/grpc-js";
import protobuf from "protobufjs";
import {
  buildQueueUnavailableServiceError,
  GRPC_INGEST_UNAVAILABLE_MESSAGE,
  INVALID_INGESTION_TOKEN_MESSAGE,
  QUEUE_UNAVAILABLE_GRPC_MESSAGE,
  startGrpcServer,
} from "../../FeatureSet/Telemetry/GrpcServer";
import LogsQueueService from "../../FeatureSet/Telemetry/Services/Queue/LogsQueueService";
import MetricsQueueService from "../../FeatureSet/Telemetry/Services/Queue/MetricsQueueService";
import ProfilesQueueService from "../../FeatureSet/Telemetry/Services/Queue/ProfilesQueueService";
import TracesQueueService from "../../FeatureSet/Telemetry/Services/Queue/TracesQueueService";
import {
  QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
  QueueUnavailableException,
} from "Common/Server/Infrastructure/QueueUnavailable";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import logger from "Common/Server/Utils/Logger";
import { RETRY_INFO_TYPE_URL } from "Common/Server/Utils/Telemetry/GoogleRpcStatus";
import TelemetryIngestionKeyGuard from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyGuard";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import ObjectID from "Common/Types/ObjectID";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";

jest.mock("Common/Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      // An accepted export stamps its key as used (issue #7887).
      markUsed: (): Promise<void> => {
        return Promise.resolve();
      },
    },
  };
});
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {},
    QueueName: { Telemetry: "Telemetry" },
  };
});
jest.mock("../../FeatureSet/Telemetry/Services/Queue/LogsQueueService", () => {
  return { __esModule: true, default: { addLogIngestJob: jest.fn() } };
});
jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/MetricsQueueService",
  () => {
    return { __esModule: true, default: { addMetricIngestJob: jest.fn() } };
  },
);
jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/ProfilesQueueService",
  () => {
    return { __esModule: true, default: { addProfileIngestJob: jest.fn() } };
  },
);
jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TracesQueueService",
  () => {
    return { __esModule: true, default: { addTraceIngestJob: jest.fn() } };
  },
);

type ExportHandler = (
  call: { request: Record<string, unknown>; metadata: grpc.Metadata },
  callback: (
    error: grpc.ServiceError | null,
    response?: Record<string, unknown>,
  ) => void,
) => void;

const handlers: Map<string, ExportHandler> = new Map();
const projectId: ObjectID = ObjectID.generate();
interface Signal {
  name: string;
  queue: (req: TelemetryRequest) => Promise<void>;
  product: ProductType;
  service: string;
}

const signals: Array<Signal> = [
  {
    name: "logs",
    queue: LogsQueueService.addLogIngestJob,
    product: ProductType.Logs,
    service: "LogsService",
  },
  {
    name: "metrics",
    queue: MetricsQueueService.addMetricIngestJob,
    product: ProductType.Metrics,
    service: "MetricsService",
  },
  {
    name: "profiles",
    queue: ProfilesQueueService.addProfileIngestJob,
    product: ProductType.Profiles,
    service: "ProfilesService",
  },
  {
    name: "traces",
    queue: TracesQueueService.addTraceIngestJob,
    product: ProductType.Traces,
    service: "TraceService",
  },
];

type BuildPolicyFunction = (
  overrides?: Partial<TelemetryIngestionKeyPolicy>,
) => TelemetryIngestionKeyPolicy;

const buildPolicy: BuildPolicyFunction = (
  overrides: Partial<TelemetryIngestionKeyPolicy> = {},
): TelemetryIngestionKeyPolicy => {
  return {
    ingestionKeyId: ObjectID.generate(),
    projectId,
    keyType: TelemetryIngestionKeyType.Server,
    allowedOrigins: [],
    pinnedServiceName: null,
    isEnabled: true,
    expiresAt: null,
    requestsPerMinuteLimit: null,
    ...overrides,
  };
};

interface RefusedKeyCase {
  reason: string;
  policy: TelemetryIngestionKeyPolicy | null;
  code: grpc.status;
  details: string;
}

const disabledPolicy: TelemetryIngestionKeyPolicy = buildPolicy({
  isEnabled: false,
});

/*
 * One refusal for each of the two statuses. The sentences are taken from
 * where the server gets them - GrpcServer's copy of the HTTP middleware's
 * invalid-token sentence, and the shared guard - and
 * GrpcServerAuthStatusLive.test.ts checks both against the HTTP middleware
 * itself over a real socket.
 */
const refusedKeyCases: Array<RefusedKeyCase> = [
  {
    reason: "unknown token",
    policy: null,
    code: grpc.status.UNAUTHENTICATED,
    details: INVALID_INGESTION_TOKEN_MESSAGE,
  },
  {
    reason: "disabled key",
    policy: disabledPolicy,
    code: grpc.status.PERMISSION_DENIED,
    details: TelemetryIngestionKeyGuard.getRefusal({
      policy: disabledPolicy,
      surface: TelemetryIngestSurface.Grpc,
    })!.message,
  },
];

const STATUS_ROOT: protobuf.Root = protobuf.Root.fromJSON({
  nested: {
    Status: {
      fields: {
        code: { type: "int32", id: 1 },
        message: { type: "string", id: 2 },
        details: { rule: "repeated", type: "Any", id: 3 },
      },
    },
    Any: {
      fields: {
        type_url: { type: "string", id: 1 },
        value: { type: "bytes", id: 2 },
      },
    },
    RetryInfo: { fields: { retry_delay: { type: "Duration", id: 1 } } },
    Duration: {
      fields: {
        seconds: { type: "int64", id: 1 },
        nanos: { type: "int32", id: 2 },
      },
    },
  },
});

function decodeRetryInfoDelaySeconds(error: grpc.ServiceError): {
  statusCode: number;
  statusMessage: string;
  retryDelaySeconds: number;
} {
  const detailsBin: Array<grpc.MetadataValue> = error.metadata.get(
    "grpc-status-details-bin",
  );
  expect(detailsBin).toHaveLength(1);

  const StatusType: protobuf.Type = STATUS_ROOT.lookupType("Status");
  const status: Record<string, unknown> = StatusType.toObject(
    StatusType.decode(detailsBin[0] as Buffer),
    { longs: Number },
  );

  const details: Array<{ type_url: string; value: Uint8Array }> = status[
    "details"
  ] as Array<{ type_url: string; value: Uint8Array }>;
  expect(details).toHaveLength(1);
  expect(details[0]!.type_url).toBe(RETRY_INFO_TYPE_URL);

  const RetryInfoType: protobuf.Type = STATUS_ROOT.lookupType("RetryInfo");
  const retryInfo: { retry_delay: { seconds: number } } =
    RetryInfoType.toObject(RetryInfoType.decode(details[0]!.value), {
      longs: Number,
    }) as { retry_delay: { seconds: number } };

  return {
    statusCode: status["code"] as number,
    statusMessage: status["message"] as string,
    retryDelaySeconds: retryInfo.retry_delay.seconds,
  };
}

function call(): { request: Record<string, unknown>; metadata: grpc.Metadata } {
  const metadata: grpc.Metadata = new grpc.Metadata();
  metadata.set("x-oneuptime-token", "synthetic-token");
  metadata.set("x-oneuptime-service-name", "synthetic-service");
  return { request: { syntheticPayload: "must-not-be-logged" }, metadata };
}

/*
 * Everything logger.error was handed, flattened to text.
 *
 * NOT JSON.stringify(mock.calls): an Error's `message` and `stack` are
 * non-enumerable, so JSON.stringify(new Error("secret")) is "{}" and any
 * assertion built on it passes no matter what was logged. These tests make
 * claims in both directions - the payload must NEVER appear, the backend
 * error MUST - so the serialization has to be able to see inside an Error.
 */
function loggedText(): string {
  return (logger.error as jest.Mock).mock.calls
    .flat()
    .map((arg: unknown) => {
      if (arg instanceof Error) {
        return `${arg.name}: ${arg.message}\n${arg.stack ?? ""}`;
      }

      return typeof arg === "string" ? arg : JSON.stringify(arg);
    })
    .join("\n");
}

beforeAll(() => {
  /*
   * Capture the real registered Export closures, without binding any port.
   * Proto loading, signal-to-queue wiring and handleExport all remain real.
   */
  jest
    .spyOn(grpc.Server.prototype, "addService")
    .mockImplementation(
      (
        definition: grpc.ServiceDefinition,
        implementation: grpc.UntypedServiceImplementation,
      ) => {
        const exportMethod: grpc.MethodDefinition<unknown, unknown> =
          definition["Export"]!;
        const service: string = exportMethod.path
          .split("/")[1]!
          .split(".")
          .pop()!;
        handlers.set(service, implementation["Export"] as ExportHandler);
      },
    );
  jest.spyOn(grpc.Server.prototype, "bindAsync").mockImplementation(() => {
    return undefined;
  });
  startGrpcServer();
  expect(handlers.size).toBe(4);
});

beforeEach(() => {
  jest.clearAllMocks();
  (
    TelemetryIngestionKeyService.getPolicyFromSecretKey as jest.Mock
  ).mockResolvedValue(buildPolicy());
  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  for (const signal of signals) {
    (signal.queue as jest.Mock).mockReset();
  }
});

afterAll(() => {
  jest.restoreAllMocks();
});

describe.each(signals)(
  "gRPC $name enqueue acknowledgement",
  ({ queue, product, service }: Signal) => {
    test("acknowledges exactly once only after admission, with unchanged empty response", async () => {
      let admit!: () => void;
      let started!: () => void;
      const enteredQueue: Promise<void> = new Promise((resolve: () => void) => {
        started = resolve;
      });
      (queue as jest.Mock).mockImplementation(() => {
        started();
        return new Promise<void>((resolve: () => void) => {
          admit = resolve;
        });
      });
      const request: ReturnType<typeof call> = call();
      const callback: jest.Mock = jest.fn();
      const completed: Promise<void> = new Promise((resolve: () => void) => {
        handlers.get(service)!(
          request,
          (
            error: grpc.ServiceError | null,
            result?: Record<string, unknown>,
          ) => {
            callback(error, result);
            resolve();
          },
        );
      });
      await enteredQueue;
      const earlyCallbacks: number = callback.mock.calls.length;
      admit();
      await completed;

      expect(earlyCallbacks).toBe(0);
      expect(callback).toHaveBeenCalledTimes(1);
      expect(callback).toHaveBeenCalledWith(null, {});
      expect(queue).toHaveBeenCalledTimes(1);
      const queued: TelemetryRequest = (queue as jest.Mock).mock.calls[0]![0];
      expect(queued.body).toBe(request.request);
      expect(queued.projectId).toBe(projectId);
      expect(queued.productType).toBe(product);
      expect(queued.headers).toEqual({
        "x-oneuptime-service-name": "synthetic-service",
      });
    });

    test.each(["reject", "throw"])(
      "returns sanitized UNAVAILABLE with RetryInfo exactly once on queue %s",
      async (mode: string) => {
        (queue as jest.Mock).mockImplementation(() => {
          const failure: Error = new Error("private-payload-and-backend-error");
          if (mode === "throw") {
            throw failure;
          }
          return Promise.reject(failure);
        });
        const callback: jest.Mock = jest.fn();
        await new Promise<void>((resolve: () => void) => {
          handlers.get(service)!(
            call(),
            (
              error: grpc.ServiceError | null,
              result?: Record<string, unknown>,
            ) => {
              callback(error, result);
              resolve();
            },
          );
        });
        expect(callback).toHaveBeenCalledTimes(1);
        expect(callback).toHaveBeenCalledWith(
          expect.objectContaining({
            code: grpc.status.UNAVAILABLE,
            details: QUEUE_UNAVAILABLE_GRPC_MESSAGE,
          }),
          undefined,
        );
        expect(queue).toHaveBeenCalledTimes(1);
        const error: grpc.ServiceError = callback.mock.calls[0]![0];
        expect(error.message).toBe(QUEUE_UNAVAILABLE_GRPC_MESSAGE);
        expect(error.metadata).toBeInstanceOf(grpc.Metadata);
        // Only sanitized google.rpc.RetryInfo leaves the process (#13079).
        expect(Object.keys(error.metadata.getMap())).toEqual([
          "grpc-status-details-bin",
        ]);
        expect(decodeRetryInfoDelaySeconds(error)).toEqual({
          statusCode: grpc.status.UNAVAILABLE,
          statusMessage: QUEUE_UNAVAILABLE_GRPC_MESSAGE,
          retryDelaySeconds: QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
        });
        /*
         * The exporter is told nothing of the backend error, so the server log
         * is the only diagnostic an operator has: the backend error MUST be
         * there. The request payload must not - it is customer telemetry, and
         * this log line routinely lands in a third-party sink.
         */
        expect(loggedText()).toContain("private-payload-and-backend-error");
        expect(loggedText()).not.toContain("must-not-be-logged");
      },
    );

    test("attaches RetryInfo with QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS on QueueUnavailableException", async () => {
      (queue as jest.Mock).mockRejectedValue(new QueueUnavailableException());
      const callback: jest.Mock = jest.fn();
      await new Promise<void>((resolve: () => void) => {
        handlers.get(service)!(
          call(),
          (
            error: grpc.ServiceError | null,
            result?: Record<string, unknown>,
          ) => {
            callback(error, result);
            resolve();
          },
        );
      });

      expect(callback).toHaveBeenCalledTimes(1);
      const error: grpc.ServiceError = callback.mock.calls[0]![0];
      expect(error.code).toBe(grpc.status.UNAVAILABLE);
      expect(error.details).toBe(QUEUE_UNAVAILABLE_GRPC_MESSAGE);
      expect(decodeRetryInfoDelaySeconds(error)).toEqual({
        statusCode: grpc.status.UNAVAILABLE,
        statusMessage: QUEUE_UNAVAILABLE_GRPC_MESSAGE,
        retryDelaySeconds: QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
      });
    });

    test("honors custom retryAfterSeconds from ServiceUnavailableException in RetryInfo", async () => {
      (queue as jest.Mock).mockRejectedValue(
        new ServiceUnavailableException("queue recovering", 13),
      );
      const callback: jest.Mock = jest.fn();
      await new Promise<void>((resolve: () => void) => {
        handlers.get(service)!(
          call(),
          (
            error: grpc.ServiceError | null,
            result?: Record<string, unknown>,
          ) => {
            callback(error, result);
            resolve();
          },
        );
      });

      expect(callback).toHaveBeenCalledTimes(1);
      const error: grpc.ServiceError = callback.mock.calls[0]![0];
      expect(error.code).toBe(grpc.status.UNAVAILABLE);
      expect(decodeRetryInfoDelaySeconds(error)).toEqual({
        statusCode: grpc.status.UNAVAILABLE,
        statusMessage: QUEUE_UNAVAILABLE_GRPC_MESSAGE,
        retryDelaySeconds: 13,
      });
    });

    test("returns sanitized UNAVAILABLE on transient auth-backend failure instead of silently dropping data", async () => {
      /*
       * A transient Postgres/Redis failure during key lookup or budget checks
       * must return retryable UNAVAILABLE so OTLP/gRPC exporters retain and
       * retry the batch with exponential backoff rather than dropping it
       * behind a false OK (#12030). The error stays logged and is never
       * leaked in status details.
       */
      (
        TelemetryIngestionKeyService.getPolicyFromSecretKey as jest.Mock
      ).mockRejectedValue(new Error("private-payload-and-backend-error"));
      const callback: jest.Mock = jest.fn();
      await new Promise<void>((resolve: () => void) => {
        handlers.get(service)!(
          call(),
          (
            error: grpc.ServiceError | null,
            result?: Record<string, unknown>,
          ) => {
            callback(error, result);
            resolve();
          },
        );
      });
      expect(callback).toHaveBeenCalledTimes(1);
      expect(callback).toHaveBeenCalledWith(
        expect.objectContaining({
          code: grpc.status.UNAVAILABLE,
          details: GRPC_INGEST_UNAVAILABLE_MESSAGE,
        }),
        undefined,
      );
      const error: grpc.ServiceError = callback.mock.calls[0]![0];
      expect(error.message).toBe(GRPC_INGEST_UNAVAILABLE_MESSAGE);
      expect(error.metadata).toBeInstanceOf(grpc.Metadata);
      expect(error.metadata.getMap()).toEqual({});
      expect(queue).not.toHaveBeenCalled();
      expect(loggedText()).toContain("private-payload-and-backend-error");
      expect(loggedText()).not.toContain("must-not-be-logged");
    });

    test("preserves intentional disabled-ingestion drop without queueing", async () => {
      jest
        .spyOn(TelemetryIngestionDisabled, "isDisabled")
        .mockReturnValue(true);
      const callback: jest.Mock = jest.fn();
      await new Promise<void>((resolve: () => void) => {
        handlers.get(service)!(
          call(),
          (
            error: grpc.ServiceError | null,
            result?: Record<string, unknown>,
          ) => {
            callback(error, result);
            resolve();
          },
        );
      });
      expect(callback).toHaveBeenCalledTimes(1);
      expect(callback).toHaveBeenCalledWith(null, {});
      expect(queue).not.toHaveBeenCalled();
    });

    test.each(refusedKeyCases)(
      "answers a refused key ($reason) with its non-retryable status and sentence, not success",
      async (refused: RefusedKeyCase) => {
        /*
         * A success here made a mistyped or switched-off key
         * indistinguishable from a healthy pipeline (GH#3978).
         * UNAUTHENTICATED and PERMISSION_DENIED are both non-retryable in the
         * OTLP gRPC status mapping, so the exporter still does not retry.
         */
        (
          TelemetryIngestionKeyService.getPolicyFromSecretKey as jest.Mock
        ).mockResolvedValue(refused.policy);
        const callback: jest.Mock = jest.fn();
        await new Promise<void>((resolve: () => void) => {
          handlers.get(service)!(
            call(),
            (
              error: grpc.ServiceError | null,
              result?: Record<string, unknown>,
            ) => {
              callback(error, result);
              resolve();
            },
          );
        });
        expect(callback).toHaveBeenCalledTimes(1);
        expect(callback.mock.calls[0]![1]).toBeUndefined();
        const error: grpc.ServiceError = callback.mock.calls[0]![0];
        expect(error.code).toBe(refused.code);
        expect(error.details).toBe(refused.details);
        expect(error.message).toBe(refused.details);
        expect(error.metadata).toBeInstanceOf(grpc.Metadata);
        expect(error.metadata.getMap()).toEqual({});
        expect(queue).not.toHaveBeenCalled();
      },
    );
  },
);

describe("buildQueueUnavailableServiceError", () => {
  test("encodes UNAVAILABLE with QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS by default", () => {
    const error: grpc.ServiceError = buildQueueUnavailableServiceError();

    expect(error.code).toBe(grpc.status.UNAVAILABLE);
    expect(error.details).toBe(QUEUE_UNAVAILABLE_GRPC_MESSAGE);
    expect(decodeRetryInfoDelaySeconds(error)).toEqual({
      statusCode: grpc.status.UNAVAILABLE,
      statusMessage: QUEUE_UNAVAILABLE_GRPC_MESSAGE,
      retryDelaySeconds: QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
    });
  });

  test("rounds fractional positive delays up and omits RetryInfo for non-positive delays", () => {
    const ceiled: grpc.ServiceError = buildQueueUnavailableServiceError(4.2);
    expect(decodeRetryInfoDelaySeconds(ceiled).retryDelaySeconds).toBe(5);

    for (const invalid of [0, -1, Number.NaN]) {
      const error: grpc.ServiceError =
        buildQueueUnavailableServiceError(invalid);
      expect(error.code).toBe(grpc.status.UNAVAILABLE);
      expect(error.metadata.getMap()).toEqual({});
    }
  });
});
