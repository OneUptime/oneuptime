import FluentLogsIngestService from "../../FeatureSet/Telemetry/Services/FluentLogsIngestService";
import SyslogIngestService from "../../FeatureSet/Telemetry/Services/SyslogIngestService";
import FluentLogsQueueService from "../../FeatureSet/Telemetry/Services/Queue/FluentLogsQueueService";
import SyslogQueueService from "../../FeatureSet/Telemetry/Services/Queue/SyslogQueueService";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { TelemetryIngestShedError } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestAttribution from "Common/Server/Utils/Telemetry/TelemetryIngestAttribution";
import Response from "Common/Server/Utils/Response";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {},
    QueueName: { Telemetry: "Telemetry" },
  };
});

interface MockExpressRes {
  headersSent: boolean;
  headers: Record<string, string>;
  statusCode: number | null;
  jsonBody: unknown;
  setHeader: jest.Mock;
  status: jest.Mock;
  json: jest.Mock;
}

function makeRes(): MockExpressRes {
  const res: MockExpressRes = {
    headersSent: false,
    headers: {},
    statusCode: null,
    jsonBody: undefined,
    setHeader: jest.fn((name: string, value: string) => {
      res.headers[name] = value;
    }),
    status: jest.fn((code: number) => {
      res.statusCode = code;
      return res;
    }),
    json: jest.fn((body: unknown) => {
      res.jsonBody = body;
      res.headersSent = true;
      return res;
    }),
  };

  return res;
}

function makeShedError(
  kind: TelemetryIngestionBudgetRefusalKind = TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
  retryAfterSeconds: number = 30,
): TelemetryIngestShedError {
  const refusal: TelemetryIngestionBudgetRefusal = {
    kind,
    scope: TelemetryIngestionBudgetScope.Project,
    signal: ProductType.Logs,
    message: `Telemetry logs queue backlogged; retry in ${retryAfterSeconds} seconds.`,
    retryAfterSeconds,
    resetsAt: new Date("2026-12-02T12:00:30.000Z"),
  };

  return new TelemetryIngestShedError(refusal);
}

