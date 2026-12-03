import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * The ingest middleware's half of TelemetryIngestShedding (2026-11-27): a
 * project far ahead of the workers is answered 429 on its own, before its
 * body is read - the OTLP routes with the google.rpc.Status the
 * specification asks for, the others with JSON - while every other request
 * goes on to its budget and its route. Whom to refuse is mocked here
 * (TelemetryIngestShedding is tested on its own); what is under test is the
 * middleware around it. A route whose surface names no signal - Datadog,
 * Splunk HEC, Sentry - names the ones it may carry, and is refused when
 * every one of them is (TelemetryIngestRouteOptions, #12291).
 */

jest.mock("../../../Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      markUsed: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Telemetry/TelemetryIngestionBudget", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Telemetry/TelemetryIngestionBudget",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      admit: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Telemetry/TelemetryIngestShedding", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Telemetry/TelemetryIngestShedding",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      getRefusal: jest.fn(),
    },
  };
});

jest.mock(
  "../../../Server/Utils/Telemetry/TelemetryIngestRefusalRecorder",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../Server/Utils/Telemetry/TelemetryIngestRefusalRecorder",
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

import TelemetryIngest, {
  TelemetryIngestRouteOptions,
  TelemetryIngestShedAnswer,
} from "../../../Server/Middleware/TelemetryIngest";
import TelemetryIngestionKeyService from "../../../Server/Services/TelemetryIngestionKeyService";
import TelemetryIngestionBudget from "../../../Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestShedding from "../../../Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestRefusalRecorder from "../../../Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  RequestHandler,
} from "../../../Server/Utils/Express";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../Types/ObjectID";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "../../../Types/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionKeyPolicy from "../../../Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "../../../Types/Telemetry/TelemetryIngestionKeyType";
import TelemetryIngestSurface from "../../../Types/Telemetry/TelemetryIngestSurface";
import { TelemetryIngestRefusalReason } from "../../../Types/Telemetry/TelemetryIngestRefusal";

type MockFn = jest.Mock;

const PROJECT_ID: string = "863451e2-ca8c-4511-9e8b-322596eea195";
const KEY_ID: string = "5d3b0f1a-0000-4000-8000-000000000082";
const TOKEN: string = "5d3b0f1a-0000-4000-8000-000000000083";

const getRefusal: MockFn =
  TelemetryIngestShedding.getRefusal as unknown as MockFn;
const admit: MockFn = TelemetryIngestionBudget.admit as unknown as MockFn;

const policy: TelemetryIngestionKeyPolicy = {
  ingestionKeyId: new ObjectID(KEY_ID),
  projectId: new ObjectID(PROJECT_ID),
  keyType: TelemetryIngestionKeyType.Server,
  allowedOrigins: [],
  pinnedServiceName: null,
  isEnabled: true,
  expiresAt: null,
  requestsPerMinuteLimit: null,
  ingestionBudgets: null,
};

const shed: (signal: ProductType) => TelemetryIngestionBudgetRefusal = (
  signal: ProductType,
): TelemetryIngestionBudgetRefusal => {
  return {
    kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
    scope: TelemetryIngestionBudgetScope.Project,
    signal: signal as never,
    message:
      "OneUptime has not yet stored the metrics this project already sent: about 651,000 batches are waiting, and a project may have 10,000 waiting. Retry in 30 seconds.",
    retryAfterSeconds: 30,
    resetsAt: new Date("2026-11-27T22:00:30Z"),
  };
};

interface Sent {
  status: number | null;
  headers: Record<string, string>;
  body: unknown;
}

interface RunResult {
  next: MockFn;
  readBody: MockFn;
  sent: Sent;
}

interface RunData {
  headers?: Record<string, string>;
  body?: unknown;
  // What the route says of itself (TelemetryIngest.forSurface).
  options?: TelemetryIngestRouteOptions;
}

