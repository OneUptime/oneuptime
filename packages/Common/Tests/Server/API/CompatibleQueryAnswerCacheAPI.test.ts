import type {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";

type RouteHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type RecordedRoute = {
  method: string;
  uri: string;
  handlers: Array<RouteHandler>;
};

const recordedRoutes: Array<RecordedRoute> = [];

jest.mock("../../../Server/Utils/Express", () => {
  const record: (method: string) => (...args: Array<unknown>) => void = (
    method: string,
  ) => {
    return (...args: Array<unknown>): void => {
      recordedRoutes.push({
        method,
        uri: args[0] as string,
        handlers: args.slice(1) as Array<RouteHandler>,
      });
    };
  };
  return {
    getRouter: () => {
      return {
        get: jest.fn().mockImplementation(record("GET")),
        post: jest.fn().mockImplementation(record("POST")),
      };
    },
  };
});

jest.mock("../../../Server/Middleware/UserAuthorization", () => {
  return {
    getUserMiddleware: jest.fn(),
    requireUserAuthentication: jest.fn(),
    requirePermission: jest.fn().mockImplementation(() => {
      return jest.fn();
    }),
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendJsonObjectResponse: jest.fn(),
    sendCustomResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
  };
});

import { PROMETHEUS_API_PATH } from "../../../Server/API/PrometheusAPI";
import { LOKI_API_PATH } from "../../../Server/API/LokiAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import LogService from "../../../Server/Services/LogService";
import MetricService from "../../../Server/Services/MetricService";
import MetricTypeService from "../../../Server/Services/MetricTypeService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import LogQLClickhouseSource from "../../../Server/Utils/LogQL/LogQLClickhouseSource";
import {
  LokiCountingSource,
  runLokiRangeQuery,
} from "../../../Server/Utils/LogQL/LokiHttpApi";
import PromQLMetricSeriesSource from "../../../Server/Utils/PromQL/PromQLMetricSeriesSource";
import {
  runPrometheusInstantQuery,
  runPrometheusRangeQuery,
} from "../../../Server/Utils/PromQL/PrometheusHttpApi";
import Response from "../../../Server/Utils/Response";
import SingleFlight from "../../../Server/Utils/SingleFlight";
import TelemetryReadAccess from "../../../Server/Utils/Telemetry/TelemetryReadAccess";
import { TelemetryServiceFilter } from "../../../Server/Utils/Telemetry/TelemetryReadScope";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import LogQLEngine from "../../../Utils/LogQL/LogQLEngine";
import PromQLEngine from "../../../Utils/PromQL/PromQLEngine";

/*
 * The Prometheus- and Loki-compatible query APIs keep their answers
 * (#12266). Grafana asks query and query_range for every panel of every
 * open dashboard, on every refresh, for every viewer, and each answer read
 * ClickHouse - and a PromQL one was evaluated in Node, seconds of CPU for
 * an hour of a few hundred series. These pin, end to end through each
 * route with ClickHouse in a test double and Redis an in-memory map (as
 * GlobalCache's own code writes and reads it):
 *
 *   - two identical requests read ClickHouse once; the first answers as
 *     the query always did, and the second is that answer;
 *   - a window that ends now is shared within its slot and read again in
 *     the next; any other window is kept for exactly what was asked, to
 *     the millisecond, or to the nanosecond a Loki window names;
 *   - callers who may read different services, other projects, other
 *     routes, queries and steps never share an answer;
 *   - a mistake, a failed read and Loki's log lines are never kept;
 *   - concurrent identical requests share one read, even without Redis.
 */

const PROJECT: ObjectID = new ObjectID("5a6d3b1c-7f8e-4a2b-9c0d-1e2f3a4b5c6d");
const OTHER_PROJECT: ObjectID = new ObjectID(
  "6b7e4c2d-8091-4b3c-8d1e-2f3a4b5c6d7e",
);
const SERVICE_A: ObjectID = new ObjectID(
  "0f1e2d3c-4b5a-4968-8776-655443322110",
);
const SERVICE_B: ObjectID = new ObjectID(
  "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
);

// On every slot's boundary: a multiple of five minutes.
const NOW_MS: number = 1_800_000_000_000;
const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;

interface Caller {
  projectId: ObjectID;
  serviceFilter: TelemetryServiceFilter;
}

const VIEWER: Caller = {
  projectId: PROJECT,
  serviceFilter: { serviceIds: [SERVICE_A] },
};

// --- The routes -------------------------------------------------------------

const findRoute: (method: string, uri: string) => RecordedRoute = (
  method: string,
  uri: string,
): RecordedRoute => {
  const route: RecordedRoute | undefined = recordedRoutes.find(
    (candidate: RecordedRoute): boolean => {
      return candidate.method === method && candidate.uri === uri;
    },
  );

  if (!route) {
    throw new Error(`Route not registered: ${method} ${uri}`);
  }

  return route;
};

const call: (data: {
  uri: string;
  method?: string;
  query?: Record<string, unknown>;
  body?: Record<string, unknown>;
  caller?: Caller;
}) => Promise<{ next: Mock<(error?: unknown) => void> }> = async (data: {
  uri: string;
  method?: string;
  query?: Record<string, unknown>;
  body?: Record<string, unknown>;
  caller?: Caller;
}): Promise<{ next: Mock<(error?: unknown) => void> }> => {
  const route: RecordedRoute = findRoute(data.method || "GET", data.uri);
  const handler: RouteHandler = route.handlers[route.handlers.length - 1]!;
  const next: Mock<(error?: unknown) => void> =
    jest.fn<(error?: unknown) => void>();

  await handler(
    {
      params: {},
      query: data.query || {},
      body: data.body || {},
      headers: {},
      caller: data.caller || VIEWER,
    } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  return { next };
};

// Every JSON answer sent, in order.
const jsonAnswers: () => Array<JSONObject> = (): Array<JSONObject> => {
  return (
    (Response.sendJsonObjectResponse as unknown as Mock<() => void>).mock
      .calls as Array<Array<unknown>>
  ).map((sent: Array<unknown>): JSONObject => {
    return sent[2] as JSONObject;
  });
};

const lastJson: () => JSONObject = (): JSONObject => {
  const answers: Array<JSONObject> = jsonAnswers();
  return answers[answers.length - 1]!;
};

// Every plain-text answer sent (Loki's errors), in order.
const textAnswers: () => Array<{
  statusCode: number;
  text: string;
}> = (): Array<{ statusCode: number; text: string }> => {
  return (
    (Response.sendCustomResponse as unknown as Mock<() => void>).mock
      .calls as Array<Array<unknown>>
  ).map((sent: Array<unknown>): { statusCode: number; text: string } => {
    return { statusCode: sent[2] as number, text: sent[3] as string };
  });
};

// --- ClickHouse -------------------------------------------------------------

const metricReads: Array<Statement> = [];
const logReads: Array<Statement> = [];

// Where the counter's ten minutes of points end: ten minutes before now by default.
let metricPointsEndMs: number = NOW_MS;
let metricAttributes: JSONObject = { "resource.service.name": "checkout" };

// A counter that grows by 60 a minute, for the ten minutes before metricPointsEndMs.
const counterRows: () => Array<JSONObject> = (): Array<JSONObject> => {
  const rows: Array<JSONObject> = [];

  for (let minute: number = 9; minute >= 0; minute--) {
    rows.push({
      name: "http_requests",
      metricPointType: "Sum",
      aggregationTemporality: "Cumulative",
      attributes: metricAttributes,
      timestampMs: String(metricPointsEndMs - minute * MINUTE),
      value: (10 - minute) * 60,
    });
  }

  return rows;
};

// Counted logs, as the bucket statement answers: a few in each bucket.
const bucketRows: () => Array<JSONObject> = (): Array<JSONObject> => {
  const rows: Array<JSONObject> = [];

  for (let bucket: number = 1; bucket <= 6; bucket++) {
    rows.push({
      bucket,
      lines: bucket,
      bytes: 40 * bucket,
      attributes: { "resource.service.name": "checkout" },
      severityNumber: 17,
      severityText: "ERROR",
    });
  }

  return rows;
};

const NS: bigint = BigInt(1000000000);
const T0_S: number = 1763632800;

// A time in the past, in nanoseconds, a little past the second.
const at: (seconds: number) => string = (seconds: number): string => {
  return (BigInt(T0_S + seconds) * NS + BigInt(123)).toString();
};

const lineRows: () => Array<JSONObject> = (): Array<JSONObject> => {
  return [20, 10].map((seconds: number): JSONObject => {
    return {
      timeNs: at(seconds),
      body: `POST /pay 50${seconds / 10}`,
      severityText: "ERROR",
      severityNumber: 17,
      attributes: { "resource.service.name": "checkout" },
    };
  });
};

const readAnswer: (rows: Array<JSONObject>) => never = (
  rows: Array<JSONObject>,
): never => {
  return {
    json: async (): Promise<{ data: Array<JSONObject> }> => {
      return { data: rows };
    },
  } as never;
};

// --- Redis ------------------------------------------------------------------

// What GlobalCache keeps, as the text Redis would hold, read and written by GlobalCache's own code.
const kept: Map<string, { value: string; expiresInSeconds?: number }> = new Map<
  string,
  { value: string; expiresInSeconds?: number }
>();

const keepInMemory: () => void = (): void => {
  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        return kept.get(`${namespace}|${key}`)?.value ?? null;
      },
    );
  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options: { expiresInSeconds?: number | undefined },
      ): Promise<void> => {
        kept.set(`${namespace}|${key}`, {
          value,
          ...(options?.expiresInSeconds !== undefined
            ? { expiresInSeconds: options.expiresInSeconds }
            : {}),
        });
      },
    );
};

