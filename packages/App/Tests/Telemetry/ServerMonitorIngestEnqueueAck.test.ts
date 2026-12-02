import ServerMonitorAPI, {
  SERVER_MONITOR_AGENT_VERSION_HEADER,
  SERVER_MONITOR_INGEST_QUEUE_UNAVAILABLE_MESSAGE,
  SERVER_MONITOR_INGEST_RETRY_AFTER_SECONDS,
} from "../../FeatureSet/Telemetry/API/ServerMonitorIngest/ServerMonitor";
import TelemetryQueueService from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import Response from "Common/Server/Utils/Response";
import logger from "Common/Server/Utils/Logger";
import { ExpressRouter, RequestHandler } from "Common/Server/Utils/Express";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import { JSONObject } from "Common/Types/JSON";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addServerMonitorIngestJob: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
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
  };
});

const SECRET_KEY: string = "b1946ac9-2492-4b0f-9b2f-ee9b6cbe36ba";
const INGEST_PATH: string = "/server-monitor/response/ingest/:secretkey";

const addServerMonitorIngestJob: jest.Mock =
  TelemetryQueueService.addServerMonitorIngestJob as unknown as jest.Mock;
const sendEmptySuccessResponse: jest.Mock =
  Response.sendEmptySuccessResponse as unknown as jest.Mock;
const sendErrorResponse: jest.Mock =
  Response.sendErrorResponse as unknown as jest.Mock;

interface RouteLayer {
  route?:
    | {
        path: string;
        methods: Record<string, boolean>;
        stack: Array<{ handle: RequestHandler }>;
      }
    | undefined;
}

function handlerFor(
  router: ExpressRouter,
  method: string,
  path: string,
): RequestHandler {
  const layers: Array<RouteLayer> = (
    router as unknown as { stack: Array<RouteLayer> }
  ).stack;

  const layer: RouteLayer | undefined = layers.find((candidate: RouteLayer) => {
    return (
      candidate.route?.path === path &&
      Boolean(candidate.route.methods[method.toLowerCase()])
    );
  });

  if (!layer?.route) {
    throw new Error(`${method} ${path} is not registered`);
  }

  return layer.route.stack[layer.route.stack.length - 1]!.handle;
}

function makeBody(extra: JSONObject = {}): JSONObject {
  return {
    serverMonitorResponse: {
      hostname: "web-01.internal",
      onlyCheckRequestReceivedAt: false,
      basicInfrastructureMetrics: {
        cpuMetrics: { percentUsed: 12.5, cores: 8 },
      },
      ...extra,
    },
  };
}

interface MockRes {
  setHeader: jest.Mock;
}

function makeRes(): MockRes {
  return {
    setHeader: jest.fn(),
  };
}

async function invokeIngest(data: {
  body: unknown;
  headers?: Record<string, string | Array<string>> | undefined;
  secretKey?: string | undefined;
}): Promise<{ res: MockRes; next: jest.Mock }> {
  const res: MockRes = makeRes();
  const next: jest.Mock = jest.fn();

  await (
    handlerFor(ServerMonitorAPI, "POST", INGEST_PATH) as unknown as (
      ...args: Array<unknown>
    ) => Promise<void>
  )(
    {
      params:
        data.secretKey === undefined
          ? { secretkey: SECRET_KEY }
          : { secretkey: data.secretKey },
      headers: data.headers || {},
      body: data.body,
    },
    res,
    next,
  );

  return { res, next };
}

beforeEach(() => {
  jest.clearAllMocks();
  addServerMonitorIngestJob.mockResolvedValue(undefined as never);
});