const run: (
  surface: TelemetryIngestSurface,
  data?: RunData,
) => Promise<RunResult> = async (
  surface: TelemetryIngestSurface,
  data?: RunData,
): Promise<RunResult> => {
  const req: ExpressRequest = {
    headers: { "x-oneuptime-token": TOKEN, ...(data?.headers || {}) },
    body: data?.body,
    id: "test-request-id",
  } as unknown as ExpressRequest;

  const sent: Sent = { status: null, headers: {}, body: undefined };
  const res: Record<string, unknown> = {
    headersSent: false,
    setHeader: (name: string, value: string): void => {
      sent.headers[name] = value;
    },
    status: (code: number): Record<string, unknown> => {
      sent.status = code;
      return res;
    },
    send: (body: unknown): Record<string, unknown> => {
      sent.body = body;
      return res;
    },
    json: (body: unknown): Record<string, unknown> => {
      sent.body = body;
      return res;
    },
  };
  const next: MockFn = jest.fn() as unknown as MockFn;
  const readBody: MockFn = jest.fn(
    (_req: unknown, _res: unknown, done: (err?: unknown) => void): void => {
      done();
    },
  ) as unknown as MockFn;

  await TelemetryIngest.forSurface(
    surface,
    readBody as unknown as RequestHandler,
    data?.options,
  )(req, res as unknown as ExpressResponse, next as unknown as NextFunction);

  return { next: next, readBody: readBody, sent: sent };
};

