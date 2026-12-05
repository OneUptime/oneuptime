import { mockRouter } from "Common/Tests/Server/API/Helpers";
import Response from "Common/Server/Utils/Response";
import BadDataException from "Common/Types/Exception/BadDataException";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Probe from "Common/Models/DatabaseModels/Probe";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE } from "Common/Server/Utils/Probe/ProbeReportIdentity";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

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
      sendEmptySuccessResponse: jest.fn(),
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
    getLogAttributesFromRequest: jest.fn(() => {
      return {};
    }),
  };
});

jest.mock("Common/Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      updateLastAlive: jest.fn(),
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

jest.mock("Common/Server/Middleware/ClusterKeyAuthorization", () => {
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
        addProbeIngestJob: jest.fn(),
        addProbeIngestBatchJob: jest.fn(),
        addSnmpTrapIngestJob: jest.fn(),
        addSnmpTrapIngestJobs: jest.fn(),
        getQueueStats: jest.fn(),
        getQueueSize: jest.fn(),
        getFailedJobs: jest.fn(),
      },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore", () => {
  return {
    __esModule: true,
    default: {
      push: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: {
      monitorResource: jest.fn(),
    },
  };
});

import {
  MAX_PROBE_RESPONSE_BATCH_SIZE,
  MAX_PROBE_SNMP_TRAP_BATCH_SIZE,
  PROBE_INGEST_RETRY_AFTER_SECONDS,
} from "../../FeatureSet/Telemetry/API/ProbeIngest/Probe";
import TelemetryQueueService, {
  ProbeIngestJobData,
} from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { processProbeBatchFromQueue } from "../../FeatureSet/Telemetry/Jobs/ProbeIngest/ProcessProbeIngest";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";

const AUTH_PROBE_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROBE_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

type RouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => Promise<void>;

function getPostHandler(routePath: string): RouteHandler {
  const call: Array<unknown> | undefined = (
    mockRouter.post as unknown as Mock<(...args: Array<unknown>) => void>
  ).mock.calls.find((entry: Array<unknown>) => {
    return entry[0] === routePath;
  });

  if (!call) {
    throw new Error(`POST route not registered: ${routePath}`);
  }

  return call[call.length - 1] as RouteHandler;
}

const POST_HANDLERS: Record<string, RouteHandler> = {
  "/probe/response/ingest": getPostHandler("/probe/response/ingest"),
  "/probe/response/ingest-batch": getPostHandler(
    "/probe/response/ingest-batch",
  ),
  "/probe/snmp-trap": getPostHandler("/probe/snmp-trap"),
  "/probe/snmp-trap/batch": getPostHandler("/probe/snmp-trap/batch"),
  "/probe/response/monitor-test-ingest/:testId": getPostHandler(
    "/probe/response/monitor-test-ingest/:testId",
  ),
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

function makeProbeRequest(
  body: JSONObject,
  params: Record<string, string> = {},
): ExpressRequest {
  const probe: Probe = new Probe(AUTH_PROBE_ID);
  return {
    body,
    params,
    probe,
  } as unknown as ExpressRequest;
}

const addProbeIngestJobMock: Mock<(...args: Array<unknown>) => Promise<void>> =
  TelemetryQueueService.addProbeIngestJob as unknown as Mock<
    (...args: Array<unknown>) => Promise<void>
  >;
const addProbeIngestBatchJobMock: Mock<
  (...args: Array<unknown>) => Promise<void>
> = TelemetryQueueService.addProbeIngestBatchJob as unknown as Mock<
  (...args: Array<unknown>) => Promise<void>
>;
const addSnmpTrapIngestJobMock: Mock<
  (...args: Array<unknown>) => Promise<void>
> = TelemetryQueueService.addSnmpTrapIngestJob as unknown as Mock<
  (...args: Array<unknown>) => Promise<void>
>;
const addSnmpTrapIngestJobsMock: Mock<
  (...args: Array<unknown>) => Promise<void>
> = TelemetryQueueService.addSnmpTrapIngestJobs as unknown as Mock<
  (...args: Array<unknown>) => Promise<void>
>;
const sendJsonMock: Mock<(...args: Array<unknown>) => void> =
  Response.sendJsonObjectResponse as unknown as Mock<
    (...args: Array<unknown>) => void
  >;
const sendEmptyMock: Mock<(...args: Array<unknown>) => void> =
  Response.sendEmptySuccessResponse as unknown as Mock<
    (...args: Array<unknown>) => void
  >;
const sendErrorMock: Mock<(...args: Array<unknown>) => void> =
  Response.sendErrorResponse as unknown as Mock<
    (...args: Array<unknown>) => void
  >;
const monitorResourceMock: Mock<(...args: Array<unknown>) => Promise<void>> =
  MonitorResourceUtil.monitorResource as unknown as Mock<
    (...args: Array<unknown>) => Promise<void>
  >;

beforeEach(() => {
  jest.clearAllMocks();
  addProbeIngestJobMock.mockResolvedValue(undefined);
  addProbeIngestBatchJobMock.mockResolvedValue(undefined);
  addSnmpTrapIngestJobMock.mockResolvedValue(undefined);
  addSnmpTrapIngestJobsMock.mockResolvedValue(undefined);
  monitorResourceMock.mockResolvedValue(undefined);
});

afterEach(() => {
  jest.clearAllMocks();
});

describe("POST /probe/response/ingest-batch", () => {
  const handler: RouteHandler = POST_HANDLERS["/probe/response/ingest-batch"]!;

  test("validates every item, stamps authenticated probeId, awaits enqueue, and returns accepted count", async () => {
    const res: MockExpressResponse = makeResponse();
    const next: NextFunction = jest.fn();

    await handler(
      makeProbeRequest({
        probeId: OTHER_PROBE_ID.toString(),
        probeKey: "secret-probe-key",
        probeMonitorResponses: [
          {
            monitorId: ObjectID.generate().toString(),
            isOnline: true,
          },
          {
            monitorId: ObjectID.generate().toString(),
            probeId: { _type: "ObjectID", value: AUTH_PROBE_ID.toString() },
            isOnline: false,
          },
        ],
      }),
      res as unknown as ExpressResponse,
      next,
    );

    expect(addProbeIngestBatchJobMock).toHaveBeenCalledTimes(1);
    const queued: Record<string, unknown> = addProbeIngestBatchJobMock.mock
      .calls[0]![0] as Record<string, unknown>;
    expect((queued["probeId"] as ObjectID).toString()).toBe(
      AUTH_PROBE_ID.toString(),
    );
    expect(JSON.stringify(queued)).not.toContain("secret-probe-key");

    const queuedResponses: Array<JSONObject> = queued[
      "probeMonitorResponses"
    ] as Array<JSONObject>;
    expect(queuedResponses).toHaveLength(2);
    for (const item of queuedResponses) {
      expect((item["probeId"] as ObjectID).toString()).toBe(
        AUTH_PROBE_ID.toString(),
      );
    }

    expect(sendJsonMock).toHaveBeenCalledTimes(1);
    expect(sendJsonMock.mock.calls[0]![2]).toEqual({
      result: "processing",
      accepted: 2,
    });
    expect(sendErrorMock).not.toHaveBeenCalled();
  });

  test("accepts an empty array with accepted: 0 and does not enqueue a job", async () => {
    const res: MockExpressResponse = makeResponse();
    await handler(
      makeProbeRequest({ probeMonitorResponses: [] }),
      res as unknown as ExpressResponse,
      jest.fn(),
    );

    expect(addProbeIngestBatchJobMock).not.toHaveBeenCalled();
    expect(sendJsonMock.mock.calls[0]![2]).toEqual({
      result: "processing",
      accepted: 0,
    });
  });

  test("rejects non-array probeMonitorResponses with 400", async () => {
    const res: MockExpressResponse = makeResponse();
    await handler(
      makeProbeRequest({ probeMonitorResponses: { isOnline: true } }),
      res as unknown as ExpressResponse,
      jest.fn(),
    );

    expect(addProbeIngestBatchJobMock).not.toHaveBeenCalled();
    expect(sendErrorMock).toHaveBeenCalledTimes(1);
    expect(sendErrorMock.mock.calls[0]![2]).toBeInstanceOf(BadDataException);
  });

  test(`rejects batches larger than ${MAX_PROBE_RESPONSE_BATCH_SIZE} items with 400`, async () => {
    const res: MockExpressResponse = makeResponse();
    const oversized: Array<JSONObject> = Array.from(
      { length: MAX_PROBE_RESPONSE_BATCH_SIZE + 1 },
      () => {
        return { isOnline: true };
      },
    );

    await handler(
      makeProbeRequest({ probeMonitorResponses: oversized }),
      res as unknown as ExpressResponse,
      jest.fn(),
    );

    expect(addProbeIngestBatchJobMock).not.toHaveBeenCalled();
    expect(sendErrorMock).toHaveBeenCalledTimes(1);
    expect(sendErrorMock.mock.calls[0]![2]).toBeInstanceOf(BadDataException);
  });

  test("rejects the entire batch with 400 if any item names another probe", async () => {
    const res: MockExpressResponse = makeResponse();

    await handler(
      makeProbeRequest({
        probeMonitorResponses: [
          { monitorId: ObjectID.generate().toString(), isOnline: true },
          {
            monitorId: ObjectID.generate().toString(),
            probeId: OTHER_PROBE_ID.toString(),
            isOnline: false,
          },
        ],
      }),
      res as unknown as ExpressResponse,
      jest.fn(),
    );

    expect(addProbeIngestBatchJobMock).not.toHaveBeenCalled();
    expect(sendJsonMock).not.toHaveBeenCalled();
    expect(sendErrorMock).toHaveBeenCalledTimes(1);
    const err: BadDataException = sendErrorMock.mock
      .calls[0]![2] as BadDataException;
    expect(err).toBeInstanceOf(BadDataException);
    expect(err.message).toBe(PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE);
  });

  test("rejects batches containing a non-object entry with 400", async () => {
    const res: MockExpressResponse = makeResponse();

    await handler(
      makeProbeRequest({
        probeMonitorResponses: [{ isOnline: true }, "not-an-object" as never],
      }),
      res as unknown as ExpressResponse,
      jest.fn(),
    );

    expect(addProbeIngestBatchJobMock).not.toHaveBeenCalled();
    expect(sendErrorMock).toHaveBeenCalledTimes(1);
    expect(sendErrorMock.mock.calls[0]![2]).toBeInstanceOf(BadDataException);
  });
});

describe("POST /probe/snmp-trap/batch", () => {
  const handler: RouteHandler = POST_HANDLERS["/probe/snmp-trap/batch"]!;

  function trap(sequence: number): JSONObject {
    return {
      sourceIpAddress: "10.0.0.7",
      trapOid: `1.3.6.1.6.3.1.1.5.${sequence}`,
    };
  }

  async function post(body: JSONObject): Promise<void> {
    await handler(
      makeProbeRequest(body),
      makeResponse() as unknown as ExpressResponse,
      jest.fn(),
    );
  }

  function expectRefusedAs(problem: string): void {
    expect(addSnmpTrapIngestJobsMock).not.toHaveBeenCalled();
    expect(sendJsonMock).not.toHaveBeenCalled();
    expect(sendErrorMock).toHaveBeenCalledTimes(1);

    const err: BadDataException = sendErrorMock.mock
      .calls[0]![2] as BadDataException;
    expect(err).toBeInstanceOf(BadDataException);
    expect(err.message).toContain(
      `This probe sent a batch of SNMP traps this OneUptime server cannot read (${problem}).`,
    );
  }

  test("queues every trap, in the order sent, as the authenticated probe's, and says how many", async () => {
    const traps: Array<JSONObject> = [trap(1), trap(2), trap(3)];

    await post({
      probeId: OTHER_PROBE_ID.toString(),
      probeKey: "secret-probe-key",
      snmpTraps: traps,
    });

    expect(addSnmpTrapIngestJobsMock).toHaveBeenCalledTimes(1);
    const queued: Record<string, unknown> = addSnmpTrapIngestJobsMock.mock
      .calls[0]![0] as Record<string, unknown>;
    expect((queued["probeId"] as ObjectID).toString()).toBe(
      AUTH_PROBE_ID.toString(),
    );
    expect(queued["snmpTraps"]).toEqual(traps);
    expect(queued["receivedAt"]).toBeInstanceOf(Date);
    expect(JSON.stringify(queued)).not.toContain("secret-probe-key");

    expect(sendJsonMock.mock.calls[0]![2]).toEqual({
      result: "processing",
      accepted: 3,
    });
    expect(sendErrorMock).not.toHaveBeenCalled();
  });

  test(`takes ${MAX_PROBE_SNMP_TRAP_BATCH_SIZE} traps`, async () => {
    await post({
      snmpTraps: Array.from(
        { length: MAX_PROBE_SNMP_TRAP_BATCH_SIZE },
        (_value: unknown, index: number): JSONObject => {
          return trap(index);
        },
      ),
    });

    expect(addSnmpTrapIngestJobsMock).toHaveBeenCalledTimes(1);
    expect(sendErrorMock).not.toHaveBeenCalled();
  });

  test(`refuses a batch of more than ${MAX_PROBE_SNMP_TRAP_BATCH_SIZE} traps, whole, with 400`, async () => {
    await post({
      snmpTraps: Array.from(
        { length: MAX_PROBE_SNMP_TRAP_BATCH_SIZE + 1 },
        (_value: unknown, index: number): JSONObject => {
          return trap(index);
        },
      ),
    });

    expectRefusedAs(
      `snmpTraps holds ${MAX_PROBE_SNMP_TRAP_BATCH_SIZE + 1} traps, and a batch holds at most ${MAX_PROBE_SNMP_TRAP_BATCH_SIZE}`,
    );
  });

  test.each([
    { name: "no traps", body: {} },
    { name: "an empty list", body: { snmpTraps: [] } },
    { name: "a trap where a list goes", body: { snmpTraps: trap(1) } },
  ])("refuses $name with 400", async ({ body }: { body: JSONObject }) => {
    await post(body);

    expectRefusedAs("snmpTraps is missing or empty");
  });

  test.each([
    { name: "a string", item: "1.3.6.1.6.3.1.1.5.3" },
    { name: "null", item: null },
    { name: "a list", item: [trap(2)] },
  ])(
    "refuses the whole batch with 400 when one of its traps is $name",
    async ({ item }: { item: unknown }) => {
      await post({ snmpTraps: [trap(1), item as JSONObject, trap(3)] });

      expectRefusedAs("a trap in snmpTraps is not an object");
    },
  );

  test("refuses a request no probe authenticated, and queues nothing", async () => {
    await handler(
      {
        body: { snmpTraps: [trap(1)] },
        params: {},
      } as unknown as ExpressRequest,
      makeResponse() as unknown as ExpressResponse,
      jest.fn(),
    );

    expect(addSnmpTrapIngestJobsMock).not.toHaveBeenCalled();
    expect(sendErrorMock).toHaveBeenCalledTimes(1);
    expect(sendErrorMock.mock.calls[0]![2]).toBeInstanceOf(BadDataException);
  });
});

describe("backpressure before HTTP 200 on probe ingest routes", () => {
  test.each([
    {
      name: "POST /probe/response/ingest",
      route: "/probe/response/ingest",
      body: { probeMonitorResponse: { isOnline: true } },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addProbeIngestJobMock;
      },
      successMock: (): Mock<(...args: Array<unknown>) => void> => {
        return sendJsonMock;
      },
    },
    {
      name: "POST /probe/response/ingest-batch",
      route: "/probe/response/ingest-batch",
      body: { probeMonitorResponses: [{ isOnline: true }] },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addProbeIngestBatchJobMock;
      },
      successMock: (): Mock<(...args: Array<unknown>) => void> => {
        return sendJsonMock;
      },
    },
    {
      name: "POST /probe/snmp-trap",
      route: "/probe/snmp-trap",
      body: { snmpTrap: { trapOid: "1.3.6.1.6.3.1.1.5.3" } },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addSnmpTrapIngestJobMock;
      },
      successMock: (): Mock<(...args: Array<unknown>) => void> => {
        return sendJsonMock;
      },
    },
    {
      name: "POST /probe/snmp-trap/batch",
      route: "/probe/snmp-trap/batch",
      body: { snmpTraps: [{ trapOid: "1.3.6.1.6.3.1.1.5.3" }] },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addSnmpTrapIngestJobsMock;
      },
      successMock: (): Mock<(...args: Array<unknown>) => void> => {
        return sendJsonMock;
      },
    },
    {
      name: "POST /probe/response/monitor-test-ingest/:testId",
      route: "/probe/response/monitor-test-ingest/:testId",
      body: { probeMonitorResponse: { isOnline: true } },
      params: { testId: ObjectID.generate().toString() },
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addProbeIngestJobMock;
      },
      successMock: (): Mock<(...args: Array<unknown>) => void> => {
        return sendEmptyMock;
      },
    },
  ])(
    "$name awaits queue enqueue BEFORE sending HTTP 200",
    async ({
      route,
      body,
      params,
      mockFn,
      successMock,
    }: {
      name: string;
      route: string;
      body: JSONObject;
      params: Record<string, string>;
      mockFn: () => Mock<(...args: Array<unknown>) => Promise<void>>;
      successMock: () => Mock<(...args: Array<unknown>) => void>;
    }) => {
      const handler: RouteHandler = POST_HANDLERS[route]!;
      let resolveEnqueue: () => void = (): void => {};
      mockFn().mockReturnValueOnce(
        new Promise<void>((resolve: () => void) => {
          resolveEnqueue = resolve;
        }),
      );

      const res: MockExpressResponse = makeResponse();
      const pending: Promise<void> = handler(
        makeProbeRequest(body, params),
        res as unknown as ExpressResponse,
        jest.fn(),
      );

      await Promise.resolve();
      await Promise.resolve();

      // Must NOT send 200 while Redis enqueue is still pending.
      expect(successMock()).not.toHaveBeenCalled();

      resolveEnqueue();
      await pending;

      expect(successMock()).toHaveBeenCalledTimes(1);
      expect(sendErrorMock).not.toHaveBeenCalled();
    },
  );

  test.each([
    {
      name: "POST /probe/response/ingest",
      route: "/probe/response/ingest",
      body: { probeMonitorResponse: { isOnline: true } },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addProbeIngestJobMock;
      },
    },
    {
      name: "POST /probe/response/ingest-batch",
      route: "/probe/response/ingest-batch",
      body: { probeMonitorResponses: [{ isOnline: true }] },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addProbeIngestBatchJobMock;
      },
    },
    {
      name: "POST /probe/snmp-trap",
      route: "/probe/snmp-trap",
      body: { snmpTrap: { trapOid: "1.3.6.1.6.3.1.1.5.3" } },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addSnmpTrapIngestJobMock;
      },
    },
    {
      name: "POST /probe/snmp-trap/batch",
      route: "/probe/snmp-trap/batch",
      body: { snmpTraps: [{ trapOid: "1.3.6.1.6.3.1.1.5.3" }] },
      params: {},
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addSnmpTrapIngestJobsMock;
      },
    },
    {
      name: "POST /probe/response/monitor-test-ingest/:testId",
      route: "/probe/response/monitor-test-ingest/:testId",
      body: { probeMonitorResponse: { isOnline: true } },
      params: { testId: ObjectID.generate().toString() },
      mockFn: (): Mock<(...args: Array<unknown>) => Promise<void>> => {
        return addProbeIngestJobMock;
      },
    },
  ])(
    "$name returns HTTP 503 with Retry-After when Redis enqueue fails",
    async ({
      route,
      body,
      params,
      mockFn,
    }: {
      name: string;
      route: string;
      body: JSONObject;
      params: Record<string, string>;
      mockFn: () => Mock<(...args: Array<unknown>) => Promise<void>>;
    }) => {
      const handler: RouteHandler = POST_HANDLERS[route]!;
      mockFn().mockRejectedValueOnce(new Error("Valkey OOM"));

      const res: MockExpressResponse = makeResponse();
      await handler(
        makeProbeRequest(body, params),
        res as unknown as ExpressResponse,
        jest.fn(),
      );

      expect(sendJsonMock).not.toHaveBeenCalled();
      expect(sendEmptyMock).not.toHaveBeenCalled();
      expect(sendErrorMock).toHaveBeenCalledTimes(1);
      expect(sendErrorMock.mock.calls[0]![2]).toBeInstanceOf(
        ServiceUnavailableException,
      );
      expect(res.headers["retry-after"]).toBe(
        String(PROBE_INGEST_RETRY_AFTER_SECONDS),
      );
    },
  );
});