const keptNamespaces: () => Array<string> = (): Array<string> => {
  return Array.from(kept.keys()).map((key: string): string => {
    return key.split("|")[0]!;
  });
};

const withoutRedis: () => void = (): void => {
  jest
    .spyOn(GlobalCache, "getString")
    .mockRejectedValue(new DatabaseNotConnectedException());
  jest
    .spyOn(GlobalCache, "setString")
    .mockRejectedValue(new DatabaseNotConnectedException());
};

const nowIs: (nowMs: number) => void = (nowMs: number): void => {
  jest.spyOn(Date, "now").mockReturnValue(nowMs);
};

beforeEach(() => {
  metricReads.length = 0;
  logReads.length = 0;
  kept.clear();
  SingleFlight.clear();
  metricPointsEndMs = NOW_MS;
  metricAttributes = { "resource.service.name": "checkout" };

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation(async (req: ExpressRequest): Promise<never> => {
      const caller: Caller = (req as unknown as { caller: Caller }).caller;
      return {
        tenantId: caller.projectId,
        caller,
      } as never;
    });
  jest
    .spyOn(TelemetryReadAccess, "getServiceFilter")
    .mockImplementation(
      async (data: { props: unknown }): Promise<TelemetryServiceFilter> => {
        return (data.props as { caller: Caller }).caller.serviceFilter;
      },
    );
  jest
    .spyOn(MetricTypeService, "findBy")
    .mockResolvedValue([{ name: "http_requests" } as MetricType] as never);
  jest
    .spyOn(MetricService, "executeQuery")
    .mockImplementation(
      async (statement: Statement | string): Promise<never> => {
        metricReads.push(statement as Statement);
        return readAnswer(counterRows());
      },
    );
  jest
    .spyOn(LogService, "executeQuery")
    .mockImplementation(
      async (statement: Statement | string): Promise<never> => {
        logReads.push(statement as Statement);
        return readAnswer(
          (statement as Statement).query.includes("AS lines")
            ? bucketRows()
            : lineRows(),
        );
      },
    );

  keepInMemory();
});

