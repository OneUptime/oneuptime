import { mockRouter } from "Common/Tests/Server/API/Helpers";
import Response from "Common/Server/Utils/Response";
import BadDataException from "Common/Types/Exception/BadDataException";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Probe from "Common/Models/DatabaseModels/Probe";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

jest.mock("Common/Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendErrorResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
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
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceService", () => {
  return {
    __esModule: true,
    default: {
      claimDevicesForPolling: jest.fn(),
      findBy: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceOidTemplateService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
    },
  };
});

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addNetworkDeviceWalkJob: jest.fn(),
        addNetworkDeviceWalkJobBatch: jest.fn(),
      },
    };
  },
);

import {
  MAX_NETWORK_DEVICE_RESPONSE_BATCH_SIZE,
  NETWORK_DEVICE_INGEST_RETRY_AFTER_SECONDS,
} from "../../FeatureSet/Telemetry/API/ProbeIngest/NetworkDevicePoll";
import TelemetryQueueService from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";

const queueService: {
  addNetworkDeviceWalkJob: jest.Mock;
  addNetworkDeviceWalkJobBatch: jest.Mock;
} = TelemetryQueueService as unknown as {
  addNetworkDeviceWalkJob: jest.Mock;
  addNetworkDeviceWalkJobBatch: jest.Mock;
};

const responseUtil: {
  sendErrorResponse: jest.Mock;
  sendJsonObjectResponse: jest.Mock;
} = Response as unknown as {
  sendErrorResponse: jest.Mock;
  sendJsonObjectResponse: jest.Mock;
};

interface MockExpressResponse {
  headers: Record<string, string>;
  setHeader: Mock<(name: string, value: string) => void>;
}

function makeResponse(): MockExpressResponse {
  const headers: Record<string, string> = {};
  return {
    headers,
    setHeader: jest.fn((name: string, value: string): void => {
      headers[name.toLowerCase()] = value;
    }),
  };
}

function makeRequest(data: {
  probeId?: ObjectID | undefined;
  body?: JSONObject | undefined;
}): ExpressRequest {
  const req: JSONObject = {
    body: data.body || {},
  };

  if (data.probeId) {
    req["probe"] = new Probe(data.probeId);
  }

  return req as unknown as ExpressRequest;
}

async function callBatchIngest(
  req: ExpressRequest,
  res: MockExpressResponse = makeResponse(),
): Promise<{ next: NextFunction; res: MockExpressResponse }> {
  const next: NextFunction = jest.fn() as unknown as NextFunction;
  await mockRouter
    .match("post", "/probe/network-device/response/ingest-batch")
    .handlerFunction(req, res as unknown as ExpressResponse, next);
  return { next, res };
}

async function callSingleIngest(
  req: ExpressRequest,
  res: MockExpressResponse = makeResponse(),
): Promise<{ next: NextFunction; res: MockExpressResponse }> {
  const next: NextFunction = jest.fn() as unknown as NextFunction;
  await mockRouter
    .match("post", "/probe/network-device/response/ingest")
    .handlerFunction(req, res as unknown as ExpressResponse, next);
  return { next, res };
}

