import CommonAPI from "../../../Server/API/CommonAPI";
import LogAggregationService from "../../../Server/Services/LogAggregationService";
import MetricAggregationService from "../../../Server/Services/MetricAggregationService";
import ProfileAggregationService from "../../../Server/Services/ProfileAggregationService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import logger from "../../../Server/Utils/Logger";
import Response from "../../../Server/Utils/Response";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import QueryTimeoutException from "../../../Types/Exception/QueryTimeoutException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type RecordedRoute = {
  method: string;
  uri: string;
  handlers: Array<RouterFunction>;
};

const recordedRoutes: Array<RecordedRoute> = [];

const recordRoute: (
  method: string,
) => (uri: string, ...handlers: Array<RouterFunction>) => void = (
  method: string,
) => {
  return (uri: string, ...handlers: Array<RouterFunction>): void => {
    recordedRoutes.push({
      method: method.toUpperCase(),
      uri,
      handlers,
    });
  };
};

const telemetryRouter: JSONObject = {
  get: recordRoute("get"),
  post: recordRoute("post"),
  put: recordRoute("put"),
  delete: recordRoute("delete"),
} as unknown as JSONObject;

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return telemetryRouter;
    },
    getClientIp: () => {
      return "203.0.113.7";
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEntityArrayResponse: jest.fn(),
    sendJsonObjectResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
  };
});

interface StreamOutcome {
  statusCode: number | undefined;
  headers: Record<string, string>;
  chunks: Array<string>;
  body: string;
  ended: boolean;
  destroyed: boolean;
  sendCalled: boolean;
  thrownToNext: unknown;
}

function findRoute(uri: string): RecordedRoute {
  const route: RecordedRoute | undefined = recordedRoutes.find(
    (candidate: RecordedRoute): boolean => {
      return candidate.method === "POST" && candidate.uri === uri;
    },
  );
  if (!route) {
    throw new Error(`Route not registered: ${uri}`);
  }
  return route;
}