describe("ServerMonitor ingest enqueue acknowledgement and agentVersion (#12030)", () => {
  test("awaits BullMQ enqueue BEFORE sending HTTP 200 OK", async () => {
    let resolveEnqueue!: () => void;
    let enqueueStarted!: () => void;

    const started: Promise<void> = new Promise((resolve: () => void) => {
      enqueueStarted = resolve;
    });

    addServerMonitorIngestJob.mockImplementation(() => {
      enqueueStarted();
      return new Promise<void>((resolve: () => void) => {
        resolveEnqueue = resolve;
      });
    });

    const requestPromise: Promise<{ res: MockRes; next: jest.Mock }> =
      invokeIngest({
        body: makeBody(),
      });

    await started;

    // Must NOT have answered 200 while the queue admission is still pending.
    expect(sendEmptySuccessResponse).not.toHaveBeenCalled();

    resolveEnqueue();
    const { next }: { res: MockRes; next: jest.Mock } = await requestPromise;

    expect(next).not.toHaveBeenCalled();
    expect(addServerMonitorIngestJob).toHaveBeenCalledTimes(1);
    expect(sendEmptySuccessResponse).toHaveBeenCalledTimes(1);
    expect(sendErrorResponse).not.toHaveBeenCalled();
  });

  test("returns 503 with Retry-After: 5 when BullMQ/Valkey enqueue fails", async () => {
    addServerMonitorIngestJob.mockRejectedValue(
      new Error("ECONNREFUSED valkey:6379"),
    );

    const { res, next }: { res: MockRes; next: jest.Mock } = await invokeIngest(
      {
        body: makeBody(),
      },
    );

    expect(next).not.toHaveBeenCalled();
    expect(sendEmptySuccessResponse).not.toHaveBeenCalled();
    expect(res.setHeader).toHaveBeenCalledWith(
      "Retry-After",
      String(SERVER_MONITOR_INGEST_RETRY_AFTER_SECONDS),
    );
    expect(SERVER_MONITOR_INGEST_RETRY_AFTER_SECONDS).toBe(5);
    expect(sendErrorResponse).toHaveBeenCalledTimes(1);

    const errorArg: unknown = sendErrorResponse.mock.calls[0]![2];
    expect(errorArg).toBeInstanceOf(ServiceUnavailableException);
    expect((errorArg as ServiceUnavailableException).message).toBe(
      SERVER_MONITOR_INGEST_QUEUE_UNAVAILABLE_MESSAGE,
    );
    // Secret key must never leak into server error logs.
    const logged: string = JSON.stringify(
      (logger.error as jest.Mock).mock.calls,
    );
    expect(logged).not.toContain(SECRET_KEY);
  });

  test("captures agentVersion from X-OneUptime-Agent-Version header when body omits it", async () => {
    const body: JSONObject = makeBody();

    await invokeIngest({
      body,
      headers: {
        [SERVER_MONITOR_AGENT_VERSION_HEADER]: "  18.2.0  ",
      },
    });

    expect(addServerMonitorIngestJob).toHaveBeenCalledTimes(1);
    const queued: JSONObject = addServerMonitorIngestJob.mock
      .calls[0]![0] as JSONObject;
    const queuedNested: JSONObject = (
      queued["serverMonitorResponse"] as JSONObject
    )["serverMonitorResponse"] as JSONObject;

    expect(queuedNested["agentVersion"]).toBe("18.2.0");
    // Original body object is not mutated in place.
    expect((body["serverMonitorResponse"] as JSONObject)["agentVersion"]).toBe(
      undefined,
    );
  });

  test("preserves body agentVersion when already present and leaves older agents untouched", async () => {
    await invokeIngest({
      body: makeBody({ agentVersion: "18.3.0" }),
      headers: {
        [SERVER_MONITOR_AGENT_VERSION_HEADER]: "18.1.0",
      },
    });

    const firstQueued: JSONObject = (
      (addServerMonitorIngestJob.mock.calls[0]![0] as JSONObject)[
        "serverMonitorResponse"
      ] as JSONObject
    )["serverMonitorResponse"] as JSONObject;
    expect(firstQueued["agentVersion"]).toBe("18.3.0");

    jest.clearAllMocks();
    addServerMonitorIngestJob.mockResolvedValue(undefined as never);

    // Older agent: neither header nor body agentVersion.
    const legacyBody: JSONObject = makeBody();
    await invokeIngest({ body: legacyBody });

    const secondQueued: JSONObject = (
      (addServerMonitorIngestJob.mock.calls[0]![0] as JSONObject)[
        "serverMonitorResponse"
      ] as JSONObject
    )["serverMonitorResponse"] as JSONObject;
    expect("agentVersion" in secondQueued).toBe(false);
  });
});