describe("POST /probe/network-device/response/ingest-batch (#11922)", () => {
  const probeId: ObjectID = ObjectID.generate();
  const snmpResponse: JSONObject = {
    oidResponses: [{ oid: "1.3.6.1.2.1.1.5.0", value: "core-sw-01" }],
    isOnline: true,
    responseTimeInMs: 14,
  };
  const pingResponse: JSONObject = {
    isOnline: true,
    avgRttMs: 1.8,
    packetLossPercent: 0,
    failureCause: "",
  };

  beforeEach(() => {
    jest.clearAllMocks();
    queueService.addNetworkDeviceWalkJobBatch.mockResolvedValue(
      undefined as never,
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("rejects an unauthenticated request without touching the queue", async () => {
    await callBatchIngest(
      makeRequest({
        body: {
          responses: [
            { networkDeviceId: ObjectID.generate().toString(), isOnline: true },
          ],
        },
      }),
    );

    expect(queueService.addNetworkDeviceWalkJobBatch).not.toHaveBeenCalled();
    expect(responseUtil.sendErrorResponse).toHaveBeenCalledWith(
      expect.anything(),
      expect.anything(),
      expect.any(BadDataException),
    );
  });

  test.each([
    ["missing responses", {}],
    ["object instead of array", { responses: { networkDeviceId: "d1" } }],
    ["string instead of array", { responses: "not-an-array" }],
    ["null responses", { responses: null }],
  ])(
    "rejects %s with 400 BadDataException",
    async (_label: string, body: JSONObject) => {
      await callBatchIngest(makeRequest({ probeId, body }));

      expect(queueService.addNetworkDeviceWalkJobBatch).not.toHaveBeenCalled();
      expect(responseUtil.sendErrorResponse).toHaveBeenCalledWith(
        expect.anything(),
        expect.anything(),
        expect.any(BadDataException),
      );
    },
  );

  test("accepts an empty responses array with accepted: 0 without enqueuing", async () => {
    const { next } = await callBatchIngest(
      makeRequest({ probeId, body: { responses: [] } }),
    );

    expect(next).not.toHaveBeenCalled();
    expect(queueService.addNetworkDeviceWalkJobBatch).not.toHaveBeenCalled();
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
      expect.anything(),
      expect.anything(),
      { result: "ok", accepted: 0 },
    );
  });

  test("rejects a batch larger than MAX_NETWORK_DEVICE_RESPONSE_BATCH_SIZE", async () => {
    const oversized: Array<JSONObject> = Array.from(
      { length: MAX_NETWORK_DEVICE_RESPONSE_BATCH_SIZE + 1 },
      () => {
        return {
          networkDeviceId: ObjectID.generate().toString(),
          isOnline: true,
        };
      },
    );

    await callBatchIngest(
      makeRequest({ probeId, body: { responses: oversized } }),
    );

    expect(queueService.addNetworkDeviceWalkJobBatch).not.toHaveBeenCalled();
    expect(responseUtil.sendErrorResponse).toHaveBeenCalledWith(
      expect.anything(),
      expect.anything(),
      expect.any(BadDataException),
    );
  });

  test("accepts a batch exactly at MAX_NETWORK_DEVICE_RESPONSE_BATCH_SIZE", async () => {
    const fullBatch: Array<JSONObject> = Array.from(
      { length: MAX_NETWORK_DEVICE_RESPONSE_BATCH_SIZE },
      () => {
        return {
          networkDeviceId: ObjectID.generate().toString(),
          isOnline: true,
          pollMode: "ping",
          pingResponse,
        };
      },
    );

    await callBatchIngest(
      makeRequest({ probeId, body: { responses: fullBatch } }),
    );

    expect(queueService.addNetworkDeviceWalkJobBatch).toHaveBeenCalledTimes(1);
    const args: JSONObject = queueService.addNetworkDeviceWalkJobBatch.mock
      .calls[0]![0] as JSONObject;
    expect(args["walkRequestBodies"]).toHaveLength(
      MAX_NETWORK_DEVICE_RESPONSE_BATCH_SIZE,
    );
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
      expect.anything(),
      expect.anything(),
      { result: "ok", accepted: MAX_NETWORK_DEVICE_RESPONSE_BATCH_SIZE },
    );
  });

  test.each([
    ["null entry", [null]],
    ["array entry", [[]]],
    ["primitive entry", ["bad"]],
    ["missing networkDeviceId", [{ isOnline: true }]],
    ["non-string networkDeviceId", [{ networkDeviceId: 123, isOnline: true }]],
    [
      "missing both snmpResponse and boolean isOnline",
      [{ networkDeviceId: ObjectID.generate().toString() }],
    ],
    [
      "non-boolean isOnline with no snmpResponse",
      [{ networkDeviceId: ObjectID.generate().toString(), isOnline: "yes" }],
    ],
    [
      "second item invalid after valid first item",
      [
        { networkDeviceId: ObjectID.generate().toString(), isOnline: true },
        { networkDeviceId: ObjectID.generate().toString() },
      ],
    ],
  ])(
    "rejects the whole batch with 400 when any item is invalid (%s) without partial enqueue",
    async (_label: string, responses: Array<unknown>) => {
      await callBatchIngest(
        makeRequest({
          probeId,
          body: { responses: responses as unknown as JSONObject },
        }),
      );

      expect(queueService.addNetworkDeviceWalkJobBatch).not.toHaveBeenCalled();
      expect(responseUtil.sendErrorResponse).toHaveBeenCalledWith(
        expect.anything(),
        expect.anything(),
        expect.any(BadDataException),
      );
    },
  );

  test("stamps authenticated probeId (ignoring spoofed body probeId), inherits top-level probeCapabilities, and accepts mixed ping + SNMP + legacy items", async () => {
    const spoofedProbeId: ObjectID = ObjectID.generate();
    const deviceA: ObjectID = ObjectID.generate();
    const deviceB: ObjectID = ObjectID.generate();
    const deviceC: ObjectID = ObjectID.generate();

    await callBatchIngest(
      makeRequest({
        probeId,
        body: {
          probeCapabilities: ["networkDevicePing", "snmpTables", "snmpWalk"],
          responses: [
            {
              probeId: spoofedProbeId.toString(),
              networkDeviceId: deviceA.toString(),
              isOnline: true,
              pollMode: "snmp",
              pingResponse,
              snmpResponse,
              monitoredAt: "2026-12-01T10:00:00.000Z",
            },
            {
              networkDeviceId: deviceB.toString(),
              isOnline: false,
              pollMode: "ping",
              pingResponse: { isOnline: false, packetLossPercent: 100 },
              monitoredAt: "2026-12-01T10:00:01.000Z",
            },
            {
              // Legacy walk-only shape with per-item probeCapabilities override.
              networkDeviceId: deviceC.toString(),
              snmpResponse,
              probeCapabilities: ["snmpTables"],
            },
          ],
        },
      }),
    );

    expect(queueService.addNetworkDeviceWalkJobBatch).toHaveBeenCalledTimes(1);
    const args: JSONObject = queueService.addNetworkDeviceWalkJobBatch.mock
      .calls[0]![0] as JSONObject;
    expect((args["probeId"] as ObjectID).toString()).toBe(probeId.toString());
    const bodies: Array<JSONObject> = args[
      "walkRequestBodies"
    ] as Array<JSONObject>;

    expect(bodies).toHaveLength(3);

    expect(bodies[0]).toEqual({
      probeId: probeId.toString(),
      networkDeviceId: deviceA.toString(),
      isOnline: true,
      pollMode: "snmp",
      pingResponse,
      snmpResponse,
      probeCapabilities: ["networkDevicePing", "snmpTables", "snmpWalk"],
      monitoredAt: "2026-12-01T10:00:00.000Z",
    });

    expect(bodies[1]).toEqual({
      probeId: probeId.toString(),
      networkDeviceId: deviceB.toString(),
      isOnline: false,
      pollMode: "ping",
      pingResponse: { isOnline: false, packetLossPercent: 100 },
      snmpResponse: undefined,
      probeCapabilities: ["networkDevicePing", "snmpTables", "snmpWalk"],
      monitoredAt: "2026-12-01T10:00:01.000Z",
    });

    expect(bodies[2]).toEqual({
      probeId: probeId.toString(),
      networkDeviceId: deviceC.toString(),
      isOnline: undefined,
      pollMode: undefined,
      pingResponse: undefined,
      snmpResponse,
      probeCapabilities: ["snmpTables"],
      monitoredAt: undefined,
    });

    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledWith(
      expect.anything(),
      expect.anything(),
      { result: "ok", accepted: 3 },
    );
  });

  test("stamps receivedAt once at route entry before validation/enqueue and ignores body timestamps (#6647)", async () => {
    const RECEIVED_AT: Date = new Date("2026-12-01T12:00:00.000Z");
    let reads: number = 0;
    const clock: SpyInstance<typeof OneUptimeDate.getCurrentDate> = jest
      .spyOn(OneUptimeDate, "getCurrentDate")
      .mockImplementation((): Date => {
        return new Date(RECEIVED_AT.getTime() + 1000 * reads++);
      });

    try {
      await callBatchIngest(
        makeRequest({
          probeId,
          body: {
            receivedAt: "2020-01-01T00:00:00.000Z",
            responses: [
              {
                networkDeviceId: ObjectID.generate().toString(),
                isOnline: true,
                receivedAt: "2020-01-01T00:00:00.000Z",
                dataReceivedAt: "2020-01-01T00:00:00.000Z",
                monitoredAt: "2026-12-01T11:59:59.000Z",
              },
            ],
          },
        }),
      );

      const args: JSONObject = queueService.addNetworkDeviceWalkJobBatch.mock
        .calls[0]![0] as JSONObject;
      expect(args["receivedAt"]).toEqual(RECEIVED_AT);
      const firstBody: JSONObject = (
        args["walkRequestBodies"] as Array<JSONObject>
      )[0]!;
      expect(firstBody["monitoredAt"]).toBe("2026-12-01T11:59:59.000Z");
      expect("receivedAt" in firstBody).toBe(false);
      expect("dataReceivedAt" in firstBody).toBe(false);
    } finally {
      clock.mockRestore();
    }
  });

  test("awaits enqueue before sending HTTP 200 and returns HTTP 503 with Retry-After when enqueue fails", async () => {
    let releaseEnqueue: () => void = (): void => {};
    queueService.addNetworkDeviceWalkJobBatch.mockReturnValueOnce(
      new Promise<void>((resolve: () => void) => {
        releaseEnqueue = resolve;
      }) as never,
    );

    const inFlight: Promise<{ next: NextFunction; res: MockExpressResponse }> =
      callBatchIngest(
        makeRequest({
          probeId,
          body: {
            responses: [
              {
                networkDeviceId: ObjectID.generate().toString(),
                isOnline: true,
              },
            ],
          },
        }),
      );

    await Promise.resolve();
    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();

    releaseEnqueue();
    await inFlight;
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);

    jest.clearAllMocks();
    queueService.addNetworkDeviceWalkJobBatch.mockRejectedValueOnce(
      new Error("Valkey connection reset") as never,
    );

    const res: MockExpressResponse = makeResponse();
    const { next } = await callBatchIngest(
      makeRequest({
        probeId,
        body: {
          responses: [
            {
              networkDeviceId: ObjectID.generate().toString(),
              isOnline: true,
            },
          ],
        },
      }),
      res,
    );

    expect(next).not.toHaveBeenCalled();
    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
    expect(res.headers["retry-after"]).toBe(
      String(NETWORK_DEVICE_INGEST_RETRY_AFTER_SECONDS),
    );
    expect(responseUtil.sendErrorResponse).toHaveBeenCalledWith(
      expect.anything(),
      res,
      expect.any(ServiceUnavailableException),
    );
  });

  test("single-item POST /probe/network-device/response/ingest returns HTTP 503 with Retry-After when Redis/BullMQ enqueue fails (#12027)", async () => {
    queueService.addNetworkDeviceWalkJob.mockRejectedValueOnce(
      new Error("Redis connection closed") as never,
    );

    const res: MockExpressResponse = makeResponse();
    const { next } = await callSingleIngest(
      makeRequest({
        probeId,
        body: {
          networkDeviceId: ObjectID.generate().toString(),
          isOnline: true,
          pollMode: "ping",
          pingResponse,
        },
      }),
      res,
    );

    expect(next).not.toHaveBeenCalled();
    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
    expect(res.headers["retry-after"]).toBe(
      String(NETWORK_DEVICE_INGEST_RETRY_AFTER_SECONDS),
    );
    expect(responseUtil.sendErrorResponse).toHaveBeenCalledWith(
      expect.anything(),
      res,
      expect.any(ServiceUnavailableException),
    );
  });
});
