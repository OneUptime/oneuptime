import { mockRouter } from "Common/Tests/Server/API/Helpers";
import Response from "Common/Server/Utils/Response";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Probe from "Common/Models/DatabaseModels/Probe";
import BadDataException from "Common/Types/Exception/BadDataException";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { isErrorSentence } from "Common/Types/Exception/ErrorMessageRule";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * The syslog a probe's receiver heard, and the flows its collector heard,
 * are written to ClickHouse by the route itself. The probe is answered only
 * once that write is done - and 503 with Retry-After when it failed, which
 * the probe retries.
 *
 * These two routes used to answer "processing" first and write afterwards.
 * A batch ClickHouse then refused was lost with the probe told it had
 * arrived: the probe never sent it again, and only a log line on the server
 * said the device's log lines, or its traffic, were missing. Every other
 * probe ingest route already answered after its queue took the report
 * (Probe.ts, NetworkDevicePoll.ts).
 *
 * The route handlers run off the mocked router, as in
 * ProbeIngestReportsAsItself.test.ts; the writers and Response are mocked
 * at their module boundary.
 */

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

jest.mock("../../FeatureSet/Telemetry/Middleware/ProbeAuthorization", () => {
  return {
    __esModule: true,
    default: {
      isAuthorizedServiceMiddleware: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Middleware/TelemetryIngestionDisabled", () => {
  return {
    __esModule: true,
    default: {
      middleware: jest.fn(),
      isDisabled: jest.fn(() => {
        return false;
      }),
    },
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/ProbeSyslogIngestService",
  () => {
    return {
      __esModule: true,
      default: {
        processSyslogMessages: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Utils/NetworkFlow/NetworkFlowDeviceMatcher", () => {
  return {
    __esModule: true,
    default: {
      getProbe: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/NetworkFlow/NetworkFlowIngest", () => {
  // The DNS names a probe sends are read as the route reads them.
  const actual: { default: { readAddressNames: unknown } } = jest.requireActual(
    "Common/Server/Utils/NetworkFlow/NetworkFlowIngest",
  ) as { default: { readAddressNames: unknown } };

  return {
    __esModule: true,
    default: {
      buildRows: jest.fn(),
      readAddressNames: actual.default.readAddressNames,
    },
  };
});

jest.mock("Common/Server/Services/NetworkFlowService", () => {
  return {
    __esModule: true,
    default: {
      insertJsonRows: jest.fn(),
    },
  };
});

// Importing the router modules registers their routes on the mocked router.
import {
  PROBE_SYSLOG_RETRY_AFTER_SECONDS,
  PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
} from "../../FeatureSet/Telemetry/API/ProbeIngest/Syslog";
import {
  PROBE_NETWORK_FLOW_RETRY_AFTER_SECONDS,
  PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE,
} from "../../FeatureSet/Telemetry/API/ProbeIngest/NetworkFlow";
import ProbeSyslogIngestService from "../../FeatureSet/Telemetry/Services/ProbeSyslogIngestService";
import NetworkFlowDeviceMatcher from "Common/Server/Utils/NetworkFlow/NetworkFlowDeviceMatcher";
import NetworkFlowIngest from "Common/Server/Utils/NetworkFlow/NetworkFlowIngest";
import NetworkFlowService from "Common/Server/Services/NetworkFlowService";
import { ScrubRulesUnreadableError } from "../../FeatureSet/Telemetry/Utils/ScrubRulesUnreadable";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";

type AnyMock = Mock<(...args: Array<any>) => any>;

const responseUtil: {
  sendEmptySuccessResponse: AnyMock;
  sendErrorResponse: AnyMock;
  sendJsonObjectResponse: AnyMock;
} = Response as unknown as {
  sendEmptySuccessResponse: AnyMock;
  sendErrorResponse: AnyMock;
  sendJsonObjectResponse: AnyMock;
};

const loggerError: AnyMock = logger.error as unknown as AnyMock;

const syslogService: { processSyslogMessages: AnyMock } =
  ProbeSyslogIngestService as unknown as { processSyslogMessages: AnyMock };

const flowMatcher: { getProbe: AnyMock } =
  NetworkFlowDeviceMatcher as unknown as { getProbe: AnyMock };

const flowIngest: { buildRows: AnyMock } = NetworkFlowIngest as unknown as {
  buildRows: AnyMock;
};

const flowService: { insertJsonRows: AnyMock } =
  NetworkFlowService as unknown as { insertJsonRows: AnyMock };

const SENDER: ObjectID = new ObjectID("1f7e3c2a-9b4d-4e6f-8a0c-2d4b6f8a0c11");

function makeRequest(body: JSONObject): ExpressRequest {
  const probe: Probe = new Probe();
  probe.id = SENDER;

  return {
    body: {
      probeId: SENDER.toString(),
      probeKey: "probe-key-that-is-never-answered-back",
      ...body,
    },
    params: {},
    probe: probe,
  } as unknown as ExpressRequest;
}

interface RecordingResponse {
  res: ExpressResponse;
  setHeader: AnyMock;
}

function recordingResponse(): RecordingResponse {
  const setHeader: AnyMock = jest.fn();

  return {
    res: { setHeader: setHeader } as unknown as ExpressResponse,
    setHeader: setHeader,
  };
}

/*
 * Each route: the request a probe sends, the step that writes the batch (a
 * mock the test makes pend, resolve or fail), what it needs to get there,
 * and the 503 it gives when the write failed.
 */
interface WriteRoute {
  name: string;
  path: string;
  request: () => ExpressRequest;
  write: () => AnyMock;
  prepare: () => void;
  retryAfterSeconds: number;
  unavailableMessage: string;
}

const ROUTES: Array<WriteRoute> = [
  {
    name: "a syslog batch",
    path: "/probe/syslog",
    request: () => {
      return makeRequest({
        syslogMessages: [
          { message: "<13>Dec  2 10:00:00 core-sw-1 %LINK-3-UPDOWN: down" },
        ],
      });
    },
    write: () => {
      return syslogService.processSyslogMessages;
    },
    prepare: () => {},
    retryAfterSeconds: PROBE_SYSLOG_RETRY_AFTER_SECONDS,
    unavailableMessage: PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
  },
  {
    name: "a flow batch",
    path: "/probe/network-flow",
    request: () => {
      return makeRequest({ flowRecords: [{ srcAddr: "10.0.0.1" }] });
    },
    write: () => {
      return flowService.insertJsonRows;
    },
    prepare: () => {
      flowMatcher.getProbe.mockResolvedValue({
        id: SENDER,
        projectId: ObjectID.generate(),
      } as never);
      flowIngest.buildRows.mockResolvedValue({
        rows: [{ srcAddr: "10.0.0.1" }],
        droppedUnmatched: 0,
        malformed: 0,
        unmatchedKept: 0,
      } as never);
    },
    retryAfterSeconds: PROBE_NETWORK_FLOW_RETRY_AFTER_SECONDS,
    unavailableMessage: PROBE_NETWORK_FLOW_STORAGE_UNAVAILABLE_MESSAGE,
  },
];

const FLOW_ROUTE: WriteRoute = ROUTES[1]!;

function answers(): number {
  return (
    responseUtil.sendEmptySuccessResponse.mock.calls.length +
    responseUtil.sendJsonObjectResponse.mock.calls.length +
    responseUtil.sendErrorResponse.mock.calls.length
  );
}

async function settle(): Promise<void> {
  for (let i: number = 0; i < 10; i++) {
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

function call(
  path: string,
  req: ExpressRequest,
  res: ExpressResponse,
): { next: AnyMock; done: Promise<unknown> } {
  const next: AnyMock = jest.fn();

  const done: Promise<unknown> = Promise.resolve(
    mockRouter
      .match("post", path)
      .handlerFunction(req, res, next as unknown as NextFunction),
  );

  return { next, done };
}

for (const route of ROUTES) {
  describe(`POST ${route.path}: ${route.name} is answered only once it is written`, () => {
    beforeEach(() => {
      jest.clearAllMocks();
      route.prepare();
    });

    test("nothing is answered while the batch is still being written", async () => {
      let written!: () => void;

      route.write().mockImplementation(() => {
        return new Promise<void>((resolve: () => void) => {
          written = resolve;
        });
      });

      const { next, done } = call(
        route.path,
        route.request(),
        recordingResponse().res,
      );

      await settle();

      // Snapshot before the write finishes; always drain the handler.
      const answeredDuringWrite: number = answers();
      const writes: number = route.write().mock.calls.length;

      written();
      await done;

      expect(writes).toBe(1);
      expect(answeredDuringWrite).toBe(0);

      expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
      expect(responseUtil.sendJsonObjectResponse.mock.calls[0]![2]).toEqual({
        result: "processing",
      });
      expect(answers()).toBe(1);
      expect(next).not.toHaveBeenCalled();
    });

    test("is written first and answered after", async () => {
      route.write().mockResolvedValue(undefined as never);

      const { done } = call(
        route.path,
        route.request(),
        recordingResponse().res,
      );
      await done;

      expect(route.write()).toHaveBeenCalledTimes(1);
      expect(route.write().mock.invocationCallOrder[0]!).toBeLessThan(
        responseUtil.sendJsonObjectResponse.mock.invocationCallOrder[0]!,
      );
      expect(responseUtil.sendErrorResponse).not.toHaveBeenCalled();
    });

    for (const failure of ["rejects", "throws"] as const) {
      test(`a write that ${failure} is answered 503 with Retry-After - never "processing"`, async () => {
        route.write().mockImplementation(() => {
          const error: Error = new Error(
            "TOO_MANY_PARTS while inserting a row holding private-device-secret",
          );

          if (failure === "throws") {
            throw error;
          }

          return Promise.reject(error);
        });

        const { res, setHeader } = recordingResponse();
        const { next, done } = call(route.path, route.request(), res);
        await done;

        expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
        expect(responseUtil.sendErrorResponse).toHaveBeenCalledTimes(1);

        const error: unknown = responseUtil.sendErrorResponse.mock.calls[0]![2];

        expect(error).toBeInstanceOf(ServiceUnavailableException);
        expect((error as ServiceUnavailableException).message).toBe(
          route.unavailableMessage,
        );
        // The backend's words stay in the server's log.
        expect((error as ServiceUnavailableException).message).not.toContain(
          "private-device-secret",
        );

        expect(setHeader).toHaveBeenCalledWith(
          "Retry-After",
          String(route.retryAfterSeconds),
        );

        // One answer only; the error is not handed on for a second one.
        expect(answers()).toBe(1);
        expect(next).not.toHaveBeenCalled();

        // Never silent: the server says what was not written, and from whom.
        expect(String(loggerError.mock.calls[0]![0])).toContain(
          SENDER.toString(),
        );
        expect(String(loggerError.mock.calls[0]![0])).toContain("503");
      });
    }

    test("the 503 says what happened and what to do, as a sentence", () => {
      expect(isErrorSentence(route.unavailableMessage)).toBe(true);
      expect(route.retryAfterSeconds).toBeGreaterThan(0);
    });
  });
}

describe("POST /probe/network-flow: every step before the write counts", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    FLOW_ROUTE.prepare();
    flowService.insertJsonRows.mockResolvedValue(undefined as never);
  });

  test("a probe lookup that fails is answered 503, nothing written", async () => {
    flowMatcher.getProbe.mockRejectedValue(
      new Error("Postgres unavailable") as never,
    );

    const { done } = call(
      FLOW_ROUTE.path,
      FLOW_ROUTE.request(),
      recordingResponse().res,
    );
    await done;

    expect(flowService.insertJsonRows).not.toHaveBeenCalled();
    expect(responseUtil.sendErrorResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendErrorResponse.mock.calls[0]![2]).toBeInstanceOf(
      ServiceUnavailableException,
    );
    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
  });

  test("a batch that matched no rows writes nothing and is answered as received", async () => {
    flowIngest.buildRows.mockResolvedValue({
      rows: [],
      droppedUnmatched: 3,
      malformed: 0,
      unmatchedKept: 0,
    } as never);

    const { done } = call(
      FLOW_ROUTE.path,
      FLOW_ROUTE.request(),
      recordingResponse().res,
    );
    await done;

    expect(flowService.insertJsonRows).not.toHaveBeenCalled();
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendErrorResponse).not.toHaveBeenCalled();
  });

  /*
   * A probe that no longer exists has no project to keep its flows for:
   * sending them again cannot change that, so it is not asked to.
   */
  test("flows from a probe that no longer exists are answered as received", async () => {
    flowMatcher.getProbe.mockResolvedValue(null as never);

    const { done } = call(
      FLOW_ROUTE.path,
      FLOW_ROUTE.request(),
      recordingResponse().res,
    );
    await done;

    expect(flowService.insertJsonRows).not.toHaveBeenCalled();
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendErrorResponse).not.toHaveBeenCalled();
  });
});

/*
 * A batch from a project whose scrub rules this server never read and
 * cannot read now is not stored without them (#12550): processing it
 * throws ScrubRulesUnreadableError before anything of it is counted or
 * written, and the probe is asked to send it again, as when ClickHouse
 * refused it.
 */
describe("POST /probe/syslog: a batch whose project's scrub rules could not be read", () => {
  const SYSLOG_ROUTE: WriteRoute = ROUTES[0]!;
  let rejectedCounterAdd: AnyMock;

  beforeEach(() => {
    jest.clearAllMocks();
    rejectedCounterAdd = jest.fn();
    jest.spyOn(AppMetrics, "getIngestRejectedCounter").mockReturnValue({
      add: rejectedCounterAdd,
    } as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is answered 503 with Retry-After, for the probe to send again; counted, and not logged as a write that failed", async () => {
    syslogService.processSyslogMessages.mockRejectedValue(
      new ScrubRulesUnreadableError({
        what: "log scrub rules",
        projectId: ObjectID.generate(),
        cause: new Error("Connection terminated due to connection timeout"),
      }) as never,
    );

    const { res, setHeader } = recordingResponse();
    const { next, done } = call(SYSLOG_ROUTE.path, SYSLOG_ROUTE.request(), res);
    await done;

    expect(responseUtil.sendJsonObjectResponse).not.toHaveBeenCalled();
    expect(responseUtil.sendErrorResponse).toHaveBeenCalledTimes(1);

    const error: unknown = responseUtil.sendErrorResponse.mock.calls[0]![2];

    // The same answer as a batch ClickHouse refused: the probe retries it alike.
    expect(error).toBeInstanceOf(ServiceUnavailableException);
    expect((error as ServiceUnavailableException).message).toBe(
      PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
    );
    // Which project, and the database's words, stay in the server's log.
    expect((error as ServiceUnavailableException).message).not.toContain(
      "Connection terminated",
    );
    expect(setHeader).toHaveBeenCalledWith(
      "Retry-After",
      String(PROBE_SYSLOG_RETRY_AFTER_SECONDS),
    );
    expect(answers()).toBe(1);
    expect(next).not.toHaveBeenCalled();

    expect(rejectedCounterAdd).toHaveBeenCalledTimes(1);
    expect(rejectedCounterAdd).toHaveBeenCalledWith(1, {
      "telemetry.signal": "logs",
      "telemetry.surface": "probe-syslog",
      reason: "scrub_rules_unreadable",
    });

    // Logged once a minute where the rules failed to load, not for each batch.
    expect(loggerError).not.toHaveBeenCalled();
  });

  test("the batch sent again, once its rules can be read, is answered as written", async () => {
    syslogService.processSyslogMessages
      .mockRejectedValueOnce(
        new ScrubRulesUnreadableError({
          what: "log scrub rules",
          projectId: ObjectID.generate(),
          cause: new Error("Connection terminated due to connection timeout"),
        }) as never,
      )
      .mockResolvedValueOnce(undefined as never);

    await call(
      SYSLOG_ROUTE.path,
      SYSLOG_ROUTE.request(),
      recordingResponse().res,
    ).done;
    await call(
      SYSLOG_ROUTE.path,
      SYSLOG_ROUTE.request(),
      recordingResponse().res,
    ).done;

    expect(syslogService.processSyslogMessages).toHaveBeenCalledTimes(2);
    expect(responseUtil.sendErrorResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendJsonObjectResponse.mock.calls[0]![2]).toEqual({
      result: "processing",
    });
    expect(rejectedCounterAdd).toHaveBeenCalledTimes(1);
  });
});

describe("a request that is refused is still refused before anything is written", () => {
  beforeEach(() => {
    jest.clearAllMocks();
  });

  test("a syslog batch with no messages is a 400, not a 503", async () => {
    const { done } = call(
      "/probe/syslog",
      makeRequest({ syslogMessages: [] }),
      recordingResponse().res,
    );
    await done;

    expect(responseUtil.sendErrorResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendErrorResponse.mock.calls[0]![2]).toBeInstanceOf(
      BadDataException,
    );
    expect(syslogService.processSyslogMessages).not.toHaveBeenCalled();
  });

  test("a flow batch with no records is a 400, not a 503", async () => {
    const { done } = call(
      "/probe/network-flow",
      makeRequest({ flowRecords: [] }),
      recordingResponse().res,
    );
    await done;

    expect(responseUtil.sendErrorResponse).toHaveBeenCalledTimes(1);
    expect(responseUtil.sendErrorResponse.mock.calls[0]![2]).toBeInstanceOf(
      BadDataException,
    );
    expect(flowService.insertJsonRows).not.toHaveBeenCalled();
  });
});