beforeEach(() => {
  jest.clearAllMocks();
  (
    TelemetryIngestionKeyService.getPolicyFromSecretKey as MockFn
  ).mockResolvedValue(policy as never);
  (TelemetryIngestionKeyService.markUsed as MockFn).mockResolvedValue(
    undefined as never,
  );
  admit.mockResolvedValue({ refusal: null, charge: null } as never);
  getRefusal.mockReturnValue(null);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a project far ahead of the workers", () => {
  test("OTLP metrics over protobuf: 429 with Retry-After and a google.rpc.Status, its body never read", async () => {
    getRefusal.mockReturnValue(shed(ProductType.Metrics));

    const result: RunResult = await run(TelemetryIngestSurface.OtelMetrics, {
      headers: { "content-type": "application/x-protobuf" },
    });

    expect(result.next).not.toHaveBeenCalled();
    expect(result.readBody).not.toHaveBeenCalled();
    expect(admit).not.toHaveBeenCalled();

    expect(result.sent.status).toBe(429);
    expect(result.sent.headers["Retry-After"]).toBe("30");
    expect(result.sent.headers["Content-Type"]).toBe("application/x-protobuf");
    expect(Buffer.isBuffer(result.sent.body)).toBe(true);
    expect((result.sent.body as Buffer).toString("utf8")).toContain(
      "about 651,000 batches are waiting",
    );

    // Asked for the key's project and the surface's signal.
    expect(getRefusal).toHaveBeenCalledTimes(1);
    const asked: Record<string, unknown> = getRefusal.mock
      .calls[0]![0] as Record<string, unknown>;
    expect((asked["projectId"] as ObjectID).toString()).toBe(PROJECT_ID);
    expect(asked["signal"]).toBe(ProductType.Metrics);

    /*
     * Counted against the key (#11440), under the signal's own surface and
     * a reason of the queue's own, so the project's pages say OneUptime
     * refused it while catching up. The key is not in use for it.
     */
    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledTimes(1);
    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledWith({
      projectId: policy.projectId,
      ingestionKeyId: policy.ingestionKeyId,
      reason: TelemetryIngestRefusalReason.QueueBacklogged,
      surface: TelemetryIngestSurface.OtelMetrics,
    });
    expect(TelemetryIngestionKeyService.markUsed).not.toHaveBeenCalled();
  });

  test("the queue nearly full for everyone is counted under a reason of its own", async () => {
    getRefusal.mockReturnValue({
      ...shed(ProductType.Traces),
      kind: TelemetryIngestionBudgetRefusalKind.QueueFull,
    });

    const result: RunResult = await run(TelemetryIngestSurface.OtelTraces, {
      headers: { "content-type": "application/json" },
    });

    // Retryable, as a backlog is.
    expect(result.sent.status).toBe(429);
    expect(result.sent.headers["Retry-After"]).toBe("30");
    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledWith({
      projectId: policy.projectId,
      ingestionKeyId: policy.ingestionKeyId,
      reason: TelemetryIngestRefusalReason.QueueFull,
      surface: TelemetryIngestSurface.OtelTraces,
    });
  });

  test.each([
    [TelemetryIngestSurface.Syslog, TelemetryIngestSurface.OtelLogs],
    [TelemetryIngestSurface.Fluent, TelemetryIngestSurface.OtelLogs],
    [TelemetryIngestSurface.Loki, TelemetryIngestSurface.OtelLogs],
    [
      TelemetryIngestSurface.PrometheusRemoteWrite,
      TelemetryIngestSurface.OtelMetrics,
    ],
    [TelemetryIngestSurface.Pyroscope, TelemetryIngestSurface.OtelProfiles],
    [
      TelemetryIngestSurface.SecurityEvents,
      TelemetryIngestSurface.SecurityEvents,
    ],
  ])(
    "a refusal on %s is counted under its signal's own surface, %s",
    async (
      surface: TelemetryIngestSurface,
      countedUnder: TelemetryIngestSurface,
    ) => {
      getRefusal.mockReturnValue(shed(ProductType.Logs));

      await run(surface);

      expect(
        (
          (TelemetryIngestRefusalRecorder.record as unknown as MockFn).mock
            .calls[0]![0] as Record<string, unknown>
        )["surface"],
      ).toBe(countedUnder);
    },
  );

  test("OTLP over JSON: 429 with the Status as JSON", async () => {
    getRefusal.mockReturnValue(shed(ProductType.Logs));

    const result: RunResult = await run(TelemetryIngestSurface.OtelLogs, {
      headers: { "content-type": "application/json" },
    });

    expect(result.sent.status).toBe(429);
    expect(result.sent.headers["Retry-After"]).toBe("30");
    expect(result.sent.body).toEqual({
      code: 8,
      message: shed(ProductType.Logs).message,
    });
  });

  test("Fluent: 429 with the JSON its other refusals use", async () => {
    getRefusal.mockReturnValue(shed(ProductType.Logs));

    const result: RunResult = await run(TelemetryIngestSurface.Fluent);

    expect(result.next).not.toHaveBeenCalled();
    expect(result.sent.status).toBe(429);
    expect(result.sent.headers["Retry-After"]).toBe("30");
    expect(result.sent.body).toEqual({
      error: "queue-backlogged",
      message: shed(ProductType.Logs).message,
      resetsAt: "2026-11-27T22:00:30.000Z",
      retryAfterSeconds: 30,
    });
  });

  test.each([
    [TelemetryIngestSurface.OtelTraces, ProductType.Traces],
    [TelemetryIngestSurface.OtelLogs, ProductType.Logs],
    [TelemetryIngestSurface.OtelMetrics, ProductType.Metrics],
    [TelemetryIngestSurface.OtelProfiles, ProductType.Profiles],
    [TelemetryIngestSurface.Syslog, ProductType.Logs],
    [TelemetryIngestSurface.VercelLogDrain, ProductType.Logs],
    [TelemetryIngestSurface.Pyroscope, ProductType.Profiles],
    [TelemetryIngestSurface.SecurityEvents, ProductType.SecurityEvents],
    [TelemetryIngestSurface.PrometheusRemoteWrite, ProductType.Metrics],
    [TelemetryIngestSurface.Loki, ProductType.Logs],
  ])(
    "%s is asked about its %s",
    async (surface: TelemetryIngestSurface, signal: ProductType) => {
      await run(surface);

      expect(
        (getRefusal.mock.calls[0]![0] as Record<string, unknown>)["signal"],
      ).toBe(signal);
    },
  );
});

