import * as grpc from "@grpc/grpc-js";
import {
  GRPC_INGEST_UNAVAILABLE_MESSAGE,
  handleExport,
  shutdownGrpcServer,
  startGrpcServer,
} from "../../FeatureSet/Telemetry/GrpcServer";
import { GRPC_MAX_CONCURRENT_STREAMS } from "../../FeatureSet/Telemetry/Config";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestShedding, {
  TelemetryIngestShedError,
} from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import {
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {},
    QueueName: { Telemetry: "Telemetry" },
  };
});

jest.mock("Common/Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      markUsed: jest.fn().mockResolvedValue(undefined),
    },
  };
});

function validPolicy(): TelemetryIngestionKeyPolicy {
  return {
    ingestionKeyId: ObjectID.generate(),
    projectId: ObjectID.generate(),
    keyType: TelemetryIngestionKeyType.Server,
    allowedOrigins: [],
    pinnedServiceName: null,
    isEnabled: true,
    expiresAt: null,
    requestsPerMinuteLimit: null,
  };
}

function makeCall(): {
  request: Record<string, unknown>;
  metadata: grpc.Metadata;
} {
  const metadata: grpc.Metadata = new grpc.Metadata();
  metadata.set("x-oneuptime-token", "test-token");
  return { request: { resourceSpans: [] }, metadata };
}

beforeEach(() => {
  jest.clearAllMocks();
  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
  jest.spyOn(TelemetryIngestShedding, "getRefusal").mockReturnValue(null);
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("GrpcServer lifecycle, stream cap, and transient error handling (#12030)", () => {
  test("passes grpc.max_concurrent_streams and registers tryShutdown with GracefulShutdown at HttpServer priority", () => {
    const serverOptionsCaptured: Array<grpc.ServerOptions | undefined> = [];
    const originalBindAsync: typeof grpc.Server.prototype.bindAsync =
      grpc.Server.prototype.bindAsync;
    const originalAddService: typeof grpc.Server.prototype.addService =
      grpc.Server.prototype.addService;

    const addServiceSpy: jest.SpyInstance = jest
      .spyOn(grpc.Server.prototype, "addService")
      .mockImplementation(() => {
        return undefined;
      });
    const bindAsyncSpy: jest.SpyInstance = jest
      .spyOn(grpc.Server.prototype, "bindAsync")
      .mockImplementation(function (this: grpc.Server) {
        serverOptionsCaptured.push(
          (this as unknown as { options?: grpc.ServerOptions }).options,
        );
        return undefined;
      });
    const registerSpy: jest.SpyInstance = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation(() => {
        return undefined;
      });

    try {
      startGrpcServer();

      expect(GRPC_MAX_CONCURRENT_STREAMS).toBe(256);
      expect(serverOptionsCaptured).toHaveLength(1);
      expect(serverOptionsCaptured[0]).toMatchObject({
        "grpc.max_receive_message_length": 50 * 1024 * 1024,
        "grpc.max_concurrent_streams": GRPC_MAX_CONCURRENT_STREAMS,
      });

      expect(registerSpy).toHaveBeenCalledWith(
        "GrpcServer",
        ShutdownPriority.HttpServer,
        expect.any(Function),
      );
    } finally {
      addServiceSpy.mockRestore();
      bindAsyncSpy.mockRestore();
      registerSpy.mockRestore();
      void originalBindAsync;
      void originalAddService;
    }
  });

  test("shutdownGrpcServer resolves cleanly when tryShutdown succeeds", async () => {
    const tryShutdown: jest.Mock = jest.fn(
      (callback: (err?: Error) => void): void => {
        callback();
      },
    );
    const forceShutdown: jest.Mock = jest.fn();

    await shutdownGrpcServer({
      tryShutdown,
      forceShutdown,
    } as unknown as grpc.Server);

    expect(tryShutdown).toHaveBeenCalledTimes(1);
    expect(forceShutdown).not.toHaveBeenCalled();
  });

  test("shutdownGrpcServer falls back to forceShutdown when tryShutdown reports an error", async () => {
    const tryShutdown: jest.Mock = jest.fn(
      (callback: (err?: Error) => void): void => {
        callback(new Error("server not running"));
      },
    );
    const forceShutdown: jest.Mock = jest.fn();

    await shutdownGrpcServer({
      tryShutdown,
      forceShutdown,
    } as unknown as grpc.Server);

    expect(tryShutdown).toHaveBeenCalledTimes(1);
    expect(forceShutdown).toHaveBeenCalledTimes(1);
  });

  test("shutdownGrpcServer falls back to forceShutdown when tryShutdown exceeds grace period", async () => {
    const tryShutdown: jest.Mock = jest.fn();
    const forceShutdown: jest.Mock = jest.fn();

    await shutdownGrpcServer(
      {
        tryShutdown,
        forceShutdown,
      } as unknown as grpc.Server,
      20,
    );

    expect(tryShutdown).toHaveBeenCalledTimes(1);
    expect(forceShutdown).toHaveBeenCalledTimes(1);
  });

  test("returns sanitized UNAVAILABLE when TelemetryIngestionBudget.admit throws a transient Redis error", async () => {
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as jest.Mock
    ).mockResolvedValue(validPolicy());
    jest
      .spyOn(TelemetryIngestionBudget, "admit")
      .mockRejectedValue(new Error("Redis connection closed"));

    const queueFn: jest.Mock = jest.fn();
    const callback: jest.Mock = jest.fn();

    await handleExport(makeCall(), callback, ProductType.Traces, queueFn);

    expect(queueFn).not.toHaveBeenCalled();
    expect(callback).toHaveBeenCalledTimes(1);
    const err: grpc.ServiceError = callback.mock.calls[0]![0];
    expect(err.code).toBe(grpc.status.UNAVAILABLE);
    expect(err.details).toBe(GRPC_INGEST_UNAVAILABLE_MESSAGE);
    expect(err.details).not.toContain("Redis");
  });

  test("returns RESOURCE_EXHAUSTED with RetryInfo when queueFn throws TelemetryIngestShedError", async () => {
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as jest.Mock
    ).mockResolvedValue(validPolicy());
    jest.spyOn(TelemetryIngestionBudget, "admit").mockResolvedValue({
      refusal: null,
      charge: null,
    });

    const shedError: TelemetryIngestShedError = new TelemetryIngestShedError({
      kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
      scope: TelemetryIngestionBudgetScope.Project,
      signal: ProductType.Traces,
      message: "Queue backlogged; retry in 30 seconds.",
      retryAfterSeconds: 30,
      resetsAt: new Date(Date.now() + 30_000),
    });

    const queueFn: jest.Mock = jest.fn().mockRejectedValue(shedError);
    const callback: jest.Mock = jest.fn();

    await handleExport(makeCall(), callback, ProductType.Traces, queueFn);

    expect(callback).toHaveBeenCalledTimes(1);
    const err: grpc.ServiceError = callback.mock.calls[0]![0];
    expect(err.code).toBe(grpc.status.RESOURCE_EXHAUSTED);
    expect(err.details).toBe("Queue backlogged; retry in 30 seconds.");
    expect(err.metadata.get("grpc-status-details-bin")).toHaveLength(1);
  });
});