afterEach(() => {
  jest.restoreAllMocks();
  (Response.sendJsonObjectResponse as unknown as Mock<() => void>).mockClear();
  (Response.sendCustomResponse as unknown as Mock<() => void>).mockClear();
});

// --- Prometheus -------------------------------------------------------------

const QUERY_RANGE: string = `${PROMETHEUS_API_PATH}/query_range`;
const QUERY: string = `${PROMETHEUS_API_PATH}/query`;
const RATE: string = "sum by (job) (rate(http_requests_total[5m]))";

// An hour's range query ending `endMs`, at a 15 second step, in Unix seconds.
const hourTo: (endMs: number) => Record<string, unknown> = (
  endMs: number,
): Record<string, unknown> => {
  return {
    query: RATE,
    start: String((endMs - HOUR) / 1000),
    end: String(endMs / 1000),
    step: "15",
  };
};

// The same window, long past: 2026-11-20.
const PAST_END_MS: number = T0_S * 1000 + HOUR;

describe("Prometheus query and query_range keep their answers (#12266)", () => {
  beforeEach(() => {
    metricPointsEndMs = PAST_END_MS;
  });

  test("two identical range queries of a past window read ClickHouse once: the first answers as the query always did, the second is that answer", async () => {
    nowIs(NOW_MS);
    await call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS) });
    await call({
      uri: QUERY_RANGE,
      method: "POST",
      body: hourTo(PAST_END_MS),
    });

    expect(metricReads).toHaveLength(1);

    const [first, second] = jsonAnswers();
    const data: JSONObject = first!["data"] as JSONObject;

    expect(first!["status"]).toBe("success");
    expect(data["resultType"]).toBe("matrix");
    expect((data["result"] as Array<JSONObject>).length).toBeGreaterThan(0);
    expect(JSON.stringify(second)).toBe(JSON.stringify(first));

    // The answer the query worked out before it was kept, byte for byte.
    const asked: JSONObject = await runPrometheusRangeQuery({
      engine: new PromQLEngine(
        new PromQLMetricSeriesSource({
          projectId: PROJECT,
          serviceFilter: VIEWER.serviceFilter,
        }),
        { timeoutMs: 30000 },
      ),
      params: hourTo(PAST_END_MS),
    });

    expect(JSON.stringify(first)).toBe(JSON.stringify(asked));
    expect(keptNamespaces()).toEqual([
      "compatible-query-prometheus-query_range",
    ]);
    expect(Array.from(kept.values())[0]!.expiresInSeconds).toBe(15);
  });

  test("a past window a millisecond apart, another query or another step reads again; a step written another way is the same step", async () => {
    const past: Record<string, unknown> = hourTo(PAST_END_MS);

    await call({ uri: QUERY_RANGE, query: past });
    await call({
      uri: QUERY_RANGE,
      query: { ...past, end: String(PAST_END_MS / 1000 + 0.001) },
    });
    await call({
      uri: QUERY_RANGE,
      query: { ...past, start: String((PAST_END_MS - HOUR) / 1000 + 0.001) },
    });
    await call({
      uri: QUERY_RANGE,
      query: { ...past, query: "sum(rate(http_requests_total[5m]))" },
    });
    await call({ uri: QUERY_RANGE, query: { ...past, step: "30" } });

    expect(metricReads).toHaveLength(5);

    // 15 seconds, written as a duration, and the window in RFC 3339.
    await call({ uri: QUERY_RANGE, query: { ...past, step: "15s" } });
    await call({
      uri: QUERY_RANGE,
      query: {
        ...past,
        start: new Date(PAST_END_MS - HOUR).toISOString(),
        end: new Date(PAST_END_MS).toISOString(),
      },
    });

    expect(metricReads).toHaveLength(5);
  });

  test("a window that ends now is shared by everyone who asks within its 15 seconds, and read again in the next slot", async () => {
    metricPointsEndMs = NOW_MS;

    nowIs(NOW_MS + 2 * SECOND);
    await call({ uri: QUERY_RANGE, query: hourTo(NOW_MS + 2 * SECOND) });

    // Another viewer, 9 seconds later: their window ends 9 seconds later.
    nowIs(NOW_MS + 11 * SECOND);
    await call({ uri: QUERY_RANGE, query: hourTo(NOW_MS + 11 * SECOND) });

    expect(metricReads).toHaveLength(1);

    const [first, second] = jsonAnswers();
    expect(
      ((first!["data"] as JSONObject)["result"] as Array<JSONObject>).length,
    ).toBeGreaterThan(0);
    expect(JSON.stringify(second)).toBe(JSON.stringify(first));

    // The next slot.
    nowIs(NOW_MS + 16 * SECOND);
    await call({ uri: QUERY_RANGE, query: hourTo(NOW_MS + 16 * SECOND) });

    expect(metricReads).toHaveLength(2);
  });

  test("an instant query at now is shared within its slot; one at a past time is kept for exactly that time", async () => {
    metricPointsEndMs = NOW_MS;

    // Grafana's instant queries ask at now, to the millisecond.
    nowIs(NOW_MS + 1_234);
    await call({
      uri: QUERY,
      query: { query: RATE, time: String((NOW_MS + 1_234) / 1000) },
    });
    nowIs(NOW_MS + 8_765);
    await call({ uri: QUERY, query: { query: RATE } });

    expect(metricReads).toHaveLength(1);
    expect(JSON.stringify(jsonAnswers()[1])).toBe(
      JSON.stringify(jsonAnswers()[0]),
    );

    nowIs(NOW_MS + 15 * SECOND);
    await call({ uri: QUERY, query: { query: RATE } });

    expect(metricReads).toHaveLength(2);

    // A script reading the past, a second at a time.
    metricPointsEndMs = PAST_END_MS;
    const pastSeconds: number = PAST_END_MS / 1000;

    await call({
      uri: QUERY,
      query: { query: RATE, time: String(pastSeconds) },
    });
    await call({
      uri: QUERY,
      query: { query: RATE, time: String(pastSeconds + 1) },
    });
    await call({
      uri: QUERY,
      query: { query: RATE, time: String(pastSeconds) },
    });

    expect(metricReads).toHaveLength(4);

    const answers: Array<JSONObject> = jsonAnswers();
    const sampleTime: (answer: JSONObject) => unknown = (
      answer: JSONObject,
    ): unknown => {
      const samples: Array<JSONObject> = (answer["data"] as JSONObject)[
        "result"
      ] as Array<JSONObject>;
      return (samples[0]!["value"] as Array<unknown>)[0];
    };

    expect(sampleTime(answers[3]!)).toBe(pastSeconds);
    expect(sampleTime(answers[4]!)).toBe(pastSeconds + 1);
    expect(JSON.stringify(answers[5])).toBe(JSON.stringify(answers[3]));
  });

  test("callers who may read different services, or of another project, never share an answer", async () => {
    const callers: Array<Caller> = [
      VIEWER,
      { projectId: PROJECT, serviceFilter: { serviceIds: [SERVICE_B] } },
      { projectId: PROJECT, serviceFilter: {} },
      {
        projectId: PROJECT,
        serviceFilter: {
          serviceIds: [SERVICE_A],
          excludedServiceIds: [SERVICE_B],
        },
      },
      { projectId: OTHER_PROJECT, serviceFilter: VIEWER.serviceFilter },
    ];

    for (const caller of callers) {
      await call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS), caller });
    }

    expect(metricReads).toHaveLength(callers.length);
    expect(kept.size).toBe(callers.length);

    // Each read was of its caller's own project and services.
    for (let index: number = 0; index < callers.length; index++) {
      const values: Array<unknown> = Object.values(
        metricReads[index]!.query_params,
      );
      expect(values).toContain(callers[index]!.projectId.toString());
    }

    // Asked again, each is answered from its own.
    for (const caller of callers) {
      await call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS), caller });
    }

    expect(metricReads).toHaveLength(callers.length);
  });

  test("a query mistake is answered as before and never kept", async () => {
    await call({
      uri: QUERY_RANGE,
      query: { ...hourTo(PAST_END_MS), query: "sum(" },
    });
    await call({
      uri: QUERY_RANGE,
      query: { ...hourTo(PAST_END_MS), query: "sum(" },
    });
    await call({
      uri: QUERY_RANGE,
      query: { query: RATE, start: "0", end: "600" },
    });

    const calls: Array<Array<unknown>> = (
      Response.sendJsonObjectResponse as unknown as Mock<() => void>
    ).mock.calls as Array<Array<unknown>>;
    const statusOf: (index: number) => number | undefined = (
      index: number,
    ): number | undefined => {
      return (
        calls[index]![3] as { statusCode?: { toNumber: () => number } }
      )?.statusCode?.toNumber();
    };

    expect(statusOf(0)).toBe(400);
    expect(statusOf(1)).toBe(400);
    expect(JSON.stringify(jsonAnswers()[1])).toBe(
      JSON.stringify(jsonAnswers()[0]),
    );
    expect(jsonAnswers()[2]).toEqual({
      status: "error",
      errorType: "bad_data",
      error: "The step parameter is required, such as 15s.",
    });
    expect(statusOf(2)).toBe(400);
    expect(metricReads).toHaveLength(0);
    expect(kept.size).toBe(0);
  });

  test("a read that fails is not kept, and the next request reads again", async () => {
    (
      MetricService.executeQuery as unknown as Mock<
        (statement: Statement) => Promise<never>
      >
    ).mockImplementationOnce(async (statement: Statement): Promise<never> => {
      metricReads.push(statement);
      throw new Error("ClickHouse went away.");
    });

    const failed: { next: Mock<(error?: unknown) => void> } = await call({
      uri: QUERY_RANGE,
      query: hourTo(PAST_END_MS),
    });

    expect(failed.next).toHaveBeenCalledTimes(1);
    expect(String(failed.next.mock.calls[0]![0])).toContain(
      "ClickHouse went away.",
    );
    expect(kept.size).toBe(0);

    await call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS) });

    expect(metricReads).toHaveLength(2);
    expect(lastJson()["status"]).toBe("success");
    expect(kept.size).toBe(1);
  });

  test("an instant and a range query of the same text never share an answer", async () => {
    await call({
      uri: QUERY,
      query: { query: RATE, time: String(PAST_END_MS / 1000) },
    });
    await call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS) });

    expect(metricReads).toHaveLength(2);
    expect(keptNamespaces().sort()).toEqual([
      "compatible-query-prometheus-query",
      "compatible-query-prometheus-query_range",
    ]);
  });

  test("a kept answer's labels are answered as they are, ones named _type, value and __proto__ too", async () => {
    metricAttributes = JSON.parse(
      '{"resource.service.name":"checkout","_type":"ObjectID","value":"a-label-value","__proto__":"a-label-named-proto"}',
    ) as JSONObject;

    const instant: Record<string, unknown> = {
      query: "http_requests_total",
      time: String(PAST_END_MS / 1000),
    };

    await call({ uri: QUERY, query: instant });
    await call({ uri: QUERY, query: instant });

    expect(metricReads).toHaveLength(1);

    const [first, second] = jsonAnswers();
    const labelsOf: (answer: JSONObject) => JSONObject = (
      answer: JSONObject,
    ): JSONObject => {
      return (
        (answer["data"] as JSONObject)["result"] as Array<JSONObject>
      )[0]!["metric"] as JSONObject;
    };

    expect(labelsOf(first!)).toMatchObject({
      _type: "ObjectID",
      value: "a-label-value",
    });
    expect(Object.keys(labelsOf(first!)).length).toBeGreaterThan(3);
    expect(labelsOf(second!)).toEqual(labelsOf(first!));
    expect(
      Object.getOwnPropertyDescriptor(labelsOf(second!), "__proto__")?.value,
    ).toBe(
      Object.getOwnPropertyDescriptor(labelsOf(first!), "__proto__")?.value,
    );
    expect(JSON.stringify(second)).toBe(JSON.stringify(first));

    // As the query works it out.
    const asked: JSONObject = await runPrometheusInstantQuery({
      engine: new PromQLEngine(
        new PromQLMetricSeriesSource({
          projectId: PROJECT,
          serviceFilter: VIEWER.serviceFilter,
        }),
        { timeoutMs: 30000 },
      ),
      params: instant,
      nowMs: NOW_MS,
    });

    expect(JSON.stringify(first)).toBe(JSON.stringify(asked));
  });

  test("identical requests at the same time share one read, even without Redis", async () => {
    withoutRedis();

    let release: () => void = (): void => {
      // set below
    };
    const released: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });

    (
      MetricService.executeQuery as unknown as Mock<
        (statement: Statement) => Promise<never>
      >
    ).mockImplementation(async (statement: Statement): Promise<never> => {
      metricReads.push(statement);
      await released;
      return readAnswer(counterRows());
    });

    // Who has asked for the slot's answer: run is generic, so only its calls are typed.
    const flights: { mock: { calls: Array<Array<unknown>> } } = jest.spyOn(
      SingleFlight,
      "run",
    );

    const both: Promise<Array<PromiseSettledResult<unknown>>> =
      Promise.allSettled([
        call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS) }),
        call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS) }),
      ]);

    try {
      for (
        let turn: number = 0;
        turn < 500 && flights.mock.calls.length < 2;
        turn++
      ) {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 0);
        });
      }
    } finally {
      release();
    }

    for (const outcome of await both) {
      if (outcome.status === "rejected") {
        throw outcome.reason;
      }
    }

    expect(flights.mock.calls).toHaveLength(2);
    expect(metricReads).toHaveLength(1);
    expect(jsonAnswers()).toHaveLength(2);
    expect(JSON.stringify(jsonAnswers()[1])).toBe(
      JSON.stringify(jsonAnswers()[0]),
    );

    // Nothing was kept, so the next request reads again.
    await call({ uri: QUERY_RANGE, query: hourTo(PAST_END_MS) });
    expect(metricReads).toHaveLength(2);
  });
});