beforeEach(() => {
  jest.clearAllMocks();
  jest
    .spyOn(TelemetryIngestAttribution, "getRequestBytesToShare")
    .mockResolvedValue(undefined);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("FluentLogsIngestService and SyslogIngestService preserve 429 + Retry-After on TelemetryIngestShedError (#12030)", () => {
  test("FluentLogsIngestService responds 429 with Retry-After on TelemetryIngestShedError", async () => {
    const shedError: TelemetryIngestShedError = makeShedError(
      TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
      45,
    );
    jest
      .spyOn(FluentLogsQueueService, "addFluentLogIngestJob")
      .mockRejectedValue(shedError);
    const sendCustomSpy: jest.SpyInstance = jest.spyOn(
      Response,
      "sendCustomResponse",
    );
    const sendEmptySpy: jest.SpyInstance = jest.spyOn(
      Response,
      "sendEmptySuccessResponse",
    );

    const req: TelemetryRequest = {
      projectId: ObjectID.generate(),
      headers: { "content-type": "application/json" },
      body: [{ message: "hello from fluent" }],
    } as unknown as TelemetryRequest;
    const res: MockExpressRes = makeRes();
    const next: jest.Mock = jest.fn();

    await FluentLogsIngestService.ingestFluentLogs(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      next as unknown as NextFunction,
    );

    expect(next).not.toHaveBeenCalled();
    expect(sendCustomSpy).not.toHaveBeenCalled();
    expect(sendEmptySpy).not.toHaveBeenCalled();
    expect(res.statusCode).toBe(429);
    expect(res.headers["Retry-After"]).toBe("45");
    expect(res.jsonBody).toEqual({
      error: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
      message: shedError.refusal.message,
      resetsAt: shedError.refusal.resetsAt.toISOString(),
      retryAfterSeconds: 45,
    });
  });

  test("FluentLogsIngestService still responds 503 on generic queue errors", async () => {
    jest
      .spyOn(FluentLogsQueueService, "addFluentLogIngestJob")
      .mockRejectedValue(new Error("Redis unreachable"));
    const sendCustomSpy: jest.SpyInstance = jest
      .spyOn(Response, "sendCustomResponse")
      .mockImplementation(() => {
        return undefined;
      });

    const req: TelemetryRequest = {
      projectId: ObjectID.generate(),
      headers: { "content-type": "application/json" },
      body: [{ message: "hello from fluent" }],
    } as unknown as TelemetryRequest;
    const res: MockExpressRes = makeRes();
    const next: jest.Mock = jest.fn();

    await FluentLogsIngestService.ingestFluentLogs(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      next as unknown as NextFunction,
    );

    expect(next).not.toHaveBeenCalled();
    expect(sendCustomSpy).toHaveBeenCalledWith(
      req,
      res,
      503,
      { message: "Telemetry queue unavailable. Please retry." },
      // When to send it again (QueueUnavailable, #12923).
      { "Retry-After": "5" },
    );
  });

  test("SyslogIngestService responds 429 with Retry-After on TelemetryIngestShedError", async () => {
    const shedError: TelemetryIngestShedError = makeShedError(
      TelemetryIngestionBudgetRefusalKind.QueueFull,
      60,
    );
    jest
      .spyOn(SyslogQueueService, "addSyslogIngestJob")
      .mockRejectedValue(shedError);
    const sendCustomSpy: jest.SpyInstance = jest.spyOn(
      Response,
      "sendCustomResponse",
    );
    const sendEmptySpy: jest.SpyInstance = jest.spyOn(
      Response,
      "sendEmptySuccessResponse",
    );

    const req: TelemetryRequest = {
      projectId: ObjectID.generate(),
      headers: { "content-type": "application/json" },
      body: {
        messages: ["<134>Oct 11 22:14:15 host app: syslog line"],
      },
    } as unknown as TelemetryRequest;
    const res: MockExpressRes = makeRes();
    const next: jest.Mock = jest.fn();

    await SyslogIngestService.ingestSyslog(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      next as unknown as NextFunction,
    );

    expect(next).not.toHaveBeenCalled();
    expect(sendCustomSpy).not.toHaveBeenCalled();
    expect(sendEmptySpy).not.toHaveBeenCalled();
    expect(res.statusCode).toBe(429);
    expect(res.headers["Retry-After"]).toBe("60");
    expect(res.jsonBody).toEqual({
      error: TelemetryIngestionBudgetRefusalKind.QueueFull,
      message: shedError.refusal.message,
      resetsAt: shedError.refusal.resetsAt.toISOString(),
      retryAfterSeconds: 60,
    });
  });

  test("SyslogIngestService still responds 503 on generic queue errors", async () => {
    jest
      .spyOn(SyslogQueueService, "addSyslogIngestJob")
      .mockRejectedValue(new Error("Valkey timeout"));
    const sendCustomSpy: jest.SpyInstance = jest
      .spyOn(Response, "sendCustomResponse")
      .mockImplementation(() => {
        return undefined;
      });

    const req: TelemetryRequest = {
      projectId: ObjectID.generate(),
      headers: { "content-type": "application/json" },
      body: {
        messages: ["<134>Oct 11 22:14:15 host app: syslog line"],
      },
    } as unknown as TelemetryRequest;
    const res: MockExpressRes = makeRes();
    const next: jest.Mock = jest.fn();

    await SyslogIngestService.ingestSyslog(
      req as unknown as ExpressRequest,
      res as unknown as ExpressResponse,
      next as unknown as NextFunction,
    );

    expect(next).not.toHaveBeenCalled();
    expect(sendCustomSpy).toHaveBeenCalledWith(
      req,
      res,
      503,
      { message: "Telemetry queue unavailable. Please retry." },
      // When to send it again (QueueUnavailable, #12923).
      { "Retry-After": "5" },
    );
  });
});