type RefusalOf = (asked: {
  signal: ProductType;
}) => TelemetryIngestionBudgetRefusal | null;

// Each signal refused with words of its own, to tell which answered.
const shedEach: (signals: ReadonlyArray<ProductType>) => RefusalOf = (
  signals: ReadonlyArray<ProductType>,
): RefusalOf => {
  return (asked: {
    signal: ProductType;
  }): TelemetryIngestionBudgetRefusal | null => {
    if (!signals.includes(asked.signal)) {
      return null;
    }

    return {
      ...shed(asked.signal),
      message: `OneUptime has not yet stored the ${asked.signal} this project already sent. Retry in 30 seconds.`,
    };
  };
};

const askedSignals: () => Array<unknown> = (): Array<unknown> => {
  return getRefusal.mock.calls.map((call: Array<unknown>): unknown => {
    return (call[0] as Record<string, unknown>)["signal"];
  });
};

describe("a route that names the signals it may carry (#12291)", () => {
  test.each([
    [ProductType.Logs, TelemetryIngestSurface.OtelLogs],
    [ProductType.Metrics, TelemetryIngestSurface.OtelMetrics],
    [ProductType.Traces, TelemetryIngestSurface.OtelTraces],
  ])(
    "a Datadog route carrying %s: 429 with Retry-After and the guard's JSON, its body never read, counted under %s",
    async (signal: ProductType, countedUnder: TelemetryIngestSurface) => {
      getRefusal.mockImplementation(shedEach([signal]) as never);

      const result: RunResult = await run(TelemetryIngestSurface.Datadog, {
        options: { sheddingSignals: [signal as never] },
      });

      expect(result.next).not.toHaveBeenCalled();
      expect(result.readBody).not.toHaveBeenCalled();
      expect(admit).not.toHaveBeenCalled();
      expect(askedSignals()).toEqual([signal]);

      expect(result.sent.status).toBe(429);
      expect(result.sent.headers["Retry-After"]).toBe("30");
      expect(result.sent.body).toEqual({
        error: "queue-backlogged",
        message: `OneUptime has not yet stored the ${signal} this project already sent. Retry in 30 seconds.`,
        resetsAt: "2026-11-27T22:00:30.000Z",
        retryAfterSeconds: 30,
      });

      expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledTimes(1);
      expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledWith({
        projectId: policy.projectId,
        ingestionKeyId: policy.ingestionKeyId,
        reason: TelemetryIngestRefusalReason.QueueBacklogged,
        surface: countedUnder,
      });
      expect(TelemetryIngestionKeyService.markUsed).not.toHaveBeenCalled();
    },
  );

  test("a Datadog route whose signal is taken goes on while the others are refused", async () => {
    getRefusal.mockImplementation(
      shedEach([ProductType.Logs, ProductType.Traces]) as never,
    );

    const result: RunResult = await run(TelemetryIngestSurface.Datadog, {
      options: { sheddingSignals: [ProductType.Metrics] },
      body: Buffer.alloc(1),
    });

    expect(askedSignals()).toEqual([ProductType.Metrics]);
    expect(result.readBody).toHaveBeenCalledTimes(1);
    // Its budget is not asked at the door: each part is counted as it is queued.
    expect(admit).not.toHaveBeenCalled();
    expect(result.next).toHaveBeenCalledWith();
    expect(result.sent.status).toBeNull();
    expect(TelemetryIngestRefusalRecorder.record).not.toHaveBeenCalled();
  });

  test("a route that may carry several is refused when every one is: the first one's refusal, counted under it", async () => {
    getRefusal.mockImplementation(
      shedEach([
        ProductType.Traces,
        ProductType.Logs,
        ProductType.Profiles,
      ]) as never,
    );

    const result: RunResult = await run(TelemetryIngestSurface.Sentry, {
      options: {
        sheddingSignals: [
          ProductType.Traces,
          ProductType.Logs,
          ProductType.Profiles,
        ],
      },
    });

    expect(askedSignals()).toEqual([
      ProductType.Traces,
      ProductType.Logs,
      ProductType.Profiles,
    ]);
    expect(result.readBody).not.toHaveBeenCalled();
    expect(result.next).not.toHaveBeenCalled();
    expect(result.sent.status).toBe(429);
    expect(result.sent.headers["Retry-After"]).toBe("30");
    expect((result.sent.body as Record<string, unknown>)["message"]).toBe(
      `OneUptime has not yet stored the ${ProductType.Traces} this project already sent. Retry in 30 seconds.`,
    );

    // Counted once, under the first signal, as the route's own metrics count it.
    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledTimes(1);
    expect(
      (
        (TelemetryIngestRefusalRecorder.record as unknown as MockFn).mock
          .calls[0]![0] as Record<string, unknown>
      )["surface"],
    ).toBe(TelemetryIngestSurface.OtelTraces);
  });

  test.each([[[ProductType.Logs]], [[ProductType.Metrics]], [[]]])(
    "a route that may carry logs and metrics, with %j refused, is read and goes on: what it holds is asked about as it is queued",
    async (refused: Array<ProductType>) => {
      getRefusal.mockImplementation(shedEach(refused) as never);

      const result: RunResult = await run(TelemetryIngestSurface.SplunkHec, {
        options: { sheddingSignals: [ProductType.Logs, ProductType.Metrics] },
        body: Buffer.alloc(1),
      });

      expect(result.readBody).toHaveBeenCalledTimes(1);
      expect(admit).not.toHaveBeenCalled();
      expect(result.next).toHaveBeenCalledWith();
      expect(result.sent.status).toBeNull();
      expect(TelemetryIngestRefusalRecorder.record).not.toHaveBeenCalled();
    },
  );

  test("asks no further once a signal is taken", async () => {
    const result: RunResult = await run(TelemetryIngestSurface.SplunkHec, {
      options: { sheddingSignals: [ProductType.Logs, ProductType.Metrics] },
    });

    expect(askedSignals()).toEqual([ProductType.Logs]);
    expect(result.next).toHaveBeenCalledWith();
  });

  test("the queue nearly full for everyone refuses a route of several too, under its own reason", async () => {
    getRefusal.mockImplementation(((asked: {
      signal: ProductType;
    }): TelemetryIngestionBudgetRefusal => {
      return {
        ...shed(asked.signal),
        kind: TelemetryIngestionBudgetRefusalKind.QueueFull,
      };
    }) as never);

    const result: RunResult = await run(TelemetryIngestSurface.SplunkHec, {
      options: { sheddingSignals: [ProductType.Logs, ProductType.Metrics] },
    });

    expect(result.readBody).not.toHaveBeenCalled();
    expect(result.sent.status).toBe(429);
    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledWith({
      projectId: policy.projectId,
      ingestionKeyId: policy.ingestionKeyId,
      reason: TelemetryIngestRefusalReason.QueueFull,
      surface: TelemetryIngestSurface.OtelLogs,
    });
  });

  test("a route's own answer replaces the guard's: given the request, the response and the refusal", async () => {
    getRefusal.mockImplementation(shedEach([ProductType.Logs]) as never);

    const answerShed: MockFn = jest.fn(
      (data: {
        req: ExpressRequest;
        res: ExpressResponse;
        refusal: TelemetryIngestionBudgetRefusal;
      }): void => {
        data.res.status(503).json({ text: "Server is busy", code: 9 });
      },
    ) as unknown as MockFn;

    const result: RunResult = await run(TelemetryIngestSurface.SplunkHec, {
      options: {
        sheddingSignals: [ProductType.Logs],
        answerShed: answerShed as unknown as TelemetryIngestShedAnswer,
      },
    });

    expect(answerShed).toHaveBeenCalledTimes(1);
    const given: {
      req: ExpressRequest;
      res: ExpressResponse;
      refusal: TelemetryIngestionBudgetRefusal;
    } = answerShed.mock.calls[0]![0] as {
      req: ExpressRequest;
      res: ExpressResponse;
      refusal: TelemetryIngestionBudgetRefusal;
    };
    expect(given.refusal.signal).toBe(ProductType.Logs);
    expect(given.refusal.retryAfterSeconds).toBe(30);
    expect(given.req.headers["x-oneuptime-token"]).toBe(TOKEN);

    // Only the route's answer: no Retry-After of the guard's, no JSON of its.
    expect(result.sent.status).toBe(503);
    expect(result.sent.body).toEqual({ text: "Server is busy", code: 9 });
    expect(result.sent.headers["Retry-After"]).toBeUndefined();
    expect(result.readBody).not.toHaveBeenCalled();
    expect(result.next).not.toHaveBeenCalled();

    // Counted as every refusal is.
    expect(TelemetryIngestRefusalRecorder.record).toHaveBeenCalledTimes(1);
  });

  test("a route's own answer is not used while it is taken", async () => {
    const answerShed: MockFn = jest.fn() as unknown as MockFn;

    const result: RunResult = await run(TelemetryIngestSurface.SplunkHec, {
      options: {
        sheddingSignals: [ProductType.Logs],
        answerShed: answerShed as unknown as TelemetryIngestShedAnswer,
      },
    });

    expect(answerShed).not.toHaveBeenCalled();
    expect(result.next).toHaveBeenCalledWith();
  });

  test("a route's own answer serves a surface that names its signal too", async () => {
    getRefusal.mockImplementation(shedEach([ProductType.Metrics]) as never);

    const answerShed: MockFn = jest.fn() as unknown as MockFn;

    await run(TelemetryIngestSurface.PrometheusRemoteWrite, {
      options: {
        answerShed: answerShed as unknown as TelemetryIngestShedAnswer,
      },
    });

    // Asked about the surface's own signal.
    expect(askedSignals()).toEqual([ProductType.Metrics]);
    expect(answerShed).toHaveBeenCalledTimes(1);
  });

  test.each([
    TelemetryIngestSurface.Datadog,
    TelemetryIngestSurface.SplunkHec,
    TelemetryIngestSurface.Sentry,
  ])(
    "%s, naming no signal, is never asked: its route says what it carries",
    async (surface: TelemetryIngestSurface) => {
      getRefusal.mockImplementation(
        shedEach([
          ProductType.Logs,
          ProductType.Metrics,
          ProductType.Traces,
          ProductType.Profiles,
        ]) as never,
      );

      const result: RunResult = await run(surface);

      expect(getRefusal).not.toHaveBeenCalled();
      expect(result.next).toHaveBeenCalledWith();
    },
  );
});

describe("everyone else", () => {
  test("a project that is not refused goes on to its budget, its body and its route", async () => {
    const result: RunResult = await run(TelemetryIngestSurface.OtelMetrics, {
      body: Buffer.alloc(1),
    });

    expect(getRefusal).toHaveBeenCalledTimes(1);
    expect(result.readBody).toHaveBeenCalledTimes(1);
    expect(admit).toHaveBeenCalledTimes(1);
    expect(result.next).toHaveBeenCalledWith();
    expect(result.sent.status).toBeNull();
    // Nothing refused, nothing counted.
    expect(TelemetryIngestRefusalRecorder.record).not.toHaveBeenCalled();
  });

  test.each([
    TelemetryIngestSurface.SessionReplay,
    TelemetryIngestSurface.SourceMap,
    TelemetryIngestSurface.KubernetesCost,
    TelemetryIngestSurface.ChangeEvents,
  ])(
    "%s carries no signal of the queue's and is never asked",
    async (surface: TelemetryIngestSurface) => {
      const result: RunResult = await run(surface);

      expect(getRefusal).not.toHaveBeenCalled();
      expect(result.next).toHaveBeenCalledWith();
    },
  );
});