describe("processProbeBatchFromQueue", () => {
  function makeBatchJobData(responses: Array<JSONObject>): ProbeIngestJobData {
    return {
      jobType: "probe-response-batch",
      probeMonitorResponses: {
        probeId: AUTH_PROBE_ID.toString(),
        probeMonitorResponses: responses,
      },
      ingestionTimestamp: new Date("2026-11-29T12:00:00Z"),
    };
  }

  test("processes every response in the batch via MonitorResourceUtil.monitorResource", async () => {
    await processProbeBatchFromQueue(
      makeBatchJobData([
        { monitorId: "m1", isOnline: true },
        { monitorId: "m2", isOnline: false },
        { monitorId: "m3", isOnline: true },
      ]),
    );

    expect(monitorResourceMock).toHaveBeenCalledTimes(3);
    expect(addProbeIngestJobMock).not.toHaveBeenCalled();
  });

  test("skips non-actionable errors without failing or re-enqueueing remaining items", async () => {
    monitorResourceMock
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(
        new BadDataException(ExceptionMessages.MonitorNotFound),
      )
      .mockResolvedValueOnce(undefined);

    await expect(
      processProbeBatchFromQueue(
        makeBatchJobData([
          { monitorId: "m1", isOnline: true },
          { monitorId: "m2", isOnline: true },
          { monitorId: "m3", isOnline: true },
        ]),
      ),
    ).resolves.toBeUndefined();

    expect(monitorResourceMock).toHaveBeenCalledTimes(3);
    expect(addProbeIngestJobMock).not.toHaveBeenCalled();
  });

  test("on partial transient failure, re-enqueues only the failed items instead of retrying succeeded ones", async () => {
    monitorResourceMock
      .mockResolvedValueOnce(undefined)
      .mockRejectedValueOnce(new Error("Postgres connection reset"))
      .mockResolvedValueOnce(undefined);

    await expect(
      processProbeBatchFromQueue(
        makeBatchJobData([
          { monitorId: "m1", isOnline: true },
          { monitorId: "m2", isOnline: false },
          { monitorId: "m3", isOnline: true },
        ]),
      ),
    ).resolves.toBeUndefined();

    expect(addProbeIngestJobMock).toHaveBeenCalledTimes(1);
    const requeued: Record<string, unknown> = addProbeIngestJobMock.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(requeued["jobType"]).toBe("probe-response");
    expect((requeued["probeMonitorResponse"] as JSONObject)["monitorId"]).toBe(
      "m2",
    );
  });

  test("rethrows when every item in the batch fails transiently so BullMQ retries the batch", async () => {
    monitorResourceMock.mockRejectedValue(
      new Error("Postgres connection refused"),
    );

    await expect(
      processProbeBatchFromQueue(
        makeBatchJobData([
          { monitorId: "m1", isOnline: true },
          { monitorId: "m2", isOnline: true },
        ]),
      ),
    ).rejects.toThrow("Postgres connection refused");

    expect(addProbeIngestJobMock).not.toHaveBeenCalled();
  });
});