describe("Streaming /telemetry/logs/export & trace time-bound forwarding", () => {
  let projectId: ObjectID;
  let viewerRequest: JSONObject;

  beforeAll(() => {
    recordedRoutes.length = 0;
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    require("../../../Server/API/TelemetryAPI");
  });

  beforeEach(() => {
    jest.clearAllMocks();
    jest.spyOn(logger, "error").mockImplementation((): void => {});

    projectId = ObjectID.generate();
    const userId: ObjectID = ObjectID.generate();

    const permissionMap: Dictionary<UserTenantAccessPermission> = {};
    permissionMap[projectId.toString()] = {
      _type: "UserTenantAccessPermission",
      projectId,
      permissions: [Permission.ProjectMember].map(
        (permission: Permission): UserPermission => {
          return {
            _type: "UserPermission",
            permission,
            labelIds: [],
            isBlockPermission: false,
          };
        },
      ),
    };

    const databaseProps: DatabaseCommonInteractionProps = {
      tenantId: projectId,
      userId,
      userType: UserType.User,
      userTenantAccessPermission: permissionMap,
    };

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue(databaseProps);

    viewerRequest = {
      userType: UserType.User,
      tenantId: projectId,
      userTenantAccessPermission: permissionMap,
      userAuthorization: { userId },
    } as unknown as JSONObject;
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function callExportRoute(
    body: JSONObject,
    hooks?: {
      onResCreated?: (res: ExpressResponse, emitClose: () => void) => void;
    },
  ): Promise<StreamOutcome> {
    const route: RecordedRoute = findRoute("/telemetry/logs/export");

    const outcome: StreamOutcome = {
      statusCode: undefined,
      headers: {},
      chunks: [],
      body: "",
      ended: false,
      destroyed: false,
      sendCalled: false,
      thrownToNext: undefined,
    };

    const closeListeners: Array<() => void> = [];
    const req: ExpressRequest = {
      ...viewerRequest,
      body,
      params: {},
      query: {},
      headers: { "user-agent": "jest-agent" },
    } as unknown as ExpressRequest;

    const res: ExpressResponse = {
      headersSent: false,
      writableEnded: false,
      on: (event: string, listener: () => void): ExpressResponse => {
        if (event === "close") {
          closeListeners.push(listener);
        }
        return res;
      },
      setHeader: (name: string, value: string): void => {
        outcome.headers[name.toLowerCase()] = value;
      },
      status: (code: number): ExpressResponse => {
        outcome.statusCode = code;
        return res;
      },
      write: (chunk: unknown): boolean => {
        (res as unknown as { headersSent: boolean }).headersSent = true;
        outcome.chunks.push(String(chunk));
        outcome.body = outcome.chunks.join("");
        return true;
      },
      end: (chunk?: unknown): void => {
        (res as unknown as { headersSent: boolean }).headersSent = true;
        (res as unknown as { writableEnded: boolean }).writableEnded = true;
        if (chunk !== undefined) {
          outcome.chunks.push(String(chunk));
          outcome.body = outcome.chunks.join("");
        }
        outcome.ended = true;
      },
      destroy: (): void => {
        outcome.destroyed = true;
      },
      send: (): void => {
        outcome.sendCalled = true;
      },
    } as unknown as ExpressResponse;

    if (hooks?.onResCreated) {
      hooks.onResCreated(res, () => {
        for (const listener of closeListeners) {
          listener();
        }
      });
    }

    for (let index: number = 1; index < route.handlers.length; index++) {
      const step: { calledNext: boolean } = { calledNext: false };
      const next: NextFunction = ((error?: unknown): void => {
        step.calledNext = true;
        if (error) {
          outcome.thrownToNext = error;
        }
      }) as unknown as NextFunction;

      await route.handlers[index]!(req, res, next);

      if (!step.calledNext || outcome.thrownToNext) {
        break;
      }
    }

    return outcome;
  }

  test("streams CSV rows incrementally via res.write without buffering into res.send", async () => {
    const sampleRows: Array<JSONObject> = [
      {
        time: "2026-09-10 10:00:00",
        primaryEntityId: "svc-1",
        severityText: "Error",
        severityNumber: 17,
        body: 'Failed, with "quotes"\nand newline',
        traceId: "trace-1",
        spanId: "span-1",
        attributes: { env: "prod" },
      },
      {
        time: "2026-09-10 10:00:01",
        primaryEntityId: "svc-2",
        severityText: "Info",
        severityNumber: 9,
        body: "Recovered",
        traceId: "",
        spanId: "",
        attributes: {},
      },
    ];

    jest
      .spyOn(LogAggregationService, "streamExportLogs")
      .mockImplementation(
        async (_request: unknown, onRow: (row: JSONObject) => void) => {
          for (const row of sampleRows) {
            onRow(row);
          }
          return { columns: [], rowCount: sampleRows.length };
        },
      );

    const outcome: StreamOutcome = await callExportRoute({ format: "csv" });

    expect(outcome.sendCalled).toBe(false);
    expect(outcome.statusCode).toBe(200);
    expect(outcome.headers["content-type"]).toBe("text/csv; charset=utf-8");
    expect(outcome.headers["content-disposition"]).toBe(
      "attachment; filename=logs-export.csv",
    );
    expect(outcome.ended).toBe(true);
    // Header + 2 individual row chunks written incrementally.
    expect(outcome.chunks.length).toBe(3);
    expect(outcome.body).toBe(
      [
        "time,primaryEntityId,severityText,severityNumber,body,traceId,spanId,attributes",
        '2026-09-10 10:00:00,svc-1,Error,17,"Failed, with ""quotes""\nand newline",trace-1,span-1,"{""env"":""prod""}"',
        "2026-09-10 10:00:01,svc-2,Info,9,Recovered,,,{}",
      ].join("\n"),
    );
  });

  test("streams JSON rows incrementally and matches JSON.stringify(rows, null, 2) byte-for-byte", async () => {
    const sampleRows: Array<JSONObject> = [
      { time: "2026-09-10 10:00:00", body: "first", attributes: { a: "1" } },
      { time: "2026-09-10 10:00:01", body: "second", attributes: { b: "2" } },
    ];

    jest
      .spyOn(LogAggregationService, "streamExportLogs")
      .mockImplementation(
        async (_request: unknown, onRow: (row: JSONObject) => void) => {
          for (const row of sampleRows) {
            onRow(row);
          }
          return { columns: [], rowCount: sampleRows.length };
        },
      );

    const outcome: StreamOutcome = await callExportRoute({ format: "json" });

    expect(outcome.sendCalled).toBe(false);
    expect(outcome.statusCode).toBe(200);
    expect(outcome.headers["content-type"]).toBe(
      "application/json; charset=utf-8",
    );
    expect(outcome.ended).toBe(true);
    // Opening "[", row 1, row 2, closing "]".
    expect(outcome.chunks.length).toBe(4);
    expect(outcome.body).toBe(JSON.stringify(sampleRows, null, 2));
  });

  test("handles zero-row CSV and JSON exports cleanly", async () => {
    jest
      .spyOn(LogAggregationService, "streamExportLogs")
      .mockResolvedValue({ columns: [], rowCount: 0 });

    const jsonOutcome: StreamOutcome = await callExportRoute({
      format: "json",
    });
    expect(jsonOutcome.statusCode).toBe(200);
    expect(jsonOutcome.body).toBe("[]");
    expect(jsonOutcome.ended).toBe(true);

    const csvOutcome: StreamOutcome = await callExportRoute({ format: "csv" });
    expect(csvOutcome.statusCode).toBe(200);
    expect(csvOutcome.body).toBe(
      "time,primaryEntityId,severityText,severityNumber,body,traceId,spanId,attributes",
    );
    expect(csvOutcome.ended).toBe(true);
  });

  test("defers headers so pre-row QueryTimeoutException reaches next(err) cleanly", async () => {
    jest
      .spyOn(LogAggregationService, "streamExportLogs")
      .mockRejectedValue(new QueryTimeoutException("Timed out"));

    const outcome: StreamOutcome = await callExportRoute({ format: "json" });

    expect(outcome.thrownToNext).toBeInstanceOf(QueryTimeoutException);
    expect(outcome.chunks).toEqual([]);
    expect(outcome.statusCode).toBeUndefined();
    expect(outcome.ended).toBe(false);
  });

  test("mid-stream error after headers were written destroys stream without writing closing JSON bracket", async () => {
    jest
      .spyOn(LogAggregationService, "streamExportLogs")
      .mockImplementation(
        async (_request: unknown, onRow: (row: JSONObject) => void) => {
          onRow({ body: "partial" });
          throw new Error("ClickHouse stream aborted");
        },
      );

    const outcome: StreamOutcome = await callExportRoute({ format: "json" });

    expect(outcome.thrownToNext).toBeUndefined();
    expect(outcome.destroyed).toBe(true);
    expect(outcome.body).not.toContain("\n]");
  });

  test("aborts ClickHouse row iteration when the HTTP client disconnects mid-export", async () => {
    let disconnectClient: () => void = (): void => {};
    let rowsProcessed: number = 0;

    jest
      .spyOn(LogAggregationService, "streamExportLogs")
      .mockImplementation(
        async (_request: unknown, onRow: (row: JSONObject) => void) => {
          onRow({ body: "row-1" });
          rowsProcessed++;
          disconnectClient();
          onRow({ body: "row-2" });
          rowsProcessed++;
          return { columns: [], rowCount: rowsProcessed };
        },
      );

    const outcome: StreamOutcome = await callExportRoute(
      { format: "json" },
      {
        onResCreated: (_res: ExpressResponse, emitClose: () => void) => {
          disconnectClient = emitClose;
        },
      },
    );

    expect(outcome.thrownToNext).toBeUndefined();
    expect(rowsProcessed).toBe(1);
  });

  test("POST /telemetry/metrics/for-trace and /telemetry/profiles/trace-presence forward startTime and endTime", async () => {
    const metricsSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(MetricAggregationService, "getMetricsForTrace")
      .mockResolvedValue([]);
    const profilesSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ProfileAggregationService, "getTracePresence")
      .mockResolvedValue({ sampleCount: 0 });

    const runRoute: (uri: string, body: JSONObject) => Promise<void> = async (
      uri: string,
      body: JSONObject,
    ): Promise<void> => {
      const route: RecordedRoute = findRoute(uri);
      const req: ExpressRequest = {
        ...viewerRequest,
        body,
        params: {},
        query: {},
        headers: { "user-agent": "jest-agent" },
      } as unknown as ExpressRequest;
      const res: ExpressResponse = {} as ExpressResponse;

      for (let index: number = 1; index < route.handlers.length; index++) {
        let calledNext: boolean = false;
        const next: NextFunction = ((): void => {
          calledNext = true;
        }) as unknown as NextFunction;
        await route.handlers[index]!(req, res, next);
        if (!calledNext) {
          break;
        }
      }
    };

    const startIso: string = "2026-09-10T10:00:00.000Z";
    const endIso: string = "2026-09-10T10:05:00.000Z";

    await runRoute("/telemetry/metrics/for-trace", {
      traceId: "trace-1",
      startTime: startIso,
      endTime: endIso,
    });
    await runRoute("/telemetry/profiles/trace-presence", {
      traceId: "trace-1",
      startTime: startIso,
      endTime: endIso,
    });

    expect(metricsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        traceId: "trace-1",
        startTime: new Date(startIso),
        endTime: new Date(endIso),
      }),
    );
    expect(profilesSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        traceId: "trace-1",
        startTime: new Date(startIso),
        endTime: new Date(endIso),
      }),
    );
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledTimes(2);
  });
});