// --- Loki -------------------------------------------------------------------

const LOKI_QUERY_RANGE: string = `${LOKI_API_PATH}/query_range`;
const LOKI_QUERY: string = `${LOKI_API_PATH}/query`;
const COUNT: string = 'count_over_time({service_name="checkout"}[1m])';
const LINES: string = '{service_name="checkout"} |= "pay"';

const lokiPast: Record<string, unknown> = {
  query: COUNT,
  start: at(0),
  end: at(360),
  step: "60",
};

describe("Loki query and query_range keep metric answers (#12266)", () => {
  test("two identical metric range queries read ClickHouse once: the first answers as the query always did, the second is that answer, stats included", async () => {
    nowIs(NOW_MS);
    await call({ uri: LOKI_QUERY_RANGE, query: lokiPast });
    await call({ uri: LOKI_QUERY_RANGE, method: "POST", body: lokiPast });

    expect(logReads).toHaveLength(1);

    const [first, second] = jsonAnswers();
    const data: JSONObject = first!["data"] as JSONObject;

    expect(data["resultType"]).toBe("matrix");
    expect((data["result"] as Array<JSONObject>).length).toBeGreaterThan(0);
    expect(data["stats"]).toMatchObject({
      summary: { totalLinesProcessed: 21 },
    });
    expect(JSON.stringify(second)).toBe(JSON.stringify(first));

    // The answer the query worked out before it was kept, byte for byte.
    const counted: LokiCountingSource = new LokiCountingSource(
      new LogQLClickhouseSource({
        projectId: PROJECT,
        serviceFilter: VIEWER.serviceFilter,
      }),
    );
    const asked: JSONObject = await runLokiRangeQuery({
      engine: new LogQLEngine(counted, { timeoutMs: 30000 }),
      source: counted,
      params: lokiPast,
      nowNs: BigInt(NOW_MS) * BigInt(1000000),
    });

    expect(JSON.stringify(first)).toBe(JSON.stringify(asked));
    expect(keptNamespaces()).toEqual(["compatible-query-loki-query_range"]);
  });

  test("a past window is kept to the nanosecond it names: one a nanosecond apart reads again", async () => {
    await call({ uri: LOKI_QUERY_RANGE, query: lokiPast });
    await call({
      uri: LOKI_QUERY_RANGE,
      query: {
        ...lokiPast,
        end: (BigInt(at(360)) + BigInt(1)).toString(),
      },
    });
    await call({ uri: LOKI_QUERY_RANGE, query: lokiPast });

    expect(logReads).toHaveLength(2);
  });

  test("the query, its step, limit and direction are each part of the key", async () => {
    const variations: Array<Record<string, unknown>> = [
      lokiPast,
      { ...lokiPast, query: 'count_over_time({service_name="checkout"}[2m])' },
      { ...lokiPast, step: "120" },
      { ...lokiPast, limit: "1000" },
      { ...lokiPast, direction: "forward" },
    ];

    for (const query of variations) {
      await call({ uri: LOKI_QUERY_RANGE, query });
    }

    expect(logReads).toHaveLength(variations.length);

    // The same step, written as a duration.
    await call({ uri: LOKI_QUERY_RANGE, query: { ...lokiPast, step: "1m" } });
    expect(logReads).toHaveLength(variations.length);
  });

  test("a metric query whose window ends now is shared within its slot, and read again in the next", async () => {
    // Grafana's Loki panels ask the hour before now.
    nowIs(NOW_MS + 3 * SECOND);
    await call({ uri: LOKI_QUERY_RANGE, query: { query: COUNT } });
    nowIs(NOW_MS + 12 * SECOND);
    await call({ uri: LOKI_QUERY_RANGE, query: { query: COUNT } });

    expect(logReads).toHaveLength(1);
    expect(JSON.stringify(jsonAnswers()[1])).toBe(
      JSON.stringify(jsonAnswers()[0]),
    );

    nowIs(NOW_MS + 15 * SECOND);
    await call({ uri: LOKI_QUERY_RANGE, query: { query: COUNT } });

    expect(logReads).toHaveLength(2);
  });

  test("log lines are never kept: every request reads them, a page back a nanosecond earlier included", async () => {
    nowIs(NOW_MS);
    const page: Record<string, unknown> = {
      query: LINES,
      start: at(0),
      end: at(60),
      limit: "2",
    };

    await call({ uri: LOKI_QUERY_RANGE, query: page });
    await call({ uri: LOKI_QUERY_RANGE, query: page });
    await call({
      uri: LOKI_QUERY_RANGE,
      query: { ...page, end: (BigInt(at(10)) - BigInt(1)).toString() },
    });
    // And the hour before now.
    await call({ uri: LOKI_QUERY_RANGE, query: { query: LINES } });
    await call({ uri: LOKI_QUERY_RANGE, query: { query: LINES } });

    expect(logReads).toHaveLength(5);
    expect(kept.size).toBe(0);
    expect((jsonAnswers()[0]!["data"] as JSONObject)["resultType"]).toBe(
      "streams",
    );
  });

  test("an instant metric query at now is shared within its slot", async () => {
    nowIs(NOW_MS + 1_500);
    await call({ uri: LOKI_QUERY, query: { query: COUNT } });
    nowIs(NOW_MS + 9_000);
    await call({ uri: LOKI_QUERY, query: { query: COUNT } });

    expect(logReads).toHaveLength(1);
    expect(keptNamespaces()).toEqual(["compatible-query-loki-query"]);

    nowIs(NOW_MS + 15 * SECOND);
    await call({ uri: LOKI_QUERY, query: { query: COUNT } });

    expect(logReads).toHaveLength(2);
  });

  test("a log query sent to /query is refused as before, and nothing is kept", async () => {
    await call({ uri: LOKI_QUERY, query: { query: LINES } });
    await call({ uri: LOKI_QUERY, query: { query: LINES } });

    const answers: Array<{ statusCode: number; text: string }> = textAnswers();

    expect(answers).toHaveLength(2);
    expect(answers[0]!.statusCode).toBe(400);
    expect(answers[0]!.text).toContain(
      "log queries are not supported as an instant query type",
    );
    expect(answers[1]).toEqual(answers[0]);
    expect(logReads).toHaveLength(0);
    expect(kept.size).toBe(0);
  });

  test("callers who may read different services, or of another project, never share an answer", async () => {
    const callers: Array<Caller> = [
      VIEWER,
      { projectId: PROJECT, serviceFilter: { serviceIds: [SERVICE_B] } },
      { projectId: PROJECT, serviceFilter: {} },
      { projectId: OTHER_PROJECT, serviceFilter: VIEWER.serviceFilter },
    ];

    for (const caller of callers) {
      await call({ uri: LOKI_QUERY_RANGE, query: lokiPast, caller });
    }

    expect(logReads).toHaveLength(callers.length);

    for (const caller of callers) {
      await call({ uri: LOKI_QUERY_RANGE, query: lokiPast, caller });
    }

    expect(logReads).toHaveLength(callers.length);
  });

  test("a query mistake is answered as before and never kept", async () => {
    await call({ uri: LOKI_QUERY_RANGE, query: { ...lokiPast, query: "{}" } });
    await call({ uri: LOKI_QUERY_RANGE, query: { ...lokiPast, step: "0" } });

    const answers: Array<{ statusCode: number; text: string }> = textAnswers();

    expect(
      answers.map((answer: { statusCode: number }) => {
        return answer.statusCode;
      }),
    ).toEqual([400, 400]);
    expect(answers[1]!.text).toContain(
      "zero or negative query resolution step widths are not accepted",
    );
    expect(logReads).toHaveLength(0);
    expect(kept.size).toBe(0);
  });
});
